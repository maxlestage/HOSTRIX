//! The security incidents: what is seen about an account put together, what
//! could contain it, who decided what, and what it was in the end.
//!
//! - **Proposed, not done**: each measure says why, how sure it is, what it
//!   interrupts and how to come back; a person allows it.
//! - **Checked again when allowed**: an answer that comes late, or about
//!   something that changed, does nothing and says so.
//! - **Kept**: the timeline stays once the incident is over.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{AnomalyRecord, ContainmentRecord, Role, SecurityIncident, User};
use hostrix_database::stores::Stores;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

/// How long an answer is waited for before the measure is proposed anew.
const VALID_HOURS: i64 = 24;

/// The longest title, or cause.
const MAX_TEXT: usize = 500;

/// What contains an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    /// Signs the account out everywhere.
    CloseSessions,
    /// Revokes its tokens, or its keys.
    RevokeTokens,
    /// Stops the account.
    LockAccount,
}

impl Measure {
    /// All of them, the lightest first.
    pub const ALL: [Self; 3] = [Self::CloseSessions, Self::RevokeTokens, Self::LockAccount];

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::CloseSessions => "close_sessions",
            Self::RevokeTokens => "revoke_tokens",
            Self::LockAccount => "lock_account",
        }
    }

    /// The one called `name`.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|measure| measure.name() == name)
    }

    /// What it interrupts.
    pub fn costs(self) -> &'static str {
        match self {
            Self::CloseSessions => "whoever uses the account signs in again",
            Self::RevokeTokens => "the scripts that use them stop working",
            Self::LockAccount => "nobody uses the account, nor its tokens, until it is given back",
        }
    }

    /// How to come back from it.
    pub fn undone(self) -> &'static str {
        match self {
            Self::CloseSessions => "nothing to undo",
            Self::RevokeTokens => "it cannot be undone: new tokens are made",
            Self::LockAccount => "undo it: the account works again, its sessions stay closed",
        }
    }
}

/// What someone says of a measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Do it.
    Approve,
    /// Do not.
    Refuse,
    /// Come back from it.
    Undo,
}

/// Something that happened in an incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moment {
    /// When.
    pub at: DateTime<Utc>,
    /// Who; `None`: HOSTRIX.
    pub by: Option<UserId>,
    /// What.
    pub what: String,
}

/// Opens, contains and closes them.
#[derive(Debug, Clone)]
pub struct Incidents {
    stores: Stores,
    /// One change at a time: two people who answer at once do it once.
    turn: Arc<Mutex<()>>,
}

fn text(given: &str, what: &str) -> HostrixResult<String> {
    let given = given.trim();
    if given.is_empty() || given.chars().count() > MAX_TEXT {
        return Err(HostrixError::invalid(format!(
            "say {what}, in {MAX_TEXT} characters at most"
        )));
    }
    Ok(given.to_owned())
}

/// How sure one is that `kind` is an attack, in percent: a rule, not a
/// measure.
fn sure(kind: &str) -> i64 {
    match kind {
        "takeover" => 80,
        "guessed" => 70,
        "many_removed" => 50,
        _ => 30,
    }
}

impl Incidents {
    /// Keeps them in `stores`.
    pub fn new(stores: Stores) -> Self {
        Self {
            stores,
            turn: Arc::default(),
        }
    }

    /// Puts `seen` in the incident open about the same account, or opens one
    /// when it is critical.
    pub async fn take(&self, seen: &AnomalyRecord) -> HostrixResult<Option<SecurityIncident>> {
        let _turn = self.turn.lock().await;
        let store = self.stores.security();
        let open = match seen.user {
            Some(user) => store.incident_about(user).await?,
            None => None,
        };
        let mut incident = match open {
            Some(open) => open,
            None if seen.level == "critical" => {
                let mut incident = self.blank(seen.message.clone(), seen.user, None);
                incident.confidence = Some(sure(&seen.kind));
                store.open_incident(incident).await?
            }
            None => return Ok(None),
        };
        incident.confidence = incident.confidence.max(Some(sure(&seen.kind)));
        // What was unusual before, about the same account, belongs to it.
        let before = seen.at - chrono::Duration::days(1);
        let mut linked = match seen.user {
            Some(user) => store.anomalies_of(user, before).await?,
            None => vec![seen.clone()],
        };
        linked.retain(|one| one.state == "open");
        linked.reverse();
        for one in linked {
            self.note(&mut incident, one.at, None, one.message.clone());
            store.link_anomaly(one, incident.id).await?;
        }
        store.save_incident(&incident).await?;
        self.propose(&incident).await?;
        Ok(Some(incident))
    }

