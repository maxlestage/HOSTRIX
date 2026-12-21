//! # Hostrix hostrix-monitor
//!
//! The state of the whole server in one report, checked every minute:
//!
//! - **each application** with a release: its instances running against
//!   those its release asks for (none: critical; fewer, or unhealthy:
//!   warning), a crash loop (critical);
//! - **each certificate**: past its end or within 7 days (critical), within
//!   21 days (warning: the renewal should have happened), failed (warning);
//! - **the backups**: none configured (warning), the last one older than
//!   twice their interval, failed, or not restorable (critical);
//! - **the disk** of the data: past 90 % (warning), 95 % (critical).
//!
//! [`Monitor::check`] answers the [`Report`]; [`Monitor::run`] publishes an
//! alert when a subject gets worse (once, not at every check) and says
//! when it is fine again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::model::InstanceState;
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::clock::Clock;
use hostrix_core::id::AppId;
use hostrix_database::models::TlsStatus;
use hostrix_database::stores::Stores;
use hostrix_runtime::Instances;
use serde::{Deserialize, Serialize};

/// How a subject is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Fine.
    Ok,
    /// Needs attention soon.
    Warning,
    /// Needs attention now.
    Critical,
}

/// One thing checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What (`app shop`, `certificate shop.com`, `backups`, `disk`).
    pub subject: String,
    /// The application it is about, if any.
    pub app: Option<AppId>,
    /// How it is.
    pub level: Level,
    /// What is seen.
    pub message: String,
}

/// The state of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// When it was checked.
    pub at: DateTime<Utc>,
    /// The worst of the checks.
    pub level: Level,
    /// Every check, the worst first.
    pub checks: Vec<Check>,
}

/// What the monitor knows of the backups.
pub trait BackupSource: Send + Sync {
    /// How the last backups went.
    fn state(&self) -> hostrix_backup::BackupState;
    /// How often they are meant to run.
    fn every(&self) -> Duration;
}

impl BackupSource for hostrix_backup::Backups {
    fn state(&self) -> hostrix_backup::BackupState {
        hostrix_backup::Backups::state(self)
    }

    fn every(&self) -> Duration {
        hostrix_backup::Backups::every(self)
    }
}

/// Watches the server.
pub struct Monitor {
    stores: Stores,
    instances: Instances,
    supervisor: Option<hostrix_supervisor::Supervisor>,
    backups: Option<Arc<dyn BackupSource>>,
    metrics: Option<Arc<hostrix_metrics::Metrics>>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    started: DateTime<Utc>,
    levels: Mutex<HashMap<String, Level>>,
}

impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Monitor").finish_non_exhaustive()
    }
}

fn check(subject: String, app: Option<AppId>, level: Level, message: String) -> Check {
    Check {
        subject,
        app,
        level,
        message,
    }
}

impl Monitor {
    /// Watches what `stores` holds and `instances` runs.
    pub fn new(
        stores: Stores,
        instances: Instances,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Monitor {
            started: clock.now(),
            stores,
            instances,
            supervisor: None,
            backups: None,
            metrics: None,
            events,
            clock,
            levels: Mutex::default(),
        }
    }

    /// The same, knowing the crash loops of `supervisor`.
    pub fn with_supervisor(mut self, supervisor: hostrix_supervisor::Supervisor) -> Self {
        self.supervisor = Some(supervisor);
        self
    }

    /// The same, knowing the backups.
    pub fn with_backups(mut self, backups: Arc<dyn BackupSource>) -> Self {
        self.backups = Some(backups);
        self
    }

