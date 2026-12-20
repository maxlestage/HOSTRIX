//! # HOSTRIX Core
//!
//! What every HOSTRIX crate shares: the error type ([`HostrixError`], with
//! [`ErrorKind`] and context), typed identifiers ([`id`]), the injected clock
//! ([`clock`]) and configuration primitives. Import it all with
//! `use hostrix_core::prelude::*;`.

pub mod clock;
pub mod config;
pub mod error;
pub mod id;
pub mod prelude;

pub use error::{ErrorKind, HostrixError, HostrixResult, ResultExt};

/// The version of HOSTRIX.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
