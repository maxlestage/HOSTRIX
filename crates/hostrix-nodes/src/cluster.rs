//! The instances of the deployments, on the nodes of the cluster.
//!
//! [`ClusterRuntime`] is a runtime like any other: the deployment engine,
//! the supervisor, the monitoring and the logs of hostrixd use it without
//! knowing where an instance runs. It hands the instances to the runtime of
//! this server, but those of an application that asks for the nodes
//! (`[placement] nodes = true` in its `hostrix.toml`):
//!
//! - **placed** in the regions and the countries it asks for, apart from its
//!   other instances as it asks, on the node that runs the fewest instances of the
//!   application, then has the most memory left, among those that have its
//!   labels and room; on this server when none can, or when a node fails to
//!   start it: an application runs rather than waits, but never in a region
//!   or a country it does not ask for;
//! - **sent**: its artifact, once per node ([`Registry::send_artifact`]);
//!   the folders of this server are written as [`ARTIFACTS`] and
//!   [`RUNTIMES`], which the node replaces by its own;
//! - **reached** through a port of this server, on its loopback: each
//!   connection there goes through a stream the node opens
//!   ([`Registry::connect`]). The proxy, the routes and the ports of the
//!   instances stay what they are on one server;
//! - **checked** by its node, which says each change;
//! - **moved** when it crashes, or when its node is lost: the supervisor of
//!   hostrixd starts it again, and it is placed again. A node that comes
//!   back with an instance that runs elsewhere is told to stop it;
//! - **written here**: what it writes goes at the end of the file of its
//!   logs on this server.
//!
//! A container needs its image, which is on this server only: containers
//! stay here.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use hostrix_agent_protocol::{ARTIFACTS, Command, Outcome, RUNTIMES};
use hostrix_artifacts::ArtifactStore;
use hostrix_contracts::cloud::LOCAL_REGION;
use hostrix_contracts::model::{
    ExecutionMode, InstanceSpec, InstanceState, InstanceStatus, Placement,
};
use hostrix_contracts::node::HealthWatch;
use hostrix_contracts::ports::{CommandCheck, Left, LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use tokio::net::TcpListener;
use tokio::time::Instant;

use crate::Registry;
use crate::agent::AbortOnDrop;
use crate::placement::{Around, Candidate, Request, unfit};
use crate::streams::done;

/// How long a node has to do what takes no time.
const SOON: Duration = Duration::from_secs(10);

/// How long a node has to start an instance: it may install its runtime.
const START_WITHIN: Duration = Duration::from_secs(600);

/// How long the nodes have to connect after a start of hostrixd, before
/// what is for them starts here.
const SETTLE: Duration = Duration::from_secs(15);

/// How long the memory given to an instance is counted by itself: its node
/// says what it has free every ten seconds.
const MEASURED_AFTER: Duration = Duration::from_secs(20);

/// Between two rounds: what the instances wrote, what is to stop.
const ROUND: Duration = Duration::from_secs(1);

/// The most parts of the logs of an instance read in one round.
const PARTS_PER_ROUND: usize = 16;

/// An instance on a node.
struct Remote {
    node: String,
    app: AppId,
    memory_mib: u64,
    /// Its port on the node.
    port: u16,
    /// Its port on this server.
    here: u16,
    /// Since when the node runs it; what the node said before does not
    /// count. `None`: it starts.
    started: Option<Instant>,
    /// When it was placed.
    placed: Instant,
    since: hostrix_core::clock::Timestamp,
    /// What the node is still to be told to keep.
    keep: Option<(InstanceSpec, HealthWatch)>,
    /// How far its logs were read.
    read: u64,
    /// Its port on this server.
    relay: Option<tokio::task::JoinHandle<()>>,
}

/// The instances that left their nodes, the last ones only: what these say of
/// them may come later.
#[derive(Debug, Default)]
struct Departed(std::collections::VecDeque<(InstanceId, (String, AppId))>);

impl Departed {
    const MOST: usize = 4096;

    fn one_more(&mut self, instance: InstanceId, was: (String, AppId)) {
        if self.0.len() == Self::MOST {
            self.0.pop_front();
        }
        self.0.push_back((instance, was));
    }

    fn of(&self, instance: InstanceId) -> Option<(String, AppId)> {
        let found = self.0.iter().rev().find(|(id, _)| *id == instance);
        found.map(|(_, was)| was.clone())
    }
}

/// Where the parts of a release are on this server.
#[derive(Debug, Clone)]
pub struct Sources {
    /// The artifacts.
    pub artifacts: ArtifactStore,
    /// The folder of the runtimes.
    pub runtimes: PathBuf,
    /// The logs of the instances (`<instance>.log`).
    pub logs: PathBuf,
    /// Where the bundles are made.
    pub scratch: PathBuf,
}

/// The runtime of the native instances, on this server and on the nodes.
#[derive(Clone)]
pub struct ClusterRuntime {
    here: Arc<dyn Runtime>,
    registry: Registry,
    sources: Sources,
    remotes: Arc<Mutex<HashMap<InstanceId, Remote>>>,
    /// Those that left it: their nodes may still say what they did.
    gone: Arc<Mutex<Departed>>,
    /// One artifact at a time to one node.
    sending: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    opened: Instant,
}

impl std::fmt::Debug for ClusterRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterRuntime")
            .field("on_nodes", &self.lock().len())
            .field("sources", &self.sources)
            .finish_non_exhaustive()
    }
}

