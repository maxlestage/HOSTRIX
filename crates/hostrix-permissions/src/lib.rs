//! # Hostrix hostrix-permissions
//!
//! Authorization, roles and capability checks
//!
//! Part of the official Hostrix architecture. Module scaffolding; the
//! implementation is work in progress.
#![allow(clippy::missing_docs_in_private_items)]

use hostrix_core::prelude::HostrixResult;

/// Stable identifier for this crate/module.
pub const CRATE_NAME: &str = "hostrix-permissions";

/// Human-readable status of the module (useful for health probes).
pub fn status() -> HostrixResult<&'static str> {
    Ok(CRATE_NAME)
}
