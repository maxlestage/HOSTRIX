//! The backups an application has of its own.
//!
//! The backups of the server hold every volume, once a day for all. An
//! application that writes much, or whose data matters more, says its own
//! policy ([`BackupPolicy`]): how often, what is kept (a short and a long
//! [`Retention`]), and on which destinations.
//!
//! Such a backup holds the volumes of the application alone (frozen while
//! archived, as for the server) and `app.json`, what it is; its name is
//! `<application>-<when>-<snapshot>.hxb`, encrypted with the same key, on
//! the same destinations as the backups of the server, which never judge
//! nor delete it. Its database rows are in the backups of the server.
//!
//! The backups of an application deleted since stay on the destinations:
//! they may be all that is left of it.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind, Severity};
use hostrix_contracts::prelude::{AppId, HostrixError, HostrixResult};
use hostrix_database::models::{App, AppBackup, BackupPolicy, names_in};
use hostrix_database::stores::{Held, Stores};
use hostrix_snapshot::Snapshots;
use serde::Serialize;

use crate::{BackupTarget, Backups, Retention, name_of, snapshot_of, taken_at};

/// How long after a backup that failed it is tried again, at most.
const AGAIN_AFTER_HOURS: i64 = 1;

/// How often the policies are looked at.
pub const LOOK_EVERY: Duration = Duration::from_secs(60);

/// A destination, by its name.
#[derive(Debug, Clone)]
pub struct Destination {
    /// Its name (`folder`, `bucket`, or as `hostrix.toml` says).
    pub name: String,
    /// Where it is.
    pub target: Arc<dyn BackupTarget>,
}

/// What the backup of an application did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppReport {
    /// The backup.
    pub name: String,
    /// The volumes in it.
    pub volumes: usize,
    /// Its bytes, encrypted.
    pub bytes: u64,
    /// The names of the destinations it reached.
    pub sent_to: Vec<String>,
    /// Those it did not, and why.
    pub failed: Vec<(String, String)>,
    /// The old backups deleted.
    pub pruned: usize,
}

/// How the backups of an application go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    /// It has no policy of its own: the backups of the server hold it.
    Off,
    /// It has no volume yet: nothing to back up.
    Empty,
    /// The first one is to come.
    Waiting,
    /// As the policy says.
    Fine,
    /// The last one did not reach every destination.
    Partial,
    /// The last one is older than twice what the policy says.
    Late,
    /// The last one failed.
    Failed,
}

/// Where the backups of an application stand.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    /// How they go.
    pub health: Health,
    /// Its policy.
    pub policy: BackupPolicy,
    /// Its backups, the newest first (without the attempt that failed).
    pub backups: Vec<AppBackup>,
    /// When the next one is due; `None` when none is.
    pub next_at: Option<DateTime<Utc>>,
    /// Whether one is being made.
    pub running: bool,
    /// Why the last attempt failed, or what it did not reach.
    pub error: Option<String>,
}

/// The backups of the applications that have a policy of their own.
#[derive(Clone)]
pub struct AppBackups {
    backups: Backups,
    snapshots: Snapshots,
    destinations: Vec<Destination>,
    stores: Stores,
    running: Arc<Mutex<HashSet<AppId>>>,
}

impl std::fmt::Debug for AppBackups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppBackups")
            .field("destinations", &self.destinations)
            .finish_non_exhaustive()
    }
}

/// An application being backed up, until dropped.
struct Running {
    app: AppId,
    all: Arc<Mutex<HashSet<AppId>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.app);
    }
}

/// What the policy keeps on each destination.
fn retention(policy: &BackupPolicy) -> Retention {
    let count = |n: i64| usize::try_from(n).unwrap_or(0);
    Retention {
        last: count(policy.keep_last).max(1),
        daily: count(policy.keep_daily),
        weekly: count(policy.keep_weekly),
        monthly: count(policy.keep_monthly),
    }
}

/// When the next one is due, `last` being the last attempt.
fn next(policy: &BackupPolicy, last: Option<&AppBackup>) -> DateTime<Utc> {
    match last {
        None => policy.updated_at,
        Some(failed) if failed.name.is_empty() => {
            failed.taken_at + chrono::Duration::hours(policy.every_hours.min(AGAIN_AFTER_HOURS))
        }
        Some(made) => made.taken_at + chrono::Duration::hours(policy.every_hours),
    }
}

impl AppBackups {
    /// Those of the applications of `stores`, made as `backups` are (its
    /// key, its volumes, never at the same time) and sent to
    /// `destinations`.
    pub fn new(backups: &Backups, destinations: Vec<Destination>, stores: Stores) -> Self {
        AppBackups {
            snapshots: backups.snapshots.kept_in(backups.work.join("apps")),
            backups: backups.clone(),
            destinations,
            stores,
            running: Arc::default(),
        }
    }

    /// The names of the destinations.
    pub fn destinations(&self) -> Vec<String> {
        self.destinations.iter().map(|d| d.name.clone()).collect()
    }

