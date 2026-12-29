//! # Hostrix hostrix-runtime
//!
//! The common layer for running instances, whatever runs them.
//!
//! - [`Instances`] starts, stops and follows the instances of every
//!   application, handing each to the runtime of its mode (a native
//!   process or a container, both behind the [`Runtime`] port of the core);
//! - every change of state goes through [`transition`], which refuses the
//!   impossible ones (a stopped instance does not become healthy), and is
//!   published as an `instance_changed` event;
//! - [`MemoryRuntime`] is a runtime that only pretends: for tests, and for
//!   the simulated platform until the server is there.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::function::HOST_VARIABLE;
use hostrix_contracts::model::{ExecutionMode, InstanceSpec, InstanceState, InstanceStatus};
use hostrix_contracts::node::HealthWatch;
use hostrix_contracts::ports::{CommandCheck, Left, LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::{AppId, InstanceId, ReleaseId};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Whether an instance may go from `from` to `to`.
pub fn transition(from: InstanceState, to: InstanceState) -> bool {
    use InstanceState::{Crashed, Running, Starting, Stopped, Stopping, Unhealthy};
    from == to
        || matches!(
            (from, to),
            (Starting, Running | Unhealthy | Stopping | Crashed)
                | (Running, Unhealthy | Stopping | Crashed)
                | (Unhealthy, Running | Stopping | Crashed)
                | (Stopping, Stopped | Crashed)
                // A restart.
                | (Stopped | Crashed, Starting)
        )
}

/// Whether an instance in `state` holds its port and its process.
pub fn is_alive(state: InstanceState) -> bool {
    state.is_alive()
}

/// An instance, as the platform knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    /// The instance.
    pub id: InstanceId,
    /// Its application.
    pub app: AppId,
    /// The release it runs.
    pub release: ReleaseId,
    /// How it runs.
    pub mode: ExecutionMode,
    /// The port it listens on.
    pub port: u16,
    /// The background process it is; `None` for a web instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// What its runtime says.
    pub status: InstanceStatus,
}

struct Tracked {
    instance: Instance,
    tx: watch::Sender<InstanceState>,
}

/// The instances of every application, and the runtimes that run them.
#[derive(Clone)]
pub struct Instances {
    native: Arc<dyn Runtime>,
    container: Option<Arc<dyn Runtime>>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    tracked: Arc<Mutex<HashMap<InstanceId, Tracked>>>,
    functions: Option<PathBuf>,
}

impl std::fmt::Debug for Instances {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instances")
            .field("instances", &self.lock().len())
            .field("containers", &self.container.is_some())
            .finish()
    }
}

impl Instances {
    /// Runs native instances with `native`.
    pub fn new(
        native: Arc<dyn Runtime>,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Instances {
            native,
            container: None,
            events,
            clock,
            tracked: Arc::default(),
            functions: None,
        }
    }

    /// The same, hosting functions with `program`: this one, that runs as
    /// their host when it is asked to.
    pub fn with_functions(mut self, program: impl Into<PathBuf>) -> Self {
        self.functions = Some(program.into());
        self
    }

