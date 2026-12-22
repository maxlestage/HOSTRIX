//! Blue-green: the new release (green) is prepared beside the one serving
//! (blue): every instance started, then checked healthy, then checked again
//! all together; the routes of every domain move to it in one change; blue
//! is kept running, ready, for a while, so that going back is a switch of
//! the routes again, nothing started.
//!
//! What is kept ready is known by this HOSTRIX while it runs: after a
//! restart of the server, a rollback starts the release before again, as
//! with the other strategies.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;

/// A release kept running, ready to take the traffic back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standby {
    /// The release.
    pub release: ReleaseId,
    /// Its version.
    pub version: i64,
    /// Its instances and their ports.
    pub instances: Vec<(InstanceId, u16)>,
    /// When it stops, if nobody went back to it.
    pub until: DateTime<Utc>,
}

/// The releases kept ready, by environment.
#[derive(Debug, Clone)]
pub struct BlueGreen {
    /// How long the release before is kept ready.
    pub keep: Duration,
    standby: Arc<Mutex<HashMap<EnvironmentId, Standby>>>,
}

impl Default for BlueGreen {
    fn default() -> Self {
        BlueGreen::new(Duration::from_secs(30 * 60))
    }
}

impl BlueGreen {
    /// The release before kept ready for `keep`.
    pub fn new(keep: Duration) -> Self {
        BlueGreen {
            keep,
            standby: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<EnvironmentId, Standby>> {
        self.standby.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What `environment` keeps ready.
    pub fn standby(&self, environment: EnvironmentId) -> Option<Standby> {
        self.lock().get(&environment).cloned()
    }

    /// Keeps `standby` ready for `environment`; what it kept before.
    pub(crate) fn keep_ready(
        &self,
        environment: EnvironmentId,
        standby: Standby,
    ) -> Option<Standby> {
        self.lock().insert(environment, standby)
    }

    /// No longer keeps anything ready for `environment`.
    pub(crate) fn take(&self, environment: EnvironmentId) -> Option<Standby> {
        self.lock().remove(&environment)
    }

    /// What is kept past its time, taken out.
    pub(crate) fn expired(&self, now: DateTime<Utc>) -> Vec<Standby> {
        let mut map = self.lock();
        let gone: Vec<EnvironmentId> = map
            .iter()
            .filter(|(_, s)| s.until <= now)
            .map(|(e, _)| *e)
            .collect();
        gone.into_iter().filter_map(|e| map.remove(&e)).collect()
    }
}
