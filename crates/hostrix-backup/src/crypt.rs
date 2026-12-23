//! The encryption of the backups: XChaCha20-Poly1305, by chunks of 1 MiB,
//! so a backup of any size streams through memory.
//!
//! The file: `HXB1`, the id of the key (16 bytes), a random base of 16
//! bytes, then chunks: their length (4 bytes, big endian) and their sealed
//! bytes. The nonce of a chunk is the base followed by its number; its
//! associated data names the backup, the number and whether it is the last.
//! A chunk moved, dropped, swapped from another backup, or a file cut
//! short, does not open.

use std::io::{Read, Write};
use std::path::Path;

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac as _};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 4] = b"HXB1";
const CHUNK: usize = 1024 * 1024;

/// The key of the backups.
#[derive(Clone)]
pub struct BackupKey {
    key: [u8; 32],
    id: String,
}

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl BackupKey {
    /// A key from its bytes; its id is the start of their SHA-256.
    pub fn from_bytes(key: [u8; 32]) -> Self {
        let id = hex(&Sha256::digest(key)[..8]);
        BackupKey { key, id }
    }

    /// The key in `file` (64 hexadecimal digits), made at the first use.
    /// Keep a copy elsewhere: without it, no backup can be read.
    pub fn load_or_create(file: &Path) -> HostrixResult<Self> {
        if let Ok(text) = std::fs::read_to_string(file) {
            return Self::parse(&text);
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key)
            .map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(file, hex(&key))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
        }
        tracing::warn!(file = %file.display(), "backup key made: keep a copy of it away from this server");
        Ok(Self::from_bytes(key))
    }

    /// A key written as 64 hexadecimal digits.
    pub fn parse(text: &str) -> HostrixResult<Self> {
        let text = text.trim();
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HostrixError::Config(
                "a backup key is 64 hexadecimal digits".into(),
            ));
        }
        let mut key = [0u8; 32];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                .map_err(|_| HostrixError::Config("a backup key is hexadecimal".into()))?;
        }
        Ok(Self::from_bytes(key))
    }

    /// Its id, written in each backup.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The name of a piece, for whoever has this key: the same for the same
    /// bytes, telling nothing of them to anyone else.
    pub(crate) fn name_of(&self, bytes: &[u8]) -> HostrixResult<String> {
        let bad = |_| HostrixError::other("bad key");
        let mut own = <Hmac<Sha256>>::new_from_slice(&self.key).map_err(bad)?;
        own.update(b"the names of the pieces");
        let own = own.finalize().into_bytes();
        let mut mac = <Hmac<Sha256>>::new_from_slice(&own).map_err(bad)?;
        mac.update(bytes);
        Ok(hex(&mac.finalize().into_bytes()[..20]))
    }

    fn cipher(&self) -> HostrixResult<XChaCha20Poly1305> {
        XChaCha20Poly1305::new_from_slice(&self.key).map_err(|_| HostrixError::other("bad key"))
    }
}

fn nonce(base: &[u8; 16], number: u64) -> HostrixResult<XNonce> {
    let mut bytes = [0u8; 24];
    bytes[..16].copy_from_slice(base);
    bytes[16..].copy_from_slice(&number.to_be_bytes());
    XNonce::try_from(&bytes[..]).map_err(|_| HostrixError::other("bad nonce"))
}

fn aad(name: &str, number: u64, last: bool) -> Vec<u8> {
    let mut aad = format!("hostrix-backup\0{name}\0").into_bytes();
    aad.extend_from_slice(&number.to_be_bytes());
    aad.push(u8::from(last));
    aad
}

/// Reads as much as fits in `buf` (less only at the end).
fn fill(reader: &mut impl Read, buf: &mut [u8]) -> HostrixResult<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

/// Encrypts `from` into `to`, as the backup `name`.
pub fn seal_file(key: &BackupKey, name: &str, from: &Path, to: &Path) -> HostrixResult<()> {
    seal(key, name, std::fs::File::open(from)?, to)
}

