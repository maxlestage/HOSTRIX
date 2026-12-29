//! # HOSTRIX plugins
//!
//! What HOSTRIX adapts to the world outside, and by whom it was written:
//!
//! - [`Registry`]: the adapters built in, by kind and by name (the channels
//!   of the alerts, the destinations of the backups, who issues the
//!   certificates). A name that is not there is refused, never replaced by
//!   another;
//! - [`Plugins`]: the external ones, programs written by others. A plugin
//!   enters the registry through the adapter `plugin` of the channels, and
//!   is a [`Channel`](hostrix_alerts::Channel) like any other.
//!
//! An external plugin runs only when all of this holds, checked again
//! before each run:
//!
//! - its package is **signed** by a publisher the configuration trusts for
//!   this very name, and is whole: the bytes checked are the bytes run;
//! - a person **approved** its exact permissions, and they have not changed;
//! - neither its key, its name nor its version is **revoked**, and nobody
//!   disabled it: a run under way ends at once when that changes;
//! - the **sandbox** ([`Bwrap`]) works: no network, no file of the server, a
//!   limit to its memory and processes. Without it, nothing runs.
//!
//! It makes no request itself: it asks for them, and HOSTRIX makes those it
//! was granted ([`Grants`]), puts the secrets in them, which the plugin
//! never sees, and connects to public addresses only ([`HttpsWeb`]).
//!
//! What was approved and revoked is kept in a file beside the packages, not
//! in the database: a database restored from a backup does not bring back
//! what was stopped.

mod broker;
mod files;
mod host;
mod registry;
mod sandbox;
mod state;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use broker::{Grants, HttpsWeb, Web, WebAnswer, WebRequest, public};
pub use host::{MAX_WAITING, PackageView, PluginView, Plugins, PluginsView, Status};
pub use registry::{
    Adapter, AdapterView, CERTIFICATES, CHANNELS, Context, DESTINATIONS, PluginChannel, Registry,
    adapters, channel_added,
};
pub use sandbox::{Bwrap, Ended, Launch, Pipes, Running, Sandbox};
pub use state::Revocation;

#[cfg(test)]
mod tests;
