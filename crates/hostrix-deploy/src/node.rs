//! The Data Plane of this machine: [`LocalNode`], what the single-node mode
//! runs, behind [`DataPlane`]. The deployment engine asks it to reserve ports,
//! start, check, keep and stop instances, and touches them in no other way.

use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::node::{DataPlane, HealthWatch, NodeInfo, NodeInstance};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::error::HostrixResult;
use hostrix_core::id::{AppId, InstanceId};
use hostrix_health::{CommandContext, Policy, wait_until_healthy};
use hostrix_process::Ports;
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
}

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
        }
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

/// What `hostrix-health` checks, from a [`HealthWatch`].
fn policy(watch: &HealthWatch) -> (Policy, CommandContext) {
    (
        Policy {
            check: watch.check.clone(),
            interval: watch.interval,
            timeout: watch.timeout,
            grace: watch.grace,
            healthy_threshold: watch.healthy_threshold,
            unhealthy_threshold: watch.unhealthy_threshold,
        },
        CommandContext {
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

    async fn wait_healthy(
        &self,
        instance: InstanceId,
        port: u16,
        watch: &HealthWatch,
    ) -> HostrixResult<()> {
        let (policy, context) = policy(watch);
        wait_until_healthy(&policy, port, &context).await?;
        self.instances.health(instance, true).map(drop)
    }

    fn keep(&self, spec: InstanceSpec, watch: HealthWatch) {
        let (policy, context) = policy(&watch);
        hostrix_health::watch(
            self.instances.clone(),
            spec.instance,
            spec.port,
            policy,
            context,
        );
        // From now on, a crash is restarted.
        if let Some(supervisor) = &self.supervisor {
            supervisor.watch(spec);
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
}
