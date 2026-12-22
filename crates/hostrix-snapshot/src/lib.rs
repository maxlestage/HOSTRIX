//! # Hostrix hostrix-snapshot
//!
//! A snapshot is the whole state of the server at one moment, in one
//! folder (`data_dir/snapshots/<id>/`), restorable by itself:
//!
//! - `database/`: a complete copy of the database (encrypted as it is),
//!   taken while it keeps serving;
//! - `volumes/<app>/<name>.tar.gz`: each persistent volume, archived
//!   while its application is **frozen** ([`Freezer`]: its containers
//!   paused, so no file is half written; the connections wait, none is
//!   closed), then thawed at once;
//! - `manifest.json`, written last: what the snapshot holds, with the
//!   SHA-256 of each archive. A folder without it is an unfinished
//!   snapshot, never listed, removed at the next one.
//!
//! The snapshot of one application ([`Snapshots::take_app`]) holds its
//! volumes alone.
//!
//! [`Snapshots`] takes, lists, prunes (keeping the newest) and restores
//! the volumes of a snapshot, its archives checked first.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, SnapshotId};
use hostrix_database::Database;
use hostrix_storage::Storage;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Stops an application from writing while its volumes are archived.
#[async_trait]
pub trait Freezer: Send + Sync {
    /// Freezes `app`.
    async fn freeze(&self, app: AppId) -> HostrixResult<()>;
    /// Lets `app` run again.
    async fn thaw(&self, app: AppId) -> HostrixResult<()>;
}

/// Freezes nothing: the volumes are archived as they are.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFreezer;

#[async_trait]
impl Freezer for NoFreezer {
    async fn freeze(&self, _app: AppId) -> HostrixResult<()> {
        Ok(())
    }

    async fn thaw(&self, _app: AppId) -> HostrixResult<()> {
        Ok(())
    }
}

/// Freezes the containers of an application (`docker pause`: their
/// processes stop where they are, their connections wait).
#[derive(Debug)]
pub struct ContainerFreezer {
    engine: Arc<dyn hostrix_container::ContainerEngine>,
    paused: std::sync::Mutex<std::collections::HashMap<AppId, Vec<String>>>,
}

impl ContainerFreezer {
    /// Freezes the containers of `engine`.
    pub fn new(engine: Arc<dyn hostrix_container::ContainerEngine>) -> Self {
        ContainerFreezer {
            engine,
            paused: std::sync::Mutex::default(),
        }
    }
}

#[async_trait]
impl Freezer for ContainerFreezer {
    async fn freeze(&self, app: AppId) -> HostrixResult<()> {
        let running = self
            .engine
            .list(hostrix_container::LABEL_APP, &app.to_string())
            .await?
            .into_iter()
            .filter(|c| c.running);
        let mut paused: Vec<String> = Vec::new();
        for container in running {
            if let Err(error) = self.engine.pause(&container.id).await {
                // Nothing half frozen.
                for id in &paused {
                    let _ = self.engine.unpause(id).await;
                }
                return Err(error);
            }
            paused.push(container.id);
        }
        self.paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(app, paused);
        Ok(())
    }

