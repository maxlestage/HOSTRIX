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
//! - **scheduled** ([`Backups::run_every`]) and **kept** by number: the
//!   newest `keep` on each destination, the older ones deleted; the
//!   snapshots on the server itself are pruned too;
//! - **fetched back** ([`Backups::fetch`]): downloaded, checked,
//!   decrypted and unpacked into a snapshot, from which the database and
//!   the volumes restore.

pub mod crypt;
pub mod target;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::Clock;
use hostrix_core::events::{Event, EventKind, EventSink, Severity};
use hostrix_core::id::SnapshotId;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_database::Database;
use hostrix_snapshot::Snapshots;
use serde::{Deserialize, Serialize};

pub use crypt::BackupKey;
pub use target::{BackupTarget, DirectoryTarget, S3Target, Stored};

/// The beginning of the name of every backup.
pub const PREFIX: &str = "hostrix-";
/// The end of the name of every backup.
pub const SUFFIX: &str = ".hxb";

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

/// The snapshot a backup name holds.
pub fn snapshot_of(name: &str) -> HostrixResult<SnapshotId> {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(SUFFIX))
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(_, id)| id.parse().ok())
        .ok_or_else(|| HostrixError::invalid(format!("`{name}` is not the name of a backup")))
}

/// The backups of the server.
#[derive(Clone)]
pub struct Backups {
    snapshots: Snapshots,
    targets: Vec<Arc<dyn BackupTarget>>,
    key: BackupKey,
    work: PathBuf,
    keep: usize,
    keep_snapshots: usize,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for Backups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backups")
            .field("targets", &self.targets)
            .field("keep", &self.keep)
            .finish_non_exhaustive()
    }
}

fn pack(folder: &Path, to: &Path) -> HostrixResult<()> {
    let mut tar = tar::Builder::new(std::fs::File::create(to)?);
    tar.follow_symlinks(false);
    tar.append_dir_all(".", folder)?;
    tar.into_inner()?.sync_all()?;
    Ok(())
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
            keep: keep.max(1),
            keep_snapshots: 2,
            events,
            clock,
        }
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
        if self.targets.is_empty() {
            return Err(HostrixError::Config(
                "no backup destination is configured".into(),
            ));
        }
        let manifest = self.snapshots.take(database).await?;
        let name = format!(
            "{PREFIX}{}-{}{SUFFIX}",
            manifest.taken_at.format("%Y%m%dT%H%M%SZ"),
            manifest.id
        );
        tokio::fs::create_dir_all(&self.work).await?;
        let tar = self.work.join(format!("{name}.tar"));
        let sealed = self.work.join(&name);
        let prepared = {
            let (folder, tar, sealed, key, name) = (
                self.snapshots.path(manifest.id),
                tar.clone(),
                sealed.clone(),
                self.key.clone(),
                name.clone(),
            );
            tokio::task::spawn_blocking(move || -> HostrixResult<u64> {
                pack(&folder, &tar)?;
                let sealed_ok = crypt::seal_file(&key, &name, &tar, &sealed);
                let _ = std::fs::remove_file(&tar);
                sealed_ok?;
                Ok(std::fs::metadata(&sealed)?.len())
            })
            .await
            .map_err(|e| HostrixError::other(format!("the backup stopped: {e}")))?
        };
        let bytes = match prepared {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = tokio::fs::remove_file(&sealed).await;
                return Err(error);
            }
        };

        let mut sent_to = Vec::new();
        let mut failed = Vec::new();
        let mut pruned = 0;
        for target in &self.targets {
            match target.put(&name, &sealed).await {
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

    /// Keeps the newest `keep` backups on `target`; how many were deleted.
    async fn prune(&self, target: &dyn BackupTarget) -> HostrixResult<usize> {
        let mut backups: Vec<Stored> = target
            .list()
            .await?
            .into_iter()
            .filter(|s| s.name.starts_with(PREFIX) && s.name.ends_with(SUFFIX))
            .collect();
        // The names begin with their time: the newest sort last.
        backups.sort_by(|a, b| b.name.cmp(&a.name));
        let mut deleted = 0;
        for old in backups.into_iter().skip(self.keep) {
            target.delete(&old.name).await?;
            deleted += 1;
        }
        Ok(deleted)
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
        let id = snapshot_of(name)?;
        tokio::fs::create_dir_all(&self.work).await?;
        let downloaded = self.work.join(format!("{name}.download"));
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
        let folder = self.snapshots.path(id);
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
        self.snapshots.verify(id)?;
        tracing::info!(%name, snapshot = %id, "backup fetched");
        Ok(id)
    }

    /// Backs up every `every` until `stop` turns true (the first one after
    /// `every`).
    pub async fn run_every(
        self,
        database: Arc<Database>,
        every: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let start = tokio::time::Instant::now() + every;
        let mut tick = tokio::time::interval_at(start, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            if let Err(error) = self.run(&database).await {
                tracing::error!(%error, "the backup failed");
            }
        }
    }
}

#[cfg(test)]
mod tests;
