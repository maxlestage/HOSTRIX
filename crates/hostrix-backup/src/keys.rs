//! The keys of the server, kept beside each backup under a passphrase
//! (`<backup>.keys`): what a new server needs to read the backup and what
//! it holds (`backup.key`, `database.key`, `master.key` of the secrets).
//!
//! Without them, a backup is of no use on another server; kept in clear
//! beside it, it would protect nothing. They are sealed with a key derived
//! from the passphrase by Argon2id (64 MiB, 3 passes: slow to guess),
//! then XChaCha20-Poly1305: a wrong passphrase, or an altered file, is
//! refused.

use std::collections::BTreeMap;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::Aead;
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

const MAGIC: &[u8; 8] = b"HXKEYS1\n";
const SALT: usize = 16;
const NONCE: usize = 24;

/// The suffix of the keys of a backup: `<backup>.keys`.
pub const KEYS_SUFFIX: &str = ".keys";

/// The files of `secrets/` a new server needs.
pub const KEY_FILES: [&str; 4] = [
    "backup.key",
    "database.key",
    "github-app.json",
    "master.key",
];

/// Where the backups go, when it was chosen from the dashboard: kept with the
/// keys, for a new server to go on.
pub const WHERE_FILE: &str = "backups.toml";

/// Whether `name` is a file of `secrets/` a new server needs: one of
/// [`KEY_FILES`], a master key replaced (`retired-<id>.key`), or
/// [`WHERE_FILE`].
pub fn is_key_file(name: &str) -> bool {
    let retired = || name.strip_prefix("retired-")?.strip_suffix(".key");
    name == WHERE_FILE
        || KEY_FILES.contains(&name)
        || retired().is_some_and(|id| {
            (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    /// The files, by name, as hexadecimal.
    files: BTreeMap<String, String>,
}

fn derive(passphrase: &str, salt: &[u8]) -> HostrixResult<[u8; 32]> {
    let params = Params::new(64 * 1024, 3, 1, Some(32))
        .map_err(|e| HostrixError::other(format!("argon2: {e}")))?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| HostrixError::other(format!("argon2: {e}")))?;
    Ok(key)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// `files` (name → content) sealed under `passphrase`.
pub fn seal(passphrase: &str, files: &BTreeMap<String, Vec<u8>>) -> HostrixResult<Vec<u8>> {
    if passphrase.chars().count() < 12 {
        return Err(HostrixError::Config(
            "the passphrase of the backups must have 12 characters or more".into(),
        ));
    }
    let mut salt = [0u8; SALT];
    let mut nonce = [0u8; NONCE];
    getrandom::fill(&mut salt)
        .and_then(|()| getrandom::fill(&mut nonce))
        .map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    let key = derive(passphrase, &salt)?;
    let plain = serde_json::to_vec(&Sealed {
        files: files.iter().map(|(n, c)| (n.clone(), hex(c))).collect(),
    })
    .map_err(|e| HostrixError::other(e.to_string()))?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let sealed = cipher
        .encrypt(
            &XNonce::try_from(&nonce[..]).map_err(|_| HostrixError::other("bad nonce"))?,
            plain.as_slice(),
        )
        .map_err(|_| HostrixError::other("the keys could not be sealed"))?;
    let mut out = Vec::with_capacity(MAGIC.len() + SALT + NONCE + sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// The files sealed in `bytes`, with `passphrase`.
pub fn open(passphrase: &str, bytes: &[u8]) -> HostrixResult<BTreeMap<String, Vec<u8>>> {
    let refused = || {
        HostrixError::Unauthenticated(
            "the keys of the backup do not open: wrong passphrase, or the file was altered".into(),
        )
    };
    let rest = bytes
        .strip_prefix(MAGIC.as_slice())
        .filter(|rest| rest.len() > SALT + NONCE)
        .ok_or_else(|| HostrixError::invalid("not the keys of a backup"))?;
    let (salt, rest) = rest.split_at(SALT);
    let (nonce, sealed) = rest.split_at(NONCE);
    let key = derive(passphrase, salt)?;
    let plain = XChaCha20Poly1305::new((&key).into())
        .decrypt(&XNonce::try_from(nonce).map_err(|_| refused())?, sealed)
        .map_err(|_| refused())?;
    let opened: Sealed = serde_json::from_slice(&plain).map_err(|_| refused())?;
    opened
        .files
        .into_iter()
        .map(|(name, content)| unhex(&content).map(|c| (name, c)).ok_or_else(refused))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_open_with_their_passphrase_only() {
        let files = BTreeMap::from([
            ("backup.key".to_owned(), vec![1u8; 32]),
            ("database.key".to_owned(), b"abcd".to_vec()),
        ]);
        let sealed = seal("correct horse battery staple", &files).unwrap();
        assert!(sealed.starts_with(MAGIC));
        assert!(!sealed.windows(4).any(|w| w == b"abcd"), "nothing in clear");
        assert_eq!(
            open("correct horse battery staple", &sealed).unwrap(),
            files
        );

        let error = open("another passphrase here", &sealed).unwrap_err();
        assert!(error.to_string().contains("wrong passphrase"), "{error}");
        let mut altered = sealed.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        assert!(open("correct horse battery staple", &altered).is_err());
        assert!(open("correct horse battery staple", b"HXB1 something").is_err());
        // Each time a new salt: the same keys never look the same.
        assert_ne!(
            seal("correct horse battery staple", &files).unwrap(),
            sealed
        );
        assert!(seal("short", &files).is_err());
    }
}
