//! What the installation asks of itself (`[compliance]`), checked: who has a
//! second factor, how old the keys are, whether everything is backed up,
//! which vulnerabilities stay, whether the audit log leaves the server.
//!
//! - **Read, not declared**: each answer comes from what HOSTRIX holds at
//!   that time, and names who or what does not follow.
//! - **What is not known is said so**: neither fine nor wrong.
//! - **A change is kept**: when a rule stops being followed, or is again, it
//!   is told and written in the audit log.
//! - **A build can be refused** (`block`) before it is made, for a
//!   vulnerability it would bring, or keep past its time.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{ComplianceRecord, Role};
use hostrix_database::stores::Stores;
use serde::Serialize;

use crate::advisories::Rating;
use crate::parts::Parts;
use crate::watch::{Watch, waived};

/// How long a deployment waits for who knows the vulnerabilities.
const WAIT: Duration = Duration::from_secs(20);

/// What is asked; nothing by default.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    /// The roles that need a second factor.
    pub second_factor: Vec<Role>,
    /// How old a token or a key of a program may be, in days.
    pub token_days: Option<u32>,
    /// How old the last backup of what runs may be, in hours.
    pub backup_hours: Option<u32>,
    /// The least rating of the vulnerabilities to fix.
    pub vulnerabilities: Option<Rating>,
    /// Within how many days.
    pub fix_days: u32,
    /// Whether a build that does not follow it is refused.
    pub block: bool,
    /// Whether the audit log is to be sent outside.
    pub audit_forwarded: bool,
}

/// Whether a rule is followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Standing {
    /// By everyone and everything.
    Ok,
    /// Not known of all, and by the others.
    Unknown,
    /// Not by all.
    Failing,
}

impl Standing {
    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unknown => "unknown",
            Self::Failing => "failing",
        }
    }
}

/// Who or what does not follow a rule, or of which it is not known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Who or what.
    pub subject: String,
    /// Why.
    pub why: String,
    /// Whether it is known.
    pub sure: bool,
}

/// A rule asked, and how it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rule {
    /// Its name (`second_factor`…).
    pub rule: &'static str,
    /// What is asked, for people.
    pub wanted: String,
    /// How it stands.
    pub state: Standing,
    /// Since when, as last written; `None`: it changed since, or was never
    /// looked at.
    pub since: Option<DateTime<Utc>>,
    /// Who does not follow it.
    pub findings: Vec<Finding>,
}

/// Checks what is asked.
#[derive(Clone)]
pub struct Compliance {
    stores: Stores,
    policy: Policy,
    watch: Watch,
    forwarded: bool,
    events: std::sync::Arc<dyn EventSink>,
}

impl std::fmt::Debug for Compliance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Compliance")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

fn wrong(subject: impl Into<String>, why: impl Into<String>) -> Finding {
    Finding {
        subject: subject.into(),
        why: why.into(),
        sure: true,
    }
}

fn unsure(subject: impl Into<String>, why: impl Into<String>) -> Finding {
    Finding {
        sure: false,
        ..wrong(subject, why)
    }
}

fn day(at: DateTime<Utc>) -> impl std::fmt::Display {
    at.format("%Y-%m-%d")
}

impl Compliance {
    /// Checks `policy`; `forwarded`: whether the audit log is sent outside.
    pub fn new(
        stores: Stores,
        policy: Policy,
        watch: Watch,
        forwarded: bool,
        events: std::sync::Arc<dyn EventSink>,
    ) -> Self {
        Self {
            stores,
            policy,
            watch,
            forwarded,
            events,
        }
    }

    /// Each rule asked, and how it stands now.
    pub async fn check(&self) -> HostrixResult<Vec<Rule>> {
        let policy = &self.policy;
        let mut rules = Vec::new();
        if !policy.second_factor.is_empty() {
            let roles: Vec<String> = policy.second_factor.iter().map(|r| name_of(*r)).collect();
            let wanted = format!("a second factor for: {}", roles.join(", "));
            rules.push(("second_factor", wanted, self.second_factor().await?));
        }
        if let Some(days) = policy.token_days {
            let wanted = format!("tokens and keys of programs replaced within {days} days");
            rules.push(("tokens", wanted, self.tokens(days).await?));
        }
        if let Some(hours) = policy.backup_hours {
            let wanted = format!("what runs backed up within {hours} hours");
            rules.push(("backups", wanted, self.backups(hours).await?));
        }
        if let Some(rating) = policy.vulnerabilities {
            let wanted = format!(
                "vulnerabilities {} or worse fixed or accepted within {} days",
                rating.name(),
                policy.fix_days
            );
            rules.push((
                "vulnerabilities",
                wanted,
                self.vulnerabilities(rating).await?,
            ));
        }
        if policy.audit_forwarded {
            let mut findings = Vec::new();
            if !self.forwarded {
                findings.push(wrong(
                    "this server",
                    "`[audit] forward_url` says no address",
                ));
            }
            let wanted = "the audit log sent outside this server".to_owned();
            rules.push(("audit", wanted, findings));
        }
        let mut out = Vec::new();
        for (rule, wanted, findings) in rules {
            let state = match () {
                () if findings.iter().any(|f| f.sure) => Standing::Failing,
                () if findings.is_empty() => Standing::Ok,
                () => Standing::Unknown,
            };
            let kept = self.stores.security().compliance(rule).await?;
            out.push(Rule {
                since: kept.filter(|k| k.state == state.name()).map(|k| k.since),
                rule,
                wanted,
                state,
                findings,
            });
        }
        Ok(out)
    }

