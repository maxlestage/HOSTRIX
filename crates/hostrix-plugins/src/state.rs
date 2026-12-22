//! What persons decided about the plugins: what was approved, stopped and
//! revoked, in one file, `state.json`.
//!
//! What runs is decided from the memory, which every run watches. A right
//! given is written before it counts; one taken back counts before it is
//! written: at no moment does a plugin run that a restart would stop, nor
//! does a disk that refuses the write keep one running.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::UserId;
use hostrix_core::names::is_slug;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_plugin_protocol::version_numbers;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, watch};

const FORMAT: u32 = 1;
/// What the file may weigh: far more than it ever does.
const MAX_STATE: u64 = 16 * 1024 * 1024;

/// What identifies the package of a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Id {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) digest: String,
    pub(crate) key: String,
}

/// A plugin approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Installed {
    pub(crate) version: String,
    /// The package: what was approved is this one, no other of its version.
    pub(crate) digest: String,
    pub(crate) key: String,
    pub(crate) publisher: String,
    /// Those approved, with the hosts as they were then.
    pub(crate) permissions: Vec<String>,
    pub(crate) enabled: bool,
    pub(crate) by: UserId,
    pub(crate) at: DateTime<Utc>,
}

impl Installed {
    pub(crate) fn id(&self, name: &str) -> Id {
        Id {
            name: name.to_owned(),
            version: self.version.clone(),
            digest: self.digest.clone(),
            key: self.key.clone(),
        }
    }
}

/// The highest version ever installed of a plugin: going back to an older
/// one, whose faults are known, must be asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Highest {
    pub(crate) version: String,
    pub(crate) digest: String,
}

/// Something that will not run again on this server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revocation {
    /// `key:<64 hexadecimal digits>`, `plugin:<name>` or
    /// `version:<name>@<N.N.N>`.
    pub what: String,
    /// Why, for who reads it later.
    pub reason: String,
    /// Who decided.
    pub by: UserId,
    /// When.
    pub at: DateTime<Utc>,
}

/// What a person may revoke, as it is kept.
pub(crate) fn revocable(what: &str) -> HostrixResult<String> {
    let what = what.trim();
    let known = match what.split_once(':') {
        Some(("key", key)) => is_hex(key),
        Some(("plugin", name)) => is_slug(name),
        Some(("version", version)) => version
            .split_once('@')
            .is_some_and(|(name, number)| is_slug(name) && version_numbers(number).is_some()),
        _ => false,
    };
    if known {
        // A key may be copied in capitals; the names have none.
        Ok(what.to_ascii_lowercase())
    } else {
        Err(HostrixError::invalid(
            "what is revoked is written `key:` and its 64 hexadecimal digits, `plugin:NAME` or \
             `version:NAME@N.N.N`",
        ))
    }
}

/// Whether `text` is a SHA-256 or a public key, in hexadecimal.
pub(crate) fn is_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    format: u32,
    pub(crate) installed: BTreeMap<String, Installed>,
    pub(crate) highest: BTreeMap<String, Highest>,
    pub(crate) revoked: Vec<Revocation>,
}

impl State {
    /// What `bytes` say. All or nothing: half of it could be the half
    /// without the revocations.
    fn read(bytes: &[u8]) -> HostrixResult<Self> {
        let state: State = serde_json::from_slice(bytes)
            .map_err(|e| HostrixError::invalid(format!("it does not read: {e}")))?;
        let right = state.format == FORMAT
            && state.installed.iter().all(|(name, installed)| {
                // The digest names a file.
                is_slug(name)
                    && is_hex(&installed.digest)
                    && is_hex(&installed.key)
                    && version_numbers(&installed.version).is_some()
            })
            && state
                .highest
                .values()
                .all(|highest| version_numbers(&highest.version).is_some())
            && state.revoked.iter().all(|r| revocable(&r.what).is_ok());
        right
            .then_some(state)
            .ok_or_else(|| HostrixError::invalid("it was not written by this HOSTRIX"))
    }

    /// Why the package `id` is revoked, when it is.
    pub(crate) fn revoked(&self, id: &Id) -> Option<String> {
        let (key, name) = (format!("key:{}", id.key), format!("plugin:{}", id.name));
        let version = format!("version:{}@{}", id.name, id.version);
        self.revoked.iter().find_map(|revocation| {
            let what = match revocation.what.to_ascii_lowercase() {
                what if what == key => "the key it is signed with",
                what if what == name => "the plugin",
                what if what == version => "this version",
                _ => return None,
            };
            Some(format!("{what} is revoked: {}", revocation.reason))
        })
    }