    /// Checks that each of `names` is a destination of this server, and
    /// writes them as a policy keeps them.
    pub fn choose(&self, names: &[String]) -> HostrixResult<String> {
        let mut chosen: Vec<&str> = Vec::new();
        for name in names {
            if !self.destinations.iter().any(|d| d.name == *name) {
                return Err(HostrixError::invalid(format!(
                    "destinations: `{name}` is not one of this server ({})",
                    self.destinations().join(", ")
                )));
            }
            if !chosen.contains(&name.as_str()) {
                chosen.push(name);
            }
        }
        Ok(chosen.join(","))
    }

    /// Whether `app` has no volume: nothing to back up.
    pub fn is_empty(&self, app: AppId) -> HostrixResult<bool> {
        Ok(self.snapshots.storage().names(app).is_empty())
    }

    fn now(&self) -> DateTime<Utc> {
        self.backups.clock.now()
    }

    fn start(&self, app: AppId) -> Option<Running> {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(app)
            .then(|| Running {
                app,
                all: Arc::clone(&self.running),
            })
    }

    /// Where the backups of `app` stand.
    pub async fn standing(&self, app: AppId) -> HostrixResult<Standing> {
        let policy = self.stores.backups().policy(app).await?;
        let known = self.stores.backups().of(app).await?;
        let last = known.first().cloned();
        let backups: Vec<AppBackup> = known.into_iter().filter(|b| !b.name.is_empty()).collect();
        let empty = self.is_empty(app)?;
        let next_at = (policy.enabled && !empty).then(|| next(&policy, last.as_ref()));
        // Twice what the policy says, from the last one, or since it says so.
        let since = backups
            .first()
            .map_or(policy.updated_at, |b| b.taken_at.max(policy.updated_at));
        let late = self.now() - since > chrono::Duration::hours(policy.every_hours * 2);
        let health = match &last {
            _ if !policy.enabled => Health::Off,
            _ if empty => Health::Empty,
            Some(last) if last.name.is_empty() => Health::Failed,
            _ if late => Health::Late,
            None => Health::Waiting,
            Some(last) if last.error.is_some() => Health::Partial,
            Some(_) => Health::Fine,
        };
        Ok(Standing {
            health,
            next_at,
            running: self
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&app),
            error: last.and_then(|b| b.error),
            policy,
            backups,
        })
    }

    /// Backs `app` up now, as its policy says (its retention and its
    /// destinations, followed or not). Refused while another one of it is
    /// being made, and without any volume.
    pub async fn run(&self, app: AppId) -> HostrixResult<AppReport> {
        let app = self.stores.apps().get(app).await?;
        let _running = self.start(app.id).ok_or_else(|| {
            HostrixError::Conflict(format!("{} is already being backed up", app.name))
        })?;
        if self.is_empty(app.id)? {
            return Err(HostrixError::Conflict(format!(
                "{} has no volume: there is nothing to back up",
                app.name
            )));
        }
        let policy = self.stores.backups().policy(app.id).await?;
        let begun = self.now();
        let started = std::time::Instant::now();
        let outcome = self.make(&app, &policy, begun).await;
        let mut noted = AppBackup {
            id: 0,
            app: app.id,
            name: String::new(),
            taken_at: begun,
            took_secs: i64::try_from(started.elapsed().as_secs()).unwrap_or(i64::MAX),
            bytes: 0,
            kept_on: String::new(),
            error: None,
        };
        match &outcome {
            Ok(report) => {
                noted.name.clone_from(&report.name);
                noted.bytes = i64::try_from(report.bytes).unwrap_or(i64::MAX);
                noted.kept_on = report.sent_to.join(",");
                noted.error = (!report.failed.is_empty()).then(|| said(&report.failed));
            }
            Err(error) => noted.error = Some(error.to_string()),
        }
        if let Some(error) = &noted.error {
            let severity = if outcome.is_ok() {
                Severity::Warning
            } else {
                Severity::Critical
            };
            self.publish(
                app.id,
                EventKind::Alert {
                    severity,
                    message: format!("the backup of {}: {error}", app.name),
                },
            );
        }
        self.stores.backups().note(noted).await?;
        let mut report = outcome?;
        self.publish(
            app.id,
            EventKind::BackupCompleted {
                snapshot: snapshot_of(&report.name)?,
            },
        );
        report.pruned = self.tidy(&app, &policy, &report.sent_to).await;
        tracing::info!(app = %app.name, name = %report.name, bytes = report.bytes, sent = report.sent_to.len(), "application backed up");
        Ok(report)
    }

    fn publish(&self, app: AppId, kind: EventKind) {
        self.backups
            .events
            .publish(Event::new(self.backups.clock.as_ref(), Some(app), kind));
    }

    /// Takes, seals and sends a backup of `app`.
    async fn make(
        &self,
        app: &App,
        policy: &BackupPolicy,
        at: DateTime<Utc>,
    ) -> HostrixResult<AppReport> {
        let snapshot = self.snapshots.take_app(app.id).await?;
        let name = name_of(&app.id.to_string(), at, snapshot.id);
        let folder = self.snapshots.path(snapshot.id);
        let sealed = match self.describe(app, &folder).await {
            Ok(()) => self.backups.seal(&name, folder, Vec::new()).await,
            Err(error) => Err(error),
        };
        // Nothing of it stays on the server but what the backups are.
        if let Err(error) = self.snapshots.delete(snapshot.id) {
            tracing::warn!(app = %app.name, %error, "the archives of the backup are not removed");
        }
        let (sealed, bytes) = sealed?;
        let (sent_to, failed) = self.send(policy, &name, &sealed).await;
        let _ = tokio::fs::remove_file(&sealed).await;
        if sent_to.is_empty() {
            return Err(HostrixError::Unavailable(format!(
                "no destination was reached: {}",
                said(&failed)
            )));
        }
        Ok(AppReport {
            name,
            volumes: snapshot.volumes.len(),
            bytes,
            sent_to,
            failed,
            pruned: 0,
        })
    }

    /// Writes `app.json`: what the application is, for who finds the
    /// backup without the database of the server.
    async fn describe(&self, app: &App, folder: &Path) -> HostrixResult<()> {
        let environment = self.stores.environments().production(app.id).await?;
        let release = match environment.current_release {
            Some(id) => Some(self.stores.releases().get(id).await?.version),
            None => None,
        };
        let text = serde_json::to_vec_pretty(&serde_json::json!({
            "id": app.id,
            "name": app.name,
            "repository": app.repository,
            "branch": app.branch,
            "release": release,
        }))
        .map_err(|e| HostrixError::other(e.to_string()))?;
        tokio::fs::write(folder.join("app.json"), text).await?;
        Ok(())
    }

    /// Sends `sealed` to the destinations of the policy: those reached,
    /// and those not, with why.
    async fn send(
        &self,
        policy: &BackupPolicy,
        name: &str,
        sealed: &Path,
    ) -> (Vec<String>, Vec<(String, String)>) {
        let (mut sent, mut failed) = (Vec::new(), Vec::new());
        let chosen = names_in(&policy.destinations);
        for destination in &self.destinations {
            if !chosen.is_empty() && !chosen.contains(&destination.name) {
                continue;
            }
            match destination.target.put(name, sealed).await {
                Ok(()) => sent.push(destination.name.clone()),
                Err(error) => {
                    tracing::error!(destination = %destination.name, %name, %error, "backup not sent");
                    failed.push((destination.name.clone(), error.to_string()));
                }
            }
        }
        for name in chosen {
            if !self.destinations.iter().any(|d| d.name == name) {
                failed.push((name, "no longer a destination of this server".into()));
            }
        }
        (sent, failed)
    }

    /// Keeps on each of `reached` what the policy says, and notes what is
    /// there; how many were deleted. What fails is tried again next time.
    async fn tidy(&self, app: &App, policy: &BackupPolicy, reached: &[String]) -> usize {
        let mut pruned = 0;
        for destination in self
            .destinations
            .iter()
            .filter(|d| reached.contains(&d.name))
        {
            match self.tidy_one(app, policy, destination).await {
                Ok(count) => pruned += count,
                Err(error) => {
                    tracing::warn!(app = %app.name, destination = %destination.name, %error, "old backups not pruned");
                }
            }
        }
        pruned
    }

    async fn tidy_one(
        &self,
        app: &App,
        policy: &BackupPolicy,
        destination: &Destination,
    ) -> HostrixResult<usize> {
        let held = destination.target.list().await?;
        let (kept, old) = retention(policy).sort_out(held, &app.id.to_string());
        for old in &old {
            destination.target.delete(&old.name).await?;
        }
        let held: Vec<Held> = kept
            .into_iter()
            .filter_map(|stored| {
                Some(Held {
                    taken_at: taken_at(&stored.name)?,
                    name: stored.name,
                    bytes: stored.bytes,
                })
            })
            .collect();
        self.stores
            .backups()
            .held(app.id, &destination.name, &held)
            .await?;
        Ok(old.len())
    }

    /// Backs up, one after the other, the applications whose time has
    /// come; how many were tried.
    pub async fn run_due(&self) -> HostrixResult<usize> {
        let mut tried = 0;
        for policy in self.stores.backups().followed().await? {
            let standing = self.standing(policy.app).await?;
            if standing.running || standing.next_at.is_none_or(|at| at > self.now()) {
                continue;
            }
            tried += 1;
            if let Err(error) = self.run(policy.app).await {
                tracing::error!(app = %policy.app, %error, "the backup of an application failed");
            }
        }
        Ok(tried)
    }

    /// Follows the policies until `stop` turns true.
    pub async fn follow(self, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(LOOK_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            if let Err(error) = self.run_due().await {
                tracing::error!(%error, "the backup policies cannot be read");
            }
        }
    }
}

/// `folder: why; bucket: why`.
fn said(failed: &[(String, String)]) -> String {
    failed
        .iter()
        .map(|(name, why)| format!("{name}: {why}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
#[path = "apps_tests.rs"]
mod tests;