    async fn second_factor(&self) -> HostrixResult<Vec<Finding>> {
        let programs = self.stores.services().list().await?;
        let mut findings = Vec::new();
        for user in self.stores.users().list().await? {
            let person = programs.iter().all(|program| program.user != user.id);
            let asked = self.policy.second_factor.contains(&user.role);
            if !person || !asked || user.disabled || user.totp_secret.is_some() {
                continue;
            }
            let there = self.stores.identities().of_user(user.id).await?;
            findings.push(match there {
                Some(there) => unsure(
                    user.email,
                    format!(
                        "signs in at {}: what is asked there is not known here",
                        there.issuer
                    ),
                ),
                None => wrong(
                    user.email,
                    format!("{}, without a second factor", name_of(user.role)),
                ),
            });
        }
        Ok(findings)
    }

    async fn tokens(&self, days: u32) -> HostrixResult<Vec<Finding>> {
        let now = self.stores.now();
        let oldest = now - chrono::Duration::days(i64::from(days));
        let programs = self.stores.services().list().await?;
        let mut findings = Vec::new();
        for user in self.stores.users().list().await? {
            if user.disabled {
                continue;
            }
            let program = programs.iter().find(|program| program.user == user.id);
            let who = program.map_or(&user.email, |program| &program.name);
            for token in self.stores.tokens().of_user(user.id).await? {
                let over = token.expires_at.is_some_and(|end| end <= now);
                if token.revoked_at.is_none() && !over && token.created_at < oldest {
                    let why = format!("the token {:?} is of {}", token.name, day(token.created_at));
                    findings.push(wrong(who.clone(), why));
                }
            }
        }
        Ok(findings)
    }

    async fn backups(&self, hours: u32) -> HostrixResult<Vec<Finding>> {
        let now = self.stores.now();
        let since = now - chrono::Duration::hours(i64::from(hours));
        let store = self.stores.backups();
        let newest = async |app: Option<AppId>| -> HostrixResult<Option<DateTime<Utc>>> {
            let points = store.points(app, since).await?;
            Ok(points.iter().map(|point| point.taken_at).max())
        };
        let server = newest(None).await?;
        let mut findings = Vec::new();
        for app in self.stores.apps().list().await? {
            let environments = self.stores.environments().of_app(app.id).await?;
            let runs = environments.iter().any(|e| e.current_release.is_some());
            if !runs || app.created_at >= since {
                continue;
            }
            // The one of the server holds it too, made since it exists.
            let last = newest(Some(app.id)).await?.max(server);
            let last = last.filter(|at| *at >= app.created_at);
            if last.is_some_and(|at| at >= since) {
                continue;
            }
            findings.push(wrong(
                app.name,
                match last {
                    Some(at) => format!("last backed up on {}", at.format("%Y-%m-%d %H:%M UTC")),
                    None => "never backed up".to_owned(),
                },
            ));
        }
        Ok(findings)
    }

    async fn vulnerabilities(&self, rating: Rating) -> HostrixResult<Vec<Finding>> {
        if self.watch.source().is_none() {
            let why = "nobody is asked: `[security] vulnerabilities` is \"off\"";
            return Ok(vec![unsure("this server", why)]);
        }
        let now = self.stores.now();
        let late = now - chrono::Duration::days(i64::from(self.policy.fix_days));
        let mut findings = Vec::new();
        for app in self.stores.apps().list().await? {
            let waivers = self.stores.security().waivers(app.id).await?;
            for standing in self.watch.standing(app.id).await? {
                let subject = format!("{} ({})", app.name, standing.environment);
                if standing.looked_at.is_none() {
                    findings.push(unsure(subject, "its libraries were not looked up yet"));
                    continue;
                }
                for known in standing.known {
                    let found = &known.found;
                    if found.advisory.rating < rating
                        || known.since > late
                        || waived(&waivers, found, now).is_some()
                    {
                        continue;
                    }
                    let why = format!(
                        "{} in {} {}, known since {}",
                        found.advisory.id,
                        found.part.name,
                        found.part.version,
                        day(known.since)
                    );
                    findings.push(wrong(subject.clone(), why));
                }
            }
        }
        Ok(findings)
    }

