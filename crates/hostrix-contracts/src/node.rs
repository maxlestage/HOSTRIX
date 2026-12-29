//! The boundary between the Control Plane and the Data Plane.
//!
//! The Control Plane (the API, the database, the deployment engine, the
//! scheduler) decides; the Data Plane, a node, runs: it reserves the ports,
//! starts and stops the instances, checks their health and restarts them when
//! they crash. The Control Plane asks a node only through [`DataPlane`], with
//! the types of this crate. In a cluster, the instances of an application
//! placed on the nodes run there behind the same interface:
//! `hostrix_nodes::cluster` is the runtime that starts them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId, ReleaseId};
use serde::{Deserialize, Serialize};

use crate::model::{HealthCheck, InstanceSpec, InstanceStatus};
use crate::ports::Left;

/// A machine that runs instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeInfo {
    /// Its identifier, stable (`local` for the machine of the Control Plane).
    pub id: String,
    /// Its name, for people.
    pub name: String,
}

impl NodeInfo {
    /// The machine the Control Plane runs on: the single-node mode.
    pub fn local() -> Self {
        NodeInfo {
            id: "local".to_owned(),
            name: "this server".to_owned(),
        }
    }
}

/// How the health of an instance is checked, by its node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthWatch {
    /// The check.
    pub check: HealthCheck,
    /// Between two checks.
    pub interval: Duration,
    /// How long one check may take.
    pub timeout: Duration,
    /// How long a new instance has to become healthy.
    pub grace: Duration,
    /// Successes in a row before healthy.
    pub healthy_threshold: u32,
    /// Failures in a row before unhealthy.
    pub unhealthy_threshold: u32,
    /// Where a command check runs (the artifact of a native instance).
    pub dir: Option<PathBuf>,
    /// The variables of a command check (`PORT` is added).
    pub env: BTreeMap<String, String>,
    /// Whether one that has only to open its port is also asked something: a
    /// new release, that may open it and stop at once.
    #[serde(default)]
    pub asked: bool,
}

/// An instance, as its node knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeInstance {
    /// The instance.
    pub id: InstanceId,
    /// Its application.
    pub app: AppId,
    /// The release it runs.
    pub release: ReleaseId,
    /// The port it listens on.
    pub port: u16,
    /// Its state.
    pub status: InstanceStatus,
    /// The background process it is; `None` for a web instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

/// What the Control Plane asks a node. Each call either does what it says or
/// fails with nothing half done, except [`DataPlane::retire`] and
/// [`DataPlane::forget`], which do all they can.
#[async_trait]
pub trait DataPlane: Send + Sync {
    /// Which node it is.
    fn node(&self) -> NodeInfo;

    /// Whether `wanted` ports are free for new instances.
    fn ports_free(&self, wanted: usize) -> bool;

    /// The first and the last port of the instances.
    fn port_range(&self) -> (u16, u16);

    /// Reserves a port for a new `instance` of `app`.
    fn reserve(&self, app: AppId, instance: InstanceId) -> HostrixResult<u16>;

    /// Starts an instance, on the port reserved for it.
    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()>;

    /// Looks for the instances that a previous run of HOSTRIX left running
    /// ([`crate::ports::Runtime::left`]) and nothing tracks, kept in
    /// [`DataPlane::left`]. An error: some may be missing.
    async fn look_for_left(&self) -> HostrixResult<()> {
        Ok(())
    }

    /// Those found, neither taken back nor stopped yet.
    fn left(&self) -> Vec<Left> {
        Vec::new()
    }

    /// Takes back the instance of `spec`, one of [`DataPlane::left`], as if it
    /// had just started, on its port: it never stops. `false` when it cannot.
    async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        let _ = spec;
        Ok(false)
    }

    /// Stops these ones of [`DataPlane::left`] for good; how many.
    async fn stop_left(&self, instances: &[InstanceId]) -> usize {
        let _ = instances;
        0
    }

    /// Waits until the new `instance`, on `port`, passes its health check, then
    /// counts it healthy; an error once its grace is over.
    async fn wait_healthy(
        &self,
        instance: InstanceId,
        port: u16,
        watch: &HealthWatch,
    ) -> HostrixResult<()>;

    /// Keeps a live instance: its health checked all along, and restarted if
    /// it crashes.
    fn keep(&self, spec: InstanceSpec, watch: HealthWatch);

    /// Runs the command of `spec` to its end; an error when it fails, or is
    /// still running after `within`.
    async fn run_to_end(&self, spec: &InstanceSpec, within: Duration) -> HostrixResult<()> {
        let _ = (spec, within);
        Err(HostrixError::NotImplemented(
            "this node runs no command to its end".into(),
        ))
    }

    /// Keeps a background process, that answers nobody: restarted when it
    /// stops.
    fn keep_process(&self, spec: InstanceSpec) {
        let _ = spec;
    }

    /// Checks the health of a live instance all along, as [`DataPlane::keep`]
    /// does, but does not restart it: who asks does.
    fn watch(&self, instance: InstanceId, port: u16, watch: HealthWatch) {
        let _ = (instance, port, watch);
    }

    /// Looks again at each live instance: one that ended is known to have.
    async fn refresh(&self) {}

    /// Stops an instance for good: no longer kept, its port free again.
    async fn retire(&self, instance: InstanceId, grace: Duration);

    /// Lets go of an instance that is dead already: no longer kept, its port
    /// free again.
    fn forget(&self, instance: InstanceId);

    /// One instance.
    fn instance(&self, id: InstanceId) -> HostrixResult<NodeInstance>;

    /// The instances of `app` on this node.
    fn instances_of(&self, app: AppId) -> Vec<NodeInstance>;

    /// How many instances are alive on the node, every application
    /// together.
    fn running(&self) -> usize {
        0
    }

    /// Every instance on the node, of every application.
    fn all_instances(&self) -> Vec<NodeInstance> {
        Vec::new()
    }
}
