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

use hostrix_core::prelude::*;
pub use memoire_orm;
pub mod audit;
pub mod migrations;
pub mod models;
pub mod stores;
use nuage::{Embedded, Encryption, EngineOptions};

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
        }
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
        let engine_options = EngineOptions {
            cache_bytes: usize::try_from(options.cache_mb)
                .unwrap_or(64)
                .saturating_mul(1 << 20),
            encryption: Some(encryption),
            sync: options.sync,
            name: "hostrix".into(),
            ..EngineOptions::default()
        };
        let db = Embedded::open_with(&options.dir, engine_options).map_err(|e| {
            db_error(e).context(format!("opening the database in {}", options.dir.display()))
        })?;
        tracing::info!(dir = %options.dir.display(), key_generated, "database open (encrypted)");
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

    /// Where the database is.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether this start made the key file.
    pub fn key_was_generated(&self) -> bool {
        self.key_generated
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

/// A Memoire error as a HOSTRIX error.
pub fn db_error(e: memoire_orm::Error) -> HostrixError {
    use memoire_orm::Error as E;
    match e {
        E::NotFound => HostrixError::not_found("row", "the requested row"),
        E::UniqueViolation { .. } | E::TableExists(_) => HostrixError::Conflict(e.to_string()),
        E::Conflict(_) | E::StaleRow { .. } => HostrixError::Conflict(e.to_string()),
        E::Validation(_) | E::Constraint(_) | E::UnexpectedNull { .. } => {
            HostrixError::invalid(e.to_string())
        }
        E::NoSuchTable(table) => HostrixError::not_found("table", table),
        E::Pool(_) => HostrixError::Unavailable(e.to_string()),
        E::Unsupported(_) => HostrixError::NotImplemented(e.to_string()),
        other => HostrixError::other(format!("database: {other}")),
    }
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
            ErrorKind::Conflict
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
}
