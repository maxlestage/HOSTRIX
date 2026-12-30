//! # Hostrix hostrix-artifacts
//!
//! The artifacts of builds, kept per application and numbered (`v1`,
//! `v2`…): `<root>/<app>/<build>/` holds the files, `artifact.json`
//! beside them says what they are.
//!
//! - [`ArtifactStore::adopt`] takes the folder a build packaged, moves it
//!   into the store, and records its version, its size and its SHA-256
//!   ([`digest`]: every path, kind and byte, so the same files give the
//!   same digest);
//! - [`ArtifactStore::verify`] computes the digest again before a
//!   deployment: a corrupted or altered artifact is never started;
//! - [`ArtifactStore::cleanup_with`] applies a [`Retention`]: the newest
//!   artifacts of each application, those younger than a maximum age,
//!   within a size per application; the newest one and those still in use
//!   (the running release, the one to roll back to) are always kept;
//! - [`peer`]: artifacts shared between nodes, behind an interface
//!   ([`peer::ArtifactPeer`]): a node that lacks one fetches it from
//!   another, as a bundle whose digest it checks before keeping it;
//! - [`sent`]: the files of the applications that have no repository.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hostrix_contracts::model::ExecutionMode;
use hostrix_contracts::prelude::{ErrorKind, HostrixError, HostrixResult};
use hostrix_core::clock::{Clock, Timestamp};
use hostrix_core::id::{AppId, BuildId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The record beside the files of an artifact.
pub const RECORD: &str = "artifact.json";
/// The folder holding the files of an artifact.
pub const FILES: &str = "files";

/// The SHA-256 of a folder: every relative path, its kind and its content,
/// in order.
pub fn digest(dir: &Path) -> HostrixResult<String> {
    fn walk(dir: &Path, root: &Path, hasher: &mut Sha256) -> HostrixResult<()> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                hasher.update(b"L");
                hasher.update(relative.as_bytes());
                hasher.update([0]);
                hasher.update(std::fs::read_link(&path)?.to_string_lossy().as_bytes());
            } else if kind.is_dir() {
                hasher.update(b"D");
                hasher.update(relative.as_bytes());
                walk(&path, root, hasher)?;
            } else {
                hasher.update(b"F");
                hasher.update(relative.as_bytes());
                hasher.update([0]);
                let mut file = std::fs::File::open(&path)?;
                let mut buffer = [0u8; 64 * 1024];
                loop {
                    let read = std::io::Read::read(&mut file, &mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    hasher.update(&buffer[..read]);
                }
            }
            hasher.update([0]);
        }
        Ok(())
    }
    let mut hasher = Sha256::new();
    walk(dir, dir, &mut hasher)?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn size_of(dir: &Path) -> HostrixResult<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            total += size_of(&entry.path())?;
        } else if kind.is_file() {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}

/// An artifact in the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredArtifact {
    /// The application.
    pub app: AppId,
    /// The build that made it.
    pub build: BuildId,
    /// Its number in the application, from 1.
    pub version: u64,
    /// The SHA-256 of its files.
    pub sha256: String,
    /// The size of its files, in bytes.
    pub bytes: u64,
    /// How it runs.
    pub mode: ExecutionMode,
    /// The command that starts it, relative to its files.
    pub start_command: Option<String>,
    /// When it was stored.
    pub created_at: Timestamp,
}

/// What a cleanup did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cleanup {
    /// The artifacts removed.
    pub removed: Vec<BuildId>,
    /// The bytes given back.
    pub freed_bytes: u64,
}

/// Which artifacts of an application are kept. Whatever it says, the
/// newest one and those in use are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// How many of the newest are kept.
    pub keep: usize,
    /// Older than this, an artifact goes (beyond the newest one).
    pub max_age: Option<std::time::Duration>,
    /// What all of them may weigh, in bytes: past it, the oldest go first.
    pub max_bytes: Option<u64>,
}

impl Default for Retention {
    fn default() -> Self {
        Retention {
            keep: 5,
            max_age: None,
            max_bytes: None,
        }
    }
}