    /// Someone opens one.
    pub async fn open(
        &self,
        title: &str,
        about: Option<UserId>,
        by: UserId,
    ) -> HostrixResult<SecurityIncident> {
        let _turn = self.turn.lock().await;
        let title = text(title, "what happened")?;
        let store = self.stores.security();
        if let Some(user) = about {
            self.stores.users().get(user).await?;
            if let Some(open) = store.incident_about(user).await? {
                return Err(HostrixError::Conflict(format!(
                    "the incident {} is already open about this account",
                    open.id
                )));
            }
        }
        let mut incident = self.blank(title.clone(), about, Some(by));
        self.note(&mut incident, self.stores.now(), Some(by), title);
        let incident = store.open_incident(incident).await?;
        self.propose(&incident).await?;
        Ok(incident)
    }

    fn blank(
        &self,
        title: String,
        user: Option<UserId>,
        opened_by: Option<UserId>,
    ) -> SecurityIncident {
        SecurityIncident {
            id: 0,
            title,
            user,
            state: "open".to_owned(),
            confidence: None,
            timeline: "[]".to_owned(),
            opened_at: self.stores.now(),
            opened_by,
            closed_at: None,
            closed_by: None,
            cause: None,
        }
    }

    fn note(
        &self,
        incident: &mut SecurityIncident,
        at: DateTime<Utc>,
        by: Option<UserId>,
        what: String,
    ) {
        let mut timeline = timeline(incident);
        timeline.push(Moment { at, by, what });
        timeline.sort_by_key(|moment| moment.at);
        incident.timeline = serde_json::json!(timeline).to_string();
    }

    /// What could be done now about the account `user`, and why.
    async fn possible(&self, user: &User) -> HostrixResult<Vec<(Measure, String)>> {
        let mut found = Vec::new();
        let sessions = self.stores.sessions().active(user.id).await?.len();
        if sessions > 0 {
            let why = format!("{} is signed in {sessions} time(s)", user.email);
            found.push((Measure::CloseSessions, why));
        }
        let now = self.stores.now();
        let mut tokens = self.stores.tokens().of_user(user.id).await?;
        tokens.retain(|token| token.expires_at.is_none_or(|end| end > now));
        if !tokens.is_empty() {
            let names: Vec<_> = tokens.iter().take(5).map(|t| t.name.as_str()).collect();
            let why = format!(
                "{} has {} token(s) that work: {}",
                user.email,
                tokens.len(),
                names.join(", ")
            );
            found.push((Measure::RevokeTokens, why));
        }
        let last = user.role == Role::Owner && self.stores.users().active_owners().await? <= 1;
        if !user.disabled && !last {
            let why = format!("the account {} works", user.email);
            found.push((Measure::LockAccount, why));
        }
        Ok(found)
    }

