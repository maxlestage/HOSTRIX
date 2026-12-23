//! # HOSTRIX database
//!
//! HOSTRIX keeps its state (applications, deployments, releases, users…) in a
//! nuage database embedded in `hostrixd`: one directory on the VPS, pages
//! encrypted with XTS-AES-256, a write-ahead log synced at each commit, and
//! instant snapshots. It is used through Memoire's models and queries.
//!
//! The database is always encrypted. Its key is, in this order: the one given
//! (`[database] encryption_key`, better as `HOSTRIX_DATABASE__ENCRYPTION_KEY`),
//! or the key file next to the data, made at the first start (`0600`). The
//! key file protects the copies and backups that leave the VPS; give the key
//! yourself to keep it out of the VPS entirely.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> hostrix_core::HostrixResult<()> {
//! use hostrix_database::{Database, DatabaseOptions};
//!
//! let dir = tempfile::tempdir()?;
//! let db = Database::open(DatabaseOptions::new(dir.path().join("db"), dir.path().join("db.key")))?;
//! assert!(db.key_was_generated());
//! assert!(db.tables().await?.is_empty());
//! # Ok(()) }
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

use hostrix_contracts::prelude::*;
pub use memoire_orm;
pub mod audit;
pub mod capabilities;
pub mod migrations;
pub mod models;
pub mod stores;
use nuage::engine::backup::{BackupStore, MirrorStore};
use nuage::{BackupOptions, DirectoryStore, Embedded, Encryption, Engine, EngineOptions};

/// How to open the database.
#[derive(Debug, Clone)]
pub struct DatabaseOptions {
    /// The directory of the database.
    pub dir: PathBuf,
    /// The key or passphrase, when given; otherwise the key file is used.
    pub encryption_key: Option<Secret<String>>,
    /// The file of the key, made at the first start when no key is given.
    pub key_file: PathBuf,
    /// Mebibytes of pages kept in memory.
    pub cache_mb: u32,
    /// Sync the log at each commit (only tests turn it off).
    pub sync: bool,
    /// Where the database is backed up, if it is.
    pub backup: Option<BackupSettings>,
    /// The other servers that keep it, if there are.
    pub replication: Option<Replication>,
}

/// Where the database is kept besides this server: by a majority of others.
/// It is a place of its backups that comes before the one of
/// [`BackupSettings`], and the only one an empty database starts from.
#[derive(Clone)]
pub struct Replication(pub Arc<dyn BackupStore>);

impl std::fmt::Debug for Replication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Replication({})", self.0.describe())
    }
}

/// How the database is backed up: snapshots of its pages and the log since,
/// in a directory (another disk, a mounted volume), encrypted with its key.
///
/// At startup, an empty or missing database directory (a new disk, a
/// restored VPS) is restored from the backup before anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
    /// The directory of the backup.
    pub dir: PathBuf,
    /// Time between two snapshots; the log is sent in between.
    pub snapshot_every: Duration,
    /// Snapshots kept.
    pub keep_snapshots: usize,
    /// Refuse to start with an empty database when the backup holds nothing:
    /// a backup directory that points at the wrong place then stops the start
    /// instead of starting an empty HOSTRIX.
    pub restore_required: bool,
}

impl BackupSettings {
    /// Backups in `dir`: a snapshot each hour, seven kept.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            snapshot_every: Duration::from_secs(3600),
            keep_snapshots: 7,
            restore_required: false,
        }
    }
}

/// Where the backup is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    /// Where it goes (`None`: no backup).
    pub target: Option<String>,
    /// The last time everything reached the backup.
    pub last_at: Option<DateTime<Utc>>,
    /// The last snapshot.
    pub last_snapshot_at: Option<DateTime<Utc>>,
    /// Why the last round failed, if it did.
    pub last_error: Option<String>,
    /// The database was restored from the backup at this start.
    pub restored: bool,
    /// The database directory was empty and so was the backup: a new database.
    pub started_empty: bool,
}

/// What a backup directory holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    /// When its latest snapshot was taken.
    pub snapshot_at: Option<DateTime<Utc>>,
    /// The position in the log it reaches.
    pub reach: u64,
    /// It is encrypted.
    pub encrypted: bool,
}

