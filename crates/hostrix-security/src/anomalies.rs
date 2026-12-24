//! What people and programs do that they never do: read in the audit log as
//! it is written, compared with what the log says of them before.
//!
//! - **Rules that say why, no model**: each anomaly names what was seen, what
//!   is usual, and the entries of the audit log it was read from.
//! - **It learns first**: someone who did little is not judged on it, and what
//!   was done before HOSTRIX looked is only what is usual.
//! - **It stops nothing**: people are told, and say whether it was expected.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{AuditEntry, AuditQuery};
use hostrix_database::models::AnomalyRecord;
use hostrix_database::stores::Stores;
use tokio::sync::watch::Receiver;

use crate::incidents::Incidents;

/// The cursor that says how far the audit log was read.
const CURSOR: &str = "anomalies";

/// How often it is read.
const EVERY: Duration = Duration::from_secs(10);

/// How many entries are read at once, and how far back what is usual is
/// looked for.
const BATCH: u64 = 200;
const HISTORY: u64 = 500;

/// What is usual is known of someone after so many sign-ins.
const SIGN_INS: usize = 5;
/// Their hours, after more.
const HOURS: usize = 30;
/// What a program does, after so many entries over so many days.
const ACTIONS: usize = 30;
const DAYS: i64 = 7;

/// So many accounts tried from one address are guesses.
const ACCOUNTS: usize = 5;
/// So many failures before a sign-in make it one that was guessed.
const FAILURES: usize = 5;
/// So many things removed in ten minutes are many.
const REMOVED: usize = 10;

const IN: &str = "user.sign_in";
const FAILED: &str = "user.sign_in_failed";

/// What someone who came in by a stolen account does first: gives themselves
/// a way to come back, or opens the door.
const SENSITIVE: [&str; 14] = [
    "token.create",
    "service.create",
    "service.key_create",
    "service.trust",
    "user.create",
    "user.update",
    "user.totp_disable",
    "user.identity_unlink",
    "access_rule.set",
    "access_rule.delete",
    "backup.key",
    "database.password",
    "object_key.create",
    "app.enter",
];

/// Something unusual, before it is kept.
struct Seen {
    kind: &'static str,
    /// The same thing seen again within a day is not told again.
    key: String,
    severity: Severity,
    message: String,
    entries: Vec<i64>,
}

/// Reads the audit log and tells what is unusual.
#[derive(Clone)]
pub struct Anomalies {
    stores: Stores,
    events: Arc<dyn EventSink>,
    incidents: Incidents,
}

impl std::fmt::Debug for Anomalies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Anomalies").finish_non_exhaustive()
    }
}

/// The network an address is of: what changes when someone moves, not each
/// time a phone is given another address.
fn network(ip: &str) -> Option<String> {
    Some(match ip.parse::<IpAddr>().ok()?.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            format!("{a}.{b}.{c}.0/24")
        }
        IpAddr::V6(ip) => {
            let [a, b, c, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}::/48")
        }
    })
}

/// Whether `action` takes something away.
fn removes(action: &str) -> bool {
    let last = action.rsplit(['.', '_']).next().unwrap_or(action);
    matches!(last, "delete" | "remove" | "purge" | "revoke")
}

fn detail(entry: &AuditEntry, name: &str) -> Option<serde_json::Value> {
    let details: serde_json::Value = serde_json::from_str(&entry.details).ok()?;
    details.get(name).cloned()
}

impl Anomalies {
    /// Reads the audit log of `stores`.
    pub fn new(stores: Stores, events: Arc<dyn EventSink>) -> Self {
        let incidents = Incidents::new(stores.clone());
        Self {
            stores,
            events,
            incidents,
        }
    }

    /// What is unusual goes to `incidents`, answered elsewhere.
    pub fn through(mut self, incidents: Incidents) -> Self {
        self.incidents = incidents;
        self
    }

