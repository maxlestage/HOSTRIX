//! The canary releases under way: how far each is, and what people decide
//! of it. Shared by the deployer, which runs them, and the API.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hostrix_contracts::model::UpstreamStats;
use hostrix_core::id::EnvironmentId;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// How far a canary is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanaryStatus {
    /// The version of its release.
    pub version: i64,
    /// Its share of the traffic, in percent.
    pub percent: u32,
    /// The requests it got at this share.
    pub requests: u64,
    /// Those that failed.
    pub errors: u64,
    /// The 95th percentile of its latency, in milliseconds.
    pub p95_ms: Option<u64>,
}

#[derive(Debug)]
struct Entry {
    status: CanaryStatus,
    decide: watch::Sender<Option<bool>>,
}

/// The canary releases under way, by environment.
#[derive(Debug, Clone, Default)]
pub struct Canaries(Arc<Mutex<HashMap<EnvironmentId, Entry>>>);

/// A canary under way, until dropped.
#[derive(Debug)]
pub struct UnderWay {
    canaries: Canaries,
    environment: EnvironmentId,
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.canaries.lock().remove(&self.environment);
    }
}

impl UnderWay {
    /// Says how far it is.
    pub fn at(&self, percent: u32, seen: &UpstreamStats) {
        if let Some(entry) = self.canaries.lock().get_mut(&self.environment) {
            entry.status.percent = percent;
            entry.status.requests = seen.requests;
            entry.status.errors = seen.errors;
            entry.status.p95_ms = seen.p95_ms();
        }
    }
}

impl Canaries {
    fn lock(&self) -> MutexGuard<'_, HashMap<EnvironmentId, Entry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The canary `version` of `environment` starts; what people decide of
    /// it comes through the receiver (`true`: all the traffic; `false`:
    /// back).
    pub fn start(
        &self,
        environment: EnvironmentId,
        version: i64,
    ) -> (UnderWay, watch::Receiver<Option<bool>>) {
        let (decide, decided) = watch::channel(None);
        self.lock().insert(
            environment,
            Entry {
                status: CanaryStatus {
                    version,
                    ..CanaryStatus::default()
                },
                decide,
            },
        );
        let guard = UnderWay {
            canaries: self.clone(),
            environment,
        };
        (guard, decided)
    }

    /// The canary under way in `environment`, if any.
    pub fn status(&self, environment: EnvironmentId) -> Option<CanaryStatus> {
        self.lock().get(&environment).map(|e| e.status.clone())
    }

    /// Decides of the canary of `environment`: all the traffic, or back;
    /// `false` when none is under way.
    pub fn decide(&self, environment: EnvironmentId, promote: bool) -> bool {
        self.lock()
            .get(&environment)
            .is_some_and(|canary| canary.decide.send(Some(promote)).is_ok())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_decision_needs_a_canary_under_way() {
        let canaries = Canaries::default();
        let environment = EnvironmentId::new();
        assert!(!canaries.decide(environment, true));
        let (guard, decided) = canaries.start(environment, 7);
        let seen = UpstreamStats {
            requests: 12,
            errors: 1,
            buckets: vec![12],
        };
        guard.at(25, &seen);
        let status = canaries.status(environment).unwrap();
        assert_eq!((status.version, status.percent), (7, 25));
        assert_eq!((status.requests, status.p95_ms), (12, Some(5)));
        assert!(canaries.decide(environment, false));
        assert_eq!(*decided.borrow(), Some(false));
        drop(guard);
        assert_eq!(canaries.status(environment), None);
    }
}