/// Encrypts what `from` gives into the file `to`, as the backup `name`.
pub(crate) fn seal(key: &BackupKey, name: &str, from: impl Read, to: &Path) -> HostrixResult<()> {
    let cipher = key.cipher()?;
    let mut base = [0u8; 16];
    getrandom::fill(&mut base).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    let mut input = std::io::BufReader::new(from);
    let mut output = std::io::BufWriter::new(std::fs::File::create(to)?);
    output.write_all(MAGIC)?;
    output.write_all(key.id.as_bytes())?;
    output.write_all(&base)?;
    let mut current = vec![0u8; CHUNK];
    let mut next = vec![0u8; CHUNK];
    let mut current_len = fill(&mut input, &mut current)?;
    let mut number = 0u64;
    loop {
        // Knowing whether this chunk is the last needs the next one.
        let next_len = if current_len == CHUNK {
            fill(&mut input, &mut next)?
        } else {
            0
        };
        let last = next_len == 0;
        let sealed = cipher
            .encrypt(
                &nonce(&base, number)?,
                Payload {
                    msg: &current[..current_len],
                    aad: &aad(name, number, last),
                },
            )
            .map_err(|_| HostrixError::other("encryption failed"))?;
        let len =
            u32::try_from(sealed.len()).map_err(|_| HostrixError::other("chunk too large"))?;
        output.write_all(&len.to_be_bytes())?;
        output.write_all(&sealed)?;
        if last {
            break;
        }
        std::mem::swap(&mut current, &mut next);
        current_len = next_len;
        number += 1;
    }
    output
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    Ok(())
}

/// Decrypts the backup `name` in `from` into `to`.
pub fn open_file(key: &BackupKey, name: &str, from: &Path, to: &Path) -> HostrixResult<()> {
    let mut output = std::io::BufWriter::new(std::fs::File::create(to)?);
    open(key, name, from, &mut output)?;
    output
        .into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    Ok(())
}

/// Decrypts the backup `name` in the file `from` into `output`.
pub(crate) fn open(
    key: &BackupKey,
    name: &str,
    from: &Path,
    output: &mut impl Write,
) -> HostrixResult<()> {
    let refused = |why: &str| HostrixError::Conflict(format!("the backup {name} {why}"));
    let cipher = key.cipher()?;
    let mut input = std::io::BufReader::new(std::fs::File::open(from)?);
    let mut header = [0u8; 4 + 16 + 16];
    input
        .read_exact(&mut header)
        .map_err(|_| refused("is not a backup of HOSTRIX"))?;
    if &header[..4] != MAGIC {
        return Err(refused("is not a backup of HOSTRIX"));
    }
    if &header[4..20] != key.id.as_bytes() {
        return Err(refused(&format!(
            "was made with the key {}, not {}",
            String::from_utf8_lossy(&header[4..20]),
            key.id
        )));
    }
    let mut base = [0u8; 16];
    base.copy_from_slice(&header[20..36]);
    let mut number = 0u64;
    let mut len = [0u8; 4];
    loop {
        input
            .read_exact(&mut len)
            .map_err(|_| refused("is cut short"))?;
        let size = u32::from_be_bytes(len) as usize;
        if size > CHUNK + 16 {
            return Err(refused("is damaged"));
        }
        let mut sealed = vec![0u8; size];
        input
            .read_exact(&mut sealed)
            .map_err(|_| refused("is cut short"))?;
        // The last chunk opens with the mark of the last only.
        let nonce = nonce(&base, number)?;
        let (plain, last) = match cipher.decrypt(
            &nonce,
            Payload {
                msg: &sealed,
                aad: &aad(name, number, false),
            },
        ) {
            Ok(plain) => (plain, false),
            Err(_) => (
                cipher
                    .decrypt(
                        &nonce,
                        Payload {
                            msg: &sealed,
                            aad: &aad(name, number, true),
                        },
                    )
                    .map_err(|_| refused("is damaged, or not this backup"))?,
                true,
            ),
        };
        output.write_all(&plain)?;
        if last {
            let mut rest = [0u8; 1];
            if input.read(&mut rest)? != 0 {
                return Err(refused("has bytes after its end"));
            }
            break;
        }
        number += 1;
    }
    Ok(())
}