    /// The same, knowing the disk from `metrics`.
    pub fn with_metrics(mut self, metrics: Arc<hostrix_metrics::Metrics>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Checks everything now.
    pub async fn check(&self) -> HostrixResult<Report> {
        let now = self.clock.now();
        let mut checks = Vec::new();
        for app in self.stores.apps().list().await? {
            checks.extend(self.check_app(&app).await?);
            for domain in self.stores.domains().of_app(app.id).await? {
                if let Some(found) = self.check_certificate(&domain, now) {
                    checks.push(found);
                }
            }
        }
        checks.push(self.check_backups(now));
        if let Some(disk) = self.check_disk() {
            checks.push(disk);
        }
        checks.sort_by(|a, b| {
            b.level
                .cmp(&a.level)
                .then_with(|| a.subject.cmp(&b.subject))
        });
        Ok(Report {
            at: now,
            level: checks.iter().map(|c| c.level).max().unwrap_or(Level::Ok),
            checks,
        })
    }

    async fn check_app(&self, app: &hostrix_database::models::App) -> HostrixResult<Option<Check>> {
        let environment = self.stores.environments().production(app.id).await?;
        let Some(current) = environment.current_release else {
            return Ok(None);
        };
        let release = self.stores.releases().get(current).await?;
        let wanted = hostrix_release::ReleaseConfig::parse(&release.config)
            .map_or(1, |c| usize::from(c.instances.max(1)));
        let subject = format!("app {}", app.name);
        let instances: Vec<_> = self
            .instances
            .of_app(app.id)
            .into_iter()
            .filter(|i| i.release == current)
            .collect();
        let looping = self.supervisor.as_ref().is_some_and(|s| {
            instances.iter().any(|i| {
                s.get(i.id)
                    .is_some_and(|w| w.phase == hostrix_supervisor::Phase::GaveUp)
            })
        });
        let running = instances
            .iter()
            .filter(|i| i.status.state == InstanceState::Running)
            .count();
        let unhealthy = instances
            .iter()
            .filter(|i| i.status.state == InstanceState::Unhealthy)
            .count();
        let (level, message) = if looping {
            (
                Level::Critical,
                format!("v{} crashes in a loop", release.version),
            )
        } else if running == 0 && unhealthy == 0 {
            (
                Level::Critical,
                format!("v{}: no instance runs ({wanted} wanted)", release.version),
            )
        } else if unhealthy > 0 {
            (
                Level::Warning,
                format!("v{}: {unhealthy} instance(s) unhealthy", release.version),
            )
        } else if running < wanted {
            (
                Level::Warning,
                format!("v{}: {running} of {wanted} instances run", release.version),
            )
        } else {
            (
                Level::Ok,
                format!("v{}: {running} instance(s) running", release.version),
            )
        };
        Ok(Some(check(subject, Some(app.id), level, message)))
    }

    fn check_certificate(
        &self,
        domain: &hostrix_database::models::Domain,
        now: DateTime<Utc>,
    ) -> Option<Check> {
        let subject = format!("certificate {}", domain.hostname);
        let found =
            |level, message: String| Some(check(subject.clone(), Some(domain.app), level, message));
        match (domain.tls, domain.tls_expires_at) {
            (TlsStatus::Failed, _) => found(Level::Warning, "could not be issued".into()),
            (TlsStatus::Active, Some(until)) => {
                let days = (until - now).num_days();
                if until <= now {
                    found(
                        Level::Critical,
                        format!("expired on {}", until.format("%Y-%m-%d")),
                    )
                } else if days < 7 {
                    found(Level::Critical, format!("expires in {days} day(s)"))
                } else if days < 21 {
                    found(
                        Level::Warning,
                        format!("expires in {days} days: not renewed yet"),
                    )
                } else {
                    found(Level::Ok, format!("valid {days} more days"))
                }
            }
            _ => None,
        }
    }

    fn check_backups(&self, now: DateTime<Utc>) -> Check {
        let subject = "backups".to_owned();
        let Some(backups) = &self.backups else {
            return check(
                subject,
                None,
                Level::Warning,
                "no backup destination is configured".into(),
            );
        };
        let state = backups.state();
        let late = chrono::Duration::from_std(backups.every() * 2).unwrap_or_default();
        if let Some(Err(why)) = &state.last_drill {
            return check(
                subject,
                None,
                Level::Critical,
                format!("the last backup does not restore: {why}"),
            );
        }
        if let Some(error) = &state.last_error {
            return check(
                subject,
                None,
                Level::Critical,
                format!("the last backup failed: {error}"),
            );
        }
        match state.last_success_at {
            Some(at) if now - at > late => check(
                subject,
                None,
                Level::Critical,
                format!(
                    "the last backup is from {}",
                    at.format("%Y-%m-%d %H:%M UTC")
                ),
            ),
            Some(at) => check(
                subject,
                None,
                Level::Ok,
                format!(
                    "last made {}{}",
                    at.format("%Y-%m-%d %H:%M UTC"),
                    if matches!(state.last_drill, Some(Ok(_))) {
                        ", proved to restore"
                    } else {
                        ""
                    }
                ),
            ),
            // None yet since this start: late only once its time is past.
            None if now - self.started > late => {
                check(subject, None, Level::Critical, "no backup was made".into())
            }
            None => check(
                subject,
                None,
                Level::Ok,
                "the first backup is to come".into(),
            ),
        }
    }

    fn check_disk(&self) -> Option<Check> {
        let host = self
            .metrics
            .as_ref()?
            .host(Duration::from_secs(60))
            .latest?;
        if host.disk_total == 0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let used = host.disk_used as f64 / host.disk_total as f64 * 100.0;
        let level = if used >= 95.0 {
            Level::Critical
        } else if used >= 90.0 {
            Level::Warning
        } else {
            Level::Ok
        };
        Some(check(
            "disk".into(),
            None,
            level,
            format!(
                "{used:.0} % used ({} of {} GiB)",
                host.disk_used >> 30,
                host.disk_total >> 30
            ),
        ))
    }

    /// Checks, then alerts on what got worse, and says what is fine again.
    pub async fn watch(&self) -> HostrixResult<Report> {
        let report = self.check().await?;
        let mut levels = self.levels.lock().unwrap_or_else(PoisonError::into_inner);
        for c in &report.checks {
            let before = levels
                .insert(c.subject.clone(), c.level)
                .unwrap_or(Level::Ok);
            let severity = match c.level {
                Level::Critical if before < Level::Critical => Some(Severity::Critical),
                Level::Warning if before < Level::Warning => Some(Severity::Warning),
                Level::Ok if before > Level::Ok => Some(Severity::Info),
                _ => None,
            };
            if let Some(severity) = severity {
                self.events.publish(Event::new(
                    self.clock.as_ref(),
                    c.app,
                    EventKind::Alert {
                        severity,
                        message: format!("{}: {}", c.subject, c.message),
                    },
                ));
            }
        }
        // Subjects gone (an application deleted) are forgotten.
        levels.retain(|subject, _| report.checks.iter().any(|c| c.subject == *subject));
        Ok(report)
    }

    /// Watches every `every` until `stop` turns true.
    pub async fn run(
        self: Arc<Self>,
        every: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            if let Err(error) = self.watch().await {
                tracing::warn!(%error, "the server was not checked");
            }
        }
    }
}

#[cfg(test)]
mod tests;
