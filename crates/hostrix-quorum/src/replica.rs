//! The state of HOSTRIX, kept by a majority of the servers: its database
//! and the files beside it.
//!
//! The database (nuage) sends its log and its snapshots to a
//! [`Replica`], as it does to a backup: once [`Keeper::keep`] answers, what
//! was committed before is on a majority. The one elected next starts from
//! there ([`rebuild`]), never from what it had itself.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use hostrix_contracts::prelude::*;
use hostrix_database::{Database, Replication};
use nuage::engine::backup::BackupStore;
use sha2::{Digest as _, Sha256};
use tokio::runtime::Handle;
use tokio::sync::Mutex;

use crate::member::Lead;
use crate::store::Store;

/// Where the objects of the database are.
const DATABASE: &str = "db/";
/// Where the files are.
const FILES: &str = "files/";
/// The object that says what the database starts from.
const MANIFEST: &str = "manifest.json";

/// The copy of the database a majority keeps, as nuage sees it: one more
/// place its backups go.
#[derive(Debug, Clone)]
pub struct Replica {
    lead: Lead,
    runtime: Handle,
}

fn storage(error: &HostrixError) -> memoire_orm::Error {
    memoire_orm::Error::Storage(error.to_string())
}

/// The position in the log an object of the database starts at.
fn position(name: &str) -> Option<u64> {
    let file = name.rsplit('/').next()?;
    file.split('.').next()?.parse().ok()
}

impl Replica {
    /// The copy the server that has `lead` changes. To be made inside a
    /// tokio runtime of several threads.
    pub fn new(lead: Lead) -> Self {
        Self {
            lead,
            runtime: Handle::current(),
        }
    }

    /// Runs `work` and waits for it, from a thread of nuage.
    fn wait<T, F>(&self, work: impl FnOnce(Lead) -> F) -> memoire_orm::Result<T>
    where
        T: Send + 'static,
        F: Future<Output = HostrixResult<T>> + Send + 'static,
    {
        let (done, told) = std::sync::mpsc::sync_channel(1);
        let work = work(self.lead.clone());
        self.runtime.spawn(async move {
            let _ = done.send(work.await);
        });
        told.recv()
            .map_err(|_| memoire_orm::Error::Storage("the quorum stopped".into()))?
            .map_err(|e| storage(&e))
    }
}

/// Removes what a new snapshot makes useless: the ones before, and the log
/// that ends before it. The backup kept elsewhere has its own history.
async fn tidy(lead: &Lead) -> HostrixResult<()> {
    let store = lead.member().store();
    let snapshots = store.names(&format!("{DATABASE}snapshots/")).await?;
    let Some(newest) = snapshots.iter().filter_map(|name| position(name)).max() else {
        return Ok(());
    };
    for old in snapshots.iter().filter(|n| position(n) < Some(newest)) {
        lead.delete(old).await?;
    }
    let log = store.names(&format!("{DATABASE}wal/")).await?;
    let mut log: Vec<(u64, String)> = log
        .into_iter()
        .filter_map(|name| Some((position(&name)?, name)))
        .collect();
    log.sort();
    for two in log.windows(2) {
        // Ends where the next one starts.
        if two[1].0 <= newest + 1 {
            lead.delete(&two[0].1).await?;
        }
    }
    Ok(())
}

impl BackupStore for Replica {
    fn describe(&self) -> String {
        "the quorum".to_owned()
    }

    fn put(&self, name: &str, data: &[u8]) -> memoire_orm::Result<()> {
        let (name, data) = (name.to_owned(), data.to_vec());
        self.wait(|lead| async move {
            lead.put(&format!("{DATABASE}{name}"), &data).await?;
            if name == MANIFEST {
                tidy(&lead).await?;
            }
            Ok(())
        })
    }

    fn get(&self, name: &str) -> memoire_orm::Result<Option<Vec<u8>>> {
        let name = format!("{DATABASE}{name}");
        self.wait(|lead| async move { lead.member().store().object(&name).await })
    }

