//! # Hostrix hostrix-deploy
//!
//! From a push to a running application, in 19 observable steps:
//!
//! | # | Step | What it does |
//! |---|---|---|
//! | 1 | wait for its turn | one deployment at a time per application |
//! | 2 | fetch the code | the commit, into the cache of the repository |
//! | 3 | read the manifest | `hostrix.toml`, checked |
//! | 4 | analyze the project | detection and manifest make the plan |
//! | 5 | choose the mode | native or container, and why ([`mode`]) |
//! | 6 | install the runtimes | the versions the project asks for (native) |
//! | 7 | build | the buildpack of the language, or the image |
//! | 8 | run the tests | `build.test`, when the project has one |
//! | 9 | store the artifact | numbered, in the artifact store |
//! | 10 | verify the artifact | its SHA-256 again, or the image is there |
//! | 11 | freeze the release | the next version, its configuration fixed |
//! | 12 | reserve a port | a port of its own for each instance |
//! | 13 | start the instance | as many as `run.instances`, with the variables of the release |
//! | 14 | check the health | until each answers, within its grace period |
//! | 15 | route the traffic | the domains to the new instances (proxy) |
//! | 16 | stop the previous instances | after the drain period, once the new ones answer |
//!
//! No interruption: the previous instances serve until every new one is
//! healthy and receives the traffic, then get the drain period to finish
//! what they were answering. A failure at any of these steps stops the new
//! instances and leaves the previous ones as they were.
//! | 17 | go live | the release becomes the current one |
//! | 18 | clean up | the workspace, the oldest artifacts |
//! | 19 | record the result | the deployment, and the event that says so |
//!
//! Every step publishes a `deployment_step` event when it starts and when
//! it ends (succeeded, skipped with the reason, or failed with the error),
//! with its duration; the [`Deployed`] report lists them all. A failure
//! stops the deployment, says why, and leaves the previous release running.
//! [`Deployer::follow`] deploys every push the webhook marks as to deploy,
//! and every switch of mode.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostrix_artifacts::ArtifactStore;
use hostrix_build::{BuildLog, BuildStatus, Cancel, CommandStep, Pipeline, StepContext};
use hostrix_buildpacks::{Toolbox, build_env, pipeline};
use hostrix_container::{ContainerEngine, image};
use hostrix_core::clock::Clock;
use hostrix_core::events::{Event, EventKind, EventSink, StepStatus};
use hostrix_core::id::{AppId, DeploymentId, EnvironmentId, InstanceId, ReleaseId};
use hostrix_core::model::{Artifact, ExecutionMode, HealthCheck, Route};
use hostrix_core::ports::{LogSink, NullLogs, Proxy};
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_database::models::{RunStatus, Trigger};
use hostrix_database::stores::Stores;
use hostrix_dependency::Probe;
use hostrix_events::{EventBus, Filter};
use hostrix_git::FetchRequest;
use hostrix_manifest::{Manifest, Plan};
use hostrix_process::Ports;
use hostrix_release::{Origin as ReleaseOrigin, ReleaseConfig};
use hostrix_repository::RepositoryCache;
use hostrix_runtime::{Instances, is_alive};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

pub mod mode;

pub use mode::{Decider, Selection};

/// The 19 steps of a deployment.
pub const STEPS: [&str; 19] = [
    "wait for its turn",
    "fetch the code",
    "read the manifest",
    "analyze the project",
    "choose the mode",
    "install the runtimes",
    "build",
    "run the tests",
    "store the artifact",
    "verify the artifact",
    "freeze the release",
    "reserve a port",
    "start the instances",
    "check the health",
    "route the traffic",
    "stop the previous instances",
    "go live",
    "clean up",
    "record the result",
];

/// How many artifacts of an application are kept (besides those in use).
pub const ARTIFACTS_KEPT: usize = 5;

/// Where a repository is fetched from.
pub type UrlOf = Arc<dyn Fn(&str) -> String + Send + Sync>;

