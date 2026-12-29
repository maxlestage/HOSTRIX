//! # Hostrix hostrix-supervisor
//!
//! Keeps the instances of the applications alive:
//!
//! - an instance that ends without being asked to (a **crash**, whatever
//!   its exit code) is started again, exactly as it was (same
//!   [`InstanceSpec`], same port), after a delay that **doubles** with each
//!   crash in a row: 1 s, 2 s, 4 s… up to a minute by default
//!   ([`Policy::delay`]); once an instance has run long enough
//!   ([`Policy::stable_after`]), its next crash starts from the shortest
//!   delay again;
//! - an instance that crashes [`Policy::loop_crashes`] times within
//!   [`Policy::loop_window`] is in a **crash loop**: the supervisor stops
//!   restarting it and publishes `crash_loop`, for a person (or the
//!   automatic rollback) to act; restarting it more would only burn the
//!   server;
//! - an instance stopped on purpose is no longer supervised:
//!   [`Supervisor::unwatch`] comes before the stop, and a `Stopped` state
//!   is never restarted.
//!
//! The decisions ([`History`]) are pure and tested on their own; the
//! [`Supervisor`] applies them to [`Instances`], one pass at a time
//! ([`Supervisor::check`]) or in a loop ([`Supervisor::run`]).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::model::{InstanceSpec, InstanceState};
use hostrix_contracts::ports::LogSink;
use hostrix_core::clock::Clock;
use hostrix_core::id::{AppId, InstanceId};
use hostrix_runtime::Instances;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

/// How the supervisor restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// The delay before the first restart.
    pub initial_delay: Duration,
    /// The longest delay.
    pub max_delay: Duration,
    /// After how long running an instance counts as stable: its next crash
    /// waits [`Policy::initial_delay`] again.
    pub stable_after: Duration,
    /// How many crashes within [`Policy::loop_window`] make a crash loop.
    pub loop_crashes: u32,
    /// The window of the crash loop.
    pub loop_window: Duration,
    /// How often the instances are looked at.
    pub check_every: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(60),
            stable_after: Duration::from_secs(120),
            loop_crashes: 5,
            loop_window: Duration::from_secs(300),
            check_every: Duration::from_secs(1),
        }
    }
}

impl Policy {
    /// The delay before restart number `attempt` (1 for the first): the
    /// initial delay, doubled each time, never above the longest.
    pub fn delay(&self, attempt: u32) -> Duration {
        let doublings = attempt.saturating_sub(1).min(31);
        self.initial_delay
            .saturating_mul(1u32 << doublings)
            .min(self.max_delay)
    }
}

/// What to do with an instance that crashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Start it again after `after`.
    Restart {
        /// Its restart in a row.
        attempt: u32,
        /// The delay.
        after: Duration,
    },
    /// Leave it: it is in a crash loop. A background process, that nothing
    /// replaces, is started again all the same, later.
    GiveUp {
        /// The crashes within the window.
        crashes: u32,
    },
}

/// The crashes of one instance.
#[derive(Debug, Clone)]
pub struct History {
    crashes: VecDeque<Instant>,
    attempt: u32,
    started: Instant,
}

impl History {
    /// An instance started at `now`.
    pub fn new(now: Instant) -> Self {
        History {
            crashes: VecDeque::new(),
            attempt: 0,
            started: now,
        }
    }

    /// It started again at `now`.
    pub fn started(&mut self, now: Instant) {
        self.started = now;
    }

    /// It crashed at `now`: what to do.
    pub fn crashed(&mut self, now: Instant, policy: &Policy) -> Decision {
        if now.saturating_duration_since(self.started) >= policy.stable_after {
            self.attempt = 0;
        }
        self.crashes.push_back(now);
        while self
            .crashes
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > policy.loop_window)
        {
            self.crashes.pop_front();
        }
        let crashes = u32::try_from(self.crashes.len()).unwrap_or(u32::MAX);
        if crashes >= policy.loop_crashes {
            return Decision::GiveUp { crashes };
        }
        self.attempt = self.attempt.saturating_add(1);
        Decision::Restart {
            attempt: self.attempt,
            after: policy.delay(self.attempt),
        }
    }
}

