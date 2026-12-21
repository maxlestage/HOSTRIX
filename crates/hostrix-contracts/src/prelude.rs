//! What most HOSTRIX crates import: `use hostrix_contracts::prelude::*;`, the
//! prelude of `hostrix-core` with the contracts.

pub use hostrix_core::prelude::*;

pub use crate::events::{Event, EventKind, EventSink, NoEvents, Severity, StepStatus};
pub use crate::model::{
    Artifact, BuildRequest, Checkout, Detection, ExecutionMode, HealthCheck, HealthReport,
    InstanceSpec, InstanceState, InstanceStatus, ResourceLimits, Route, Stack, VolumeMount,
};
pub use crate::ports::{Detector, HealthChecker, LogSink, NullLogs, Proxy, Runtime};
