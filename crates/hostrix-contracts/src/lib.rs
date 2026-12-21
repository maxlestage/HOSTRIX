//! # HOSTRIX contracts
//!
//! What the domains of HOSTRIX exchange, apart from the fundamentals of
//! `hostrix-core` (errors, identifiers, clock, secrets): the data passed between
//! the layers ([`model`]), the events they publish ([`events`]) and the
//! interfaces between them ([`ports`]). A crate imports both with
//! `use hostrix_contracts::prelude::*;`.

#[cfg(feature = "db")]
mod db;
pub mod events;
pub mod model;
pub mod ports;
pub mod prelude;
