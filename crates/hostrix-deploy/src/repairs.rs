//! What repairs an application, for the healing and for people: started
//! again, taken back to a release that worked, built again, left stopped,
//! and what it no longer needs deleted.

use std::time::Duration;

use hostrix_artifacts::Retention;
use hostrix_container::image;
use hostrix_contracts::model::{ExecutionMode, InstanceState};
use hostrix_contracts::prelude::*;
use hostrix_core::id::BuildId;
use hostrix_database::models::Trigger;
use hostrix_release::ReleaseConfig;
use hostrix_runtime::is_alive;

use crate::{Deployed, Deployer};

/// What a cleanup gave back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanedUp {
    /// The old artifacts deleted.
    pub artifacts: usize,
    /// The old images deleted.
    pub images: usize,
    /// What the artifacts held, in bytes (the images say nothing of theirs).
    pub freed_bytes: u64,
}

impl Deployer {
    /// Whether `app` is being deployed, or changed in any way, right now.
    pub fn deploying(&self, app: AppId) -> bool {
        self.turn_of(app).try_lock().is_err()
    }

    /// Starts the release running in production of `app` again: new
    /// instances take the traffic once healthy, then the old ones stop, if
    /// there are any left. Ends its quarantine.
    pub async fn restart(&self, app: AppId) -> HostrixResult<Deployed> {
        let production = self.stores.environments().production(app).await?;
        self.restart_in(app, &production).await
    }

    /// The same, for each environment of `app` that runs: they share its
    /// volumes, and mount what is there when they start. Those stopped stay
    /// so; how many were started again.
    pub async fn restart_running(&self, app: AppId) -> HostrixResult<usize> {
        let mut started = 0;
        for environment in self.stores.environments().of_app(app).await? {
            if environment.current_release.is_none()
                || self.alive_in(app, environment.id, &[]).await?.is_empty()
            {
                continue;
            }
            self.restart_in(app, &environment).await?;
            started += 1;
        }
        Ok(started)
    }

    /// The same, for the environment `name` of `app`.
    pub async fn restart_environment(&self, app: AppId, name: &str) -> HostrixResult<Deployed> {
        let environment = self.stores.environments().named(app, name).await?;
        self.restart_in(app, &environment).await
    }

    async fn restart_in(
        &self,
        app: AppId,
        environment: &hostrix_database::models::Environment,
    ) -> HostrixResult<Deployed> {
        let current = environment.current_release.ok_or_else(|| {
            HostrixError::Conflict("nothing was deployed yet: nothing to start again".into())
        })?;
        let release = self.stores.releases().get(current).await?;
        let frozen = ReleaseConfig::parse(&release.config).map_err(|error| {
            HostrixError::Conflict(format!(
                "v{} cannot be started again: {error}",
                release.version
            ))
        })?;
        self.back_to(app, environment.id, &release, &frozen, Trigger::Recovery)
            .await
    }

    /// Takes production of `app` back to the last release that went live
    /// before the one running; refused over a destructive migration.
    pub async fn back_to_healthy(&self, app: AppId) -> HostrixResult<(i64, Deployed)> {
        let production = self.stores.environments().production(app).await?;
        let (release, frozen) = hostrix_rollback::last_healthy(&self.stores, production.id).await?;
        let deployed = self
            .back_to(app, production.id, &release, &frozen, Trigger::Rollback)
            .await?;
        Ok((release.version, deployed))
    }

    /// Builds again, from its commit, each release of `app` running from an
    /// artifact that is no longer what was built; the environments done.
    pub async fn rebuild_damaged(&self, app: AppId) -> HostrixResult<Vec<String>> {
        let mut done = Vec::new();
        for environment in self.stores.environments().of_app(app).await? {
            let Some(current) = environment.current_release else {
                continue;
            };
            let release = self.stores.releases().get(current).await?;
            let Ok(frozen) = ReleaseConfig::parse(&release.config) else {
                continue;
            };
            if frozen.mode != ExecutionMode::Native {
                continue;
            }
            let sound = match self.artifacts.get(app, frozen.artifact.build).await {
                Ok(stored) => {
                    stored.sha256 == frozen.artifact.sha256
                        && self.artifacts.verify_to_run(&stored).await.is_ok()
                }
                Err(_) => false,
            };
            if sound {
                continue;
            }
            self.deploy_to(app, &environment.name, &frozen.commit, Trigger::Recovery)
                .await?;
            done.push(environment.name);
        }
        Ok(done)
    }