/// `path` with the folder `root` written as `name`.
fn there(path: &str, root: &Path, name: &str) -> Option<String> {
    let rest = Path::new(path).strip_prefix(root).ok()?;
    Some(format!("{name}/{}", rest.to_str()?))
}

/// The node of `candidates` for one more instance: the fewest of its
/// application, then the most memory left; `given` says of a node how many
/// of the application it runs, and the memory given but not measured yet.
fn choose(
    candidates: &[Candidate],
    request: &Request,
    given: &HashMap<String, (usize, u64)>,
) -> Result<String, Vec<String>> {
    let mut reasons = Vec::new();
    let mut around = Around::default();
    for node in candidates {
        around.add(node, given.get(&node.name).map_or(0, |(of_app, _)| *of_app));
    }
    let mut best: Option<([usize; 3], usize, Reverse<u64>, &str)> = None;
    for node in candidates {
        let (of_app, memory) = given.get(&node.name).copied().unwrap_or_default();
        let mut left = node.capacity;
        left.memory_mib = left.memory_mib.saturating_sub(memory);
        if let Some(why) = unfit(node, &left, request) {
            reasons.push(why);
            continue;
        }
        let rank = (
            around.rank(node, &request.placement),
            of_app,
            Reverse(left.memory_mib),
            node.name.as_str(),
        );
        if best.is_none_or(|b| rank < b) {
            best = Some(rank);
        }
    }
    best.map(|(_, _, _, name)| name.to_owned()).ok_or(reasons)
}

