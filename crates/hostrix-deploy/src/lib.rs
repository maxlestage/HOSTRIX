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
//! | 17 | go live | the release becomes the current one |
//! | 18 | clean up | the workspace, the oldest artifacts |
//! | 19 | record the result | the deployment, and the event that says so |
//!
//! No interruption: the previous instances serve until every new one is
//! healthy and receives the traffic, then get the drain period to finish
//! what they were answering. A failure at any of steps 12 to 17 stops the
//! new instances and leaves the previous ones as they were.
//!
//! Nothing is done twice ([`cache`]): the same tree is analyzed once; a
//! build made from the same files with the same settings is not made again,
//! its artifact is reused (steps 7 to 9 skipped, saying which build made
//! it); at most `builds.max_parallel` builds run at once on the server.
//!
//! Every step publishes a `deployment_step` event when it starts and when
//! it ends (succeeded, skipped with the reason, or failed with the error),
//! with its duration; the [`Deployed`] report lists them all. A failure
//! stops the deployment, says why, and leaves the previous release running.
//! [`Deployer::rollback`] goes back to an earlier release in one action.
//! [`Deployer::follow`] deploys every push the webhook marks as to deploy,
//! every switch of mode and every rollback asked for.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostrix_artifacts::ArtifactStore;
use hostrix_build::{BuildLog, BuildStatus, Cancel, CommandStep, Pipeline, StepContext};
use hostrix_buildpacks::{Toolbox, build_env, pipeline};
use hostrix_container::registries::Registries;
use hostrix_container::{BuildAsked, BuildSecrets, ContainerEngine, image};
use hostrix_contracts::access::{AccessPolicy, Doors, People};
use hostrix_contracts::cloud::{
    LOCAL_REGION, RegionSpec, ResourceKind, ResourceStore as _, SERVER_NAME,
};
use hostrix_contracts::edge::{EdgePolicy, Purge};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity, StepStatus};
use hostrix_contracts::model::{
    Artifact, BEFORE_RELEASE, ExecutionMode, HealthCheck, InstanceSpec, KeptIn, Placement, Route,
    RouteChange, Routing, TASK, Worker,
};
use hostrix_contracts::node::{DataPlane, HealthWatch, NodeInstance};
use hostrix_contracts::ports::{Left, LogSink, Proxy};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::{AppId, DeploymentId, EnvironmentId, InstanceId, ReleaseId};
use hostrix_database::models::{App, AppEdition, RunStatus, Trigger};
use hostrix_database::stores::Stores;
use hostrix_database::stores::installations::sent_in;
use hostrix_dependency::Probe;
use hostrix_events::{EventBus, Filter};
use hostrix_git::FetchRequest;
use hostrix_health::Policy;
use hostrix_manifest::{Manifest, Plan};
use hostrix_network::Network;
use hostrix_release::migrations::{Before, Migrations};
use hostrix_release::{Origin as ReleaseOrigin, ReleaseConfig};
use hostrix_repository::RepositoryCache;
use hostrix_runtime::is_alive;
use hostrix_secrets::{Given, Names, Stage, Vault};
use serde::{Deserialize, Serialize};

pub mod autoscale;
pub mod bluegreen;
pub mod branches;
pub mod cache;
pub mod canary;
pub mod environments;
mod images;
pub mod leak;
pub mod mode;
pub mod node;
pub mod previews;
mod pushes;
pub mod repairs;
pub mod room;
pub mod sleep;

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

/// Where a repository is fetched from.
pub type UrlOf = Arc<dyn Fn(&str) -> String + Send + Sync>;

type Turns = Mutex<HashMap<AppId, Arc<tokio::sync::Mutex<()>>>>;

/// The command serving the plain files of `output` (a folder of the
/// artifact; all of it when none or `.`).
fn static_server(output: Option<&str>) -> String {
    let folder = output
        .map(|o| o.trim_end_matches('/'))
        .filter(|o| !o.is_empty() && *o != "." && !o.contains('*'))
        .unwrap_or(".");
    hostrix_contracts::site::command(folder)
}

/// For how long whoever has the password of a site comes in, when its
/// project does not say.
const GUEST_HOURS: u32 = 30 * 24;

/// What stands before the instances of a release.
#[derive(Debug, Clone, Default)]
struct Front {
    routing: Routing,
    edge: EdgePolicy,
    access: AccessPolicy,
    /// Whether nothing answers there: a bot.
    quiet: bool,
}

impl Front {
    fn of(release: &ReleaseConfig) -> Self {
        Front {
            routing: release.routing,
            edge: release.edge.clone(),
            access: release.access.clone(),
            quiet: release
                .health
                .as_ref()
                .is_some_and(|health| health.check == HealthCheck::Running),
        }
    }
}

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
    /// The node that runs the instances, behind the Data Plane interface:
    /// this machine ([`node::LocalNode`]) in the single-node mode.
    pub node: Arc<dyn DataPlane>,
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
    /// What reads the private images an application is made from, when it
    /// was given its repository by who manages the installation.
    pub registries: Option<Arc<Registries>>,
    /// The files sent for the applications that have no repository.
    pub sent: hostrix_artifacts::sent::Sent,
    /// The reverse proxy, once there is one (phase 14).
    pub proxy: Option<Arc<dyn Proxy>>,
    /// One deployment at a time per application.
    pub turns: Arc<Turns>,
    /// The secrets of the applications, when the server keeps them.
    pub secrets: Option<Vault>,
    /// Whether a release that crashes in a loop is replaced by the last
    /// one that went live.
    pub auto_rollback: bool,
    /// The internal network: a service port per application.
    pub network: Option<Network>,
    /// What the server has free (disk, memory), checked before building;
    /// none: not checked.
    pub room: Option<Arc<dyn room::Room>>,
    /// What the installation asks of a build, when it does.
    pub compliance: Option<Arc<hostrix_security::compliance::Compliance>>,
    /// The free disk kept to build, in MiB.
    pub min_free_disk_mib: u64,
    /// The detections kept, and how many build at once.
    pub caches: cache::Caches,
    /// The previews of pull requests.
    pub previews: previews::PreviewSettings,
    /// What backs the server up before a change of runtime, when backups
    /// are configured.
    pub safeguard: Option<Arc<dyn Safeguard>>,
    /// The releases kept ready by the blue-green strategy.
    pub blue_green: bluegreen::BlueGreen,
    /// The canary releases under way.
    pub canaries: hostrix_release::canary::Canaries,
    /// Where the backups of this server go: an application whose data stays
    /// in some countries looks at them.
    pub kept_in: Vec<KeptIn>,
    /// Which applications are used, shared with what brings them requests:
    /// those nobody uses may sleep ([`sleep`]).
    pub activity: hostrix_contracts::activity::Activity,
}

/// What is asked of each application, one at a time and in order; the
/// applications do not wait for each other.
#[derive(Default)]
struct Queues(HashMap<AppId, tokio::task::JoinHandle<()>>);

impl Queues {
    fn push(&mut self, app: AppId, job: impl Future<Output = ()> + Send + 'static) {
        self.0.retain(|_, last| !last.is_finished());
        let before = self.0.remove(&app);
        let last = tokio::spawn(async move {
            if let Some(before) = before {
                // One that panicked does not stop those after it.
                let _ = before.await;
            }
            job.await;
        });
        self.0.insert(app, last);
    }
}

/// Says why `repository` may not be fetched, when it was not `given`.
fn not_given(error: HostrixError, repository: &str, given: bool) -> HostrixError {
    if given {
        return error;
    }
    error.context(format!(
        "{repository} is fetched as anybody does: if it is private, who administers this \
         HOSTRIX connects it to the application"
    ))
}

fn no_repository(app: &str) -> HostrixError {
    HostrixError::invalid(format!("the application {app} has no repository"))
}

/// Writes the files of `edition` in the new folder `dir`, as a checkout.
async fn written(
    files: hostrix_templates::service::Edition,
    commit: String,
    dir: std::path::PathBuf,
) -> HostrixResult<hostrix_contracts::model::Checkout> {
    let path = dir.clone();
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        files.write(&dir)
    })
    .await
    .map_err(|e| HostrixError::other(e.to_string()))??;
    Ok(fetched(commit, path))
}

/// What is in `path`, that no repository holds: the same `commit`, the same
/// files.
fn fetched(commit: String, path: std::path::PathBuf) -> hostrix_contracts::model::Checkout {
    hostrix_contracts::model::Checkout {
        path,
        repository: "catalogue".into(),
        tree: commit.clone(),
        commit,
        branch: None,
    }
}

/// The address of an instance of this server.
fn local(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

/// What a switch of the traffic to new instances needs.
struct Switch {
    /// The routes to them.
    routes: Vec<Route>,
    /// Whether they are those of production.
    production: bool,
    /// The ports of the instances serving until then.
    serving: Vec<u16>,
    /// The instances to stop after.
    stopping: Vec<InstanceId>,
    /// Those kept ready instead (blue-green).
    standby: Option<bluegreen::Standby>,
}

/// How long an instance that never stopped has to answer when HOSTRIX is back.
const TAKEN_BACK_WITHIN: Duration = Duration::from_secs(10);

/// What the instances of a release are made with: the values of now.
struct Making<'a> {
    deployer: &'a Deployer,
    app: AppId,
    release: &'a hostrix_database::models::Release,
    frozen: &'a ReleaseConfig,
    given: Given,
    /// What tells them that HOSTRIX calls.
    token: Option<String>,
    /// The main domain.
    host: Option<String>,
    /// The name of its environment.
    place: String,
}

impl Making<'_> {
    /// An instance exactly as the release describes it.
    fn spec(&self, instance: InstanceId, port: u16) -> HostrixResult<InstanceSpec> {
        let (app, release, frozen) = (self.app, self.release, self.frozen);
        let mut spec = frozen.spec(
            app,
            release.id,
            release.version,
            instance,
            port,
            &self.given.values,
        )?;
        // Phoenix writes its addresses with it, and believes it alone.
        if let Some(host) = self
            .host
            .as_ref()
            .filter(|_| frozen.framework.as_deref() == Some("phoenix"))
        {
            let name = "PHX_HOST".to_owned();
            spec.env.entry(name).or_insert_with(|| host.clone());
        }
        // Where the other applications are: all of them, or only what it
        // was given when they are kept apart.
        if let Some(network) = &self.deployer.network {
            for (name, value) in network.env_for(app, frozen.mode == ExecutionMode::Container) {
                spec.env.entry(name).or_insert(value);
            }
        }
        if let Some(token) = &self.token {
            let name = hostrix_contracts::execution::TOKEN_VARIABLE;
            spec.env
                .entry(name.to_owned())
                .or_insert_with(|| token.clone());
            spec.secrets.insert(name.to_owned());
        }
        Ok(spec)
    }
}

/// How long a background process has to end what it is doing.
const STOPS_WITHIN: Duration = Duration::from_secs(30);

/// How many of the last commands an hour started are known, for their logs.
const TASKS_KNOWN: usize = 3;

/// What is put in service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placed {
    /// A release just built: as its strategy says.
    New,
    /// A release that ran before, or the same with another scale: at once,
    /// never as a canary.
    Known,
}

/// Backs the server up, before something that could lose data.
#[async_trait::async_trait]
pub trait Safeguard: Send + Sync {
    /// Backs up now, saying `why`; the name of the backup.
    async fn save(&self, why: &str) -> HostrixResult<String>;
}

/// A scale by hand: what is not said stays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scale {
    /// How many instances.
    pub instances: Option<u16>,
    /// The memory of each, in MiB.
    pub memory_mib: Option<u32>,
    /// The CPU of each, in thousandths of a core.
    pub cpu_millis: Option<u32>,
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

/// Follows the steps of one deployment: their events, their durations,
/// their report.
struct Tracker<'a> {
    deployer: &'a Deployer,
    deployment: DeploymentId,
    app: AppId,
    next: u8,
    running: Option<(u8, Instant)>,
    records: Vec<StepRecord>,
    /// No deployment follows it: nothing is written nor said.
    quiet: bool,
    /// Built again from the start, even when nothing changed.
    fresh: bool,
    /// Until its turn comes, the next to ask for the same has nothing to do.
    waits: Option<cache::Again>,
}

