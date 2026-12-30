//! # Hostrix hostrix-storage
//!
//! The persistent volumes of the applications:
//!
//! - a volume is a folder of the server, `data_dir/volumes/<app>/<name>`,
//!   mounted where the manifest says (`[run] volumes = { data =
//!   "/var/lib/data" }`); it outlives the releases, the rollbacks and the
//!   restarts, and goes only when it is deleted; the volumes of an
//!   application deleted are set aside for a while ([`Storage::set_aside`]);
//! - its folder belongs to the user the containers run as (when the
//!   server can give it), readable by no one else;
//! - each application has a **quota** for all its volumes together: the
//!   usage is measured ([`Storage::usage`]), an alert is raised at 90 %
//!   and again past the quota ([`Storage::check`]), and the volumes are
//!   shown with their size.
//!
//! What a volume holds is taken away in one file ([`Storage::archive`]).
//!
//! Measuring walks the folders (symbolic links are not followed): kernel
//! quotas need a file system prepared for them, which a VPS rarely has.

mod archive;
mod deleted;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
pub use deleted::Deleted;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use serde::{Deserialize, Serialize};

/// How long the volumes of a deleted application are kept, unless said.
pub const KEEP_DELETED_DAYS: u32 = 30;

/// The share of the quota past which an application is warned.
pub const WARN_AT: f64 = 0.9;

/// What one volume holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeUsage {
    /// Its name.
    pub name: String,
    /// The bytes of its files.
    pub bytes: u64,
    /// How many files.
    pub files: u64,
}

/// Where an application stands with its quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Below 90 %.
    Fine,
    /// 90 % or more.
    Near,
    /// Past the quota.
    Over,
}

/// The volumes of an application against its quota.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaState {
    /// The bytes of all its volumes.
    pub used: u64,
    /// Its quota, in bytes.
    pub quota: u64,
    /// Where it stands.
    pub level: Level,
}

fn check_name(name: &str) -> HostrixResult<()> {
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "`{name}` is not a volume name (lowercase letters, digits, - and _)"
        )))
    }
}

/// Adds up the files under `dir`, without following links.
fn measure(dir: &Path) -> HostrixResult<(u64, u64)> {
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    Ok((bytes, files))
}

/// The volumes of the server.
#[derive(Debug, Clone)]
pub struct Storage {
    root: PathBuf,
    quota: u64,
    keep_deleted: u32,
    owner: Option<(u32, u32)>,
    levels: Arc<Mutex<HashMap<AppId, Level>>>,
}

impl Storage {
    /// Volumes under `root`, `quota` bytes per application.
    pub fn new(root: impl Into<PathBuf>, quota: u64) -> Self {
        Storage {
            root: root.into(),
            quota,
            keep_deleted: KEEP_DELETED_DAYS,
            owner: None,
            levels: Arc::default(),
        }
    }

    /// The same, the folders given to `uid:gid` (the user of the
    /// containers) when the server can.
    pub fn owned_by(mut self, uid: u32, gid: u32) -> Self {
        self.owner = Some((uid, gid));
        self
    }

    /// The same, what a deleted application had kept for `days`.
    pub fn keeping_deleted(mut self, days: u32) -> Self {
        self.keep_deleted = days;
        self
    }

    /// Until when what is set aside at `now` stays.
    pub fn until(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        now + chrono::Duration::days(i64::from(self.keep_deleted))
    }

    /// Where the volumes are.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The quota of an application, in bytes.
    pub fn quota(&self) -> u64 {
        self.quota
    }

    /// The folder of the volume `name` of `app`.
    pub fn path(&self, app: AppId, name: &str) -> HostrixResult<PathBuf> {
        check_name(name)?;
        Ok(self.root.join(app.to_string()).join(name))
    }

    /// The folder of the volume, made if it does not exist yet.
    pub fn ensure(&self, app: AppId, name: &str) -> HostrixResult<PathBuf> {
        let path = self.path(app, name)?;
        self.finish_exchange(app, name)?;
        if !path.is_dir() {
            self.make(&path)?;
            tracing::info!(%app, volume = name, "volume made");
        }
        Ok(path)
    }

    /// Where a volume is set aside while it is replaced.
    fn aside(&self, app: AppId, name: &str) -> PathBuf {
        self.root.join(format!(".old-{app}-{name}"))
    }

    /// Ends what [`Storage::replace`] was doing when the server stopped: the
    /// volume set aside comes back when nothing took its place.
    fn finish_exchange(&self, app: AppId, name: &str) -> HostrixResult<()> {
        let (path, old) = (self.path(app, name)?, self.aside(app, name));
        if old.exists() && !path.exists() {
            std::fs::create_dir_all(self.root.join(app.to_string()))?;
            std::fs::rename(&old, &path)?;
            tracing::warn!(%app, volume = name, "volume put back as it was before a restore cut short");
        }
        Ok(())
    }

