//! Fake layers: they implement the interfaces of the Core without touching the system.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use hostrix_core::prelude::*;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps the lines written to it.
#[derive(Debug, Clone, Default)]
pub struct RecordedLogs(Arc<Mutex<Vec<String>>>);

impl RecordedLogs {
    /// The lines received, in order.
    pub fn lines(&self) -> Vec<String> {
        lock(&self.0).clone()
    }

    /// Whether a line contains `text`.
    pub fn contains(&self, text: &str) -> bool {
        lock(&self.0).iter().any(|l| l.contains(text))
    }
}

impl LogSink for RecordedLogs {
    fn line(&self, line: &str) {
        lock(&self.0).push(line.to_string());
    }
}

/// Keeps the events published to it.
#[derive(Debug, Clone, Default)]
pub struct RecordedEvents(Arc<Mutex<Vec<Event>>>);

impl RecordedEvents {
    /// The events received, in order.
    pub fn events(&self) -> Vec<Event> {
        lock(&self.0).clone()
    }

    /// The names of their kinds (`deployment_step`…), in order.
    pub fn kinds(&self) -> Vec<&'static str> {
        lock(&self.0).iter().map(|e| e.kind.name()).collect()
    }
}

impl EventSink for RecordedEvents {
    fn publish(&self, event: Event) {
        lock(&self.0).push(event);
    }
}

/// A [`SourceFetcher`] serving directories registered by repository name.
#[derive(Debug, Clone, Default)]
pub struct FakeSource(Arc<Mutex<HashMap<String, PathBuf>>>);

impl FakeSource {
    /// Serves `path` as `repository` (`owner/name`).
    pub fn add(&self, repository: &str, path: impl Into<PathBuf>) -> &Self {
        lock(&self.0).insert(repository.to_string(), path.into());
        self
    }
}

#[async_trait]
impl SourceFetcher for FakeSource {
    async fn checkout(&self, repository: &str, reference: &str) -> HostrixResult<Checkout> {
        let path = lock(&self.0)
            .get(repository)
            .cloned()
            .ok_or_else(|| HostrixError::not_found("repository", repository))?;
        let looks_like_commit =
            reference.len() == 40 && reference.chars().all(|c| c.is_ascii_hexdigit());
        Ok(Checkout {
            path,
            repository: repository.to_string(),
            commit: if looks_like_commit {
                reference.to_string()
            } else {
                "0123456789abcdef0123456789abcdef01234567".into()
            },
            branch: (!looks_like_commit).then(|| reference.to_string()),
        })
    }
}

#[derive(Debug, Default)]
struct RuntimeState {
    instances: BTreeMap<InstanceId, (InstanceSpec, InstanceStatus)>,
    fail_next_start: Option<String>,
}

/// A [`Runtime`] that starts nothing: instances go straight to `Running`.
#[derive(Debug, Clone)]
pub struct FakeRuntime {
    state: Arc<Mutex<RuntimeState>>,
    clock: SharedClock,
}

impl Default for FakeRuntime {
    fn default() -> Self {
        Self::new(Arc::new(SystemClock))
    }
}

impl FakeRuntime {
    /// A runtime reading the time from `clock`.
    pub fn new(clock: SharedClock) -> Self {
        Self {
            state: Arc::default(),
            clock,
        }
    }

    /// The next start fails with this message.
    pub fn fail_next_start(&self, message: &str) {
        lock(&self.state).fail_next_start = Some(message.to_string());
    }

    /// Makes an instance crash.
    pub fn crash(&self, instance: InstanceId) -> HostrixResult<()> {
        self.set_state(instance, InstanceState::Crashed)
    }

    /// Sets the state of an instance.
    pub fn set_state(&self, instance: InstanceId, state: InstanceState) -> HostrixResult<()> {
        let now = self.clock.now();
        let mut s = lock(&self.state);
        let (_, status) = s
            .instances
            .get_mut(&instance)
            .ok_or_else(|| HostrixError::not_found("instance", instance))?;
        status.state = state;
        status.since = now;
        Ok(())
    }

    /// The instances in a state, oldest first.
    pub fn in_state(&self, state: InstanceState) -> Vec<InstanceSpec> {
        lock(&self.state)
            .instances
            .values()
            .filter(|(_, s)| s.state == state)
            .map(|(spec, _)| spec.clone())
            .collect()
    }
}

#[async_trait]
impl Runtime for FakeRuntime {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
    ) -> HostrixResult<InstanceStatus> {
        let mut s = lock(&self.state);
        if let Some(message) = s.fail_next_start.take() {
            logs.line(&format!("error: {message}"));
            return Err(HostrixError::other(message));
        }
        if s.instances.values().any(|(other, status)| {
            other.port == spec.port
                && matches!(
                    status.state,
                    InstanceState::Starting | InstanceState::Running
                )
        }) {
            return Err(HostrixError::Conflict(format!(
                "port {} is taken",
                spec.port
            )));
        }
        logs.line(&format!("started {} on port {}", spec.instance, spec.port));
        let status = InstanceStatus {
            instance: spec.instance,
            state: InstanceState::Running,
            handle: Some(format!("fake-{}", s.instances.len() + 1)),
            since: self.clock.now(),
            restarts: 0,
        };
        s.instances
            .insert(spec.instance, (spec.clone(), status.clone()));
        Ok(status)
    }

    async fn stop(&self, instance: InstanceId, _grace_secs: u32) -> HostrixResult<InstanceStatus> {
        self.set_state(instance, InstanceState::Stopped)?;
        self.status(instance).await
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        lock(&self.state)
            .instances
            .get(&instance)
            .map(|(_, status)| status.clone())
            .ok_or_else(|| HostrixError::not_found("instance", instance))
    }
}

/// A [`Proxy`] that only remembers its routes.
#[derive(Debug, Clone, Default)]
pub struct MemoryProxy(Arc<Mutex<BTreeMap<String, Route>>>);

impl MemoryProxy {
    /// The route of a domain.
    pub fn route(&self, domain: &str) -> Option<Route> {
        lock(&self.0).get(domain).cloned()
    }
}

#[async_trait]
impl Proxy for MemoryProxy {
    async fn set_route(&self, route: Route) -> HostrixResult<()> {
        lock(&self.0).insert(route.domain.clone(), route);
        Ok(())
    }

    async fn remove_route(&self, domain: &str) -> HostrixResult<()> {
        lock(&self.0)
            .remove(domain)
            .map(|_| ())
            .ok_or_else(|| HostrixError::not_found("route", domain))
    }

    async fn routes(&self) -> HostrixResult<Vec<Route>> {
        Ok(lock(&self.0).values().cloned().collect())
    }
}

/// A [`HealthChecker`] answering from a script, then healthy once the script is used up.
#[derive(Debug, Clone, Default)]
pub struct ScriptedHealth(Arc<Mutex<VecDeque<bool>>>);

impl ScriptedHealth {
    /// The next answers, in order (`false`: unhealthy).
    pub fn then(&self, answers: &[bool]) -> &Self {
        lock(&self.0).extend(answers);
        self
    }
}

#[async_trait]
impl HealthChecker for ScriptedHealth {
    async fn check(&self, _check: &HealthCheck, port: u16) -> HostrixResult<HealthReport> {
        let healthy = lock(&self.0).pop_front().unwrap_or(true);
        Ok(HealthReport {
            healthy,
            latency_ms: 1,
            detail: (!healthy).then(|| format!("nothing answers on port {port}")),
        })
    }
}