    fn list(&self, prefix: &str) -> memoire_orm::Result<Vec<String>> {
        let prefix = format!("{DATABASE}{prefix}");
        let names = self.wait(|lead| async move { lead.member().store().names(&prefix).await })?;
        Ok(names
            .iter()
            .filter_map(|name| name.strip_prefix(DATABASE).map(str::to_owned))
            .collect())
    }

    fn delete(&self, name: &str) -> memoire_orm::Result<()> {
        let name = format!("{DATABASE}{name}");
        self.wait(|lead| async move { lead.delete(&name).await })
    }
}

/// Whether the quorum has a database to start from.
pub async fn has_state(store: &Store) -> HostrixResult<bool> {
    let manifest = format!("{DATABASE}{MANIFEST}");
    Ok(store.object(&manifest).await?.is_some())
}

/// The files kept with the database: folders of the data directory, or
/// single files of it.
#[derive(Debug, Clone)]
pub struct Files {
    root: PathBuf,
    folders: Vec<String>,
}

/// How a file is on the disk: the same, and it was not changed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    length: u64,
    modified: SystemTime,
    /// When its inode changed, and which one it is.
    #[cfg(unix)]
    inode: (i64, i64, u64),
}

/// A file written this close to being read may change again without its
/// dates saying so.
const SETTLED: Duration = Duration::from_secs(2);

impl Stamp {
    fn of(there: &std::fs::Metadata) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Ok(Self {
            length: there.len(),
            modified: there.modified()?,
            #[cfg(unix)]
            inode: (there.ctime(), there.ctime_nsec(), there.ino()),
        })
    }

    fn settled(self) -> Option<Self> {
        let age = SystemTime::now().duration_since(self.modified);
        age.is_ok_and(|age| age > SETTLED).then_some(self)
    }
}

