//! # HOSTRIX Core
//!
//! The fundamentals every HOSTRIX crate shares: the error type
//! ([`HostrixError`], with [`ErrorKind`] and context), typed identifiers
//! ([`id`]), the injected clock ([`clock`]) and secrets kept out of logs
//! ([`secret`]). What the domains exchange (model, events, interfaces) is in
//! `hostrix-contracts`. Import it all with `use hostrix_core::prelude::*;`.

pub mod clock;
#[cfg(feature = "db")]
mod db;
pub mod error;
pub mod id;
pub mod names;
pub mod prelude;
pub mod secret;

pub use error::{ErrorKind, HostrixError, HostrixResult, ResultExt};

/// The version of HOSTRIX.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
