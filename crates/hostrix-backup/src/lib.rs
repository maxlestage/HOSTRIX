//! # Hostrix hostrix-backup
//!
//! The backups of the server, away from it:
//!
//! - a backup is a **snapshot** ([`hostrix_snapshot`]: the database and
//!   every volume, applications frozen while archived) packed into one
//!   file, `hostrix-<when>-<snapshot>.hxb`;
//! - **encrypted** with the backup key ([`BackupKey`], made at the first
//!   backup in `data_dir/secrets/backup.key`: keep a copy elsewhere, the
//!   backups cannot be read without it), by authenticated chunks
//!   ([`crypt`]): a damaged, cut or swapped backup is refused, never
//!   restored half;
//! - sent to every **destination** ([`BackupTarget`]): a folder (another
//!   disk, a mounted share) and, optionally, a Cloudflare R2 bucket (or
//!   any S3-compatible one, [`S3Target`]); one that fails does not stop
//!   the others;
//! - **scheduled** ([`Backups::run_every`]) and **kept** as said, the
//!   others deleted on each destination; the snapshots on the server
//!   itself are pruned too;
//! - **fetched back** ([`Backups::fetch`]): downloaded, checked,
//!   decrypted and unpacked into a snapshot, from which the database and
//!   the volumes restore;
//! - an application may have **a policy of its own** ([`AppBackups`]): its
//!   volumes alone, as often as it needs, to the destinations it names;
//!   its volumes are brought back, all or one, without touching the others,
//!   from its own backups or those of the server;
//! - what a destination keeps is a [`Retention`]: the newest, whatever
//!   their age, then the last one of each day, week and month;
//! - the **audit log** is copied apart from the database and sent to the
//!   same destinations, beside the backups and never deleted with them
//!   ([`AuditCopy`]).

pub mod apps;
pub mod audit;
pub mod checks;
pub mod copies;
pub mod crypt;
pub mod keys;
pub mod manifest;
pub mod recovery;
pub mod retention;
pub mod target;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::SnapshotId;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_snapshot::Snapshots;
use hostrix_storage::Storage;
use serde::{Deserialize, Serialize};

pub use apps::{
    AppBackups, AppReport, Destination, Health, Restarter, Restorable, Restored, Standing,
};
pub use audit::{AuditCopy, Copied, SetAside};
pub use checks::{FreeSpace, Outcome};
pub use copies::{Copies, CopiesOf, CopyAt, CopyPlan, Doing, Restore};
pub use crypt::BackupKey;
pub use keys::{KEY_FILES, KEYS_SUFFIX, WHERE_FILE, is_key_file};
pub use manifest::{MANIFEST, Manifest};
pub use recovery::{Objectives, Recovery};
pub use retention::Retention;
pub use target::{BackupTarget, DirectoryTarget, S3Target, Stored};

/// The beginning of the name of every backup.
pub const PREFIX: &str = "hostrix-";
/// How the time is written in the name of a backup.
const STAMP: &str = "%Y%m%dT%H%M%SZ";
/// The end of the name of every backup.
pub const SUFFIX: &str = ".hxb";
/// What ends the name of a file kept beside the backups, encrypted as they
/// are.
pub const ASIDE_SUFFIX: &str = ".hxa";

/// What a backup did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The backup.
    pub name: String,
    /// Its snapshot.
    pub snapshot: SnapshotId,
    /// Its bytes, encrypted.
    pub bytes: u64,
    /// The destinations it reached.
    pub sent_to: Vec<String>,
    /// The destinations it did not, and why.
    pub failed: Vec<(String, String)>,
    /// The old backups deleted.
    pub pruned: usize,
}

/// The options of a database restored in a folder (its key above all).
pub type DrillOptions = Arc<dyn Fn(&Path) -> DatabaseOptions + Send + Sync>;

/// How the last backups went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupState {
    /// When the last backup that reached a destination was made.
    pub last_success_at: Option<DateTime<Utc>>,
    /// Its name.
    pub last_name: Option<String>,
    /// Why the last one failed, when it did.
    pub last_error: Option<String>,
    /// The last restore drill: the backup proved, or why it was not.
    pub last_drill: Option<Result<String, String>>,
}