impl ClusterRuntime {
    /// The instances on this server with `here`, those of the nodes with
    /// `registry`; what they run is in `sources`.
    pub fn new(here: Arc<dyn Runtime>, registry: Registry, sources: Sources) -> Self {
        let remotes: Arc<Mutex<HashMap<InstanceId, Remote>>> = Arc::default();
        let known = Arc::clone(&remotes);
        let gone: Arc<Mutex<Departed>> = Arc::default();
        let departed = Arc::clone(&gone);
        registry.places(Box::new(move |instance| {
            let known = known.lock().unwrap_or_else(PoisonError::into_inner);
            let here = known.get(&instance).map(|r| (r.node.clone(), r.app));
            drop(known);
            here.or_else(|| {
                let departed = departed.lock().unwrap_or_else(PoisonError::into_inner);
                departed.of(instance)
            })
        }));
        ClusterRuntime {
            here,
            registry,
            sources,
            remotes,
            gone,
            sending: Arc::default(),
            opened: Instant::now(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<InstanceId, Remote>> {
        self.remotes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The node `instance` runs on; `None`: this server.
    pub fn node_of(&self, instance: InstanceId) -> Option<String> {
        self.lock().get(&instance).map(|r| r.node.clone())
    }

    /// The instances of `node` reached here through one of `ports`.
    pub(crate) fn behind(&self, node: &str, ports: &BTreeSet<u16>) -> Vec<InstanceId> {
        let mut found: Vec<InstanceId> = self
            .lock()
            .iter()
            .filter(|(_, r)| r.node == node && r.started.is_some() && ports.contains(&r.here))
            .map(|(instance, _)| *instance)
            .collect();
        found.sort();
        found
    }

    fn now(&self) -> hostrix_core::clock::Timestamp {
        self.registry.clock.now()
    }

    /// Asks `command` of `node`; what it failed for is an error.
    async fn ask(&self, node: &str, command: Command, within: Duration) -> HostrixResult<Outcome> {
        self.unless_gone(node, async {
            done(self.registry.command(node, command, within).await?)
        })
        .await
    }

    /// Does `what` with `node`, given up as soon as the node is gone: its
    /// connection may stay open long after it stopped answering.
    async fn unless_gone<T>(
        &self,
        node: &str,
        what: impl Future<Output = HostrixResult<T>>,
    ) -> HostrixResult<T> {
        let gone = async {
            while !self.registry.gone(node) {
                tokio::time::sleep(ROUND).await;
            }
        };
        tokio::select! {
            done = what => done,
            () = gone => Err(HostrixError::Unavailable(format!("{node} no longer answers"))),
        }
    }

    /// Waits, right after a start of hostrixd, for the nodes that ran
    /// before it stopped.
    async fn settled(&self) -> HostrixResult<()> {
        while self.opened.elapsed() < SETTLE {
            let missing = self.registry.candidates().await?.iter().any(|n| {
                n.state == "online" && n.held.is_none() && !self.registry.connected(&n.name)
            });
            if !missing {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }

    /// Starts `spec` on a node; `None` when none can take it and it may run
    /// on this server.
    async fn start_there(&self, spec: &InstanceSpec) -> HostrixResult<Option<InstanceStatus>> {
        self.settled().await?;
        let country = self.registry.country_of(LOCAL_REGION).await?;
        let not_here = spec.placement.refuses(LOCAL_REGION, country.as_deref());
        let request = Request {
            instances: 1,
            memory_mib: spec.limits.memory_mib.unwrap_or(0).into(),
            cpu_millis: spec.limits.cpu_millis.unwrap_or(0).into(),
            constraints: spec.placement.labels.clone(),
            placement: spec.placement.clone(),
            ..Request::default()
        };
        let mut failed: BTreeSet<String> = BTreeSet::new();
        loop {
            let candidates: Vec<Candidate> = self
                .registry
                .candidates()
                .await?
                .into_iter()
                .filter(|n| {
                    !failed.contains(&n.name)
                        && self.registry.takes_instances(&n.name)
                        && !self.registry.gone(&n.name)
                })
                .collect();
            // Chosen and counted at once: two instances started together do
            // not see the same room.
            let node = {
                let mut remotes = self.lock();
                let mut given: HashMap<String, (usize, u64)> = HashMap::new();
                for remote in remotes.values() {
                    let (of_app, memory) = given.entry(remote.node.clone()).or_default();
                    *of_app += usize::from(remote.app == spec.app);
                    if remote.placed.elapsed() < MEASURED_AFTER {
                        *memory += remote.memory_mib;
                    }
                }
                let node = match choose(&candidates, &request, &given) {
                    Ok(node) => node,
                    Err(reasons) => {
                        if let Some(why) = &not_here {
                            let mut reasons = reasons;
                            reasons.push(format!("this server: {why}"));
                            return Err(HostrixError::Unavailable(format!(
                                "nowhere it may run: {}",
                                reasons.join("; ")
                            )));
                        }
                        tracing::warn!(
                            app = %spec.app,
                            instance = %spec.instance,
                            reasons = reasons.join("; "),
                            "no node takes it: it runs on this server"
                        );
                        return Ok(None);
                    }
                };
                remotes.insert(
                    spec.instance,
                    Remote {
                        node: node.clone(),
                        app: spec.app,
                        memory_mib: request.memory_mib.max(64),
                        port: 0,
                        here: spec.port,
                        started: None,
                        placed: Instant::now(),
                        since: self.now(),
                        keep: None,
                        read: 0,
                        relay: None,
                    },
                );
                node
            };
            match self.start_on(&node, spec).await {
                Ok(status) => {
                    tracing::info!(app = %spec.app, instance = %spec.instance, node, "started on a node");
                    return Ok(Some(status));
                }
                Err(error) => {
                    tracing::warn!(app = %spec.app, instance = %spec.instance, node, %error, "not started on this node");
                    self.leave(spec.instance, Duration::from_secs(1)).await;
                    failed.insert(node);
                }
            }
        }
    }

    async fn start_on(&self, node: &str, spec: &InstanceSpec) -> HostrixResult<InstanceStatus> {
        // First the port here: without it, nothing would reach it.
        let listener = TcpListener::bind(("127.0.0.1", spec.port)).await?;
        let artifact = self
            .sources
            .artifacts
            .get(spec.app, spec.artifact.build)
            .await?;
        let one = Arc::clone(
            self.sending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(node.to_owned())
                .or_default(),
        );
        {
            let _one = one.lock().await;
            let sending = self.registry.send_artifact(
                node,
                &self.sources.artifacts,
                &artifact,
                &self.sources.scratch,
            );
            self.unless_gone(node, sending).await?;
        }
        let reserve = Command::Reserve {
            app: spec.app,
            instance: spec.instance,
        };
        let Outcome::Port { port } = self.ask(node, reserve, SOON).await? else {
            return Err(HostrixError::Unavailable(format!("{node} gave no port")));
        };
        let start = Command::Start {
            spec: Box::new(self.spec_there(spec, port)),
        };
        self.ask(node, start, START_WITHIN).await?;
        let relay = tokio::spawn(relay(
            listener,
            self.registry.clone(),
            node.to_owned(),
            spec.instance,
        ));
        let since = self.now();
        if let Some(remote) = self.lock().get_mut(&spec.instance) {
            remote.port = port;
            remote.started = Some(Instant::now());
            remote.since = since;
            remote.relay = Some(relay);
        }
        Ok(InstanceStatus {
            instance: spec.instance,
            state: InstanceState::Starting,
            handle: Some(format!("node:{node}")),
            since,
            restarts: 0,
        })
    }

    /// `spec` for a node: its port there, the folders of this server named.
    fn spec_there(&self, spec: &InstanceSpec, port: u16) -> InstanceSpec {
        let mut spec = spec.clone();
        spec.port = port;
        // Where it runs is decided: an older node need not understand why.
        spec.placement = Placement::default();
        if let Some(named) = there(
            &spec.artifact.location,
            self.sources.artifacts.root(),
            ARTIFACTS,
        ) {
            spec.artifact.location = named;
        }
        self.path_there(&mut spec.env);
        spec
    }

    fn watch_there(&self, watch: &HealthWatch) -> HealthWatch {
        let mut watch = watch.clone();
        if let Some(named) = watch
            .dir
            .as_deref()
            .and_then(Path::to_str)
            .and_then(|dir| there(dir, self.sources.artifacts.root(), ARTIFACTS))
        {
            watch.dir = Some(named.into());
        }
        self.path_there(&mut watch.env);
        watch
    }

    fn path_there(&self, env: &mut std::collections::BTreeMap<String, String>) {
        if let Some(path) = env.get_mut("PATH") {
            let parts: Vec<String> = path
                .split(':')
                .map(|part| {
                    there(part, &self.sources.runtimes, RUNTIMES).unwrap_or_else(|| part.to_owned())
                })
                .collect();
            *path = parts.join(":");
        }
    }

    /// Stops `instance` on its node, if it runs on one: its last lines
    /// read, its port here free again.
    async fn leave(&self, instance: InstanceId, grace: Duration) -> bool {
        let Some(node) = self.node_of(instance) else {
            return false;
        };
        if self.registry.connected(&node) && !self.registry.gone(&node) {
            let retire = Command::Retire { instance, grace };
            match self.ask(&node, retire, grace + SOON).await {
                Ok(_) => while self.read_logs(instance, true).await {},
                Err(error) => {
                    // Told again when it is heard: it runs nothing unknown.
                    tracing::warn!(%instance, node, %error, "not stopped on its node yet");
                }
            }
        }
        let left = self.lock().remove(&instance);
        if let Some(left) = &left {
            let mut gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
            gone.one_more(instance, (left.node.clone(), left.app));
        }
        let relay = left.and_then(|r| r.relay);
        if let Some(relay) = relay {
            relay.abort();
            // Its port is free once it is over.
            let _ = relay.await;
        }
        true
    }

    /// Reads the next lines of `instance`; whether there may be more.
    async fn read_logs(&self, instance: InstanceId, last: bool) -> bool {
        let Some((node, offset)) = self.lock().get(&instance).map(|r| (r.node.clone(), r.read))
        else {
            return false;
        };
        let command = Command::Logs {
            instance,
            offset,
            last,
        };
        let outcome = async {
            // Every node is asked this each second, and answers at once.
            let asked = self.ask(&node, command, SOON);
            let said = self.registry.expecting(&node, asked).await?;
            let Outcome::Logs { data, next } = said else {
                return Ok(false);
            };
            if data.is_empty() {
                // Its file starts again from nothing.
                if let Some(remote) = self.lock().get_mut(&instance).filter(|_| next < offset) {
                    remote.read = next;
                }
                return Ok(false);
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|e| HostrixError::invalid(format!("its logs do not read: {e}")))?;
            {
                // Read by one at a time: what another read is not written
                // twice.
                let mut remotes = self.lock();
                let Some(remote) = remotes
                    .get_mut(&instance)
                    .filter(|r| r.node == node && r.read == offset)
                else {
                    return Ok(true);
                };
                std::fs::create_dir_all(&self.sources.logs)?;
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.sources.logs.join(format!("{instance}.log")))?;
                std::io::Write::write_all(&mut file, &bytes)?;
                remote.read = next;
            }
            HostrixResult::Ok(true)
        };
        outcome.await.unwrap_or_else(|error: HostrixError| {
            tracing::debug!(%instance, node, %error, "its logs were not read");
            false
        })
    }

    /// One round with `node`: what it is to stop, to keep, and what its
    /// instances wrote.
    async fn round(&self, node: &str) {
        // An instance unknown here, or that runs elsewhere: left from before
        // a start of hostrixd, or from when the node was lost.
        let (runs, _) = self
            .registry
            .inventory_of(node)
            .unwrap_or_else(|| (Vec::new(), self.opened));
        let left: Vec<InstanceId> = {
            let remotes = self.lock();
            runs.iter()
                .filter(|i| i.status.state.is_alive() && i.status.state != InstanceState::Stopping)
                .map(|i| i.id)
                .filter(|id| remotes.get(id).is_none_or(|r| r.node != node))
                .collect()
        };
        for instance in left {
            let retire = Command::Retire {
                instance,
                grace: SOON,
            };
            let forget = Command::Logs {
                instance,
                offset: u64::MAX,
                last: true,
            };
            if self.ask(node, retire, SOON * 2).await.is_ok() {
                tracing::info!(%instance, node, "left on the node: stopped");
                let _ = self.ask(node, forget, SOON).await;
            }
        }
        let mine: Vec<(InstanceId, Option<(InstanceSpec, HealthWatch)>)> = self
            .lock()
            .iter()
            .filter(|(_, r)| r.node == node && r.started.is_some())
            .map(|(id, r)| (*id, r.keep.clone()))
            .collect();
        for (instance, keep) in mine {
            if let Some((spec, watch)) = keep {
                let command = Command::Keep {
                    spec: Box::new(spec),
                    watch,
                    restart: false,
                };
                if self.ask(node, command, SOON).await.is_ok()
                    && let Some(remote) = self.lock().get_mut(&instance)
                {
                    remote.keep = None;
                }
            }
            // The rest at the next round: one that writes without end does
            // not keep the others waiting.
            for _ in 0..PARTS_PER_ROUND {
                if !self.read_logs(instance, false).await {
                    break;
                }
            }
        }
    }

    /// Follows the nodes until `stop` turns true.
    pub async fn follow(self, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(ROUND);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // One round at a time with each node: a slow one holds no other.
        let mut rounds: HashMap<String, AbortOnDrop> = HashMap::new();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.wait_for(|s| *s) => break,
            }
            for node in self.registry.connected_nodes() {
                if !self.registry.takes_instances(&node)
                    || rounds.get(&node).is_some_and(|r| !r.0.is_finished())
                {
                    continue;
                }
                let runtime = self.clone();
                let name = node.clone();
                let round = tokio::spawn(async move { runtime.round(&name).await });
                rounds.insert(node, AbortOnDrop(round));
            }
        }
    }
}

/// Carries each connection of `listener` to `instance`, on `node`, until it
/// is stopped; its connections end with it, and when the node is silent: the
/// proxy then asks another instance.
pub(crate) async fn relay(
    listener: TcpListener,
    registry: Registry,
    node: String,
    instance: InstanceId,
) {
    let mut carried = tokio::task::JoinSet::new();
    let mut silent = registry.silent();
    loop {
        tokio::select! {
            Ok(()) = silent.changed() => {
                if silent.borrow_and_update().contains(&node) {
                    carried.abort_all();
                }
            }
            accepted = listener.accept() => {
                let Ok((mut client, _)) = accepted else {
                    // Out of files for a moment, most often.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                if silent.borrow().contains(&node) {
                    continue;
                }
                let _ = client.set_nodelay(true);
                let (registry, node) = (registry.clone(), node.clone());
                carried.spawn(async move {
                    match registry.connect(&node, instance).await {
                        Ok(mut stream) => {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut stream).await;
                        }
                        // Closed at once: the proxy tries another instance.
                        Err(error) => {
                            tracing::debug!(%instance, node, %error, "a connection was not carried");
                        }
                    }
                });
            }
            Some(_) = carried.join_next(), if !carried.is_empty() => {}
        }
    }
}

#[async_trait]
impl Runtime for ClusterRuntime {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
    ) -> HostrixResult<InstanceStatus> {
        // Started again: it leaves the node it crashed on, or lost.
        self.leave(spec.instance, Duration::from_secs(1)).await;
        if spec.placement.nodes
            && spec.artifact.mode == ExecutionMode::Native
            && let Some(status) = self.start_there(spec).await?
        {
            return Ok(status);
        }
        self.here.start(spec, logs).await
    }

    // Those of the nodes are checked there ([`Command::WaitHealthy`]).
    async fn command_check(&self, instance: InstanceId, command: &str) -> CommandCheck {
        self.here.command_check(instance, command).await
    }

    async fn stop(&self, instance: InstanceId, grace_secs: u32) -> HostrixResult<InstanceStatus> {
        if self
            .leave(instance, Duration::from_secs(grace_secs.into()))
            .await
        {
            return Ok(InstanceStatus {
                instance,
                state: InstanceState::Stopped,
                handle: None,
                since: self.now(),
                restarts: 0,
            });
        }
        self.here.stop(instance, grace_secs).await
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        let known = self
            .lock()
            .get(&instance)
            .map(|r| (r.node.clone(), r.started, r.since));
        let Some((node, started, since)) = known else {
            return self.here.status(instance).await;
        };
        let state = if self.registry.gone(&node) {
            InstanceState::Crashed
        } else {
            match (started, self.registry.inventory_of(&node)) {
                (Some(started), Some((runs, said))) if said >= started => runs
                    .iter()
                    .find(|i| i.id == instance)
                    .map_or(InstanceState::Crashed, |i| match i.status.state {
                        // Nobody here asked it.
                        InstanceState::Stopped => InstanceState::Crashed,
                        state => state,
                    }),
                // Not said yet since it started.
                _ => InstanceState::Starting,
            }
        };
        Ok(InstanceStatus {
            instance,
            state,
            handle: Some(format!("node:{node}")),
            since: if state == InstanceState::Crashed {
                self.now()
            } else {
                since
            },
            restarts: 0,
        })
    }

    // The nodes say theirs in their inventory.
    async fn left(&self) -> HostrixResult<Vec<Left>> {
        self.here.left().await
    }

    async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<Option<InstanceStatus>> {
        self.here.take_back(spec).await
    }

    fn elsewhere(&self, instance: InstanceId) -> bool {
        self.lock().contains_key(&instance)
    }

    fn machine(&self, instance: InstanceId) -> Option<String> {
        self.node_of(instance)
    }

    async fn wait_healthy(&self, instance: InstanceId, watch: &HealthWatch) -> HostrixResult<()> {
        let (node, port) = self
            .lock()
            .get(&instance)
            .map(|r| (r.node.clone(), r.port))
            .ok_or_else(|| HostrixError::not_found("instance", instance))?;
        let command = Command::WaitHealthy {
            instance,
            port,
            watch: self.watch_there(watch),
        };
        self.ask(&node, command, watch.grace + watch.timeout + SOON)
            .await
            .map(drop)
    }

    fn keep(&self, spec: &InstanceSpec, watch: &HealthWatch) {
        let watch = self.watch_there(watch);
        let mut remotes = self.lock();
        if let Some(remote) = remotes.get_mut(&spec.instance) {
            remote.keep = Some((self.spec_there(spec, remote.port), watch));
        }
    }

    fn usage(&self, instance: InstanceId) -> Option<(f64, u64)> {
        self.registry.usage_of(&self.node_of(instance)?, instance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_instances_gone_are_remembered() {
        let mut gone = Departed::default();
        let app = AppId::new();
        let first = InstanceId::new();
        gone.one_more(first, ("paris-1".into(), app));
        assert_eq!(gone.of(first), Some(("paris-1".into(), app)));
        for _ in 0..Departed::MOST {
            gone.one_more(InstanceId::new(), ("lyon-1".into(), app));
        }
        assert_eq!((gone.of(first), gone.0.len()), (None, Departed::MOST));
    }

    use hostrix_agent_protocol::Capacity;

    fn node(name: &str, memory_mib: u64, zone: &str) -> Candidate {
        Candidate {
            name: name.into(),
            state: "online".into(),
            held: None,
            labels: [("zone".to_owned(), zone.to_owned())].into(),
            country: None,
            capacity: Capacity {
                cpu_millis: 1000,
                memory_mib,
                disk_mib: 1000,
                ports: 10,
            },
        }
    }

    #[test]
    fn an_application_spreads_then_goes_where_there_is_room() {
        let nodes = [
            node("a", 4000, "x"),
            node("b", 2000, "x"),
            node("c", 9000, "y"),
        ];
        let mut request = Request {
            memory_mib: 500,
            constraints: [("zone".to_owned(), "x".to_owned())].into(),
            ..Request::default()
        };
        let mut given = HashMap::new();
        assert_eq!(choose(&nodes, &request, &given).unwrap(), "a");
        // The next one of the same application, on the other.
        given.insert("a".to_owned(), (1, 500));
        assert_eq!(choose(&nodes, &request, &given).unwrap(), "b");
        // Another application: memory given but not measured yet counts.
        given.insert("a".to_owned(), (0, 3000));
        assert_eq!(choose(&nodes, &request, &given).unwrap(), "b");
        // No room, or no such label: why, for each.
        request.memory_mib = 5000;
        let reasons = choose(&nodes, &request, &given).unwrap_err();
        assert_eq!(reasons.len(), 3, "{reasons:?}");
    }

    #[test]
    fn the_folders_of_this_server_are_named() {
        let root = Path::new("/var/lib/hostrix/artifacts");
        assert_eq!(
            there("/var/lib/hostrix/artifacts/x/y/files", root, ARTIFACTS).unwrap(),
            "{artifacts}/x/y/files"
        );
        assert_eq!(there("/usr/bin", root, ARTIFACTS), None);
        assert_eq!(
            there("/var/lib/hostrix/artifacts2/x", root, ARTIFACTS),
            None
        );
    }
}
