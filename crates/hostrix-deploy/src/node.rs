//! The Data Plane of this machine: [`LocalNode`], what the single-node mode
//! runs, behind [`DataPlane`]. The deployment engine asks it to reserve ports,
//! start, check, keep and stop instances, and touches them in no other way.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::node::{DataPlane, HealthWatch, NodeInfo, NodeInstance};
use hostrix_contracts::ports::{Left, NullLogs};
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use hostrix_health::{CommandContext, Policy, wait_until_healthy};
use hostrix_process::{Lease, Ports};
use hostrix_runtime::{Instance, Instances};
use hostrix_supervisor::Supervisor;

/// This machine as a node: its instances, its ports and, when there is one,
/// the supervisor that restarts what crashes.
#[derive(Clone)]
pub struct LocalNode {
    info: NodeInfo,
    instances: Instances,
    ports: Ports,
    supervisor: Option<Supervisor>,
    /// Those of the run before, neither taken back nor stopped yet.
    left: Arc<Mutex<Vec<Left>>>,
}

/// What is said of an instance that ends at once.
pub(crate) const STOPPED: &str = "it stopped at its start";

impl std::fmt::Debug for LocalNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalNode")
            .field("info", &self.info)
            .field("ports", &self.ports.range())
            .field("supervised", &self.supervisor.is_some())
            .finish_non_exhaustive()
    }
}

impl LocalNode {
    /// The node made of `instances` and `ports`, nothing supervised.
    pub fn new(instances: Instances, ports: Ports) -> Self {
        LocalNode {
            info: NodeInfo::local(),
            instances,
            ports,
            supervisor: None,
            left: Arc::default(),
        }
    }

    fn lock_left(&self) -> std::sync::MutexGuard<'_, Vec<Left>> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The same node, what it keeps restarted by `supervisor` when it crashes.
    pub fn with_supervisor(mut self, supervisor: Supervisor) -> Self {
        self.supervisor = Some(supervisor);
        self
    }

    /// Its instances (for the parts of this machine that watch them: logs,
    /// metrics, monitoring).
    pub fn instances(&self) -> &Instances {
        &self.instances
    }

    /// Its supervisor, if any.
    pub fn supervisor(&self) -> Option<&Supervisor> {
        self.supervisor.as_ref()
    }
}

/// How long what the run before left has to stop.
const LEFT_GRACE: Duration = Duration::from_secs(10);

/// What `hostrix-health` checks, from a [`HealthWatch`].
fn policy(
    watch: &HealthWatch,
    instances: &Instances,
    instance: InstanceId,
) -> (Policy, CommandContext) {
    (
        Policy {
            check: watch.check.clone(),
            interval: watch.interval,
            timeout: watch.timeout,
            grace: watch.grace,
            healthy_threshold: watch.healthy_threshold,
            unhealthy_threshold: watch.unhealthy_threshold,
            asked: watch.asked,
        },
        CommandContext {
            instance: Some((instances.clone(), instance)),
            dir: watch.dir.clone(),
            env: watch.env.clone(),
        },
    )
}

fn seen(instance: Instance) -> NodeInstance {
    NodeInstance {
        id: instance.id,
        app: instance.app,
        release: instance.release,
        port: instance.port,
        status: instance.status,
        process: instance.process,
    }
}

#[async_trait]
impl DataPlane for LocalNode {
    fn node(&self) -> NodeInfo {
        self.info.clone()
    }

    fn ports_free(&self, wanted: usize) -> bool {
        self.ports.free_at_least(wanted)
    }

    fn port_range(&self) -> (u16, u16) {
        (*self.ports.range().start(), *self.ports.range().end())
    }