    /// The incidents what is unusual goes to.
    pub fn incidents(&self) -> &Incidents {
        &self.incidents
    }

    /// Reads it as it is written, until `stopped`.
    pub async fn follow(self, mut stopped: Receiver<bool>) {
        loop {
            if let Err(error) = self.look().await {
                tracing::warn!(%error, "the audit log is not read for what is unusual");
            }
            tokio::select! {
                _ = stopped.wait_for(|stopped| *stopped) => return,
                () = tokio::time::sleep(EVERY) => {}
            }
        }
    }

    /// Reads what was written since the last time; what was unusual.
    pub async fn look(&self) -> HostrixResult<Vec<AnomalyRecord>> {
        let log = self.stores.audit();
        let collected = self.stores.collected();
        let mut cursor = collected.cursor(CURSOR).await?;
        let head = log.head().await?;
        // The first time, or a log that was replaced: what is there is what
        // is usual, not news.
        if cursor.at.is_none() || head.seq < cursor.seq {
            cursor.seq = head.seq;
            cursor.hash = head.hash;
            collected.move_cursor(cursor).await?;
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        loop {
            let entries = log.after(cursor.seq, BATCH).await?;
            let Some(last) = entries.last() else {
                return Ok(found);
            };
            let (seq, hash) = (last.seq, last.hash.clone());
            for entry in &entries {
                for seen in self.judge(entry).await? {
                    found.extend(self.keep(entry, seen).await?);
                }
            }
            cursor.seq = seq;
            cursor.hash = hash;
            collected.move_cursor(cursor.clone()).await?;
        }
    }

    /// What is unusual in `entry`.
    async fn judge(&self, entry: &AuditEntry) -> HostrixResult<Vec<Seen>> {
        let mut seen = Vec::new();
        if entry.action == FAILED {
            seen.extend(self.guessing(entry).await?);
        }
        let Some(user) = entry.actor_user else {
            return Ok(seen);
        };
        if entry.action == IN {
            seen.extend(self.guessed(entry).await?);
            seen.extend(self.arrival(entry, user).await?);
        } else if entry.action != FAILED {
            seen.extend(self.after_arrival(entry, user).await?);
            seen.extend(self.removals(entry, user).await?);
            seen.extend(self.program(entry, user).await?);
        }
        Ok(seen)
    }

    /// The entries before `entry` whose action is `action`, the latest first.
    async fn before(
        &self,
        entry: &AuditEntry,
        user: Option<UserId>,
        action: Option<&str>,
    ) -> HostrixResult<Vec<AuditEntry>> {
        let query = AuditQuery {
            user,
            action: action.map(str::to_owned),
            before: Some(entry.seq),
            limit: HISTORY,
            ..Default::default()
        };
        let mut found = self.stores.audit().list(&query).await?;
        // The log is asked for what an action starts with.
        found.retain(|e| action.is_none_or(|action| e.action == action));
        Ok(found)
    }

    /// The failures from the address of `entry` within `minutes` before it.
    async fn failures(&self, entry: &AuditEntry, minutes: i64) -> HostrixResult<Vec<AuditEntry>> {
        if entry.ip.is_none() {
            return Ok(Vec::new());
        }
        let since = entry.at - chrono::Duration::minutes(minutes);
        let mut found = self.before(entry, None, Some(FAILED)).await?;
        found.retain(|e| e.at >= since && e.ip == entry.ip);
        Ok(found)
    }

    /// Many accounts tried from one address.
    async fn guessing(&self, entry: &AuditEntry) -> HostrixResult<Option<Seen>> {
        let Some(ip) = &entry.ip else { return Ok(None) };
        let mut tries = self.failures(entry, 15).await?;
        tries.insert(0, entry.clone());
        let accounts: BTreeSet<_> = tries.iter().filter_map(|e| e.target.as_ref()).collect();
        Ok((accounts.len() >= ACCOUNTS).then(|| Seen {
            kind: "guessing",
            key: ip.clone(),
            severity: Severity::Warning,
            message: format!(
                "{} accounts were tried from {ip} within 15 minutes",
                accounts.len()
            ),
            entries: seqs(&tries),
        }))
    }

    /// Someone signed in where many had just failed to.
    async fn guessed(&self, entry: &AuditEntry) -> HostrixResult<Option<Seen>> {
        let tries = self.failures(entry, 30).await?;
        if tries.len() < FAILURES {
            return Ok(None);
        }
        let ip = entry.ip.clone().unwrap_or_default();
        let who = self.name(entry).await?;
        let mut entries = seqs(&tries);
        entries.insert(0, entry.seq);
        Ok(Some(Seen {
            kind: "guessed",
            key: format!("{who} {ip}"),
            severity: Severity::Critical,
            message: format!(
                "{who} signed in from {ip} after {} failures from there within 30 minutes: the \
                 password may have been guessed",
                tries.len()
            ),
            entries,
        }))
    }

    /// A sign-in from elsewhere, or at an hour that is not theirs.
    async fn arrival(&self, entry: &AuditEntry, user: UserId) -> HostrixResult<Option<Seen>> {
        let before = self.before(entry, Some(user), Some(IN)).await?;
        if before.len() < SIGN_INS {
            return Ok(None);
        }
        let new_device = detail(entry, "new_device") == Some(true.into());
        let here = entry.ip.as_deref().and_then(network);
        if let Some(here) = here
            && new_device
            && !before
                .iter()
                .any(|e| e.ip.as_deref().and_then(network).as_ref() == Some(&here))
        {
            let who = self.name(entry).await?;
            return Ok(Some(Seen {
                kind: "new_place",
                key: format!("{who} {here}"),
                severity: Severity::Warning,
                message: format!(
                    "{who} signed in from {here}, where they never did, and with a device never \
                     seen"
                ),
                entries: vec![entry.seq],
            }));
        }
        if before.len() < HOURS || !new_device {
            return Ok(None);
        }
        let hour = entry.at.hour();
        let near = |at: DateTime<Utc>| {
            let apart = at.hour().abs_diff(hour);
            apart.min(24 - apart) <= 2
        };
        if before.iter().any(|e| near(e.at)) {
            return Ok(None);
        }
        let who = self.name(entry).await?;
        Ok(Some(Seen {
            kind: "odd_hour",
            key: who.clone(),
            severity: Severity::Info,
            message: format!(
                "{who} signed in at {} UTC with a device never seen, and never did around that \
                 hour",
                entry.at.format("%H:%M")
            ),
            entries: vec![entry.seq],
        }))
    }

    /// What someone who came from elsewhere does within the hour.
    async fn after_arrival(&self, entry: &AuditEntry, user: UserId) -> HostrixResult<Option<Seen>> {
        if !SENSITIVE.contains(&entry.action.as_str()) {
            return Ok(None);
        }
        let since = entry.at - chrono::Duration::hours(1);
        let arrived = self.stores.security().anomalies_of(user, since).await?;
        let Some(arrived) = arrived
            .into_iter()
            .find(|a| ["new_place", "guessed"].contains(&a.kind.as_str()) && a.state != "expected")
        else {
            return Ok(None);
        };
        let who = self.name(entry).await?;
        let mut entries = vec![entry.seq];
        entries.extend(serde_json::from_str::<Vec<i64>>(&arrived.entries).unwrap_or_default());
        Ok(Some(Seen {
            kind: "takeover",
            key: who.clone(),
            severity: Severity::Critical,
            message: format!(
                "{who} did {} less than an hour after an unusual sign-in ({}): the account may be \
                 in other hands",
                entry.action, arrived.message
            ),
            entries,
        }))
    }

    /// Many things taken away in little time.
    async fn removals(&self, entry: &AuditEntry, user: UserId) -> HostrixResult<Option<Seen>> {
        if !removes(&entry.action) {
            return Ok(None);
        }
        let since = entry.at - chrono::Duration::minutes(10);
        let mut now = self.before(entry, Some(user), None).await?;
        now.retain(|e| removes(&e.action) && e.at >= since);
        now.insert(0, entry.clone());
        if now.len() < REMOVED {
            return Ok(None);
        }
        let who = self.name(entry).await?;
        Ok(Some(Seen {
            kind: "many_removed",
            key: who.clone(),
            severity: Severity::Critical,
            message: format!("{who} removed {} things within 10 minutes", now.len()),
            entries: seqs(&now),
        }))
    }

    /// A program that does what it never did.
    async fn program(&self, entry: &AuditEntry, user: UserId) -> HostrixResult<Option<Seen>> {
        let programs = self.stores.services().list().await?;
        let Some(program) = programs.iter().find(|p| p.user == user) else {
            return Ok(None);
        };
        let before = self.before(entry, Some(user), None).await?;
        let long = entry.at - chrono::Duration::days(DAYS);
        if before.len() < ACTIONS || before.last().is_none_or(|first| first.at > long) {
            return Ok(None);
        }
        let family = |action: &str| action.split('.').next().unwrap_or(action).to_owned();
        let does = family(&entry.action);
        if before.iter().any(|e| family(&e.action) == does) {
            return Ok(None);
        }
        Ok(Some(Seen {
            kind: "new_action",
            key: format!("{} {does}", program.name),
            severity: Severity::Warning,
            message: format!(
                "the program {} did {}, and never touched anything of that kind before",
                program.name, entry.action
            ),
            entries: vec![entry.seq],
        }))
    }

    /// Whom `entry` is of: a program by its name, a person by their address.
    async fn name(&self, entry: &AuditEntry) -> HostrixResult<String> {
        let Some(user) = entry.actor_user else {
            return Ok(entry.actor_name.clone());
        };
        let programs = self.stores.services().list().await?;
        if let Some(program) = programs.into_iter().find(|p| p.user == user) {
            return Ok(program.name);
        }
        Ok(match self.stores.users().get(user).await {
            Ok(user) => user.email,
            Err(error) if error.kind() == ErrorKind::NotFound => user.to_string(),
            Err(error) => return Err(error),
        })
    }

    /// Keeps `seen` and tells it, unless it was within a day.
    async fn keep(&self, entry: &AuditEntry, seen: Seen) -> HostrixResult<Option<AnomalyRecord>> {
        let record = AnomalyRecord {
            id: 0,
            kind: seen.kind.to_owned(),
            about: seen.key,
            level: match seen.severity {
                Severity::Info => "info",
                Severity::Warning => "warning",
                Severity::Critical => "critical",
            }
            .to_owned(),
            message: seen.message.clone(),
            user: entry.actor_user,
            ip: entry.ip.clone(),
            entries: serde_json::json!(seen.entries).to_string(),
            at: entry.at,
            state: "open".to_owned(),
            decided_by: None,
            decided_at: None,
            incident: None,
        };
        let kept = self.stores.security().note_anomaly(record).await?;
        let Some(kept) = kept else { return Ok(None) };
        let incident = self.incidents.take(&kept).await?;
        if seen.severity != Severity::Info {
            let clock = self.stores.clock();
            let alert = EventKind::Alert {
                severity: seen.severity,
                message: match incident {
                    Some(incident) => format!(
                        "unusual: {} (security incident {}: what could contain it waits for an \
                         answer)",
                        seen.message, incident.id
                    ),
                    None => format!("unusual: {}", seen.message),
                },
            };
            self.events.publish(Event::new(clock.as_ref(), None, alert));
        }
        Ok(Some(kept))
    }
}

/// The numbers of `entries`, at most a hundred.
fn seqs(entries: &[AuditEntry]) -> Vec<i64> {
    entries.iter().take(100).map(|e| e.seq).collect()
}