/// What `asked` gives, or none when the file is not there any more.
fn still<T>(asked: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match asked {
        Ok(there) => Ok(Some(there)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Files {
    /// The `folders` of `root`; one of them may be a file.
    pub fn new(root: impl Into<PathBuf>, folders: &[&str]) -> Self {
        Self {
            root: root.into(),
            folders: folders.iter().map(|&folder| folder.to_owned()).collect(),
        }
    }

    /// Every file, by its path from the root.
    fn list(&self) -> HostrixResult<BTreeMap<String, Stamp>> {
        let mut files = BTreeMap::new();
        let mut left: Vec<PathBuf> = self.folders.iter().map(PathBuf::from).collect();
        while let Some(path) = left.pop() {
            let full = self.root.join(&path);
            let Some(there) = still(std::fs::symlink_metadata(&full))? else {
                continue;
            };
            if there.is_dir() {
                for entry in still(std::fs::read_dir(&full))?.into_iter().flatten() {
                    left.push(path.join(entry?.file_name()));
                }
                continue;
            }
            // Being written: it takes its name once it is whole.
            let name = path.to_str().filter(|name| {
                there.is_file() && !name.ends_with(".partial") && !name.ends_with(".tmp")
            });
            if let Some(name) = name {
                files.insert(name.to_owned(), Stamp::of(&there)?);
            }
        }
        Ok(files)
    }

    fn read(&self, path: &str) -> HostrixResult<Option<Vec<u8>>> {
        Ok(still(std::fs::read(self.root.join(path)))?)
    }

    /// Puts the files the quorum has in place of those there.
    async fn write(&self, store: &Store) -> HostrixResult<()> {
        let there = self.list()?;
        let mut kept = Vec::new();
        for name in store.names(FILES).await? {
            let Some(path) = name.strip_prefix(FILES) else {
                continue;
            };
            let relative = Path::new(path);
            let inside = relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            if !inside || !self.folders.iter().any(|f| relative.starts_with(f)) {
                return Err(HostrixError::invalid(format!(
                    "the quorum has a file at {path:?}"
                )));
            }
            kept.push(path.to_owned());
            let data = store.object(&name).await?.unwrap_or_default();
            if !there.contains_key(path) || self.read(path)?.as_ref() != Some(&data) {
                write_private(&self.root, relative, &data)?;
            }
        }
        for gone in there.keys().filter(|path| !kept.contains(path)) {
            std::fs::remove_file(self.root.join(gone))?;
        }
        Ok(())
    }
}

/// Writes `root/relative`, for its owner alone, whole or not at all.
fn write_private(root: &Path, relative: &Path, data: &[u8]) -> HostrixResult<()> {
    use std::io::Write as _;
    let mut folder = root.to_path_buf();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        folder.push(part);
        if !folder.is_dir() {
            std::fs::create_dir_all(&folder)?;
            #[cfg(unix)]
            std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
    }
    let path = root.join(relative);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".partial");
    let partial = path.with_file_name(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&partial)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::rename(partial, path)?;
    Ok(())
}

/// Puts the state the quorum has in place of the one of this server: the
/// `files`, and an empty `database` folder, that fills itself from the
/// [`Replica`] when it is opened. The folder there was is kept beside it
/// (`.before`), in place of the one kept before.
///
/// Nothing changes when the quorum has no state yet: the server that founds
/// it gives its own.
pub async fn rebuild(lead: &Lead, files: &Files, database: &Path) -> HostrixResult<bool> {
    let store = lead.member().store();
    if !has_state(store).await? {
        return Ok(false);
    }
    files.write(store).await?;
    crate::quorum::set_aside(database)?;
    std::fs::create_dir_all(database)?;
    Ok(true)
}

/// A file as the quorum has it.
#[derive(Debug)]
struct Sent {
    digest: [u8; 32],
    /// How it was here then: not read again as long as it is so.
    stamp: Option<Stamp>,
}

fn digest(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Sends what changes to a majority: the files, then the database.
#[derive(Debug)]
pub struct Keeper {
    lead: Lead,
    files: Files,
    /// The files as the quorum has them.
    sent: Mutex<BTreeMap<String, Sent>>,
    database: Arc<Database>,
}

impl Keeper {
    /// The one of the server that has `lead`, whose `database` was opened
    /// with its [`Replica`].
    pub async fn new(lead: Lead, files: Files, database: Arc<Database>) -> HostrixResult<Self> {
        let mut sent = BTreeMap::new();
        let store = lead.member().store();
        for name in store.names(FILES).await? {
            if let (Some(path), Some(data)) = (name.strip_prefix(FILES), store.object(&name).await?)
            {
                let digest = digest(&data);
                let stamp = None;
                sent.insert(path.to_owned(), Sent { digest, stamp });
            }
        }
        Ok(Self {
            lead,
            files,
            sent: Mutex::new(sent),
            database,
        })
    }

    /// The lead it keeps for.
    pub fn lead(&self) -> &Lead {
        &self.lead
    }

    /// Everything done before this call is on a majority when it answers.
    /// What two calls at once have in common is sent once.
    pub async fn keep(&self) -> HostrixResult<()> {
        {
            let mut sent = self.sent.lock().await;
            let now = self.files.list()?;
            for (path, stamp) in &now {
                let before = sent.get(path);
                if before.is_some_and(|before| before.stamp.as_ref() == Some(stamp)) {
                    continue;
                }
                // Gone since: the next round says so.
                let Some(data) = self.files.read(path)? else {
                    continue;
                };
                let digest = digest(&data);
                if before.is_none_or(|before| before.digest != digest) {
                    self.lead.put(&format!("{FILES}{path}"), &data).await?;
                }
                let stamp = stamp.clone().settled();
                sent.insert(path.clone(), Sent { digest, stamp });
            }
            let gone: Vec<String> = sent
                .keys()
                .filter(|p| !now.contains_key(*p))
                .cloned()
                .collect();
            for path in gone {
                self.lead.delete(&format!("{FILES}{path}")).await?;
                sent.remove(&path);
            }
        }
        self.database.replicate().await?;
        // Kept by a majority that this server still leads.
        if self.lead.holds() {
            Ok(())
        } else {
            Err(HostrixError::Unavailable(
                "this server does not lead any more".into(),
            ))
        }
    }

    /// The database as [`Database::open`] is to open it.
    pub fn replication(lead: &Lead) -> Replication {
        Replication(Arc::new(Replica::new(lead.clone())))
    }
}
