//! The history of what went wrong: when, where, what was seen and measured,
//! what the application was saying, what was done, how it ended and how long
//! it took.
//!
//! An incident opens with the first report that finds something wrong (or
//! at once for a crash loop, which an automatic rollback may end before the
//! next report), follows it as it changes, and closes with the first report
//! that finds it fine. Back within a few minutes, it is the same incident:
//! it was not over.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{IncidentRecord, RunStatus};
use hostrix_database::stores::Stores;
use hostrix_events::{EventBus, Filter};
use hostrix_logs::{LogStore, Query};
use hostrix_metrics::Metrics;
use hostrix_monitor::{Check, Fault, Level, Report, Symptom};
use hostrix_runtime::Instances;
use serde::{Deserialize, Serialize};

use crate::diagnosis::diagnose;
use crate::state;

/// Back within this time, it is the same incident.
const SAME_WITHIN: chrono::Duration = chrono::Duration::minutes(5);

/// How many of the last lines of the application are kept.
const LINES: usize = 50;

/// How much of what was measured before is kept.
const MEASURED: Duration = Duration::from_secs(900);

/// The most changes kept of one incident.
const CHANGES: usize = 50;

/// How an incident ended.
pub mod how {
    /// By a repair of HOSTRIX.
    pub const REPAIR: &str = "repair";
    /// By a release that went live: a deployment, a rollback, a restart.
    pub const DEPLOYMENT: &str = "deployment";
    /// Nothing was done.
    pub const BY_ITSELF: &str = "by_itself";
    /// What it was about is gone.
    pub const GONE: &str = "gone";
}

/// A change of what was seen, during an incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// When.
    pub at: DateTime<Utc>,
    /// How bad; `ok` when it ended.
    pub level: Level,
    /// What was seen.
    pub message: String,
}

/// Keeps the history of the incidents.
pub struct Recorder {
    /// The database.
    pub stores: Stores,
    /// The instances, to know what a crash loop is about.
    pub instances: Instances,
    /// What was measured.
    pub metrics: Option<Arc<Metrics>>,
    /// What the applications said.
    pub logs: Option<LogStore>,
    /// The name of this node.
    pub node: String,
    /// Where events go.
    pub events: Arc<dyn EventSink>,
}

fn word<T: Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Whether `check` is an incident: something that worked no longer does,
/// not something nobody set up or that waits for a person.
fn is_incident(check: &Check) -> bool {
    check.level > Level::Ok
        && check
            .symptom
            .is_some_and(|s| !matches!(s, Symptom::BackupNone | Symptom::NodeHeld))
}

impl Recorder {
    /// Looks at `report`: opens, follows and closes the incidents.
    pub async fn look(&self, report: &Report) -> HostrixResult<()> {
        let now = self.stores.clock().now();
        let open = self.stores.incidents().open().await?;
        let mut wrong = BTreeSet::new();
        for check in report.checks.iter().filter(|c| is_incident(c)) {
            wrong.insert(check.subject.as_str());
            match open.iter().find(|i| i.subject == check.subject) {
                Some(incident) => self.go_on(incident.clone(), check, now).await?,
                None => self.begin(check, now).await?,
            }
        }
        for incident in open {
            if !wrong.contains(incident.subject.as_str()) {
                let still_there = report.checks.iter().find(|c| c.subject == incident.subject);
                self.end(incident, still_there, now).await?;
            }
        }
        Ok(())
    }

