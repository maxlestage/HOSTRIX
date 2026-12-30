//! What HOSTRIX runs of an application besides the requests of its visitors:
//! **executions**, HTTP calls HOSTRIX makes to it, kept until they succeed.
//!
//! An application says in its manifest what starts one ([`Triggers`]): the
//! messages of a queue, an event, an hour, a workflow; anyone allowed asks
//! for one by the API. An execution that fails is tried again, later each
//! time, as many times as it may ([`Attempts`]); what it answered is kept.
//!
//! An execution is made **at least once**: HOSTRIX stopped in the middle of
//! one makes it again. [`EXECUTION_HEADER`] is the same each time.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use hostrix_core::error::{HostrixError, HostrixResult};

/// The identifier of the execution, the same at each attempt.
pub const EXECUTION_HEADER: &str = "x-hostrix-execution";
/// Which attempt it is, 1 for the first.
pub const ATTEMPT_HEADER: &str = "x-hostrix-attempt";
/// What started it ([`Source`]).
pub const SOURCE_HEADER: &str = "x-hostrix-source";
/// The queue, the event, the schedule or the workflow.
pub const NAME_HEADER: &str = "x-hostrix-name";
/// What only HOSTRIX and the application know: [`TOKEN_VARIABLE`].
pub const TOKEN_HEADER: &str = "x-hostrix-token";
/// The variable an application compares [`TOKEN_HEADER`] with.
pub const TOKEN_VARIABLE: &str = "HOSTRIX_CALL_TOKEN";

/// The largest message, and the largest answer kept, in bytes.
pub const MAX_BODY: usize = 256 * 1024;
/// The longest an execution may wait before it starts: 30 days.
pub const MAX_DELAY_SECS: u32 = 30 * 24 * 3600;
/// The longest wait between two attempts, in seconds.
pub const MAX_BACKOFF_SECS: u32 = 3600;
/// The most steps of a workflow.
pub const MAX_STEPS: usize = 50;

/// The events of HOSTRIX an application may ask for: those of itself. An
/// event of applications has a dot in its name (`order.paid`).
pub const EVENTS: [&str; 7] = [
    "alert",
    "backup_completed",
    "deployment_failed",
    "deployment_succeeded",
    "git_pushed",
    "incident_changed",
    "release_published",
];

/// How an execution is tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempts {
    /// How many times in all.
    pub attempts: u32,
    /// The time each one has to answer, in seconds.
    pub timeout_secs: u32,
    /// The wait before the second one, in seconds: it doubles each time.
    pub backoff_secs: u32,
}

impl Default for Attempts {
    fn default() -> Self {
        Attempts {
            attempts: 5,
            timeout_secs: 60,
            backoff_secs: 10,
        }
    }
}

impl Attempts {
    /// What is said, the rest as usual.
    pub fn or_usual(attempts: Option<u32>, timeout: Option<u32>, backoff: Option<u32>) -> Self {
        let usual = Attempts::default();
        Attempts {
            attempts: attempts.unwrap_or(usual.attempts),
            timeout_secs: timeout.unwrap_or(usual.timeout_secs),
            backoff_secs: backoff.unwrap_or(usual.backoff_secs),
        }
    }

    /// Refuses what cannot be.
    pub fn check(&self) -> HostrixResult<()> {
        for (field, value, least, most) in [
            ("attempts", self.attempts, 1, 20),
            ("timeout_secs", self.timeout_secs, 1, 3600),
            ("backoff_secs", self.backoff_secs, 1, MAX_BACKOFF_SECS),
        ] {
            if value < least || value > most {
                return Err(HostrixError::invalid(format!(
                    "{field} goes from {least} to {most}"
                )));
            }
        }
        Ok(())
    }

    /// The wait after the attempt `made` failed, in seconds.
    pub fn wait_after(&self, made: u32) -> u32 {
        let doublings = made.saturating_sub(1).min(12);
        self.backoff_secs
            .saturating_mul(1 << doublings)
            .min(MAX_BACKOFF_SECS)
    }
}

/// Refuses what is no path of an application.
pub fn check_path(path: &str) -> HostrixResult<()> {
    let fine = path.starts_with('/')
        && path.len() <= 1024
        && path.bytes().all(|b| b.is_ascii_graphic() && b != b'#');
    if fine {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "{path:?} is not a path: it starts with /, without spaces, like \"/emails\""
        )))
    }
}

/// Refuses what is no name of a queue, a workflow or a step.
pub fn check_name(name: &str) -> HostrixResult<()> {
    let fine = !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if fine {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "{name:?} is not a name (lowercase letters, digits, - and _, 63 at most)"
        )))
    }
}

