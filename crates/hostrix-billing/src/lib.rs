//! What the installation used, and what it costs.
//!
//! - [`meter`]: what each application, machine, database, disk and bucket
//!   took, day by day; it stays once the thing is gone.
//!
//! Nothing here asks a payment provider for anything.

pub mod meter;

#[cfg(test)]
mod tests;
