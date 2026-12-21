//! # HOSTRIX scheduler
//!
//! The periodic work of HOSTRIX (backups, certificate renewals, cleanups,
//! health reports): each [`Job`] has a cron expression (`0 3 * * *`: every day
//! at 3:00 UTC; `@hourly`). A job never runs twice at the same time: when its
//! next time comes while it still runs, that turn is skipped and counted. Missed
//! turns (HOSTRIX was stopped) are run once, not once per missed turn.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! use std::sync::Arc;
//! use std::time::Duration;
//! use hostrix_contracts::prelude::*;
//! use hostrix_core::clock::ManualClock;
//! use hostrix_scheduler::{Job, Scheduler};
//!
//! struct Backup;
//!
//! #[async_trait::async_trait]
//! impl Job for Backup {
//!     async fn run(&self) -> HostrixResult<()> { Ok(()) }
//! }
//!
//! let clock = ManualClock::default(); // 2026-01-01 00:00 UTC
//! let scheduler = Scheduler::new(Arc::new(clock.clone()));
//! scheduler.add("backup", "0 3 * * *", Backup).unwrap();
//! assert_eq!(scheduler.tick().len(), 0);
//! clock.advance(Duration::from_secs(3 * 3600));
//! for run in scheduler.tick() { run.await.unwrap(); }
//! assert_eq!(scheduler.status()[0].runs, 1);
//! # }
//! ```

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use croner::Cron;
use hostrix_contracts::prelude::*;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Periodic work.
#[async_trait]
pub trait Job: Send + Sync + 'static {
    /// Does the work once.
    async fn run(&self) -> HostrixResult<()>;
}

/// When a job runs: a cron expression in UTC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    expression: String,
    cron: Cron,
}

impl Schedule {
    /// Reads a cron expression: five fields (`minute hour day month weekday`),
    /// six with seconds first, or a shortcut (`@hourly`, `@daily`, `@weekly`, `@monthly`).
    pub fn parse(expression: &str) -> HostrixResult<Self> {
        let expression = expression.trim();
        let pattern = match expression {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            "@yearly" | "@annually" => "0 0 1 1 *",
            other => other,
        };
        let cron = Cron::from_str(pattern).map_err(|e| {
            HostrixError::invalid(format!("`{expression}` is not a cron expression: {e}"))
        })?;
        Ok(Self {
            expression: expression.to_string(),
            cron,
        })
    }

    /// The first time strictly after `after`, if there is one.
    pub fn next_after(&self, after: Timestamp) -> Option<Timestamp> {
        self.cron.find_next_occurrence(&after, false).ok()
    }

    /// The expression, as written.
    pub fn as_str(&self) -> &str {
        &self.expression
    }
}

/// What the scheduler knows about a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobStatus {
    /// Its name.
    pub name: String,
    /// Its cron expression.
    pub schedule: String,
    /// When it runs next.
    pub next_run: Option<Timestamp>,
    /// When it last started.
    pub last_run: Option<Timestamp>,
    /// The error of its last run, if it failed.
    pub last_error: Option<String>,
    /// Whether it runs now.
    pub running: bool,
    /// How many times it ran.
    pub runs: u64,
    /// How many turns were skipped because it still ran.
    pub skipped: u64,
}

struct Entry {
    schedule: Schedule,
    job: Arc<dyn Job>,
    running: Arc<AtomicBool>,
    status: Arc<Mutex<JobStatus>>,
}

