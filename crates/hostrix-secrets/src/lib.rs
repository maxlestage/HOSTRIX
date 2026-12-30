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
//! - **given when needed**: a secret is given to the instances, to the
//!   builds, or both ([`Uses`]; to the instances alone unless decided
//!   otherwise), and decrypted only then ([`Vault::give`]): what a stage
//!   needs is known from names and versions alone ([`Vault::names`]);
//! - **history**: what happened to a secret, by whom, stays when its
//!   versions are forgotten ([`Vault::history`]); an older value is set
//!   again without ever leaving the vault ([`Vault::restore`]);
//! - **revocation**: [`Vault::revoke`] erases the value and the data key of
//!   a version for good; a secret whose newest version is revoked is given
//!   to nothing, and the answer names the environments whose instances
//!   still hold it;
//! - **masking**: the values go to a deployment, which hands them to the
//!   build log to replace by `***`; nothing else ever returns a value
//!   (lists give names and versions).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use base64::Engine as _;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::password_in;
use hostrix_contracts::prelude::{ErrorKind, HostrixError, HostrixResult};
use hostrix_core::id::{AppId, ProjectId, UserId};
use hostrix_core::secret::{Masks, Secret};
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

fn revoked_error(name: &str) -> HostrixError {
    HostrixError::Conflict(format!("the secret {name} was revoked: set it again"))
}

/// A key drawn at random, for the secret `name` that only an application uses:
/// 32 bytes in hexadecimal, or as Laravel reads its `APP_KEY`.
pub fn made(name: &str) -> HostrixResult<Secret<String>> {
    let bytes: [u8; 32] = random()?;
    Ok(Secret::new(match name {
        "APP_KEY" => format!("base64:{}", B64.encode(bytes)),
        _ => bytes.iter().map(|b| format!("{b:02x}")).collect(),
    }))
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

/// The name of the record that says since when a master key is in use.
const SINCE: &str = "master key ";

/// The name `secrets/` gives a key replaced, by its id.
fn retired_file(id: &str) -> String {
    format!("retired-{id}.key")
}

/// A master key, without its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MasterKeyInfo {
    /// The start of its SHA-256.
    pub id: String,
    /// Whether it seals what is written now; else it was replaced, and only
    /// opens what an older backup brings back.
    pub active: bool,
    /// Since when it is in use, or was replaced.
    pub since: DateTime<Utc>,
    /// How many keys it wraps.
    pub wraps: usize,
}

