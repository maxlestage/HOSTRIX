//! # Hostrix hostrix-secrets
//!
//! The secrets of the applications, encrypted by envelope:
//!
//! - each value is encrypted with **its own data key** (XChaCha20-Poly1305,
//!   a random nonce), bound to its application, name and version, so a
//!   ciphertext moved to another secret does not open;
//! - that data key is **wrapped by a master key**, kept in a `0600` file
//!   outside the database: a copy of the database alone reveals nothing;
//! - **rotation**: a new value is a new version (the last
//!   [`VERSIONS_KEPT`] are kept); a new master key wraps every data key
//!   again ([`Vault::rotate_master_key`]) without the values ever leaving
//!   their ciphertext;
//! - **masking**: [`Vault::values`] gives the values to a deployment, which
//!   hands them to the build log to replace by `***`; nothing else ever
//!   returns a value (lists give names and versions).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use base64::Engine as _;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, UserId};
use hostrix_core::secret::Secret;
use hostrix_database::stores::{SealedSecret, Stores};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How many versions of a secret are kept.
pub const VERSIONS_KEPT: usize = 5;
/// The longest value.
pub const MAX_VALUE: usize = 64 * 1024;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

fn random<const N: usize>() -> HostrixResult<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    Ok(bytes)
}

/// Encrypts `plain` with `key`, bound to `aad`: base64 of nonce and
/// ciphertext.
fn encrypt(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> HostrixResult<String> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| HostrixError::other("bad key length"))?;
    let nonce_bytes: [u8; 24] = random()?;
    let nonce =
        XNonce::try_from(&nonce_bytes[..]).map_err(|_| HostrixError::other("bad nonce length"))?;
    let sealed = cipher
        .encrypt(&nonce, Payload { msg: plain, aad })
        .map_err(|_| HostrixError::other("encryption failed"))?;
    let mut out = nonce_bytes.to_vec();
    out.extend_from_slice(&sealed);
    Ok(B64.encode(out))
}

/// Opens what [`encrypt`] made, if `key` and `aad` are the same.
fn decrypt(key: &[u8; 32], text: &str, aad: &[u8]) -> HostrixResult<Vec<u8>> {
    let refused = || HostrixError::Conflict("a secret does not open: wrong key, or altered".into());
    let bytes = B64.decode(text).map_err(|_| refused())?;
    if bytes.len() < 24 + 16 {
        return Err(refused());
    }
    let (nonce, sealed) = bytes.split_at(24);
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| refused())?;
    let nonce = XNonce::try_from(nonce).map_err(|_| refused())?;
    cipher
        .decrypt(&nonce, Payload { msg: sealed, aad })
        .map_err(|_| refused())
}

/// A master key.
#[derive(Clone)]
pub struct MasterKey {
    id: String,
    key: [u8; 32],
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MasterKey {
    /// A key from its 32 bytes; its id is the start of their SHA-256.
    pub fn from_bytes(key: [u8; 32]) -> Self {
        let digest = Sha256::digest(key);
        let id = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        MasterKey { id, key }
    }

    /// A new random key.
    pub fn generate() -> HostrixResult<Self> {
        Ok(Self::from_bytes(random()?))
    }

    /// Its id, stored with what it wraps.
    pub fn id(&self) -> &str {
        &self.id
    }

    fn hex(&self) -> String {
        self.key.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn from_hex(text: &str) -> HostrixResult<Self> {
        let text = text.trim();
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HostrixError::Config(
                "a master key file must hold 64 hexadecimal digits".into(),
            ));
        }
        let mut key = [0u8; 32];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                .map_err(|_| HostrixError::Config("a master key file is not hexadecimal".into()))?;
        }
        Ok(Self::from_bytes(key))
    }
}

/// The master keys: the active one wraps, the retired ones still unwrap
/// until every data key was wrapped again.
#[derive(Debug, Clone)]
pub struct Keyring {
    dir: Option<PathBuf>,
    active: MasterKey,
    retired: Vec<MasterKey>,
}

fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(partial, path)?;
    Ok(())
}

impl Keyring {
    /// A keyring holding only `key` (tests, or a key given by the
    /// configuration).
    pub fn with_key(key: MasterKey) -> Self {
        Keyring {
            dir: None,
            active: key,
            retired: Vec::new(),
        }
    }

