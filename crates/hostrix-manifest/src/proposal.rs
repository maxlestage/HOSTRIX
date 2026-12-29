//! What the detection thinks a project needs, proposed to people before it
//! applies: each item is accepted, modified or refused, and the decision
//! holds for the next deployments.
//!
//! From [`hostrix_detector::needs::Needs`], one item per:
//!
//! - **variable** (`env.NAME`): accepted with a value, it is set; accepted
//!   while required and without a value (or a secret), the deployment
//!   checks that it is given (`[env]` or the secrets) and stops, saying
//!   which ones are missing, rather than starting an application that
//!   fails; modified, its value is set (never for a secret: its value goes
//!   in the secrets);
//! - **storage** (`storage.NAME`): accepted, a volume at the path proposed
//!   (modified: at another path);
//! - **service** (`service.postgresql`): accepted, the variable of its
//!   address is expected (modified: another variable);
//! - **resources** (`resources.memory_mib`, `resources.cpu_millis`):
//!   accepted, the limits of an instance (modified: other limits);
//! - **release** (`deploy.command`): accepted, what runs its migrations runs
//!   before each release (modified: another command);
//! - **worker** (`workers.NAME`): accepted, what does its background work
//!   runs beside the web instances (modified: another command);
//! - **hour** (`hours.NAME`): accepted, the line of `cron` proposed runs its
//!   command at its hours, in UTC (modified: another line);
//! - **folder** (`app.root`): of a repository that holds several
//!   applications, the folder of this one; modified, it is that one,
//!   whatever the `hostrix.toml` of the root says. It is chosen before the
//!   rest is read ([`crate::plan::read`]).
//!
//! What `hostrix.toml` already says is not proposed: it was decided there.
//! An item nobody decided yet does not apply, and the plan says so.

use std::collections::{BTreeMap, BTreeSet};

use hostrix_contracts::execution::{Trigger, Triggers};
use hostrix_contracts::model::{BEFORE_RELEASE, VolumeMount, Worker};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_detector::beside::Command;
use hostrix_detector::needs::Needs;
use serde::{Deserialize, Serialize};

use crate::plan::{Origin, Plan};

/// What an item of a proposal is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// A plain variable.
    Env,
    /// A variable whose value is a secret.
    Secret,
    /// Data kept in a volume.
    Storage,
    /// A service the application talks to.
    Service,
    /// The memory of an instance, in MiB.
    Memory,
    /// The CPU of an instance, in thousandths.
    Cpu,
    /// The command run once before each release.
    Release,
    /// The command of a process that runs beside the web instances.
    Worker,
    /// A command run at an hour: a line of `cron`, in UTC.
    Hour,
    /// The folder of the application in its repository.
    Folder,
}

/// What the folder of an application is decided by.
pub const FOLDER: &str = "app.root";

/// One thing proposed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposed {
    /// What it is decided by (`env.DATABASE_URL`, `storage.data`,
    /// `service.redis`, `resources.memory_mib`).
    pub key: String,
    /// What it is about.
    pub area: Area,
    /// The value proposed: a variable's example (empty when there is none),
    /// a volume's path, the variable of a service's address, a number.
    pub value: String,
    /// Whether the application fails without it (variables).
    #[serde(default)]
    pub required: bool,
    /// Why it is proposed, for people to read.
    pub reason: String,
    /// Whether it is a key that only the application uses, that HOSTRIX can
    /// make.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// The values that are likely, when they are known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// Everything proposed for a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    /// The items, by area then key.
    pub items: Vec<Proposed>,
    /// Whether what changes in the folders of the other applications of the
    /// repository is nothing to this one.
    #[serde(default)]
    pub apart: bool,
}

/// What people decided about an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "choice", rename_all = "snake_case")]
pub enum Decision {
    /// As proposed.
    Accepted,
    /// With another value.
    Modified {
        /// The value chosen.
        value: String,
    },
    /// Not wanted.
    Refused,
}

