//! # HOSTRIX contracts
//!
//! What the domains of HOSTRIX exchange, apart from the fundamentals of
//! `hostrix-core` (errors, identifiers, clock, secrets): the data passed between
//! the layers ([`model`]), the events they publish ([`events`]) and the
//! interfaces between them ([`ports`]), and the boundary between the Control
//! Plane and the Data Plane ([`node`]). A crate imports both with
//! `use hostrix_contracts::prelude::*;`.

#[cfg(feature = "db")]
mod db;
pub mod events;
pub mod model;
pub mod node;
pub mod ports;
pub mod prelude;
pub mod trace;