/// Adds to `found` the files under `dir` written after `stored`, relative to
/// `root`.
fn written_since(
    root: &Path,
    dir: &Path,
    stored: std::time::SystemTime,
    found: &mut Vec<PathBuf>,
) -> HostrixResult<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        // Not followed: what a link leads to is not of the artifact.
        let Ok(about) = entry.metadata() else {
            continue;
        };
        let path = entry.path();
        if about.is_dir() {
            written_since(root, &path, stored, found)?;
        } else if about.modified()? > stored {
            found.push(path.strip_prefix(root).unwrap_or(&path).to_owned());
        }
    }
    Ok(())
}

/// The artifacts, under one folder.
#[derive(Debug, Clone)]
pub struct ArtifactStore {
    root: PathBuf,
    clock: Arc<dyn Clock>,
    retention: Retention,
    sealed: bool,
}

impl ArtifactStore {
    /// A store under `root`, keeping artifacts as [`Retention::default`]
    /// says.
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        ArtifactStore {
            root: root.into(),
            clock,
            retention: Retention::default(),
            sealed: false,
        }
    }

    /// The same store; `sealed` when what runs from it cannot write there.
    #[must_use]
    pub fn sealed(mut self, sealed: bool) -> Self {
        self.sealed = sealed;
        self
    }

    /// The same store, keeping artifacts as `retention` says.
    #[must_use]
    pub fn with_retention(mut self, retention: Retention) -> Self {
        self.retention = retention;
        self
    }

    /// What the store keeps.
    pub fn retention(&self) -> Retention {
        self.retention
    }

    /// Where the store is.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn dir(&self, app: AppId, build: BuildId) -> PathBuf {
        self.root.join(app.to_string()).join(build.to_string())
    }

    /// Where the files of an artifact are.
    pub fn files(&self, artifact: &StoredArtifact) -> PathBuf {
        self.dir(artifact.app, artifact.build).join(FILES)
    }

    /// Moves the folder `packaged` (made by `build` of `app`) into the
    /// store, and records it as the next version of the application.
    pub async fn adopt(
        &self,
        app: AppId,
        build: BuildId,
        packaged: &Path,
        mode: ExecutionMode,
        start_command: Option<String>,
    ) -> HostrixResult<StoredArtifact> {
        let store = self.clone();
        let packaged = packaged.to_path_buf();
        let created_at = self.clock.now();
        tokio::task::spawn_blocking(move || {
            let dir = store.dir(app, build);
            if dir.join(RECORD).is_file() {
                return Err(HostrixError::Conflict(format!(
                    "the build {build} already has its artifact"
                )));
            }
            if !packaged.is_dir() {
                return Err(HostrixError::not_found(
                    "packaged artifact",
                    packaged.display(),
                ));
            }
            let version = store
                .list_blocking(app)?
                .first()
                .map_or(1, |a| a.version + 1);
            std::fs::create_dir_all(&dir)?;
            let files = dir.join(FILES);
            if files.exists() {
                std::fs::remove_dir_all(&files)?;
            }
            // A rename on the same disk; a copy otherwise.
            if std::fs::rename(&packaged, &files).is_err() {
                copy_tree(&packaged, &files)?;
                std::fs::remove_dir_all(&packaged)?;
            }
            let artifact = StoredArtifact {
                app,
                build,
                version,
                sha256: digest(&files)?,
                bytes: size_of(&files)?,
                mode,
                start_command,
                created_at,
            };
            let record = serde_json::to_vec_pretty(&artifact)
                .map_err(|e| HostrixError::other(e.to_string()))?;
            // The record last: an artifact without it was never stored.
            let partial = dir.join(format!("{RECORD}.partial"));
            std::fs::write(&partial, record)?;
            std::fs::rename(&partial, dir.join(RECORD))?;
            tracing::info!(%app, %build, version, sha256 = %artifact.sha256, "artifact stored");
            Ok(artifact)
        })
        .await
        .map_err(|e| HostrixError::other(format!("storing the artifact failed: {e}")))?
    }

    fn read(dir: &Path) -> Option<StoredArtifact> {
        let bytes = std::fs::read(dir.join(RECORD)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn list_blocking(&self, app: AppId) -> HostrixResult<Vec<StoredArtifact>> {
        let mut found: Vec<StoredArtifact> = std::fs::read_dir(self.root.join(app.to_string()))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|e| Self::read(&e.path()))
            .collect();
        found.sort_by_key(|a| std::cmp::Reverse(a.version));
        Ok(found)
    }

    /// The artifacts of `app`, the newest first.
    pub async fn list(&self, app: AppId) -> HostrixResult<Vec<StoredArtifact>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.list_blocking(app))
            .await
            .map_err(|e| HostrixError::other(format!("listing the artifacts failed: {e}")))?
    }

    /// The artifacts of every application.
    pub async fn every(&self) -> HostrixResult<Vec<StoredArtifact>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(&store.root).into_iter().flatten() {
                let name = entry?.file_name();
                if let Some(app) = name.to_str().and_then(|name| name.parse().ok()) {
                    found.extend(store.list_blocking(app)?);
                }
            }
            Ok(found)
        })
        .await
        .map_err(|e| HostrixError::other(format!("listing the artifacts failed: {e}")))?
    }

    /// How long ago `artifact` was made.
    pub fn age(&self, artifact: &StoredArtifact) -> std::time::Duration {
        let age = self.clock.now() - artifact.created_at;
        age.to_std().unwrap_or_default()
    }

    /// Removes the artifact of `build`, used by nothing any more.
    pub async fn remove(&self, app: AppId, build: BuildId) -> HostrixResult<()> {
        let dir = self.dir(app, build);
        match tokio::fs::remove_dir_all(dir).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Removes all that is kept of `app`, deleted.
    pub async fn forget(&self, app: AppId) -> HostrixResult<()> {
        match tokio::fs::remove_dir_all(self.root.join(app.to_string())).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Says that `app` is still served from here: [`forget_idle`] leaves it
    /// alone for a while.
    ///
    /// [`forget_idle`]: ArtifactStore::forget_idle
    pub fn touch(&self, app: AppId) -> HostrixResult<()> {
        let dir = std::fs::File::open(self.root.join(app.to_string()))?;
        Ok(dir.set_modified(std::time::SystemTime::now())?)
    }

    /// Removes all that is kept of the applications that are not in
    /// `in_use`, when nothing came for them for `idle`; how many.
    pub async fn forget_idle(
        &self,
        in_use: &BTreeSet<AppId>,
        idle: std::time::Duration,
    ) -> HostrixResult<usize> {
        let mut forgotten = 0;
        let mut apps = match tokio::fs::read_dir(&self.root).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            found => found?,
        };
        while let Some(entry) = apps.next_entry().await? {
            let name = entry.file_name();
            let Some(app) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            let since = entry.metadata().await?.modified()?.elapsed();
            if !in_use.contains(&app) && since.is_ok_and(|since| since >= idle) {
                self.forget(app).await?;
                forgotten += 1;
            }
        }
        Ok(forgotten)
    }

    /// The artifact of `build`.
    pub async fn get(&self, app: AppId, build: BuildId) -> HostrixResult<StoredArtifact> {
        let dir = self.dir(app, build);
        tokio::task::spawn_blocking(move || Self::read(&dir))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))?
            .ok_or_else(|| HostrixError::not_found("artifact", build))
    }

    /// Computes the digest of the artifact again; an error when its files
    /// changed since it was stored.
    pub async fn verify(&self, artifact: &StoredArtifact) -> HostrixResult<()> {
        let files = self.files(artifact);
        let expected = artifact.sha256.clone();
        let actual = tokio::task::spawn_blocking(move || digest(&files))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??;
        if actual == expected {
            Ok(())
        } else {
            Err(HostrixError::Conflict(format!(
                "the artifact of {} changed since it was built (sha256 {actual}, expected {expected})",
                artifact.build
            )))
        }
    }

    /// Whether the artifact may run again: like [`ArtifactStore::verify`], but
    /// an application that is not kept from its folder may have written there
    /// (a cache, a log, a small database), and starts again all the same. The
    /// files it wrote, none when nothing changed.
    pub async fn verify_to_run(&self, artifact: &StoredArtifact) -> HostrixResult<Vec<PathBuf>> {
        let Err(changed) = self.verify(artifact).await else {
            return Ok(Vec::new());
        };
        if self.sealed || changed.kind() != ErrorKind::Conflict {
            return Err(changed);
        }
        let files = self.files(artifact);
        let record = self.dir(artifact.app, artifact.build).join(RECORD);
        let written = tokio::task::spawn_blocking(move || {
            // Written last: whatever changed by itself, a disk going bad, says
            // an older date.
            let stored = std::fs::metadata(record)?.modified()?;
            let mut written = Vec::new();
            written_since(&files, &files, stored, &mut written)?;
            Ok::<_, HostrixError>(written)
        })
        .await
        .map_err(|e| HostrixError::other(e.to_string()))??;
        match written.is_empty() {
            true => Err(changed),
            false => Ok(written),
        }
    }

    /// Keeps the `keep` newest artifacts of `app` and those of `in_use`,
    /// removes the others.
    pub async fn cleanup(
        &self,
        app: AppId,
        keep: usize,
        in_use: &[BuildId],
    ) -> HostrixResult<Cleanup> {
        let retention = Retention {
            keep,
            ..self.retention
        };
        self.cleanup_with(app, retention, in_use).await
    }

    /// Applies the retention of the store to `app`, keeping those of
    /// `in_use`.
    pub async fn clean(&self, app: AppId, in_use: &[BuildId]) -> HostrixResult<Cleanup> {
        self.cleanup_with(app, self.retention, in_use).await
    }

    /// Keeps of the artifacts of `app` what `retention` says, the newest
    /// one and those of `in_use`; removes the others.
    pub async fn cleanup_with(
        &self,
        app: AppId,
        retention: Retention,
        in_use: &[BuildId],
    ) -> HostrixResult<Cleanup> {
        let store = self.clone();
        let in_use: BTreeSet<BuildId> = in_use.iter().copied().collect();
        let now = self.clock.now();
        tokio::task::spawn_blocking(move || {
            let mut report = Cleanup::default();
            let mut kept: Vec<StoredArtifact> = Vec::new();
            for (index, artifact) in store.list_blocking(app)?.into_iter().enumerate() {
                let protected = index == 0 || in_use.contains(&artifact.build);
                let too_old = retention.max_age.is_some_and(|max| {
                    (now - artifact.created_at)
                        .to_std()
                        .is_ok_and(|age| age > max)
                });
                if protected || (index < retention.keep && !too_old) {
                    kept.push(artifact);
                    continue;
                }
                std::fs::remove_dir_all(store.dir(app, artifact.build))?;
                report.freed_bytes += artifact.bytes;
                report.removed.push(artifact.build);
            }
            // Within the size: the oldest go first.
            if let Some(max) = retention.max_bytes {
                let mut total: u64 = kept.iter().map(|a| a.bytes).sum();
                for (index, artifact) in kept.iter().enumerate().rev() {
                    if total <= max {
                        break;
                    }
                    if index == 0 || in_use.contains(&artifact.build) {
                        continue;
                    }
                    std::fs::remove_dir_all(store.dir(app, artifact.build))?;
                    total -= artifact.bytes;
                    report.freed_bytes += artifact.bytes;
                    report.removed.push(artifact.build);
                }
            }
            // Folders without their record are leftovers of a crash.
            for entry in std::fs::read_dir(store.root.join(app.to_string()))
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
            {
                if !entry.path().join(RECORD).is_file() {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
            Ok(report)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the cleanup failed: {e}")))?
    }
}

fn copy_tree(from: &Path, to: &Path) -> HostrixResult<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

pub mod peer;
pub mod sent;

#[cfg(test)]
mod tests;