    /// Makes the folder `path`, for a volume.
    fn make(&self, path: &Path) -> HostrixResult<()> {
        std::fs::create_dir_all(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o770))?;
            if let Some((uid, gid)) = self.owner
                && let Err(error) = std::os::unix::fs::chown(path, Some(uid), Some(gid))
            {
                // A server without any privilege: the container is then of
                // the user of the folder.
                tracing::debug!(path = %path.display(), %error, "volume kept by the server's user");
            }
        }
        Ok(())
    }

    /// Puts in place of the volume `name` of `app` what `fill` writes in a
    /// new folder: beside it, then exchanged at once. When `fill` fails, the
    /// volume is as it was. An instance that runs keeps the folder it
    /// mounted, now deleted, until it is started again.
    pub fn replace(
        &self,
        app: AppId,
        name: &str,
        fill: impl FnOnce(&Path) -> HostrixResult<()>,
    ) -> HostrixResult<()> {
        let path = self.path(app, name)?;
        // Beside the folders of the applications, on the same disk; what an
        // exchange cut short left goes first, but never the only copy.
        let new = self.root.join(format!(".new-{app}-{name}"));
        let old = self.aside(app, name);
        self.finish_exchange(app, name)?;
        if old.exists() {
            std::fs::remove_dir_all(&old)?;
        }
        if new.exists() {
            std::fs::remove_dir_all(&new)?;
        }
        self.make(&new)?;
        if let Err(error) = fill(&new) {
            let _ = std::fs::remove_dir_all(&new);
            return Err(error);
        }
        std::fs::create_dir_all(self.root.join(app.to_string()))?;
        let had_one = path.exists();
        if had_one {
            std::fs::rename(&path, &old)?;
        }
        if let Err(error) = std::fs::rename(&new, &path) {
            if had_one {
                std::fs::rename(&old, &path)?;
            }
            let _ = std::fs::remove_dir_all(&new);
            return Err(error.into());
        }
        if had_one {
            std::fs::remove_dir_all(&old)?;
        }
        Ok(())
    }

    /// The names of the volumes of `app`, without measuring them.
    pub fn names(&self, app: AppId) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join(app.to_string()))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The volumes of `app`, by name, with what they hold.
    pub fn usage(&self, app: AppId) -> HostrixResult<Vec<VolumeUsage>> {
        let dir = self.root.join(app.to_string());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut volumes = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            if !entry.path().is_dir() {
                continue;
            }
            let (bytes, files) = measure(&entry.path())?;
            volumes.push(VolumeUsage {
                name: entry.file_name().to_string_lossy().into_owned(),
                bytes,
                files,
            });
        }
        volumes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(volumes)
    }

    /// Where `app` stands with its quota.
    pub fn state(&self, app: AppId) -> HostrixResult<QuotaState> {
        let used = self.usage(app)?.iter().map(|v| v.bytes).sum::<u64>();
        #[allow(clippy::cast_precision_loss)]
        let ratio = if self.quota == 0 {
            f64::INFINITY
        } else {
            used as f64 / self.quota as f64
        };
        let level = if used > self.quota {
            Level::Over
        } else if ratio >= WARN_AT {
            Level::Near
        } else {
            Level::Fine
        };
        Ok(QuotaState {
            used,
            quota: self.quota,
            level,
        })
    }

    /// The applications whose level got worse since the last check (to
    /// alert once per crossing, not at every check).
    pub fn check(&self) -> HostrixResult<Vec<(AppId, QuotaState)>> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Ok(Vec::new());
        };
        let mut worse = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let Ok(app) = entry.file_name().to_string_lossy().parse::<AppId>() else {
                continue;
            };
            let state = self.state(app)?;
            let mut levels = self.levels.lock().unwrap_or_else(PoisonError::into_inner);
            let before = levels.insert(app, state.level).unwrap_or(Level::Fine);
            let rank = |l: Level| match l {
                Level::Fine => 0,
                Level::Near => 1,
                Level::Over => 2,
            };
            if rank(state.level) > rank(before) {
                worse.push((app, state));
            }
        }
        Ok(worse)
    }

    /// What can no longer be read in the volumes (a disk failing, rights
    /// changed): every folder listed, every file opened, nothing read. The
    /// problems, by path.
    pub fn unreadable(&self) -> Vec<String> {
        Self::unread(&self.root)
    }

    /// The same, in the volume `name` of `app`; paths are said from there.
    pub fn unreadable_in(&self, app: AppId, name: &str) -> HostrixResult<Vec<String>> {
        let folder = self.path(app, name)?;
        let here = format!("{}/", folder.display());
        let said = Self::unread(&folder).into_iter();
        Ok(said.map(|one| one.replace(&here, "")).collect())
    }

    fn unread(root: &Path) -> Vec<String> {
        let mut problems = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && dir == root => {
                    return problems;
                }
                Err(error) => {
                    problems.push(format!("{}: {error}", dir.display()));
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        problems.push(format!("{}: {error}", dir.display()));
                        continue;
                    }
                };
                let path = entry.path();
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => pending.push(path),
                    Ok(kind) if kind.is_file() => {
                        if let Err(error) = std::fs::File::open(&path) {
                            problems.push(format!("{}: {error}", path.display()));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => problems.push(format!("{}: {error}", path.display())),
                }
            }
        }
        problems
    }

    /// Writes all that the volume `name` of `app` holds to `to`: an archive
    /// (tar), compressed (gzip). Its links stay links, and none is followed;
    /// what appears or goes meanwhile is there or not; a file being written
    /// is as long as it was when it was reached.
    pub fn archive(&self, app: AppId, name: &str, to: impl std::io::Write) -> HostrixResult<()> {
        let folder = self.path(app, name)?;
        let packed = flate2::write::GzEncoder::new(to, flate2::Compression::fast());
        let mut archive = tar::Builder::new(packed);
        archive::folder(&mut archive, &folder)?;
        std::io::Write::flush(&mut archive.into_inner()?.finish()?)?;
        Ok(())
    }

    /// Deletes the volume `name` of `app`; whether it existed.
    pub fn remove(&self, app: AppId, name: &str) -> HostrixResult<bool> {
        let path = self.path(app, name)?;
        if !path.exists() {
            return Ok(false);
        }
        std::fs::remove_dir_all(&path)?;
        tracing::info!(%app, volume = name, "volume deleted");
        Ok(true)
    }

    /// Deletes every volume of `app`, those set aside too, for good.
    pub fn remove_app(&self, app: AppId) -> HostrixResult<()> {
        self.delete_asides_of(app)?;
        let dir = self.root.join(app.to_string());
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        self.levels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&app);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