    async fn begin(&self, check: &Check, now: DateTime<Utc>) -> HostrixResult<()> {
        // Not over: only out of sight for a moment.
        if let Some(mut last) = self.stores.incidents().last_of(&check.subject).await?
            && last.ended_at.is_some_and(|ended| now - ended < SAME_WITHIN)
        {
            last.ended_at = None;
            last.how = None;
            last.outcome = None;
            last.times += 1;
            return self.go_on(last, check, now).await;
        }
        let diagnosis = diagnose(check, None, now);
        let incident = self
            .stores
            .incidents()
            .create(IncidentRecord {
                id: 0,
                subject: check.subject.clone(),
                app: check.app,
                node: check
                    .subject
                    .strip_prefix("node ")
                    .unwrap_or(&self.node)
                    .to_owned(),
                fault: word(check.fault),
                symptom: check.symptom.map(word).unwrap_or_default(),
                level: word(check.level),
                message: check.message.clone(),
                confidence: diagnosis.as_ref().map_or(0, |d| i64::from(d.confidence)),
                suggested: json(&diagnosis.map(|d| d.actions).unwrap_or_default())?,
                timeline: json(&[Change {
                    at: now,
                    level: check.level,
                    message: check.message.clone(),
                }])?,
                metrics: self.measured(check.app),
                logs: json(&self.said(check.app).await)?,
                times: 1,
                started_at: check.since.min(now),
                ended_at: None,
                how: None,
                outcome: None,
            })
            .await?;
        self.say(&incident);
        Ok(())
    }

    async fn go_on(
        &self,
        mut incident: IncidentRecord,
        check: &Check,
        now: DateTime<Utc>,
    ) -> HostrixResult<()> {
        let mut timeline: Vec<Change> =
            serde_json::from_str(&incident.timeline).unwrap_or_default();
        let changed = timeline
            .last()
            .is_none_or(|last| last.level != check.level || last.message != check.message);
        if !changed {
            return Ok(());
        }
        // The first ones say how it began, the last ones how it is.
        if timeline.len() >= CHANGES {
            timeline.remove(CHANGES / 2);
        }
        timeline.push(Change {
            at: now,
            level: check.level,
            message: check.message.clone(),
        });
        incident.timeline = json(&timeline)?;
        // As bad as it got.
        if check.level == Level::Critical {
            incident.level = word(Level::Critical);
        }
        self.stores.incidents().save(&incident).await?;
        self.say(&incident);
        Ok(())
    }

    async fn end(
        &self,
        mut incident: IncidentRecord,
        fine: Option<&Check>,
        now: DateTime<Utc>,
    ) -> HostrixResult<()> {
        // Quiet reports (the requests of an application nobody calls any
        // more) say nothing of it: it ended all the same.
        let (how, outcome) = self.ended_by(&incident).await?;
        let mut timeline: Vec<Change> =
            serde_json::from_str(&incident.timeline).unwrap_or_default();
        timeline.push(Change {
            at: now,
            level: Level::Ok,
            message: fine.map_or_else(|| "no longer wrong".to_owned(), |c| c.message.clone()),
        });
        incident.timeline = json(&timeline)?;
        incident.ended_at = Some(now);
        incident.how = Some(how.to_owned());
        incident.outcome = Some(outcome);
        self.stores.incidents().save(&incident).await?;
        self.say(&incident);
        Ok(())
    }

    /// What ended `incident`: the last thing done about it that worked.
    async fn ended_by(&self, incident: &IncidentRecord) -> HostrixResult<(&'static str, String)> {
        if let Some(app) = incident.app
            && self.stores.apps().get(app).await.is_err()
        {
            return Ok((how::GONE, "the application was deleted".into()));
        }
        let repairs = self
            .stores
            .repairs()
            .of_subject(&incident.subject, incident.started_at)
            .await?;
        if let Some(repair) = repairs.iter().rev().find(|r| r.state == state::DONE) {
            let allowed = if repair.decided_by.is_some() {
                ", allowed by a person"
            } else {
                ""
            };
            return Ok((
                how::REPAIR,
                format!(
                    "{}{allowed}",
                    repair.outcome.as_deref().unwrap_or(&repair.action)
                ),
            ));
        }
        if let Some(app) = incident.app {
            for deployment in self.stores.deployments().recent(app, 20).await? {
                let during = deployment
                    .finished_at
                    .is_some_and(|at| at >= incident.started_at);
                if during
                    && deployment.status == RunStatus::Succeeded
                    && let Some(release) = deployment.release
                {
                    let release = self.stores.releases().get(release).await?;
                    let production = self.stores.environments().production(app).await?;
                    if release.environment == production.id {
                        return Ok((
                            how::DEPLOYMENT,
                            format!(
                                "v{} went live ({})",
                                release.version,
                                word(deployment.trigger)
                            ),
                        ));
                    }
                }
            }
        }
        Ok((how::BY_ITSELF, "nothing was done".into()))
    }

