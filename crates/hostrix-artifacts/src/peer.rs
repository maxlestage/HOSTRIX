//! Artifacts shared between nodes, behind an interface.
//!
//! A node that has an artifact can hand it to another as a **bundle**: a
//! gzipped tar of its record (`artifact.json`) and its files (`files/`).
//! The node that receives it trusts nothing in it:
//!
//! - the record must be the one expected (application, build, SHA-256:
//!   the one the database recorded when it was built, when known);
//! - only plain files, folders and relative links that stay inside are
//!   taken, never more bytes than the artifact has;
//! - the digest of the files is computed again and must be the expected
//!   one; otherwise the bundle is refused and nothing is kept.
//!
//! [`ArtifactPeer`] is where artifacts come from: [`LocalPeer`], a store
//! on the same machine (and the model of a node reached over the network);
//! or the server that leads a quorum (`hostrix-quorum`). [`ArtifactStore::obtain`] uses the local artifact when it is
//! sound, else asks the peers in turn.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId};

use crate::{ArtifactStore, FILES, RECORD, StoredArtifact, digest};

/// The largest record a bundle may hold.
const MAX_RECORD: u64 = 64 * 1024;

/// Where artifacts can be fetched from: another node, a shared registry.
#[async_trait]
pub trait ArtifactPeer: Send + Sync + std::fmt::Debug {
    /// Its name, for the logs and the errors.
    fn name(&self) -> String;

    /// What it has of the artifact of `build`, if it has it.
    async fn describe(&self, app: AppId, build: BuildId) -> HostrixResult<Option<StoredArtifact>>;

    /// Writes the bundle of the artifact of `build` to `dest`.
    async fn download(&self, app: AppId, build: BuildId, dest: &Path) -> HostrixResult<()>;
}

/// A store of the same machine, as a peer.
#[derive(Debug, Clone)]
pub struct LocalPeer {
    name: String,
    store: ArtifactStore,
}

impl LocalPeer {
    /// The peer `name`, serving the artifacts of `store`.
    pub fn new(name: impl Into<String>, store: ArtifactStore) -> Self {
        LocalPeer {
            name: name.into(),
            store,
        }
    }
}

#[async_trait]
impl ArtifactPeer for LocalPeer {
    fn name(&self) -> String {
        self.name.clone()
    }