    /// The keyring kept in `dir`: `master.key`, made at the first start, and
    /// `retired-<id>.key` for the keys being replaced.
    pub fn open(dir: &Path) -> HostrixResult<Self> {
        let active_path = dir.join("master.key");
        let active = if active_path.is_file() {
            MasterKey::from_hex(&std::fs::read_to_string(&active_path)?)?
        } else {
            let key = MasterKey::generate()?;
            write_private(&active_path, &key.hex())?;
            tracing::info!(key = key.id(), "master key of the secrets created");
            key
        };
        let mut retired = Vec::new();
        for entry in std::fs::read_dir(dir)?.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("retired-") && name.ends_with(".key") {
                retired.push(MasterKey::from_hex(&std::fs::read_to_string(
                    entry.path(),
                )?)?);
            }
        }
        Ok(Keyring {
            dir: Some(dir.to_path_buf()),
            active,
            retired,
        })
    }

    /// The key that wraps new data keys.
    pub fn active(&self) -> &MasterKey {
        &self.active
    }

    fn find(&self, id: &str) -> HostrixResult<&MasterKey> {
        std::iter::once(&self.active)
            .chain(&self.retired)
            .find(|k| k.id == id)
            .ok_or_else(|| {
                HostrixError::Conflict(format!("the master key {id} is not in the keyring"))
            })
    }

    /// Makes `key` (or a new one) the active key; the one before retires.
    pub fn rotate(&mut self, key: Option<MasterKey>) -> HostrixResult<&MasterKey> {
        let new = match key {
            Some(key) => key,
            None => MasterKey::generate()?,
        };
        let old = std::mem::replace(&mut self.active, new);
        if let Some(dir) = &self.dir {
            write_private(&dir.join(format!("retired-{}.key", old.id)), &old.hex())?;
            write_private(&dir.join("master.key"), &self.active.hex())?;
        }
        self.retired.push(old);
        Ok(&self.active)
    }

    /// Forgets the retired keys, once nothing is wrapped by them.
    pub fn forget_retired(&mut self) -> HostrixResult<usize> {
        let count = self.retired.len();
        if let Some(dir) = &self.dir {
            for key in &self.retired {
                let _ = std::fs::remove_file(dir.join(format!("retired-{}.key", key.id)));
            }
        }
        self.retired.clear();
        Ok(count)
    }

    fn aad(app: AppId, name: &str, version: i64) -> Vec<u8> {
        format!("hostrix-secret\0{app}\0{name}\0{version}").into_bytes()
    }

    fn wrap_aad(key_id: &str) -> Vec<u8> {
        format!("hostrix-data-key\0{key_id}").into_bytes()
    }

    /// Seals `value` as version `version` of `name` of `app`.
    pub fn seal(
        &self,
        app: AppId,
        name: &str,
        version: i64,
        value: &str,
    ) -> HostrixResult<SealedSecret> {
        let data_key: [u8; 32] = random()?;
        let ciphertext = encrypt(&data_key, value.as_bytes(), &Self::aad(app, name, version))?;
        let wrapped_key = encrypt(
            &self.active.key,
            &data_key,
            &Self::wrap_aad(&self.active.id),
        )?;
        Ok(SealedSecret {
            key_id: self.active.id.clone(),
            wrapped_key,
            ciphertext,
        })
    }

    fn data_key(&self, key_id: &str, wrapped: &str) -> HostrixResult<[u8; 32]> {
        let master = self.find(key_id)?;
        let bytes = decrypt(&master.key, wrapped, &Self::wrap_aad(key_id))?;
        bytes
            .try_into()
            .map_err(|_| HostrixError::Conflict("a data key has the wrong length".into()))
    }

    /// Opens a sealed version of `name` of `app`.
    pub fn open_secret(
        &self,
        app: AppId,
        name: &str,
        version: i64,
        sealed: &SealedSecret,
    ) -> HostrixResult<Secret<String>> {
        let key = self.data_key(&sealed.key_id, &sealed.wrapped_key)?;
        let plain = decrypt(&key, &sealed.ciphertext, &Self::aad(app, name, version))?;
        String::from_utf8(plain)
            .map(Secret::new)
            .map_err(|_| HostrixError::Conflict("a secret is not text".into()))
    }

    /// Wraps the data key of `sealed` with the active key.
    pub fn rewrap(&self, sealed: &SealedSecret) -> HostrixResult<SealedSecret> {
        let key = self.data_key(&sealed.key_id, &sealed.wrapped_key)?;
        Ok(SealedSecret {
            key_id: self.active.id.clone(),
            wrapped_key: encrypt(&self.active.key, &key, &Self::wrap_aad(&self.active.id))?,
            ciphertext: sealed.ciphertext.clone(),
        })
    }
}

/// A secret, as listed: never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    /// Its name.
    pub name: String,
    /// Its newest version.
    pub version: i64,
    /// When that version was set.
    pub updated_at: hostrix_core::clock::Timestamp,
    /// Who set it.
    pub updated_by: Option<UserId>,
    /// How many versions are kept.
    pub versions: usize,
}

/// The secrets of the applications, sealed in the database.
#[derive(Debug, Clone)]
pub struct Vault {
    stores: Stores,
    keyring: Arc<RwLock<Keyring>>,
}