type Turns = Mutex<HashMap<AppId, Arc<tokio::sync::Mutex<()>>>>;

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
    /// How long the previous instances keep answering once the traffic
    /// goes to the new ones, before they are stopped.
    pub drain: Duration,
    /// What the server has (container engine, runtimes).
    pub probe: Arc<dyn Probe>,
    /// The container engine, when the server has one.
    pub engine: Option<Arc<dyn ContainerEngine>>,
    /// The reverse proxy, once there is one (phase 14).
    pub proxy: Option<Arc<dyn Proxy>>,
    /// One deployment at a time per application.
    pub turns: Arc<Turns>,
}

impl std::fmt::Debug for Deployer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deployer")
            .field("workspaces", &self.workspaces)
            .finish_non_exhaustive()
    }
}

/// What happened to a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    /// Its number, 1 to 19.
    pub step: u8,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub status: StepStatus,
    /// How long it took.
    pub duration_ms: u64,
    /// Why it was skipped or failed.
    pub note: Option<String>,
}

/// A deployment that went live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    /// The deployment.
    pub deployment: DeploymentId,
    /// The release now running.
    pub release: ReleaseId,
    /// Its first instance.
    pub instance: InstanceId,
    /// All its instances.
    pub instances: Vec<InstanceId>,
    /// Where its first instance answers on the server.
    pub url: String,
    /// Every step, in order.
    pub steps: Vec<StepRecord>,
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

/// Follows the steps of one deployment: their events, their durations,
/// their report.
struct Tracker<'a> {
    deployer: &'a Deployer,
    deployment: DeploymentId,
    app: AppId,
    next: u8,
    running: Option<(u8, Instant)>,
    records: Vec<StepRecord>,
}

impl Tracker<'_> {
    fn publish(
        &self,
        step: u8,
        status: StepStatus,
        duration_ms: Option<u64>,
        note: Option<String>,
    ) {
        self.deployer.publish(
            self.app,
            EventKind::DeploymentStep {
                deployment: self.deployment,
                step,
                name: STEPS[usize::from(step) - 1].to_owned(),
                status,
                duration_ms,
                note,
            },
        );
    }

    /// Starts the next step.
    async fn begin(&mut self) -> HostrixResult<()> {
        self.next += 1;
        let step = self.next;
        self.deployer
            .stores
            .deployments()
            .step(self.deployment, step)
            .await?;
        self.running = Some((step, Instant::now()));
        self.publish(step, StepStatus::Running, None, None);
        Ok(())
    }

    fn end(&mut self, status: StepStatus, note: Option<String>) {
        let Some((step, started)) = self.running.take() else {
            return;
        };
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.publish(step, status, Some(duration_ms), note.clone());
        self.records.push(StepRecord {
            step,
            name: STEPS[usize::from(step) - 1].to_owned(),
            status,
            duration_ms,
            note,
        });
    }

    /// The step went well.
    fn done(&mut self) {
        self.end(StepStatus::Succeeded, None);
    }

    /// The step had nothing to do, and says why.
    fn skip(&mut self, why: impl Into<String>) {
        self.end(StepStatus::Skipped, Some(why.into()));
    }

    /// The step failed (when one is running).
    fn fail(&mut self, error: &HostrixError) {
        self.end(StepStatus::Failed, Some(error.to_string()));
    }
}

/// What the steps hand to each other.
struct Built {
    artifact: Artifact,
}

impl Deployer {
    fn publish(&self, app: AppId, kind: EventKind) {
        self.events
            .publish(Event::new(self.clock.as_ref(), Some(app), kind));
    }