/// The scheduler of periodic jobs.
pub struct Scheduler {
    clock: SharedClock,
    entries: Mutex<Vec<Entry>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Scheduler {
    /// A scheduler reading the time from `clock`.
    pub fn new(clock: SharedClock) -> Self {
        Self {
            clock,
            entries: Mutex::new(Vec::new()),
        }
    }

    /// Adds a job under a unique name.
    pub fn add(&self, name: &str, expression: &str, job: impl Job) -> HostrixResult<()> {
        let schedule = Schedule::parse(expression)?;
        let mut entries = lock(&self.entries);
        if entries.iter().any(|e| lock(&e.status).name == name) {
            return Err(HostrixError::Conflict(format!(
                "a job named `{name}` is already scheduled"
            )));
        }
        let next_run = schedule.next_after(self.clock.now());
        entries.push(Entry {
            status: Arc::new(Mutex::new(JobStatus {
                name: name.to_string(),
                schedule: schedule.as_str().to_string(),
                next_run,
                last_run: None,
                last_error: None,
                running: false,
                runs: 0,
                skipped: 0,
            })),
            schedule,
            job: Arc::new(job),
            running: Arc::new(AtomicBool::new(false)),
        });
        Ok(())
    }

    /// Removes a job; a run in progress finishes.
    pub fn remove(&self, name: &str) -> HostrixResult<()> {
        let mut entries = lock(&self.entries);
        let before = entries.len();
        entries.retain(|e| lock(&e.status).name != name);
        if entries.len() == before {
            return Err(HostrixError::not_found("job", name));
        }
        Ok(())
    }

    /// Starts the jobs whose time has come, and returns their runs.
    pub fn tick(&self) -> Vec<JoinHandle<()>> {
        let now = self.clock.now();
        let mut started = Vec::new();
        for entry in lock(&self.entries).iter() {
            let mut status = lock(&entry.status);
            let Some(due) = status.next_run else {
                continue;
            };
            if due > now {
                continue;
            }
            // The turns missed while HOSTRIX was stopped are run once.
            status.next_run = entry.schedule.next_after(now);
            if entry.running.swap(true, Ordering::SeqCst) {
                status.skipped += 1;
                tracing::warn!(job = %status.name, "still running at its next turn: turn skipped");
                continue;
            }
            status.running = true;
            status.last_run = Some(now);
            let name = status.name.clone();
            drop(status);
            let (job, running, status) = (
                Arc::clone(&entry.job),
                Arc::clone(&entry.running),
                Arc::clone(&entry.status),
            );
            started.push(tokio::spawn(async move {
                let result = job.run().await;
                let mut s = lock(&status);
                s.runs += 1;
                s.running = false;
                s.last_error = result.as_ref().err().map(ToString::to_string);
                if let Err(e) = result {
                    tracing::error!(job = %name, error = %e, "scheduled job failed");
                }
                running.store(false, Ordering::SeqCst);
            }));
        }
        started
    }

    /// The jobs and what happened to them, in the order they were added.
    pub fn status(&self) -> Vec<JobStatus> {
        lock(&self.entries)
            .iter()
            .map(|e| lock(&e.status).clone())
            .collect()
    }

    /// The next time a job is due.
    pub fn next_due(&self) -> Option<Timestamp> {
        lock(&self.entries)
            .iter()
            .filter_map(|e| lock(&e.status).next_run)
            .min()
    }

    /// Runs the jobs on time until `stop` turns `true`. Wakes at least every minute,
    /// so a change of the clock or a new job is seen.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        loop {
            if *stop.borrow() {
                return;
            }
            self.tick();
            let wait = self
                .next_due()
                .map(|due| (due - self.clock.now()).to_std().unwrap_or(Duration::ZERO))
                .unwrap_or(Duration::from_secs(60))
                .clamp(Duration::from_millis(50), Duration::from_secs(60));
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                changed = stop.changed() => if changed.is_err() { return },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use hostrix_core::clock::ManualClock;
    use tokio::sync::Notify;

    use super::*;

    #[derive(Clone, Default)]
    struct Counter(Arc<AtomicU32>);

    #[async_trait]
    impl Job for Counter {
        async fn run(&self) -> HostrixResult<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// Runs until released.
    #[derive(Clone, Default)]
    struct Slow(Arc<Notify>);

    #[async_trait]
    impl Job for Slow {
        async fn run(&self) -> HostrixResult<()> {
            self.0.notified().await;
            Err(HostrixError::Unavailable(
                "the bucket did not answer".into(),
            ))
        }
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn parses_expressions_and_shortcuts() {
        let at = ManualClock::default().now();
        let daily = Schedule::parse("@daily").unwrap();
        assert_eq!(
            daily.next_after(at).unwrap().to_rfc3339(),
            "2026-01-02T00:00:00+00:00"
        );
        let quarter = Schedule::parse("*/15 * * * *").unwrap();
        assert_eq!(
            quarter.next_after(at).unwrap().to_rfc3339(),
            "2026-01-01T00:15:00+00:00"
        );
        let err = Schedule::parse("every day").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert!(err.to_string().contains("every day"));
    }

    #[tokio::test]
    async fn runs_on_time_and_once_for_missed_turns() {
        let clock = ManualClock::default();
        let scheduler = Scheduler::new(Arc::new(clock.clone()));
        let counter = Counter::default();
        scheduler
            .add("cleanup", "@hourly", counter.clone())
            .unwrap();
        assert!(
            scheduler
                .add("cleanup", "@daily", Counter::default())
                .is_err()
        );
        assert!(scheduler.tick().is_empty());

        clock.advance(HOUR);
        for h in scheduler.tick() {
            h.await.unwrap();
        }
        // Stopped for five hours: one run, then back on schedule.
        clock.advance(5 * HOUR);
        for h in scheduler.tick() {
            h.await.unwrap();
        }
        assert_eq!(counter.0.load(Ordering::SeqCst), 2);
        let status = &scheduler.status()[0];
        assert_eq!(status.runs, 2);
        assert_eq!(
            status.next_run.unwrap().to_rfc3339(),
            "2026-01-01T07:00:00+00:00"
        );
        assert_eq!(scheduler.next_due(), status.next_run);
    }

    #[tokio::test]
    async fn never_runs_twice_at_once() {
        let clock = ManualClock::default();
        let scheduler = Scheduler::new(Arc::new(clock.clone()));
        let slow = Slow::default();
        scheduler.add("backup", "@hourly", slow.clone()).unwrap();
        clock.advance(HOUR);
        let first = scheduler.tick();
        assert_eq!(first.len(), 1);
        clock.advance(HOUR);
        assert!(scheduler.tick().is_empty());
        assert!(scheduler.status()[0].running);
        assert_eq!(scheduler.status()[0].skipped, 1);

        slow.0.notify_one();
        for h in first {
            h.await.unwrap();
        }
        let status = &scheduler.status()[0];
        assert!(!status.running);
        assert!(status.last_error.as_ref().unwrap().contains("bucket"));
        clock.advance(HOUR);
        assert_eq!(scheduler.tick().len(), 1);
    }

    #[tokio::test]
    async fn removes_jobs() {
        let scheduler = Scheduler::new(Arc::new(ManualClock::default()));
        scheduler.add("a", "@daily", Counter::default()).unwrap();
        scheduler.remove("a").unwrap();
        assert!(scheduler.remove("a").is_err());
        assert!(scheduler.status().is_empty());
    }

    #[tokio::test]
    async fn the_loop_runs_jobs_and_stops() {
        let scheduler = Arc::new(Scheduler::new(Arc::new(SystemClock)));
        let counter = Counter::default();
        // Every second (six fields: seconds first).
        scheduler
            .add("tick", "* * * * * *", counter.clone())
            .unwrap();
        let (stop, rx) = watch::channel(false);
        let looping = tokio::spawn(Arc::clone(&scheduler).run(rx));
        tokio::time::sleep(Duration::from_millis(2300)).await;
        stop.send_replace(true);
        looping.await.unwrap();
        assert!(counter.0.load(Ordering::SeqCst) >= 1);
    }
}