    /// Leaves production of `app` stopped: nothing starts it again, not even
    /// a restart of HOSTRIX, until a person deploys it, rolls it back or
    /// restarts it. Refused while an instance of it is well: what works is
    /// not stopped.
    pub async fn quarantine(&self, app: AppId, reason: &str) -> HostrixResult<usize> {
        let turn = self.turn_of(app);
        let _turn = turn.lock().await;
        let production = self.stores.environments().production(app).await?;
        let mut of_production = Vec::new();
        for instance in self.node.instances_of(app) {
            let release = self.stores.releases().get(instance.release).await?;
            if release.environment == production.id {
                of_production.push(instance);
            }
        }
        if of_production
            .iter()
            .any(|i| i.process.is_none() && i.status.state == InstanceState::Running)
        {
            return Err(HostrixError::Conflict(
                "an instance of it is well: it is not stopped".into(),
            ));
        }
        self.stores.apps().quarantine(app, reason).await?;
        let mut stopped = 0;
        for instance in of_production {
            if is_alive(instance.status.state) {
                self.node.retire(instance.id, Duration::from_secs(10)).await;
                stopped += 1;
            } else {
                self.node.forget(instance.id);
            }
        }
        Ok(stopped)
    }

    /// The builds of `app` something still needs: those of the release
    /// running in each of its environments.
    pub(crate) async fn builds_running(&self, app: AppId) -> HostrixResult<Vec<BuildId>> {
        let mut builds = Vec::new();
        for environment in self.stores.environments().of_app(app).await? {
            if let Some(current) = environment.current_release {
                builds.push(self.stores.releases().get(current).await?.build);
            }
        }
        Ok(builds)
    }

    /// Deletes what only served to go further back than one release:
    /// artifacts and images. Kept: what runs in each environment, what it
    /// would go back to, and the newest build. An application being deployed
    /// is left alone.
    pub async fn clean_up(&self) -> HostrixResult<CleanedUp> {
        let mut report = CleanedUp::default();
        let least = Retention {
            keep: 1,
            max_age: None,
            max_bytes: None,
        };
        for app in self.stores.apps().list().await? {
            let turn = self.turn_of(app.id);
            let Ok(_turn) = turn.try_lock() else {
                continue;
            };
            let mut in_use = self.builds_running(app.id).await?;
            for environment in self.stores.environments().of_app(app.id).await? {
                if let Ok((release, _)) =
                    hostrix_rollback::last_healthy(&self.stores, environment.id).await
                {
                    in_use.push(release.build);
                }
                if let Some(ready) = self.blue_green.standby(environment.id) {
                    in_use.push(self.stores.releases().get(ready.release).await?.build);
                }
            }
            let cleaned = self.artifacts.cleanup_with(app.id, least, &in_use).await?;
            report.artifacts += cleaned.removed.len();
            report.freed_bytes += cleaned.freed_bytes;
            if let Some(engine) = &self.engine {
                let keep: Vec<String> = in_use.iter().map(|b| image::tag(app.id, *b)).collect();
                match hostrix_container::clean_images(engine.as_ref(), app.id, &keep).await {
                    Ok(removed) => report.images += removed.len(),
                    Err(error) => {
                        tracing::warn!(app = %app.name, %error, "old images stay");
                    }
                }
            }
            if let Some(cache) = &self.toolbox.build_cache {
                let _ = cache.forget(app.id, &cleaned.removed);
            }
        }
        // Of an application deleted while hostrixd could not follow.
        let mut left = self.artifacts.every().await?;
        left.extend(self.sent.store().every().await?);
        for artifact in left {
            let app = artifact.app;
            if !matches!(
                self.stores.apps().get(app).await,
                Err(HostrixError::NotFound { .. })
            ) {
                continue;
            }
            report.artifacts += 1;
            report.freed_bytes += artifact.bytes;
            if let Err(error) = self.forget_builds(app).await {
                tracing::warn!(%app, %error, "what was built of a deleted application stays");
            }
        }
        Ok(report)
    }
}
