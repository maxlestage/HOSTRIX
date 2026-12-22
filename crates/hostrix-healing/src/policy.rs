//! What a policy allows: repair, ask, wait, or leave it to a person. Only
//! reads: every decision can be tested without a server.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_config::{HealingPolicy, HostrixConfig};
use hostrix_database::models::RepairRecord;
use hostrix_monitor::{Fault, Level};
use serde::{Deserialize, Serialize};

use crate::diagnosis::{Action, Diagnosis, Risk};
use crate::state;

/// Who decides of a repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Nobody: HOSTRIX only alerts.
    Off,
    /// A person, each time.
    Ask,
    /// HOSTRIX, within the policy.
    Auto,
}

/// What may be done about a kind of fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Who decides.
    pub mode: Mode,
    /// Below this, nothing is done.
    pub min_level: Level,
    /// Below this confidence, a person is asked.
    pub min_confidence: u8,
    /// How long the fault must last first, in seconds.
    pub after_secs: u32,
    /// How many times each action is tried…
    pub attempts: u32,
    /// …within this many seconds.
    pub within_secs: u32,
    /// How long between two tries, in seconds; doubled each time.
    pub wait_secs: u32,
}

impl Policy {
    /// The policy of `fault` when the configuration says nothing.
    pub const fn default_of(fault: Fault) -> Self {
        const HOUR: u32 = 3600;
        const DAY: u32 = 24 * HOUR;
        let base = Policy {
            mode: Mode::Auto,
            min_level: Level::Warning,
            min_confidence: 80,
            after_secs: 60,
            attempts: 3,
            within_secs: HOUR,
            wait_secs: 60,
        };
        match fault {
            Fault::Process | Fault::Proxy => base,
            Fault::Tcp => Policy {
                after_secs: 120,
                attempts: 2,
                wait_secs: 120,
                ..base
            },
            Fault::Http => Policy {
                after_secs: 180,
                attempts: 2,
                wait_secs: 300,
                ..base
            },
            // Its authority refuses who asks too often.
            Fault::Certificate => Policy {
                after_secs: HOUR,
                within_secs: DAY,
                wait_secs: 6 * HOUR,
                ..base
            },
            Fault::Backup => Policy {
                after_secs: HOUR,
                within_secs: DAY,
                wait_secs: HOUR,
                ..base
            },
            // Deletes, or changes what runs without being broken yet.
            Fault::Disk => Policy {
                mode: Mode::Ask,
                attempts: 2,
                within_secs: DAY,
                wait_secs: HOUR,
                ..base
            },
            Fault::Memory => Policy {
                mode: Mode::Ask,
                after_secs: 600,
                attempts: 2,
                within_secs: DAY,
                wait_secs: HOUR,
                ..base
            },
            Fault::Corruption => Policy {
                mode: Mode::Ask,
                min_level: Level::Critical,
                attempts: 1,
                within_secs: DAY,
                ..base
            },
            Fault::Cpu | Fault::Node => Policy {
                mode: Mode::Off,
                ..base
            },
        }
    }

    fn changed_by(mut self, by: &HealingPolicy) -> Self {
        if let Some(mode) = by.mode {
            self.mode = match mode {
                hostrix_config::HealingMode::Off => Mode::Off,
                hostrix_config::HealingMode::Ask => Mode::Ask,
                hostrix_config::HealingMode::Auto => Mode::Auto,
            };
        }
        self.min_confidence = by.min_confidence.unwrap_or(self.min_confidence);
        self.after_secs = by.after_secs.unwrap_or(self.after_secs);
        self.attempts = by.attempts.unwrap_or(self.attempts);
        self.within_secs = by.within_secs.unwrap_or(self.within_secs);
        self.wait_secs = by.wait_secs.unwrap_or(self.wait_secs);
        self
    }

    /// How long to wait after the `tried`th try.
    fn wait(&self, tried: u32) -> Duration {
        let doubled = 1u32 << tried.saturating_sub(1).min(16);
        Duration::from_secs(u64::from(self.wait_secs.saturating_mul(doubled)))
    }
}

/// The policies of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policies {
    /// Whether anything is repaired, or asked, at all.
    pub enabled: bool,
    /// The most repairs HOSTRIX starts by itself in an hour, for the whole
    /// server: past it, something larger is wrong.
    pub max_per_hour: u32,
    /// How long a question waits for an answer.
    pub answer_within: Duration,
    /// Whether an application may be rolled back without a person
    /// (`deployments.auto_rollback`).
    pub roll_back_alone: bool,
    changed: BTreeMap<String, HealingPolicy>,
}