    async fn describe(&self, app: AppId, build: BuildId) -> HostrixResult<Option<StoredArtifact>> {
        match self.store.get(app, build).await {
            Ok(artifact) => Ok(Some(artifact)),
            Err(HostrixError::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn download(&self, app: AppId, build: BuildId, dest: &Path) -> HostrixResult<()> {
        self.store.bundle(app, build, dest).await.map(|_| ())
    }
}

fn refused(what: impl std::fmt::Display) -> HostrixError {
    HostrixError::invalid(format!("the bundle is refused: {what}"))
}

/// Whether `path` is relative and stays where it is put.
fn inside(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
        && path.components().next().is_some()
}

impl ArtifactStore {
    /// Writes the bundle of the artifact of `build` to `dest`, once its
    /// files are checked against its digest.
    pub async fn bundle(
        &self,
        app: AppId,
        build: BuildId,
        dest: &Path,
    ) -> HostrixResult<StoredArtifact> {
        let artifact = self.get(app, build).await?;
        self.verify(&artifact).await?;
        let dir = self.dir(app, build);
        let dest = dest.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let file = std::fs::File::create(&dest)?;
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut tar = tar::Builder::new(gz);
            tar.follow_symlinks(false);
            tar.append_path_with_name(dir.join(RECORD), RECORD)?;
            tar.append_dir_all(FILES, dir.join(FILES))?;
            tar.into_inner()?.finish()?.sync_all()?;
            HostrixResult::Ok(())
        })
        .await
        .map_err(|e| HostrixError::other(format!("bundling the artifact failed: {e}")))??;
        Ok(artifact)
    }

    /// Takes the bundle at `bundle` as the artifact `expected`, once
    /// checked; nothing is kept from a bundle that is refused.
    pub async fn receive(
        &self,
        bundle: &Path,
        expected: &StoredArtifact,
    ) -> HostrixResult<StoredArtifact> {
        if let Ok(have) = self.get(expected.app, expected.build).await
            && have.sha256 == expected.sha256
            && self.verify(&have).await.is_ok()
        {
            return Ok(have);
        }
        let staging =
            self.root
                .join(".incoming")
                .join(format!("{}-{}", expected.build, std::process::id()));
        let dir = self.dir(expected.app, expected.build);
        let bundle = bundle.to_path_buf();
        let expected = expected.clone();
        let received = tokio::task::spawn_blocking(move || {
            let _ = std::fs::remove_dir_all(&staging);
            std::fs::create_dir_all(&staging)?;
            let result = unpack(&bundle, &staging, &expected).and_then(|()| {
                let actual = digest(&staging.join(FILES))?;
                if actual != expected.sha256 {
                    return Err(refused(format!(
                        "its files have the digest {actual}, not {}",
                        expected.sha256
                    )));
                }
                // In place: the files, then the record last.
                std::fs::create_dir_all(&dir)?;
                let _ = std::fs::remove_file(dir.join(RECORD));
                let files = dir.join(FILES);
                if files.exists() {
                    std::fs::remove_dir_all(&files)?;
                }
                std::fs::rename(staging.join(FILES), &files)?;
                let record = serde_json::to_vec_pretty(&expected)
                    .map_err(|e| HostrixError::other(e.to_string()))?;
                let partial = dir.join(format!("{RECORD}.partial"));
                std::fs::write(&partial, record)?;
                std::fs::rename(&partial, dir.join(RECORD))?;
                Ok(expected)
            });
            let _ = std::fs::remove_dir_all(&staging);
            result
        })
        .await
        .map_err(|e| HostrixError::other(format!("receiving the artifact failed: {e}")))??;
        tracing::info!(
            app = %received.app,
            build = %received.build,
            sha256 = %received.sha256,
            "artifact received"
        );
        Ok(received)
    }

    /// The artifact of `build`: this node's when it is sound, else the
    /// first of `peers` that has it, checked. `sha256`, when known (from
    /// the database), is the digest it must have, whoever has it.
    pub async fn obtain(
        &self,
        app: AppId,
        build: BuildId,
        sha256: Option<&str>,
        peers: &[Arc<dyn ArtifactPeer>],
    ) -> HostrixResult<StoredArtifact> {
        if let Ok(have) = self.get(app, build).await
            && sha256.is_none_or(|s| s == have.sha256)
            && self.verify(&have).await.is_ok()
        {
            return Ok(have);
        }
        let mut tried = Vec::new();
        for peer in peers {
            let outcome = async {
                let Some(described) = peer.describe(app, build).await? else {
                    return Err(HostrixError::not_found("artifact", build));
                };
                if described.app != app || described.build != build {
                    return Err(refused("it describes another artifact"));
                }
                if let Some(sha256) = sha256
                    && described.sha256 != sha256
                {
                    return Err(refused(format!(
                        "it has the digest {}, not {sha256}",
                        described.sha256
                    )));
                }
                let incoming = self.root.join(".incoming");
                tokio::fs::create_dir_all(&incoming).await?;
                let file = incoming.join(format!("{build}-{}.bundle", std::process::id()));
                let result = match peer.download(app, build, &file).await {
                    Ok(()) => self.receive(&file, &described).await,
                    Err(e) => Err(e),
                };
                let _ = tokio::fs::remove_file(&file).await;
                result
            }
            .await;
            match outcome {
                Ok(artifact) => return Ok(artifact),
                Err(error) => {
                    tracing::warn!(peer = %peer.name(), %build, %error, "artifact not obtained");
                    tried.push(format!("{}: {error}", peer.name()));
                }
            }
        }
        Err(HostrixError::NotFound {
            what: "artifact",
            id: if tried.is_empty() {
                format!("{build} (not on this node, and no peer to ask)")
            } else {
                format!("{build} ({})", tried.join("; "))
            },
        })
    }
}

/// Unpacks the bundle at `bundle` into `staging`, taking only the record
/// (which must be `expected`) and the files, within the size of `expected`.
fn unpack(bundle: &Path, staging: &Path, expected: &StoredArtifact) -> HostrixResult<()> {
    let file = std::fs::File::open(bundle)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(true);
    tar.set_overwrite(false);
    let mut bytes = 0u64;
    let mut record = None;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path: PathBuf = entry.path()?.into_owned();
        if path == Path::new(RECORD) {
            if entry.size() > MAX_RECORD {
                return Err(refused("its record is too large"));
            }
            let mut text = Vec::new();
            entry.read_to_end(&mut text)?;
            record = Some(
                serde_json::from_slice::<StoredArtifact>(&text)
                    .map_err(|e| refused(format!("its record does not read: {e}")))?,
            );
            continue;
        }
        let Ok(inner) = path.strip_prefix(FILES) else {
            return Err(refused(format!(
                "{} is not one of its files",
                path.display()
            )));
        };
        if !inner.as_os_str().is_empty() && !inside(inner) {
            return Err(refused(format!("{} leaves its folder", path.display())));
        }
        let kind = entry.header().entry_type();
        if kind.is_symlink() {
            let target = entry
                .link_name()?
                .ok_or_else(|| refused("a link without a target"))?
                .into_owned();
            // Relative, and not above the folder of the link.
            let depth = inner.components().count().saturating_sub(1);
            let mut level: isize = isize::try_from(depth).unwrap_or(0);
            for part in target.components() {
                match part {
                    Component::Normal(_) => level += 1,
                    Component::ParentDir => level -= 1,
                    Component::CurDir => {}
                    _ => level = -1,
                }
                if level < 0 {
                    return Err(refused(format!(
                        "the link {} points outside",
                        path.display()
                    )));
                }
            }
        } else if kind.is_file() {
            bytes = bytes.saturating_add(entry.size());
            if bytes > expected.bytes {
                return Err(refused(format!(
                    "it holds more than the {} bytes of the artifact",
                    expected.bytes
                )));
            }
        } else if !kind.is_dir() {
            return Err(refused(format!(
                "{} is neither a file, a folder nor a link",
                path.display()
            )));
        }
        if !entry.unpack_in(staging)? {
            return Err(refused(format!("{} leaves its folder", path.display())));
        }
    }
    let record = record.ok_or_else(|| refused("it has no record"))?;
    if record.app != expected.app
        || record.build != expected.build
        || record.sha256 != expected.sha256
    {
        return Err(refused("its record is not the artifact expected"));
    }
    if !staging.join(FILES).is_dir() {
        std::fs::create_dir_all(staging.join(FILES))?;
    }
    Ok(())
}