    /// Why the package `id` may not run now, when it may not.
    pub(crate) fn refuses(&self, id: &Id) -> Option<String> {
        if let Some(why) = self.revoked(id) {
            return Some(why);
        }
        match self.installed.get(&id.name) {
            Some(installed) if installed.digest != id.digest => {
                Some("another version replaces it".to_owned())
            }
            Some(installed) if installed.enabled => None,
            Some(_) => Some("it is disabled".to_owned()),
            None => Some("it is not installed".to_owned()),
        }
    }

    pub(crate) fn add(&mut self, revocation: &Revocation) {
        if !self.revoked.iter().any(|r| r.what == revocation.what) {
            self.revoked.push(revocation.clone());
        }
    }
}

/// The state, in memory and on the disk.
#[derive(Debug)]
pub(crate) struct Store {
    file: PathBuf,
    held: watch::Sender<Arc<State>>,
    /// One writer at a time. Whether the memory holds something the file
    /// does not.
    unsaved: Mutex<bool>,
    unreadable: Option<String>,
}

impl Store {
    /// The state kept in `dir`. A file that does not read is no error: no
    /// plugin runs, and it is left as it is for a person to look at.
    pub(crate) fn open(dir: &Path) -> Self {
        let file = dir.join("state.json");
        let read = match crate::files::read(&file, MAX_STATE) {
            Err(e) if e.kind() == hostrix_core::error::ErrorKind::NotFound => Ok(State {
                format: FORMAT,
                ..State::default()
            }),
            read => read.and_then(|bytes| State::read(&bytes)),
        };
        let (state, unreadable) = match read {
            Ok(state) => (state, None),
            Err(error) => {
                let why = format!(
                    "no plugin runs: {}: {error}. Put it right, or put it aside and approve the \
                     plugins again, then restart hostrixd",
                    file.display()
                );
                tracing::error!("{why}");
                (State::default(), Some(why))
            }
        };
        Store {
            file,
            held: watch::Sender::new(Arc::new(state)),
            unsaved: Mutex::new(false),
            unreadable,
        }
    }

    /// Why no plugin runs, when what was decided is not known.
    pub(crate) fn unreadable(&self) -> Option<&str> {
        self.unreadable.as_deref()
    }

    /// `Unavailable` when what was decided is not known: nothing more is
    /// decided, the file would be lost.
    pub(crate) fn readable(&self) -> HostrixResult<()> {
        match &self.unreadable {
            Some(why) => Err(HostrixError::Unavailable(why.clone())),
            None => Ok(()),
        }
    }

    pub(crate) fn now(&self) -> Arc<State> {
        self.held.borrow().clone()
    }

    pub(crate) fn watch(&self) -> watch::Receiver<Arc<State>> {
        self.held.subscribe()
    }

    async fn write(&self, state: &State) -> HostrixResult<()> {
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| HostrixError::other(format!("the state does not write: {e}")))?;
        let file = self.file.clone();
        crate::host::blocking(move || crate::files::write(&file, &bytes)).await
    }

    /// Gives a right: `change`, once `check` says that it may be, written
    /// first and in force after.
    pub(crate) async fn grant(
        &self,
        check: impl Fn(&State) -> HostrixResult<()>,
        change: impl Fn(&mut State),
    ) -> HostrixResult<()> {
        self.readable()?;
        let mut unsaved = self.unsaved.lock().await;
        let mut next = State::clone(&self.now());
        check(&next)?;
        change(&mut next);
        self.write(&next).await?;
        *unsaved = false;
        // Made again on what is held now: what was taken back while the
        // file was written stays so.
        self.held.send_modify(|held| change(Arc::make_mut(held)));
        Ok(())
    }

    /// Takes a right back: `change` is in force when this returns, for the
    /// runs under way too. To follow by [`Store::keep`].
    pub(crate) fn stop(&self, change: &impl Fn(&mut State)) {
        self.held.send_modify(|held| change(Arc::make_mut(held)));
    }

    /// Writes `change`, already in force, and all that was not written yet.
    pub(crate) async fn keep(&self, change: &impl Fn(&mut State)) -> HostrixResult<()> {
        self.readable()?;
        let mut unsaved = self.unsaved.lock().await;
        // Again: a right being given meanwhile may have undone it, and who
        // stops has the last word.
        self.stop(change);
        *unsaved = true;
        self.write(&self.now()).await?;
        *unsaved = false;
        Ok(())
    }

    /// Writes what could not be written before, if anything.
    pub(crate) async fn catch_up(&self) -> HostrixResult<()> {
        let mut unsaved = self.unsaved.lock().await;
        if *unsaved {
            self.write(&self.now()).await?;
            *unsaved = false;
        }
        Ok(())
    }
}