fn from_millis(ms: i64) -> Option<DateTime<Utc>> {
    if ms <= 0 {
        None
    } else {
        DateTime::from_timestamp_millis(ms)
    }
}

impl DatabaseOptions {
    /// The database in `dir`, its key in `key_file`, 64 MiB of cache.
    pub fn new(dir: impl Into<PathBuf>, key_file: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            encryption_key: None,
            key_file: key_file.into(),
            cache_mb: 64,
            sync: true,
            backup: None,
            replication: None,
        }
    }

    /// With a backup.
    pub fn backup(mut self, backup: BackupSettings) -> Self {
        self.backup = Some(backup);
        self
    }

    /// With a key (or a passphrase of at least 16 characters).
    pub fn key(mut self, key: Secret<String>) -> Self {
        self.encryption_key = Some(key);
        self
    }
}

/// The database of HOSTRIX.
#[derive(Debug)]
pub struct Database {
    db: Embedded,
    dir: PathBuf,
    key_generated: bool,
}

/// How long opening waits for the one who had the database to let it go.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

impl Database {
    /// Opens the database, creating it (and its key) at the first start.
    /// A wrong key is refused before anything is read.
    pub fn open(options: DatabaseOptions) -> HostrixResult<Self> {
        let (secret, key_generated) = match &options.encryption_key {
            Some(key) => (key.expose().clone(), false),
            None => read_or_make_key(&options.key_file)?,
        };
        let encryption = Encryption::parse(&secret)
            .map_err(|e| HostrixError::Config(format!("the database key: {e}")))?;
        std::fs::create_dir_all(&options.dir)
            .with_context(|| format!("creating {}", options.dir.display()))?;
        // An empty database starts from what the other servers keep, never
        // from a backup, that may hold what no majority had.
        if options.replication.is_some() && options.backup.is_some() && is_empty(&options.dir) {
            let mut first = options.clone();
            first.backup = None;
            Self::open(first)?.close()?;
        }
        let place: Option<Arc<dyn BackupStore>> = match (&options.replication, &options.backup) {
            (Some(others), Some(b)) => Some(Arc::new(MirrorStore::new(
                Arc::clone(&others.0),
                Arc::new(DirectoryStore::new(&b.dir)),
            ))),
            (Some(others), None) => Some(Arc::clone(&others.0)),
            (None, Some(b)) => Some(Arc::new(DirectoryStore::new(&b.dir))),
            (None, None) => None,
        };
        let backup = place.map(|place| {
            let settings = options.backup.clone();
            let settings = settings.unwrap_or_else(|| BackupSettings::new(""));
            BackupOptions {
                snapshot_every: settings.snapshot_every,
                keep_snapshots: settings.keep_snapshots.max(1),
                restore_when_empty: true,
                ..BackupOptions::new(place)
            }
        });
        let engine_options = EngineOptions {
            cache_bytes: usize::try_from(options.cache_mb)
                .unwrap_or(64)
                .saturating_mul(1 << 20),
            encryption: Some(encryption),
            sync: options.sync,
            name: "hostrix".into(),
            backup,
            ..EngineOptions::default()
        };
        let required = options.backup.as_ref().is_some_and(|b| b.restore_required);
        let open = || {
            if required {
                Engine::open_existing(&options.dir, engine_options.clone())
            } else {
                Engine::open(&options.dir, engine_options.clone())
            }
        };
        // Closed a moment ago (hostrixd starting again, its check at the
        // start), its lock may be held a little longer on a busy server.
        let since = std::time::Instant::now();
        let mut engine = open();
        while engine
            .as_ref()
            .is_err_and(|e| e.to_string().contains("is already open"))
            && since.elapsed() < LOCK_WAIT
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
            engine = open();
        }
        let db = Embedded::from_engine(engine.map_err(|e| {
            db_error(e).context(format!("opening the database in {}", options.dir.display()))
        })?);
        let status = db.engine().backup_status();
        if status.restored {
            tracing::warn!(
                from = status.restored_from.as_deref().unwrap_or_default(),
                "the database directory was empty: restored from the backup"
            );
        }
        tracing::info!(dir = %options.dir.display(), key_generated, backup = status.target.as_deref().unwrap_or("none"), "database open (encrypted)");
        Ok(Self {
            db,
            dir: options.dir,
            key_generated,
        })
    }

    /// The nuage database, for Memoire's models and queries.
    pub fn db(&self) -> &Embedded {
        &self.db
    }

    /// Runs `f` in a transaction. Memoire runs it again at once when
    /// another transaction changed the same table meanwhile, five times;
    /// with many writing at once, that is not always enough: it is tried
    /// again after a pause, longer each time and not the same for any two
    /// callers, so that they stop colliding.
    pub async fn transaction<T, F>(&self, mut f: F) -> memoire_orm::Result<T>
    where
        T: Send,
        F: for<'t> FnMut(
                &'t nuage::EmbeddedTransaction,
            ) -> memoire_orm::BoxFuture<'t, memoire_orm::Result<T>>
            + Send,
    {
        use memoire_orm::Database as _;
        let mut pause = Duration::from_millis(2);
        for _ in 0..CONFLICT_RETRIES {
            match self.db.transaction(&mut f).await {
                Err(e) if e.is_conflict() => {
                    tokio::time::sleep(pause + jitter(pause)).await;
                    pause = (pause * 2).min(Duration::from_millis(250));
                }
                outcome => return outcome,
            }
        }
        self.db.transaction(&mut f).await
    }

    /// Where the database is.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether this start made the key file.
    pub fn key_was_generated(&self) -> bool {
        self.key_generated
    }

    /// Sends everything committed to the backup now, with a new snapshot.
    /// When it returns, the backup holds every commit made before the call.
    pub async fn backup_now(&self) -> HostrixResult<()> {
        let engine = Arc::clone(self.db.engine());
        tokio::task::spawn_blocking(move || engine.backup_now(true))
            .await
            .map_err(|e| HostrixError::other(format!("the backup stopped: {e}")))?
            .map_err(|e| db_error(e).context("backing up the database"))
    }

    /// Sends everything committed to the other servers
    /// ([`DatabaseOptions::replication`]), and to them alone. When it
    /// returns, they hold every commit made before the call.
    pub async fn replicate(&self) -> HostrixResult<()> {
        let engine = Arc::clone(self.db.engine());
        let send = move || {
            let status = engine.backup_status();
            let sent = status.destinations.first().is_some_and(|others| {
                others.last_snapshot_at.is_some()
                    && others.error.is_none()
                    && others.shipped_lsn >= engine.stats().lsn
            });
            if sent {
                return Ok(());
            }
            // Only the parts of the log that are ended are sent.
            engine.checkpoint()?;
            engine.backup_to(0, false)
        };
        tokio::task::spawn_blocking(send)
            .await
            .map_err(|e| HostrixError::other(format!("the copy stopped: {e}")))?
            .map_err(|e| HostrixError::Unavailable(format!("the other servers: {e}")))
    }

    /// Writes a complete copy of the database to `dir` (a snapshot of it,
    /// restorable by itself with [`Database::restore`]), besides the
    /// backup. Answers the position of the copy in the log.
    pub async fn copy_to_dir(&self, dir: &Path) -> HostrixResult<u64> {
        let engine = Arc::clone(self.db.engine());
        let place = DirectoryStore::new(dir);
        tokio::task::spawn_blocking(move || engine.copy_to(&place))
            .await
            .map_err(|e| HostrixError::other(format!("the copy stopped: {e}")))?
            .map_err(|e| db_error(e).context("copying the database"))
    }

    /// Where the backup is.
    pub fn backup_report(&self) -> BackupReport {
        let s = self.db.engine().backup_status();
        BackupReport {
            target: s.target,
            last_at: s.last_at.and_then(from_millis),
            last_snapshot_at: s.last_snapshot_at.and_then(from_millis),
            last_error: if s.last_ok { None } else { s.last_error },
            restored: s.restored,
            started_empty: s.started_empty,
        }
    }

    /// Makes everything durable and stops the upkeep: the last call before
    /// the process ends.
    pub fn close(&self) -> HostrixResult<()> {
        self.db.engine().close().map_err(db_error)
    }

    /// What the backup in `dir` holds, `None` when it holds none.
    pub fn inspect_backup(dir: &Path) -> HostrixResult<Option<BackupSummary>> {
        let info = nuage::engine::backup::inspect(&DirectoryStore::new(dir))
            .map_err(|e| db_error(e).context(format!("reading the backup in {}", dir.display())))?;
        Ok(info.map(|i| BackupSummary {
            snapshot_at: from_millis(i.at),
            reach: i.reach,
            encrypted: i.encrypted,
        }))
    }

    /// Restores the backup in `backup_dir` into `options.dir`, which must be
    /// empty or missing, with the key of `options`, and closes it: what
    /// `hostrixd --restore` does before the daemon starts on it.
    pub fn restore(backup_dir: &Path, mut options: DatabaseOptions) -> HostrixResult<()> {
        let occupied = std::fs::read_dir(&options.dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        if occupied {
            return Err(HostrixError::Conflict(format!(
                "{} is not empty: move the database away before restoring a backup into it",
                options.dir.display()
            )));
        }
        let mut settings = BackupSettings::new(backup_dir);
        settings.restore_required = true;
        options.backup = Some(settings);
        let db = Self::open(options)?;
        db.close()
    }

    /// Reads every page and checks it (checksums, order of the keys, sizes,
    /// no page used twice): `Err` with the reason when something is wrong.
    /// Commits wait meanwhile.
    pub fn check_integrity(&self) -> HostrixResult<Result<(), String>> {
        let engine = self.db.engine();
        if engine.check_integrity().map_err(db_error)? {
            return Ok(Ok(()));
        }
        let (events, _) = engine.events();
        let reason = events
            .iter()
            .rev()
            .find_map(|e| {
                e.message
                    .strip_prefix("integrity check: ")
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "a page is damaged".to_owned());
        Ok(Err(reason))
    }

    /// The names of the tables.
    pub async fn tables(&self) -> HostrixResult<Vec<String>> {
        let mut names: Vec<String> = self
            .db
            .tables()
            .map_err(db_error)?
            .into_iter()
            .map(|t| t.name)
            .collect();
        names.sort();
        Ok(names)
    }
}

/// Whether nothing is in the folder `dir`, or it is not there.
fn is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).map_or(true, |mut entries| entries.next().is_none())
}

