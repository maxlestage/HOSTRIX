//! # Hostrix hostrix-deploy
//!
//! From a push to a running application: the first complete path of
//! HOSTRIX.
//!
//! 1. **fetch the code** of the commit into the cache of the repository;
//! 2. **analyze** it: `hostrix.toml` and the detection make the plan;
//! 3. **build** it with the buildpack of its language;
//! 4. **store the artifact**, numbered, its digest checked;
//! 5. **release** it: the next version of the environment;
//! 6. **start** an instance on a port of its own;
//! 7. **check its health** until it answers;
//! 8. **go live**: the release becomes the current one, the instances of
//!    the previous one stop.
//!
//! Each step is recorded in the deployment and published
//! (`deployment_step`); a failure stops the deployment, says why, and
//! leaves the previous release running. [`Deployer::follow`] deploys every
//! push the webhook marks as to deploy.
//!
//! The mode, native or container, is chosen for each deployment
//! ([`mode`]): an image is then built and run in place of a native build.
//!
//! The 19 steps of the full workflow (domains, certificates, proxy,
//! rollback…) come with phase 12.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hostrix_artifacts::ArtifactStore;
use hostrix_build::{BuildLog, BuildStatus, Cancel, StepContext};
use hostrix_buildpacks::{Toolbox, build_env, pipeline};
use hostrix_container::{ContainerEngine, image};
use hostrix_core::clock::Clock;
use hostrix_core::events::{Event, EventKind, EventSink, StepStatus};
use hostrix_core::id::{AppId, DeploymentId, InstanceId, ReleaseId};
use hostrix_core::model::{Artifact, ExecutionMode, HealthCheck, InstanceSpec, ResourceLimits};
use hostrix_core::ports::NullLogs;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_database::models::{RunStatus, Trigger};
use hostrix_database::stores::Stores;
use hostrix_dependency::Probe;
use hostrix_events::{EventBus, Filter};
use hostrix_git::FetchRequest;
use hostrix_manifest::{Plan, plan_for};
use hostrix_process::Ports;
use hostrix_repository::RepositoryCache;
use hostrix_runtime::{Instances, is_alive};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

pub mod mode;

pub use mode::{Decider, Selection};

/// The steps of this path.
pub const STEPS: [&str; 8] = [
    "fetch the code",
    "analyze the project",
    "build",
    "store the artifact",
    "release",
    "start",
    "check the health",
    "go live",
];

/// Where a repository is fetched from.
pub type UrlOf = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// What a deployment needs.
#[derive(Clone)]
pub struct Deployer {
    /// The database.
    pub stores: Stores,
    /// The cache of repositories.
    pub repositories: RepositoryCache,
    /// The clone URL of a repository (`owner/name`).
    pub url_of: UrlOf,
    /// The tools of builds.
    pub toolbox: Toolbox,
    /// Where builds run, one folder each.
    pub workspaces: PathBuf,
    /// The artifacts.
    pub artifacts: ArtifactStore,
    /// The running instances.
    pub instances: Instances,
    /// The ports of the applications.
    pub ports: Ports,
    /// Where events go.
    pub events: Arc<dyn EventSink>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// How long an instance has to become healthy, unless its plan says.
    pub default_grace: Duration,
    /// What the server has (container engine, runtimes).
    pub probe: Arc<dyn Probe>,
    /// The container engine, when the server has one.
    pub engine: Option<Arc<dyn ContainerEngine>>,
}

impl std::fmt::Debug for Deployer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deployer")
            .field("workspaces", &self.workspaces)
            .finish_non_exhaustive()
    }
}

/// A deployment that went live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    /// The deployment.
    pub deployment: DeploymentId,
    /// The release now running.
    pub release: ReleaseId,
    /// Its instance.
    pub instance: InstanceId,
    /// Where it answers on the server.
    pub url: String,
}

/// Whether the instance on `port` passes `check` once.
pub async fn healthy(check: &HealthCheck, port: u16) -> bool {
    let address = ("127.0.0.1", port);
    match check {
        HealthCheck::Tcp => tokio::net::TcpStream::connect(address).await.is_ok(),
        HealthCheck::Http { path } => {
            let Ok(mut stream) = tokio::net::TcpStream::connect(address).await else {
                return false;
            };
            let request = format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: HOSTRIX-health\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(request.as_bytes()).await.is_err() {
                return false;
            }
            let mut head = [0u8; 64];
            let Ok(read) = stream.read(&mut head).await else {
                return false;
            };
            let line = String::from_utf8_lossy(&head[..read]);
            let status: u16 = line
                .split_whitespace()
                .nth(1)
                .and_then(|code| code.parse().ok())
                .unwrap_or(0);
            (200..400).contains(&status)
        }
        HealthCheck::Command { .. } => false,
    }
}