    /// The same, running containers with `container`.
    pub fn with_containers(mut self, container: Arc<dyn Runtime>) -> Self {
        self.container = Some(container);
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<InstanceId, Tracked>> {
        self.tracked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn runtime(&self, mode: ExecutionMode) -> HostrixResult<&Arc<dyn Runtime>> {
        match mode {
            ExecutionMode::Native => Ok(&self.native),
            ExecutionMode::Container => self.container.as_ref().ok_or_else(|| {
                HostrixError::Unavailable("no container runtime on this server".into())
            }),
        }
    }

    /// Records `status` for `id` (when the change is possible) and
    /// publishes it.
    fn record(&self, id: InstanceId, mut status: InstanceStatus) -> HostrixResult<Instance> {
        let mut tracked = self.lock();
        let entry = tracked
            .get_mut(&id)
            .ok_or_else(|| HostrixError::not_found("instance", id))?;
        let from = entry.instance.status.state;
        if !transition(from, status.state) {
            return Err(HostrixError::Conflict(format!(
                "the instance {id} cannot go from {from:?} to {:?}",
                status.state
            )));
        }
        if status.restarts < entry.instance.status.restarts {
            status.restarts = entry.instance.status.restarts;
        }
        let changed = from != status.state;
        entry.instance.status = status;
        entry.tx.send_replace(entry.instance.status.state);
        let instance = entry.instance.clone();
        drop(tracked);
        if changed {
            self.events.publish(Event::new(
                self.clock.as_ref(),
                Some(instance.app),
                EventKind::InstanceChanged {
                    instance: id,
                    state: instance.status.state,
                },
            ));
        }
        Ok(instance)
    }

    /// `spec` with the host of its function, when it is one: a program of this
    /// machine, only it knows where.
    fn hosted<'a>(&self, spec: &'a InstanceSpec) -> Cow<'a, InstanceSpec> {
        match (&self.functions, &spec.artifact.start_command) {
            (Some(program), Some(command)) if command.contains(HOST_VARIABLE) => {
                let mut spec = spec.clone();
                spec.env
                    .insert(HOST_VARIABLE.to_owned(), program.display().to_string());
                Cow::Owned(spec)
            }
            _ => Cow::Borrowed(spec),
        }
    }

    /// The instances a previous run of HOSTRIX left running
    /// ([`Runtime::left`]), those tracked apart; and why some may be missing.
    pub async fn left(&self) -> (Vec<Left>, HostrixResult<()>) {
        let (mut left, mut all) = (Vec::new(), Ok(()));
        for runtime in std::iter::once(&self.native).chain(&self.container) {
            match runtime.left().await {
                Ok(found) => left.extend(found),
                Err(error) => all = Err(error),
            }
        }
        left.retain(|one| self.get(one.instance).is_err());
        (left, all)
    }