impl Decision {
    /// Its name (`accepted`, `modified`, `refused`).
    pub const fn choice(&self) -> &'static str {
        match self {
            Decision::Accepted => "accepted",
            Decision::Modified { .. } => "modified",
            Decision::Refused => "refused",
        }
    }

    /// The decision named `choice`, with `value` when modified.
    pub fn from_parts(choice: &str, value: Option<&str>) -> HostrixResult<Self> {
        match (choice, value) {
            ("accepted", None) => Ok(Decision::Accepted),
            ("refused", None) => Ok(Decision::Refused),
            ("modified", Some(value)) => Ok(Decision::Modified {
                value: value.to_owned(),
            }),
            ("modified", None) => Err(HostrixError::invalid("a modification needs its value")),
            ("accepted" | "refused", Some(_)) => Err(HostrixError::invalid(
                "only a modification comes with a value",
            )),
            (other, _) => Err(HostrixError::invalid(format!(
                "{other:?} is not a decision: accepted, modified or refused"
            ))),
        }
    }
}

/// What applying the decisions did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    /// The items decided, accepted or modified, that changed the plan.
    pub applied: Vec<String>,
    /// The items refused.
    pub refused: Vec<String>,
    /// The items nobody decided yet.
    pub pending: Vec<String>,
}

/// A variable name: letters, digits and `_`, not a digit first.
fn variable_name(name: &str) -> bool {
    name.len() <= 128
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !crate::RESERVED_VARIABLES.contains(&name)
        && !name.starts_with("HOSTRIX_")
}

/// What `plan`, made from `hostrix.toml` and the detection, leaves to
/// propose of `needs`.
pub fn propose(plan: &Plan, needs: &Needs) -> Proposal {
    let apart = needs.folders.as_ref().is_some_and(|folders| folders.apart);
    let mut items = Vec::new();
    if let Some(folders) = &needs.folders {
        items.push(Proposed {
            key: FOLDER.to_owned(),
            area: Area::Folder,
            value: folders.usual.clone(),
            required: false,
            reason: "the repository holds several applications".to_owned(),
            own: false,
            choices: folders.all.clone(),
        });
    }
    for env in &needs.env {
        if plan.env.contains_key(&env.name) || !variable_name(&env.name) {
            continue;
        }
        let mut reason = format!("read in {}", env.found_in.join(", "));
        if env.required {
            reason.push_str("; the application needs it");
        }
        if env.secret && env.own {
            reason.push_str("; only it uses it: HOSTRIX can make it");
        }
        items.push(Proposed {
            key: format!("env.{}", env.name),
            area: if env.secret { Area::Secret } else { Area::Env },
            value: env.example.clone().unwrap_or_default(),
            required: env.required,
            reason,
            own: env.secret && env.own,
            choices: Vec::new(),
        });
    }
    for storage in &needs.storage {
        let declared = plan
            .volumes
            .iter()
            .any(|v| v.name == storage.name || v.path == storage.path);
        if declared || !crate::volume_name(&storage.name) || !crate::volume_path(&storage.path) {
            continue;
        }
        items.push(Proposed {
            key: format!("storage.{}", storage.name),
            area: Area::Storage,
            value: storage.path.clone(),
            required: false,
            reason: storage.reason.clone(),
            own: false,
            choices: Vec::new(),
        });
    }
    for service in &needs.services {
        items.push(Proposed {
            key: format!("service.{}", service.service.key()),
            area: Area::Service,
            value: service.variable.clone(),
            required: false,
            reason: format!("{}: {} gives its address", service.reason, service.variable),
            own: false,
            choices: Vec::new(),
        });
    }
    if let Some(resources) = &needs.resources {
        if plan.run_limits.memory_mib.is_none() {
            items.push(Proposed {
                key: "resources.memory_mib".to_owned(),
                area: Area::Memory,
                value: resources.memory_mib.to_string(),
                required: false,
                reason: resources.reason.clone(),
                own: false,
                choices: Vec::new(),
            });
        }
        if plan.run_limits.cpu_millis.is_none() {
            items.push(Proposed {
                key: "resources.cpu_millis".to_owned(),
                area: Area::Cpu,
                value: resources.cpu_millis.to_string(),
                required: false,
                reason: resources.reason.clone(),
                own: false,
                choices: Vec::new(),
            });
        }
    }
    let said = |field: &str| plan.origins.get(field) == Some(&Origin::Manifest);
    let mut command = |key: String, area: Area, found: &Command| {
        items.push(Proposed {
            key,
            area,
            value: found.command.clone(),
            required: false,
            reason: found.reason.clone(),
            own: false,
            choices: Vec::new(),
        });
    };
    // Files alone run nothing.
    if plan.run.is_none() {
        return Proposal { items, apart };
    }
    if let Some(found) = &needs.migration
        && plan.before.is_none()
        && !said("deploy.command")
    {
        command("deploy.command".to_owned(), Area::Release, found);
    }
    let named = needs.processes.keys().any(|name| name != BEFORE_RELEASE);
    if plan.workers.is_empty() && !named && !said("workers") {
        for (name, found) in &needs.workers {
            command(format!("workers.{name}"), Area::Worker, found);
        }
    }
    let mut triggers = plan.triggers.triggers.iter();
    if !triggers.any(|trigger| trigger.schedule.is_some() && trigger.command.is_some()) {
        for (name, found) in &needs.hours {
            if hour(&found.command).is_some() {
                command(format!("hours.{name}"), Area::Hour, found);
            }
        }
    }
    Proposal { items, apart }
}

