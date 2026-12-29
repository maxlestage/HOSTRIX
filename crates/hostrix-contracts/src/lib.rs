//! # HOSTRIX contracts
//!
//! What the domains of HOSTRIX exchange, apart from the fundamentals of
//! `hostrix-core` (errors, identifiers, clock, secrets): the data passed between
//! the layers ([`model`]), the events they publish ([`events`]) and the
//! interfaces between them ([`ports`]), the resources of the cloud and the
//! operations on them ([`cloud`]), which applications are used or sleep
//! ([`activity`]), what is done before the instances and by the edges
//! ([`edge`]), what is installed from the catalogue ([`installation`]),
//! what was used ([`usage`]), and the boundary between the Control
//! Plane and the Data Plane ([`node`]). A crate imports both with
//! `use hostrix_contracts::prelude::*;`.

pub mod access;
pub mod activity;
pub mod cloud;
#[cfg(feature = "db")]
mod db;
pub mod edge;
pub mod events;
pub mod execution;
pub mod function;
pub mod installation;
pub mod model;
pub mod node;
pub mod ports;
pub mod prelude;
pub mod site;
pub mod trace;
pub mod usage;