/// Waits until the instance on `port` passes `check`, every 200 ms, for
/// at most `grace`.
pub async fn wait_healthy(
    check: &HealthCheck,
    port: u16,
    grace: Duration,
) -> HostrixResult<Duration> {
    let started = Instant::now();
    loop {
        let attempt = tokio::time::timeout(Duration::from_secs(5), healthy(check, port)).await;
        if attempt.unwrap_or(false) {
            return Ok(started.elapsed());
        }
        if started.elapsed() >= grace {
            return Err(HostrixError::Timeout(format!(
                "the instance did not become healthy within {} s",
                grace.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

impl Deployer {
    fn publish(&self, app: AppId, kind: EventKind) {
        self.events
            .publish(Event::new(self.clock.as_ref(), Some(app), kind));
    }

    async fn step(
        &self,
        deployment: DeploymentId,
        app: AppId,
        number: u8,
        status: StepStatus,
    ) -> HostrixResult<()> {
        if status == StepStatus::Running {
            self.stores.deployments().step(deployment, number).await?;
        }
        self.publish(
            app,
            EventKind::DeploymentStep {
                deployment,
                step: number,
                name: STEPS[usize::from(number) - 1].to_owned(),
                status,
            },
        );
        Ok(())
    }

    /// Deploys `commit` of `app` to its production environment.
    pub async fn deploy(
        &self,
        app: AppId,
        commit: &str,
        trigger: Trigger,
    ) -> HostrixResult<Deployed> {
        let record = self.stores.apps().get(app).await?;
        let environment = self.stores.environments().production(app).await?;
        let deployment = self
            .stores
            .deployments()
            .create(environment.id, commit, trigger, None)
            .await?;
        self.publish(
            app,
            EventKind::DeploymentQueued {
                deployment: deployment.id,
                commit: deployment.commit.clone(),
            },
        );
        let mut current = 0u8;
        let result = self
            .run(
                app,
                &record,
                environment.id,
                deployment.id,
                &deployment.commit,
                &mut current,
            )
            .await;
        match result {
            Ok(deployed) => {
                self.stores
                    .deployments()
                    .finish(
                        deployment.id,
                        RunStatus::Succeeded,
                        Some(deployed.release),
                        None,
                    )
                    .await?;
                self.publish(
                    app,
                    EventKind::DeploymentSucceeded {
                        deployment: deployment.id,
                        release: deployed.release,
                    },
                );
                tracing::info!(%app, url = %deployed.url, "deployed");
                Ok(deployed)
            }
            Err(error) => {
                if current > 0 {
                    self.step(deployment.id, app, current, StepStatus::Failed)
                        .await
                        .ok();
                }
                let reason = error.to_string();
                self.stores
                    .deployments()
                    .finish(deployment.id, RunStatus::Failed, None, Some(&reason))
                    .await
                    .ok();
                self.publish(
                    app,
                    EventKind::DeploymentFailed {
                        deployment: deployment.id,
                        error: reason,
                    },
                );
                Err(error)
            }
        }
    }

    async fn run(
        &self,
        app: AppId,
        record: &hostrix_database::models::App,
        environment: hostrix_core::id::EnvironmentId,
        deployment: DeploymentId,
        commit: &str,
        current: &mut u8,
    ) -> HostrixResult<Deployed> {
        macro_rules! begin {
            ($n:expr) => {{
                *current = $n;
                self.step(deployment, app, $n, StepStatus::Running).await?;
            }};
        }
        macro_rules! done {
            ($n:expr) => {
                self.step(deployment, app, $n, StepStatus::Succeeded)
                    .await?;
            };
        }

        // 1. Fetch the code.
        begin!(1);
        let repository = record.repository.clone().ok_or_else(|| {
            HostrixError::invalid(format!("the application {} has no repository", record.name))
        })?;
        let build = self.stores.builds().create(app, commit).await?;
        self.stores
            .deployments()
            .set_build(deployment, build.id)
            .await?;
        let workspace = self.workspaces.join(build.id.to_string());
        let request = FetchRequest::commit((self.url_of)(&repository), commit)
            .on_branch(record.branch.clone());
        let checkout = self
            .repositories
            .checkout(&repository, request, &workspace)
            .await?;
        done!(1);

        // 2. Analyze the project.
        begin!(2);
        let plan: Plan = {
            let dir = checkout.path.clone();
            tokio::task::spawn_blocking(move || plan_for(&dir))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??
        };
        let project = if plan.root == "." {
            checkout.path.clone()
        } else {
            checkout.path.join(&plan.root)
        };
        let requests = hostrix_dependency::requests(&project, plan.stack)?;
        let dockerfile = image::own_dockerfile(&project).is_some();
        let capabilities = self.probe.capabilities().await?;
        let installer = self.toolbox.installer.clone();
        let selection = mode::select(
            record.mode,
            &plan,
            dockerfile,
            &requests,
            &capabilities,
            |runtime| installer.as_ref().is_some_and(|i| i.installs(runtime)),
        )?;
        tracing::info!(%app, mode = ?selection.mode, by = ?selection.decided_by, "mode chosen");
        if selection.mode == ExecutionMode::Native && !plan.volumes.is_empty() {
            let names: Vec<&str> = plan.volumes.iter().map(|v| v.name.as_str()).collect();
            return Err(HostrixError::invalid(format!(
                "the volumes {} need a container: their data would not be reachable natively",
                names.join(", ")
            )));
        }
        done!(2);

        // 3. Build.
        begin!(3);
        self.stores.builds().start(build.id).await?;
        let log = BuildLog::new(
            build.id,
            Some(app),
            Some(&self.workspaces.join(format!("{}.log", build.id))),
            Arc::clone(&self.events),
            Arc::clone(&self.clock),
        )?;
        let artifact;
        let version;
        if selection.mode == ExecutionMode::Container {
            let engine = self.engine.as_ref().ok_or_else(|| {
                HostrixError::Unavailable("no container engine is configured on this server".into())
            })?;
            let tag = image::tag(app, build.id);
            if let Err(error) =
                image::build(engine.as_ref(), &project, &plan, &requests, &tag, &log).await
            {
                self.stores
                    .builds()
                    .finish(build.id, Err(&error.to_string()))
                    .await?;
                return Err(error);
            }
            done!(3);

            // 4. The image is the artifact.
            begin!(4);
            let digest = {
                let dir = project.clone();
                tokio::task::spawn_blocking(move || hostrix_artifacts::digest(&dir))
                    .await
                    .map_err(|e| HostrixError::other(e.to_string()))??
            };
            artifact = Artifact {
                build: build.id,
                location: tag,
                sha256: digest,
                mode: ExecutionMode::Container,
                // The command of the image (its own, or the one HOSTRIX wrote).
                start_command: None,
            };
            version = None;
            self.stores.builds().finish(build.id, Ok(&artifact)).await?;
            let _ = tokio::fs::remove_dir_all(&workspace).await;
            done!(4);
        } else {
            let steps = pipeline(app, &plan, requests.clone(), &self.toolbox)?;
            let report = steps
                .run(
                    StepContext {
                        build: build.id,
                        dir: project.clone(),
                        env: build_env(&plan),
                        values: Default::default(),
                        log,
                        cancel: Cancel::default(),
                    },
                    Some(app),
                    self.events.as_ref(),
                    self.clock.as_ref(),
                )
                .await;
            if report.status != BuildStatus::Succeeded {
                let reason = report
                    .error
                    .unwrap_or_else(|| "the build failed".to_owned());
                self.stores.builds().finish(build.id, Err(&reason)).await?;
                return Err(HostrixError::invalid(reason));
            }
            done!(3);

            // 4. Store the artifact.
            begin!(4);
            let packaged = PathBuf::from(
                report
                    .values
                    .get("artifact")
                    .ok_or_else(|| HostrixError::other("the build packaged nothing"))?,
            );
            let start_command = if plan.serve_static {
                // Plain files: served by a minimal server until the proxy does.
                Some("python3 -m http.server \"$PORT\" --bind 127.0.0.1".to_owned())
            } else {
                plan.run.clone()
            };
            let stored = self
                .artifacts
                .adopt(
                    app,
                    build.id,
                    &packaged,
                    ExecutionMode::Native,
                    start_command.clone(),
                )
                .await?;
            self.artifacts.verify(&stored).await?;
            artifact = Artifact {
                build: build.id,
                location: self.artifacts.files(&stored).display().to_string(),
                sha256: stored.sha256.clone(),
                mode: ExecutionMode::Native,
                start_command,
            };
            version = Some(stored.version);
            self.stores.builds().finish(build.id, Ok(&artifact)).await?;
            let _ = tokio::fs::remove_dir_all(&workspace).await;
            done!(4);
        }

        // 5. Release.
        begin!(5);
        let config = serde_json::json!({
            "start": artifact.start_command,
            "health": plan.health.as_ref().map(|h| format!("{:?}", h.check)),
            "stack": plan.stack,
            "version": version,
            "mode": selection.mode,
            "mode_decided_by": selection.decided_by,
            "mode_reasons": selection.reasons,
        });
        let release = self
            .stores
            .releases()
            .create(environment, build.id, &config)
            .await?;
        done!(5);

        // 6. Start.
        begin!(6);
        let instance = InstanceId::new();
        let port = self.ports.lease(app, instance)?;
        let mut env = plan.env.clone();
        env.insert("HOSTRIX_RELEASE".into(), format!("v{}", release.version));
        let spec = InstanceSpec {
            instance,
            app,
            release: release.id,
            artifact,
            port,
            env,
            limits: ResourceLimits {
                cpu_millis: plan.run_limits.cpu_millis,
                memory_mib: plan.run_limits.memory_mib,
                timeout_secs: None,
            },
            volumes: plan.volumes.clone(),
        };
        if let Err(error) = self.instances.start(&spec, &NullLogs).await {
            self.ports.release(instance);
            return Err(error);
        }
        done!(6);

        // 7. Check the health.
        begin!(7);
        let (check, grace) = match &plan.health {
            Some(health) => (
                health.check.clone(),
                Duration::from_secs(u64::from(health.grace_secs)),
            ),
            None => (HealthCheck::Http { path: "/".into() }, self.default_grace),
        };
        if let Err(error) = wait_healthy(&check, port, grace).await {
            let _ = self.instances.stop(instance, Duration::from_secs(5)).await;
            self.ports.release(instance);
            return Err(error);
        }
        self.instances.health(instance, true)?;
        done!(7);

        // 8. Go live: the new release is the current one, the old stop.
        begin!(8);
        self.stores
            .environments()
            .set_current_release(environment, release.id)
            .await?;
        for old in self.instances.of_app(app) {
            if old.id != instance && is_alive(old.status.state) {
                let _ = self.instances.stop(old.id, Duration::from_secs(10)).await;
                self.ports.release(old.id);
            }
        }
        done!(8);
        Ok(Deployed {
            deployment,
            release: release.id,
            instance,
            url: format!("http://127.0.0.1:{port}"),
        })
    }

    /// Deploys again, in the mode now set for `app`, the commit running in
    /// production; `None` when nothing runs yet (the mode applies at the
    /// next deployment). The previous release keeps running until the new
    /// one is healthy; if the switch fails, the application gets back
    /// `previous`, its mode before.
    pub async fn redeploy_after_switch(
        &self,
        app: AppId,
        previous: Option<ExecutionMode>,
    ) -> HostrixResult<Option<Deployed>> {
        let environment = self.stores.environments().production(app).await?;
        let Some(release) = environment.current_release else {
            return Ok(None);
        };
        let release = self.stores.releases().get(release).await?;
        let commit = self.stores.builds().get(release.build).await?.commit;
        match self.deploy(app, &commit, Trigger::Manual).await {
            Ok(deployed) => Ok(Some(deployed)),
            Err(error) => {
                let mut record = self.stores.apps().get(app).await?;
                record.mode = previous;
                self.stores.apps().update(record).await?;
                Err(error)
            }
        }
    }

    /// Sets the mode of `app` (`None`: HOSTRIX chooses) and deploys its
    /// running commit again in that mode.
    pub async fn switch_mode(
        &self,
        app: AppId,
        mode: Option<ExecutionMode>,
    ) -> HostrixResult<Option<Deployed>> {
        let mut record = self.stores.apps().get(app).await?;
        let previous = record.mode;
        record.mode = mode;
        self.stores.apps().update(record).await?;
        self.redeploy_after_switch(app, previous).await
    }

    /// Deploys every push the webhook marks as to deploy, and every switch
    /// of mode, one at a time.
    pub fn follow(self, bus: &Arc<EventBus>) -> tokio::task::JoinHandle<()> {
        let mut subscription = bus.subscribe(
            Filter::all()
                .kind("git_pushed")
                .kind("mode_switch_requested"),
        );
        tokio::spawn(async move {
            while let Some(event) = subscription.next().await {
                if let (Some(app), EventKind::ModeSwitchRequested { previous, .. }) =
                    (event.app, &event.kind)
                {
                    if let Err(error) = self.redeploy_after_switch(app, *previous).await {
                        tracing::warn!(%app, %error, "the switch of mode failed");
                    }
                    continue;
                }
                let (
                    Some(app),
                    EventKind::GitPushed {
                        commit,
                        deploy: true,
                        ..
                    },
                ) = (event.app, &event.kind)
                else {
                    continue;
                };
                if let Err(error) = self.deploy(app, commit, Trigger::Push).await {
                    tracing::warn!(%app, %error, "the deployment failed");
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