/// `command`, run where the project of `plan` is, with its limits.
fn command_of(plan: &Plan, command: &str) -> Worker {
    Worker {
        command: match &plan.member {
            Some(member) => hostrix_detector::workspace::start_in(member, command),
            None => command.to_owned(),
        },
        instances: 1,
        limits: plan.run_limits,
    }
}

/// The hours and the command of a line of `cron`: five fields, or a word
/// (`@hourly`), then the command.
fn hour(line: &str) -> Option<Trigger> {
    let line = line.trim();
    let fields = if line.starts_with('@') { 1 } else { 5 };
    let mut rest = line;
    for _ in 0..fields {
        rest = rest.split_once(char::is_whitespace)?.1.trim_start();
    }
    let schedule = line[..line.len() - rest.len()].trim_end();
    hostrix_scheduler::Schedule::parse(schedule).ok()?;
    let trigger = Trigger {
        event: None,
        schedule: Some(schedule.to_owned()),
        path: String::new(),
        command: Some(rest.to_owned()),
        attempts: None,
        timeout_secs: None,
        backoff_secs: None,
    };
    let alone = Triggers {
        triggers: vec![trigger.clone()],
        ..Triggers::default()
    };
    alone.problems().is_empty().then_some(trigger)
}

impl Proposal {
    /// The item decided by `key`.
    pub fn item(&self, key: &str) -> Option<&Proposed> {
        self.items.iter().find(|i| i.key == key)
    }

    /// The same, where the folder of the application can be chosen: before its
    /// first deployment too.
    #[must_use]
    pub fn with_folder(mut self) -> Self {
        if self.item(FOLDER).is_none() {
            let item = Proposed {
                key: FOLDER.to_owned(),
                area: Area::Folder,
                value: ".".to_owned(),
                required: false,
                reason: "where the application is in its repository".to_owned(),
                own: false,
                choices: Vec::new(),
            };
            self.items.insert(0, item);
        }
        self
    }