fn sealed(record: &hostrix_database::models::SecretRecord) -> SealedSecret {
    SealedSecret {
        key_id: record.key_id.clone(),
        wrapped_key: record.wrapped_key.clone(),
        ciphertext: record.ciphertext.clone(),
    }
}

impl Vault {
    /// Secrets in `stores`, sealed with `keyring`.
    pub fn new(stores: Stores, keyring: Keyring) -> Self {
        Vault {
            stores,
            keyring: Arc::new(RwLock::new(keyring)),
        }
    }

    fn keyring(&self) -> std::sync::RwLockReadGuard<'_, Keyring> {
        self.keyring
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sets `name` of `app` to `value`: a new version.
    pub async fn set(
        &self,
        app: AppId,
        name: &str,
        value: &Secret<String>,
        by: Option<UserId>,
    ) -> HostrixResult<i64> {
        let value = value.expose();
        if value.len() > MAX_VALUE {
            return Err(HostrixError::invalid(format!(
                "a secret holds at most {} KiB",
                MAX_VALUE / 1024
            )));
        }
        let keyring = self.keyring().clone();
        let record = self
            .stores
            .secrets()
            .add(app, name, by, |version| {
                keyring.seal(app, name, version, value)
            })
            .await?;
        self.stores
            .secrets()
            .prune(app, name, VERSIONS_KEPT)
            .await?;
        Ok(record.version)
    }

    /// The value of `name` of `app` (its newest version).
    pub async fn get(&self, app: AppId, name: &str) -> HostrixResult<Secret<String>> {
        let record = self
            .stores
            .secrets()
            .latest(app, name)
            .await?
            .ok_or_else(|| HostrixError::not_found("secret", name))?;
        self.keyring()
            .open_secret(app, name, record.version, &sealed(&record))
    }

    /// The secrets of `app`: names and versions, never values.
    pub async fn list(&self, app: AppId) -> HostrixResult<Vec<SecretInfo>> {
        let records = self.stores.secrets().of_app(app).await?;
        let mut infos: Vec<SecretInfo> = Vec::new();
        for record in records {
            match infos.last_mut() {
                Some(info) if info.name == record.name => info.versions += 1,
                _ => infos.push(SecretInfo {
                    name: record.name.clone(),
                    version: record.version,
                    updated_at: record.created_at,
                    updated_by: record.created_by,
                    versions: 1,
                }),
            }
        }
        Ok(infos)
    }

    /// The newest value of every secret of `app`, for a deployment to
    /// production.
    pub async fn values(&self, app: AppId) -> HostrixResult<BTreeMap<String, String>> {
        self.values_for(app, "production").await
    }

    /// The newest value of each secret of `app` for its environment
    /// `environment`: those of every environment (`NAME`), replaced by
    /// those of this one (`NAME@environment`), under their variable name.
    pub async fn values_for(
        &self,
        app: AppId,
        environment: &str,
    ) -> HostrixResult<BTreeMap<String, String>> {
        let mut shared = BTreeMap::new();
        let mut own = BTreeMap::new();
        let keyring = self.keyring().clone();
        for record in self.stores.secrets().of_app(app).await? {
            let (variable, into) = match record.name.split_once('@') {
                None => (record.name.as_str(), &mut shared),
                Some((variable, scope)) if scope == environment => (variable, &mut own),
                Some(_) => continue,
            };
            if into.contains_key(variable) {
                continue;
            }
            let value = keyring.open_secret(app, &record.name, record.version, &sealed(&record))?;
            into.insert(variable.to_owned(), value.expose().clone());
        }
        shared.extend(own);
        Ok(shared)
    }

    /// Forgets `name` of `app`; whether it was there.
    pub async fn delete(&self, app: AppId, name: &str) -> HostrixResult<bool> {
        Ok(self.stores.secrets().delete(app, name).await? > 0)
    }

    /// Makes `key` (or a new key) the master key and wraps every data key
    /// again with it; the values stay as they are. Answers how many were
    /// wrapped again.
    pub async fn rotate_master_key(&self, key: Option<MasterKey>) -> HostrixResult<usize> {
        let keyring = {
            let mut keyring = self
                .keyring
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            keyring.rotate(key)?;
            keyring.clone()
        };
        let mut count = 0;
        for record in self.stores.secrets().all().await? {
            if record.key_id == keyring.active().id() {
                continue;
            }
            let fresh = keyring.rewrap(&sealed(&record))?;
            let mut record = record;
            record.key_id = fresh.key_id;
            record.wrapped_key = fresh.wrapped_key;
            self.stores.secrets().update(record).await?;
            count += 1;
        }
        // Nothing is wrapped by the old keys any more.
        self.keyring
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .forget_retired()?;
        tracing::info!(
            wrapped = count,
            key = keyring.active().id(),
            "master key of the secrets rotated"
        );
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
