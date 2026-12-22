//! # Hostrix hostrix-recovery
//!
//! Brings the platform back as it was after a restart of the server (a
//! reboot of the VPS, a crash or an update of `hostrixd`):
//!
//! 1. the builds and deployments cut short are marked **failed**,
//!    "interrupted by a restart", so that nothing stays running forever in
//!    the dashboard (a push that was being deployed can be deployed again);
//! 2. the containers left behind by the previous run of `hostrixd` (found
//!    by their labels) are **removed**: they would hold ports and serve a
//!    release no longer tracked;
//! 3. every application whose production has a current release is
//!    **started again** from that release, exactly as it was frozen
//!    (artifact checked, secrets of now, same number of instances, health
//!    checked, routed), several applications at once.
//!
//! What cannot come back (an artifact cleaned up, a release made before
//! configurations were frozen) is reported, audited and published as an
//! alert; the other applications are not held back by it. A recovery that
//! had nothing to do leaves no entry in the audit log.

use std::sync::Arc;

use hostrix_contracts::events::{Event, EventKind};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::id::AppId;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::RunStatus;
use hostrix_deploy::Deployer;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

/// Why what was cut short failed.
pub const INTERRUPTED: &str = "interrupted by a restart of the server";

/// How many applications start again at once: two for each processor, since
/// one that starts mostly waits (4 to 32).
fn at_once() -> usize {
    let processors = std::thread::available_parallelism().map_or(2, usize::from);
    (processors * 2).clamp(4, 32)
}

/// An application started again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restored {
    /// The application.
    pub app: AppId,
    /// Its name.
    pub name: String,
    /// The version of the release running again.
    pub version: i64,
    /// How many instances.
    pub instances: usize,
}

/// An application that could not start again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    /// The application.
    pub app: AppId,
    /// Its name.
    pub name: String,
    /// Why.
    pub error: String,
}

/// What the recovery did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Builds marked failed.
    pub interrupted_builds: usize,
    /// Deployments marked failed.
    pub interrupted_deployments: usize,
    /// Containers of the previous run removed.
    pub orphans_removed: usize,
    /// Applications started again.
    pub restored: Vec<Restored>,
    /// Applications with nothing to start (no release yet, or already
    /// running).
    pub idle: usize,
    /// Applications that could not start again.
    pub failed: Vec<Failed>,
}

impl Report {
    /// Whether the recovery had nothing to do (a new installation, or one
    /// where nothing ran).
    pub fn is_empty(&self) -> bool {
        self.interrupted_builds == 0
            && self.interrupted_deployments == 0
            && self.orphans_removed == 0
            && self.restored.is_empty()
            && self.failed.is_empty()
    }
}

/// Recovers the state of every application with `deployer`.
pub async fn recover(deployer: &Deployer) -> HostrixResult<Report> {
    let stores = &deployer.stores;
    let mut report = Report::default();

    // 1. What was cut short.
    for build in stores.builds().unfinished().await? {
        stores.builds().finish(build.id, Err(INTERRUPTED)).await?;
        report.interrupted_builds += 1;
    }
    for deployment in stores.deployments().unfinished().await? {
        stores
            .deployments()
            .finish(deployment.id, RunStatus::Failed, None, Some(INTERRUPTED))
            .await?;
        report.interrupted_deployments += 1;
    }

    let apps = stores.apps().list().await?;

    // 2. The containers left behind.
    if let Some(engine) = &deployer.engine {
        for app in &apps {
            let left = match engine
                .list(hostrix_container::LABEL_APP, &app.id.to_string())
                .await
            {
                Ok(left) => left,
                Err(error) => {
                    tracing::warn!(app = %app.name, %error, "containers not listed");
                    continue;
                }
            };
            for container in left {
                let _ = engine.stop(&container.id, 10).await;
                if engine.remove(&container.id).await.unwrap_or(false) {
                    report.orphans_removed += 1;
                }
            }
        }
    }

    // 3. Every application, several at once.
    let permits = Arc::new(Semaphore::new(at_once()));
    let mut running = tokio::task::JoinSet::new();
    for app in apps {
        let deployer = deployer.clone();
        let permits = Arc::clone(&permits);
        running.spawn(async move {
            let _permit = permits.acquire_owned().await;
            let outcome = deployer.restore(app.id).await;
            (app, outcome)
        });
    }
    while let Some(joined) = running.join_next().await {
        let Ok((app, outcome)) = joined else {
            continue;
        };
        match outcome {
            Ok(None) => report.idle += 1,
            Ok(Some(deployed)) => {
                let version = stores.releases().get(deployed.release).await?.version;
                tracing::info!(app = %app.name, version, "started again");
                report.restored.push(Restored {
                    app: app.id,
                    name: app.name,
                    version,
                    instances: deployed.instances.len(),
                });
            }
            Err(error) => {
                tracing::error!(app = %app.name, %error, "could not start again");
                deployer.events.publish(Event::new(
                    deployer.clock.as_ref(),
                    Some(app.id),
                    EventKind::Alert {
                        severity: hostrix_contracts::events::Severity::Critical,
                        message: format!(
                            "{} did not start again after the restart: {error}",
                            app.name
                        ),
                    },
                ));
                report.failed.push(Failed {
                    app: app.id,
                    name: app.name,
                    error: error.to_string(),
                });
            }
        }
    }
    report.restored.sort_by(|a, b| a.name.cmp(&b.name));
    report.failed.sort_by(|a, b| a.name.cmp(&b.name));

    if report.is_empty() {
        return Ok(report);
    }
    let details = serde_json::to_value(&report).unwrap_or_default();
    if let Err(error) = stores
        .audit()
        .record(NewEntry::new(Actor::System("hostrixd".into()), "system.recovery").details(details))
        .await
    {
        tracing::warn!(%error, "the recovery was not audited");
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