/// Refuses what is no name of an event of applications.
pub fn check_event(name: &str) -> HostrixResult<()> {
    let fine = name.contains('.')
        && name.len() <= 100
        && name.split('.').all(|part| check_name(part).is_ok());
    if fine {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "{name:?} is not an event of applications (`order.paid`)"
        )))
    }
}

/// A queue: each message is given to a path of the application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queue {
    /// Where its messages go.
    pub path: String,
    /// How many are given at once; 10 when it says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<u16>,
    /// How many times each is tried in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// The time each one has, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    /// The wait before the second attempt, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_secs: Option<u32>,
}

impl Queue {
    /// How many of its messages are given at once.
    pub fn at_once(&self) -> usize {
        usize::from(self.concurrency.unwrap_or(10))
    }

    /// How each message is tried.
    pub fn tried(&self) -> Attempts {
        Attempts::or_usual(self.attempts, self.timeout_secs, self.backoff_secs)
    }
}

/// What starts a call to a path of the application by itself: an event or an
/// hour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    /// The event: one of [`EVENTS`], or one of the applications of the same
    /// project (`order.paid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// The hour, a cron expression in UTC (`0 3 * * *`, `@hourly`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// What is called; empty when a command is run instead.
    #[serde(default)]
    pub path: String,
    /// The command run in its place, in an instance of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// How many times it is tried in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// The time each attempt has, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    /// The wait before the second attempt, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_secs: Option<u32>,
}

/// What a command is written after, where a path is expected: no path starts
/// so.
const COMMAND: &str = "$ ";

/// The time a command has, when nothing is said.
const COMMAND_WITHIN: u32 = 900;

/// `command` as the target of an execution, if it can be one.
pub fn command_target(command: &str) -> HostrixResult<String> {
    if command.trim().is_empty() || command.len() > 1000 || command.chars().any(char::is_control) {
        return Err(HostrixError::invalid(
            "command: a command, on one line, of 1000 characters at most",
        ));
    }
    Ok(format!("{COMMAND}{command}"))
}

/// The command that `target`, of an execution, is; `None` for a path.
pub fn command_in(target: &str) -> Option<&str> {
    target.strip_prefix(COMMAND)
}

impl Attempts {
    /// Those of a command. It is not made to be run twice, unless something
    /// says so.
    pub fn of_command(
        attempts: Option<u32>,
        timeout_secs: Option<u32>,
        backoff_secs: Option<u32>,
    ) -> Self {
        let within = timeout_secs.or(Some(COMMAND_WITHIN));
        Self::or_usual(attempts.or(Some(1)), within, backoff_secs)
    }
}

impl Trigger {
    /// How each call is tried.
    pub fn tried(&self) -> Attempts {
        let how = match self.command {
            Some(_) => Attempts::of_command,
            None => Attempts::or_usual,
        };
        how(self.attempts, self.timeout_secs, self.backoff_secs)
    }

    /// What it calls, or runs, as an execution names it.
    pub fn target(&self) -> String {
        match &self.command {
            Some(command) => format!("{COMMAND}{command}"),
            None => self.path.clone(),
        }
    }

    fn check_target(&self) -> HostrixResult<()> {
        match &self.command {
            None => check_path(&self.path),
            Some(_) if !self.path.is_empty() => {
                Err(HostrixError::invalid("either path or command"))
            }
            Some(command) => command_target(command).map(drop),
        }
    }
}

/// A step of a workflow: a call to a path of the application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Its name.
    pub name: String,
    /// What is called.
    pub path: String,
    /// The steps that succeed before it starts; none: it starts at once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// How many times it is tried in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// The time each attempt has, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    /// The wait before the second attempt, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_secs: Option<u32>,
}

impl Step {
    /// How it is tried.
    pub fn tried(&self) -> Attempts {
        Attempts::or_usual(self.attempts, self.timeout_secs, self.backoff_secs)
    }
}

/// Steps in an order: each starts once those it is after succeeded, and
/// receives what they answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    /// Its steps.
    pub steps: Vec<Step>,
}

