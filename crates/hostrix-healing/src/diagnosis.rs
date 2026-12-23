//! From what is seen to what it probably is, how sure that is, and what
//! could repair it, the least first.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_core::id::AppId;
use hostrix_monitor::{Check, Fault, Level, Symptom};
use serde::{Deserialize, Serialize};

/// What an action may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Nothing is lost nor interrupted.
    Safe,
    /// The application may be interrupted for a moment.
    Interrupts,
    /// Deletes what can be made again (old builds, caches).
    Discards,
    /// May lose data for good. A person decides, always: no setting lets
    /// HOSTRIX do it by itself.
    Destroys,
}

/// Something HOSTRIX can do about a fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Routes the domains again, to the instances alive.
    RestoreRoutes,
    /// Asks for the certificate again.
    Renew,
    /// Backs the server up now.
    BackUp,
    /// Starts the instances of the current release again.
    Restart,
    /// Goes back to the last release that went live.
    RollBack,
    /// Builds the current release again from its commit.
    Rebuild,
    /// Leaves the application stopped, no longer started again, until a
    /// person looks at it.
    Quarantine,
    /// Deletes old artifacts, images and caches.
    CleanUp,
    /// Puts the last sound snapshot of the database in its place: what was
    /// written since is lost.
    RestoreDatabase,
}

impl Action {
    /// Every action.
    pub const ALL: [Action; 9] = [
        Action::RestoreRoutes,
        Action::Renew,
        Action::BackUp,
        Action::Restart,
        Action::RollBack,
        Action::Rebuild,
        Action::Quarantine,
        Action::CleanUp,
        Action::RestoreDatabase,
    ];

    /// What it may cost.
    pub const fn risk(self) -> Risk {
        match self {
            Action::RestoreRoutes | Action::Renew | Action::BackUp => Risk::Safe,
            Action::Restart | Action::RollBack | Action::Rebuild | Action::Quarantine => {
                Risk::Interrupts
            }
            Action::CleanUp => Risk::Discards,
            Action::RestoreDatabase => Risk::Destroys,
        }
    }

    /// Its name, as written.
    pub const fn name(self) -> &'static str {
        match self {
            Action::RestoreRoutes => "restore_routes",
            Action::Renew => "renew",
            Action::BackUp => "back_up",
            Action::Restart => "restart",
            Action::RollBack => "roll_back",
            Action::Rebuild => "rebuild",
            Action::Quarantine => "quarantine",
            Action::CleanUp => "clean_up",
            Action::RestoreDatabase => "restore_database",
        }
    }

    /// The action `name`.
    pub fn named(name: &str) -> Option<Self> {
        Action::ALL.into_iter().find(|a| a.name() == name)
    }

    /// What it does, for people.
    pub const fn said(self) -> &'static str {
        match self {
            Action::RestoreRoutes => "route its domains again",
            Action::Renew => "ask for the certificate again",
            Action::BackUp => "back the server up now",
            Action::Restart => "start its instances again",
            Action::RollBack => "go back to the last release that went live",
            Action::Rebuild => "build the running release again from its commit",
            Action::Quarantine => "leave it stopped until a person looks at it",
            Action::CleanUp => "delete old artifacts, images and caches",
            Action::RestoreDatabase => {
                "put the last sound snapshot of the database back (what was written since is lost)"
            }
        }
    }
}

/// What HOSTRIX makes of a check that is not fine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnosis {
    /// What it is about (`app shop`).
    pub subject: String,
    /// The application, if any.
    pub app: Option<AppId>,
    /// The kind of trouble.
    pub fault: Fault,
    /// What is seen.
    pub symptom: Symptom,
    /// How bad.
    pub level: Level,
    /// Since when.
    pub since: DateTime<Utc>,
    /// How sure it is that the actions below repair it, in percent.
    pub confidence: u8,
    /// What makes it think so.
    pub evidence: Vec<String>,
    /// What could repair it, the first to try first; empty: a person must
    /// look.
    pub actions: Vec<Action>,
}

/// How recent a release is suspected before anything else.
const RECENT: Duration = Duration::from_secs(3600);

/// After how long a fault is no longer a passing one.
const LASTS: Duration = Duration::from_secs(600);

/// What `check` probably is; `None` when it is fine. `live_since`: how long
/// the release of its application has been live.
pub fn diagnose(
    check: &Check,
    live_since: Option<Duration>,
    now: DateTime<Utc>,
) -> Option<Diagnosis> {
    let symptom = check.symptom?;
    let recent = live_since.is_some_and(|age| age < RECENT);
    let mut evidence = vec![check.message.clone()];
    if recent {
        evidence.push(format!(
            "its release went live {} minute(s) ago",
            live_since.unwrap_or_default().as_secs() / 60
        ));
    }
    // A release just put live is the first suspect; an older one that
    // worked until now is started again first.
    let blamed: Vec<Action> = if recent {
        vec![Action::RollBack, Action::Restart]
    } else {
        vec![Action::Restart]
    };
    let (mut confidence, actions): (u8, Vec<Action>) = match symptom {
        // Started again five times already by the supervisor.
        Symptom::CrashLoop => (95, vec![Action::RollBack, Action::Quarantine]),
        Symptom::Stopped => (90, vec![Action::Restart, Action::RollBack]),
        Symptom::Missing => (85, vec![Action::Restart]),
        Symptom::NoConnection if recent => (85, blamed),
        Symptom::NoConnection => (85, vec![Action::Restart, Action::RollBack]),
        Symptom::WrongAnswer => (if recent { 85 } else { 70 }, blamed),
        // What fails may be elsewhere: its database, a service it calls.
        Symptom::RequestsFail => (if recent { 85 } else { 50 }, blamed),
        Symptom::NearLimit => (60, vec![Action::Restart]),
        Symptom::DiskFull => (80, vec![Action::CleanUp]),
        Symptom::NotRouted => (95, vec![Action::RestoreRoutes]),
        Symptom::CertificateEnds | Symptom::CertificateFailed | Symptom::CertificateMissing => {
            (85, vec![Action::Renew])
        }
        Symptom::BackupLate | Symptom::BackupFailed => (80, vec![Action::BackUp]),
        Symptom::ArtifactDamaged => (90, vec![Action::Rebuild]),
        Symptom::DatabaseDamaged => (80, vec![Action::RestoreDatabase]),
        // Nothing HOSTRIX could do would repair these.
        Symptom::Quarantined
        | Symptom::MemoryShort
        | Symptom::Busy
        | Symptom::ProxyDown
        | Symptom::BackupNone
        | Symptom::BackupBroken
        | Symptom::AuditBroken
        | Symptom::DataAbroad
        | Symptom::NodeLost
        | Symptom::RegionLost
        | Symptom::NodeHeld
        | Symptom::PluginDown
        | Symptom::PluginHeld
        // What a person asked to be told of: theirs to judge.
        | Symptom::RuleHeld => (0, Vec::new()),
    };
    let lasted = (now - check.since).to_std().unwrap_or_default();
    if lasted >= LASTS && !actions.is_empty() {
        confidence = confidence.saturating_add(5).min(99);
        evidence.push(format!("it lasts since {} minutes", lasted.as_secs() / 60));
    }
    Some(Diagnosis {
        subject: check.subject.clone(),
        app: check.app,
        fault: check.fault,
        symptom,
        level: check.level,
        since: check.since,
        confidence,
        evidence,
        actions,
    })
}