    fn reserve(&self, app: AppId, instance: InstanceId) -> HostrixResult<u16> {
        self.ports.lease(app, instance)
    }

    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        self.instances.start(spec, &NullLogs).await.map(drop)
    }

    async fn look_for_left(&self) -> HostrixResult<()> {
        let (found, all) = self.instances.left().await;
        *self.lock_left() = found;
        all
    }

    fn left(&self) -> Vec<Left> {
        self.lock_left().clone()
    }

    async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        let lease = Lease {
            port: spec.port,
            app: spec.app,
            instance: spec.instance,
        };
        if self.ports.restore(lease).is_err() {
            return Ok(false);
        }
        let taken = self.instances.take_back(spec).await;
        if matches!(taken, Ok(true)) {
            self.lock_left().retain(|one| one.instance != spec.instance);
        } else {
            self.ports.release(spec.instance);
        }
        taken
    }

    async fn stop_left(&self, instances: &[InstanceId]) -> usize {
        let going: Vec<Left> = {
            let mut left = self.lock_left();
            left.extract_if(.., |one| instances.contains(&one.instance))
                .collect()
        };
        let mut stopping = tokio::task::JoinSet::new();
        for one in going {
            let instances = self.instances.clone();
            stopping.spawn(async move {
                let stopped = instances.stop_left(&one, LEFT_GRACE).await;
                if let Err(error) = &stopped {
                    tracing::warn!(
                        instance = %one.instance,
                        %error,
                        "left by the run before, and not stopped"
                    );
                }
                stopped.is_ok()
            });
        }
        stopping
            .join_all()
            .await
            .into_iter()
            .filter(|ok| *ok)
            .count()
    }

    async fn wait_healthy(
        &self,
        instance: InstanceId,
        port: u16,
        watch: &HealthWatch,
    ) -> HostrixResult<()> {
        let (policy, context) = policy(watch, &self.instances, instance);
        // One that stops at its start will not become healthy: said at once,
        // rather than at the end of its grace.
        let stopped = async {
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                match self.instances.refresh(instance).await {
                    Ok(seen) if !hostrix_runtime::is_alive(seen.status.state) => return,
                    Err(error) if error.kind() == hostrix_core::ErrorKind::NotFound => return,
                    _ => {}
                }
            }
        };
        let healthy = async {
            if self.instances.elsewhere(instance) {
                self.instances.wait_healthy_there(instance, watch).await
            } else {
                wait_until_healthy(&policy, port, &context).await.map(drop)
            }
        };
        tokio::select! {
            healthy = healthy => {
                healthy?;
            }
            () = stopped => {
                return Err(HostrixError::Unavailable(format!(
                    "the instance did not become healthy: {STOPPED} (its logs say why)"
                )));
            }
        }
        self.instances.health(instance, true).map(drop)
    }

    fn keep(&self, spec: InstanceSpec, watch: HealthWatch) {
        if self.instances.elsewhere(spec.instance) {
            if let Err(error) = self.instances.keep_there(&spec, &watch) {
                tracing::warn!(instance = %spec.instance, %error, "not kept where it runs");
            }
        } else {
            self.watch(spec.instance, spec.port, watch);
        }
        // From now on, a crash is restarted.
        if let Some(supervisor) = &self.supervisor {
            supervisor.watch(spec);
        }
    }

    async fn run_to_end(&self, spec: &InstanceSpec, within: Duration) -> HostrixResult<()> {
        match self.instances.run_to_end(spec, &NullLogs, within).await? {
            Some(true) => Ok(()),
            Some(false) => Err(HostrixError::Conflict(
                "it ended with an error (its logs say why)".into(),
            )),
            None => Err(HostrixError::Conflict(format!(
                "it still ran after {} s",
                within.as_secs()
            ))),
        }
    }

    fn keep_process(&self, spec: InstanceSpec) {
        // It is well as long as it runs.
        let _ = self.instances.health(spec.instance, true);
        if let Some(supervisor) = &self.supervisor {
            supervisor.watch(spec);
        }
    }

    fn watch(&self, instance: InstanceId, port: u16, watch: HealthWatch) {
        let (policy, context) = policy(&watch, &self.instances, instance);
        hostrix_health::watch(self.instances.clone(), instance, port, policy, context);
    }

    async fn refresh(&self) {
        for instance in self.instances.all() {
            if hostrix_runtime::is_alive(instance.status.state) {
                let _ = self.instances.refresh(instance.id).await;
            }
        }
    }

    async fn retire(&self, instance: InstanceId, grace: Duration) {
        // Stopped on purpose: not to be restarted.
        if let Some(supervisor) = &self.supervisor {
            supervisor.unwatch(instance);
        }
        let _ = self.instances.stop(instance, grace).await;
        self.ports.release(instance);
    }

    fn forget(&self, instance: InstanceId) {
        if let Some(supervisor) = &self.supervisor {
            supervisor.unwatch(instance);
        }
        self.ports.release(instance);
        let _ = self.instances.forget(instance);
    }

    fn instance(&self, id: InstanceId) -> HostrixResult<NodeInstance> {
        self.instances.get(id).map(seen)
    }

    fn instances_of(&self, app: AppId) -> Vec<NodeInstance> {
        self.instances.of_app(app).into_iter().map(seen).collect()
    }

    fn all_instances(&self) -> Vec<NodeInstance> {
        self.instances.all().into_iter().map(seen).collect()
    }

    fn running(&self) -> usize {
        self.instances
            .all()
            .iter()
            .filter(|i| hostrix_runtime::is_alive(i.status.state))
            .count()
    }
}