impl Workflow {
    /// Refuses steps that cannot all run.
    pub fn check(&self) -> HostrixResult<()> {
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err(HostrixError::invalid(format!(
                "a workflow has 1 to {MAX_STEPS} steps"
            )));
        }
        let mut names = BTreeSet::new();
        for step in &self.steps {
            check_name(&step.name)?;
            if !names.insert(step.name.as_str()) {
                return Err(HostrixError::invalid(format!(
                    "the step {} is there twice",
                    step.name
                )));
            }
        }
        for step in &self.steps {
            let inside = |error: HostrixError| error.context(format!("the step {}", step.name));
            check_path(&step.path).map_err(inside)?;
            step.tried().check().map_err(inside)?;
            if let Some(unknown) = step.after.iter().find(|a| !names.contains(a.as_str())) {
                return Err(HostrixError::invalid(format!(
                    "the step {} is after {unknown}, which is no step",
                    step.name
                )));
            }
        }
        // Those that can run, until none is left: a loop leaves some.
        let mut done = BTreeSet::new();
        while done.len() < self.steps.len() {
            let ready: Vec<&str> = self.ready(&done).iter().map(|s| s.name.as_str()).collect();
            if ready.is_empty() {
                let waiting: Vec<&str> = names.difference(&done).copied().collect();
                return Err(HostrixError::invalid(format!(
                    "the steps {} wait for each other",
                    waiting.join(", ")
                )));
            }
            done.extend(ready);
        }
        Ok(())
    }

    /// The steps not `done` whose turn has come.
    pub fn ready<'a>(&'a self, done: &BTreeSet<&str>) -> Vec<&'a Step> {
        self.steps
            .iter()
            .filter(|step| {
                !done.contains(step.name.as_str())
                    && step.after.iter().all(|name| done.contains(name.as_str()))
            })
            .collect()
    }
}

/// What starts executions of an application, as its manifest says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Triggers {
    /// Its queues, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub queues: BTreeMap<String, Queue>,
    /// What events and hours call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<Trigger>,
    /// Its workflows, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub workflows: BTreeMap<String, Workflow>,
}

impl Triggers {
    /// Whether nothing starts by itself.
    pub fn is_empty(&self) -> bool {
        *self == Triggers::default()
    }

    /// Every problem, each with where it is. Schedules are read by who
    /// knows cron.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut check = |place: &str, result: HostrixResult<()>| {
            if let Err(error) = result {
                out.push(format!("{place}: {error}"));
            }
        };
        for (name, queue) in &self.queues {
            let place = format!("queues.{name}");
            check(&place, check_name(name));
            check(&place, check_path(&queue.path));
            check(&place, queue.tried().check());
            if queue.at_once() == 0 || queue.at_once() > 100 {
                check(
                    &place,
                    Err(HostrixError::invalid("concurrency goes from 1 to 100")),
                );
            }
        }
        for trigger in &self.triggers {
            let place = format!("triggers ({})", trigger.target());
            check(&place, trigger.check_target());
            check(&place, trigger.tried().check());
            check(
                &place,
                match (&trigger.event, &trigger.schedule) {
                    (Some(event), None) if EVENTS.contains(&event.as_str()) => Ok(()),
                    (Some(event), None) => check_event(event).map_err(|_| {
                        HostrixError::invalid(format!(
                            "{event:?} is no event: one of {}, or one of applications \
                             (`order.paid`)",
                            EVENTS.join(", ")
                        ))
                    }),
                    (None, Some(_)) => Ok(()),
                    _ => Err(HostrixError::invalid("either event or schedule")),
                },
            );
        }
        for (name, workflow) in &self.workflows {
            let place = format!("workflows.{name}");
            check(&place, check_name(name));
            check(&place, workflow.check());
        }
        out
    }
}

