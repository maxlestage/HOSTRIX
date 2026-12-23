//! # HOSTRIX quorum
//!
//! The global Control Plane on several servers, of which one leads: when it
//! is lost, another goes on from the same state, by itself.
//!
//! - **One leader at most** ([`member`]). The servers elect one (Raft), and
//!   it leads as long as a majority answers it: cut off, it stops before
//!   another can be elected. Elections are numbered, and what a leader
//!   orders carries its number ([`quorum::Leading::fence`]): an order of a
//!   former one is refused.
//! - **One state** ([`replica`]). The database sends its log to a majority as
//!   it does to a backup, and the keys and certificates go with it. The API
//!   answers a change once a majority has it. The next leader starts from
//!   there, never from what it had alone: there is nothing to merge.
//! - **The artifacts** of the builds are copied beside: what is large does not
//!   hold back what is confirmed.
//! - **On what each keeps** ([`store`]): an encrypted database of its own.
//! - **Among themselves** ([`secure`]): mutual TLS 1.3, each proving which
//!   member it is.
//! - **Tried on a simulated network** ([`simulated`]): cuts, losses, delays,
//!   servers that stop, drawn from a seed.
//!
//! Three servers stand the loss of one, five the loss of two. With two,
//! none takes over by itself: neither can tell the loss of the other from a
//! cut between them.
pub mod channel;
mod copies;
pub mod kinds;
pub mod member;
pub mod quorum;
pub mod replica;
pub mod secure;
pub mod simulated;
pub mod store;
