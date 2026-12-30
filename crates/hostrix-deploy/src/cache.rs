//! What a deployment does not do twice, and how many build at once.
//!
//! - **Detection**: the plan and the needs of a project depend on its files
//!   only, that is on the tree of its commit. They are kept for the last
//!   [`DETECTIONS_KEPT`] trees: a redeployment, or a commit that changes no
//!   file (a merge, a revert of a revert), does not read the project again.
//! - **Builds**: a build is made from the tree of its commit and from every
//!   setting that shapes it (the plan, the mode, the runtimes, the versions
//!   of the secrets the build sees, the version of HOSTRIX). Their
//!   [`fingerprint`] is recorded; a later deployment with the same one
//!   reuses the artifact, once checked, instead of building again.
//! - **Parallel builds**: at most `builds.max_parallel` at once on the
//!   server; the others wait for a slot, and say so in their log.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::model::ExecutionMode;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::EnvironmentId;
use hostrix_detector::needs::Needs;
use hostrix_manifest::plan::Plan;
use sha2::{Digest, Sha256};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How many detections are kept, the most recent ones.
pub const DETECTIONS_KEPT: usize = 64;

/// The detections kept, and the slots of the builds.
#[derive(Debug, Clone)]
pub struct Caches {
    detections: Arc<Mutex<VecDeque<(String, Plan, Needs)>>>,
    slots: Arc<Semaphore>,
    max_parallel: usize,
    again: Arc<Mutex<BTreeSet<EnvironmentId>>>,
}

/// An environment that waits to be built again.
#[derive(Debug)]
pub struct Again {
    of: EnvironmentId,
    all: Arc<Mutex<BTreeSet<EnvironmentId>>>,
}

impl Drop for Again {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(&self.of);
    }
}

impl Default for Caches {
    fn default() -> Self {
        Self::new(2)
    }
}

impl Caches {
    /// Caches letting `max_parallel` builds run at once (at least 1).
    pub fn new(max_parallel: usize) -> Self {
        let max_parallel = max_parallel.max(1);
        Caches {
            detections: Arc::default(),
            slots: Arc::new(Semaphore::new(max_parallel)),
            max_parallel,
            again: Arc::default(),
        }
    }

    /// `environment` waits to be built again, until this is dropped; `None`:
    /// it already does, and once is enough.
    pub fn again(&self, environment: EnvironmentId) -> Option<Again> {
        let mut all = self.again.lock().unwrap_or_else(PoisonError::into_inner);
        all.insert(environment).then(|| Again {
            of: environment,
            all: Arc::clone(&self.again),
        })
    }

    /// How many builds may run at once.
    pub fn max_parallel(&self) -> usize {
        self.max_parallel
    }

    /// How many builds run now.
    pub fn building(&self) -> usize {
        self.max_parallel - self.slots.available_permits()
    }

    /// Waits for a slot to build; it is given back when the permit drops.
    pub async fn build_slot(&self) -> HostrixResult<OwnedSemaphorePermit> {
        Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|e| HostrixError::other(format!("the build slots are closed: {e}")))
    }

    /// The plan and the needs read from `tree`, if they are kept.
    pub fn detection(&self, tree: &str) -> Option<(Plan, Needs)> {
        if tree.is_empty() {
            return None;
        }
        let mut kept = self
            .detections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let at = kept.iter().position(|(t, _, _)| t == tree)?;
        let entry = kept.remove(at)?;
        let found = (entry.1.clone(), entry.2.clone());
        kept.push_front(entry);
        Some(found)
    }

    /// Keeps the plan and the needs read from `tree`.
    pub fn remember(&self, tree: &str, plan: &Plan, needs: &Needs) {
        if tree.is_empty() {
            return;
        }
        let mut kept = self
            .detections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        kept.retain(|(t, _, _)| t != tree);
        kept.push_front((tree.to_owned(), plan.clone(), needs.clone()));
        kept.truncate(DETECTIONS_KEPT);
    }
}

/// What of a plan makes no difference to what is built: what explains it, and
/// what is only read to put a release online and to keep it there. A setting
/// that is not said here shapes the build.
const NOT_BUILT: &[&str] = &[
    "origins",
    "warnings",
    "confidence",
    "instances",
    "health",
    "build_limits",
    "run_limits",
    "volumes",
    "before",
    "workers",
    "in_previews",
    "expected_env",
    "deploy_branch",
    "auto_deploy",
    "strategy",
    "routing",
    "edge",
    "access",
    "placement",
    "triggers",
    "sleep_after_secs",
    "canary",
    "migrations",
];

