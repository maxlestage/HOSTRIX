//! # HOSTRIX testkit
//!
//! What the tests of every crate need, without a VPS:
//!
//! - [`Project`]: a temporary project on disk, written from a template
//!   (`Project::rust_app()`, `Project::node_app()`…) or file by file;
//! - [`FakeRuntime`]: a [`Runtime`](hostrix_contracts::ports::Runtime) that starts nothing but keeps the states,
//!   and can be told to crash an instance or to fail the next start;
//! - [`MemoryProxy`], [`ScriptedHealth`]: a proxy that only remembers its routes,
//!   health checks that answer what they are told;
//! - [`RecordedLogs`], [`RecordedEvents`]: sinks that keep what they receive;
//! - [`MemoryResources`]: the resources of the cloud in memory, with the rules
//!   of the database, and [`check_resource_store`], which both pass;
//! - [`ManualClock`]: the clock that moves only when told to.
//!
//! ```
//! use hostrix_testkit::Project;
//!
//! let project = Project::rust_app();
//! assert!(project.path().join("Cargo.toml").is_file());
//! ```

mod fakes;
mod project;
mod resources;

pub use fakes::{FakeRuntime, MemoryProxy, RecordedEvents, RecordedLogs, ScriptedHealth};
pub use hostrix_core::clock::ManualClock;
pub use project::Project;
pub use resources::{MemoryResources, check_resource_store};

#[cfg(test)]
mod tests;