    /// What was measured before, of the server and of `app`, in JSON.
    fn measured(&self, app: Option<AppId>) -> String {
        let Some(metrics) = &self.metrics else {
            return "null".into();
        };
        serde_json::json!({
            "server": metrics.host(MEASURED).latest,
            "app": app.map(|app| metrics.app(app, MEASURED).points),
        })
        .to_string()
    }

    /// The last lines of `app`.
    async fn said(&self, app: Option<AppId>) -> Vec<String> {
        let (Some(app), Some(logs)) = (app, self.logs.clone()) else {
            return Vec::new();
        };
        let query = Query {
            limit: Some(LINES),
            ..Query::default()
        };
        match tokio::task::spawn_blocking(move || logs.search(app, &query)).await {
            Ok(Ok(lines)) => lines
                .into_iter()
                .map(|l| format!("{} {}", l.at.format("%Y-%m-%dT%H:%M:%SZ"), l.line))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn say(&self, incident: &IncidentRecord) {
        self.events.publish(Event::new(
            self.stores.clock().as_ref(),
            incident.app,
            EventKind::IncidentChanged {
                incident: incident.id,
                subject: incident.subject.clone(),
                level: incident.level.clone(),
                ended: incident.ended_at.is_some(),
            },
        ));
    }

    /// The instance `instance` of `app` gave up: an incident at once, when it
    /// is of production. The next report follows it, or ends it.
    pub async fn crash_loop(&self, app: AppId, instance: InstanceId) -> HostrixResult<()> {
        let Ok(of) = self.instances.get(instance) else {
            return Ok(());
        };
        let release = self.stores.releases().get(of.release).await?;
        if release.environment != self.stores.environments().production(app).await?.id {
            return Ok(());
        }
        let now = self.stores.clock().now();
        let record = self.stores.apps().get(app).await?;
        let check = Check {
            subject: format!("app {}", record.name),
            fault: Fault::Process,
            symptom: Some(Symptom::CrashLoop),
            app: Some(app),
            level: Level::Critical,
            message: format!("v{} crashes in a loop", release.version),
            since: now,
        };
        let open = self.stores.incidents().open().await?;
        match open.into_iter().find(|i| i.subject == check.subject) {
            Some(incident) => self.go_on(incident, &check, now).await,
            None => self.begin(&check, now).await,
        }
    }

    /// Follows the reports and the crash loops until `stop` turns true.
    pub async fn follow(
        self,
        mut reports: tokio::sync::watch::Receiver<Option<Arc<Report>>>,
        bus: Arc<EventBus>,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        let mut crashes = bus.subscribe(Filter::all().kind("crash_loop"));
        enum Next {
            Report,
            Crash(Option<Arc<Event>>),
            Stop,
        }
        loop {
            let next = tokio::select! {
                changed = reports.changed() => {
                    if changed.is_ok() { Next::Report } else { Next::Stop }
                }
                crash = crashes.next() => Next::Crash(crash),
                _ = stop.wait_for(|s| *s) => Next::Stop,
            };
            let kept = match next {
                Next::Stop | Next::Crash(None) => return,
                Next::Report => {
                    let report = reports.borrow_and_update().clone();
                    match report {
                        Some(report) => self.look(&report).await,
                        None => Ok(()),
                    }
                }
                Next::Crash(Some(event)) => match (event.app, &event.kind) {
                    (Some(app), EventKind::CrashLoop { instance, .. }) => {
                        self.crash_loop(app, *instance).await
                    }
                    _ => Ok(()),
                },
            };
            if let Err(error) = kept {
                tracing::warn!(%error, "an incident was not recorded");
            }
        }
    }
}

fn json<T: Serialize + ?Sized>(value: &T) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(e.to_string()))
}
