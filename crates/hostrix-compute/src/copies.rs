//! The disks, as something that is copied elsewhere: those of the machines
//! and those apart, as they are at one moment, while the machines run.
//!
//! A copy is taken of a snapshot, which goes away after it. It is what the
//! machine would find had its power been cut then.

use std::path::Path;

use async_trait::async_trait;
use hostrix_contracts::cloud::{CopyFile, CopySource};

use super::*;

/// The snapshot a copy is made from: nobody else's.
pub(crate) const COPY: &str = "hostrix-copy";

#[async_trait]
impl CopySource for Compute {
    fn kinds(&self) -> &'static [ResourceKind] {
        &[ResourceKind::Instance, ResourceKind::Volume]
    }

    async fn to_copy(&self) -> HostrixResult<Vec<Resource>> {
        let mut all = self.list(None).await?;
        all.extend(self.volumes(None).await?);
        all.retain(|resource| {
            // Neither what is not made yet nor what is lost.
            let there = matches!(
                resource.state,
                ResourceState::Active | ResourceState::Degraded
            );
            there && self.on(resource).is_ok_and(|(host, _)| host.gives_copies())
        });
        Ok(all)
    }

    async fn one(&self, id: ResourceId) -> HostrixResult<Resource> {
        self.0.store.get(id).await
    }

    async fn take(&self, of: &Resource, work: &Path) -> HostrixResult<Vec<CopyFile>> {
        let (host, id) = self.on(of)?;
        {
            let _busy = self.alone(id).await?;
            // One a stop left there.
            if host.snapshots(of.id).await?.iter().any(|s| s.name == COPY) {
                host.forget_snapshot(of.id, COPY).await?;
            }
            host.snapshot(of.id, COPY).await?;
        }
        let read = host.copy_out(of.id, COPY, work).await;
        let _busy = self.alone(id).await?;
        let gone = host.forget_snapshot(of.id, COPY).await;
        read.and(gone)?;
        let mut files = Vec::new();
        for file in std::fs::read_dir(work)? {
            let file = file?;
            files.push(CopyFile {
                name: file.file_name().to_string_lossy().into_owned(),
                path: file.path(),
                fixed: false,
            });
        }
        Ok(files)
    }

    /// In place of what it holds. A machine is stopped for it, and starts
    /// again when it is to run; a disk apart is to be with no machine that
    /// runs.
    async fn put_back(&self, of: &Resource, from: &Path) -> HostrixResult<()> {
        let (host, id) = self.on(of)?;
        {
            let _busy = self.alone(id).await?;
            if of.kind() == ResourceKind::Instance {
                let there = host.machines().await?.into_iter().any(|m| m.id == id);
                if there {
                    // What it would write as it stops goes away.
                    host.stop(id, 0).await?;
                }
            }
            host.copy_in(of.id, from).await?;
        }
        let now = self.0.store.get(of.id).await?;
        // It was lost: it is there again.
        if now.state == ResourceState::Failed {
            let key = format!("copy-back-{}-{}", now.id, now.version);
            match of.kind() {
                ResourceKind::Volume => {
                    self.ask_volume(key, None, &now, None, AskVolume::Retry)
                        .await?;
                }
                _ => {
                    self.ask(key, None, &now, None, Ask::Retry).await?;
                }
            }
        }
        self.0.asked.notify_one();
        Ok(())
    }
}
