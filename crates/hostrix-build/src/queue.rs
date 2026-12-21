//! The queue of builds.
//!
//! - builds start in the order they were asked for, at most
//!   `max_parallel` at a time (the others wait, and know their place);
//! - a build waiting for an application that gets a newer one is
//!   **superseded**: only the newest commit is worth building, the one
//!   already running goes on;
//! - any build can be **cancelled**: a waiting one leaves the queue, a
//!   running one is stopped through its [`Cancel`];
//! - the state of each build can be followed ([`BuildQueue::watch`]).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::pipeline::{BuildReport, BuildStatus, Cancel};

/// How many finished builds are remembered.
const FINISHED_KEPT: usize = 1000;

/// Where a build is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BuildState {
    /// Waiting; `position` 1 starts next.
    Queued {
        /// Its place in the queue.
        position: usize,
    },
    /// Running.
    Running,
    /// Over.
    Finished {
        /// How it ended.
        status: BuildStatus,
        /// Why, when it did not succeed.
        note: Option<String>,
    },
}

/// The work of a build, given its cancellation.
pub type Job = Box<dyn FnOnce(Cancel) -> Pin<Box<dyn Future<Output = BuildReport> + Send>> + Send>;

struct Entry {
    build: BuildId,
    app: AppId,
    job: Job,
}

struct State {
    max_parallel: usize,
    queued: VecDeque<Entry>,
    running: HashMap<BuildId, (AppId, Cancel)>,
    finished: VecDeque<BuildId>,
    watchers: HashMap<BuildId, watch::Sender<BuildState>>,
}

impl State {
    fn set(&mut self, build: BuildId, state: BuildState) {
        if let Some(tx) = self.watchers.get(&build) {
            tx.send_replace(state.clone());
        }
        if matches!(state, BuildState::Finished { .. }) {
            self.finished.push_back(build);
            while self.finished.len() > FINISHED_KEPT {
                if let Some(old) = self.finished.pop_front() {
                    self.watchers.remove(&old);
                }
            }
        }
    }

    fn renumber(&mut self) {
        let queued: Vec<BuildId> = self.queued.iter().map(|e| e.build).collect();
        for (index, build) in queued.into_iter().enumerate() {
            if let Some(tx) = self.watchers.get(&build) {
                tx.send_if_modified(|state| {
                    let next = BuildState::Queued {
                        position: index + 1,
                    };
                    let changed = *state != next;
                    *state = next;
                    changed
                });
            }
        }
    }
}

/// The queue of builds.
#[derive(Clone)]
pub struct BuildQueue {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for BuildQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.lock();
        f.debug_struct("BuildQueue")
            .field("max_parallel", &state.max_parallel)
            .field("queued", &state.queued.len())
            .field("running", &state.running.len())
            .finish()
    }
}

impl BuildQueue {
    /// A queue running at most `max_parallel` builds at once (at least 1).
    pub fn new(max_parallel: usize) -> Self {
        BuildQueue {
            state: Arc::new(Mutex::new(State {
                max_parallel: max_parallel.max(1),
                queued: VecDeque::new(),
                running: HashMap::new(),
                finished: VecDeque::new(),
                watchers: HashMap::new(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes how many builds run at once; more start at once if room
    /// was made.
    pub fn set_max_parallel(&self, max_parallel: usize) {
        self.lock().max_parallel = max_parallel.max(1);
        self.pump();
    }

    /// Asks for `build` of `app`; `job` runs when its turn comes. A build of
    /// the same application still waiting is superseded.
    pub fn submit<F, Fut>(
        &self,
        build: BuildId,
        app: AppId,
        job: F,
    ) -> HostrixResult<watch::Receiver<BuildState>>
    where
        F: FnOnce(Cancel) -> Fut + Send + 'static,
        Fut: Future<Output = BuildReport> + Send + 'static,
    {
        let rx = {
            let mut state = self.lock();
            if state.watchers.contains_key(&build) {
                return Err(HostrixError::Conflict(format!(
                    "the build {build} was already asked for"
                )));
            }
            let superseded: Vec<BuildId> = state
                .queued
                .iter()
                .filter(|e| e.app == app)
                .map(|e| e.build)
                .collect();
            state.queued.retain(|e| e.app != app);
            for old in superseded {
                state.set(
                    old,
                    BuildState::Finished {
                        status: BuildStatus::Cancelled,
                        note: Some(format!("superseded by the build {build}")),
                    },
                );
            }
            let (tx, rx) = watch::channel(BuildState::Queued {
                position: state.queued.len() + 1,
            });
            state.watchers.insert(build, tx);
            state.queued.push_back(Entry {
                build,
                app,
                job: Box::new(move |cancel| Box::pin(job(cancel))),
            });
            state.renumber();
            rx
        };
        self.pump();
        Ok(rx)
    }

    /// Starts waiting builds while there is room.
    fn pump(&self) {
        loop {
            let (entry, cancel) = {
                let mut state = self.lock();
                if state.running.len() >= state.max_parallel {
                    return;
                }
                let Some(entry) = state.queued.pop_front() else {
                    return;
                };
                let cancel = Cancel::default();
                state
                    .running
                    .insert(entry.build, (entry.app, cancel.clone()));
                state.set(entry.build, BuildState::Running);
                state.renumber();
                (entry, cancel)
            };
            let queue = self.clone();
            let build = entry.build;
            tokio::spawn(async move {
                let job = entry.job;
                // A panicking build is a failed build, not a lost slot.
                let report = tokio::spawn(job(cancel)).await;
                let finished = match report {
                    Ok(report) => BuildState::Finished {
                        status: report.status,
                        note: report.error,
                    },
                    Err(e) => BuildState::Finished {
                        status: BuildStatus::Failed,
                        note: Some(format!("the build crashed: {e}")),
                    },
                };
                {
                    let mut state = queue.lock();
                    state.running.remove(&build);
                    state.set(build, finished);
                }
                queue.pump();
            });
        }
    }

    /// Cancels `build`: removed from the queue when waiting, stopped when
    /// running. Answers whether there was anything to cancel.
    pub fn cancel(&self, build: BuildId) -> bool {
        let mut state = self.lock();
        if let Some((_, cancel)) = state.running.get(&build) {
            cancel.cancel();
            return true;
        }
        let before = state.queued.len();
        state.queued.retain(|e| e.build != build);
        if state.queued.len() == before {
            return false;
        }
        state.set(
            build,
            BuildState::Finished {
                status: BuildStatus::Cancelled,
                note: Some("cancelled while waiting".to_owned()),
            },
        );
        state.renumber();
        true
    }

    /// Where `build` is, when it is known.
    pub fn state(&self, build: BuildId) -> Option<BuildState> {
        self.lock()
            .watchers
            .get(&build)
            .map(|tx| tx.borrow().clone())
    }

    /// Follows the state of `build`.
    pub fn watch(&self, build: BuildId) -> Option<watch::Receiver<BuildState>> {
        self.lock()
            .watchers
            .get(&build)
            .map(watch::Sender::subscribe)
    }

    /// The builds waiting, in order.
    pub fn queued(&self) -> Vec<BuildId> {
        self.lock().queued.iter().map(|e| e.build).collect()
    }

    /// The builds running.
    pub fn running(&self) -> Vec<BuildId> {
        self.lock().running.keys().copied().collect()
    }
}

/// Waits until `rx` says the build is over, and answers how it ended.
pub async fn finished(mut rx: watch::Receiver<BuildState>) -> BuildState {
    let _ = rx
        .wait_for(|state| matches!(state, BuildState::Finished { .. }))
        .await;
    rx.borrow().clone()
}