/// What runs instances on this machine: its node, and its container engine
/// when it has one.
pub struct ThisMachine {
    /// The node.
    pub node: LocalNode,
    /// The container engine (Docker or Podman), when the machine has one.
    pub engine: Option<Arc<dyn hostrix_container::ContainerEngine>>,
}

impl std::fmt::Debug for ThisMachine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThisMachine")
            .field("node", &self.node)
            .field("containers", &self.engine.is_some())
            .finish()
    }
}

/// How the containers of this machine run.
#[derive(Debug, Clone, Default)]
pub struct ContainerSettings {
    /// Where their secrets are kept as files while they run.
    pub secrets_dir: Option<std::path::PathBuf>,
    /// Whether they are kept from reaching each other directly
    /// (applications are kept apart).
    pub apart: bool,
    /// What building their images may take.
    pub builds: hostrix_container::BuildLimits,
}

/// The node of this machine, as hostrixd and hostrix-node run it: native
/// processes (their logs in `logs`), or `native` when given (systemd
/// services), containers when a Docker socket answers (their volumes in
/// `storage`, run as `containers` says), the ports of `ports`, crashed
/// instances restarted by a supervisor.
pub fn this_machine(
    logs: &std::path::Path,
    ports: std::ops::RangeInclusive<u16>,
    storage: Option<hostrix_storage::Storage>,
    events: Arc<dyn hostrix_contracts::events::EventSink>,
    clock: Arc<dyn hostrix_core::clock::Clock>,
    native: Option<Arc<dyn hostrix_contracts::ports::Runtime>>,
    containers: ContainerSettings,
) -> HostrixResult<ThisMachine> {
    let ContainerSettings {
        secrets_dir,
        apart,
        builds,
    } = containers;
    let native = native.unwrap_or_else(|| {
        Arc::new(hostrix_native::NativeRuntime::new(
            logs.to_path_buf(),
            Arc::clone(&clock),
        ))
    });
    let mut instances = Instances::new(native, Arc::clone(&events), Arc::clone(&clock));
    // hostrixd and hostrix-node both know how to host a function.
    match std::env::current_exe() {
        Ok(program) => instances = instances.with_functions(program),
        Err(error) => tracing::warn!(%error, "functions are hosted by the hostrixd of the PATH"),
    }
    let engine: Option<Arc<dyn hostrix_container::ContainerEngine>> =
        match hostrix_container::DockerEngine::connect(hostrix_container::DOCKER_SOCKET) {
            Ok(engine) => Some(Arc::new(engine.with_build_limits(builds))),
            Err(error) => {
                tracing::info!(%error, "no container engine: applications run natively");
                None
            }
        };
    if let Some(engine) = &engine {
        let mut containers =
            hostrix_container::ContainerRuntime::new(Arc::clone(engine), Arc::clone(&clock))
                .kept_apart(apart)
                .with_logs(logs);
        if let Some(storage) = storage {
            containers = containers.with_storage(storage);
        }
        if let Some(dir) = secrets_dir {
            containers = containers.with_secrets_dir(dir);
        }
        instances = instances.with_containers(Arc::new(containers));
    }
    let supervisor = Supervisor::new(
        instances.clone(),
        events,
        clock,
        Arc::new(hostrix_contracts::ports::NullLogs),
        hostrix_supervisor::Policy::default(),
    );
    let node = LocalNode::new(instances, Ports::new(ports)?).with_supervisor(supervisor);
    Ok(ThisMachine { node, engine })
}