/// A master key replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rotated {
    /// The new one.
    pub id: String,
    /// The one before.
    pub before: String,
    /// How many keys were wrapped again.
    pub wrapped: usize,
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
            write_private(&dir.join(retired_file(&old.id)), &old.hex())?;
            write_private(&dir.join("master.key"), &self.active.hex())?;
        }
        self.retired.push(old);
        Ok(&self.active)
    }

    /// Forgets the retired keys `gone` finds; their ids.
    fn forget_retired(&mut self, gone: impl Fn(&str) -> bool) -> HostrixResult<Vec<String>> {
        let ids: Vec<String> = self.retired.iter().map(|k| k.id.clone()).collect();
        let ids: Vec<String> = ids.into_iter().filter(|id| gone(id)).collect();
        for id in &ids {
            if let Some(dir) = &self.dir {
                match std::fs::remove_file(dir.join(retired_file(id))) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
            self.retired.retain(|key| key.id != *id);
        }
        Ok(ids)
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

    /// Wraps a data key with the active key, whose id is answered first.
    fn wrap(&self, key: &[u8; 32]) -> HostrixResult<(String, String)> {
        let id = &self.active.id;
        let wrapped = encrypt(&self.active.key, key, &Self::wrap_aad(id))?;
        Ok((id.clone(), wrapped))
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

/// When a secret is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// To the commands that build the application.
    Build,
    /// To its instances.
    Run,
}

/// When a secret is given: to the builds, to the instances, or both. Unless
/// decided otherwise, to the instances only: a build has no use for the
/// password of a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uses {
    /// Given to the builds.
    pub build: bool,
    /// Given to the instances.
    pub run: bool,
}

impl Default for Uses {
    fn default() -> Self {
        Uses {
            build: false,
            run: true,
        }
    }
}

impl Uses {
    /// Given at these stages: one at least.
    pub fn of(stages: &[Stage]) -> HostrixResult<Self> {
        if stages.is_empty() {
            return Err(HostrixError::invalid(
                "a secret is given to the builds, to the instances, or both: \
                 `at` holds `build`, `run`, or both",
            ));
        }
        Ok(Uses {
            build: stages.contains(&Stage::Build),
            run: stages.contains(&Stage::Run),
        })
    }

    /// Whether it is given at `stage`.
    pub fn at(self, stage: Stage) -> bool {
        match stage {
            Stage::Build => self.build,
            Stage::Run => self.run,
        }
    }

    /// The stages it is given at.
    pub fn stages(self) -> Vec<Stage> {
        [Stage::Build, Stage::Run]
            .into_iter()
            .filter(|stage| self.at(*stage))
            .collect()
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
    /// How many of those that were replaced can still be restored: not
    /// revoked.
    pub replaced: usize,
    /// When it is given.
    pub at: Vec<Stage>,
    /// Whether its newest version was revoked: it is given to nothing
    /// until it is set again.
    pub revoked: bool,
}

/// A version of a secret: never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    /// Its number.
    pub version: i64,
    /// When it was set.
    pub set_at: hostrix_core::clock::Timestamp,
    /// By whom.
    pub set_by: Option<UserId>,
    /// Whether it was revoked: its value is erased.
    pub revoked: bool,
}

/// Something that happened to a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// What: `set`, `restore`, `revoke`, `delete`, `use`.
    pub action: String,
    /// The version it happened to, when it is one.
    pub version: Option<i64>,
    /// What else there is to know.
    pub note: String,
    /// When.
    pub at: hostrix_core::clock::Timestamp,
    /// By whom.
    pub by: Option<UserId>,
}

/// The instances of an environment hold a version of a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// The environment; `shop/production` for a secret of a project.
    pub environment: String,
    /// The version its instances were last started with.
    pub version: i64,
    /// Since when.
    pub since: hostrix_core::clock::Timestamp,
    /// Whether that version was revoked since: they hold it until they are
    /// started again.
    pub revoked: bool,
}

/// Everything known of a secret but its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretHistory {
    /// Its name.
    pub name: String,
    /// When it is given.
    pub at: Vec<Stage>,
    /// The versions kept, newest first.
    pub versions: Vec<VersionInfo>,
    /// The environments whose instances hold it.
    pub held: Vec<Held>,
    /// What happened to it, newest first.
    pub history: Vec<HistoryEntry>,
}

/// Which versions to revoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revoke {
    /// This one.
    Version(i64),
    /// Every version before the newest.
    Older,
    /// Every version, the newest too: the secret is given to nothing until
    /// it is set again.
    All,
}

/// What a revocation did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revoked {
    /// The versions revoked now.
    pub versions: Vec<i64>,
    /// The environments whose instances still hold a revoked version:
    /// start them again.
    pub held_by: Vec<String>,
}

/// What comes before the name of a secret that the project of an application
/// gives it.
const OF_PROJECT: &str = "project:";

/// The secrets given at a stage, by variable: their names and versions,
/// never a value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// By variable: the name of the secret it comes from (`TOKEN`,
    /// `TOKEN@staging`, or `project:TOKEN`) and its version.
    pub given: BTreeMap<String, (String, i64)>,
    /// The variables not given because their secret was revoked.
    pub revoked: BTreeSet<String>,
}

impl Names {
    /// The variables given.
    pub fn variables(&self) -> BTreeSet<String> {
        self.given.keys().cloned().collect()
    }

    /// The variables given by the project of the application.
    pub fn of_project(&self) -> BTreeSet<String> {
        let shared = |(name, _): &&(String, i64)| name.starts_with(OF_PROJECT);
        let shared = self.given.iter().filter(|(_, from)| shared(from));
        shared.map(|(variable, _)| variable.clone()).collect()
    }

    /// Leaves out what the project gives and the application has of its `own`.
    pub fn yield_to(&mut self, own: &BTreeSet<String>) {
        for variable in self.of_project().intersection(own) {
            self.given.remove(variable);
        }
    }