/// How many times a transaction in conflict is tried again, after a pause
/// (each try being itself up to five of Memoire's).
const CONFLICT_RETRIES: u32 = 8;

/// Up to `pause` more, different for each caller and each time.
fn jitter(pause: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    let fraction = hasher.finish() % 1000;
    pause.mul_f64(fraction as f64 / 1000.0)
}

/// A Memoire error as a HOSTRIX error.
pub fn db_error(e: memoire_orm::Error) -> HostrixError {
    use memoire_orm::Error as E;
    match e {
        E::NotFound => HostrixError::not_found("row", "the requested row"),
        E::UniqueViolation { .. } | E::TableExists(_) => HostrixError::Conflict(e.to_string()),
        // Other transactions kept changing the same table: busy, not wrong.
        E::Conflict(_) => HostrixError::Unavailable(format!(
            "the database is busy with other changes: try again ({e})"
        )),
        E::StaleRow { .. } => HostrixError::Conflict(e.to_string()),
        E::Validation(_) | E::Constraint(_) | E::UnexpectedNull { .. } => {
            HostrixError::invalid(e.to_string())
        }
        E::NoSuchTable(table) => HostrixError::not_found("table", table),
        E::Pool(_) => HostrixError::Unavailable(e.to_string()),
        E::Unsupported(_) => HostrixError::NotImplemented(e.to_string()),
        other if is_disk_full(&other.to_string()) => HostrixError::StorageFull(format!(
            "nothing can be written until room is made ({other})"
        )),
        other => HostrixError::other(format!("database: {other}")),
    }
}

