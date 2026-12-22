//! How much would be lost, and how long it would take to be back.
//!
//! Two objectives, for the server (`hostrix.toml`) and for each application
//! (else those of the server):
//!
//! - the **RPO**: the hours of data that may be lost at most. Measured by
//!   the age of the newest backup holding the data: now, and at worst over
//!   a period;
//! - the **RTO**: the minutes a restore may take at most. Measured, never
//!   guessed: by the last restore of its volumes, or the last control
//!   restore ([`crate::checks`]).

use hostrix_core::id::AppId;
use hostrix_database::models::BackupCheck;

use super::*;
use crate::apps::AppBackups;
use crate::checks::Outcome;

/// The objectives of the server; 0: none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Objectives {
    /// The hours of data that may be lost.
    pub rpo_hours: u32,
    /// The minutes a restore may take.
    pub rto_minutes: u32,
}

/// What would be lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rpo {
    /// The hours that may be lost; `None`: no objective.
    pub objective_hours: Option<i64>,
    /// Whether the objective is the application's own, not the server's.
    pub own: bool,
    /// How often a backup holding the data is made.
    pub every_hours: i64,
    /// What would be lost now, in seconds; `None` when no backup is known.
    pub now_secs: Option<i64>,
    /// The most that could have been lost at any moment of the period.
    pub worst_secs: Option<i64>,
    /// Whether the objective is met now; `None` without one, or without a
    /// measure.
    pub met: Option<bool>,
}

/// What measured the time of a restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasuredBy {
    /// Volumes brought back.
    Restore,
    /// A control restore of a backup of the application.
    Check,
    /// A control restore of a backup of the whole server.
    ServerCheck,
}

/// How long it would take to be back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rto {
    /// The minutes it may take; `None`: no objective.
    pub objective_minutes: Option<i64>,
    /// Whether the objective is the application's own, not the server's.
    pub own: bool,
    /// How long the last restore took, in seconds; `None` when there was
    /// none.
    pub last_secs: Option<i64>,
    /// When.
    pub measured_at: Option<DateTime<Utc>>,
    /// By what.
    pub by: Option<MeasuredBy>,
    /// The longest of the period.
    pub worst_secs: Option<i64>,
    /// Whether the objective is met; `None` without one, or without a
    /// measure.
    pub met: Option<bool>,
}

/// The newest backup that holds the data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastPoint {
    /// Its name.
    pub backup: String,
    /// When it was taken: the data comes back as it was then.
    pub taken_at: DateTime<Utc>,
    /// Whether it is one of the whole server.
    pub server: bool,
}

/// Where the recovery of an application, or of the server, stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recovery {
    /// The application; `None`: the server.
    pub app: Option<String>,
    /// The days the worst measures are taken over.
    pub days: i64,
    /// The newest backup.
    pub last: Option<LastPoint>,
    /// What would be lost.
    pub rpo: Rpo,
    /// How long it would take.
    pub rto: Rto,
}

/// The longest time without a backup between `since` and `now`, `points`
/// being when they were taken, in order (the last one before `since`
/// included): just before each backup, and now.
fn longest_gap(points: &[DateTime<Utc>], since: DateTime<Utc>, now: DateTime<Utc>) -> Option<i64> {
    points
        .iter()
        .zip(points.iter().skip(1).chain([&now]))
        .filter(|(_, until)| **until >= since)
        .map(|(from, until)| (*until - *from).num_seconds().max(0))
        .max()
}

/// One objective: the one of the application, else the one of the server;
/// 0 is none. And whether it is its own.
fn chosen(own: Option<i64>, server: u32) -> (Option<i64>, bool) {
    let value = own.unwrap_or(i64::from(server));
    ((value > 0).then_some(value), own.is_some())
}

impl AppBackups {
    /// The same, `objectives` being those of the server, and of the
    /// applications that have none of their own.
    pub fn with_objectives(mut self, objectives: Objectives) -> Self {
        self.objectives = objectives;
        self
    }

    /// The objectives of the server.
    pub fn objectives(&self) -> Objectives {
        self.objectives
    }

