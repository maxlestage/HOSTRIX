//! # Hostrix hostrix-recovery
//!
//! Brings the platform back as it was after a restart of the server (a
//! reboot of the VPS, a crash or an update of `hostrixd`):
//!
//! 1. the builds and deployments cut short are marked **failed**,
//!    "interrupted by a restart", so that nothing stays running forever in
//!    the dashboard (a push that was being deployed can be deployed again);
//! 2. the containers and the services (`native_isolation = "systemd"`) of the
//!    previous run of `hostrixd` that belong to no application any more are
//!    **removed**: they would hold ports and serve what nothing tracks;
//! 3. every application whose production has a current release is **taken
//!    back** when all its instances still run, made as HOSTRIX would make them
//!    now: nobody notices anything. What it has that is not so goes, and it is
//!    **started again** from that release, exactly as it was frozen
//!    (artifact checked, secrets of now, same number of instances, health
//!    checked, routed), several applications at once.
//!
//! What cannot come back (an artifact cleaned up, a release made before
//! configurations were frozen) is reported, audited and published as an
//! alert; the other applications are not held back by it. A recovery that
//! had nothing to do leaves no entry in the audit log.

use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::events::{Event, EventKind};
use hostrix_contracts::node::DataPlane;
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::id::{AppId, InstanceId};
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
    /// Containers and services of the previous run removed: nothing tracked
    /// them any more.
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

/// Updated, hostrixd starts before the agent does, that makes the services of
/// the applications: the one there may not know yet how to say which are left.
/// Once it does, nothing tracks them: they are stopped.
async fn stop_left_later(node: Arc<dyn DataPlane>) {
    for _ in 0..ASKED_AGAIN {
        tokio::time::sleep(ASKED_EVERY).await;
        if node.look_for_left().await.is_ok() {
            let left: Vec<InstanceId> = node.left().iter().map(|one| one.instance).collect();
            let stopped = node.stop_left(&left).await;
            tracing::info!(stopped, "what the previous run left is known, and stopped");
            return;
        }
    }
    tracing::error!(
        "what the previous run left is not known: applications may run twice \
         (systemctl restart hostrix-agent hostrixd)"
    );
}

/// How often, and how many times, what is left is asked again.
const ASKED_EVERY: Duration = Duration::from_secs(10);
const ASKED_AGAIN: u32 = 60;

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

    // 2. What outlived the previous run. The containers and the services of an
    // application are its own to look at ([`Deployer::restore`]).
    let known = deployer.node.look_for_left().await;
    let lost: Vec<InstanceId> = (deployer.node.left().iter())
        .filter(|one| !apps.iter().any(|app| Some(app.id) == one.app))
        .map(|one| one.instance)
        .collect();
    report.orphans_removed += deployer.node.stop_left(&lost).await;
    // The containers that do not say which instance they are.
    if let Some(engine) = &deployer.engine {
        let labelled = engine.labelled(hostrix_container::LABEL_APP).await;
        for container in labelled.unwrap_or_else(|error| {
            tracing::warn!(%error, "containers not listed");
            Vec::new()
        }) {
            let instance = container.labels.get(hostrix_container::LABEL_INSTANCE);
            if instance.is_some_and(|id| id.parse::<InstanceId>().is_ok()) {
                continue;
            }
            let _ = engine.stop(&container.id, 10).await;
            if engine.remove(&container.id).await.unwrap_or(false) {
                report.orphans_removed += 1;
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
    // Only now: nothing is being taken back any more.
    if let Err(error) = known {
        tracing::warn!(%error, "what the previous run left is not all known: asked again");
        tokio::spawn(stop_left_later(Arc::clone(&deployer.node)));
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
