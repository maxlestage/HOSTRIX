//! # Hostrix hostrix-security
//!
//! What a build is made of, and what follows from it:
//!
//! - [`parts`]: the libraries a project asks for, in the versions its lock
//!   files name (npm, pnpm, Yarn, Cargo, Go, pip, Poetry, uv, Pipenv);
//!   nothing is executed, nothing is asked of the network;
//! - [`advisories`]: the vulnerabilities known in them, behind an interface
//!   ([`advisories::Advisories`]): [`osv::Osv`] asks <https://osv.dev>, whose
//!   database gathers those of GitHub, of RustSec, of Go and of PyPI;
//!   [`advisories::Simulated`] answers from memory;
//! - [`watch`]: what runs, looked up each night; what is new is told, unless
//!   the application was said to live with it;
//! - [`forward`]: the audit log, sent on as it is written, signed;
//! - [`anomalies`]: what people and programs never do, in the audit log;
//! - [`incidents`]: what is seen put together, and contained by people;
//! - [`compliance`]: what the installation asks of itself, checked;
//! - [`bill`]: the same list, written as others read it (CycloneDX), and
//!   what made the build (SLSA provenance), signed.

pub mod advisories;
pub mod anomalies;
pub mod bill;
pub mod compliance;
pub mod forward;
pub mod incidents;
pub mod osv;
pub mod parts;
pub mod watch;

#[cfg(test)]
mod tests;