    /// Tracks again the instance of `spec`, left running, as one that starts:
    /// its health is still to be checked. `false` when it cannot
    /// ([`Runtime::take_back`]).
    pub async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        let runtime = self.runtime(spec.artifact.mode)?;
        let Some(status) = runtime.take_back(&self.hosted(spec)).await? else {
            return Ok(false);
        };
        let instance = Instance {
            id: spec.instance,
            app: spec.app,
            release: spec.release,
            mode: spec.artifact.mode,
            port: spec.port,
            process: spec.process().map(str::to_owned),
            status: InstanceStatus {
                state: InstanceState::Starting,
                ..status
            },
        };
        {
            let mut tracked = self.lock();
            let taken = tracked.contains_key(&spec.instance)
                || tracked
                    .values()
                    .any(|t| t.instance.port == spec.port && is_alive(t.instance.status.state));
            if taken {
                return Ok(false);
            }
            let (tx, _) = watch::channel(InstanceState::Starting);
            tracked.insert(spec.instance, Tracked { instance, tx });
        }
        self.events.publish(Event::new(
            self.clock.as_ref(),
            Some(spec.app),
            EventKind::InstanceChanged {
                instance: spec.instance,
                state: InstanceState::Starting,
            },
        ));
        Ok(true)
    }

    /// Stops one of [`Instances::left`], that nothing tracks.
    pub async fn stop_left(&self, left: &Left, grace: Duration) -> HostrixResult<()> {
        let grace = u32::try_from(grace.as_secs()).unwrap_or(u32::MAX);
        self.runtime(left.mode)?.stop(left.instance, grace).await?;
        Ok(())
    }

    /// Starts the instance of `spec`.
    pub async fn start(&self, spec: &InstanceSpec, logs: &dyn LogSink) -> HostrixResult<Instance> {
        let mode = spec.artifact.mode;
        let runtime = Arc::clone(self.runtime(mode)?);
        {
            let mut tracked = self.lock();
            if let Some(existing) = tracked.get(&spec.instance)
                && is_alive(existing.instance.status.state)
            {
                return Err(HostrixError::Conflict(format!(
                    "the instance {} is already running",
                    spec.instance
                )));
            }
            if let Some(other) = tracked.values().find(|t| {
                t.instance.port == spec.port
                    && t.instance.id != spec.instance
                    && is_alive(t.instance.status.state)
            }) {
                return Err(HostrixError::Conflict(format!(
                    "the port {} is taken by the instance {}",
                    spec.port, other.instance.id
                )));
            }
            let restarts = tracked
                .get(&spec.instance)
                .map_or(0, |t| t.instance.status.restarts + 1);
            let status = InstanceStatus {
                instance: spec.instance,
                state: InstanceState::Starting,
                handle: None,
                since: self.clock.now(),
                restarts,
            };
            let instance = Instance {
                id: spec.instance,
                app: spec.app,
                release: spec.release,
                mode,
                port: spec.port,
                process: spec.process().map(str::to_owned),
                status,
            };
            let (tx, _) = watch::channel(InstanceState::Starting);
            tracked.insert(spec.instance, Tracked { instance, tx });
        }
        self.events.publish(Event::new(
            self.clock.as_ref(),
            Some(spec.app),
            EventKind::InstanceChanged {
                instance: spec.instance,
                state: InstanceState::Starting,
            },
        ));
        match runtime.start(&self.hosted(spec), logs).await {
            Ok(status) => self.record(spec.instance, status),
            Err(error) => {
                let crashed = InstanceStatus {
                    instance: spec.instance,
                    state: InstanceState::Crashed,
                    handle: None,
                    since: self.clock.now(),
                    restarts: 0,
                };
                let _ = self.record(spec.instance, crashed);
                Err(error)
            }
        }
    }

    /// Starts the command of `spec` and waits for its end; whether it ended
    /// without an error, `None` when it still ran after `within`. It is known,
    /// ended, until it is forgotten: its logs are read meanwhile.
    pub async fn run_to_end(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
        within: Duration,
    ) -> HostrixResult<Option<bool>> {
        let runtime = Arc::clone(self.runtime(spec.artifact.mode)?);
        let id = spec.instance;
        let ended = async {
            self.start(spec, logs).await?;
            loop {
                match runtime.status(id).await?.state {
                    InstanceState::Stopped => return Ok(true),
                    InstanceState::Crashed => return Ok(false),
                    _ => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        };
        let ended = tokio::time::timeout(within, ended).await;
        // Its container is there until it is stopped, even at its end: what it
        // said last is read first.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let stopped = self.stop(id, Duration::from_secs(10)).await;
        match ended {
            Ok(ended) => ended.map(Some),
            Err(_) => stopped.map(|_| None),
        }
    }

    /// Stops an instance, gracefully, then by force after `grace`.
    pub async fn stop(&self, id: InstanceId, grace: Duration) -> HostrixResult<Instance> {
        let (mode, state) = {
            let tracked = self.lock();
            let entry = tracked
                .get(&id)
                .ok_or_else(|| HostrixError::not_found("instance", id))?;
            (entry.instance.mode, entry.instance.status.state)
        };
        if !is_alive(state) {
            return self.get(id);
        }
        let stopping = InstanceStatus {
            instance: id,
            state: InstanceState::Stopping,
            handle: self.get(id)?.status.handle,
            since: self.clock.now(),
            restarts: 0,
        };
        self.record(id, stopping)?;
        let grace_secs = u32::try_from(grace.as_secs()).unwrap_or(u32::MAX);
        let status = self.runtime(mode)?.stop(id, grace_secs).await?;
        self.record(id, status)
    }

    /// Asks the runtime again how the instance is (a crash is noticed
    /// here). A runtime only knows whether the process lives: while it
    /// does, the verdict of the health checks (running or unhealthy) stays.
    /// One that ended without an error, or whose container was removed, while
    /// nobody asked for it, is no less of a crash.
    pub async fn refresh(&self, id: InstanceId) -> HostrixResult<Instance> {
        let current = self.get(id)?;
        let runtime = self.runtime(current.mode)?;
        let mut status = runtime.status(id).await?;
        let before = current.status.state;
        if status.state == InstanceState::Stopped
            && !matches!(before, InstanceState::Stopping | InstanceState::Stopped)
        {
            status.state = InstanceState::Crashed;
        }
        // On another machine, the health is checked there: its verdict is
        // the one of the status.
        let kept = !runtime.elsewhere(id)
            && matches!(
                current.status.state,
                InstanceState::Running | InstanceState::Unhealthy | InstanceState::Stopping
            );
        let status = if is_alive(status.state) && kept {
            InstanceStatus {
                state: current.status.state,
                since: current.status.since,
                ..status
            }
        } else {
            status
        };
        self.record(id, status)
    }

    /// Runs `command`, a health check, as the instance `id`
    /// ([`Runtime::command_check`]).
    pub async fn command_check(&self, id: InstanceId, command: &str) -> CommandCheck {
        let runtime = self.get(id).and_then(|i| self.runtime(i.mode).cloned());
        match runtime {
            Ok(runtime) => runtime.command_check(id, command).await,
            Err(error) => CommandCheck::Failed(error.to_string()),
        }
    }

    /// Whether the instance `id` runs on another machine.
    pub fn elsewhere(&self, id: InstanceId) -> bool {
        self.get(id)
            .and_then(|i| Ok(self.runtime(i.mode)?.elsewhere(id)))
            .unwrap_or(false)
    }

    /// The machine the instance `id` runs on, when it is another one.
    pub fn machine(&self, id: InstanceId) -> Option<String> {
        self.runtime(self.get(id).ok()?.mode).ok()?.machine(id)
    }

    /// Waits until the instance `id`, on another machine, is healthy there.
    pub async fn wait_healthy_there(
        &self,
        id: InstanceId,
        watch: &HealthWatch,
    ) -> HostrixResult<()> {
        let runtime = Arc::clone(self.runtime(self.get(id)?.mode)?);
        runtime.wait_healthy(id, watch).await
    }

    /// Has the health of the instance of `spec`, on another machine,
    /// checked there from now on.
    pub fn keep_there(&self, spec: &InstanceSpec, watch: &HealthWatch) -> HostrixResult<()> {
        self.runtime(spec.artifact.mode)?.keep(spec, watch);
        Ok(())
    }

    /// What the instance `id` uses, when it runs on another machine.
    pub fn usage(&self, id: InstanceId) -> Option<(f64, u64)> {
        self.runtime(self.get(id).ok()?.mode).ok()?.usage(id)
    }

    /// Records the verdict of a health check: `Running` or `Unhealthy`.
    pub fn health(&self, id: InstanceId, healthy: bool) -> HostrixResult<Instance> {
        let current = self.get(id)?;
        let state = if healthy {
            InstanceState::Running
        } else {
            InstanceState::Unhealthy
        };
        self.record(
            id,
            InstanceStatus {
                state,
                since: if current.status.state == state {
                    current.status.since
                } else {
                    self.clock.now()
                },
                ..current.status
            },
        )
    }

    /// The instance `id`.
    pub fn get(&self, id: InstanceId) -> HostrixResult<Instance> {
        self.lock()
            .get(&id)
            .map(|t| t.instance.clone())
            .ok_or_else(|| HostrixError::not_found("instance", id))
    }

    /// Every instance, alive or not.
    pub fn all(&self) -> Vec<Instance> {
        let mut all: Vec<Instance> = self.lock().values().map(|t| t.instance.clone()).collect();
        all.sort_by_key(|i| (i.app, i.port));
        all
    }

    /// The instances of `app`, alive or not.
    pub fn of_app(&self, app: AppId) -> Vec<Instance> {
        let mut found: Vec<Instance> = self
            .lock()
            .values()
            .filter(|t| t.instance.app == app)
            .map(|t| t.instance.clone())
            .collect();
        found.sort_by_key(|i| i.port);
        found
    }

    /// Stops every instance of `app`.
    pub async fn stop_app(&self, app: AppId, grace: Duration) -> HostrixResult<Vec<Instance>> {
        let mut stopped = Vec::new();
        for instance in self.of_app(app) {
            if is_alive(instance.status.state) {
                stopped.push(self.stop(instance.id, grace).await?);
            }
        }
        Ok(stopped)
    }

    /// Forgets an instance that is no longer alive.
    pub fn forget(&self, id: InstanceId) -> HostrixResult<()> {
        let mut tracked = self.lock();
        match tracked.get(&id) {
            Some(t) if is_alive(t.instance.status.state) => Err(HostrixError::Conflict(format!(
                "the instance {id} is still running"
            ))),
            Some(_) => {
                tracked.remove(&id);
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Waits until the instance reaches `state` (or `timeout` passes).
    pub async fn wait_for(
        &self,
        id: InstanceId,
        state: InstanceState,
        timeout: Duration,
    ) -> HostrixResult<Instance> {
        let mut rx = self
            .lock()
            .get(&id)
            .map(|t| t.tx.subscribe())
            .ok_or_else(|| HostrixError::not_found("instance", id))?;
        tokio::time::timeout(timeout, rx.wait_for(|s| *s == state))
            .await
            .map_err(|_| {
                HostrixError::Timeout(format!("the instance {id} did not become {state:?}"))
            })?
            .map_err(|_| HostrixError::other("the instance was forgotten"))?;
        self.get(id)
    }
}

/// A runtime that only pretends: instances start (as `Starting`) and stop
/// at once, and can be made to crash.
#[derive(Debug, Default)]
pub struct MemoryRuntime {
    states: Mutex<HashMap<InstanceId, InstanceStatus>>,
    next: AtomicU32,
    refuse: Mutex<Option<String>>,
}

impl MemoryRuntime {
    /// A runtime with no instance.
    pub fn new() -> Arc<Self> {
        Arc::new(MemoryRuntime::default())
    }

    /// Makes the next starts fail with `reason` (`None`: they succeed).
    pub fn refuse_starts(&self, reason: Option<&str>) {
        *self.refuse.lock().unwrap_or_else(PoisonError::into_inner) = reason.map(str::to_owned);
    }

    /// Pretends the instance crashed.
    pub fn crash(&self, id: InstanceId) {
        if let Some(status) = self
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&id)
        {
            status.state = InstanceState::Crashed;
        }
    }

    /// How many instances it holds alive.
    pub fn alive(&self) -> usize {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|s| is_alive(s.state))
            .count()
    }
}

#[async_trait]
impl Runtime for MemoryRuntime {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
    ) -> HostrixResult<InstanceStatus> {
        if let Some(reason) = self
            .refuse
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Err(HostrixError::Unavailable(reason));
        }
        let handle = format!("sim-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        logs.line(&format!(
            "started {} on port {} ({handle})",
            spec.instance, spec.port
        ));
        let status = InstanceStatus {
            instance: spec.instance,
            state: InstanceState::Starting,
            handle: Some(handle),
            since: chrono::Utc::now(),
            restarts: 0,
        };
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(spec.instance, status.clone());
        Ok(status)
    }

    // Nothing runs here that has rights of its own.
    async fn command_check(&self, _instance: InstanceId, _command: &str) -> CommandCheck {
        CommandCheck::Beside
    }

    async fn stop(&self, instance: InstanceId, _grace_secs: u32) -> HostrixResult<InstanceStatus> {
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        let status = states
            .get_mut(&instance)
            .ok_or_else(|| HostrixError::not_found("instance", instance))?;
        if status.state != InstanceState::Crashed {
            status.state = InstanceState::Stopped;
        }
        Ok(status.clone())
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&instance)
            .cloned()
            .ok_or_else(|| HostrixError::not_found("instance", instance))
    }
}

#[cfg(test)]
mod tests;