macro_rules! names {
    ($(#[$doc:meta])* $name:ident { $($(#[$each:meta])* $variant:ident => $text:literal,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$each])* $variant,)* }

        impl $name {
            /// Its name, as stored and written in JSON.
            pub const fn name(self) -> &'static str {
                match self { $($name::$variant => $text,)* }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }

        impl std::str::FromStr for $name {
            type Err = HostrixError;

            fn from_str(text: &str) -> HostrixResult<Self> {
                match text {
                    $($text => Ok($name::$variant),)*
                    _ => Err(HostrixError::invalid(format!(
                        "{text:?} is not one of {}", [$($text),*].join(", ")
                    ))),
                }
            }
        }
    };
}

names! {
    /// Where an execution is.
    ExecutionState {
        /// Its turn, or its next attempt, comes.
        Waiting => "waiting",
        /// The application works on it; of a workflow, some steps do.
        Running => "running",
        /// The application answered 2xx.
        Succeeded => "succeeded",
        /// It failed, with no attempt left.
        Failed => "failed",
        /// Someone stopped it.
        Cancelled => "cancelled",
    }
}

names! {
    /// What started an execution.
    Source {
        /// Someone, by the API.
        Asked => "asked",
        /// A message of a queue.
        Queue => "queue",
        /// An event.
        Event => "event",
        /// An hour.
        Schedule => "schedule",
        /// A workflow, all its steps together.
        Workflow => "workflow",
        /// A step of a workflow.
        Step => "step",
    }
}

impl ExecutionState {
    /// Whether nothing more happens to it by itself.
    pub const fn is_finished(self) -> bool {
        !matches!(self, ExecutionState::Waiting | ExecutionState::Running)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn step(name: &str, after: &[&str]) -> Step {
        Step {
            name: name.into(),
            path: format!("/{name}"),
            after: after.iter().map(|a| (*a).to_owned()).collect(),
            attempts: None,
            timeout_secs: None,
            backoff_secs: None,
        }
    }

    #[test]
    fn a_trigger_calls_a_path_or_runs_a_command() {
        let read = |said: &str| {
            let trigger: Trigger = serde_json::from_str(said).unwrap();
            let triggers = Triggers {
                triggers: vec![trigger.clone()],
                ..Triggers::default()
            };
            (trigger.target(), triggers.problems().join("; "))
        };
        let (target, problems) = read(r#"{"schedule":"@hourly","command":"rake clean"}"#);
        assert_eq!((target.as_str(), problems.as_str()), ("$ rake clean", ""));
        assert_eq!(command_in(&target), Some("rake clean"));
        let (target, _) = read(r#"{"schedule":"@hourly","path":"/clean"}"#);
        assert_eq!((target.as_str(), command_in(&target)), ("/clean", None));
        // A path that would be read as a command.
        for wrong in [
            r#"{"schedule":"@hourly"}"#,
            r#"{"schedule":"@hourly","path":"$ rake"}"#,
            r#"{"schedule":"@hourly","path":"/a","command":"b"}"#,
            r#"{"schedule":"@hourly","command":" "}"#,
            r#"{"schedule":"@hourly","command":"a\nb"}"#,
        ] {
            assert_ne!(read(wrong).1, "", "{wrong}");
        }
    }

    #[test]
    fn the_wait_doubles_up_to_an_hour() {
        let tried = Attempts::default();
        let waits: Vec<u32> = [1, 2, 3, 9, 20].map(|n| tried.wait_after(n)).into();
        assert_eq!(waits, [10, 20, 40, 2560, 3600]);
        assert!(
            Attempts {
                attempts: 0,
                ..tried
            }
            .check()
            .is_err()
        );
        assert!(tried.check().is_ok());
    }

    #[test]
    fn a_workflow_whose_steps_cannot_all_run_is_refused() {
        let workflow = |steps: &[Step]| Workflow {
            steps: steps.to_vec(),
        };
        let fine = workflow(&[
            step("pay", &[]),
            step("ship", &["pay"]),
            step("tell", &["pay"]),
        ]);
        fine.check().unwrap();
        let done = BTreeSet::from(["pay"]);
        let ready: Vec<&str> = fine.ready(&done).iter().map(|s| s.name.as_str()).collect();
        assert_eq!(ready, ["ship", "tell"]);
        for (steps, why) in [
            (vec![], "1 to 50"),
            (vec![step("a", &[]), step("a", &[])], "twice"),
            (vec![step("a", &["b"])], "no step"),
            (
                vec![step("a", &["b"]), step("b", &["a"])],
                "wait for each other",
            ),
            (vec![step("A", &[])], "not a name"),
        ] {
            let error = workflow(&steps).check().unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn problems_say_where_they_are() {
        let json = serde_json::json!({
            "queues": { "Emails": { "path": "emails", "concurrency": 0 } },
            "triggers": [
                { "event": "instance_changed", "path": "/a" },
                { "event": "order.paid", "path": "/b" },
                { "schedule": "@hourly", "event": "alert", "path": "/c" },
                { "schedule": "@hourly", "path": "/d", "attempts": 50 },
            ],
            "workflows": { "order": { "steps": [] } },
        });
        let triggers: Triggers = serde_json::from_value(json).unwrap();
        let said = triggers.problems();
        assert_eq!(said.len(), 7, "{said:#?}");
        assert!(said[0].starts_with("queues.Emails: "));
        assert!(said.iter().any(|p| p.contains("instance_changed")));
        assert!(!said.iter().any(|p| p.contains("(/b)")));
        // Nothing asked, nothing written.
        assert_eq!(serde_json::to_string(&Triggers::default()).unwrap(), "{}");
    }

    #[test]
    fn names_are_those_of_json() {
        for state in ["waiting", "running", "succeeded", "failed", "cancelled"] {
            let read: ExecutionState = state.parse().unwrap();
            assert_eq!(serde_json::to_value(read).unwrap(), state);
            assert_eq!(read.to_string(), state);
        }
        for source in ["asked", "queue", "event", "schedule", "workflow", "step"] {
            let read: Source = source.parse().unwrap();
            assert_eq!(serde_json::to_value(read).unwrap(), source);
        }
        assert!("done".parse::<ExecutionState>().is_err());
        // The events of HOSTRIX exist.
        for event in EVENTS {
            assert!(crate::events::EventKind::NAMES.contains(&event), "{event}");
        }
    }
}