    fn turn_of(&self, app: AppId) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        Arc::clone(turns.entry(app).or_default())
    }

    /// Deploys `commit` of `app` to its production environment.
    pub async fn deploy(
        &self,
        app: AppId,
        commit: &str,
        trigger: Trigger,
    ) -> HostrixResult<Deployed> {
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
        let mut tracker = Tracker {
            deployer: self,
            deployment: deployment.id,
            app,
            next: 0,
            running: None,
            records: Vec::new(),
        };
        let result = self
            .run(&mut tracker, environment.id, &deployment.commit)
            .await;
        match result {
            Ok((release, instances, url)) => {
                // 19. Record the result.
                tracker.begin().await?;
                self.stores
                    .deployments()
                    .finish(deployment.id, RunStatus::Succeeded, Some(release), None)
                    .await?;
                tracker.done();
                self.publish(
                    app,
                    EventKind::DeploymentSucceeded {
                        deployment: deployment.id,
                        release,
                    },
                );
                tracing::info!(%app, %url, "deployed");
                Ok(Deployed {
                    deployment: deployment.id,
                    release,
                    instance: instances[0],
                    instances,
                    url,
                    steps: tracker.records,
                })
            }
            Err(error) => {
                tracker.fail(&error);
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
        t: &mut Tracker<'_>,
        environment: EnvironmentId,
        commit: &str,
    ) -> HostrixResult<(ReleaseId, Vec<InstanceId>, String)> {
        let app = t.app;

        // 1. Wait for its turn.
        t.begin().await?;
        let turn = self.turn_of(app);
        let _turn = turn.lock().await;
        let record = self.stores.apps().get(app).await?;
        t.done();

        // 2. Fetch the code.
        t.begin().await?;
        let repository = record.repository.clone().ok_or_else(|| {
            HostrixError::invalid(format!("the application {} has no repository", record.name))
        })?;
        let build = self.stores.builds().create(app, commit).await?;
        self.stores
            .deployments()
            .set_build(t.deployment, build.id)
            .await?;
        let workspace = self.workspaces.join(build.id.to_string());
        let request = FetchRequest::commit((self.url_of)(&repository), commit)
            .on_branch(record.branch.clone());
        let checkout = self
            .repositories
            .checkout(&repository, request, &workspace)
            .await?;
        t.done();

        // 3. Read the manifest.
        t.begin().await?;
        let manifest = {
            let dir = checkout.path.clone();
            tokio::task::spawn_blocking(move || Manifest::read(&dir))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??
        };
        match &manifest {
            Some(_) => t.done(),
            None => t.skip("no hostrix.toml: detection decides"),
        }

        // 4. Analyze the project.
        t.begin().await?;
        let plan: Plan = {
            let dir = checkout.path.clone();
            let manifest = manifest.clone();
            tokio::task::spawn_blocking(move || {
                let root = manifest.as_ref().and_then(|m| m.app.root.as_deref());
                let analysis = hostrix_detector::analyze(&dir, root)?;
                hostrix_manifest::plan::plan(manifest.as_ref(), &analysis)
            })
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??
        };
        let project = if plan.root == "." {
            checkout.path.clone()
        } else {
            checkout.path.join(&plan.root)
        };
        let requests = hostrix_dependency::requests(&project, plan.stack)?;
        t.done();

        // 5. Choose the mode.
        t.begin().await?;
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
        if selection.mode == ExecutionMode::Native && !plan.volumes.is_empty() {
            let names: Vec<&str> = plan.volumes.iter().map(|v| v.name.as_str()).collect();
            return Err(HostrixError::invalid(format!(
                "the volumes {} need a container: their data would not be reachable natively",
                names.join(", ")
            )));
        }
        tracing::info!(%app, mode = ?selection.mode, by = ?selection.decided_by, "mode chosen");
        t.done();

        let log = BuildLog::new(
            build.id,
            Some(app),
            Some(&self.workspaces.join(format!("{}.log", build.id))),
            Arc::clone(&self.events),
            Arc::clone(&self.clock),
        )?;
        let native = selection.mode == ExecutionMode::Native;

        // 6. Install the runtimes.
        t.begin().await?;
        let mut env = build_env(&plan);
        match (&self.toolbox.installer, native) {
            (_, false) => t.skip("the image brings its runtime"),
            (None, true) => t.skip("the runtimes of the server are used"),
            (Some(_), true) if requests.is_empty() => t.skip("no runtime needed"),
            (Some(installer), true) => {
                let mut bins = Vec::new();
                for request in &requests {
                    let installed = installer.install(request).await?;
                    log.line(&format!(
                        "{} {} ready",
                        installed.runtime, installed.version
                    ));
                    bins.push(installed.bin.display().to_string());
                }
                bins.push(
                    env.get("PATH")
                        .cloned()
                        .unwrap_or_else(|| hostrix_build::command::DEFAULT_PATH.to_owned()),
                );
                env.insert("PATH".into(), bins.join(":"));
                t.done();
            }
        }

        // 7. Build.
        t.begin().await?;
        self.stores.builds().start(build.id).await?;
        let mut packaged = None;
        let tag = image::tag(app, build.id);
        if native {
            let steps = pipeline(app, &plan, Vec::new(), &self.toolbox)?;
            let report = steps
                .run(
                    StepContext {
                        build: build.id,
                        dir: project.clone(),
                        env: env.clone(),
                        values: Default::default(),
                        log: log.clone(),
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
            packaged = report.values.get("artifact").map(PathBuf::from);
        } else {
            let engine = self.engine.as_ref().ok_or_else(|| {
                HostrixError::Unavailable("no container engine is configured on this server".into())
            })?;
            if let Err(error) =
                image::build(engine.as_ref(), &project, &plan, &requests, &tag, &log).await
            {
                self.stores
                    .builds()
                    .finish(build.id, Err(&error.to_string()))
                    .await?;
                return Err(error);
            }
        }
        t.done();

        // 8. Run the tests.
        t.begin().await?;
        match (&plan.test, native) {
            (None, _) => t.skip("no build.test in hostrix.toml"),
            (Some(_), false) => t.skip("the tests run in native builds"),
            (Some(test), true) => {
                let tests = Pipeline::new().then(CommandStep::new(
                    "tests",
                    test.clone(),
                    self.toolbox.build_timeout,
                ));
                let report = tests
                    .run(
                        StepContext {
                            build: build.id,
                            dir: project.clone(),
                            env: env.clone(),
                            values: Default::default(),
                            log: log.clone(),
                            cancel: Cancel::default(),
                        },
                        Some(app),
                        self.events.as_ref(),
                        self.clock.as_ref(),
                    )
                    .await;
                if report.status != BuildStatus::Succeeded {
                    let reason = format!(
                        "the tests failed: {}",
                        report
                            .error
                            .unwrap_or_default()
                            .lines()
                            .next()
                            .unwrap_or_default()
                    );
                    self.stores.builds().finish(build.id, Err(&reason)).await?;
                    return Err(HostrixError::invalid(reason));
                }
                t.done();
            }
        }

        // 9. Store the artifact.
        t.begin().await?;
        let built = if native {
            let packaged =
                packaged.ok_or_else(|| HostrixError::other("the build packaged nothing"))?;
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
            Built {
                artifact: Artifact {
                    build: build.id,
                    location: self.artifacts.files(&stored).display().to_string(),
                    sha256: stored.sha256.clone(),
                    mode: ExecutionMode::Native,
                    start_command,
                },
            }
        } else {
            let dir = project.clone();
            let digest = tokio::task::spawn_blocking(move || hostrix_artifacts::digest(&dir))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??;
            Built {
                artifact: Artifact {
                    build: build.id,
                    location: tag.clone(),
                    sha256: digest,
                    mode: ExecutionMode::Container,
                    // The command of the image (its own, or the one HOSTRIX wrote).
                    start_command: None,
                },
            }
        };
        t.done();

        // 10. Verify the artifact.
        t.begin().await?;
        if native {
            let stored = self.artifacts.get(app, build.id).await?;
            self.artifacts.verify(&stored).await?;
        } else if let Some(engine) = &self.engine
            && !engine.has_image(&tag).await?
        {
            return Err(HostrixError::not_found("image", &tag));
        }
        self.stores
            .builds()
            .finish(build.id, Ok(&built.artifact))
            .await?;
        let _ = tokio::fs::remove_dir_all(&workspace).await;
        t.done();

        // 11. Freeze the release.
        t.begin().await?;
        let previous_release = self
            .stores
            .environments()
            .get(environment)
            .await?
            .current_release;
        let decided_by = serde_json::to_value(selection.decided_by)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let frozen = ReleaseConfig::freeze(
            &plan,
            built.artifact,
            ReleaseOrigin {
                commit: commit.to_owned(),
                branch: Some(record.branch.clone()),
                mode_decided_by: decided_by,
                mode_reasons: selection.reasons.clone(),
            },
            Vec::new(),
        );
        let release = self
            .stores
            .releases()
            .create(environment, build.id, &frozen.to_value())
            .await?;
        log.line(&format!(
            "release v{} frozen (sha256 {})",
            release.version,
            frozen.digest()
        ));
        t.done();

        // 12. Reserve a port for each instance.
        t.begin().await?;
        let count = usize::from(plan.instances.max(1));
        let mut started: Vec<(InstanceId, u16)> = Vec::with_capacity(count);
        for _ in 0..count {
            let instance = InstanceId::new();
            match self.ports.lease(app, instance) {
                Ok(port) => started.push((instance, port)),
                Err(error) => {
                    for (instance, _) in &started {
                        self.ports.release(*instance);
                    }
                    return Err(error);
                }
            }
        }
        t.done();

        // Whatever fails from here stops the new instances: the old ones
        // keep serving.
        let abandon = |started: Vec<(InstanceId, u16)>| async move {
            for (instance, _) in started {
                let _ = self.instances.stop(instance, Duration::from_secs(5)).await;
                self.ports.release(instance);
            }
        };

        // 13. Start the instances, exactly as the release describes them.
        t.begin().await?;
        for (instance, port) in &started {
            let spec = frozen.spec(
                app,
                release.id,
                release.version,
                *instance,
                *port,
                &Default::default(),
            )?;
            if let Err(error) = self.instances.start(&spec, &NullLogs).await {
                abandon(started).await;
                return Err(error);
            }
        }
        t.done();

        // 14. Check the health of every new instance.
        t.begin().await?;
        let (check, grace) = match &plan.health {
            Some(health) => (
                health.check.clone(),
                Duration::from_secs(u64::from(health.grace_secs)),
            ),
            None => (HealthCheck::Http { path: "/".into() }, self.default_grace),
        };
        for (instance, port) in &started {
            if let Err(error) = wait_healthy(&check, *port, grace).await {
                abandon(started).await;
                return Err(error);
            }
            self.instances.health(*instance, true)?;
        }
        t.done();

        // 15. Route the traffic to the new instances.
        t.begin().await?;
        let domains: Vec<String> = self
            .stores
            .domains()
            .of_app(app)
            .await?
            .into_iter()
            .filter(|d| d.environment == environment)
            .map(|d| d.hostname)
            .collect();
        let upstreams: Vec<String> = started
            .iter()
            .map(|(_, port)| format!("127.0.0.1:{port}"))
            .collect();
        match (&self.proxy, domains.is_empty()) {
            (None, _) => t.skip("no proxy yet: the instances answer on their local ports"),
            (Some(_), true) => t.skip("no domain for this environment"),
            (Some(proxy), false) => {
                for domain in &domains {
                    let route = Route {
                        domain: domain.clone(),
                        app,
                        upstreams: upstreams.clone(),
                        force_https: true,
                    };
                    if let Err(error) = proxy.set_route(route).await {
                        abandon(started).await;
                        return Err(error);
                    }
                }
                t.done();
            }
        }

        // 16. Stop the previous instances, once what they were answering is
        // answered (the drain period).
        t.begin().await?;
        let new: Vec<InstanceId> = started.iter().map(|(instance, _)| *instance).collect();
        let previous: Vec<_> = self
            .instances
            .of_app(app)
            .into_iter()
            .filter(|old| !new.contains(&old.id) && is_alive(old.status.state))
            .collect();
        if previous.is_empty() {
            t.skip("nothing ran before");
        } else {
            tokio::time::sleep(self.drain).await;
            for old in previous {
                let _ = self.instances.stop(old.id, Duration::from_secs(10)).await;
                self.ports.release(old.id);
            }
            t.done();
        }

        // 17. Go live.
        t.begin().await?;
        self.stores
            .environments()
            .set_current_release(environment, release.id)
            .await?;
        t.done();

        // 18. Clean up.
        t.begin().await?;
        let mut in_use = vec![build.id];
        if let Some(previous) = previous_release {
            in_use.push(self.stores.releases().get(previous).await?.build);
        }
        let cleaned = self.artifacts.cleanup(app, ARTIFACTS_KEPT, &in_use).await?;
        if let Some(cache) = &self.toolbox.build_cache {
            let _ = cache.forget(app, &cleaned.removed);
        }
        let _ = tokio::fs::remove_dir_all(&workspace).await;
        t.done();

        let url = format!("http://127.0.0.1:{}", started[0].1);
        Ok((release.id, new, url))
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
