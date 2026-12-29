//! What is installed from the catalogue, as hostrixd puts it together.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use hostrix_config::HostrixConfig;
use hostrix_contracts::events::EventSink;
use hostrix_contracts::prelude::*;
use hostrix_deploy::Deployer;
use hostrix_marketplace::{Marketplace, Parts, Platform, Publisher};
use hostrix_snapshot::Snapshots;
use hostrix_update::{DirReleases, HttpReleases, Keys, Releases};

/// This server. Before an update, the volumes are copied on it: the backups
/// of an application, which leave the server, are asked for beside.
struct Here {
    deployer: Deployer,
    snapshots: Snapshots,
    dir: PathBuf,
}

impl std::fmt::Debug for Here {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Here")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl Here {
    /// Copies the volumes of `app` in its folder `kept`, in place of those
    /// that were there.
    async fn copy(&self, app: AppId, kept: &str) -> HostrixResult<Option<SnapshotId>> {
        let storage = self.snapshots.storage();
        if storage.names(app).is_empty() {
            return Ok(None);
        }
        let measured = storage.clone();
        let usage = tokio::task::spawn_blocking(move || measured.usage(app))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??;
        let mib = usage.iter().map(|volume| volume.bytes).sum::<u64>() >> 20;
        let free = self.deployer.room.as_ref().and_then(|r| r.free_disk_mib());
        if let Some(free) = free
            && free < mib + self.deployer.min_free_disk_mib
        {
            return Err(HostrixError::Unavailable(format!(
                "its volumes hold {mib} MiB, and {free} are left on the disk"
            )));
        }
        let snapshots = self
            .snapshots
            .kept_in(self.dir.join(app.to_string()).join(kept));
        let made = snapshots.take_app(app).await?;
        snapshots.prune(1)?;
        Ok(Some(made.id))
    }
}

#[async_trait]
impl Platform for Here {
    async fn back_up(&self, app: AppId) -> HostrixResult<Option<String>> {
        let made = self.copy(app, "before").await?;
        Ok(made.map(|id| id.to_string()))
    }

    async fn restore(&self, app: AppId, backup: &str) -> HostrixResult<()> {
        let id = backup
            .parse()
            .map_err(|_| HostrixError::not_found("copy", backup))?;
        let snapshots = self
            .snapshots
            .kept_in(self.dir.join(app.to_string()).join("before"));
        // It is there and whole, before anything else.
        snapshots.verify(id)?;
        // What is written since stays beside, for who regrets it.
        self.copy(app, "undone").await?;
        snapshots.restore_volumes(id, Some(app)).await.map(drop)
    }

    fn running(&self, app: AppId) -> usize {
        let all = self.deployer.node.instances_of(app).into_iter();
        all.filter(|one| one.process.is_none() && one.status.state.is_alive())
            .count()
    }

    async fn forget(&self, app: AppId) -> HostrixResult<()> {
        let copies = self.dir.join(app.to_string());
        match tokio::fs::remove_dir_all(&copies).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        if let Some(engine) = &self.deployer.engine {
            hostrix_container::clean_images(engine.as_ref(), app, &[]).await?;
        }
        Ok(())
    }
}

/// Those the configuration says may offer something, and from where.
fn publishers(config: &HostrixConfig) -> HostrixResult<Vec<Publisher>> {
    let offering = config.plugins.publishers.iter();
    let offering = offering.filter_map(|said| Some((said, said.url.as_deref()?)));
    offering
        .map(|(said, url)| {
            let keys: Vec<&String> = said.keys.iter().collect();
            let from: Arc<dyn Releases> = match url.starts_with('/') {
                true => Arc::new(DirReleases(url.into())),
                false => Arc::new(HttpReleases::new(url)?),
            };
            Ok(Publisher {
                name: said.name.clone(),
                keys: Keys::parse(&keys)?,
                services: said.services.clone(),
                plugins: said.plugins.clone(),
                from,
            })
        })
        .collect()
}

/// The marketplace of this server, whose applications `deployer` deploys.
pub fn open(
    config: &HostrixConfig,
    deployer: &Deployer,
    snapshots: Snapshots,
    vault: hostrix_secrets::Vault,
    databases: Option<hostrix_databases::Databases>,
    domains: Option<hostrix_domains::Domains>,
    events: Arc<dyn EventSink>,
) -> HostrixResult<Marketplace> {
    Marketplace::new(Parts {
        stores: deployer.stores.clone(),
        vault,
        databases,
        domains,
        storage: Some(snapshots.storage().clone()),
        platform: Arc::new(Here {
            deployer: deployer.clone(),
            dir: config.paths.data_dir.join("installations"),
            snapshots,
        }),
        events,
        publishers: publishers(config)?,
    })
}
