//! # HOSTRIX Core
//!
//! What every HOSTRIX crate shares: the error type ([`HostrixError`], with
//! [`ErrorKind`] and context), typed identifiers ([`id`]), the injected clock
//! ([`clock`]), configuration primitives, the data exchanged between the
//! layers ([`model`]) and the interfaces between them ([`ports`]). Import it all with
//! `use hostrix_core::prelude::*;`.

pub mod clock;
pub mod config;
#[cfg(feature = "db")]
mod db;
pub mod error;
pub mod events;
pub mod id;
pub mod model;
pub mod ports;
pub mod prelude;
pub mod secret;

pub use error::{ErrorKind, HostrixError, HostrixResult, ResultExt};

/// The version of HOSTRIX.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