impl Tracker<'_> {
    fn publish(
        &self,
        step: u8,
        status: StepStatus,
        duration_ms: Option<u64>,
        note: Option<String>,
    ) {
        if self.quiet {
            return;
        }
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
        if !self.quiet {
            self.deployer
                .stores
                .deployments()
                .step(self.deployment, step)
                .await?;
        }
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
        self.deploy_to(app, "production", commit, trigger).await
    }

    /// Deploys `commit` of `app` to its environment named `environment`,
    /// with what that environment changes ([`environments`]); the other
    /// environments keep running as they are.
    pub async fn deploy_to(
        &self,
        app: AppId,
        environment: &str,
        commit: &str,
        trigger: Trigger,
    ) -> HostrixResult<Deployed> {
        self.deploy_with(app, environment, commit, trigger, None)
            .await
    }

    /// The same; when it was awaited to be built again (`waits`), nothing of
    /// what was built before is used.
    async fn deploy_with(
        &self,
        app: AppId,
        environment: &str,
        commit: &str,
        trigger: Trigger,
        waits: Option<cache::Again>,
    ) -> HostrixResult<Deployed> {
        let environment = self.stores.environments().named(app, environment).await?;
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
            quiet: false,
            fresh: waits.is_some(),
            waits,
        };
        let result = self
            .run(&mut tracker, environment.id, &deployment.commit)
            .await;
        let result = match result {
            Err(HostrixError::Unavailable(why)) if why.contains(node::STOPPED) => {
                let asked = self.not_given(app).await.unwrap_or_default();
                Err(HostrixError::Unavailable(if asked.is_empty() {
                    why
                } else {
                    format!("{why}; it asks for {}, not given yet", asked.join(", "))
                }))
            }
            result => result,
        };
        let outcome = self.conclude(tracker, result).await;
        if outcome.is_err() {
            self.recover_after_failure(app, environment.id).await;
        }
        outcome
    }

    /// The variables that `app` needs, that nobody gave nor decided.
    async fn not_given(&self, app: AppId) -> HostrixResult<Vec<String>> {
        let Some(proposal) = self.stores.needs().proposal(app).await? else {
            return Ok(Vec::new());
        };
        let proposal: hostrix_manifest::proposal::Proposal =
            serde_json::from_str(&proposal.body).unwrap_or_default();
        let decided = self.stores.needs().decisions(app).await?;
        let mut there: BTreeSet<String> = match &self.secrets {
            Some(vault) => vault.list(app).await?,
            None => Vec::new(),
        }
        .into_iter()
        .map(|secret| secret.name)
        .collect();
        // Those written plainly, and those of its project.
        let production = self.stores.environments().production(app).await?;
        let given = self.secret_names(app, &production.name, Stage::Run).await?;
        there.append(&mut given.variables());
        let mut plain = vec![
            self.stores
                .environments()
                .settings(production.id)
                .await?
                .env,
        ];
        let organizations = self.stores.organizations();
        if let Some(home) = organizations.home_of(app).await? {
            plain.push(organizations.variables(home.project).await?.env);
        }
        for env in plain {
            let env: BTreeMap<String, String> = serde_json::from_str(&env).unwrap_or_default();
            there.extend(env.into_keys());
        }
        Ok((proposal.items.into_iter())
            .filter(|item| item.required && !decided.iter().any(|d| d.key == item.key))
            .filter_map(|item| Some(item.key.strip_prefix("env.")?.to_owned()))
            .filter(|name| !there.contains(name))
            .collect())
    }

    /// `release` is live: when it is in production, `app` is no longer in
    /// quarantine.
    async fn out_of_quarantine(&self, app: AppId, release: ReleaseId) {
        let ended = async {
            let live = self.stores.releases().get(release).await?;
            let production = self.stores.environments().production(app).await?;
            if live.environment == production.id {
                self.stores.apps().end_quarantine(app).await
            } else {
                Ok(false)
            }
        }
        .await;
        match ended {
            Ok(true) => tracing::info!(%app, "out of quarantine"),
            Ok(false) => {}
            Err(error) => tracing::warn!(%app, %error, "its quarantine was not ended"),
        }
    }

    /// A deployment failed: when it left `environment` with nothing running
    /// (the standard strategy stops the old instances first), its current
    /// release, the one before, is started again.
    async fn recover_after_failure(&self, app: AppId, environment: EnvironmentId) {
        let place = match self.stores.environments().get(environment).await {
            Ok(place) => place,
            Err(error) => {
                tracing::warn!(%app, %error, "after a failed deployment: not restored");
                return;
            }
        };
        let Some(current) = place.current_release else {
            return;
        };
        match self.alive_in(app, environment, &[]).await {
            Ok(alive) if alive.is_empty() => {}
            _ => return,
        }
        // Only what is still built: never a build from here.
        let built = match self.stores.releases().get(current).await {
            Ok(release) => match ReleaseConfig::parse(&release.config) {
                Ok(frozen) => self.still_built(app, &frozen).await,
                Err(_) => false,
            },
            Err(_) => false,
        };
        if !built {
            tracing::warn!(%app, environment = %place.name, "nothing runs and the release before is gone");
            return;
        }
        match Box::pin(self.restore_in(app, place)).await {
            Ok(_) => tracing::info!(%app, "the release before runs again"),
            Err(error) => tracing::warn!(%app, %error, "the release before did not start again"),
        }
    }

    /// Step 19 and the end: the deployment recorded, the event published.
    async fn conclude(
        &self,
        mut tracker: Tracker<'_>,
        result: HostrixResult<(ReleaseId, Vec<InstanceId>, String)>,
    ) -> HostrixResult<Deployed> {
        let (app, deployment) = (tracker.app, tracker.deployment);
        match result {
            Ok((release, instances, url)) => {
                // 19. Record the result.
                tracker.begin().await?;
                self.stores
                    .deployments()
                    .finish(deployment, RunStatus::Succeeded, Some(release), None)
                    .await?;
                tracker.done();
                self.out_of_quarantine(app, release).await;
                self.publish(
                    app,
                    EventKind::DeploymentSucceeded {
                        deployment,
                        release,
                    },
                );
                tracing::info!(%app, %url, "deployed");
                Ok(Deployed {
                    deployment,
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
                    .finish(deployment, RunStatus::Failed, None, Some(&reason))
                    .await
                    .ok();
                self.publish(
                    app,
                    EventKind::DeploymentFailed {
                        deployment,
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
        // What is asked for from now on is asked of another one.
        t.waits = None;
        let record = self.stores.apps().get(app).await?;
        t.done();

        // 2. Fetch the code.
        t.begin().await?;
        // Without a repository, the files it was installed with.
        let edition = match &record.repository {
            Some(_) => None,
            None => Some(self.edition_of(&record, Some(commit)).await?),
        };
        let build = self.stores.builds().create(app, commit).await?;
        self.stores
            .deployments()
            .set_build(t.deployment, build.id)
            .await?;
        let workspace = self.workspaces.join(build.id.to_string());
        let checkout = match (&record.repository, edition) {
            (Some(repository), _) => {
                let request = FetchRequest::commit((self.url_of)(repository), commit)
                    .on_branch(record.branch.clone());
                let (repositories, given) = self.fetching(&record).await?;
                repositories
                    .checkout(repository, request, &workspace)
                    .await
                    .map_err(|error| not_given(error, repository, given))?
            }
            (None, edition) => {
                let edition = edition.ok_or_else(|| no_repository(&record.name))?;
                self.brought(app, edition, workspace.clone()).await?
            }
        };
        t.done();

        // 3. Read the manifest.
        t.begin().await?;
        let folder = self.folder_of(app).await?;
        let manifest = {
            let dir = checkout.path.clone();
            tokio::task::spawn_blocking(move || Manifest::read(&dir))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??
        };
        match &manifest {
            Some(_) => t.done(),
            None => t.skip("no hostrix.toml at its root: detection decides"),
        }

        // 4. Analyze the project.
        t.begin().await?;
        // The same files make the same plan: read once per tree and folder.
        let key = match &folder {
            Some(folder) if !checkout.tree.is_empty() => format!("{} {folder}", checkout.tree),
            _ => checkout.tree.clone(),
        };
        let (mut plan, needs): (Plan, _) = match self.caches.detection(&key) {
            Some(known) => known,
            None => {
                let dir = checkout.path.clone();
                let (plan, needs) = tokio::task::spawn_blocking(move || {
                    hostrix_manifest::plan::read(&dir, folder.as_deref())
                })
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??;
                self.caches.remember(&key, &plan, &needs);
                (plan, needs)
            }
        };
        // What the project seems to need is proposed; what people decided
        // about it applies.
        self.apply_needs(app, commit, &mut plan, &needs).await?;
        // What the environment changes.
        let place = self.stores.environments().get(environment).await?;
        let settings = self.stores.environments().settings(environment).await?;
        environments::apply(&mut plan, &place.name, &settings)?;
        // What its project gives to all its applications, below its own.
        let organizations = self.stores.organizations();
        let own = match organizations.home_of(app).await? {
            Some(home) => {
                let shared = organizations.variables(home.project).await?;
                environments::share(&mut plan, &shared)?
            }
            None => Default::default(),
        };
        if let Some(chosen) = self.stores.apps().strategy(app).await? {
            plan.strategy = chosen;
        }
        if let Some(chosen) = self.stores.apps().on_nodes(app).await? {
            plan.placement.nodes = chosen;
        }
        let bounds = self.stores.environments().bounds(environment).await?;
        let within = environments::within_bounds(plan.instances, &bounds);
        if within != plan.instances {
            tracing::info!(
                %app,
                environment = %place.name,
                asked = plan.instances,
                running = within,
                min = bounds.min_instances,
                max = bounds.max_instances,
                "instances kept within the bounds"
            );
            plan.instances = within;
        }
        // Where it really is: a link of the repository leads nowhere else.
        let project = if plan.root == "." {
            checkout.path.clone()
        } else {
            hostrix_core::tree::inside(&checkout.path, &plan.root)?.ok_or_else(|| {
                HostrixError::invalid(format!("app.root {:?} is not there", plan.root))
            })?
        };
        let requests =
            hostrix_dependency::requests_of(&project, plan.stack, plan.runtime_version.as_deref())?;
        // Read now: the build may write files, and moves the project.
        let migrations = self
            .migrations_of(&project, &plan, commit, place.current_release)
            .await?;
        t.done();

        // 5. Choose the mode.
        t.begin().await?;
        let dockerfile = plan.dockerfile.is_some() || image::own_dockerfile(&project).is_some();
        let capabilities = self.probe.capabilities().await?;
        let packages: Vec<String> = plan.packages.iter().map(|p| p.name.clone()).collect();
        let lacking = self.probe.lacking(&packages).await?;
        let installer = self.toolbox.installer.clone();
        let selection = mode::select(
            record.mode,
            &plan,
            dockerfile,
            &requests,
            &capabilities,
            &lacking,
            |request| {
                installer
                    .as_ref()
                    .map_or(Err(None), |i| i.can_install(request))
            },
        )?;
        if selection.mode == ExecutionMode::Container && dockerfile {
            // Its own image is what runs, not what its language does usually.
            plan.take_from_image(&project)?;
        }
        if selection.mode == ExecutionMode::Native && !plan.volumes.is_empty() {
            let names: Vec<&str> = plan.volumes.iter().map(|v| v.name.as_str()).collect();
            return Err(HostrixError::invalid(format!(
                "the volumes {} need a container: their data would not be reachable natively",
                names.join(", ")
            )));
        }
        if selection.mode == ExecutionMode::Native {
            let there = !lacking.iter().any(|name| name == "chromium");
            for (name, value) in plan.browser(there) {
                let (name, value) = ((*name).to_owned(), (*value).to_owned());
                plan.env.entry(name).or_insert(value);
            }
        }
        tracing::info!(%app, mode = ?selection.mode, by = ?selection.decided_by, "mode chosen");
        self.may_run(&plan.placement, selection.mode).await?;
        // The server can take it: disk, memory, ports; said before anything
        // is built, rather than a failure halfway.
        if let Some(room) = &self.room {
            let checked = room::check(
                room.as_ref(),
                &room::NodePorts(self.node.as_ref()),
                room::Needs {
                    instances: plan
                        .workers
                        .values()
                        .fold(plan.instances, |all, w| all.saturating_add(w.instances)),
                    memory_mib: plan.run_limits.memory_mib,
                    disk_mib: self.min_free_disk_mib,
                },
            )?;
            tracing::info!(%app, %checked, "the server can take it");
        }
        // What it is made of: read before the build moves the project.
        let made_of = {
            let dir = project.clone();
            let read = move || hostrix_security::parts::read(&dir);
            let read = tokio::task::spawn_blocking(read).await;
            read.map_err(|e| HostrixError::other(e.to_string()))
                .flatten()
        };
        if let (Some(compliance), Ok(parts)) = (&self.compliance, &made_of)
            && let Some(why) = compliance.may_build(app, parts).await?
        {
            tracing::warn!(%app, %why, "the vulnerabilities of this build are not checked");
        }
        t.done();

        // What the secrets give, by name: nothing is decrypted before it is
        // needed, the builds and the instances each get their own.
        let mut run_names = self.secret_names(app, &place.name, Stage::Run).await?;
        let mut build_names = self.secret_names(app, &place.name, Stage::Build).await?;
        run_names.yield_to(&own);
        build_names.yield_to(&own);
        let missing = plan.missing_env(&run_names.variables());
        if !missing.is_empty() {
            return Err(HostrixError::invalid(leak::expected(
                &missing,
                &run_names,
                &build_names,
            )));
        }
        let native = selection.mode == ExecutionMode::Native;
        // Made from the same tree with the same settings: the artifact is
        // reused rather than built again.
        let fingerprint = {
            let runtimes: Vec<String> = requests
                .iter()
                .map(|r| format!("{r:?} on {:?}", capabilities.runtimes.get(&r.runtime)))
                .collect();
            // Those the build sees: a secret of the instances alone changes
            // nothing to what is built.
            let versions = build_names.versions();
            cache::fingerprint(
                &checkout.tree,
                &plan,
                selection.mode,
                // What a preview builds is not what ships: its caches are
                // its own, and so is what it makes of them.
                &match previews::is_preview(&place.name) {
                    true => format!("{}\n{}", runtimes.join("\n"), place.name),
                    false => runtimes.join("\n"),
                },
                &versions,
            )
        };
        let reused = if t.fresh || checkout.tree.is_empty() {
            None
        } else {
            self.reusable(app, &fingerprint, native).await?
        };
        // The build sees the secrets given to the builds (the token of a
        // private registry…), decrypted only when something is built with
        // commands; the log hides them.
        let mut build_secrets = if reused.is_none() {
            self.secrets_given(app, &place.name, Stage::Build).await?
        } else {
            Given::default()
        };
        build_secrets.yield_to(&own);
        let log = BuildLog::new(
            build.id,
            Some(app),
            Some(&self.workspaces.join(format!("{}.log", build.id))),
            Arc::clone(&self.events),
            Arc::clone(&self.clock),
        )?
        .redacting(build_secrets.values.values().cloned());
        // At most `builds.max_parallel` build at once; a reused artifact
        // needs no slot.
        let slot = if reused.is_none() {
            if self.caches.building() >= self.caches.max_parallel() {
                log.line(&format!(
                    "waiting for a build slot ({} building, at most {} at once)",
                    self.caches.building(),
                    self.caches.max_parallel()
                ));
            }
            Some(self.caches.build_slot().await?)
        } else {
            None
        };
        // The runtimes HOSTRIX installs, first in the PATH of the build and
        // of the instances.
        let mut runtime_bins: Vec<String> = Vec::new();
        let mut runtime_env: BTreeMap<String, String> = BTreeMap::new();
        // The version of each, that the dependencies kept depend on.
        let mut versions: BTreeMap<String, String> = requests
            .iter()
            .filter_map(|r| {
                let version = capabilities.runtimes.get(&r.runtime)?;
                Some((format!("runtime.{}", r.runtime), version.to_string()))
            })
            .collect();

        // 6. Install the runtimes.
        t.begin().await?;
        let mut env = build_env(&plan);
        env.extend(
            build_secrets
                .values
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        // What the server lacks and HOSTRIX can install; the rest is the
        // server's.
        let to_install: Vec<&hostrix_dependency::RuntimeRequest> = requests
            .iter()
            .filter(|r| {
                !capabilities
                    .runtimes
                    .get(&r.runtime)
                    .is_some_and(|version| r.requirement.matches(version))
            })
            .filter(|r| installer.as_ref().is_some_and(|i| i.can_install(r).is_ok()))
            .collect();
        match (&self.toolbox.installer, native) {
            (_, false) => t.skip("the image brings its runtime"),
            (None, true) => t.skip("the runtimes of the server are used"),
            (Some(_), true) if requests.is_empty() => t.skip("no runtime needed"),
            (Some(_), true) if to_install.is_empty() => {
                t.skip("the runtimes of the server are used")
            }
            (Some(installer), true) => {
                let mut bins = Vec::new();
                for request in to_install {
                    let installed = installer
                        .install(&hostrix_dependency::InstallRequest::for_this_server(
                            request,
                        ))
                        .await?;
                    for line in installed.lines() {
                        log.line(&line);
                    }
                    bins.push(installed.bin.display().to_string());
                    if mode::runs_with(&plan, request.runtime) {
                        runtime_bins.push(installed.bin.display().to_string());
                    }
                    runtime_env.extend(installed.env);
                    versions.insert(
                        format!("runtime.{}", installed.runtime),
                        installed.version.to_string(),
                    );
                }
                for (name, value) in &runtime_env {
                    env.entry(name.clone()).or_insert_with(|| value.clone());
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
        let tag = match &reused {
            Some(old) if !native => old.artifact.clone().unwrap_or_default(),
            _ => image::tag(app, build.id),
        };
        if let Some(old) = &reused {
            let why = format!(
                "build {} was made from the same files with the same settings: its artifact is \
                 reused",
                old.id
            );
            log.line(&why);
            t.skip(why);
        } else if native {
            let steps = pipeline(
                previews::caches_of(app, &place.name),
                &plan,
                Vec::new(),
                &Toolbox {
                    fresh: t.fresh,
                    ..self.toolbox.clone()
                },
            )?;
            let report = steps
                .run(
                    StepContext {
                        build: build.id,
                        dir: project.clone(),
                        env: env.clone(),
                        writable: Vec::new(),
                        values: versions,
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
            // Whoever writes a Dockerfile would read them all with it.
            let given = match &record.repository {
                Some(_) => self.stores.apps().repository_given(&record).await?,
                None => {
                    let its = self.stores.installations().image_of(app).await?;
                    its.is_some_and(|its| its.given)
                }
            };
            let registries = self.registries.as_ref().filter(|_| given);
            if let Err(error) = image::build(
                engine.as_ref(),
                &project,
                &plan,
                &requests,
                &tag,
                &BuildAsked {
                    limits: plan.build_limits,
                    fresh: t.fresh,
                    secrets: BuildSecrets(build_secrets.values.clone()),
                    versions: (build_secrets.names.given.iter())
                        .map(|(variable, (_, version))| (variable.clone(), *version))
                        .collect(),
                    logins: registries.map(|kept| kept.logins()).unwrap_or_default(),
                },
                &log,
            )
            .await
            {
                self.stores
                    .builds()
                    .finish(build.id, Err(&error.to_string()))
                    .await?;
                return Err(error);
            }
        }
        if reused.is_none() {
            t.done();
        }

        // 8. Run the tests.
        t.begin().await?;
        match (&plan.test, native) {
            (None, _) => t.skip("no build.test in hostrix.toml"),
            (Some(_), _) if reused.is_some() => {
                t.skip("they passed on the same files with the same settings");
            }
            (Some(_), false) => t.skip("the tests run in native builds"),
            (Some(test), true) => {
                let (timeout, confiner) = self.toolbox.limits_of(&plan);
                let tests = Pipeline::new()
                    .then(CommandStep::new("tests", test.clone(), timeout).confined(confiner));
                let report = tests
                    .run(
                        StepContext {
                            build: build.id,
                            dir: project.clone(),
                            env: env.clone(),
                            writable: Vec::new(),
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

        // Kept with the build; not known, it is no reason not to deploy.
        if reused.is_none() {
            let kept = async {
                hostrix_security::watch::keep(&self.stores, app, build.id, &made_of?).await
            };
            if let Err(error) = kept.await {
                tracing::warn!(build = %build.id, %error, "what a build is made of is not kept");
            }
        }

        // 9. Store the artifact.
        t.begin().await?;
        let built = if let Some(old) = &reused {
            t.skip(format!("the artifact of build {} is kept", old.id));
            Built {
                artifact: Artifact {
                    build: old.id,
                    location: old.artifact.clone().unwrap_or_default(),
                    sha256: old.artifact_sha256.clone().unwrap_or_default(),
                    mode: selection.mode,
                    start_command: if native {
                        if plan.serve_static {
                            Some(static_server(plan.output.as_deref()))
                        } else {
                            plan.run.clone()
                        }
                    } else {
                        None
                    },
                },
            }
        } else if native {
            let packaged =
                packaged.ok_or_else(|| HostrixError::other("the build packaged nothing"))?;
            // An artifact never holds a secret: what the build was given
            // must not be found in what it made.
            let (scanned, values) = (packaged.clone(), build_secrets.values.clone());
            let written = tokio::task::spawn_blocking(move || leak::find(&scanned, &values))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??;
            if let Some((variable, file)) = written {
                let reason = format!(
                    "the build wrote the secret {variable} into its artifact ({file}): an \
                     artifact never holds a secret. Read it when the application starts \
                     instead (give it to the instances), or keep it out of the files the \
                     build makes"
                );
                self.stores.builds().finish(build.id, Err(&reason)).await?;
                return Err(HostrixError::invalid(reason));
            }
            let start_command = if plan.serve_static {
                // Plain files: served by the program of HOSTRIX, from the
                // folder the build produced (kept by that name in the
                // artifact: `dist/`, `public/`…).
                Some(static_server(plan.output.as_deref()))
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
        if reused.is_none() {
            t.done();
        }
        // The build whose artifact the release runs.
        let artifact_build = built.artifact.build;

        // 10. Verify the artifact.
        t.begin().await?;
        if native {
            let stored = self.artifacts.get(app, artifact_build).await?;
            self.artifacts.verify(&stored).await?;
        } else if let Some(engine) = &self.engine
            && !engine.has_image(&tag).await?
        {
            return Err(HostrixError::not_found("image", &tag));
        }
        let finished = self
            .stores
            .builds()
            .finish(build.id, Ok(&built.artifact))
            .await?;
        if reused.is_none() && !checkout.tree.is_empty() {
            self.stores
                .builds()
                .fingerprint(&finished, &fingerprint)
                .await?;
        }
        drop(slot);
        let made = workspace.clone();
        let _ = tokio::task::spawn_blocking(move || hostrix_core::tree::remove(&made)).await;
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
        let mut frozen = ReleaseConfig::freeze(
            &plan,
            built.artifact,
            ReleaseOrigin {
                commit: commit.to_owned(),
                branch: Some(record.branch.clone()),
                mode_decided_by: decided_by,
                mode_reasons: selection.reasons.clone(),
            },
            run_names.variables().into_iter().collect(),
        );
        for (name, value) in runtime_env {
            frozen.env.entry(name).or_insert(value);
        }
        if !runtime_bins.is_empty() {
            let rest = frozen
                .env
                .get("PATH")
                .cloned()
                .unwrap_or_else(|| hostrix_build::command::DEFAULT_PATH.to_owned());
            frozen
                .env
                .insert("PATH".into(), format!("{}:{rest}", runtime_bins.join(":")));
        }
        let destructive = migrations.said();
        frozen.migrations = Some(migrations);
        let release = self
            .stores
            .releases()
            .create(environment, artifact_build, &frozen.to_value())
            .await?;
        if !destructive.is_empty() {
            let said = format!(
                "v{} makes destructive migrations: {destructive}. The releases before it can \
                 no longer be gone back to",
                release.version
            );
            log.line(&said);
            self.alert(app, Severity::Warning, said);
        }
        log.line(&format!(
            "release v{} frozen (sha256 {})",
            release.version,
            frozen.digest()
        ));
        t.done();

        let started = match self
            .put_in_service(t, environment, &release, &frozen, Placed::New)
            .await
        {
            Ok(started) => started,
            Err(error) => {
                if !destructive.is_empty() && previous_release.is_some() {
                    self.alert(
                        app,
                        Severity::Critical,
                        format!(
                            "v{} failed, but may have made its destructive migrations: \
                             {destructive}. The release before may no longer match its database",
                            release.version
                        ),
                    );
                }
                return Err(error);
            }
        };
        let new: Vec<InstanceId> = started.iter().map(|(instance, _)| *instance).collect();

        // 18. Clean up.
        t.begin().await?;
        // What runs in every environment stays, not only in this one.
        let mut in_use = self.builds_running(app).await?;
        in_use.push(artifact_build);
        if let Some(previous) = previous_release {
            in_use.push(self.stores.releases().get(previous).await?.build);
        }
        let cleaned = self.artifacts.clean(app, &in_use).await?;
        let files = self.stores.installations().files_in_use(app).await?;
        self.sent.clean(app, &files).await?;
        // The images of the builds no release keeps go too.
        if let Some(engine) = &self.engine {
            let keep = self.images_kept(app, &in_use).await?;
            if let Err(error) = hostrix_container::clean_images(engine.as_ref(), app, &keep).await {
                tracing::warn!(%app, %error, "old images stay");
            }
        }
        if let Some(cache) = &self.toolbox.build_cache {
            let _ = cache.forget(app, &cleaned.removed);
        }
        let made = workspace.clone();
        let _ = tokio::task::spawn_blocking(move || hostrix_core::tree::remove(&made)).await;
        t.done();

        let url = format!("http://127.0.0.1:{}", started[0].1);
        Ok((release.id, new, url))
    }

    /// The folder chosen for `app` in its repository, when one was.
    async fn folder_of(&self, app: AppId) -> HostrixResult<Option<String>> {
        let decisions = self.stores.needs().decisions(app).await?;
        Ok(decisions
            .into_iter()
            .find(|decision| decision.key == hostrix_manifest::proposal::FOLDER)
            .and_then(|decision| decision.value))
    }

    /// Keeps what `needs` proposes for `app` (read from `commit`), and
    /// applies to `plan` what people decided about it.
    async fn apply_needs(
        &self,
        app: AppId,
        commit: &str,
        plan: &mut Plan,
        needs: &hostrix_detector::needs::Needs,
    ) -> HostrixResult<()> {
        use hostrix_manifest::proposal::{Decision, propose};
        let proposal = propose(plan, needs);
        let body =
            serde_json::to_string(&proposal).map_err(|e| HostrixError::other(e.to_string()))?;
        let store = self.stores.needs();
        store.propose(app, commit, &body).await?;
        let mut decisions = BTreeMap::new();
        for decision in store.decisions(app).await? {
            decisions.insert(
                decision.key.clone(),
                Decision::from_parts(&decision.choice, decision.value.as_deref())?,
            );
        }
        let applied = proposal.apply(plan, &decisions)?;
        tracing::info!(
            %app,
            applied = applied.applied.len(),
            refused = applied.refused.len(),
            pending = applied.pending.len(),
            "needs proposed"
        );
        Ok(())
    }

    /// The images of `app` kept: those of `in_use`, and those of the last
    /// releases of each of its environments (to roll back to), as many as
    /// the artifacts kept.
    async fn images_kept(
        &self,
        app: AppId,
        in_use: &[hostrix_core::id::BuildId],
    ) -> HostrixResult<Vec<String>> {
        let mut keep: Vec<String> = in_use.iter().map(|b| image::tag(app, *b)).collect();
        let last = u64::try_from(self.artifacts.retention().keep).unwrap_or(5);
        for environment in self.stores.environments().of_app(app).await? {
            for release in self
                .stores
                .releases()
                .of_environment(environment.id, last)
                .await?
            {
                keep.push(image::tag(app, release.build));
            }
        }
        Ok(keep)
    }

    /// The newest build of `app` made from `fingerprint` whose artifact is
    /// still there and sound.
    async fn reusable(
        &self,
        app: AppId,
        fingerprint: &str,
        native: bool,
    ) -> HostrixResult<Option<hostrix_database::models::Build>> {
        for old in self.stores.builds().made_from(app, fingerprint).await? {
            let sound = if native {
                match self.artifacts.get(app, old.id).await {
                    // The same as when it was built, not only as its record
                    // says now.
                    Ok(stored) => {
                        old.artifact_sha256.as_ref() == Some(&stored.sha256)
                            && self.artifacts.verify(&stored).await.is_ok()
                    }
                    Err(_) => false,
                }
            } else {
                match (&self.engine, &old.artifact) {
                    (Some(engine), Some(image)) => engine.has_image(image).await.unwrap_or(false),
                    _ => false,
                }
            };
            if sound {
                return Ok(Some(old));
            }
            tracing::info!(%app, build = %old.id, "an artifact to reuse is gone: building again");
        }
        Ok(None)
    }

    /// What the secrets of `app` give at `stage` in `environment`, by
    /// name (nothing is decrypted); nothing when the server keeps none.
    async fn secret_names(
        &self,
        app: AppId,
        environment: &str,
        stage: Stage,
    ) -> HostrixResult<Names> {
        match &self.secrets {
            Some(vault) => vault.names(app, environment, stage).await,
            None => Ok(Names::default()),
        }
    }

    /// The secrets of `app` given at `stage` in `environment`, decrypted:
    /// asked for only when they are about to be used.
    async fn secrets_given(
        &self,
        app: AppId,
        environment: &str,
        stage: Stage,
    ) -> HostrixResult<Given> {
        match &self.secrets {
            Some(vault) => vault.give(app, environment, stage).await,
            None => Ok(Given::default()),
        }
    }

    /// The web instances of `app` alive in `environment` (their release is
    /// one of it), but those of `except`.
    async fn alive_in(
        &self,
        app: AppId,
        environment: EnvironmentId,
        except: &[InstanceId],
    ) -> HostrixResult<Vec<NodeInstance>> {
        let mut found = Vec::new();
        for instance in self.node.instances_of(app) {
            if except.contains(&instance.id)
                || instance.process.is_some()
                || !is_alive(instance.status.state)
            {
                continue;
            }
            let release = self.stores.releases().get(instance.release).await?;
            if release.environment == environment {
                found.push(instance);
            }
        }
        Ok(found)
    }

    /// The environments of `app` but production that a push to `branch`
    /// deploys.
    pub async fn following(&self, app: AppId, branch: &str) -> HostrixResult<Vec<String>> {
        let mut names = Vec::new();
        for environment in self.stores.environments().of_app(app).await? {
            if environment.name == "production" {
                continue;
            }
            let settings = self.stores.environments().settings(environment.id).await?;
            if settings.auto_deploy && settings.branch.as_deref() == Some(branch) {
                names.push(environment.name);
            }
        }
        Ok(names)
    }

    /// The files `app`, that has no repository, was installed with: those of
    /// `commit`, or those it runs now.
    async fn edition_of(
        &self,
        app: &hostrix_database::models::App,
        commit: Option<&str>,
    ) -> HostrixResult<AppEdition> {
        let installations = self.stores.installations();
        let digest = match commit {
            Some(commit) => Some(commit.to_owned()),
            None => installations.of_app(app.id).await?.map(|its| its.digest),
        };
        let found = match digest {
            Some(digest) => installations.edition(app.id, &digest).await?,
            None => None,
        };
        found.ok_or_else(|| no_repository(&app.name))
    }

    /// Writes in `workspace` what the edition `edition` of `app` is: files that
    /// were sent, an image, or what was installed from the catalogue.
    async fn brought(
        &self,
        app: AppId,
        edition: AppEdition,
        workspace: PathBuf,
    ) -> HostrixResult<hostrix_contracts::model::Checkout> {
        if let Some(sha256) = sent_in(&edition.content) {
            self.sent.write(app, &sha256, &workspace).await?;
            return Ok(fetched(edition.commit, workspace));
        }
        let files = hostrix_templates::service::Edition::parse(&edition.content)?;
        match self.written_image(app, &files, &workspace).await? {
            true => Ok(fetched(edition.commit, workspace)),
            false => written(files, edition.commit, workspace).await,
        }
    }

    /// What fetches `app`: with the rights of the GitHub App when it was given
    /// its repository, otherwise as anybody does; and which it is.
    async fn fetching(&self, app: &App) -> HostrixResult<(RepositoryCache, bool)> {
        let given = self.stores.apps().repository_given(app).await?;
        let repositories = if given {
            self.repositories.clone()
        } else {
            self.repositories.as_anybody()
        };
        Ok((repositories, given))
    }

    /// Deploys the environment `environment` of `app` as a person asked:
    /// `commit`, or else the tip of the branch the environment follows.
    pub async fn deploy_requested(
        &self,
        app: AppId,
        environment: &str,
        commit: Option<&str>,
    ) -> HostrixResult<Deployed> {
        let commit = self.commit_asked(app, environment, commit).await?;
        self.deploy_to(app, environment, &commit, Trigger::Manual)
            .await
    }

    /// The same, built again even when nothing changed in its files: what it
    /// reads elsewhere may have. Asked for several times while a deployment of
    /// the application runs, one follows it: `None` for the others.
    pub async fn rebuild_requested(
        &self,
        app: AppId,
        environment: &str,
        commit: Option<&str>,
        trigger: Trigger,
    ) -> HostrixResult<Option<Deployed>> {
        let place = self.stores.environments().named(app, environment).await?;
        let Some(waits) = self.caches.again(place.id) else {
            return Ok(None);
        };
        // What is deployed meanwhile says which commit is the last.
        let turn = self.turn_of(app);
        drop(turn.lock().await);
        let commit = self.commit_asked(app, environment, commit).await?;
        self.deploy_with(app, environment, &commit, trigger, Some(waits))
            .await
            .map(Some)
    }

    /// `commit`, else the tip of the branch `environment` follows.
    async fn commit_asked(
        &self,
        app: AppId,
        environment: &str,
        commit: Option<&str>,
    ) -> HostrixResult<String> {
        Ok(match commit {
            Some(commit) => commit.to_owned(),
            None => {
                let record = self.stores.apps().get(app).await?;
                let place = self.stores.environments().named(app, environment).await?;
                let settings = self.stores.environments().settings(place.id).await?;
                let branch = settings.branch.unwrap_or_else(|| record.branch.clone());
                match &record.repository {
                    Some(repository) => {
                        let (repositories, given) = self.fetching(&record).await?;
                        repositories
                            .tip(repository, &(self.url_of)(repository), &branch)
                            .await
                            .map_err(|error| not_given(error, repository, given))?
                    }
                    None => {
                        let installations = self.stores.installations();
                        if let Some(files) = installations.files_of(app).await? {
                            files.commit
                        } else if let Some(image) = installations.image_of(app).await? {
                            self.newest_image(&image).await?
                        } else {
                            self.edition_of(&record, None).await?.commit
                        }
                    }
                }
            }
        })
    }

    /// Stops the instances of the environment `environment` of `app` (it
    /// was deleted) and forgets them; answers how many were running.
    pub async fn retire_environment(
        &self,
        app: AppId,
        environment: EnvironmentId,
    ) -> HostrixResult<usize> {
        let turn = self.turn_of(app);
        let _turn = turn.lock().await;
        let mut stopped = 0;
        for instance in self.node.instances_of(app) {
            let in_it = match self.stores.releases().get(instance.release).await {
                Ok(release) => release.environment == environment,
                Err(_) => false,
            };
            if in_it {
                if is_alive(instance.status.state) {
                    self.node.retire(instance.id, Duration::from_secs(10)).await;
                    stopped += 1;
                }
                self.node.forget(instance.id);
            }
        }
        Ok(stopped)
    }

    /// Stops the instances of `app`, deleted, routes nothing to it any more
    /// and removes what was built of it: how many were stopped.
    pub async fn retire_app(&self, app: AppId) -> HostrixResult<usize> {
        let turn = self.turn_of(app);
        let _turn = turn.lock().await;
        if let Some(proxy) = &self.proxy {
            let routes = proxy.routes().await?.into_iter();
            let remove: Vec<String> = routes.filter(|r| r.app == app).map(|r| r.domain).collect();
            if !remove.is_empty() {
                let set = Vec::new();
                proxy.apply(RouteChange { set, remove }).await?;
            }
        }
        let mut stopped = 0;
        for instance in self.node.instances_of(app) {
            if is_alive(instance.status.state) {
                self.node.retire(instance.id, Duration::from_secs(10)).await;
                stopped += 1;
            }
            self.node.forget(instance.id);
        }
        if let Some(network) = &self.network {
            network.forget(app)?;
        }
        self.forget_builds(app).await?;
        Ok(stopped)
    }

    /// Removes the artifacts and the images of `app`, deleted. Its volumes
    /// stay: they are data.
    pub(crate) async fn forget_builds(&self, app: AppId) -> HostrixResult<()> {
        self.artifacts.forget(app).await?;
        self.sent.store().forget(app).await?;
        if let Some(engine) = &self.engine {
            hostrix_container::clean_images(engine.as_ref(), app, &[]).await?;
        }
        Ok(())
    }

    /// What the instances of `release` are made with, read now.
    async fn making<'a>(
        &'a self,
        app: AppId,
        environment: EnvironmentId,
        release: &'a hostrix_database::models::Release,
        frozen: &'a ReleaseConfig,
    ) -> HostrixResult<Making<'a>> {
        // The values of now: a secret changed since the release was frozen
        // is given its new value (a rollback keeps the new credentials).
        // Decrypted here, right before the instances start, and nowhere
        // earlier.
        let place = self.stores.environments().get(environment).await?;
        let mut given = if frozen.secrets.is_empty() {
            Given::default()
        } else {
            self.secrets_given(app, &place.name, Stage::Run).await?
        };
        // The address of a database names the server: as an instance of
        // this release reaches it.
        let server = hostrix_network::server_for(frozen.mode == ExecutionMode::Container);
        for value in given.values.values_mut() {
            if value.contains(SERVER_NAME) {
                *value = value.replace(SERVER_NAME, server);
            }
        }
        if let Some(revoked) = frozen
            .secrets
            .iter()
            .find(|name| given.names.revoked.contains(*name))
        {
            return Err(HostrixError::Conflict(format!(
                "the secret {revoked} was revoked: set it again (release v{} asks for it)",
                release.version
            )));
        }
        // What tells its instances that HOSTRIX calls.
        let token = match &self.secrets {
            Some(vault) => Some(vault.call_token(app).await?),
            None => None,
        };
        let host = self.main_domain(app, environment).await?;

        Ok(Making {
            deployer: self,
            app,
            release,
            frozen,
            given,
            token: token.map(|token| token.expose().clone()),
            host,
            place: place.name,
        })
    }

    /// Steps 12 to 17: the instances of `release` started from its frozen
    /// configuration, checked, given the traffic, the previous ones drained
    /// and stopped, and the release made current. A failure stops the new
    /// instances and leaves the previous ones serving.
    async fn put_in_service(
        &self,
        t: &mut Tracker<'_>,
        environment: EnvironmentId,
        release: &hostrix_database::models::Release,
        frozen: &ReleaseConfig,
        kind: Placed,
    ) -> HostrixResult<Vec<(InstanceId, u16)>> {
        let app = t.app;
        let making = self.making(app, environment, release, frozen).await?;
        let given = &making.given;
        // What the release does not ask for is not given.
        let held = Names {
            given: given
                .names
                .given
                .iter()
                .filter(|(variable, _)| frozen.secrets.contains(*variable))
                .map(|(variable, from)| (variable.clone(), from.clone()))
                .collect(),
            revoked: Default::default(),
        };
        let secrets = &given.values;
        // The standard strategy: the old instances stop first (whatever
        // fails from here, the release before is started again).
        let strategy = self
            .stores
            .apps()
            .strategy(app)
            .await?
            .unwrap_or(frozen.strategy);
        let stopped_first = if strategy == hostrix_contracts::model::Strategy::Standard {
            let previous = self.alive_in(app, environment, &[]).await?;
            for old in &previous {
                self.node.retire(old.id, Duration::from_secs(10)).await;
            }
            previous.len()
        } else {
            0
        };

        // An instance exactly as the release describes it.
        let spec_of = |instance: InstanceId, port: u16| making.spec(instance, port);
        let policy = match &frozen.health {
            Some(health) => Policy::from(health),
            None => Policy::http_root(self.default_grace),
        };
        let mut watch = HealthWatch {
            check: policy.check,
            interval: policy.interval,
            timeout: policy.timeout,
            grace: policy.grace,
            healthy_threshold: policy.healthy_threshold,
            unhealthy_threshold: policy.unhealthy_threshold,
            dir: (frozen.mode == ExecutionMode::Native)
                .then(|| PathBuf::from(&frozen.artifact.location)),
            env: {
                let mut env = frozen.env.clone();
                env.extend(secrets.iter().map(|(k, v)| (k.clone(), v.clone())));
                env
            },
            // A function runs for whoever asks.
            asked: kind == Placed::New && frozen.stack != hostrix_contracts::model::Stack::Wasm,
        };

        // 12. Reserve a port for each instance: those that never stopped, in
        // a restart of HOSTRIX, have theirs.
        t.begin().await?;
        let count = usize::from(frozen.instances.max(1));
        let mut started: Vec<(InstanceId, u16)> = match kind {
            Placed::Known => {
                self.taken_back(app, release.id, count, &watch, spec_of)
                    .await
            }
            Placed::New => Vec::new(),
        };
        let never_stopped = !started.is_empty();
        while started.len() < count {
            let instance = InstanceId::new();
            match self.node.reserve(app, instance) {
                Ok(port) => started.push((instance, port)),
                Err(error) => {
                    for (instance, _) in &started {
                        self.node.forget(*instance);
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
                self.node.retire(instance, Duration::from_secs(5)).await;
            }
        };

        // 13. Start the instances, after the command of a new release.
        t.begin().await?;
        let mut note = None;
        if Front::of(frozen).quiet && self.web_only(environment, frozen).await.unwrap_or(true) {
            abandon(started).await;
            return Err(HostrixError::Conflict(
                "it is built, and not started: it answers nobody, and its preview, that may have \
                 the variables of production, would work in its place. `[deploy] in_previews = \
                 true` starts it"
                    .into(),
            ));
        }
        if let Some(before) = &frozen.before
            && kind == Placed::New
        {
            match self.run_before(&making, environment, before).await {
                Ok(said) => note = Some(said),
                Err(error) => {
                    abandon(started).await;
                    return Err(error);
                }
            }
        }
        let mut specs = Vec::with_capacity(started.len());
        for (instance, port) in &started {
            let begun = match spec_of(*instance, *port) {
                Ok(spec) if never_stopped => Ok(spec),
                Ok(spec) => self.node.start(&spec).await.map(|()| spec),
                Err(error) => Err(error),
            };
            match begun {
                Ok(spec) => specs.push(spec),
                Err(error) => {
                    abandon(started).await;
                    return Err(error);
                }
            }
        }
        if never_stopped {
            t.skip("they never stopped: taken back as they run");
        } else {
            t.end(StepStatus::Succeeded, note);
        }

        // 14. Check the health of every new instance.
        t.begin().await?;
        for (instance, port) in &started {
            let Err(error) = self.node.wait_healthy(*instance, *port, &watch).await else {
                continue;
            };
            // One that ran before is not kept out of service by a command that
            // its instances cannot run, or that passed when it ran beside them.
            let others: Vec<InstanceId> = started.iter().map(|(id, _)| *id).collect();
            let port_only = HealthWatch {
                check: hostrix_contracts::model::HealthCheck::Tcp,
                ..watch.clone()
            };
            if kind == Placed::Known
                && matches!(
                    watch.check,
                    hostrix_contracts::model::HealthCheck::Command { .. }
                )
                && (error.kind() == hostrix_core::ErrorKind::NotImplemented
                    || (self.alive_in(app, environment, &others).await)
                        .is_ok_and(|alive| alive.is_empty()))
                && (self.node.wait_healthy(*instance, *port, &port_only).await).is_ok()
            {
                let message = format!(
                    "v{}: its health check is a command that does not pass in its instances \
                     ({error}): only their port is checked. Give `[health]` a path, or a command \
                     that its instances have, and deploy again",
                    release.version
                );
                tracing::warn!(%app, %message);
                self.alert(app, Severity::Warning, message);
                watch = port_only;
                continue;
            }
            abandon(started).await;
            return Err(match error {
                HostrixError::Timeout(why)
                    if watch.check == hostrix_contracts::model::HealthCheck::Tcp =>
                {
                    HostrixError::Timeout(format!(
                        "{why}. It has to listen on `$PORT`; what answers nobody, a bot, says so \
                         in hostrix.toml: `[health] running = true`"
                    ))
                }
                error => error,
            });
        }
        // Blue-green: all of them checked once more, together, right before
        // the switch (the first may have been healthy long before the last).
        if strategy == hostrix_contracts::model::Strategy::BlueGreen {
            for (instance, port) in &started {
                if let Err(error) = self.node.wait_healthy(*instance, *port, &watch).await {
                    abandon(started).await;
                    return Err(error);
                }
            }
        }
        t.done();

        // 15. Route the traffic to the new instances.
        t.begin().await?;
        // A canary: a share of the traffic first, judged, then the rest here.
        if strategy == hostrix_contracts::model::Strategy::Canary
            && kind == Placed::New
            && let Some(proxy) = &self.proxy
            && let Err(error) = self
                .canary_first(proxy.as_ref(), app, environment, release, frozen, &started)
                .await
        {
            abandon(started).await;
            return Err(error);
        }
        // All that can fail comes before the switch.
        let switch = match self
            .prepare_switch(
                app,
                environment,
                release,
                strategy,
                &Front::of(frozen),
                &started,
            )
            .await
        {
            Ok(switch) => switch,
            Err(error) => {
                abandon(started).await;
                return Err(error);
            }
        };
        let mut undo = None;
        let quiet = Front::of(frozen).quiet;
        let gone = match quiet {
            true => self.routed_in(app, environment).await?,
            false => Vec::new(),
        };
        match (&self.proxy, switch.routes.is_empty() && gone.is_empty()) {
            (_, true) if quiet => t.skip("it answers nobody: no domain leads to it"),
            (None, _) => t.skip("no proxy yet: the instances answer on their local ports"),
            (Some(_), true) => t.skip("no domain for this environment"),
            (Some(proxy), false) => {
                // Every domain in one change.
                let change = RouteChange {
                    set: switch.routes,
                    remove: gone,
                };
                match proxy.apply(change).await {
                    Ok(before) => undo = Some(before),
                    Err(error) => {
                        abandon(started).await;
                        return Err(error);
                    }
                }
                self.answers_changed(proxy.as_ref(), app).await;
                t.done();
            }
        }

        // The other applications reach its production on its service port.
        if switch.production {
            self.expose(app, &started.iter().map(|(_, p)| *p).collect::<Vec<_>>())
                .await;
            self.activity.awake(app);
        }

        // 16. Stop the previous instances, once what they were answering is
        // answered (the drain period). The release is recorded as the one
        // running first: until then, the one before can take the traffic
        // back.
        let recorded = async {
            t.begin().await?;
            self.stores
                .environments()
                .set_current_release(environment, release.id)
                .await
        }
        .await;
        if let Err(error) = recorded {
            self.switch_undone(app, undo, switch.production, &switch.serving)
                .await;
            abandon(started).await;
            return Err(error);
        }
        // What the instances of this environment hold from now on: said
        // when one of these versions is revoked.
        // (Those that never stopped hold what they held.)
        if !never_stopped
            && let Some(vault) = &self.secrets
            && let Err(error) = vault.remember_given(app, &making.place, &held).await
        {
            tracing::warn!(%app, %error, "what the instances hold was not recorded");
        }
        let new: Vec<InstanceId> = started.iter().map(|(instance, _)| *instance).collect();
        // Those that died before (a crash loop): their port and their
        // supervision go.
        for dead in self
            .node
            .instances_of(app)
            .into_iter()
            .filter(|old| !new.contains(&old.id) && !is_alive(old.status.state))
        {
            // One of another environment may be about to start again, and the
            // background processes go with those of the release before.
            let release = self.stores.releases().get(dead.release).await;
            let elsewhere = release.is_ok_and(|release| release.environment != environment);
            if !elsewhere && dead.process.is_none() {
                self.node.forget(dead.id);
            }
        }
        // Those of this environment: the others keep running. Blue-green:
        // the release before stays ready to take the traffic back; what was
        // kept ready before it goes.
        self.blue_green.take(environment);
        let previous = switch.stopping;
        if !previous.is_empty() {
            tokio::time::sleep(self.drain).await;
        }
        let stopped = previous.len();
        for old in previous {
            // Stopped on purpose: not to be restarted.
            self.node.retire(old, Duration::from_secs(10)).await;
        }
        if let Some(standby) = switch.standby {
            t.skip(format!(
                "v{} ({} instances) kept ready {} min to switch back",
                standby.version,
                standby.instances.len(),
                self.blue_green.keep.as_secs() / 60
            ));
            self.blue_green.keep_ready(environment, standby);
        } else if stopped > 0 {
            t.done();
        } else if stopped_first > 0 {
            t.skip(format!(
                "{stopped_first} stopped before the new ones started (standard strategy)"
            ));
        } else {
            t.skip("nothing ran before");
        }

        // 17. Go live, the new instances watched from now on.
        t.begin().await?;
        // Its health watched, and from now on a crash is restarted rather
        // than failing the deployment.
        for spec in specs {
            self.node.keep(spec, watch.clone());
        }
        self.run_workers(&making, environment, kind).await;
        // Kept apart, they are known by their addresses, all of them.
        if switch.production && !frozen.workers.is_empty() {
            self.expose(app, &started.iter().map(|(_, p)| *p).collect::<Vec<_>>())
                .await;
        }
        t.done();

        Ok(started)
    }

    /// Whether what runs beside the web instances of `environment` is left out:
    /// in the preview of a pull request, that often has the variables of
    /// production.
    async fn web_only(
        &self,
        environment: EnvironmentId,
        frozen: &ReleaseConfig,
    ) -> HostrixResult<bool> {
        let preview = self.stores.previews().of_environment(environment).await?;
        Ok(preview.is_some() && !frozen.in_previews)
    }

    /// Runs the command of a new release, before its instances start and while
    /// those of the release before serve; what is said of it.
    async fn run_before(
        &self,
        making: &Making<'_>,
        environment: EnvironmentId,
        before: &Worker,
    ) -> HostrixResult<String> {
        let command = &before.command;
        if self.web_only(environment, making.frozen).await? {
            return Ok(format!(
                "`{command}` is not run in a preview, that may have the database of production: \
                 `[deploy] in_previews = true` runs it"
            ));
        }
        let instance = InstanceId::new();
        let port = self.node.reserve(making.app, instance)?;
        let web = making.spec(instance, port)?;
        let spec = making.frozen.as_worker(web, BEFORE_RELEASE, before);
        let within = Duration::from_secs(before.limits.timeout_secs.unwrap_or(900).into());
        let started = Instant::now();
        let ended = self.node.run_to_end(&spec, within).await;
        // Known until the next release, for its logs; its port is free.
        self.node.retire(instance, STOPS_WITHIN).await;
        ended.map_err(|error| {
            HostrixError::Conflict(format!(
                "`{command}`, that runs before the release, did not go well: {error}. What ran \
                 still runs"
            ))
        })?;
        let took = started.elapsed().as_secs();
        Ok(format!("`{command}` ran first, in {took} s"))
    }

    /// Runs `command` once with what runs in production: its files, its
    /// variables, its limits. What ends with an error, or lasts more than
    /// `within`, is an error. It runs as `instance`: its logs say so.
    pub async fn run_command(
        &self,
        app: AppId,
        instance: InstanceId,
        command: &str,
        within: Duration,
    ) -> HostrixResult<String> {
        if let Some(quarantine) = self.stores.apps().quarantined(app).await? {
            return Err(HostrixError::Conflict(format!(
                "in quarantine: {}",
                quarantine.reason
            )));
        }
        let place = self.stores.environments().production(app).await?;
        let current = place
            .current_release
            .ok_or_else(|| HostrixError::Conflict("nothing was deployed".into()))?;
        let release = self.stores.releases().get(current).await?;
        let frozen = ReleaseConfig::parse(&release.config)?;
        let making = self.making(app, place.id, &release, &frozen).await?;
        // The logs of the last ones are enough.
        let mut ended: Vec<NodeInstance> = self
            .node
            .instances_of(app)
            .into_iter()
            .filter(|one| one.process.as_deref() == Some(TASK) && !is_alive(one.status.state))
            .collect();
        ended.sort_by_key(|one| std::cmp::Reverse(one.status.since));
        for one in ended.iter().skip(TASKS_KNOWN - 1) {
            self.node.forget(one.id);
        }
        let port = self.node.reserve(app, instance)?;
        let task = Worker {
            command: command.to_owned(),
            instances: 1,
            limits: frozen.limits,
        };
        let started = Instant::now();
        let ran = match making.spec(instance, port) {
            Ok(web) => {
                let spec = frozen.as_worker(web, TASK, &task);
                self.node.run_to_end(&spec, within).await
            }
            Err(error) => Err(error),
        };
        self.node.retire(instance, STOPS_WITHIN).await;
        ran?;
        Ok(format!(
            "v{}: done in {} s",
            release.version,
            started.elapsed().as_secs()
        ))
    }

    /// The background processes of the release that has just gone live in
    /// `environment`, in place of those of the one before: a scheduler does not
    /// run twice at once. One that does not start does not undo the
    /// deployment: the web instances answer.
    async fn run_workers(&self, making: &Making<'_>, environment: EnvironmentId, kind: Placed) {
        let (app, frozen) = (making.app, making.frozen);
        let mut wanted: Vec<(&String, &Worker)> = Vec::new();
        // Not known, it is left out: a preview is not to do the work of
        // production.
        let left_out = self.web_only(environment, frozen).await.unwrap_or(true);
        for (name, worker) in frozen.workers.iter().filter(|_| !left_out) {
            wanted.extend((0..worker.instances).map(|_| (name, worker)));
        }
        let spec_of = |name: &str, worker: &Worker, instance: InstanceId, port: u16| {
            let web = making.spec(instance, port)?;
            Ok::<_, HostrixError>(frozen.as_worker(web, name, worker))
        };
        let of_release =
            |one: &Left| one.app == Some(app) && one.release == Some(making.release.id);
        // Those that never stopped, in a restart of HOSTRIX.
        let mut kept = Vec::new();
        if kind == Placed::Known {
            for one in self.node.left().iter().filter(|one| of_release(one)) {
                let at = wanted
                    .iter()
                    .position(|(name, _)| one.process.as_ref() == Some(*name));
                let (Some(at), Some(port)) = (at, one.port) else {
                    continue;
                };
                let (name, worker) = wanted[at];
                if let Ok(spec) = spec_of(name, worker, one.instance, port)
                    && let Ok(true) = self.node.take_back(&spec).await
                {
                    kept.push(spec.instance);
                    self.node.keep_process(spec);
                    wanted.remove(at);
                }
            }
            self.stop_left_of(app, of_release).await;
        }
        let before = self.node.instances_of(app).into_iter().find(|one| {
            one.release == making.release.id && one.process.as_deref() == Some(BEFORE_RELEASE)
        });
        kept.extend(before.map(|one| one.id));
        self.stop_workers(app, environment, &kept).await;
        for (name, worker) in wanted {
            let instance = InstanceId::new();
            let begun = async {
                let port = self.node.reserve(app, instance)?;
                let spec = spec_of(name, worker, instance, port)?;
                self.node.start(&spec).await?;
                Ok::<_, HostrixError>(spec)
            };
            match begun.await {
                Ok(spec) => self.node.keep_process(spec),
                Err(error) => {
                    self.node.forget(instance);
                    let message = format!(
                        "v{}: its background process {name} did not start: {error}",
                        making.release.version
                    );
                    tracing::warn!(%app, %message);
                    self.alert(app, Severity::Critical, message);
                }
            }
        }
    }

    /// Stops the background processes of `app` in `environment`, but `except`.
    async fn stop_workers(&self, app: AppId, environment: EnvironmentId, except: &[InstanceId]) {
        for one in self.node.instances_of(app) {
            // A task ends what it does, with the release it started with.
            let ends_alone = one.process.as_deref() == Some(TASK);
            if one.process.is_none() || ends_alone || except.contains(&one.id) {
                continue;
            }
            let release = self.stores.releases().get(one.release).await;
            if release.is_ok_and(|release| release.environment != environment) {
                continue;
            }
            self.node.retire(one.id, STOPS_WITHIN).await;
            self.node.forget(one.id);
        }
    }

    /// What the switch to the instances `started` needs, read before it.
    async fn prepare_switch(
        &self,
        app: AppId,
        environment: EnvironmentId,
        release: &hostrix_database::models::Release,
        strategy: hostrix_contracts::model::Strategy,
        front: &Front,
        started: &[(InstanceId, u16)],
    ) -> HostrixResult<Switch> {
        let place = self.stores.environments().get(environment).await?;
        let new: Vec<InstanceId> = started.iter().map(|(instance, _)| *instance).collect();
        let upstreams: Vec<String> = started.iter().map(|(_, port)| local(*port)).collect();
        let routes = self
            .routes_to(app, environment, &upstreams, &[], front)
            .await?;
        let previous = self.alive_in(app, environment, &new).await?;
        let before = place.current_release;
        let serving = previous
            .iter()
            .filter(|old| Some(old.release) == before)
            .map(|old| old.port)
            .collect();
        let mut switch = Switch {
            routes,
            production: place.name == "production",
            serving,
            stopping: previous.iter().map(|old| old.id).collect(),
            standby: None,
        };
        if strategy == hostrix_contracts::model::Strategy::BlueGreen
            && let Some(before) = before
            && before != release.id
        {
            let (ready, rest): (Vec<_>, Vec<_>) =
                previous.into_iter().partition(|old| old.release == before);
            if !ready.is_empty() {
                switch.stopping = rest.iter().map(|old| old.id).collect();
                switch.standby = Some(bluegreen::Standby {
                    release: before,
                    version: self.stores.releases().get(before).await?.version,
                    instances: ready.iter().map(|i| (i.id, i.port)).collect(),
                    until: self.stores.clock().now()
                        + chrono::Duration::from_std(self.blue_green.keep)
                            .unwrap_or_else(|_| chrono::Duration::minutes(30)),
                });
            }
        }
        Ok(switch)
    }

    /// Something failed right after the switch: the routes, and the service
    /// port, go back to what was `serving`, which still runs.
    async fn switch_undone(
        &self,
        app: AppId,
        undo: Option<RouteChange>,
        production: bool,
        serving: &[u16],
    ) {
        if let (Some(proxy), Some(before)) = (&self.proxy, undo)
            && let Err(error) = proxy.restore(before).await
        {
            self.alert(
                app,
                Severity::Critical,
                format!("the routes could not be put back: {error}"),
            );
        }
        if let Some(proxy) = &self.proxy {
            self.answers_changed(proxy.as_ref(), app).await;
        }
        if production && !serving.is_empty() {
            self.expose(app, serving).await;
        }
        tokio::time::sleep(self.drain).await;
    }

    /// Another release answers for `app`: what was kept of the one before is
    /// not given any more, here nor at the edges.
    async fn answers_changed(&self, proxy: &dyn Proxy, app: AppId) {
        match proxy.purge(app, &Purge::everything()).await {
            Ok(0) => {}
            Ok(answers) => {
                tracing::debug!(%app, answers, "the cache of the release before is gone")
            }
            Err(error) => self.alert(
                app,
                Severity::Warning,
                format!("answers of the release before may still be given: {error}"),
            ),
        }
    }

    /// The name by which visitors reach `environment`: one with its
    /// certificate first, then the oldest.
    async fn main_domain(
        &self,
        app: AppId,
        environment: EnvironmentId,
    ) -> HostrixResult<Option<String>> {
        let domains = self.stores.domains().served(app).await?;
        let forwards = self.stores.domains().forwards(app).await?;
        Ok(domains
            .into_iter()
            .filter(|domain| domain.environment == environment)
            .filter(|domain| !forwards.contains_key(&domain.id))
            .min_by_key(|domain| {
                let secured = domain.tls == hostrix_database::models::TlsStatus::Active;
                (!secured, domain.created_at)
            })
            .map(|domain| domain.hostname))
    }

    /// The routes of the domains of `environment` to `upstreams`. HTTPS is
    /// forced where a certificate serves it, not only where one was issued:
    /// on a server just restored, its files may be missing.
    async fn routes_to(
        &self,
        app: AppId,
        environment: EnvironmentId,
        upstreams: &[String],
        weights: &[u32],
        front: &Front,
    ) -> HostrixResult<Vec<Route>> {
        let mut routes = Vec::new();
        if front.quiet {
            return Ok(routes);
        }
        let environments = self.stores.environments();
        let production = environments.production(app).await?.id;
        let forwards = self.stores.domains().forwards(app).await?;
        let closed = environments.closed(environment).await?;
        let closed = closed.map(|closed| closed.message);
        let access = self.access_of(environment, front.access.clone()).await?;
        // Those it may serve: a domain is not taken by asking for it.
        for domain in self.stores.domains().served(app).await? {
            if domain.environment != environment {
                continue;
            }
            let mut force_https = domain.tls == hostrix_database::models::TlsStatus::Active;
            if force_https
                && let Some(proxy) = &self.proxy
                && !proxy.serves_https(&domain.hostname).await
            {
                tracing::warn!(
                    %app,
                    domain = %domain.hostname,
                    "its certificate is not there: served over HTTP until it is issued again"
                );
                force_https = false;
            }
            routes.push(Route {
                forward: forwards.get(&domain.id).cloned(),
                domain: domain.hostname,
                app,
                upstreams: upstreams.to_vec(),
                force_https,
                weights: weights.to_vec(),
                paths: Vec::new(),
                balance: front.routing.balance,
                sticky: front.routing.sticky,
                edge: front.edge.clone(),
                access: access.clone(),
                unlisted: environment != production,
                closed: closed.clone(),
            });
        }
        Ok(routes)
    }

    /// The domains of `environment` that lead somewhere now.
    async fn routed_in(
        &self,
        app: AppId,
        environment: EnvironmentId,
    ) -> HostrixResult<Vec<String>> {
        let Some(proxy) = &self.proxy else {
            return Ok(Vec::new());
        };
        let mut domains = self.stores.domains().served(app).await?;
        domains.retain(|domain| domain.environment == environment);
        let routes = proxy.routes().await?.into_iter();
        Ok(routes
            .filter(|route| domains.iter().any(|d| d.hostname == route.domain))
            .map(|route| route.domain)
            .collect())
    }

    /// The migrations of the project at `project`, those new since the
    /// release `previous` judged.
    async fn migrations_of(
        &self,
        project: &std::path::Path,
        plan: &Plan,
        commit: &str,
        previous: Option<ReleaseId>,
    ) -> HostrixResult<Migrations> {
        let before = match previous {
            Some(previous) => {
                let release = self.stores.releases().get(previous).await?;
                Some(
                    ReleaseConfig::parse(&release.config)
                        .ok()
                        .and_then(|c| c.migrations),
                )
            }
            None => None,
        };
        let declared = plan
            .migrations
            .destructive
            .then(|| format!("commit {}", commit.get(..12).unwrap_or(commit)));
        let project = project.to_path_buf();
        let paths = plan.migrations.paths.clone();
        tokio::task::spawn_blocking(move || {
            let before = match &before {
                None => Before::Nothing,
                Some(None) => Before::Unknown,
                Some(Some(known)) => Before::Known(known),
            };
            Migrations::after(
                before,
                hostrix_detector::migrations::files(&project, &paths),
                declared,
                |file| hostrix_detector::migrations::judge(&project, file),
            )
        })
        .await
        .map_err(|e| HostrixError::other(e.to_string()))
    }

    /// Takes the instances `started` through the shares of a canary, in
    /// production, when something serves already.
    async fn canary_first(
        &self,
        proxy: &dyn Proxy,
        app: AppId,
        environment: EnvironmentId,
        release: &hostrix_database::models::Release,
        frozen: &ReleaseConfig,
        started: &[(InstanceId, u16)],
    ) -> HostrixResult<()> {
        if self.stores.environments().get(environment).await?.name != "production" {
            return Ok(());
        }
        let new: Vec<InstanceId> = started.iter().map(|(id, _)| *id).collect();
        let old: Vec<String> = self
            .alive_in(app, environment, &new)
            .await?
            .iter()
            .map(|i| local(i.port))
            .collect();
        let routed = self
            .stores
            .domains()
            .served(app)
            .await?
            .iter()
            .any(|d| d.environment == environment);
        if old.is_empty() || !routed {
            return Ok(());
        }
        let canary = canary::Canary {
            app,
            environment,
            version: release.version,
            frozen,
            old,
            new: started.to_vec(),
        };
        self.canary(proxy, &canary).await
    }

    /// Scales the environment `environment` of `app` by hand: as many
    /// instances (within its bounds), as much memory or CPU each, as
    /// `scale` says; what it does not say stays. The release running is
    /// made again with these (a new version, the same build: nothing is
    /// rebuilt) and put in service as any release, the one before running
    /// until it is healthy; the next deployments keep the scale. `None`
    /// when nothing runs there yet (the scale applies at the next
    /// deployment) or nothing changes.
    pub async fn scale(
        &self,
        app: AppId,
        environment: EnvironmentId,
        scale: Scale,
    ) -> HostrixResult<Option<Deployed>> {
        let place = self.stores.environments().get(environment).await?;
        if place.app != app {
            return Err(HostrixError::not_found(
                "environment",
                environment.to_string(),
            ));
        }
        let bounds = self.stores.environments().bounds(environment).await?;
        if let Some(instances) = scale.instances
            && !(bounds.min_instances..=bounds.max_instances).contains(&i64::from(instances))
        {
            return Err(HostrixError::invalid(format!(
                "{instances} instances: {} keeps from {} to {}",
                place.name, bounds.min_instances, bounds.max_instances
            )));
        }
        let mut settings = self.stores.environments().settings(environment).await?;
        let kept = settings.clone();
        if let Some(instances) = scale.instances {
            settings.instances = Some(i64::from(instances));
        }
        if let Some(memory) = scale.memory_mib {
            settings.memory_mib = Some(i64::from(memory));
        }
        if let Some(cpu) = scale.cpu_millis {
            settings.cpu_millis = Some(i64::from(cpu));
        }
        let Some(current) = place.current_release else {
            self.stores.environments().set_settings(settings).await?;
            return Ok(None);
        };
        let running = self.stores.releases().get(current).await?;
        let before = ReleaseConfig::parse(&running.config)?;
        let mut frozen = before.clone();
        if let Some(instances) = scale.instances {
            frozen.instances = instances;
        }
        if let Some(memory) = scale.memory_mib {
            frozen.limits.memory_mib = Some(memory);
        }
        if let Some(cpu) = scale.cpu_millis {
            frozen.limits.cpu_millis = Some(cpu);
        }
        if frozen == before {
            self.stores.environments().set_settings(settings).await?;
            return Ok(None);
        }
        // The release scaled made them, not this one.
        if let Some(migrations) = &mut frozen.migrations {
            migrations.destructive.clear();
        }
        // Checked before anything runs.
        self.stores.environments().set_settings(settings).await?;
        let release = self
            .stores
            .releases()
            .create(environment, frozen.artifact.build, &frozen.to_value())
            .await?;
        tracing::info!(
            %app,
            environment = %place.name,
            version = release.version,
            changes = ?frozen.diff(&before).iter().map(|c| c.field.clone()).collect::<Vec<_>>(),
            "scaling"
        );
        match self
            .back_to(app, environment, &release, &frozen, Trigger::Manual)
            .await
        {
            Ok(deployed) => Ok(Some(deployed)),
            Err(error) => {
                // The release before runs on; so does its scale.
                self.stores.environments().set_settings(kept).await?;
                Err(error)
            }
        }
    }

    /// Refuses, before anything is built, what may run nowhere: its data
    /// may not be where this server and its backups are, or it stays on
    /// this server, in a region it does not ask for.
    async fn may_run(&self, placement: &Placement, mode: ExecutionMode) -> HostrixResult<()> {
        let regions = self
            .stores
            .resources()
            .list(&hostrix_contracts::cloud::Filter::kind(
                ResourceKind::Region,
            ))
            .await?;
        let here = match regions.iter().find(|r| r.name == LOCAL_REGION) {
            Some(region) => region.spec::<RegionSpec>()?.country,
            None => None,
        };
        if let Some(why) = placement.leaks(here.as_deref(), &self.kept_in) {
            return Err(HostrixError::Conflict(why));
        }
        for asked in &placement.regions {
            if asked != LOCAL_REGION && !regions.iter().any(|r| r.name == *asked) {
                return Err(HostrixError::invalid(format!(
                    "placement.regions: there is no region {asked}"
                )));
            }
        }
        let stays = mode == ExecutionMode::Container || !placement.nodes;
        match placement.refuses(LOCAL_REGION, here.as_deref()) {
            Some(why) if stays => Err(HostrixError::Conflict(format!(
                "it runs on this server only, and {why}"
            ))),
            _ => Ok(()),
        }
    }

    /// Goes back to an earlier release of `app` (version `to`, or the one
    /// before the current), started again from its frozen configuration,
    /// with no build: the 19 steps, those a rollback does not need marked
    /// skipped.
    ///
    /// Refused over a destructive migration: [`Deployer::force_rollback`].
    pub async fn rollback(&self, app: AppId, to: Option<i64>) -> HostrixResult<Deployed> {
        self.roll_back(app, "production", to, false).await
    }

    /// The same, even over a destructive migration: a person knows the
    /// earlier release still works with the database.
    pub async fn force_rollback(&self, app: AppId, to: Option<i64>) -> HostrixResult<Deployed> {
        self.roll_back(app, "production", to, true).await
    }

    async fn roll_back(
        &self,
        app: AppId,
        environment: &str,
        to: Option<i64>,
        force: bool,
    ) -> HostrixResult<Deployed> {
        let environment = self.stores.environments().named(app, environment).await?;
        // Kept ready by blue-green: the routes switch back, nothing starts.
        if let Some(standby) = self.blue_green.standby(environment.id)
            && to.is_none_or(|v| v == standby.version)
            && standby.instances.iter().all(|(id, _)| {
                self.node
                    .instance(*id)
                    .is_ok_and(|i| is_alive(i.status.state))
            })
        {
            // Ready is not enough: it must still match the database.
            hostrix_rollback::target(&self.stores, environment.id, Some(standby.version), force)
                .await?;
            return self.switch_back(app, environment.id, standby).await;
        }
        let (release, frozen) =
            hostrix_rollback::target(&self.stores, environment.id, to, force).await?;
        self.back_to(app, environment.id, &release, &frozen, Trigger::Rollback)
            .await
    }

    /// The current release of `app` crashes in a loop (`instance` gave up):
    /// goes back to the last release that went live, automatically. `None`
    /// when there is nothing to do: the automatic rollback is off, the
    /// instance belongs to an older release, or nothing healthy is older
    /// (then an alert says so).
    pub async fn heal(&self, app: AppId, instance: InstanceId) -> HostrixResult<Option<Deployed>> {
        if !self.auto_rollback {
            return Ok(None);
        }
        // The environment of the instance that crashes.
        let running = self.node.instance(instance)?.release;
        let of = self.stores.releases().get(running).await?.environment;
        let environment = self.stores.environments().get(of).await?;
        let Some(current) = environment.current_release else {
            return Ok(None);
        };
        if running != current {
            return Ok(None);
        }
        let failing = self.stores.releases().get(current).await?.version;
        let (release, frozen) =
            match hostrix_rollback::last_healthy(&self.stores, environment.id).await {
                Ok(found) => found,
                Err(error) => {
                    self.alert(
                        app,
                        Severity::Critical,
                        format!("v{failing} crashes in a loop and cannot be rolled back: {error}"),
                    );
                    return Ok(None);
                }
            };
        tracing::warn!(%app, from = failing, to = release.version, "crash loop: automatic rollback");
        self.alert(
            app,
            Severity::Warning,
            format!(
                "v{failing} crashes in a loop: back to v{}, the last release that went live",
                release.version
            ),
        );
        match self
            .back_to(app, environment.id, &release, &frozen, Trigger::Rollback)
            .await
        {
            Ok(deployed) => Ok(Some(deployed)),
            Err(error) => {
                self.alert(
                    app,
                    Severity::Critical,
                    format!(
                        "the automatic rollback to v{} failed: {error}",
                        release.version
                    ),
                );
                Err(error)
            }
        }
    }

    /// `app` on its service port, its connections going to `ports`.
    async fn expose(&self, app: AppId, ports: &[u16]) {
        let Some(network) = &self.network else {
            return;
        };
        let name = match self.stores.apps().get(app).await {
            Ok(record) => record.name,
            Err(_) => return,
        };
        let upstreams = ports
            .iter()
            .map(|port| std::net::SocketAddr::from(([127, 0, 0, 1], *port)))
            .collect();
        // Where applications are kept apart, a container is known by its
        // address: those of the containers of the application that run.
        if network.between() == hostrix_network::Between::Restricted
            && let Some(engine) = &self.engine
        {
            match engine
                .list(hostrix_container::LABEL_APP, &app.to_string())
                .await
            {
                Ok(containers) => network.set_addresses(
                    app,
                    containers
                        .iter()
                        .filter(|container| container.running)
                        .filter_map(|container| container.address)
                        .collect(),
                ),
                Err(error) => {
                    tracing::warn!(%app, %error, "the addresses of its containers are not known: they reach nothing of the others");
                }
            }
        }
        if let Err(error) = network.expose(app, &name, upstreams).await {
            tracing::warn!(%app, %error, "not exposed on the internal network");
        }
    }

    /// The routes of `app` follow its domains: the instances of its current
    /// release serve each domain of its production (HTTPS forced where a
    /// certificate is active), and a domain removed is no longer routed.
    /// Answers how many routes are set.
    pub async fn reroute(&self, app: AppId) -> HostrixResult<usize> {
        let Some(proxy) = &self.proxy else {
            return Ok(0);
        };
        // The domains gone first: nothing keeps them, not even an instance
        // that does not answer.
        let domains = self.stores.domains().served(app).await?;
        let remove: Vec<String> = proxy
            .routes()
            .await?
            .into_iter()
            .filter(|r| r.app == app && !domains.iter().any(|d| d.hostname == r.domain))
            .map(|r| r.domain)
            .collect();
        if !remove.is_empty() {
            proxy
                .apply(RouteChange {
                    set: Vec::new(),
                    remove,
                })
                .await?;
        }
        let mut routed = 0;
        for environment in self.stores.environments().of_app(app).await? {
            // Its canary sets the routes, and follows the domains itself.
            if self.canaries.status(environment.id).is_some() {
                continue;
            }
            let ports: Vec<u16> = self
                .node
                .instances_of(app)
                .into_iter()
                .filter(|i| {
                    i.status.state == hostrix_contracts::model::InstanceState::Running
                        && i.process.is_none()
                        && Some(i.release) == environment.current_release
                })
                .map(|i| i.port)
                .collect();
            let production = environment.name == "production";
            // Asleep, its domains lead to what will start.
            if ports.is_empty() && !(production && self.activity.asleep(app)) {
                continue;
            }
            if production {
                self.expose(app, &ports).await;
            }
            let front = match environment.current_release {
                Some(current) => self
                    .stores
                    .releases()
                    .get(current)
                    .await
                    .ok()
                    .and_then(|r| ReleaseConfig::parse(&r.config).ok())
                    .map(|c| Front::of(&c))
                    .unwrap_or_default(),
                None => Front::default(),
            };
            let upstreams: Vec<String> = ports.iter().map(|port| local(*port)).collect();
            let set = self
                .routes_to(app, environment.id, &upstreams, &[], &front)
                .await?;
            if set.is_empty() {
                continue;
            }
            routed += set.len();
            proxy
                .apply(RouteChange {
                    set,
                    remove: Vec::new(),
                })
                .await?;
        }
        Ok(routed)
    }

    /// Who enters `environment`, whose project says `said`: whoever has the
    /// password of its visitors too, when there is one.
    async fn access_of(
        &self,
        environment: EnvironmentId,
        said: AccessPolicy,
    ) -> HostrixResult<AccessPolicy> {
        let password = self.stores.environments().asked(environment).await?;
        Ok(match password {
            Some(_) if said.people.is_none() => AccessPolicy {
                people: Some(People::Members),
                public: Vec::new(),
                session_hours: Some(GUEST_HOURS),
            },
            _ => said,
        })
    }

    /// The routes of `environment` are closed for works, opened again, or ask
    /// for a password, as it was said, whatever runs behind. The previews
    /// ask for what production does.
    async fn doors_with_previews(&self, app: AppId, environment: &str) -> HostrixResult<()> {
        self.doors_of(app, environment).await?;
        if self.stores.environments().production(app).await?.name != environment {
            return Ok(());
        }
        for preview in self.stores.previews().of_app(app).await? {
            let preview = self.stores.environments().get(preview.environment).await?;
            self.doors_of(app, &preview.name).await?;
        }
        Ok(())
    }

    /// The same, of this one only.
    async fn doors_of(&self, app: AppId, environment: &str) -> HostrixResult<()> {
        let Some(proxy) = &self.proxy else {
            return Ok(());
        };
        let place = self.stores.environments().named(app, environment).await?;
        let closed = self.stores.environments().closed(place.id).await?;
        let access = match place.current_release {
            Some(release) => {
                let release = self.stores.releases().get(release).await?;
                let said = ReleaseConfig::parse(&release.config)?.access;
                Some(self.access_of(place.id, said).await?)
            }
            None => None,
        };
        let doors = Doors {
            closed: closed.map(|closed| closed.message),
            access,
        };
        let domains = self.stores.domains().served(app).await?;
        let theirs = domains.into_iter().filter(|d| d.environment == place.id);
        let names: Vec<String> = theirs.map(|domain| domain.hostname).collect();
        proxy.doors(&names, doors).await?;
        // The edges gave what they kept.
        self.answers_changed(proxy.as_ref(), app).await;
        Ok(())
    }

    fn alert(&self, app: AppId, severity: Severity, message: String) {
        self.publish(app, EventKind::Alert { severity, message });
    }

    /// Starts `release` again in place of the current one: a rollback.
    /// Blue-green: the traffic back to the release kept ready.
    async fn switch_back(
        &self,
        app: AppId,
        environment: EnvironmentId,
        standby: bluegreen::Standby,
    ) -> HostrixResult<Deployed> {
        let release = self.stores.releases().get(standby.release).await?;
        let frozen = ReleaseConfig::parse(&release.config)?;
        let deployment = self
            .stores
            .deployments()
            .create(environment, &frozen.commit, Trigger::Rollback, None)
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
            quiet: false,
            fresh: false,
            waits: None,
        };
        let result = self
            .switch_back_steps(&mut tracker, environment, &release, standby.clone())
            .await;
        // Not switched: it stays ready, until its time. Never the release
        // that serves (someone else switched back to it): it would stop.
        if result.is_err()
            && self.blue_green.standby(environment).is_none()
            && self
                .stores
                .environments()
                .get(environment)
                .await
                .is_ok_and(|e| e.current_release != Some(standby.release))
        {
            self.blue_green.keep_ready(environment, standby);
        }
        self.conclude(tracker, result).await
    }

    async fn switch_back_steps(
        &self,
        t: &mut Tracker<'_>,
        environment: EnvironmentId,
        release: &hostrix_database::models::Release,
        standby: bluegreen::Standby,
    ) -> HostrixResult<(ReleaseId, Vec<InstanceId>, String)> {
        let app = t.app;
        // 1. Wait for its turn.
        t.begin().await?;
        let turn = self.turn_of(app);
        let _turn = turn.lock().await;
        t.done();
        // Taken: from now on, it is no longer kept ready but serving.
        if self.blue_green.take(environment).as_ref() != Some(&standby) {
            return Err(HostrixError::Conflict(format!(
                "v{} is no longer kept ready",
                standby.version
            )));
        }
        // 2 to 13: nothing to build nor start.
        for _ in 2..=13 {
            t.begin().await?;
            t.skip(format!("v{} kept ready: it runs already", release.version));
        }
        // 14. Still healthy, all of them.
        t.begin().await?;
        for (id, _) in &standby.instances {
            let alive = self
                .node
                .instance(*id)
                .is_ok_and(|i| is_alive(i.status.state));
            if !alive {
                return Err(HostrixError::Conflict(format!(
                    "an instance of v{} kept ready stopped: roll back again to start it anew",
                    release.version
                )));
            }
        }
        t.done();
        // 15. The routes back, every domain in one change. All that can fail
        // comes before.
        t.begin().await?;
        let ids: Vec<InstanceId> = standby.instances.iter().map(|(id, _)| *id).collect();
        let ports: Vec<u16> = standby.instances.iter().map(|(_, p)| *p).collect();
        let upstreams: Vec<String> = ports.iter().map(|port| local(*port)).collect();
        let front = ReleaseConfig::parse(&release.config)
            .map(|c| Front::of(&c))
            .unwrap_or_default();
        let set = self
            .routes_to(app, environment, &upstreams, &[], &front)
            .await?;
        let production = self.stores.environments().get(environment).await?.name == "production";
        let left = self.alive_in(app, environment, &ids).await?;
        let mut undo = None;
        match (&self.proxy, set.is_empty()) {
            (Some(proxy), false) => {
                let change = RouteChange {
                    set,
                    remove: Vec::new(),
                };
                undo = Some(proxy.apply(change).await?);
                self.answers_changed(proxy.as_ref(), app).await;
                t.done();
            }
            _ => t.skip("no route to switch"),
        }
        if production {
            self.expose(app, &ports).await;
        }
        // 16. The release left stops, once drained, and once the other is
        // recorded as the one running.
        let recorded = async {
            t.begin().await?;
            self.stores
                .environments()
                .set_current_release(environment, release.id)
                .await
        }
        .await;
        if let Err(error) = recorded {
            let serving: Vec<u16> = left.iter().map(|i| i.port).collect();
            self.switch_undone(app, undo, production, &serving).await;
            return Err(error);
        }
        tokio::time::sleep(self.drain).await;
        for old in left {
            self.node.retire(old.id, Duration::from_secs(10)).await;
        }
        t.done();
        // 17. Live again.
        t.begin().await?;
        if let Ok(frozen) = ReleaseConfig::parse(&release.config) {
            match self.making(app, environment, release, &frozen).await {
                Ok(making) => self.run_workers(&making, environment, Placed::New).await,
                Err(error) => {
                    tracing::warn!(%app, %error, "its background processes are not started");
                }
            }
        }
        t.done();
        // 18.
        t.begin().await?;
        t.skip("nothing was built");
        Ok((release.id, ids, format!("http://127.0.0.1:{}", ports[0])))
    }

    /// Stops what blue-green kept ready past its time; how many instances.
    pub async fn expire_standby(&self) -> usize {
        let mut stopped = 0;
        for standby in self.blue_green.expired(self.stores.clock().now()) {
            for (id, _) in standby.instances {
                self.node.retire(id, Duration::from_secs(10)).await;
                stopped += 1;
            }
        }
        stopped
    }

    async fn back_to(
        &self,
        app: AppId,
        environment: EnvironmentId,
        release: &hostrix_database::models::Release,
        frozen: &ReleaseConfig,
        trigger: Trigger,
    ) -> HostrixResult<Deployed> {
        let deployment = self
            .stores
            .deployments()
            .create(environment, &frozen.commit, trigger, None)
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
            quiet: false,
            fresh: false,
            waits: None,
        };
        let result = self
            .go_back(&mut tracker, environment, release, frozen)
            .await;
        let outcome = self.conclude(tracker, result).await;
        if outcome.is_err() {
            self.recover_after_failure(app, environment).await;
        }
        outcome
    }

    /// Whether what `frozen` runs is still on this server: its artifact, or
    /// its image.
    async fn still_built(&self, app: AppId, frozen: &ReleaseConfig) -> bool {
        match frozen.mode {
            ExecutionMode::Native => {
                // The runtimes it was built with must be here too.
                let runtimes = self.toolbox.installer.as_ref().map(|i| i.root());
                let installed = frozen.env.get("PATH").is_none_or(|path| {
                    path.split(':')
                        .map(std::path::Path::new)
                        .filter(|dir| runtimes.is_some_and(|root| dir.starts_with(root)))
                        .all(std::path::Path::is_dir)
                });
                installed && self.artifacts.get(app, frozen.artifact.build).await.is_ok()
            }
            ExecutionMode::Container => match &self.engine {
                Some(engine) => engine
                    .has_image(&frozen.artifact.location)
                    .await
                    .unwrap_or(true),
                None => true,
            },
        }
    }

    /// Starts the current release of `app` again, as it was frozen, when
    /// none of its instances runs (after a restart of the server): the
    /// steps of a rollback, triggered by the recovery. `None` when there is
    /// nothing to do: no release yet, or instances already alive.
    /// On a new server, where what was built is gone, the commit of the
    /// release is built again and deployed.
    /// Every environment of `app` is restored; the answer is that of
    /// production.
    pub async fn restore(&self, app: AppId) -> HostrixResult<Option<Deployed>> {
        let mut production = None;
        let environments = self.stores.environments().of_app(app).await?;
        // What the run before left running (services outlive hostrixd): what is
        // no longer current goes first, the rest is taken back.
        self.stop_left_of(app, |one| {
            !environments
                .iter()
                .any(|place| place.current_release == one.release)
        })
        .await;
        for environment in environments {
            let name = environment.name.clone();
            let outcome = self.restore_in(app, environment).await;
            if name == "production" {
                production = Some(outcome);
            } else if let Err(error) = outcome {
                tracing::warn!(%app, environment = %name, %error, "not restored");
            }
        }
        // Nothing tracks them: one in quarantine, or that could not start.
        self.stop_left_of(app, |_| true).await;
        production.unwrap_or(Ok(None))
    }

    /// Stops what the run before left of `app`, where `going` says so, or whose
    /// release is not known.
    async fn stop_left_of(&self, app: AppId, going: impl Fn(&Left) -> bool) {
        let left: Vec<InstanceId> = (self.node.left().iter())
            .filter(|one| one.app == Some(app) && (one.release.is_none() || going(one)))
            .map(|one| one.instance)
            .collect();
        if !left.is_empty() {
            let stopped = self.node.stop_left(&left).await;
            tracing::info!(%app, stopped, "what the run before left running, not taken back");
        }
    }

    /// Takes back the instances of `release` that never stopped, `count` of
    /// them and healthy; none when one is missing: they start again together,
    /// what they hold the same.
    async fn taken_back(
        &self,
        app: AppId,
        release: ReleaseId,
        count: usize,
        watch: &HealthWatch,
        spec: impl Fn(InstanceId, u16) -> HostrixResult<InstanceSpec>,
    ) -> Vec<(InstanceId, u16)> {
        let of_release = |found: Option<ReleaseId>| found == Some(release);
        let left: Vec<(InstanceId, u16)> = (self.node.left().iter())
            .filter(|one| one.app == Some(app) && of_release(one.release))
            .filter(|one| one.process.is_none())
            .filter_map(|one| Some((one.instance, one.port?)))
            .collect();
        // A command that cannot run in them says nothing against them.
        let watch = HealthWatch {
            check: match &watch.check {
                HealthCheck::Command { .. } => HealthCheck::Tcp,
                other => other.clone(),
            },
            grace: watch.grace.min(TAKEN_BACK_WITHIN),
            ..watch.clone()
        };
        let mut taken = Vec::new();
        for (instance, port) in left {
            if taken.len() == count {
                break;
            }
            let back = match spec(instance, port) {
                Ok(spec) => self.node.take_back(&spec).await,
                Err(error) => Err(error),
            };
            match back {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    tracing::warn!(%app, %instance, %error, "not taken back");
                    continue;
                }
            }
            match self.node.wait_healthy(instance, port, &watch).await {
                Ok(()) => taken.push((instance, port)),
                Err(error) => {
                    tracing::warn!(%app, %instance, %error, "still there, and not healthy");
                    self.node.retire(instance, Duration::from_secs(10)).await;
                }
            }
        }
        if taken.len() < count {
            for (instance, _) in taken.drain(..) {
                self.node.retire(instance, Duration::from_secs(10)).await;
            }
        }
        self.stop_left_of(app, |one| one.process.is_none() && of_release(one.release))
            .await;
        taken
    }

    async fn restore_in(
        &self,
        app: AppId,
        environment: hostrix_database::models::Environment,
    ) -> HostrixResult<Option<Deployed>> {
        let Some(current) = environment.current_release else {
            return Ok(None);
        };
        if !self.alive_in(app, environment.id, &[]).await?.is_empty() {
            return Ok(None);
        }
        // Left stopped until a person looks at it.
        if environment.name == "production"
            && let Some(quarantine) = self.stores.apps().quarantined(app).await?
        {
            tracing::warn!(%app, reason = %quarantine.reason, "in quarantine: not started");
            return Ok(None);
        }
        let release = self.stores.releases().get(current).await?;
        let frozen = ReleaseConfig::parse(&release.config).map_err(|error| {
            HostrixError::Conflict(format!(
                "v{} was made before configurations were frozen: deploy it again ({error})",
                release.version
            ))
        })?;
        // On a new server (a backup restored), what was built is not there:
        // the same commit is built again, then deployed.
        if !self.still_built(app, &frozen).await {
            tracing::info!(
                app = %app,
                version = release.version,
                commit = %frozen.commit,
                "what was built is gone (a new server?): built again from its commit"
            );
            return self
                .deploy_to(app, &environment.name, &frozen.commit, Trigger::Recovery)
                .await
                .map(Some);
        }
        let deployment = self
            .stores
            .deployments()
            .create(environment.id, &frozen.commit, Trigger::Recovery, None)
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
            quiet: false,
            fresh: false,
            waits: None,
        };
        let result = self
            .go_back(&mut tracker, environment.id, &release, &frozen)
            .await;
        self.conclude(tracker, result).await.map(Some)
    }

    async fn go_back(
        &self,
        t: &mut Tracker<'_>,
        environment: EnvironmentId,
        release: &hostrix_database::models::Release,
        frozen: &ReleaseConfig,
    ) -> HostrixResult<(ReleaseId, Vec<InstanceId>, String)> {
        let app = t.app;
        // 1. Wait for its turn.
        t.begin().await?;
        let turn = self.turn_of(app);
        let _turn = turn.lock().await;
        t.done();

        // 2 to 9: nothing to fetch, analyze or build.
        for _ in 2..=9 {
            t.begin().await?;
            t.skip(format!(
                "v{} starts again: nothing to build",
                release.version
            ));
        }

        // 10. Verify the artifact: still there, still the same.
        t.begin().await?;
        self.may_run(&frozen.placement, frozen.mode).await?;
        match frozen.mode {
            ExecutionMode::Native => {
                let stored = self
                    .artifacts
                    .get(app, frozen.artifact.build)
                    .await
                    .map_err(|_| {
                        HostrixError::Conflict(format!(
                            "the artifact of v{} was cleaned up: it cannot be started again",
                            release.version
                        ))
                    })?;
                let written = self.artifacts.verify_to_run(&stored).await?;
                if let Some(first) = written.first() {
                    tracing::info!(
                        %app, files = written.len(), first = %first.display(),
                        "it wrote in its own folder since it was built"
                    );
                }
            }
            ExecutionMode::Container => {
                let engine = self.engine.as_ref().ok_or_else(|| {
                    HostrixError::Unavailable(
                        "no container engine is configured on this server".into(),
                    )
                })?;
                if !engine.has_image(&frozen.artifact.location).await? {
                    return Err(HostrixError::Conflict(format!(
                        "the image of v{} is gone: it cannot be started again",
                        release.version
                    )));
                }
            }
        }
        t.done();

        // 11. The release exists: frozen when it was made.
        t.begin().await?;
        t.skip(format!(
            "v{} runs again as it was frozen (sha256 {})",
            release.version,
            frozen.digest()
        ));

        // 12 to 17.
        let started = self
            .put_in_service(t, environment, release, frozen, Placed::Known)
            .await?;

        // 18. Clean up: nothing was made.
        t.begin().await?;
        t.skip("nothing was built");

        let new = started.iter().map(|(instance, _)| *instance).collect();
        Ok((
            release.id,
            new,
            format!("http://127.0.0.1:{}", started[0].1),
        ))
    }

    /// Deploys again, in the mode now set for `app`, the commit running in
    /// production; `None` when nothing runs yet (the mode applies at the
    /// next deployment). The change is checked first
    /// ([`hostrix_release::switch`]) and the server backed up (its
    /// [`Safeguard`]); the previous release keeps running until the new one
    /// is healthy; if the switch is refused or fails, the application gets
    /// back `previous`, its mode before. Nothing is migrated: the data stays
    /// where it is.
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
        let commit = self.stores.releases().commit(&release).await?;
        let back = |error: HostrixError| async move {
            let mut record = self.stores.apps().get(app).await?;
            record.mode = previous;
            self.stores.apps().update(record).await?;
            Err::<Option<Deployed>, HostrixError>(error)
        };
        // Checked before anything changes, the data saved first.
        if let Ok(current) = ReleaseConfig::parse(&release.config) {
            let to = self.stores.apps().get(app).await?.mode;
            let checked = hostrix_release::switch::check(
                &current,
                to,
                hostrix_release::switch::Server {
                    engine: Some(self.engine.is_some()),
                    backups: Some(self.safeguard.is_some()),
                },
            );
            if !checked.allowed() {
                return back(HostrixError::Conflict(format!(
                    "the runtime cannot change: {}",
                    checked.blocking.join("; ")
                )))
                .await;
            }
            for warning in &checked.warnings {
                tracing::warn!(%app, "{warning}");
            }
            if let Some(safeguard) = &self.safeguard {
                let why = format!("before changing the runtime of {app}");
                match safeguard.save(&why).await {
                    Ok(name) => tracing::info!(%app, backup = %name, "backed up before the switch"),
                    Err(error) => {
                        return back(HostrixError::Unavailable(format!(
                            "the backup before the switch failed, nothing changed: {error}"
                        )))
                        .await;
                    }
                }
            }
        }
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

    /// Deploys every push the webhook marks as to deploy, and does what
    /// people ask (a switch of mode, a scale, a rollback…): for each
    /// application one at a time, in order.
    pub fn follow(self, bus: &Arc<EventBus>) -> tokio::task::JoinHandle<()> {
        let mut subscription = bus.every(
            Filter::all()
                .kind("git_pushed")
                .kind("mode_switch_requested")
                .kind("rollback_requested")
                .kind("restart_requested")
                .kind("scale_requested")
                .kind("crash_loop")
                .kind("domain_changed")
                .kind("site_changed")
                .kind("app_deleted")
                .kind("deploy_requested")
                .kind("environment_deleted")
                .kind("pull_request_changed"),
        );
        tokio::spawn(async move {
            let mut queues = Queues::default();
            while let Some(event) = subscription.next().await {
                if let (Some(app), EventKind::AppDeleted) = (event.app, &event.kind) {
                    let deployer = self.clone();
                    queues.push(app, async move {
                        // Its data goes with it: only what is really deleted.
                        if deployer.stores.apps().get(app).await.is_ok() {
                            tracing::error!(%app, "said deleted, and still there: nothing is taken away");
                            return;
                        }
                        deployer.forget_caches(app.into());
                        match deployer.retire_app(app).await {
                            Ok(stopped) => tracing::info!(%app, stopped, "application deleted"),
                            Err(error) => {
                                tracing::warn!(%app, %error, "a deleted application is not all gone");
                            }
                        }
                    });
                    continue;
                }
                if let (Some(app), EventKind::EnvironmentDeleted { environment, name }) =
                    (event.app, &event.kind)
                {
                    let deployer = self.clone();
                    let (environment, name) = (*environment, name.clone());
                    queues.push(app, async move {
                        match deployer.retire_environment(app, environment).await {
                            Ok(stopped) => {
                                tracing::info!(%app, %name, stopped, "environment deleted");
                            }
                            Err(error) => {
                                tracing::warn!(%app, %name, %error, "its instances run on");
                            }
                        }
                        if let Err(error) = deployer.reroute(app).await {
                            tracing::warn!(%app, %error, "the routes did not follow the environments");
                        }
                    });
                    continue;
                }
                if let (
                    Some(app),
                    EventKind::PullRequestChanged {
                        number,
                        action,
                        head_branch,
                        head_commit,
                        from_fork,
                        ..
                    },
                ) = (event.app, &event.kind)
                {
                    if !self.previews.enabled {
                        continue;
                    }
                    let deployer = self.clone();
                    let (number, head_branch, head_commit) =
                        (*number, head_branch.clone(), head_commit.clone());
                    match previews::outcome(action, *from_fork) {
                        previews::PullRequestOutcome::Deploy => {
                            tokio::spawn(async move {
                                if let Err(error) = deployer
                                    .preview(app, number, &head_branch, &head_commit)
                                    .await
                                {
                                    tracing::warn!(%app, number, %error, "the preview failed");
                                }
                            });
                        }
                        previews::PullRequestOutcome::Close => {
                            queues.push(app, async move {
                                if let Err(error) = deployer.close_preview(app, number).await {
                                    tracing::warn!(%app, number, %error, "the preview stays");
                                }
                            });
                        }
                        previews::PullRequestOutcome::Ignore => {
                            if *from_fork {
                                tracing::info!(%app, number, "a fork's pull request: no preview");
                            }
                        }
                    }
                    continue;
                }
                if let (
                    Some(app),
                    EventKind::DeployRequested {
                        environment,
                        commit,
                        rebuild,
                        hook,
                    },
                ) = (event.app, &event.kind)
                {
                    let deployer = self.clone();
                    let (environment, commit) = (environment.clone(), commit.clone());
                    let (rebuild, trigger) = (
                        *rebuild,
                        match hook {
                            true => Trigger::Hook,
                            false => Trigger::Manual,
                        },
                    );
                    tokio::spawn(async move {
                        let (place, commit) = (environment.as_str(), commit.as_deref());
                        let done = match rebuild {
                            true => deployer
                                .rebuild_requested(app, place, commit, trigger)
                                .await
                                .map(drop),
                            false => deployer
                                .deploy_requested(app, place, commit)
                                .await
                                .map(drop),
                        };
                        if let Err(error) = done {
                            tracing::warn!(%app, %environment, %error, "the deployment failed");
                        }
                    });
                    continue;
                }
                if let (Some(app), EventKind::DomainChanged { .. }) = (event.app, &event.kind) {
                    if let Err(error) = self.reroute(app).await {
                        tracing::warn!(%app, %error, "the routes did not follow the domains");
                    }
                    continue;
                }
                if let (Some(app), EventKind::SiteChanged { environment, .. }) =
                    (event.app, &event.kind)
                {
                    let deployer = self.clone();
                    let environment = environment.clone();
                    tokio::spawn(async move {
                        // Now, and once more when nothing is being put online:
                        // the routes of what was may have been written before.
                        for again in [false, true] {
                            let turn = deployer.turn_of(app);
                            let _turn = match again {
                                true => Some(turn.lock().await),
                                false => None,
                            };
                            if let Err(error) =
                                deployer.doors_with_previews(app, &environment).await
                            {
                                tracing::warn!(%app, %environment, %error, "its door did not change");
                            }
                        }
                    });
                    continue;
                }
                if let (Some(app), EventKind::CrashLoop { instance, .. }) = (event.app, &event.kind)
                {
                    // Not in the way of the next events.
                    let deployer = self.clone();
                    let instance = *instance;
                    tokio::spawn(async move {
                        if let Err(error) = deployer.heal(app, instance).await {
                            tracing::warn!(%app, %error, "the automatic rollback failed");
                        }
                    });
                    continue;
                }
                if let (
                    Some(app),
                    EventKind::ScaleRequested {
                        environment,
                        instances,
                        memory_mib,
                        cpu_millis,
                    },
                ) = (event.app, &event.kind)
                {
                    let scale = Scale {
                        instances: *instances,
                        memory_mib: *memory_mib,
                        cpu_millis: *cpu_millis,
                    };
                    let deployer = self.clone();
                    let environment = environment.clone();
                    queues.push(app, async move {
                        let scaled = match deployer
                            .stores
                            .environments()
                            .named(app, &environment)
                            .await
                        {
                            Ok(place) => deployer.scale(app, place.id, scale).await,
                            Err(error) => Err(error),
                        };
                        match scaled {
                            Ok(_) => tracing::info!(%app, %environment, "scaled"),
                            Err(error) => {
                                tracing::warn!(%app, %environment, %error, "the scale failed");
                            }
                        }
                    });
                    continue;
                }
                if let (Some(app), EventKind::RestartRequested { environment }) =
                    (event.app, &event.kind)
                {
                    let (deployer, name) = (self.clone(), environment.clone());
                    queues.push(app, async move {
                        if let Err(error) = deployer.restart_environment(app, &name).await {
                            tracing::warn!(%app, environment = %name, %error, "the restart failed");
                        }
                    });
                    continue;
                }
                if let (
                    Some(app),
                    EventKind::RollbackRequested {
                        to_version,
                        force,
                        environment,
                    },
                ) = (event.app, &event.kind)
                {
                    // During a canary, going back is sending it back: the
                    // release before still serves.
                    let place = self.stores.environments().named(app, environment).await;
                    let sent_back = match place {
                        Ok(place) => self.canaries.decide(place.id, false),
                        Err(_) => false,
                    };
                    if sent_back && to_version.is_none() {
                        continue;
                    }
                    let (deployer, name) = (self.clone(), environment.clone());
                    let (to_version, force) = (*to_version, *force);
                    queues.push(app, async move {
                        if let Err(error) = deployer.roll_back(app, &name, to_version, force).await
                        {
                            tracing::warn!(%app, environment = %name, %error, "the rollback failed");
                        }
                    });
                    continue;
                }
                if let (Some(app), EventKind::ModeSwitchRequested { previous, .. }) =
                    (event.app, &event.kind)
                {
                    let deployer = self.clone();
                    let previous = *previous;
                    queues.push(app, async move {
                        if let Err(error) = deployer.redeploy_after_switch(app, previous).await {
                            tracing::warn!(%app, %error, "the switch of mode failed");
                        }
                    });
                    continue;
                }
                let (
                    Some(app),
                    EventKind::GitPushed {
                        commit,
                        deploy,
                        branch,
                        ..
                    },
                ) = (event.app, &event.kind)
                else {
                    continue;
                };
                // The other environments that follow this branch.
                if let Some(branch) = branch {
                    match self.following(app, branch).await {
                        Ok(names) => {
                            for name in names {
                                let deployer = self.clone();
                                let commit = commit.clone();
                                let branch = branch.clone();
                                tokio::spawn(async move {
                                    if deployer.leaves(app, &name, Some(&branch), &commit).await {
                                        return;
                                    }
                                    if let Err(error) =
                                        deployer.deploy_to(app, &name, &commit, Trigger::Push).await
                                    {
                                        tracing::warn!(%app, environment = %name, %error, "the deployment failed");
                                    }
                                });
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%app, %error, "the environments were not read")
                        }
                    }
                }
                if *deploy {
                    let deployer = self.clone();
                    let (commit, branch) = (commit.clone(), branch.clone());
                    queues.push(app, async move {
                        let branch = branch.as_deref();
                        if deployer.leaves(app, "production", branch, &commit).await {
                            return;
                        }
                        if let Err(error) = deployer.deploy(app, &commit, Trigger::Push).await {
                            tracing::warn!(%app, %error, "the deployment failed");
                        }
                    });
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