/// What a build is made from, as a SHA-256: the `tree` of its commit, the
/// `plan` (but what makes no difference to what is built), the
/// `mode`, the `runtimes` it uses, the `secrets` it sees (names and
/// versions, never values) and the version of HOSTRIX.
pub fn fingerprint(
    tree: &str,
    plan: &Plan,
    mode: ExecutionMode,
    runtimes: &str,
    secrets: &[(String, i64)],
) -> String {
    let mut shaping = serde_json::to_value(plan).unwrap_or_default();
    if let Some(fields) = shaping.as_object_mut() {
        for other in NOT_BUILT {
            fields.remove(*other);
        }
    }
    let mut hasher = Sha256::new();
    for part in [
        "hostrix-build-1",
        env!("CARGO_PKG_VERSION"),
        tree,
        &shaping.to_string(),
        &format!("{mode:?}"),
        runtimes,
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    for (name, version) in secrets {
        hasher.update(name.as_bytes());
        hasher.update(b"=");
        hasher.update(version.to_string().as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;

    fn plan() -> Plan {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("hostrix.toml"),
            "[app]\nstack = \"python\"\n[build]\ncommand = \"true\"\n[run]\ncommand = \"python3 -m http.server\"\n",
        )
        .unwrap();
        hostrix_manifest::plan::plan_for(dir.path()).unwrap()
    }

    #[test]
    fn what_shapes_a_build_changes_its_fingerprint_what_explains_it_does_not() {
        let plan = plan();
        let tree = "a".repeat(40);
        let secrets = vec![("API_TOKEN".to_owned(), 1)];
        let of = |tree: &str, plan: &Plan, mode, runtimes: &str, secrets: &[(String, i64)]| {
            fingerprint(tree, plan, mode, runtimes, secrets)
        };
        let base = of(&tree, &plan, ExecutionMode::Native, "python 3.13", &secrets);
        assert_eq!(base.len(), 64);
        assert_eq!(
            base,
            of(&tree, &plan, ExecutionMode::Native, "python 3.13", &secrets)
        );

        // Each is a setting of the plan: one renamed would shape it again.
        let fields = serde_json::to_value(&plan).unwrap();
        for name in NOT_BUILT {
            assert!(fields.get(name).is_some(), "{name}");
        }
        let mut explained = plan.clone();
        // A secret accepted and given to the instances alone, a volume, a
        // worker, another instance: nothing to build again.
        explained.expected_env.insert("APP_KEYS".into());
        explained.instances = 3;
        explained.sleep_after_secs = Some(900);
        explained.warnings.push("a note".into());
        explained.confidence = 3;
        explained.origins.clear();
        assert_eq!(
            base,
            of(
                &tree,
                &explained,
                ExecutionMode::Native,
                "python 3.13",
                &secrets
            )
        );

        let mut built_otherwise = plan.clone();
        built_otherwise.build = Some("make".into());
        let mut with_env = plan.clone();
        with_env.build_env.insert("A".into(), "1".into());
        let rotated = vec![("API_TOKEN".to_owned(), 2)];
        for other in [
            of(
                &"b".repeat(40),
                &plan,
                ExecutionMode::Native,
                "python 3.13",
                &secrets,
            ),
            of(
                &tree,
                &built_otherwise,
                ExecutionMode::Native,
                "python 3.13",
                &secrets,
            ),
            of(
                &tree,
                &with_env,
                ExecutionMode::Native,
                "python 3.13",
                &secrets,
            ),
            of(
                &tree,
                &plan,
                ExecutionMode::Container,
                "python 3.13",
                &secrets,
            ),
            of(&tree, &plan, ExecutionMode::Native, "python 3.14", &secrets),
            of(&tree, &plan, ExecutionMode::Native, "python 3.13", &rotated),
            of(&tree, &plan, ExecutionMode::Native, "python 3.13", &[]),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn detections_are_kept_for_the_latest_trees() {
        let caches = Caches::default();
        let plan = plan();
        let needs = Needs::default();
        assert!(caches.detection("").is_none());
        caches.remember("", &plan, &needs);
        for n in 0..=DETECTIONS_KEPT {
            caches.remember(&format!("{n:040}"), &plan, &needs);
        }
        // The first one went, the others stay.
        assert!(caches.detection(&format!("{:040}", 0)).is_none());
        let (found, _) = caches.detection(&format!("{:040}", 1)).unwrap();
        assert_eq!(found, plan);
        // Used: kept longer than the others.
        caches.remember(&"x".repeat(40), &plan, &needs);
        assert!(caches.detection(&format!("{:040}", 1)).is_some());
        assert!(caches.detection(&format!("{:040}", 2)).is_none());
    }

    #[tokio::test]
    async fn at_most_max_parallel_builds_at_once() {
        let caches = Caches::new(2);
        assert_eq!(Caches::new(0).max_parallel(), 1);
        let first = caches.build_slot().await.unwrap();
        let _second = caches.build_slot().await.unwrap();
        assert_eq!(caches.building(), 2);
        let third = {
            let caches = caches.clone();
            tokio::spawn(async move { caches.build_slot().await.unwrap() })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!third.is_finished(), "a third waits");
        drop(first);
        let _third = tokio::time::timeout(Duration::from_secs(5), third)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(caches.building(), 2);
    }
}