    /// Looks at every rule, tells what changed since the last time, and
    /// writes it in the audit log.
    pub async fn look(&self) -> HostrixResult<Vec<Rule>> {
        let store = self.stores.security();
        let mut rules = self.check().await?;
        let names: Vec<&str> = rules.iter().map(|rule| rule.rule).collect();
        store.keep_compliance(&names).await?;
        for rule in &mut rules {
            if rule.since.is_some() {
                continue;
            }
            let before = store.compliance(rule.rule).await?;
            let now = self.stores.now();
            let kept = ComplianceRecord {
                rule: rule.rule.to_owned(),
                state: rule.state.name().to_owned(),
                since: now,
            };
            store.note_compliance(kept).await?;
            rule.since = Some(now);
            let details = serde_json::json!({
                "wanted": rule.wanted, "findings": rule.findings.iter().take(100).collect::<Vec<_>>(),
            });
            let action = format!("compliance.{}", rule.state.name());
            let entry = NewEntry::new(Actor::System("compliance".into()), action);
            let entry = entry.target(rule.rule).details(details);
            self.stores.audit().record(entry).await?;
            let was_failing = before.is_some_and(|before| before.state == "failing");
            match rule.state {
                Standing::Failing => {
                    let sure = rule.findings.iter().filter(|f| f.sure);
                    let first = sure.clone().next();
                    let first = first.map(|f| format!("{}: {}", f.subject, f.why));
                    let more = match sure.count() {
                        0 | 1 => String::new(),
                        many => format!(", and {} more", many - 1),
                    };
                    self.tell(
                        Severity::Warning,
                        format!(
                            "not followed: {} ({}{more})",
                            rule.wanted,
                            first.unwrap_or_default()
                        ),
                    );
                }
                Standing::Ok if was_failing => {
                    self.tell(Severity::Info, format!("followed again: {}", rule.wanted));
                }
                _ => {}
            }
        }
        Ok(rules)
    }

    fn tell(&self, severity: Severity, message: String) {
        let clock = self.stores.clock();
        let alert = EventKind::Alert { severity, message };
        self.events.publish(Event::new(clock.as_ref(), None, alert));
    }

    /// Whether a build of `app` made of `parts` may be made: an error says
    /// what it would bring, or keep past its time. When nobody knows, it may,
    /// and why it was not checked is answered.
    pub async fn may_build(&self, app: AppId, parts: &Parts) -> HostrixResult<Option<String>> {
        let (Some(rating), true) = (self.policy.vulnerabilities, self.policy.block) else {
            return Ok(None);
        };
        let asked = tokio::time::timeout(WAIT, self.watch.known_in(parts)).await;
        let found = match asked {
            Ok(Ok(found)) => found,
            Ok(Err(error)) => return Ok(Some(error.to_string())),
            Err(_) => return Ok(Some("who knows them did not answer in time".into())),
        };
        let now = self.stores.now();
        let late = now - chrono::Duration::days(i64::from(self.policy.fix_days));
        let waivers = self.stores.security().waivers(app).await?;
        let running = self.watch.standing(app).await?;
        // One that runs already stays until its time: another fix may go.
        let in_time = |id: &str, name: &str| {
            running.iter().flat_map(|s| &s.known).any(|known| {
                known.found.advisory.id == id && known.found.part.name == name && known.since > late
            })
        };
        let refused: Vec<String> = found
            .iter()
            .filter(|f| f.advisory.rating >= rating && waived(&waivers, f, now).is_none())
            .filter(|f| !in_time(&f.advisory.id, &f.part.name))
            .map(|f| {
                let fixed = f.fixed.as_ref();
                let fixed = fixed.map(|v| format!(", fixed in {v}")).unwrap_or_default();
                format!(
                    "{} {}: {} ({}{fixed})",
                    f.part.name,
                    f.part.version,
                    f.advisory.id,
                    f.advisory.rating.name()
                )
            })
            .collect();
        let Some((first, others)) = refused.split_first() else {
            return Ok(None);
        };
        let shown = others
            .iter()
            .take(4)
            .fold(first.clone(), |all, one| all + "; " + one);
        let more = match others.len().saturating_sub(4) {
            0 => String::new(),
            more => format!("; and {more} more"),
        };
        Err(HostrixError::invalid(format!(
            "`[compliance]` refuses a build with these vulnerabilities: {shown}{more}. Update them, \
             or accept them for a time (`hostrix vulnerabilities accept`)"
        )))
    }
}

/// The name of a role, as the settings write it.
fn name_of(role: Role) -> String {
    let name = serde_json::to_value(role).ok();
    let name = name.and_then(|name| name.as_str().map(str::to_owned));
    name.unwrap_or_default()
}
