//! Follows the reports, decides, asks and repairs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::*;
use hostrix_core::ErrorKind;
use hostrix_database::models::RepairRecord;
use hostrix_database::stores::Stores;
use hostrix_monitor::{Level, Report};

use crate::diagnosis::{Action, Diagnosis, diagnose};
use crate::policy::{Decision, Now, Policies, decide};
use crate::state;

/// What does the repairs: the deployer, the certificates, the backups…
#[async_trait::async_trait]
pub trait Hands: Send + Sync {
    /// Does `action` about `repair`; what was done, in words.
    async fn perform(&self, action: Action, repair: &RepairRecord) -> HostrixResult<String>;
    /// Whether `app` is being deployed: it is left alone meanwhile.
    async fn deploying(&self, app: AppId) -> bool;
}

/// Repairs what is wrong, within the policies.
pub struct Healer {
    stores: Stores,
    policies: Policies,
    hands: Arc<dyn Hands>,
    events: Arc<dyn EventSink>,
    /// One decision at a time: two would count the same tries.
    deciding: tokio::sync::Mutex<()>,
    /// What was wrong at the last report.
    wrong: Mutex<BTreeSet<String>>,
    /// What a person was already told to look at, and why.
    told: Mutex<BTreeMap<String, String>>,
}

impl std::fmt::Debug for Healer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Healer")
            .field("policies", &self.policies)
            .finish_non_exhaustive()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Healer {
    /// How long a question waits for an answer.
    pub fn answer_within(&self) -> chrono::Duration {
        chrono::Duration::from_std(self.policies.answer_within).unwrap_or(chrono::Duration::MAX)
    }

    /// Repairs through `hands`, as `policies` allow.
    pub fn new(
        stores: Stores,
        policies: Policies,
        hands: Arc<dyn Hands>,
        events: Arc<dyn EventSink>,
    ) -> Arc<Self> {
        Arc::new(Healer {
            stores,
            policies,
            hands,
            events,
            deciding: tokio::sync::Mutex::default(),
            wrong: Mutex::default(),
            told: Mutex::default(),
        })
    }

    /// The policies followed.
    pub fn policies(&self) -> &Policies {
        &self.policies
    }

    /// At start: what a previous run was doing did not end.
    pub async fn resume(&self) -> HostrixResult<usize> {
        let mut cut = 0;
        for mut repair in self.stores.repairs().open().await? {
            if repair.state == state::RUNNING {
                repair.state = state::FAILED.into();
                repair.ended_at = Some(self.stores.clock().now());
                repair.outcome = Some("cut short by a restart of HOSTRIX".into());
                self.stores.repairs().save(&repair).await?;
                cut += 1;
            }
        }
        Ok(cut)
    }

    /// Looks at each report of the monitor until `stop` turns true.
    pub async fn follow(
        self: Arc<Self>,
        mut reports: tokio::sync::watch::Receiver<Option<Arc<Report>>>,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
        loop {
            let going = tokio::select! {
                changed = reports.changed() => changed.is_ok(),
                _ = stop.wait_for(|s| *s) => false,
            };
            if !going {
                return;
            }
            let report = reports.borrow_and_update().clone();
            if let Some(report) = report
                && let Err(error) = self.look(&report).await
            {
                tracing::warn!(%error, "nothing could be repaired");
            }
        }
    }

    fn alert(&self, app: Option<AppId>, severity: Severity, message: String) {
        self.events.publish(Event::new(
            self.stores.clock().as_ref(),
            app,
            EventKind::Alert { severity, message },
        ));
    }

    fn say(&self, repair: &RepairRecord) {
        self.events.publish(Event::new(
            self.stores.clock().as_ref(),
            repair.app,
            EventKind::RepairChanged {
                repair: repair.id,
                subject: repair.subject.clone(),
                action: repair.action.clone(),
                state: repair.state.clone(),
            },
        ));
    }

    /// Looks at `report`: decides of each thing wrong, and does it. What was
    /// decided, by subject.
    pub async fn look(
        self: &Arc<Self>,
        report: &Report,
    ) -> HostrixResult<Vec<(Diagnosis, Decision)>> {
        let _one = self.deciding.lock().await;
        let now = self.stores.clock().now();
        let wrong: BTreeSet<String> = report
            .checks
            .iter()
            .filter(|c| c.level > Level::Ok)
            .map(|c| c.subject.clone())
            .collect();
        locked(&self.told).retain(|subject, _| wrong.contains(subject));
        *locked(&self.wrong) = wrong.clone();
        self.close_questions(&wrong).await?;

        let mut decided = Vec::new();
        for check in &report.checks {
            let live_since = match check.app {
                Some(app) => self.live_since(app).await?,
                None => None,
            };
            let Some(diagnosis) = diagnose(check, live_since, now) else {
                continue;
            };
            let policy = self.policies.of(diagnosis.fault);
            let within = chrono::Duration::seconds(i64::from(policy.within_secs));
            let mut past = self
                .stores
                .repairs()
                .of_subject(&diagnosis.subject, now - within)
                .await?;
            // One asked long ago may still be open.
            for open in self.stores.repairs().open().await? {
                if open.subject == diagnosis.subject && !past.iter().any(|r| r.id == open.id) {
                    past.push(open);
                }
            }
            let server = Now {
                started_this_hour: self
                    .stores
                    .repairs()
                    .started_alone_since(now - chrono::Duration::hours(1))
                    .await?,
                deploying: match diagnosis.app {
                    Some(app) => self.hands.deploying(app).await,
                    None => false,
                },
            };
            let decision = decide(&self.policies, &diagnosis, &past, server, now);
            match &decision {
                Decision::Nothing(why) | Decision::Wait(why) => {
                    tracing::debug!(subject = %diagnosis.subject, %why, "not repaired");
                }
                Decision::Person(why) => self.tell(&diagnosis, why),
                Decision::Ask { action, why } => self.ask(&diagnosis, *action, why).await?,
                Decision::Act(action) => {
                    let mut repair = self.record(&diagnosis, *action, state::RUNNING).await?;
                    repair.started_at = Some(now);
                    self.stores.repairs().save(&repair).await?;
                    self.start(*action, repair);
                }
            }
            decided.push((diagnosis, decision));
        }
        Ok(decided)
    }

    /// How long the release of `app` in production has been live.
    async fn live_since(&self, app: AppId) -> HostrixResult<Option<Duration>> {
        let Ok(production) = self.stores.environments().production(app).await else {
            return Ok(None);
        };
        let Some(current) = production.current_release else {
            return Ok(None);
        };
        let made = self.stores.releases().get(current).await?.created_at;
        Ok((self.stores.clock().now() - made).to_std().ok())
    }

    /// The questions about what is no longer wrong, or that nobody answered
    /// in time.
    async fn close_questions(&self, wrong: &BTreeSet<String>) -> HostrixResult<()> {
        let now = self.stores.clock().now();
        for mut repair in self.stores.repairs().open().await? {
            if repair.state != state::ASKED {
                continue;
            }
            let waited = (now - repair.created_at).to_std().unwrap_or_default();
            let (state, outcome) = if !wrong.contains(&repair.subject) {
                (state::OBSOLETE, "the fault is gone")
            } else if waited >= self.policies.answer_within {
                (state::EXPIRED, "nobody answered in time")
            } else {
                continue;
            };
            repair.state = state.into();
            repair.ended_at = Some(now);
            repair.outcome = Some(outcome.into());
            self.stores.repairs().save(&repair).await?;
            self.say(&repair);
        }
        Ok(())
    }

    /// Tells a person to look, once for each reason.
    fn tell(&self, diagnosis: &Diagnosis, why: &str) {
        let before = locked(&self.told).insert(diagnosis.subject.clone(), why.to_owned());
        if before.as_deref() != Some(why) {
            let severity = if diagnosis.level == Level::Critical {
                Severity::Critical
            } else {
                Severity::Warning
            };
            self.alert(
                diagnosis.app,
                severity,
                format!(
                    "{}: a person must look at it, {why} ({})",
                    diagnosis.subject,
                    diagnosis.evidence.join("; ")
                ),
            );
        }
    }

    async fn record(
        &self,
        diagnosis: &Diagnosis,
        action: Action,
        state: &str,
    ) -> HostrixResult<RepairRecord> {
        let evidence = serde_json::to_string(&diagnosis.evidence)
            .map_err(|e| HostrixError::other(e.to_string()))?;
        let name = |value: serde_json::Result<serde_json::Value>| {
            value
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        let repair = self
            .stores
            .repairs()
            .create(RepairRecord {
                id: 0,
                subject: diagnosis.subject.clone(),
                app: diagnosis.app,
                fault: name(serde_json::to_value(diagnosis.fault)),
                symptom: name(serde_json::to_value(diagnosis.symptom)),
                since: diagnosis.since,
                confidence: i64::from(diagnosis.confidence),
                evidence,
                action: action.name().into(),
                state: state.into(),
                created_at: self.stores.clock().now(),
                decided_by: None,
                started_at: None,
                ended_at: None,
                outcome: None,
            })
            .await?;
        self.say(&repair);
        Ok(repair)
    }

    async fn ask(&self, diagnosis: &Diagnosis, action: Action, why: &str) -> HostrixResult<()> {
        let repair = self.record(diagnosis, action, state::ASKED).await?;
        self.alert(
            diagnosis.app,
            Severity::Warning,
            format!(
                "{}: may HOSTRIX {}? {why}. {} (repair {}, {} % sure)",
                diagnosis.subject,
                action.said(),
                diagnosis.evidence.join("; "),
                repair.id,
                diagnosis.confidence
            ),
        );
        Ok(())
    }

    /// A person answers the question of the repair `id`.
    pub async fn answer(
        self: &Arc<Self>,
        id: i64,
        who: UserId,
        yes: bool,
    ) -> HostrixResult<RepairRecord> {
        let _one = self.deciding.lock().await;
        let mut repair = self.stores.repairs().get(id).await?;
        if repair.state != state::ASKED {
            return Err(HostrixError::Conflict(format!(
                "the repair {id} is {}: nothing is asked any more",
                repair.state
            )));
        }
        let action = Action::named(&repair.action).ok_or_else(|| {
            HostrixError::Conflict(format!("this HOSTRIX does not know `{}`", repair.action))
        })?;
        let now = self.stores.clock().now();
        repair.decided_by = Some(who);
        if !yes {
            repair.state = state::REFUSED.into();
            repair.ended_at = Some(now);
        } else if !locked(&self.wrong).contains(&repair.subject) {
            // Not repaired when nothing is wrong any more, all the less so
            // when it costs something.
            repair.state = state::OBSOLETE.into();
            repair.ended_at = Some(now);
            repair.outcome = Some("the fault is gone".into());
        } else {
            repair.state = state::RUNNING.into();
            repair.started_at = Some(now);
        }
        self.stores.repairs().save(&repair).await?;
        self.say(&repair);
        if repair.state == state::RUNNING {
            self.start(action, repair.clone());
        }
        Ok(repair)
    }

    /// Makes `repair`, apart: the others do not wait for it.
    fn start(self: &Arc<Self>, action: Action, mut repair: RepairRecord) {
        let healer = Arc::clone(self);
        tokio::spawn(async move {
            tracing::info!(subject = %repair.subject, action = action.name(), "repairing");
            let made = healer.hands.perform(action, &repair).await;
            repair.ended_at = Some(healer.stores.clock().now());
            let (severity, message) = match made {
                Ok(what) => {
                    repair.state = state::DONE.into();
                    let message = format!("{}: {what}", repair.subject);
                    repair.outcome = Some(what);
                    (Severity::Info, message)
                }
                Err(error) => {
                    // What is refused for what it is will be again; what
                    // did not answer may later.
                    repair.state = match error.kind() {
                        ErrorKind::Conflict | ErrorKind::NotFound | ErrorKind::InvalidInput => {
                            state::IMPOSSIBLE.into()
                        }
                        _ => state::FAILED.into(),
                    };
                    repair.outcome = Some(error.to_string());
                    (
                        Severity::Warning,
                        format!(
                            "{}: HOSTRIX could not {}: {error}",
                            repair.subject,
                            action.said()
                        ),
                    )
                }
            };
            if let Err(error) = healer.stores.repairs().save(&repair).await {
                tracing::error!(repair = repair.id, %error, "the repair was not recorded");
            }
            healer.say(&repair);
            healer.alert(repair.app, severity, message);
        });
    }
}
