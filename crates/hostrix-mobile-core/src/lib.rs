//! What the iOS and Android clients of HOSTRIX share: everything but their
//! screens.
//!
//! ```no_run
//! # async fn example() {
//! use std::sync::Arc;
//! use hostrix_mobile_core::{Action, Core, Credentials, MemoryDevice};
//!
//! // A client gives its own device: Keychain or Keystore, preferences.
//! let core = Core::new(Arc::new(MemoryDevice::new("Max's phone")));
//! core.act(Action::SignIn(Credentials {
//!     url: "https://hostrix.example.com".into(),
//!     email: "me@example.com".into(),
//!     password: "my password".into(),
//!     ..Credentials::default()
//! }))
//! .await;
//! for app in core.state().apps.value.unwrap_or_default() {
//!     println!("{}", app.name);
//! }
//! # }
//! ```
//!
//! - [`State`] is everything the screens show, in one value; [`Core::watch`]
//!   tells when it changes;
//! - an [`Action`] is everything a person can do; [`Core::act`] does it. It
//!   answers nothing: what came of it is in the state;
//! - a [`Device`] is what the core needs of the phone: a safe, settings, a
//!   clock. [`MemoryDevice`] is one that is not real, for tests;
//! - the models are those of [`hostrix_sdk::models`], the calls those of
//!   [`hostrix_sdk::Client`].
//!
//! The password is sent once, to sign in, and never kept. The device then
//! holds an API token of its own, named after it, in its safe: revoking it on
//! the server signs out that device alone. It ends by itself after
//! [`TOKEN_DAYS`] days, and is replaced before when the client is used.
//! What the server answers is kept in memory only.
//!
//! For a client that is not in Rust, actions and state are also JSON
//! ([`Core::act_json`], [`Core::state_json`]); the state never holds a
//! secret.

mod core;
mod device;
mod state;

#[cfg(test)]
mod tests;

pub use crate::core::{Action, Core, Credentials, TOKEN_DAYS};
pub use crate::device::{Device, DeviceError, MemoryDevice};
pub use crate::state::{Link, Loaded, Notice, Opened, Server, SignIn, State};
pub use hostrix_sdk::models;