/// Whether the database says the disk is full (its errors carry the one of
/// the system as text: ENOSPC, EDQUOT).
fn is_disk_full(message: &str) -> bool {
    message.contains("os error 28")
        || message.contains("No space left on device")
        || message.contains("os error 122")
        || message.contains("Disk quota exceeded")
}

/// Reads the key file, or makes it with a new random key (readable by its owner only).
fn read_or_make_key(path: &Path) -> HostrixResult<(String, bool)> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let key = text.trim().to_string();
            if key.is_empty() {
                return Err(HostrixError::Config(format!(
                    "the database key file {} is empty",
                    path.display()
                )));
            }
            Ok((key, false))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            let key = Encryption::generate_key();
            write_private(path, &key)
                .with_context(|| format!("writing the database key {}", path.display()))?;
            tracing::warn!(file = %path.display(), "a new database key was made: keep a copy of it, the backups cannot be read without it");
            Ok((key, true))
        }
        Err(e) => Err(HostrixError::from(e).context(format!("reading {}", path.display()))),
    }
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use memoire_orm::prelude::*;

    use super::Database;
    use super::*;

    #[test]
    fn a_full_disk_is_said_so() {
        for message in [
            "Nuage DB storage: write-ahead log: No space left on device (os error 28)",
            "pages: Disk quota exceeded (os error 122)",
        ] {
            assert!(is_disk_full(message), "{message}");
        }
        assert!(!is_disk_full("Nuage DB storage: checksum mismatch"));
    }

    #[derive(Model, Debug, Clone, PartialEq)]
    #[memoire(table = "notes")]
    struct Note {
        #[memoire(primary_key, auto_increment)]
        id: i64,
        text: String,
    }

    fn options(dir: &Path) -> DatabaseOptions {
        let mut o = DatabaseOptions::new(dir.join("db"), dir.join("secrets/db.key"));
        o.sync = false;
        o
    }

    #[tokio::test]
    async fn keeps_rows_across_restarts_with_its_key_file() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = Database::open(options(dir.path())).unwrap();
            assert!(db.key_was_generated());
            db.db().create_table_if_not_exists::<Note>().await.unwrap();
            Note {
                id: 0,
                text: "hello".into(),
            }
            .insert(db.db())
            .await
            .unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("secrets/db.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let db = Database::open(options(dir.path())).unwrap();
        assert!(!db.key_was_generated());
        assert_eq!(db.tables().await.unwrap(), ["notes"]);
        let notes = Note::query().all(db.db()).await.unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "hello");
    }

    #[tokio::test]
    async fn opening_waits_a_little_for_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let first = Database::open(options(dir.path())).unwrap();
        let leaving = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            first.close().unwrap();
        });
        let second = Database::open(options(dir.path())).unwrap();
        leaving.join().unwrap();
        // Not for ever: held for good, it is refused.
        let refused = Database::open(options(dir.path())).unwrap_err();
        assert!(refused.to_string().contains("already open"), "{refused}");
        second.close().unwrap();
    }

    #[tokio::test]
    async fn damaged_pages_are_found() {
        let dir = tempfile::tempdir().unwrap();
        {
            let db = Database::open(options(dir.path())).unwrap();
            db.db().create_table_if_not_exists::<Note>().await.unwrap();
            for i in 0..200 {
                Note {
                    id: 0,
                    text: format!("note number {i}, long enough to fill pages"),
                }
                .insert(db.db())
                .await
                .unwrap();
            }
            db.db().engine().checkpoint().unwrap();
            assert_eq!(db.check_integrity().unwrap(), Ok(()));
            db.close().unwrap();
        }
        // Bytes flipped in the middle of the page store (a disk that rots).
        let pages = dir.path().join("db/nuage.db");
        let mut bytes = std::fs::read(&pages).unwrap();
        let middle = bytes.len() / 2;
        for b in &mut bytes[middle..middle + 64] {
            *b ^= 0xff;
        }
        std::fs::write(&pages, bytes).unwrap();
        // It still opens: only the check finds it, and says where.
        let db = Database::open(options(dir.path())).unwrap();
        let reason = db.check_integrity().unwrap().unwrap_err();
        assert!(
            reason.contains("is damaged (its checksum does not match)"),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn refuses_a_wrong_key_and_never_stores_in_clear() {
        let dir = tempfile::tempdir().unwrap();
        let key = Secret::new(Encryption::generate_key());
        {
            let db = Database::open(options(dir.path()).key(key)).unwrap();
            db.db().create_table_if_not_exists::<Note>().await.unwrap();
            Note {
                id: 0,
                text: "a very secret note".into(),
            }
            .insert(db.db())
            .await
            .unwrap();
        }
        assert!(
            !dir.path().join("secrets/db.key").exists(),
            "a given key makes no key file"
        );
        for entry in walk(&dir.path().join("db")) {
            let bytes = std::fs::read(&entry).unwrap();
            let found = bytes.windows(10).any(|w| w == b"very secre");
            assert!(!found, "{} holds the note in clear", entry.display());
        }
        let wrong = Secret::new(Encryption::generate_key());
        let err = Database::open(options(dir.path()).key(wrong)).unwrap_err();
        assert!(err.to_string().contains("opening the database"), "{err}");
        let short =
            Database::open(options(dir.path()).key(Secret::new("short".into()))).unwrap_err();
        assert_eq!(short.kind(), ErrorKind::Config);
    }

    #[test]
    fn an_empty_key_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("secrets")).unwrap();
        std::fs::write(dir.path().join("secrets/db.key"), "\n").unwrap();
        let err = Database::open(options(dir.path())).unwrap_err();
        assert!(err.to_string().contains("is empty"));
    }

    #[test]
    fn maps_errors_to_kinds() {
        assert_eq!(
            db_error(memoire_orm::Error::NotFound).kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            db_error(memoire_orm::Error::Conflict("x".into())).kind(),
            ErrorKind::Unavailable
        );
        assert_eq!(
            db_error(memoire_orm::Error::Storage("disk".into())).kind(),
            ErrorKind::Internal
        );
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    fn with_backup(dir: &Path) -> DatabaseOptions {
        options(dir).backup(BackupSettings::new(dir.join("backups/database")))
    }

    async fn write_note(db: &Database, text: &str) {
        db.db().create_table_if_not_exists::<Note>().await.unwrap();
        Note {
            id: 0,
            text: text.into(),
        }
        .insert(db.db())
        .await
        .unwrap();
    }

    async fn texts(db: &Database) -> Vec<String> {
        Note::query()
            .all(db.db())
            .await
            .unwrap()
            .into_iter()
            .map(|n| n.text)
            .collect()
    }

    #[tokio::test]
    async fn a_lost_database_directory_is_restored_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("backups/database");
        assert_eq!(Database::inspect_backup(&backups).unwrap(), None);
        {
            let db = Database::open(with_backup(dir.path())).unwrap();
            let report = db.backup_report();
            assert!(report.started_empty && !report.restored);
            assert!(report.target.unwrap().ends_with("backups/database"));
            write_note(&db, "kept").await;
            db.backup_now().await.unwrap();
            let report = db.backup_report();
            assert!(report.last_snapshot_at.is_some() && report.last_error.is_none());
            db.close().unwrap();
        }
        let summary = Database::inspect_backup(&backups).unwrap().unwrap();
        assert!(summary.encrypted && summary.snapshot_at.is_some());

        // The disk of the database is lost; the key and the backup are not.
        std::fs::remove_dir_all(dir.path().join("db")).unwrap();
        let db = Database::open(with_backup(dir.path())).unwrap();
        assert!(db.backup_report().restored);
        assert_eq!(texts(&db).await, ["kept"]);
    }

    #[tokio::test]
    async fn a_backup_is_restored_into_an_empty_directory_only() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("backups/database");
        {
            let db = Database::open(with_backup(dir.path())).unwrap();
            write_note(&db, "one").await;
            write_note(&db, "two").await;
            db.backup_now().await.unwrap();
            db.close().unwrap();
        }
        let mut elsewhere = options(dir.path());
        elsewhere.dir = dir.path().join("restored");
        Database::restore(&backups, elsewhere.clone()).unwrap();
        let db = Database::open(elsewhere.clone()).unwrap();
        assert_eq!(texts(&db).await, ["one", "two"]);
        drop(db);

        let err = Database::restore(&backups, elsewhere).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conflict);

        // Another key cannot read it.
        let mut stranger = options(dir.path()).key(Secret::new(Encryption::generate_key()));
        stranger.dir = dir.path().join("stranger");
        assert!(Database::restore(&backups, stranger).is_err());
    }

    #[tokio::test]
    async fn an_empty_backup_stops_a_start_that_requires_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut o = with_backup(dir.path());
        if let Some(b) = o.backup.as_mut() {
            b.restore_required = true;
        }
        assert!(Database::open(o).is_err());
        assert!(
            std::fs::read_dir(dir.path().join("db"))
                .map(|mut d| d.next().is_none())
                .unwrap_or(true),
            "nothing was created"
        );
        let err = Database::restore(&dir.path().join("nothing"), options(dir.path()));
        assert!(err.is_err());
    }
}