/// Where a supervised instance is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Running, or starting: looked at.
    Watching,
    /// Crashed, waiting for its restart.
    Restarting,
    /// In a crash loop: left as it is.
    GaveUp,
}

/// A supervised instance, as shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Supervised {
    /// The instance.
    pub instance: InstanceId,
    /// Its application.
    pub app: AppId,
    /// Where it is.
    pub phase: Phase,
    /// Its restart in a row (0 before any crash).
    pub attempt: u32,
}

struct Entry {
    spec: InstanceSpec,
    history: History,
    phase: Phase,
    restart_at: Option<Instant>,
    /// A background process: whether its crash loop was said.
    said: bool,
}

impl Entry {
    fn view(&self) -> Supervised {
        Supervised {
            instance: self.spec.instance,
            app: self.spec.app,
            phase: self.phase,
            attempt: self.history.attempt,
        }
    }
}

/// Restarts the instances that crash.
#[derive(Clone)]
pub struct Supervisor {
    instances: Instances,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    logs: Arc<dyn LogSink>,
    policy: Policy,
    entries: Arc<Mutex<HashMap<InstanceId, Entry>>>,
}

impl std::fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supervisor")
            .field("policy", &self.policy)
            .field("supervised", &self.lock().len())
            .finish_non_exhaustive()
    }
}

impl Supervisor {
    /// Supervises instances of `instances`, by `policy`.
    pub fn new(
        instances: Instances,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
        logs: Arc<dyn LogSink>,
        policy: Policy,
    ) -> Self {
        Supervisor {
            instances,
            events,
            clock,
            logs,
            policy,
            entries: Arc::default(),
        }
    }

    /// Its policy.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<InstanceId, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Supervises the instance of `spec`, just started.
    pub fn watch(&self, spec: InstanceSpec) {
        let entry = Entry {
            history: History::new(Instant::now()),
            spec,
            phase: Phase::Watching,
            restart_at: None,
            said: false,
        };
        self.lock().insert(entry.spec.instance, entry);
    }

    /// No longer supervises `id` (it is about to be stopped); whether it
    /// was.
    pub fn unwatch(&self, id: InstanceId) -> bool {
        self.lock().remove(&id).is_some()
    }

    /// No longer supervises the instances of `app`.
    pub fn unwatch_app(&self, app: AppId) -> usize {
        let mut entries = self.lock();
        let before = entries.len();
        entries.retain(|_, e| e.spec.app != app);
        before - entries.len()
    }

    /// The supervised instance `id`.
    pub fn get(&self, id: InstanceId) -> Option<Supervised> {
        self.lock().get(&id).map(Entry::view)
    }

    /// The supervised instances, of every application.
    pub fn all(&self) -> Vec<Supervised> {
        let mut all: Vec<Supervised> = self.lock().values().map(Entry::view).collect();
        all.sort_by_key(|s| (s.app, s.instance));
        all
    }

    /// Gives a crash-looping instance another chance: it is started again
    /// at once, its crashes forgotten. Whether it was given up.
    pub fn retry(&self, id: InstanceId) -> bool {
        let mut entries = self.lock();
        match entries.get_mut(&id) {
            Some(entry) if entry.phase == Phase::GaveUp => {
                entry.history = History::new(Instant::now());
                entry.phase = Phase::Restarting;
                entry.restart_at = Some(Instant::now());
                true
            }
            _ => false,
        }
    }

    fn publish(&self, app: AppId, kind: EventKind) {
        self.events
            .publish(Event::new(self.clock.as_ref(), Some(app), kind));
    }