    /// The secrets given, with their versions.
    pub fn versions(&self) -> Vec<(String, i64)> {
        self.given.values().cloned().collect()
    }
}

/// The secrets given at a stage, with their values.
#[derive(Clone, Default)]
pub struct Given {
    /// The values, by variable.
    pub values: BTreeMap<String, String>,
    /// Where they come from.
    pub names: Names,
}

impl Given {
    /// Leaves out what the project gives and the application has of its `own`.
    pub fn yield_to(&mut self, own: &BTreeSet<String>) {
        self.names.yield_to(own);
        let given = &self.names.given;
        self.values
            .retain(|variable, _| given.contains_key(variable));
    }
}

/// Never a value.
impl std::fmt::Debug for Given {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Given")
            .field("names", &self.names)
            .finish_non_exhaustive()
    }
}

/// The secrets of the applications, sealed in the database.
#[derive(Debug, Clone)]
pub struct Vault {
    stores: Stores,
    keyring: Arc<RwLock<Keyring>>,
    /// Held by what writes something wrapped, and alone by what replaces the
    /// master key: nothing is wrapped by a key on its way out.
    turning: Arc<tokio::sync::RwLock<()>>,
    masks: Masks,
}

/// The name of `record`, as `app` is given it.
fn source(app: AppId, record: &hostrix_database::models::SecretRecord) -> String {
    let project = if record.app == app { "" } else { OF_PROJECT };
    format!("{project}{}", record.name)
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
            turning: Arc::default(),
            masks: Masks::default(),
        }
    }

    /// The same vault, telling `masks` every value it gives to instances:
    /// what writes the lines of the applications hides them.
    pub fn masking(mut self, masks: Masks) -> Self {
        self.masks = masks;
        self
    }

    /// The key that encrypts `name`, kept outside of the secrets of the
    /// applications (the objects of a bucket): made the first time, wrapped
    /// by the master key, and wrapped again when that one is replaced.
    pub async fn data_key(&self, name: &str) -> HostrixResult<Secret<[u8; 32]>> {
        let keyring = || {
            let keyring = self.keyring.read();
            keyring
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        };
        loop {
            let _reading = self.turning.read().await;
            if let Some(key) = self.stores.objects().data_key(name).await? {
                return keyring()
                    .data_key(&key.key_id, &key.wrapped_key)
                    .map(Secret::new);
            }
            let (key_id, wrapped_key) = keyring().wrap(&random()?)?;
            let key = hostrix_database::models::DataKey {
                name: name.to_owned(),
                key_id,
                wrapped_key,
                created_at: chrono::DateTime::default(),
            };
            match self.stores.objects().add_data_key(key).await {
                Err(error) if error.kind() != ErrorKind::Conflict => return Err(error),
                // Read as it is kept.
                _ => {}
            }
        }
    }

    /// What HOSTRIX and the instances of `app` alone know: with it, an
    /// application tells a call of HOSTRIX from one of anybody else.
    pub async fn call_token(&self, app: AppId) -> HostrixResult<Secret<String>> {
        let key = self.data_key("calls to the applications").await?;
        // What is hashed has one length only, and ends with the key: nothing
        // can be added to it.
        let mut hash = Sha256::new();
        hash.update(key.expose());
        hash.update(app.as_uuid().as_bytes());
        hash.update(key.expose());
        let digest = hash.finalize();
        Ok(Secret::new(
            digest.iter().map(|b| format!("{b:02x}")).collect(),
        ))
    }

    /// Forgets the key that encrypts `name`: nothing reads it any more,
    /// here nor in a copy made elsewhere.
    pub async fn forget_data_key(&self, name: &str) -> HostrixResult<()> {
        let _writing = self.turning.read().await;
        self.stores.objects().forget_data_key(name).await
    }

    /// Tells the masks what the instances that run were given: those of
    /// every environment with a release. For a server that starts while
    /// instances run; how many values.
    pub async fn mask_what_runs(&self) -> HostrixResult<usize> {
        let mut count = 0;
        for app in self.stores.apps().list().await? {
            for environment in self.stores.environments().of_app(app.id).await? {
                if environment.current_release.is_some() {
                    count += self
                        .give(app.id, &environment.name, Stage::Run)
                        .await?
                        .values
                        .len();
                }
            }
        }
        Ok(count)
    }

    fn keyring(&self) -> std::sync::RwLockReadGuard<'_, Keyring> {
        self.keyring
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn seal_next(
        &self,
        app: AppId,
        name: &str,
        value: &str,
        by: Option<UserId>,
    ) -> HostrixResult<i64> {
        if value.len() > MAX_VALUE {
            return Err(HostrixError::invalid(format!(
                "a secret holds at most {} KiB",
                MAX_VALUE / 1024
            )));
        }
        let _writing = self.turning.read().await;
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

    /// Sets `name` of `app` to `value`: a new version.
    pub async fn set(
        &self,
        app: AppId,
        name: &str,
        value: &Secret<String>,
        by: Option<UserId>,
    ) -> HostrixResult<i64> {
        let version = self.seal_next(app, name, value.expose(), by).await?;
        self.stores
            .secrets()
            .record(app, name, "set", Some(version), "", by)
            .await?;
        Ok(version)
    }

    /// Decides when `name` is given: to the builds, to the instances, or
    /// both.
    pub async fn set_use(
        &self,
        app: AppId,
        name: &str,
        uses: Uses,
        by: Option<UserId>,
    ) -> HostrixResult<()> {
        if self.stores.secrets().latest(app, name).await?.is_none() {
            return Err(HostrixError::not_found("secret", name));
        }
        if self.uses(app).await?.get(name).copied().unwrap_or_default() == uses {
            return Ok(());
        }
        self.stores
            .secrets()
            .set_use(app, name, uses.build, uses.run, by)
            .await?;
        let note = match (uses.build, uses.run) {
            (true, true) => "build, run",
            (true, false) => "build",
            _ => "run",
        };
        self.stores
            .secrets()
            .record(app, name, "use", None, note, by)
            .await?;
        Ok(())
    }

    /// When the secrets of `app` are given, for those it was decided for.
    async fn uses(&self, app: AppId) -> HostrixResult<BTreeMap<String, Uses>> {
        Ok(self
            .stores
            .secrets()
            .uses(app)
            .await?
            .into_iter()
            .map(|u| {
                (
                    u.name,
                    Uses {
                        build: u.build,
                        run: u.run,
                    },
                )
            })
            .collect())
    }

    /// The value of `name` of `app` (its newest version).
    pub async fn get(&self, app: AppId, name: &str) -> HostrixResult<Secret<String>> {
        // The key it is wrapped with is not forgotten before it is opened.
        let _reading = self.turning.read().await;
        let record = self
            .stores
            .secrets()
            .latest(app, name)
            .await?
            .ok_or_else(|| HostrixError::not_found("secret", name))?;
        if record.revoked() {
            return Err(revoked_error(name));
        }
        self.keyring()
            .open_secret(app, name, record.version, &sealed(&record))
    }

    /// The secrets of `app`: names and versions, never values.
    pub async fn list(&self, app: AppId) -> HostrixResult<Vec<SecretInfo>> {
        let records = self.stores.secrets().of_app(app).await?;
        let uses = self.uses(app).await?;
        let mut infos: Vec<SecretInfo> = Vec::new();
        for record in records {
            match infos.last_mut() {
                Some(info) if info.name == record.name => {
                    info.versions += 1;
                    info.replaced += usize::from(!record.revoked());
                }
                _ => infos.push(SecretInfo {
                    at: uses.get(&record.name).copied().unwrap_or_default().stages(),
                    revoked: record.revoked(),
                    name: record.name.clone(),
                    version: record.version,
                    updated_at: record.created_at,
                    updated_by: record.created_by,
                    versions: 1,
                    replaced: 0,
                }),
            }
        }
        Ok(infos)
    }

    /// Everything known of `name` but its value: its versions, what holds
    /// it, what happened to it.
    pub async fn history(&self, app: AppId, name: &str) -> HostrixResult<SecretHistory> {
        let secrets = self.stores.secrets();
        let versions = secrets.versions(app, name).await?;
        let events = secrets.history(app, name).await?;
        if versions.is_empty() && events.is_empty() {
            return Err(HostrixError::not_found("secret", name));
        }
        let at = self.uses(app).await?.get(name).copied().unwrap_or_default();
        let held = self.held(app, name, &versions).await?;
        Ok(SecretHistory {
            name: name.to_owned(),
            at: at.stages(),
            versions: versions
                .iter()
                .map(|record| VersionInfo {
                    version: record.version,
                    set_at: record.created_at,
                    set_by: record.created_by,
                    revoked: record.revoked(),
                })
                .collect(),
            held,
            history: events
                .into_iter()
                .map(|event| HistoryEntry {
                    action: event.action,
                    version: event.version,
                    note: event.note,
                    at: event.at,
                    by: event.by,
                })
                .collect(),
        })
    }

    /// The environments whose instances hold `name`, those still there; for a
    /// secret of a project, those of all its applications
    /// (`shop/production`).
    async fn held(
        &self,
        holder: AppId,
        name: &str,
        versions: &[hostrix_database::models::SecretRecord],
    ) -> HostrixResult<Vec<Held>> {
        // Of the application, or of a project: a vault is one or the other.
        let project = ProjectId::from_uuid(*holder.as_uuid());
        let homes = self.stores.organizations().apps_of_project(project).await?;
        let mut held = Vec::new();
        if homes.is_empty() {
            held = self.held_in(holder, name, versions).await?;
        }
        for home in homes {
            let app = self.stores.apps().get(home.app).await?.name;
            let given = format!("{OF_PROJECT}{name}");
            for mut one in self.held_in(home.app, &given, versions).await? {
                one.environment = format!("{app}/{}", one.environment);
                held.push(one);
            }
        }
        held.sort_by(|a, b| a.environment.cmp(&b.environment));
        Ok(held)
    }

    /// The environments of `app` whose instances were given `name`.
    async fn held_in(
        &self,
        app: AppId,
        name: &str,
        versions: &[hostrix_database::models::SecretRecord],
    ) -> HostrixResult<Vec<Held>> {
        let environments = self.stores.environments().of_app(app).await?;
        let environments: BTreeSet<String> = environments.into_iter().map(|e| e.name).collect();
        let given = self.stores.secrets().given(app).await?;
        Ok(given
            .into_iter()
            .filter(|given| given.name == name && environments.contains(&given.environment))
            .map(|given| Held {
                // A version forgotten since is as good as revoked: nothing
                // gives it any more.
                revoked: versions
                    .iter()
                    .find(|record| record.version == given.version)
                    .is_none_or(|record| record.revoked()),
                environment: given.environment,
                version: given.version,
                since: given.at,
            })
            .collect())
    }

    /// The version `name` had before the newest one, whose value is still kept.
    pub async fn before(&self, app: AppId, name: &str) -> HostrixResult<i64> {
        let versions = self.stores.secrets().versions(app, name).await?;
        if versions.is_empty() {
            return Err(HostrixError::not_found("secret", name));
        }
        let mut older = versions.iter().skip(1);
        let kept = older.find(|record| !record.revoked());
        kept.map(|record| record.version).ok_or_else(|| {
            HostrixError::Conflict(format!("no earlier value of {name} is kept: set it again"))
        })
    }

    /// Sets `name` to the value its `version` had: a new version, the
    /// value never leaving the vault.
    pub async fn restore(
        &self,
        app: AppId,
        name: &str,
        version: i64,
        by: Option<UserId>,
    ) -> HostrixResult<i64> {
        let reading = self.turning.read().await;
        let versions = self.stores.secrets().versions(app, name).await?;
        if versions.is_empty() {
            return Err(HostrixError::not_found("secret", name));
        }
        let record = versions
            .iter()
            .find(|record| record.version == version)
            .ok_or_else(|| {
                HostrixError::not_found(
                    "version",
                    format!("{version} of {name} (the last {VERSIONS_KEPT} are kept)"),
                )
            })?;
        if record.revoked() {
            return Err(HostrixError::Conflict(format!(
                "version {version} of {name} was revoked: its value is gone"
            )));
        }
        if versions
            .first()
            .is_some_and(|newest| newest.version == version)
        {
            return Err(HostrixError::Conflict(format!(
                "version {version} of {name} is the current one"
            )));
        }
        let value = self
            .keyring()
            .open_secret(app, name, version, &sealed(record))?;
        drop(reading);
        let restored = self.seal_next(app, name, value.expose(), by).await?;
        self.stores
            .secrets()
            .record(
                app,
                name,
                "restore",
                Some(restored),
                format!("from version {version}"),
                by,
            )
            .await?;
        Ok(restored)
    }

    /// Revokes versions of `name`: their values are erased for good, and
    /// nothing is given them any more. A secret whose newest version is
    /// revoked is given to nothing until it is set again. What already
    /// runs keeps what it was given: the answer says where.
    pub async fn revoke(
        &self,
        app: AppId,
        name: &str,
        which: Revoke,
        by: Option<UserId>,
    ) -> HostrixResult<Revoked> {
        let _writing = self.turning.read().await;
        let secrets = self.stores.secrets();
        let versions = secrets.versions(app, name).await?;
        let Some(newest) = versions.first().map(|record| record.version) else {
            return Err(HostrixError::not_found("secret", name));
        };
        if let Revoke::Version(version) = which
            && !versions.iter().any(|record| record.version == version)
        {
            return Err(HostrixError::not_found(
                "version",
                format!("{version} of {name} (the last {VERSIONS_KEPT} are kept)"),
            ));
        }
        let mut revoked = Vec::new();
        for record in versions {
            let version = record.version;
            let asked = match which {
                Revoke::Version(one) => version == one,
                Revoke::Older => version != newest,
                Revoke::All => true,
            };
            if asked && secrets.revoke(record).await? {
                secrets
                    .record(app, name, "revoke", Some(version), "", by)
                    .await?;
                revoked.push(version);
            }
        }
        let versions = secrets.versions(app, name).await?;
        let held_by = self
            .held(app, name, &versions)
            .await?
            .into_iter()
            .filter(|held| held.revoked)
            .map(|held| held.environment)
            .collect();
        Ok(Revoked {
            versions: revoked,
            held_by,
        })
    }

    /// The secret each variable comes from at `stage` in `environment`:
    /// those of the project, replaced by those of every environment (`NAME`),
    /// replaced by those of this one (`NAME@environment`), but those not
    /// given at this stage. Nothing is decrypted.
    async fn resolve(
        &self,
        app: AppId,
        environment: &str,
        stage: Stage,
    ) -> HostrixResult<(
        BTreeMap<String, hostrix_database::models::SecretRecord>,
        BTreeSet<String>,
    )> {
        let home = self.stores.organizations().home_of(app).await?;
        let project = home.map(|home| home.project.vault());
        let mut found = BTreeMap::new();
        let mut uses = BTreeMap::new();
        for holder in project.into_iter().chain([app]) {
            let mut shared = BTreeMap::new();
            let mut own = BTreeMap::new();
            // By name, the newest version first: the first met is the current.
            for record in self.stores.secrets().of_app(holder).await? {
                let (variable, into) = match record.name.split_once('@') {
                    None => (record.name.clone(), &mut shared),
                    Some((variable, scope)) if scope == environment => {
                        (variable.to_owned(), &mut own)
                    }
                    Some(_) => continue,
                };
                into.entry(variable).or_insert(record);
            }
            found.append(&mut shared);
            found.append(&mut own);
            uses.insert(holder, self.uses(holder).await?);
        }
        let mut revoked = BTreeSet::new();
        found.retain(|variable, record| {
            let decided = uses.get(&record.app).and_then(|of| of.get(&record.name));
            if !decided.copied().unwrap_or_default().at(stage) {
                return false;
            }
            if record.revoked() {
                revoked.insert(variable.clone());
                return false;
            }
            true
        });
        Ok((found, revoked))
    }

    /// The variables the secrets of `app` give at `stage` in `environment`,
    /// with where they come from: nothing is decrypted.
    pub async fn names(&self, app: AppId, environment: &str, stage: Stage) -> HostrixResult<Names> {
        let (records, revoked) = self.resolve(app, environment, stage).await?;
        Ok(Names {
            given: records
                .into_iter()
                .map(|(variable, record)| {
                    let from = (source(app, &record), record.version);
                    (variable, from)
                })
                .collect(),
            revoked,
        })
    }

    /// The secrets of `app` given at `stage` in `environment`, decrypted:
    /// ask for them only when they are about to be used.
    pub async fn give(&self, app: AppId, environment: &str, stage: Stage) -> HostrixResult<Given> {
        let _reading = self.turning.read().await;
        let (records, revoked) = self.resolve(app, environment, stage).await?;
        let keyring = self.keyring().clone();
        let mut given = Given {
            names: Names {
                revoked,
                ..Names::default()
            },
            ..Given::default()
        };
        for (variable, record) in records {
            let value =
                keyring.open_secret(record.app, &record.name, record.version, &sealed(&record))?;
            given
                .values
                .insert(variable.clone(), value.expose().clone());
            given
                .names
                .given
                .insert(variable, (source(app, &record), record.version));
        }
        // What an instance is given, it may print: hidden in its lines.
        if stage == Stage::Run {
            self.masks.add(app, given.values.values().cloned());
            // The address of a database is not printed as it is kept: the
            // name of the server is another there. Its password is the same.
            let passwords = given.values.values();
            let passwords = passwords.filter_map(|value| password_in(value));
            let passwords: Vec<String> = passwords.map(str::to_owned).collect();
            self.masks.add(app, passwords);
        }
        Ok(given)
    }

    /// The instances of `environment` were just started with `names`:
    /// remembered, to say what holds a version when it is revoked.
    pub async fn remember_given(
        &self,
        app: AppId,
        environment: &str,
        names: &Names,
    ) -> HostrixResult<()> {
        self.stores
            .secrets()
            .set_given(app, environment, &names.versions())
            .await
    }

    /// The newest value of every secret of `app` given to its instances in
    /// production.
    pub async fn values(&self, app: AppId) -> HostrixResult<BTreeMap<String, String>> {
        self.values_for(app, "production").await
    }

    /// The values the instances of `app` are given in `environment`.
    pub async fn values_for(
        &self,
        app: AppId,
        environment: &str,
    ) -> HostrixResult<BTreeMap<String, String>> {
        Ok(self.give(app, environment, Stage::Run).await?.values)
    }

    /// Forgets `name` of `app`, every version; whether it was there. Its
    /// history stays.
    pub async fn delete(&self, app: AppId, name: &str, by: Option<UserId>) -> HostrixResult<bool> {
        let _writing = self.turning.read().await;
        if self.stores.secrets().delete(app, name).await? == 0 {
            return Ok(false);
        }
        self.stores
            .secrets()
            .record(app, name, "delete", None, "", by)
            .await?;
        Ok(true)
    }

    /// Makes `key` (or a new key) the master key and wraps every data key
    /// again with it; the values stay as they are. The one before is kept
    /// aside, for the backups made with it, until
    /// [`forget_retired`](Self::forget_retired).
    pub async fn rotate_master_key(&self, key: Option<MasterKey>) -> HostrixResult<Rotated> {
        let _alone = self.turning.write().await;
        // Dated before it is replaced.
        self.dated().await?;
        let (before, id) = {
            let mut keyring = self
                .keyring
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = keyring.active().id().to_owned();
            (before, keyring.rotate(key)?.id().to_owned())
        };
        let wrapped = self.wrap_again().await?;
        self.dated().await?;
        tracing::info!(wrapped, key = id, "master key of the secrets rotated");
        Ok(Rotated {
            id,
            before,
            wrapped,
        })
    }

    /// Finishes what a stop interrupted, and wraps with the master key of now
    /// what a backup brought back; how many keys. At each start.
    pub async fn settle(&self) -> HostrixResult<usize> {
        let _alone = self.turning.write().await;
        let wrapped = self.wrap_again().await?;
        self.dated().await?;
        Ok(wrapped)
    }

    /// Remembers since when the master key is in use.
    async fn dated(&self) -> HostrixResult<()> {
        let keyring = self.keyring().clone();
        let name = format!("{SINCE}{}", keyring.active().id());
        if self.stores.objects().data_key(&name).await?.is_some() {
            return Ok(());
        }
        let (key_id, wrapped_key) = keyring.wrap(&random()?)?;
        let key = hostrix_database::models::DataKey {
            name,
            key_id,
            wrapped_key,
            created_at: DateTime::default(),
        };
        self.stores.objects().add_data_key(key).await
    }

    async fn wrap_again(&self) -> HostrixResult<usize> {
        let keyring = self.keyring().clone();
        let mut count = 0;
        for record in self.stores.secrets().all().await? {
            // A revoked version has no data key left to wrap.
            if record.revoked() || record.key_id == keyring.active().id() {
                continue;
            }
            let fresh = match keyring.rewrap(&sealed(&record)) {
                Ok(fresh) => fresh,
                Err(error) => {
                    // The others are not left behind for it.
                    tracing::error!(%error, secret = record.name, app = %record.app, "a secret does not open");
                    continue;
                }
            };
            let mut record = record;
            record.key_id = fresh.key_id;
            record.wrapped_key = fresh.wrapped_key;
            self.stores.secrets().update(record).await?;
            count += 1;
        }
        for mut key in self.stores.objects().data_keys().await? {
            if key.key_id == keyring.active().id() {
                continue;
            }
            let plain = match keyring.data_key(&key.key_id, &key.wrapped_key) {
                Ok(plain) => plain,
                Err(error) => {
                    tracing::error!(%error, key = key.name, "a key does not open");
                    continue;
                }
            };
            (key.key_id, key.wrapped_key) = keyring.wrap(&plain)?;
            count += usize::from(!key.name.starts_with(SINCE));
            self.stores.objects().rewrap_data_key(key).await?;
        }
        Ok(count)
    }

    /// The ids of the master keys that wrap something, once for each.
    async fn wrapping(&self) -> HostrixResult<Vec<String>> {
        let secrets = self.stores.secrets().all().await?;
        let secrets = secrets.into_iter().filter(|r| !r.revoked());
        let mut ids: Vec<String> = secrets.map(|r| r.key_id).collect();
        let keys = self.stores.objects().data_keys().await?;
        let keys = keys.into_iter().filter(|k| !k.name.starts_with(SINCE));
        ids.extend(keys.map(|k| k.key_id));
        Ok(ids)
    }

    /// The master keys: the one of now, then those replaced, the last one
    /// replaced first.
    pub async fn master_keys(&self) -> HostrixResult<Vec<MasterKeyInfo>> {
        let wrapping = self.wrapping().await?;
        let mut dated: Vec<(String, DateTime<Utc>)> = self
            .stores
            .objects()
            .data_keys()
            .await?
            .into_iter()
            .filter_map(|k| Some((k.name.strip_prefix(SINCE)?.to_owned(), k.created_at)))
            .collect();
        dated.sort_by_key(|(_, at)| *at);
        let at = |id: &str| dated.iter().position(|(dated, _)| dated == id);
        let keyring = self.keyring().clone();
        let info = |key: &MasterKey, active: bool| MasterKeyInfo {
            id: key.id.clone(),
            active,
            // One is replaced when the next one comes; what is not known is
            // of now, and kept the longest.
            since: at(&key.id)
                .and_then(|n| dated.get(n + usize::from(!active)))
                .map_or_else(|| self.stores.now(), |(_, at)| *at),
            wraps: wrapping.iter().filter(|id| **id == key.id).count(),
        };
        let mut all: Vec<_> = keyring.retired.iter().map(|k| info(k, false)).collect();
        all.sort_by_key(|key| std::cmp::Reverse(key.since));
        all.insert(0, info(keyring.active(), true));
        Ok(all)
    }

    /// Forgets the master keys replaced before `before`, or all of them:
    /// the secrets of a backup made with one of them open no more. One that
    /// still wraps something stays. Their ids.
    pub async fn forget_retired(
        &self,
        before: Option<DateTime<Utc>>,
    ) -> HostrixResult<Vec<String>> {
        let _alone = self.turning.write().await;
        let gone: BTreeSet<String> = self
            .master_keys()
            .await?
            .into_iter()
            .filter(|k| !k.active && k.wraps == 0 && before.is_none_or(|before| k.since < before))
            .map(|k| k.id)
            .collect();
        if gone.is_empty() {
            return Ok(Vec::new());
        }
        let ids = self
            .keyring
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .forget_retired(|id| gone.contains(id))?;
        for id in &ids {
            let name = format!("{SINCE}{id}");
            self.stores.objects().forget_data_key(&name).await?;
        }
        tracing::info!(?ids, "master keys replaced, forgotten");
        Ok(ids)
    }
}

#[cfg(test)]
mod tests;
