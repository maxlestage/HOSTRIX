//! # Hostrix hostrix-build
//!
//! The build engine: a build is a [`Pipeline`] of steps (fetch the code,
//! install the runtimes, restore the dependencies, build, package…) run in
//! order, each reporting its state and its duration, all writing to the
//! live [`BuildLog`] of the build.
//!
//! - [`pipeline`]: the steps, their reports, the cancellation;
//! - [`log`]: the live log (file, events, tail, secrets hidden);
//! - [`command`]: the step running a shell command, with a time limit;
//! - [`queue`]: the queue of builds, how many run at once, cancellation.

pub mod command;
pub mod log;
pub mod pipeline;
pub mod queue;

pub use command::{CommandStep, Confiner, Isolation};
pub use log::BuildLog;
pub use pipeline::{
    BuildReport, BuildStatus, Cancel, Pipeline, Step, StepContext, StepOutcome, StepReport,
};
pub use queue::{BuildQueue, BuildState};

#[cfg(test)]
mod tests;