    /// Records a crash of `id` and decides.
    fn crashed(&self, id: InstanceId, why: &str) {
        let now = Instant::now();
        let mut alert = None;
        let (app, decision) = {
            let mut entries = self.lock();
            let Some(entry) = entries.get_mut(&id) else {
                return;
            };
            let mut decision = entry.history.crashed(now, &self.policy);
            // The release before is not better for it, and the others of the
            // application are well: said once, and tried again.
            if let Some(process) = entry.spec.process() {
                match decision {
                    Decision::Restart { attempt: 1, .. } => entry.said = false,
                    Decision::Restart { .. } => {}
                    Decision::GiveUp { crashes } => {
                        if !std::mem::replace(&mut entry.said, true) {
                            alert = Some(format!(
                                "the background process {process} stops as soon as it starts \
                                 ({crashes} times): its logs say why. It is still started \
                                 again, less often"
                            ));
                        }
                        decision = Decision::Restart {
                            attempt: entry.history.attempt,
                            after: self.policy.loop_window,
                        };
                    }
                }
            }
            match decision {
                Decision::Restart { after, .. } => {
                    entry.phase = Phase::Restarting;
                    entry.restart_at = Some(now + after);
                }
                Decision::GiveUp { .. } => {
                    entry.phase = Phase::GaveUp;
                    entry.restart_at = None;
                }
            }
            (entry.spec.app, decision)
        };
        if let Some(message) = alert {
            tracing::error!(%app, instance = %id, %message);
            let severity = Severity::Critical;
            self.publish(app, EventKind::Alert { severity, message });
        }
        match decision {
            Decision::Restart { attempt, after } => {
                tracing::warn!(%app, instance = %id, attempt, delay = ?after, why, "instance crashed: restarting");
                self.publish(
                    app,
                    EventKind::InstanceRestarting {
                        instance: id,
                        attempt,
                        delay_ms: u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
                    },
                );
            }
            Decision::GiveUp { crashes } => {
                tracing::error!(%app, instance = %id, crashes, why, "crash loop: no more restarts");
                self.publish(
                    app,
                    EventKind::CrashLoop {
                        instance: id,
                        crashes,
                        window_secs: self.policy.loop_window.as_secs(),
                    },
                );
            }
        }
    }

    /// One pass: notices the crashes, and starts again the instances whose
    /// delay is over.
    pub async fn check(&self) {
        let now = Instant::now();
        let (watching, due): (Vec<InstanceId>, Vec<InstanceSpec>) = {
            let entries = self.lock();
            let watching = entries
                .values()
                .filter(|e| e.phase == Phase::Watching)
                .map(|e| e.spec.instance)
                .collect();
            let due = entries
                .values()
                .filter(|e| e.phase == Phase::Restarting && e.restart_at.is_some_and(|t| t <= now))
                .map(|e| e.spec.clone())
                .collect();
            (watching, due)
        };

        for id in watching {
            match self.instances.refresh(id).await {
                Ok(instance) => match instance.status.state {
                    InstanceState::Crashed => self.crashed(id, "the process ended"),
                    // Stopped on purpose, without unwatch: nothing to do.
                    InstanceState::Stopped => {
                        self.unwatch(id);
                    }
                    _ => {}
                },
                Err(error) => {
                    tracing::debug!(instance = %id, %error, "instance not refreshed");
                }
            }
        }

        for spec in due {
            let id = spec.instance;
            // Unwatched while waiting: it is no longer ours to start.
            if !self.lock().contains_key(&id) {
                continue;
            }
            match self.instances.start(&spec, self.logs.as_ref()).await {
                Ok(_) => {
                    if let Some(entry) = self.lock().get_mut(&id) {
                        entry.phase = Phase::Watching;
                        entry.restart_at = None;
                        entry.history.started(Instant::now());
                    }
                    if spec.process().is_some() {
                        let _ = self.instances.health(id, true);
                    }
                    tracing::info!(app = %spec.app, instance = %id, "instance started again");
                }
                Err(error) => self.crashed(id, &format!("it did not start again: {error}")),
            }
        }
    }

    /// Checks every [`Policy::check_every`] until `stop` turns true.
    pub async fn run(self, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(self.policy.check_every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                // A dropped sender stops too.
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            self.check().await;
        }
    }
}

#[cfg(test)]
mod tests;
