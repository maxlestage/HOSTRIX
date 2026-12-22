//! What the core asks of the phone or the tablet it runs on.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};

/// Why the device did not do what was asked: the safe is locked, there is no
/// room left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceError(pub String);

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeviceError {}

/// The device. A client gives the real one: the Keychain and the
/// preferences on iOS, the Keystore and the preferences on Android.
///
/// Two places, never mixed: the **safe** holds the tokens and nothing else
/// reads it; the **settings** are plain text and never hold a secret.
pub trait Device: Send + Sync {
    /// What the device is called (« Max's phone »): the name of its token on
    /// the server, to know which one to revoke when it is lost.
    fn name(&self) -> String;

    /// Puts `secret` in the safe under `key`, over what was there.
    fn keep_secret(&self, key: &str, secret: &str) -> Result<(), DeviceError>;

    /// What the safe holds under `key`.
    fn secret(&self, key: &str) -> Result<Option<String>, DeviceError>;

    /// Takes what is under `key` out of the safe.
    fn forget_secret(&self, key: &str) -> Result<(), DeviceError>;

    /// Writes the settings, over the ones before.
    fn keep_settings(&self, settings: &str) -> Result<(), DeviceError>;

    /// The settings, as they were last written.
    fn settings(&self) -> Option<String>;

    /// The time.
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Default)]
struct Held {
    safe: BTreeMap<String, String>,
    settings: Option<String>,
    locked: bool,
    ahead: chrono::Duration,
}

/// A device that is not one: everything in memory, for the tests of the
/// clients and of this crate.
#[derive(Default)]
pub struct MemoryDevice {
    name: String,
    held: Mutex<Held>,
}

impl MemoryDevice {
    /// A device of that name, new.
    pub fn new(name: &str) -> Self {
        MemoryDevice {
            name: name.to_owned(),
            held: Mutex::default(),
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Locks the safe, as a phone does, or opens it again.
    pub fn lock_safe(&self, locked: bool) {
        self.held().locked = locked;
    }

    /// Puts the clock of the device this far ahead.
    pub fn go_ahead(&self, by: chrono::Duration) {
        self.held().ahead = by;
    }

    /// How many secrets the safe holds.
    pub fn secrets(&self) -> usize {
        self.held().safe.len()
    }
}

fn open(held: &Held) -> Result<(), DeviceError> {
    if held.locked {
        return Err(DeviceError("the safe of the device is locked".into()));
    }
    Ok(())
}

impl Device for MemoryDevice {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn keep_secret(&self, key: &str, secret: &str) -> Result<(), DeviceError> {
        let mut held = self.held();
        open(&held)?;
        held.safe.insert(key.to_owned(), secret.to_owned());
        Ok(())
    }

    fn secret(&self, key: &str) -> Result<Option<String>, DeviceError> {
        let held = self.held();
        open(&held)?;
        Ok(held.safe.get(key).cloned())
    }

    fn forget_secret(&self, key: &str) -> Result<(), DeviceError> {
        let mut held = self.held();
        open(&held)?;
        held.safe.remove(key);
        Ok(())
    }

    fn keep_settings(&self, settings: &str) -> Result<(), DeviceError> {
        self.held().settings = Some(settings.to_owned());
        Ok(())
    }

    fn settings(&self) -> Option<String> {
        self.held().settings.clone()
    }

    fn now(&self) -> DateTime<Utc> {
        Utc::now() + self.held().ahead
    }
}