/// What a full restore did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullRestore {
    /// The backup.
    pub name: String,
    /// Its snapshot.
    pub snapshot: SnapshotId,
    /// The volumes put back.
    pub volumes: usize,
    /// The configuration of the server it was made on, when it holds one.
    pub configuration: Option<PathBuf>,
    /// What the server had beside its database ([`Backups::with_state`]), in
    /// the snapshot: a folder like the one it comes from.
    pub state: Option<PathBuf>,
    /// What went with it ([`SETTINGS_ENV`], [`SETTINGS_GITHUB_KEY`]), by name.
    pub settings: Vec<(String, PathBuf)>,
}

/// The file of secrets beside the configuration, as a backup names it.
pub const SETTINGS_ENV: &str = "hostrix.env";
/// The private key of the GitHub App, as a backup names it.
pub const SETTINGS_GITHUB_KEY: &str = "github-app.pem";

/// What a restore drill found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drill {
    /// The backup.
    pub name: String,
    /// The applications in its database.
    pub apps: usize,
    /// The tables of its database.
    pub tables: usize,
    /// The volumes unpacked.
    pub volumes: usize,
    /// The files in them.
    pub files: u64,
}

/// The snapshot a backup name holds.
pub fn snapshot_of(name: &str) -> HostrixResult<SnapshotId> {
    parts(name)
        .map(|(_, _, id)| id)
        .ok_or_else(|| HostrixError::invalid(format!("`{name}` is not the name of a backup")))
}

/// When the backup `name` was taken, by its name.
pub fn taken_at(name: &str) -> Option<DateTime<Utc>> {
    parts(name).map(|(_, at, _)| at)
}

/// The application the backup `name` is of; `None` for one of the server.
pub fn app_of(name: &str) -> Option<hostrix_core::id::AppId> {
    parts(name).and_then(|(of, _, _)| of.parse().ok())
}

/// The name of a backup: of what (`hostrix`, or an application), when, and
/// its snapshot.
fn name_of(what: &str, at: DateTime<Utc>, id: SnapshotId) -> String {
    format!("{what}-{}-{id}{SUFFIX}", at.format(STAMP))
}

fn parts(name: &str) -> Option<(&str, DateTime<Utc>, SnapshotId)> {
    let mut parts = name.strip_suffix(SUFFIX)?.split('-');
    let (what, at, id) = (parts.next()?, parts.next()?, parts.next()?);
    let at = chrono::NaiveDateTime::parse_from_str(at, STAMP).ok()?;
    parts
        .next()
        .is_none()
        .then_some((what, at.and_utc(), id.parse().ok()?))
}

/// The files `storage` holds of the volumes of `manifest`.
fn files_of(manifest: &hostrix_snapshot::Manifest, storage: &Storage) -> HostrixResult<u64> {
    let owners: std::collections::BTreeSet<_> = manifest.volumes.iter().map(|v| v.app).collect();
    let mut files = 0;
    for app in owners {
        files += storage.usage(app)?.iter().map(|v| v.files).sum::<u64>();
    }
    Ok(files)
}

/// The backups of the server.
#[derive(Clone)]
pub struct Backups {
    snapshots: Snapshots,
    targets: Vec<Arc<dyn BackupTarget>>,
    key: BackupKey,
    work: PathBuf,
    keep: Retention,
    keep_snapshots: usize,
    drill_options: Option<DrillOptions>,
    state: Arc<std::sync::Mutex<BackupState>>,
    every: Duration,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    /// Files of the server kept in each backup, under `server/`.
    extras: Vec<(String, PathBuf)>,
    /// The folder of the server and what of it goes in each backup, under
    /// `server/state/`.
    state_of: Option<(PathBuf, Vec<String>)>,
    /// The passphrase sealing the keys beside each backup, and where the
    /// keys are.
    sealed_keys: Option<(hostrix_contracts::prelude::Secret<String>, PathBuf)>,
}

impl std::fmt::Debug for Backups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backups")
            .field("targets", &self.targets)
            .field("keep", &self.keep)
            .finish_non_exhaustive()
    }
}