    /// Checks `decision` about `key`: the item exists and a modified value
    /// fits it.
    pub fn check(&self, key: &str, decision: &Decision) -> HostrixResult<()> {
        let item = self
            .item(key)
            .ok_or_else(|| HostrixError::not_found("proposed item", key))?;
        let Decision::Modified { value } = decision else {
            return Ok(());
        };
        let fits = match item.area {
            Area::Env => {
                return if value.len() > 4096 || value.contains('\0') {
                    Err(HostrixError::invalid(format!(
                        "the value of {key} is too long or holds a NUL"
                    )))
                } else {
                    Ok(())
                };
            }
            Area::Secret => {
                return Err(HostrixError::invalid(format!(
                    "{key} is a secret: set its value in the secrets of the application, then accept it"
                )));
            }
            Area::Storage => crate::volume_path(value),
            Area::Service => variable_name(value),
            Area::Release | Area::Worker => {
                !value.trim().is_empty()
                    && value.len() <= 4096
                    && !value.chars().any(char::is_control)
            }
            Area::Hour => hour(value).is_some(),
            Area::Folder => {
                let mut problems = Vec::new();
                crate::check_relative(FOLDER, value, &mut problems);
                value.len() <= 1024 && problems.is_empty()
            }
            Area::Memory => value
                .parse::<u32>()
                .is_ok_and(|mib| (16..=1024 * 1024).contains(&mib)),
            Area::Cpu => value
                .parse::<u32>()
                .is_ok_and(|millis| (10..=1024 * 1000).contains(&millis)),
        };
        if fits {
            Ok(())
        } else {
            let expected = match item.area {
                Area::Storage => "an absolute path inside the container",
                Area::Service => "a variable name (letters, digits and _)",
                Area::Release | Area::Worker => "a command, on one line",
                Area::Hour => "a line of cron, in UTC (`0 3 * * * a command`)",
                Area::Folder => "a folder of the repository",
                Area::Memory => "MiB, from 16 to 1048576",
                _ => "thousandths of a CPU, from 10 to 1024000",
            };
            Err(HostrixError::invalid(format!(
                "{value:?} does not fit {key}: {expected}"
            )))
        }
    }

    /// Applies `decisions` (by key) to `plan`. A decision whose item is no
    /// longer proposed is left aside; one that no longer fits is an error.
    pub fn apply(
        &self,
        plan: &mut Plan,
        decisions: &BTreeMap<String, Decision>,
    ) -> HostrixResult<Applied> {
        let mut done = Applied::default();
        for item in &self.items {
            // Chosen already, or taken as it is: the plan says when it may be
            // another.
            if item.area == Area::Folder {
                continue;
            }
            let Some(decision) = decisions.get(&item.key) else {
                done.pending.push(item.key.clone());
                continue;
            };
            self.check(&item.key, decision)?;
            let value = match decision {
                Decision::Refused => {
                    done.refused.push(item.key.clone());
                    continue;
                }
                Decision::Accepted => item.value.clone(),
                Decision::Modified { value } => value.clone(),
            };
            let name = item.key.split_once('.').map_or("", |(_, name)| name);
            match item.area {
                Area::Env if !value.is_empty() => {
                    plan.env.insert(name.to_owned(), value);
                }
                Area::Env | Area::Secret => {
                    if item.required {
                        plan.expected_env.insert(name.to_owned());
                    }
                }
                Area::Storage => plan.volumes.push(VolumeMount {
                    name: name.to_owned(),
                    path: value,
                }),
                Area::Service => {
                    plan.expected_env.insert(value);
                }
                Area::Release => {
                    let mut before = command_of(plan, &value);
                    before.limits.timeout_secs = Some(crate::plan::BEFORE_WITHIN);
                    plan.before = Some(before);
                }
                Area::Worker => {
                    let worker = command_of(plan, &value);
                    plan.workers.insert(name.to_owned(), worker);
                }
                Area::Hour => plan.triggers.triggers.extend(hour(&value)),
                Area::Folder => {}
                Area::Memory => {
                    plan.run_limits.memory_mib = value.parse().ok();
                    plan.origins.insert("memory".to_owned(), Origin::Accepted);
                }
                Area::Cpu => {
                    plan.run_limits.cpu_millis = value.parse().ok();
                    plan.origins.insert("cpu".to_owned(), Origin::Accepted);
                }
            }
            done.applied.push(item.key.clone());
        }
        if !done.pending.is_empty() {
            plan.warnings.push(format!(
                "{} proposed and not decided yet: {} (accept, modify or refuse them)",
                if done.pending.len() == 1 {
                    "1 need".to_owned()
                } else {
                    format!("{} needs", done.pending.len())
                },
                done.pending.join(", ")
            ));
        }
        Ok(done)
    }
}

impl Plan {
    /// The variables the application expects that neither `[env]` nor
    /// `provided` (the names of its secrets) gives.
    pub fn missing_env(&self, provided: &BTreeSet<String>) -> Vec<String> {
        self.expected_env
            .iter()
            .filter(|name| !self.env.contains_key(*name) && !provided.contains(*name))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests;