    async fn thaw(&self, app: AppId) -> HostrixResult<()> {
        let paused = self
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&app)
            .unwrap_or_default();
        let mut first_error = None;
        for id in paused {
            if let Err(error) = self.engine.unpause(&id).await {
                tracing::error!(%app, container = %id, %error, "container not thawed");
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

/// A volume in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeEntry {
    /// Its application.
    pub app: AppId,
    /// Its name.
    pub name: String,
    /// The bytes of its archive.
    pub bytes: u64,
    /// The SHA-256 of its archive.
    pub sha256: String,
}

/// What a snapshot holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The snapshot.
    pub id: SnapshotId,
    /// When it was taken.
    pub taken_at: DateTime<Utc>,
    /// The position of the database copy in its log; 0 in the snapshot of
    /// one application, which holds none.
    pub database_lsn: u64,
    /// The volumes.
    pub volumes: Vec<VolumeEntry>,
    /// The bytes of the whole snapshot.
    pub bytes: u64,
}

fn sha256_of(path: &Path) -> HostrixResult<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn size_of(dir: &Path) -> u64 {
    let mut total = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(meta) if meta.is_dir() => pending.push(entry.path()),
                Ok(meta) => total += meta.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// Archives the folder `from` into `to` (tar, gzip).
fn archive(from: &Path, to: &Path) -> HostrixResult<()> {
    let file = std::fs::File::create(to)?;
    let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    tar.follow_symlinks(false);
    tar.append_dir_all(".", from)?;
    tar.into_inner()?.finish()?.sync_all()?;
    Ok(())
}

/// Unpacks `from` into the empty folder `to`, the files given back to who
/// they were of when the server may.
fn unpack(from: &Path, to: &Path) -> HostrixResult<()> {
    let file = std::fs::File::open(from)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(true);
    tar.set_preserve_ownerships(may_give(to));
    tar.unpack(to)?;
    Ok(())
}

/// Whether the server may give the folder `dir` to another user: tried, and
/// taken back.
fn may_give(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, chown};
        std::fs::metadata(dir).is_ok_and(|meta| {
            chown(dir, Some(meta.uid().wrapping_add(1)), None).is_ok()
                && chown(dir, Some(meta.uid()), None).is_ok()
        })
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

/// The snapshots of the server.
#[derive(Clone)]
pub struct Snapshots {
    dir: PathBuf,
    storage: Storage,
    freezer: Arc<dyn Freezer>,
    /// One at a time: an application is not frozen twice at once.
    busy: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for Snapshots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshots")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl Snapshots {
    /// Snapshots kept in `dir`, of the volumes of `storage`, applications
    /// frozen by `freezer`.
    pub fn new(dir: impl Into<PathBuf>, storage: Storage, freezer: Arc<dyn Freezer>) -> Self {
        Snapshots {
            dir: dir.into(),
            storage,
            freezer,
            busy: Arc::default(),
        }
    }

    /// Snapshots of the same volumes, kept in `dir`; never at work at the
    /// same time as these.
    pub fn kept_in(&self, dir: impl Into<PathBuf>) -> Self {
        Snapshots {
            dir: dir.into(),
            ..self.clone()
        }
    }

    /// The volumes they are of.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// The folder of `id`.
    pub fn path(&self, id: SnapshotId) -> PathBuf {
        self.dir.join(id.to_string())
    }

    /// Takes a snapshot of `database` and of every volume.
    pub async fn take(&self, database: &Database) -> HostrixResult<Manifest> {
        self.take_of(None, Some(database)).await
    }

    /// Takes a snapshot of the volumes of `app` alone, without the
    /// database.
    pub async fn take_app(&self, app: AppId) -> HostrixResult<Manifest> {
        self.take_of(Some(app), None).await
    }

    async fn take_of(
        &self,
        app: Option<AppId>,
        database: Option<&Database>,
    ) -> HostrixResult<Manifest> {
        let _alone = self.busy.lock().await;
        self.clean_unfinished();
        let id = SnapshotId::new();
        let folder = self.path(id);
        std::fs::create_dir_all(folder.join("volumes"))?;
        let outcome = self.fill(id, &folder, app, database).await;
        if outcome.is_err() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        outcome
    }

    async fn fill(
        &self,
        id: SnapshotId,
        folder: &Path,
        only: Option<AppId>,
        database: Option<&Database>,
    ) -> HostrixResult<Manifest> {
        let taken_at = Utc::now();
        let mut volumes = Vec::new();
        let apps = match only {
            Some(app) => vec![app],
            None => self.apps_with_volumes()?,
        };
        for app in apps {
            let names = self.storage.names(app);
            let into = folder.join("volumes").join(app.to_string());
            std::fs::create_dir_all(&into)?;
            self.freezer.freeze(app).await?;
            let archived = {
                let storage = self.storage.clone();
                let into = into.clone();
                let names = names.clone();
                tokio::task::spawn_blocking(move || -> HostrixResult<()> {
                    for name in &names {
                        archive(
                            &storage.path(app, name)?,
                            &into.join(format!("{name}.tar.gz")),
                        )?;
                    }
                    Ok(())
                })
                .await
                .map_err(|e| HostrixError::other(format!("the archive stopped: {e}")))
            };
            // Thawed whatever happened.
            let thawed = self.freezer.thaw(app).await;
            archived??;
            thawed?;
            for name in names {
                let path = into.join(format!("{name}.tar.gz"));
                volumes.push(VolumeEntry {
                    app,
                    bytes: std::fs::metadata(&path)?.len(),
                    sha256: sha256_of(&path)?,
                    name,
                });
            }
        }
        let database_lsn = match database {
            Some(database) => database.copy_to_dir(&folder.join("database")).await?,
            None => 0,
        };
        let mut manifest = Manifest {
            id,
            taken_at,
            database_lsn,
            volumes,
            bytes: 0,
        };
        manifest.bytes = size_of(folder);
        let text = serde_json::to_string_pretty(&manifest)
            .map_err(|e| HostrixError::other(e.to_string()))?;
        let partial = folder.join("manifest.partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(partial, folder.join("manifest.json"))?;
        tracing::info!(snapshot = %id, bytes = manifest.bytes, volumes = manifest.volumes.len(), "snapshot taken");
        Ok(manifest)
    }

    fn apps_with_volumes(&self) -> HostrixResult<Vec<AppId>> {
        let Ok(entries) = std::fs::read_dir(self.storage.root()) else {
            return Ok(Vec::new());
        };
        let mut apps: Vec<AppId> = entries
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().to_string_lossy().parse().ok())
            .collect();
        apps.sort();
        Ok(apps)
    }

    /// Removes the folders left by snapshots that did not finish.
    fn clean_unfinished(&self) {
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() && !entry.path().join("manifest.json").exists() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// What the snapshot `id` holds.
    pub fn get(&self, id: SnapshotId) -> HostrixResult<Manifest> {
        let text = std::fs::read_to_string(self.path(id).join("manifest.json"))
            .map_err(|_| HostrixError::not_found("snapshot", id))?;
        serde_json::from_str(&text).map_err(|e| {
            HostrixError::Conflict(format!("the manifest of {id} cannot be read: {e}"))
        })
    }

    /// The finished snapshots, the newest first.
    pub fn list(&self) -> HostrixResult<Vec<Manifest>> {
        let mut all: Vec<Manifest> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_string_lossy().parse::<SnapshotId>().ok())
            .filter_map(|id| self.get(id).ok())
            .collect();
        all.sort_by_key(|m| std::cmp::Reverse(m.taken_at));
        Ok(all)
    }

    /// Deletes the snapshot `id`.
    pub fn delete(&self, id: SnapshotId) -> HostrixResult<()> {
        let path = self.path(id);
        if !path.exists() {
            return Err(HostrixError::not_found("snapshot", id));
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    /// Keeps the `keep` newest snapshots; answers those deleted.
    pub fn prune(&self, keep: usize) -> HostrixResult<Vec<SnapshotId>> {
        let mut deleted = Vec::new();
        for old in self.list()?.into_iter().skip(keep.max(1)) {
            self.delete(old.id)?;
            deleted.push(old.id);
        }
        Ok(deleted)
    }

    /// Checks every archive of `id` against its SHA-256.
    pub fn verify(&self, id: SnapshotId) -> HostrixResult<Manifest> {
        let manifest = self.get(id)?;
        for volume in &manifest.volumes {
            let path = self.archive_path(id, volume);
            let found = sha256_of(&path).map_err(|_| {
                HostrixError::Conflict(format!("the archive of {} is missing", volume.name))
            })?;
            if found != volume.sha256 {
                return Err(HostrixError::Conflict(format!(
                    "the archive of {} of {} is damaged",
                    volume.name, volume.app
                )));
            }
        }
        Ok(manifest)
    }

    fn archive_path(&self, id: SnapshotId, volume: &VolumeEntry) -> PathBuf {
        self.path(id)
            .join("volumes")
            .join(volume.app.to_string())
            .join(format!("{}.tar.gz", volume.name))
    }

    /// Puts the volumes of `id` back (those of `app` only, when given).
    /// The archives are checked first: a damaged one changes nothing. Each
    /// volume is unpacked beside, then exchanged at once, its application
    /// frozen meanwhile.
    pub async fn restore_volumes(
        &self,
        id: SnapshotId,
        app: Option<AppId>,
    ) -> HostrixResult<usize> {
        let _alone = self.busy.lock().await;
        let manifest = self.verify(id)?;
        let mut restored = 0;
        for volume in manifest
            .volumes
            .iter()
            .filter(|v| app.is_none_or(|a| a == v.app))
        {
            self.put_back(id, volume, volume.app).await?;
            restored += 1;
        }
        tracing::info!(snapshot = %id, volumes = restored, "volumes restored");
        Ok(restored)
    }

    /// Puts the volumes of `from` in `id` (or only `volume`) in those of
    /// `to`, as [`Snapshots::restore_volumes`]; the others are left as they
    /// are. Answers their names; not found when `id` holds none of them.
    pub async fn restore_into(
        &self,
        id: SnapshotId,
        from: AppId,
        to: AppId,
        volume: Option<&str>,
    ) -> HostrixResult<Vec<String>> {
        let _alone = self.busy.lock().await;
        let manifest = self.verify(id)?;
        let chosen: Vec<&VolumeEntry> = manifest
            .volumes
            .iter()
            .filter(|v| v.app == from && volume.is_none_or(|name| name == v.name))
            .collect();
        if chosen.is_empty() {
            return Err(HostrixError::not_found(
                "volume in the backup",
                volume.unwrap_or("any"),
            ));
        }
        for volume in &chosen {
            self.put_back(id, volume, to).await?;
        }
        tracing::info!(snapshot = %id, app = %to, volumes = chosen.len(), "volumes restored");
        Ok(chosen.iter().map(|v| v.name.clone()).collect())
    }

    async fn put_back(&self, id: SnapshotId, volume: &VolumeEntry, to: AppId) -> HostrixResult<()> {
        let source = self.archive_path(id, volume);
        self.freezer.freeze(to).await?;
        let restored = tokio::task::spawn_blocking({
            let (storage, name) = (self.storage.clone(), volume.name.clone());
            move || storage.replace(to, &name, |folder| unpack(&source, folder))
        })
        .await
        .map_err(|e| HostrixError::other(format!("the restore stopped: {e}")));
        let thawed = self.freezer.thaw(to).await;
        restored??;
        thawed
    }
}

#[cfg(test)]
mod tests;