impl From<&HostrixConfig> for Policies {
    fn from(config: &HostrixConfig) -> Self {
        let settings = &config.healing;
        Policies {
            roll_back_alone: config.deployments.auto_rollback,
            enabled: settings.enabled,
            max_per_hour: settings.max_per_hour,
            answer_within: Duration::from_secs(u64::from(settings.answer_hours) * 3600),
            changed: settings.policy.clone(),
        }
    }
}

impl Policies {
    /// The policy of `fault`.
    pub fn of(&self, fault: Fault) -> Policy {
        let policy = Policy::default_of(fault);
        let name = serde_json::to_value(fault)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        match self.changed.get(&name) {
            Some(by) => policy.changed_by(by),
            None => policy,
        }
    }
}

/// What to do of a diagnosis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Nothing, and why.
    Nothing(String),
    /// Nothing yet, and why.
    Wait(String),
    /// A person is asked whether to.
    Ask {
        /// What.
        action: Action,
        /// Why not by itself.
        why: String,
    },
    /// It is done now.
    Act(Action),
    /// Nothing HOSTRIX may still try: a person must look.
    Person(String),
}

/// What the server is doing, when deciding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Now {
    /// The repairs it started by itself in the last hour.
    pub started_this_hour: u32,
    /// Whether the application is being deployed.
    pub deploying: bool,
}

/// What `policies` say of `diagnosis`, `past` being the repairs already
/// made or asked for its subject.
pub fn decide(
    policies: &Policies,
    diagnosis: &Diagnosis,
    past: &[RepairRecord],
    server: Now,
    now: DateTime<Utc>,
) -> Decision {
    let policy = policies.of(diagnosis.fault);
    if !policies.enabled || policy.mode == Mode::Off {
        return Decision::Nothing("no repair is allowed for it".into());
    }
    if diagnosis.level < policy.min_level {
        return Decision::Nothing("not bad enough".into());
    }
    if let Some(open) = past.iter().find(|r| state::is_open(&r.state)) {
        return Decision::Wait(format!("{} is {}", open.action, open.state));
    }
    let ago = |at: DateTime<Utc>| (now - at).to_std().unwrap_or_default();
    if ago(diagnosis.since) < Duration::from_secs(u64::from(policy.after_secs)) {
        return Decision::Wait("it may pass by itself".into());
    }
    if diagnosis.actions.is_empty() {
        return Decision::Person("nothing HOSTRIX can do repairs it".into());
    }
    if server.deploying {
        return Decision::Wait("a deployment is under way".into());
    }
    let within = Duration::from_secs(u64::from(policy.within_secs));
    let recent = |action: Action| {
        past.iter()
            .filter(move |r| r.action == action.name() && ago(r.created_at) < within)
    };
    let mut refused = false;
    for action in &diagnosis.actions {
        // A person said no, or nothing: not asked again for a while.
        if recent(*action).any(|r| r.state == state::REFUSED || r.state == state::EXPIRED) {
            refused = true;
            continue;
        }
        if recent(*action).any(|r| r.state == state::IMPOSSIBLE) {
            continue;
        }
        let tried: Vec<_> = recent(*action)
            .filter(|r| r.state == state::DONE || r.state == state::FAILED)
            .collect();
        let count = u32::try_from(tried.len()).unwrap_or(u32::MAX);
        if count >= policy.attempts {
            continue;
        }
        if let Some(last) = tried.iter().filter_map(|r| r.ended_at).max()
            && ago(last) < policy.wait(count)
        {
            return Decision::Wait(format!("{} was just tried", action.name()));
        }
        let ask = |why: &str| Decision::Ask {
            action: *action,
            why: why.to_owned(),
        };
        // First, whatever the settings say.
        if action.risk() == Risk::Destroys {
            return ask("it may lose data: a person decides, always");
        }
        if *action == Action::RollBack && !policies.roll_back_alone {
            return ask("deployments.auto_rollback is off");
        }
        if policy.mode == Mode::Ask {
            return ask("the policy asks a person");
        }
        if diagnosis.confidence < policy.min_confidence {
            return ask("the diagnosis is not sure enough");
        }
        if server.started_this_hour >= policies.max_per_hour {
            return Decision::Person(format!(
                "HOSTRIX already made {} repairs in the last hour: something larger is wrong",
                server.started_this_hour
            ));
        }
        return Decision::Act(*action);
    }
    if refused {
        Decision::Nothing("a person did not want it repaired".into())
    } else {
        Decision::Person("everything allowed was tried".into())
    }
}