    /// Proposes what is possible and was not proposed yet.
    async fn propose(&self, incident: &SecurityIncident) -> HostrixResult<()> {
        let Some(user) = incident.user else {
            return Ok(());
        };
        let user = match self.stores.users().get(user).await {
            Ok(user) => user,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let store = self.stores.security();
        let asked = store.containments(incident.id).await?;
        let now = self.stores.now();
        for (measure, why) in self.possible(&user).await? {
            let waits = asked.iter().any(|one| {
                one.measure == measure.name() && ["asked", "refused"].contains(&&*one.state)
            });
            if waits {
                continue;
            }
            let wanted = ContainmentRecord {
                id: 0,
                incident: incident.id,
                measure: measure.name().to_owned(),
                user: user.id,
                why,
                state: "asked".to_owned(),
                asked_at: now,
                expires_at: now + chrono::Duration::hours(VALID_HOURS),
                decided_by: None,
                decided_at: None,
                outcome: None,
            };
            store.ask_containment(wanted).await?;
        }
        Ok(())
    }

    /// `by` answers the measure `id` of `incident`.
    pub async fn answer(
        &self,
        incident: i64,
        id: i64,
        decision: Decision,
        by: UserId,
    ) -> HostrixResult<ContainmentRecord> {
        let _turn = self.turn.lock().await;
        let store = self.stores.security();
        let mut incident = store.incident(incident).await?;
        let mut asked = store.containment(incident.id, id).await?;
        let measure = Measure::named(&asked.measure).ok_or_else(|| {
            HostrixError::invalid(format!("{} is not known to this version", asked.measure))
        })?;
        let now = self.stores.now();
        let wanted = if decision == Decision::Undo {
            "done"
        } else {
            "asked"
        };
        if asked.state != wanted {
            return Err(HostrixError::Conflict(format!(
                "this measure is {}: nothing was done",
                asked.state
            )));
        }
        let said = match decision {
            Decision::Refuse => {
                asked.state = "refused".into();
                format!("{} refused", asked.measure)
            }
            Decision::Undo => {
                if measure != Measure::LockAccount {
                    return Err(HostrixError::invalid(measure.undone()));
                }
                let mut user = self.stores.users().get(asked.user).await?;
                user.disabled = false;
                self.stores.users().update(user).await?;
                asked.state = "undone".into();
                asked.outcome = Some("the account works again".into());
                format!("{} undone", asked.measure)
            }
            Decision::Approve => {
                if incident.state != "open" {
                    return Err(HostrixError::Conflict("this incident is closed".into()));
                }
                // Asked in another situation, or for something done since.
                let user = self.stores.users().get(asked.user).await?;
                let still = self.possible(&user).await?;
                let still = still.iter().any(|(possible, _)| *possible == measure);
                if now >= asked.expires_at || !still {
                    asked.state = if still { "expired" } else { "obsolete" }.into();
                    store.save_containment(&asked).await?;
                    self.propose(&incident).await?;
                    return Err(HostrixError::Conflict(if still {
                        "the answer came too late: nothing was done, and it is proposed anew".into()
                    } else {
                        "there is nothing left to do for it: nothing was done".into()
                    }));
                }
                if user.id == by {
                    return Err(HostrixError::invalid(
                        "someone else answers for your own account",
                    ));
                }
                let done = self.apply(measure, user).await?;
                asked.state = "done".into();
                asked.outcome = Some(done.clone());
                format!("{}: {done}", asked.measure)
            }
        };
        asked.decided_by = Some(by);
        asked.decided_at = Some(now);
        store.save_containment(&asked).await?;
        self.note(&mut incident, now, Some(by), said);
        store.save_incident(&incident).await?;
        Ok(asked)
    }

    /// Does it, and says what was done. Done twice, it changes nothing more.
    async fn apply(&self, measure: Measure, mut user: User) -> HostrixResult<String> {
        let sessions = self.stores.sessions();
        Ok(match measure {
            Measure::CloseSessions => {
                let ended = sessions.revoke_all(user.id, None).await?;
                format!("{ended} session(s) closed")
            }
            Measure::RevokeTokens => {
                let store = self.stores.tokens();
                let tokens = store.of_user(user.id).await?;
                for token in &tokens {
                    store.revoke(user.id, token.id).await?;
                }
                format!("{} token(s) revoked", tokens.len())
            }
            Measure::LockAccount => {
                user.disabled = true;
                let user = self.stores.users().update(user).await?;
                let ended = sessions.revoke_all(user.id, None).await?;
                format!("{} locked, {ended} session(s) closed", user.email)
            }
        })
    }

    /// It is over: `cause` says what it was.
    pub async fn close(
        &self,
        incident: i64,
        cause: &str,
        by: UserId,
    ) -> HostrixResult<SecurityIncident> {
        let _turn = self.turn.lock().await;
        let store = self.stores.security();
        let mut incident = store.incident(incident).await?;
        if incident.state != "open" {
            return Err(HostrixError::Conflict("this incident is closed".into()));
        }
        let cause = text(cause, "what it was")?;
        for mut asked in store.containments(incident.id).await? {
            if asked.state == "asked" {
                asked.state = "obsolete".into();
                store.save_containment(&asked).await?;
            }
        }
        let now = self.stores.now();
        self.note(&mut incident, now, Some(by), format!("closed: {cause}"));
        incident.state = "closed".into();
        incident.cause = Some(cause);
        incident.closed_at = Some(now);
        incident.closed_by = Some(by);
        store.save_incident(&incident).await?;
        Ok(incident)
    }
}

/// How `incident` went.
pub fn timeline(incident: &SecurityIncident) -> Vec<Moment> {
    serde_json::from_str(&incident.timeline).unwrap_or_default()
}
