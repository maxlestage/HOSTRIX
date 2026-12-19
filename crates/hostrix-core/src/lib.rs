//! # Hostrix core
//!
//! The foundational crate for the Hostrix platform. It defines the shared
//! error type, the [`HostrixResult`] alias, configuration primitives and the
//! [`prelude`] re-exported by every other crate.
#![warn(missing_docs)]

pub mod config;
pub mod error;
pub mod prelude;

pub use error::{HostrixError, HostrixResult};

/// Semver version of the core crate.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