    /// Where the recovery of `app` stands (of the whole server when
    /// `None`), the worst measures taken over the last `days` (0: now
    /// only).
    pub async fn recovery(&self, app: Option<AppId>, days: i64) -> HostrixResult<Recovery> {
        let now = self.now();
        let since = now - chrono::Duration::days(days);
        let backups = self.stores.backups();
        let app = match app {
            Some(id) => Some(self.stores.apps().get(id).await?),
            None => None,
        };
        let id = app.as_ref().map(|app| app.id);

        // What holds the data: its own backups, and those of the server
        // made since it exists.
        let mut points = backups.points(None, since).await?;
        let mut every = i64::try_from(self.backups.every.as_secs() / 3600).unwrap_or(i64::MAX);
        let mut objective = None;
        if let Some(app) = &app {
            points.extend(backups.points(Some(app.id), since).await?);
            points.retain(|p| p.taken_at >= app.created_at);
            let policy = backups.policy(app.id).await?;
            if policy.enabled {
                every = every.min(policy.every_hours);
            }
            objective = backups.objective(app.id).await?;
        }
        points.sort_by_key(|p| (p.taken_at, p.id));
        let last = points.last().map(|p| LastPoint {
            backup: p.backup.clone(),
            taken_at: p.taken_at,
            server: p.app.is_none(),
        });
        // Never backed up: all of it would be lost, since it exists.
        let taken: Vec<DateTime<Utc>> = app
            .iter()
            .map(|app| app.created_at)
            .chain(points.iter().map(|p| p.taken_at))
            .collect();
        let now_secs = taken.last().map(|at| (now - *at).num_seconds().max(0));
        let (rpo_hours, rpo_own) = chosen(
            objective.as_ref().and_then(|o| o.rpo_hours),
            self.objectives.rpo_hours,
        );
        let rpo = Rpo {
            objective_hours: rpo_hours,
            own: rpo_own,
            every_hours: every,
            now_secs,
            worst_secs: longest_gap(&taken, since, now),
            met: rpo_hours
                .zip(now_secs)
                .map(|(hours, secs)| secs <= hours.saturating_mul(3600)),
        };

        let measured = self.restores_measured(id).await?;
        let last_one = measured.first();
        let (rto_minutes, rto_own) = chosen(
            objective.as_ref().and_then(|o| o.rto_minutes),
            self.objectives.rto_minutes,
        );
        let rto = Rto {
            objective_minutes: rto_minutes,
            own: rto_own,
            last_secs: last_one.map(|m| m.1),
            measured_at: last_one.map(|m| m.0),
            by: last_one.map(|m| m.2),
            worst_secs: measured
                .iter()
                .filter(|m| m.0 >= since)
                .map(|m| m.1)
                .max()
                .or(last_one.map(|m| m.1)),
            met: rto_minutes
                .zip(last_one)
                .map(|(minutes, m)| m.1 <= minutes.saturating_mul(60)),
        };
        Ok(Recovery {
            app: app.map(|app| app.name),
            days,
            last,
            rpo,
            rto,
        })
    }

    /// The restores that ended well, the newest first: when, how many
    /// seconds, by what. For an application never restored nor checked
    /// alone, those of the server, which holds it.
    async fn restores_measured(
        &self,
        app: Option<AppId>,
    ) -> HostrixResult<Vec<(DateTime<Utc>, i64, MeasuredBy)>> {
        let backups = self.stores.backups();
        let passed = |checks: Vec<BackupCheck>, by: MeasuredBy| {
            checks
                .into_iter()
                .filter(|c| Outcome::of(c) == Outcome::Passed)
                .map(move |c| (c.checked_at, c.took_secs, by))
        };
        let mut found = Vec::new();
        if let Some(app) = app {
            found.extend(
                backups
                    .restores(app, 100)
                    .await?
                    .into_iter()
                    .filter(|r| r.error.is_none())
                    .map(|r| (r.started_at, r.took_secs, MeasuredBy::Restore)),
            );
            found.extend(passed(backups.checks(Some(app)).await?, MeasuredBy::Check));
        }
        if found.is_empty() {
            found.extend(passed(backups.checks(None).await?, MeasuredBy::ServerCheck));
        }
        found.sort_by_key(|m| std::cmp::Reverse(m.0));
        Ok(found)
    }

    /// Notes the backups found on a destination that this server does not
    /// remember: made before its database was restored.
    pub(crate) async fn remember(&self, names: &[String]) -> HostrixResult<()> {
        let unknown = self.stores.backups().unknown_points(names).await?;
        for name in unknown {
            let Some(at) = taken_at(&name) else { continue };
            self.stores
                .backups()
                .note_point(app_of(&name), &name, at, 0)
                .await?;
        }
        Ok(())
    }
}
