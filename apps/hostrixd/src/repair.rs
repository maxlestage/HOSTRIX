//! The hands of the healing: each repair, done with what this server has.

use std::path::PathBuf;
use std::sync::Arc;

use hostrix_contracts::prelude::*;
use hostrix_core::id::AppId;
use hostrix_database::Database;
use hostrix_database::models::RepairRecord;
use hostrix_deploy::Deployer;
use hostrix_healing::{Action, Hands};
use hostrix_repository::{CachePolicy, RepositoryCache};
use tokio::sync::Notify;

use crate::certify::Certifier;

/// What asks, on disk, that the database be put back from its snapshot at
/// the next start: it cannot be while it is open.
#[derive(Debug, Clone)]
pub struct RestoreRequest {
    /// The file.
    pub marker: PathBuf,
    /// Where the snapshots of the database are, when it keeps some.
    pub snapshots: Option<PathBuf>,
    /// Told to stop hostrixd, which systemd starts again.
    pub stop: Arc<Notify>,
}

impl RestoreRequest {
    /// Asks for it, once there is a snapshot to put back.
    fn ask(&self) -> HostrixResult<String> {
        let snapshots = self.snapshots.as_ref().ok_or_else(|| {
            HostrixError::Conflict(
                "the database keeps no snapshot ([database] backup = false): restore a backup"
                    .into(),
            )
        })?;
        let snapshot = Database::inspect_backup(snapshots)?.ok_or_else(|| {
            HostrixError::Conflict("there is no snapshot of the database: restore a backup".into())
        })?;
        std::fs::write(&self.marker, "")?;
        self.stop.notify_one();
        Ok(format!(
            "HOSTRIX restarts to put the database back as it was on {}",
            snapshot.snapshot_at.map_or_else(
                || "an unknown date".to_owned(),
                |at| at.format("%Y-%m-%d %H:%M UTC").to_string()
            )
        ))
    }

    /// Whether it was asked for; asked once: it is forgotten.
    pub fn taken(marker: &std::path::Path) -> bool {
        std::fs::remove_file(marker).is_ok()
    }
}

/// The hands of this server.
pub struct Repairs {
    /// What deploys.
    pub deployer: Deployer,
    /// What issues the certificates, when there are any.
    pub certifier: Option<Certifier>,
    /// The cache of repositories.
    pub repositories: RepositoryCache,
    /// The backups of the applications that have a policy of their own.
    pub app_backups: Option<hostrix_backup::AppBackups>,
    /// How the database is put back.
    pub restore: RestoreRequest,
}

fn of_app(repair: &RepairRecord) -> HostrixResult<AppId> {
    repair.app.ok_or_else(|| {
        HostrixError::Conflict(format!("{} is not about an application", repair.subject))
    })
}

#[async_trait::async_trait]
impl Hands for Repairs {
    async fn perform(&self, action: Action, repair: &RepairRecord) -> HostrixResult<String> {
        match action {
            Action::Restart => {
                let deployed = self.deployer.restart(of_app(repair)?).await?;
                Ok(format!(
                    "started again, {} instance(s)",
                    deployed.instances.len()
                ))
            }
            Action::RollBack => {
                let (version, _) = self.deployer.back_to_healthy(of_app(repair)?).await?;
                Ok(format!("back to v{version}, the last that went live"))
            }
            Action::Quarantine => {
                self.deployer
                    .quarantine(
                        of_app(repair)?,
                        "it crashes in a loop, and nothing older works",
                    )
                    .await?;
                Ok("left stopped until a person looks at it".into())
            }
            Action::Rebuild => {
                let done = self.deployer.rebuild_damaged(of_app(repair)?).await?;
                if done.is_empty() {
                    return Err(HostrixError::Conflict(
                        "no artifact of it is damaged".into(),
                    ));
                }
                Ok(format!("built again: {}", done.join(", ")))
            }
            Action::RestoreRoutes => self.route_again().await,
            Action::Renew => self.renew(repair).await,
            // The backup of an application that has its own policy.
            Action::BackUp if repair.app.is_some() => {
                let own = self.app_backups.as_ref().ok_or_else(|| {
                    HostrixError::Conflict("no backup destination is configured".into())
                })?;
                let made = own.run(of_app(repair)?).await?;
                Ok(format!("backed up: {}", made.name))
            }
            Action::BackUp => {
                let safeguard = self.deployer.safeguard.as_ref().ok_or_else(|| {
                    HostrixError::Conflict("no backup destination is configured".into())
                })?;
                let name = safeguard.save("the last one is late or failed").await?;
                Ok(format!("backed up: {name}"))
            }
            Action::CleanUp => self.clean_up().await,
            Action::RestoreDatabase => self.restore.ask(),
        }
    }

    async fn deploying(&self, app: AppId) -> bool {
        self.deployer.deploying(app)
    }
}

impl Repairs {
    /// Each domain of each application, to the instances alive.
    async fn route_again(&self) -> HostrixResult<String> {
        let (mut routed, mut refused) = (0, Vec::new());
        for app in self.deployer.stores.apps().list().await? {
            match self.deployer.reroute(app.id).await {
                Ok(count) => routed += count,
                Err(error) => refused.push(format!("{}: {error}", app.name)),
            }
        }
        if refused.is_empty() {
            Ok(format!("{routed} domain(s) routed again"))
        } else {
            Err(HostrixError::Unavailable(refused.join("; ")))
        }
    }

    async fn renew(&self, repair: &RepairRecord) -> HostrixResult<String> {
        let certifier = self.certifier.as_ref().ok_or_else(|| {
            HostrixError::Conflict("this server issues no certificate (proxy.acme_email)".into())
        })?;
        let issued = certifier.certify_app(of_app(repair)?).await?;
        if issued == 0 {
            // The reason was alerted for the domain itself.
            return Err(HostrixError::Unavailable(
                "the authority did not issue it".into(),
            ));
        }
        Ok(format!("{issued} certificate(s) issued"))
    }

    async fn clean_up(&self) -> HostrixResult<String> {
        let cleaned = self.deployer.clean_up().await?;
        // Fetched again when needed.
        let fetched = self
            .repositories
            .cleanup(CachePolicy {
                keep_unused: std::time::Duration::ZERO,
                max_bytes: 0,
            })
            .await?;
        if cleaned.artifacts + cleaned.images + fetched.removed.len() == 0 {
            return Err(HostrixError::Conflict(
                "nothing is left that could be made again: free some room, or enlarge the disk"
                    .into(),
            ));
        }
        Ok(format!(
            "{} old artifact(s), {} image(s) and {} repository cache(s) deleted: {} MiB, and the \
             images",
            cleaned.artifacts,
            cleaned.images,
            fetched.removed.len(),
            (cleaned.freed_bytes + fetched.freed_bytes) >> 20
        ))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_restore_is_asked_only_with_a_snapshot_and_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = RestoreRequest {
            marker: dir.path().join("restore"),
            snapshots: None,
            stop: Arc::default(),
        };
        assert!(
            request
                .ask()
                .unwrap_err()
                .to_string()
                .contains("no snapshot")
        );
        request.snapshots = Some(dir.path().join("snapshots"));
        assert!(request.ask().is_err(), "none made yet");
        assert!(
            !request.marker.exists(),
            "hostrixd is not stopped for nothing"
        );
        std::fs::write(&request.marker, "").unwrap();
        assert!(RestoreRequest::taken(&request.marker));
        assert!(!RestoreRequest::taken(&request.marker), "once");
    }
}