/// The files of `parts` under `from`, copied in `to` as they are now: they
/// change while the server runs, what is packed must not. One that goes
/// meanwhile is not there.
fn gather(from: &Path, parts: &[String], to: &Path) -> HostrixResult<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    let mut pending: Vec<PathBuf> = parts.iter().map(PathBuf::from).collect();
    while let Some(relative) = pending.pop() {
        let at = from.join(&relative);
        let kind = match std::fs::symlink_metadata(&at) {
            Ok(about) => about.file_type(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if kind.is_dir() {
            for entry in std::fs::read_dir(&at)? {
                pending.push(relative.join(entry?.file_name()));
            }
        } else if kind.is_file() {
            let copy = to.join(&relative);
            if let Some(folder) = copy.parent() {
                std::fs::create_dir_all(folder)?;
            }
            match std::fs::copy(&at, &copy) {
                Ok(_) => found.push((format!("state/{}", relative.display()), copy)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(found)
}

/// Packs `folder`, the `extras` under `server/`, and the manifest of all.
fn pack(folder: &Path, extras: &[(String, PathBuf)], to: &Path) -> HostrixResult<()> {
    let mut manifest = Manifest::of(folder)?;
    for (name, file) in extras {
        manifest.add(&format!("server/{name}"), file)?;
    }
    let mut tar = tar::Builder::new(std::fs::File::create(to)?);
    tar.follow_symlinks(false);
    tar.append_dir_all(".", folder)?;
    for (name, file) in extras {
        tar.append_path_with_name(file, format!("server/{name}"))?;
    }
    let text =
        serde_json::to_vec_pretty(&manifest).map_err(|e| HostrixError::other(e.to_string()))?;
    let mut header = tar::Header::new_gnu();
    header.set_size(text.len() as u64);
    header.set_mode(0o600);
    header.set_cksum();
    tar.append_data(&mut header, MANIFEST, text.as_slice())?;
    tar.into_inner()?.sync_all()?;
    Ok(())
}

/// For the user of the server alone.
fn private(folder: &Path) -> HostrixResult<()> {
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// How long after a start the first backup may be made, and how long before
/// one that failed is tried again.
const SOON: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(3600);

/// How long before the next backup, the last one kept being of `last`.
fn until_due(last: Option<DateTime<Utc>>, now: DateTime<Utc>, every: Duration) -> Duration {
    let left = last.map_or(Duration::ZERO, |last| {
        let since = (now - last).to_std().unwrap_or(Duration::ZERO);
        every.saturating_sub(since)
    });
    left.max(SOON)
}

impl Backups {
    /// Backups of `snapshots`, encrypted with `key`, sent to `targets`,
    /// prepared in `work`; the newest `keep` kept on each destination.
    pub fn new(
        snapshots: Snapshots,
        targets: Vec<Arc<dyn BackupTarget>>,
        key: BackupKey,
        work: impl Into<PathBuf>,
        keep: usize,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Backups {
            snapshots,
            targets,
            key,
            work: work.into(),
            keep: Retention::newest(keep),
            keep_snapshots: 2,
            drill_options: None,
            state: Arc::default(),
            extras: Vec::new(),
            state_of: None,
            sealed_keys: None,
            every: Duration::from_secs(24 * 3600),
            events,
            clock,
        }
    }

    /// The same, each destination keeping what `keep` says.
    pub fn with_retention(mut self, keep: Retention) -> Self {
        self.keep = keep;
        self
    }

    /// The same, the file `file` of the server kept in each backup, as
    /// `server/<name>` (the configuration).
    pub fn with_file(mut self, name: &str, file: impl Into<PathBuf>) -> Self {
        self.extras.push((name.to_owned(), file.into()));
        self
    }

    /// The same, the `parts` of the folder `of` kept in each backup, under
    /// `server/state/`: what the server is beside its database (the authority
    /// of its nodes, its certificates).
    pub fn with_state(mut self, of: impl Into<PathBuf>, parts: &[&str]) -> Self {
        let parts = parts.iter().map(|part| (*part).to_owned()).collect();
        self.state_of = Some((of.into(), parts));
        self
    }

    /// The same, the keys of `secrets` ([`KEY_FILES`]) sealed under
    /// `passphrase` beside each backup (`<backup>.keys`): a new server
    /// needs only the backups and the passphrase.
    pub fn with_sealed_keys(
        mut self,
        passphrase: hostrix_contracts::prelude::Secret<String>,
        secrets: impl Into<PathBuf>,
    ) -> Self {
        self.sealed_keys = Some((passphrase, secrets.into()));
        self
    }

    /// The keys sealed beside the backup `name` (on the first of `targets`
    /// holding them), opened with `passphrase`: file name → content.
    pub async fn fetch_keys(
        targets: &[Arc<dyn BackupTarget>],
        work: &Path,
        name: &str,
        passphrase: &str,
    ) -> HostrixResult<std::collections::BTreeMap<String, Vec<u8>>> {
        tokio::fs::create_dir_all(work).await?;
        let file = format!("{name}{KEYS_SUFFIX}");
        let local = work.join(&file);
        let mut last = HostrixError::not_found("keys of the backup", &file);
        for target in targets {
            match target.get(&file, &local).await {
                Ok(()) => {
                    let bytes = tokio::fs::read(&local).await;
                    let _ = tokio::fs::remove_file(&local).await;
                    return keys::open(passphrase, &bytes?);
                }
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// The same, proving each scheduled backup restores ([`Backups::drill`]),
    /// with the options of the database for a folder.
    pub fn with_drill(mut self, options: DrillOptions) -> Self {
        self.drill_options = Some(options);
        self
    }

    /// The same, meant to run every `every` (for the monitor to judge).
    pub fn with_every(mut self, every: Duration) -> Self {
        self.every = every;
        self
    }

    /// How the last backups went.
    pub fn state(&self) -> BackupState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// How often they are meant to run.
    pub fn every(&self) -> Duration {
        self.every
    }

    /// The destinations.
    pub fn targets(&self) -> &[Arc<dyn BackupTarget>] {
        &self.targets
    }

    /// The snapshots.
    pub fn snapshots(&self) -> &Snapshots {
        &self.snapshots
    }

    fn publish(&self, kind: EventKind) {
        self.events
            .publish(Event::new(self.clock.as_ref(), None, kind));
    }

    /// Backs the server up now.
    pub async fn run(&self, database: &Database) -> HostrixResult<Report> {
        let started = std::time::Instant::now();
        let outcome = self.run_once(database).await;
        if let Ok(report) = &outcome {
            let took = i64::try_from(started.elapsed().as_secs()).unwrap_or(i64::MAX);
            let at = taken_at(&report.name).unwrap_or_else(|| self.clock.now());
            // The backup is made: that it is not noted does not undo it.
            if let Err(error) =
                hostrix_database::stores::note_point(database, None, &report.name, at, took).await
            {
                tracing::warn!(name = %report.name, %error, "the backup is not remembered");
            }
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &outcome {
            Ok(report) => {
                state.last_success_at = Some(self.clock.now());
                state.last_name = Some(report.name.clone());
                state.last_error = None;
            }
            Err(error) => state.last_error = Some(error.to_string()),
        }
        outcome
    }

    /// Packs the snapshot in `folder` and the `extras`, encrypted, as the
    /// backup `name` in the work folder: where it is, and its bytes.
    async fn seal(
        &self,
        name: &str,
        folder: PathBuf,
        extras: Vec<(String, PathBuf)>,
    ) -> HostrixResult<(PathBuf, u64)> {
        tokio::fs::create_dir_all(&self.work).await?;
        let tar = self.work.join(format!("{name}.tar"));
        let sealed = self.work.join(name);
        let prepared = {
            let (sealed, key, name) = (sealed.clone(), self.key.clone(), name.to_owned());
            tokio::task::spawn_blocking(move || -> HostrixResult<u64> {
                let packed = pack(&folder, &extras, &tar)
                    .and_then(|()| crypt::seal_file(&key, &name, &tar, &sealed));
                let _ = std::fs::remove_file(&tar);
                packed?;
                Ok(std::fs::metadata(&sealed)?.len())
            })
            .await
            .map_err(|e| HostrixError::other(format!("the backup stopped: {e}")))?
        };
        match prepared {
            Ok(bytes) => Ok((sealed, bytes)),
            Err(error) => {
                let _ = tokio::fs::remove_file(&sealed).await;
                Err(error)
            }
        }
    }

    async fn run_once(&self, database: &Database) -> HostrixResult<Report> {
        if self.targets.is_empty() {
            return Err(HostrixError::Config(
                "no backup destination is configured".into(),
            ));
        }
        // What is written from now on may not be in it.
        let at = self.clock.now();
        let manifest = self.snapshots.take(database).await?;
        let name = name_of("hostrix", at, manifest.id);
        let folder = self.snapshots.path(manifest.id);
        let mut extras = self.extras.clone();
        let aside = self.work.join(format!("{name}.state"));
        let gathered = match self.state_of.clone() {
            Some((of, parts)) => {
                tokio::fs::create_dir_all(&aside).await?;
                private(&aside)?;
                let to = aside.clone();
                tokio::task::spawn_blocking(move || gather(&of, &parts, &to))
                    .await
                    .map_err(|e| HostrixError::other(format!("the backup stopped: {e}")))?
            }
            None => Ok(Vec::new()),
        };
        let packed = match gathered {
            Ok(found) => {
                extras.extend(found);
                self.seal(&name, folder, extras).await
            }
            Err(error) => Err(error),
        };
        let _ = tokio::fs::remove_dir_all(&aside).await;
        let (sealed, bytes) = packed?;

        // The keys, sealed under the passphrase, beside it.
        let keys = match &self.sealed_keys {
            Some((passphrase, secrets)) => {
                let mut files = std::collections::BTreeMap::new();
                if let Ok(mut dir) = tokio::fs::read_dir(secrets).await {
                    while let Some(entry) = dir.next_entry().await? {
                        let file = entry.file_name().to_string_lossy().into_owned();
                        if is_key_file(&file)
                            && let Ok(content) = tokio::fs::read(entry.path()).await
                        {
                            files.insert(file, content);
                        }
                    }
                }
                let sealed_keys = keys::seal(passphrase.expose(), &files)?;
                let path = self.work.join(format!("{name}{KEYS_SUFFIX}"));
                tokio::fs::write(&path, sealed_keys).await?;
                Some(path)
            }
            None => None,
        };
        let mut sent_to = Vec::new();
        let mut failed = Vec::new();
        let mut pruned = 0;
        for target in &self.targets {
            let keys_sent = match &keys {
                Some(path) => target.put(&format!("{name}{KEYS_SUFFIX}"), path).await,
                None => Ok(()),
            };
            let sent = match keys_sent {
                Ok(()) => target.put(&name, &sealed).await,
                Err(error) => Err(error),
            };
            match sent {
                Ok(()) => {
                    sent_to.push(target.describe());
                    pruned += self.prune(target.as_ref()).await.unwrap_or_else(|error| {
                        tracing::warn!(target = target.describe(), %error, "old backups not pruned");
                        0
                    });
                }
                Err(error) => {
                    tracing::error!(target = target.describe(), %error, "backup not sent");
                    failed.push((target.describe(), error.to_string()));
                }
            }
        }
        let _ = tokio::fs::remove_file(&sealed).await;
        if let Some(path) = &keys {
            let _ = tokio::fs::remove_file(path).await;
        }
        if let Err(error) = self.snapshots.prune(self.keep_snapshots) {
            tracing::warn!(%error, "old snapshots not pruned");
        }
        let report = Report {
            name,
            snapshot: manifest.id,
            bytes,
            sent_to,
            failed,
            pruned,
        };
        if report.sent_to.is_empty() {
            self.publish(EventKind::Alert {
                severity: Severity::Critical,
                message: format!(
                    "the backup {} reached no destination: {}",
                    report.name,
                    report
                        .failed
                        .iter()
                        .map(|(t, e)| format!("{t}: {e}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            });
            return Err(HostrixError::Unavailable(format!(
                "the backup {} reached no destination",
                report.name
            )));
        }
        if !report.failed.is_empty() {
            self.publish(EventKind::Alert {
                severity: Severity::Warning,
                message: format!(
                    "the backup {} did not reach {}",
                    report.name,
                    report
                        .failed
                        .iter()
                        .map(|(t, _)| t.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
        self.publish(EventKind::BackupCompleted {
            snapshot: manifest.id,
        });
        tracing::info!(name = %report.name, bytes, sent = report.sent_to.len(), "backup done");
        Ok(report)
    }

    /// Sends the file `from` of the server to every destination as
    /// `<name>.hxa`, encrypted with the backup key: kept beside the backups,
    /// apart from them, and never deleted with the old ones (the copy of
    /// the audit log). Sent again, it replaces what was there. Answers the
    /// destinations reached; an error when none was.
    pub async fn send_aside(&self, name: &str, from: &Path) -> HostrixResult<Vec<String>> {
        if self.targets.is_empty() {
            return Err(HostrixError::Config(
                "no backup destination is configured".into(),
            ));
        }
        let stored = format!("{name}{ASIDE_SUFFIX}");
        tokio::fs::create_dir_all(&self.work).await?;
        let sealed = self.work.join(&stored);
        let prepared = {
            let (key, stored, from, sealed) = (
                self.key.clone(),
                stored.clone(),
                from.to_path_buf(),
                sealed.clone(),
            );
            tokio::task::spawn_blocking(move || crypt::seal_file(&key, &stored, &from, &sealed))
                .await
                .map_err(|e| HostrixError::other(format!("sealing {name} stopped: {e}")))?
        };
        if let Err(error) = prepared {
            let _ = tokio::fs::remove_file(&sealed).await;
            return Err(error);
        }
        let mut reached = Vec::new();
        let mut failed = Vec::new();
        for target in &self.targets {
            match target.put(&stored, &sealed).await {
                Ok(()) => reached.push(target.describe()),
                Err(error) => {
                    tracing::warn!(target = target.describe(), %error, file = %stored, "not sent");
                    failed.push(format!("{}: {error}", target.describe()));
                }
            }
        }
        let _ = tokio::fs::remove_file(&sealed).await;
        if reached.is_empty() {
            return Err(HostrixError::Unavailable(format!(
                "{stored} reached no destination: {}",
                failed.join("; ")
            )));
        }
        Ok(reached)
    }

    /// The files kept beside the backups on the first destination that
    /// answers, by name (as given to [`Backups::send_aside`]).
    pub async fn list_aside(&self) -> HostrixResult<Vec<Stored>> {
        let mut last_error = None;
        for target in &self.targets {
            match target.list().await {
                Ok(found) => {
                    let mut aside: Vec<Stored> = found
                        .into_iter()
                        .filter_map(|stored| {
                            let name = stored.name.strip_suffix(ASIDE_SUFFIX)?.to_owned();
                            Some(Stored {
                                name,
                                bytes: stored.bytes,
                            })
                        })
                        .collect();
                    aside.sort_by(|a, b| a.name.cmp(&b.name));
                    return Ok(aside);
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error
            .unwrap_or_else(|| HostrixError::Config("no backup destination is configured".into())))
    }

    /// Brings back into `to` a file sent with [`Backups::send_aside`], from
    /// the first destination that holds it: decrypted, refused when damaged.
    pub async fn fetch_aside(&self, name: &str, to: &Path) -> HostrixResult<()> {
        let stored = format!("{name}{ASIDE_SUFFIX}");
        tokio::fs::create_dir_all(&self.work).await?;
        let sealed = self.work.join(format!("{stored}.fetched"));
        let mut last_error = None;
        for target in &self.targets {
            match target.get(&stored, &sealed).await {
                Ok(()) => {
                    let opened = {
                        let (key, stored, sealed, to) = (
                            self.key.clone(),
                            stored.clone(),
                            sealed.clone(),
                            to.to_path_buf(),
                        );
                        tokio::task::spawn_blocking(move || {
                            crypt::open_file(&key, &stored, &sealed, &to)
                        })
                        .await
                        .map_err(|e| HostrixError::other(format!("opening {name} stopped: {e}")))?
                    };
                    let _ = tokio::fs::remove_file(&sealed).await;
                    return opened;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let _ = tokio::fs::remove_file(&sealed).await;
        Err(last_error
            .unwrap_or_else(|| HostrixError::Config("no backup destination is configured".into())))
    }

    /// Keeps on `target` what the retention says; how many were deleted.
    async fn prune(&self, target: &dyn BackupTarget) -> HostrixResult<usize> {
        let (_, old) = self.keep.sort_out(target.list().await?, "hostrix");
        for old in &old {
            target.delete(&old.name).await?;
            // Its keys with it (none for a backup made without them).
            let _ = target.delete(&format!("{}{KEYS_SUFFIX}", old.name)).await;
        }
        Ok(old.len())
    }

    /// When the last one kept was taken: known again after a start.
    async fn last_kept(&self) -> Option<DateTime<Utc>> {
        let kept = self.list().await.ok()?;
        let newest = kept.first()?;
        let at = taken_at(&newest.name)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.last_success_at.is_none() {
            state.last_success_at = Some(at);
            state.last_name = Some(newest.name.clone());
        }
        Some(at)
    }

    /// The backups on the first destination that answers, the newest first.
    pub async fn list(&self) -> HostrixResult<Vec<Stored>> {
        let mut last_error = None;
        for target in &self.targets {
            match target.list().await {
                Ok(mut found) => {
                    found.retain(|s| s.name.starts_with(PREFIX) && s.name.ends_with(SUFFIX));
                    found.sort_by(|a, b| b.name.cmp(&a.name));
                    return Ok(found);
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error
            .unwrap_or_else(|| HostrixError::Config("no backup destination is configured".into())))
    }

    /// Brings the backup `name` back as a snapshot of the server (from the
    /// first destination holding it): downloaded, decrypted (refused when
    /// damaged), unpacked, its archives checked. Answers its snapshot.
    pub async fn fetch(&self, name: &str) -> HostrixResult<SnapshotId> {
        self.fetch_into(name, &self.snapshots).await
    }

    async fn fetch_into(&self, name: &str, snapshots: &Snapshots) -> HostrixResult<SnapshotId> {
        let downloaded = self.download(name).await?;
        self.open(name, downloaded, snapshots).await
    }

    /// The backup `name`, still sealed, in the work folder: from the first
    /// destination that gives it.
    async fn download(&self, name: &str) -> HostrixResult<PathBuf> {
        snapshot_of(name)?;
        tokio::fs::create_dir_all(&self.work).await?;
        // A name of its own: the same backup may be fetched twice at once.
        let downloaded = self.work.join(format!("{}.download", SnapshotId::new()));
        let mut fetched = Err(HostrixError::not_found("backup", name));
        for target in &self.targets {
            fetched = target.get(name, &downloaded).await;
            if fetched.is_ok() {
                break;
            }
        }
        if let Err(error) = fetched {
            let _ = tokio::fs::remove_file(&downloaded).await;
            return Err(error);
        }
        Ok(downloaded)
    }

    /// Opens the backup `name` that [`Backups::download`] left in
    /// `downloaded` as one of `snapshots`: decrypted, unpacked, checked.
    async fn open(
        &self,
        name: &str,
        downloaded: PathBuf,
        snapshots: &Snapshots,
    ) -> HostrixResult<SnapshotId> {
        let id = snapshot_of(name)?;
        let folder = snapshots.path(id);
        let unpacked = {
            let (key, name, downloaded, folder) = (
                self.key.clone(),
                name.to_owned(),
                downloaded.clone(),
                folder.clone(),
            );
            tokio::task::spawn_blocking(move || -> HostrixResult<()> {
                let tar = downloaded.with_extension("tar");
                let opened = crypt::open_file(&key, &name, &downloaded, &tar);
                let _ = std::fs::remove_file(&downloaded);
                if let Err(error) = opened {
                    let _ = std::fs::remove_file(&tar);
                    return Err(error);
                }
                if folder.exists() {
                    std::fs::remove_dir_all(&folder)?;
                }
                std::fs::create_dir_all(&folder)?;
                let unpacked = tar::Archive::new(std::fs::File::open(&tar)?).unpack(&folder);
                let _ = std::fs::remove_file(&tar);
                unpacked?;
                Ok(())
            })
            .await
            .map_err(|e| HostrixError::other(format!("the fetch stopped: {e}")))?
        };
        if let Err(error) = unpacked {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(error);
        }
        // Every file checked against the manifest, before anything is
        // restored from it.
        if let Err(error) = Manifest::verify(&folder) {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(error);
        }
        snapshots.verify(id)?;
        tracing::info!(%name, snapshot = %id, "backup fetched");
        Ok(id)
    }

    /// Restores the whole server from the backup `name`: its database into
    /// the empty folder of `database` (with its key), then every volume.
    /// For a server that lost its disk, `hostrixd` stopped.
    pub async fn restore_full(
        &self,
        name: &str,
        database: DatabaseOptions,
    ) -> HostrixResult<FullRestore> {
        if !name.starts_with(PREFIX) {
            return Err(HostrixError::invalid(format!(
                "`{name}` is not a backup of the whole server"
            )));
        }
        let id = self.fetch(name).await?;
        let copy = self.snapshots.path(id).join("database");
        tokio::task::spawn_blocking(move || Database::restore(&copy, database))
            .await
            .map_err(|e| HostrixError::other(format!("the restore stopped: {e}")))??;
        let volumes = self.snapshots.restore_volumes(id, None).await?;
        tracing::info!(%name, volumes, "server restored from a backup");
        let kept = self.snapshots.path(id).join("server");
        let configuration = kept.join("hostrix.toml");
        let settings = [SETTINGS_ENV, SETTINGS_GITHUB_KEY]
            .into_iter()
            .map(|name| (name.to_owned(), kept.join(name)))
            .filter(|(_, file)| file.is_file())
            .collect();
        Ok(FullRestore {
            name: name.to_owned(),
            snapshot: id,
            volumes,
            configuration: configuration.is_file().then_some(configuration),
            state: Some(kept.join("state")).filter(|state| state.is_dir()),
            settings,
        })
    }

    /// Proves the backup `name` restores, away from the server: fetched
    /// again from its destination into a scratch folder, decrypted and
    /// checked, its database restored and opened (with the options
    /// `options` gives for a folder), its volumes unpacked. Nothing of the
    /// server is touched; the scratch folder goes.
    pub async fn drill(
        &self,
        name: &str,
        options: &(dyn Fn(&Path) -> DatabaseOptions + Send + Sync),
    ) -> HostrixResult<Drill> {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce)
            .map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
        let scratch = self.work.join(format!(
            "drill-{}",
            nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ));
        let outcome = self.drill_in(name, &scratch, options).await;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_drill = Some(match &outcome {
            Ok(_) => Ok(name.to_owned()),
            Err(error) => Err(format!("{name}: {error}")),
        });
        let _ = tokio::fs::remove_dir_all(&scratch).await;
        outcome
    }

    async fn drill_in(
        &self,
        name: &str,
        scratch: &Path,
        options: &(dyn Fn(&Path) -> DatabaseOptions + Send + Sync),
    ) -> HostrixResult<Drill> {
        let storage = Storage::new(scratch.join("volumes"), u64::MAX);
        let snapshots = Snapshots::new(
            scratch.join("snapshots"),
            storage.clone(),
            Arc::new(hostrix_snapshot::NoFreezer),
        );
        let id = self.fetch_into(name, &snapshots).await?;
        self.drill_opened(name, id, &snapshots, &storage, scratch, options)
            .await
    }

    /// The drill of the backup opened as `id` of `snapshots`, whose volumes
    /// go to `storage`, all of them in `scratch`.
    async fn drill_opened(
        &self,
        name: &str,
        id: SnapshotId,
        snapshots: &Snapshots,
        storage: &Storage,
        scratch: &Path,
        options: &(dyn Fn(&Path) -> DatabaseOptions + Send + Sync),
    ) -> HostrixResult<Drill> {
        let copy = snapshots.path(id).join("database");
        let restore_options = options(&scratch.join("db"));
        let mut open_options = options(&scratch.join("db"));
        open_options.backup = None;
        open_options.sync = false;
        let apps = tokio::task::spawn_blocking(move || -> HostrixResult<Database> {
            Database::restore(&copy, restore_options)?;
            Database::open(open_options)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the drill stopped: {e}")))??;
        let database = Arc::new(apps);
        let stores = Stores::new(Arc::clone(&database), Arc::clone(&self.clock));
        let apps = stores.apps().list().await?.len();
        let tables = database.tables().await?.len();
        database.close()?;
        let volumes = snapshots.restore_volumes(id, None).await?;
        let files = files_of(&snapshots.get(id)?, storage)?;
        tracing::info!(%name, apps, tables, volumes, "restore drill passed");
        Ok(Drill {
            name: name.to_owned(),
            apps,
            tables,
            volumes,
            files,
        })
    }

    /// Backs up every `every` until `stop` turns true: the first one that
    /// long after the last one that is kept, whenever hostrixd started.
    pub async fn run_every(
        mut self,
        database: Arc<Database>,
        every: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        self.every = every;
        let last = self.last_kept().await;
        let mut wait = until_due(last, self.clock.now(), every);
        loop {
            let stopping = tokio::select! {
                () = tokio::time::sleep(wait) => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            wait = every;
            let report = match self.run(&database).await {
                Ok(report) => report,
                Err(error) => {
                    tracing::error!(%error, "the backup failed");
                    wait = every.min(AGAIN);
                    continue;
                }
            };
            // A backup counts once it is known to restore.
            if let Some(options) = &self.drill_options
                && let Err(error) = self.drill(&report.name, options.as_ref()).await
            {
                tracing::error!(name = %report.name, %error, "the backup does not restore");
                self.publish(EventKind::Alert {
                    severity: Severity::Critical,
                    message: format!("the backup {} cannot be restored: {error}", report.name),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
