//! # hostrix-executions
//!
//! HOSTRIX calls an application without a visitor asking: for a message of a
//! queue, an event, an hour, a step of a workflow, or because someone asked
//! by the API. Each call is an **execution**, kept in the database before it
//! is made:
//!
//! - it is made **at least once**: tried again after a failure, later each
//!   time, and after a restart of HOSTRIX in the middle of it;
//! - a few at a time for each queue, and [`AT_ONCE`] in all;
//! - what 2xx answers is done; 408, 425, 429, 5xx, no answer: tried again;
//!   any other answer would be the same the next time: it failed;
//! - what became of it is kept [`KEPT_DAYS`] days.
//!
//! What starts by itself is what the release in production says
//! ([`Triggers`]): rolled back, an application is called as it was.

pub mod call;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::execution::{
    Attempts, EVENTS, ExecutionState, MAX_BODY, MAX_DELAY_SECS, Source, Triggers, Workflow,
    check_event, check_path, command_in, command_target,
};
use hostrix_contracts::prelude::*;
use hostrix_database::models::Execution;
use hostrix_database::stores::Stores;
use hostrix_events::{EventBus, Filter};
use hostrix_release::ReleaseConfig;
use hostrix_scheduler::Schedule;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::task::{AbortHandle, JoinHandle};

pub use call::{Answer, Caller, Http, Places};
pub use hostrix_database::stores::executions::Which;

/// How many executions are made at once, of all the applications.
pub const AT_ONCE: usize = 64;
/// How many of an application are made at once, outside of its queues.
pub const APP_AT_ONCE: usize = 10;
/// How many of an application may wait.
pub const MAX_WAITING: u64 = 100_000;
/// How long what ended is kept.
pub const KEPT_DAYS: i64 = 14;

/// The longest it stays without looking.
const LOOKS_EVERY: Duration = Duration::from_secs(60);
/// An hour missed while HOSTRIX was stopped is made up for, this late.
const LATE: TimeDelta = TimeDelta::hours(1);
/// An application is told once in a while that its executions fail.
const TOLD_EVERY: TimeDelta = TimeDelta::hours(1);

/// What is asked for.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    /// What is sent.
    pub payload: String,
    /// Its type; JSON when it says nothing.
    pub content_type: Option<String>,
    /// How long it waits first, in seconds.
    pub delay_secs: u32,
    /// Asked twice with the same key, it is made once.
    pub key: Option<String>,
}

/// What the release in production of an application says.
struct Known {
    release: ReleaseId,
    since: DateTime<Utc>,
    triggers: Arc<Triggers>,
}

struct Inner {
    stores: Stores,
    events: Arc<dyn EventSink>,
    caller: Arc<dyn Caller>,
    /// Something may be due before it was thought.
    wake: Notify,
    /// How many are made of each lane, and how many may be.
    lanes: Mutex<HashMap<String, (usize, usize)>>,
    /// Those being made here.
    made: Mutex<HashMap<ExecutionId, AbortHandle>>,
    known: Mutex<HashMap<AppId, Known>>,
    /// Until when the hours were looked at.
    looked: Mutex<DateTime<Utc>>,
    told: Mutex<HashMap<String, DateTime<Utc>>>,
}

/// The executions of the applications of this server.
#[derive(Clone)]
pub struct Executions(Arc<Inner>);

impl std::fmt::Debug for Executions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executions")
            .field("made", &lock(&self.0.made).len())
            .finish_non_exhaustive()
    }
}

/// Counts an execution out of its lane, however it ends.
struct Place {
    inner: Arc<Inner>,
    id: ExecutionId,
    lane: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut lanes = lock(&self.inner.lanes);
        if let Some((count, _)) = lanes.get_mut(&self.lane) {
            *count -= 1;
            if *count == 0 {
                lanes.remove(&self.lane);
            }
        }
        drop(lanes);
        lock(&self.inner.made).remove(&self.id);
        self.inner.wake.notify_one();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A number of the contracts, as the database has it.
fn whole(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

impl Executions {
    /// Those of `stores`, made by `caller`.
    pub fn new(stores: Stores, events: Arc<dyn EventSink>, caller: Arc<dyn Caller>) -> Self {
        let looked = Mutex::new(stores.now() - LATE);
        Executions(Arc::new(Inner {
            stores,
            events,
            caller,
            wake: Notify::new(),
            lanes: Mutex::default(),
            made: Mutex::default(),
            known: Mutex::default(),
            looked,
            told: Mutex::default(),
        }))
    }

    fn stores(&self) -> &Stores {
        &self.0.stores
    }

    /// What starts executions of `app`, as its release in production says;
    /// nothing without one.
    pub async fn triggers(&self, app: AppId) -> HostrixResult<Arc<Triggers>> {
        Ok(self.known(app).await?.0)
    }

    /// The same, and since when.
    async fn known(&self, app: AppId) -> HostrixResult<(Arc<Triggers>, DateTime<Utc>)> {
        let production = self.stores().environments().production(app).await?;
        let Some(current) = production.current_release else {
            return Ok((Arc::default(), self.stores().now()));
        };
        if let Some(known) = lock(&self.0.known).get(&app)
            && known.release == current
        {
            return Ok((Arc::clone(&known.triggers), known.since));
        }
        let release = self.stores().releases().get(current).await?;
        // One from before the triggers has none.
        let triggers = ReleaseConfig::parse(&release.config)
            .map(|config| Arc::new(config.triggers))
            .unwrap_or_default();
        lock(&self.0.known).insert(
            app,
            Known {
                release: current,
                since: release.created_at,
                triggers: Arc::clone(&triggers),
            },
        );
        Ok((triggers, release.created_at))
    }

    // ----- asked for ------------------------------------------------------

    /// Calls `path` of `app`, without waiting for what it answers.
    pub async fn ask(
        &self,
        app: AppId,
        path: &str,
        tried: Attempts,
        asked: Asked,
    ) -> HostrixResult<Execution> {
        check_path(path)?;
        tried.check()?;
        let new = self.new_one(app, Source::Asked, path, path, tried, asked)?;
        self.add(new).await.map(|(kept, _)| kept)
    }

    /// Runs `command` once with what is in production of `app`, without
    /// waiting for its end.
    pub async fn run_once(
        &self,
        app: AppId,
        command: &str,
        tried: Attempts,
        asked: Asked,
    ) -> HostrixResult<Execution> {
        let target = command_target(command)?;
        tried.check()?;
        if !asked.payload.is_empty() {
            return Err(HostrixError::invalid("a command is sent nothing"));
        }
        let new = self.new_one(app, Source::Asked, command, &target, tried, asked)?;
        self.add(new).await.map(|(kept, _)| kept)
    }

    /// What the messages of a queue are counted by.
    pub fn lane_of(app: AppId, queue: &str) -> String {
        format!("{app}/queue/{queue}")
    }

    /// Puts a message in the queue `queue` of `app`.
    pub async fn send(&self, app: AppId, queue: &str, asked: Asked) -> HostrixResult<Execution> {
        let triggers = self.triggers(app).await?;
        let Some(there) = triggers.queues.get(queue) else {
            return Err(HostrixError::not_found("queue", queue));
        };
        let mut new = self.new_one(app, Source::Queue, queue, &there.path, there.tried(), asked)?;
        new.lane = Self::lane_of(app, queue);
        new.lane_width = i32::try_from(there.at_once()).unwrap_or(1);
        self.add(new).await.map(|(kept, _)| kept)
    }

    /// Starts the workflow `workflow` of `app`, its steps given `asked`.
    pub async fn start(
        &self,
        app: AppId,
        workflow: &str,
        asked: Asked,
    ) -> HostrixResult<Execution> {
        let triggers = self.triggers(app).await?;
        let Some(there) = triggers.workflows.get(workflow) else {
            return Err(HostrixError::not_found("workflow", workflow));
        };
        if asked.delay_secs != 0 {
            return Err(HostrixError::invalid("a workflow starts at once"));
        }
        let once = Attempts {
            attempts: 1,
            ..Attempts::default()
        };
        let mut new = self.new_one(app, Source::Workflow, workflow, "", once, asked)?;
        // The run goes on as it started, whatever is deployed meanwhile.
        new.definition =
            Some(serde_json::to_string(there).map_err(|e| HostrixError::other(e.to_string()))?);
        new.state = ExecutionState::Running;
        new.started_at = Some(new.created_at);
        new.attempts = 1;
        let (run, _) = self.add(new).await?;
        self.advance(&run).await?;
        Ok(run)
    }

    /// Says that the event `name` of the applications happened in `app`:
    /// itself and the applications of its project that ask for it are
    /// called. The executions it started.
    pub async fn emit(
        &self,
        app: AppId,
        name: &str,
        asked: Asked,
    ) -> HostrixResult<Vec<Execution>> {
        check_event(name)?;
        let mut told = BTreeSet::from([app]);
        if let Some(place) = self.stores().organizations().home_of(app).await? {
            let project = self
                .stores()
                .organizations()
                .apps_of_project(place.project)
                .await?;
            told.extend(project.iter().map(|place| place.app));
        }
        let mut started = Vec::new();
        for to in told {
            started.extend(self.happened(to, name, &asked).await?);
        }
        Ok(started)
    }

    /// Calls what `app` has for the event `name`.
    async fn happened(
        &self,
        app: AppId,
        name: &str,
        asked: &Asked,
    ) -> HostrixResult<Vec<Execution>> {
        let triggers = self.triggers(app).await?;
        let mut started = Vec::new();
        for trigger in &triggers.triggers {
            if trigger.event.as_deref() != Some(name) {
                continue;
            }
            let mut asked = asked.clone();
            // The same event may call two paths.
            asked.key = asked
                .key
                .map(|key| format!("{name}:{}:{key}", trigger.target()));
            let tried = trigger.tried();
            let new = self.new_one(app, Source::Event, name, &trigger.target(), tried, asked)?;
            started.push(self.add(new).await?.0);
        }
        Ok(started)
    }

    fn new_one(
        &self,
        app: AppId,
        source: Source,
        name: &str,
        path: &str,
        tried: Attempts,
        asked: Asked,
    ) -> HostrixResult<Execution> {
        if asked.payload.len() > MAX_BODY {
            return Err(HostrixError::LimitExceeded(format!(
                "what is sent holds {} KiB at most",
                MAX_BODY / 1024
            )));
        }
        if asked.delay_secs > MAX_DELAY_SECS {
            return Err(HostrixError::invalid(format!(
                "delay_secs goes up to {MAX_DELAY_SECS}"
            )));
        }
        if let Some(key) = &asked.key
            && (key.is_empty() || key.len() > 1024)
        {
            return Err(HostrixError::invalid("a key has 1 to 1024 characters"));
        }
        let content_type = asked
            .content_type
            .unwrap_or_else(|| "application/json".into());
        if content_type.len() > 200 || !content_type.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err(HostrixError::invalid("content_type is not a type"));
        }
        let now = self.stores().now();
        Ok(Execution {
            id: ExecutionId::new(),
            app,
            source,
            name: name.to_owned(),
            parent: None,
            step: None,
            path: path.to_owned(),
            content_type,
            payload: asked.payload,
            definition: None,
            state: ExecutionState::Waiting,
            attempts: 0,
            max_attempts: whole(tried.attempts),
            timeout_secs: whole(tried.timeout_secs),
            backoff_secs: whole(tried.backoff_secs),
            lane: format!("{app}/{source}"),
            lane_width: i32::try_from(APP_AT_ONCE).unwrap_or(1),
            // What is asked by two ways does not meet.
            dedup: asked.key.map(|key| match source {
                Source::Queue | Source::Workflow => format!("{source}:{name}:{key}"),
                _ => format!("{source}:{key}"),
            }),
            due_at: now + TimeDelta::seconds(i64::from(asked.delay_secs)),
            status: None,
            answer: None,
            error: None,
            created_at: now,
            started_at: None,
            finished_at: None,
        })
    }

    async fn add(&self, new: Execution) -> HostrixResult<(Execution, bool)> {
        let waiting = self
            .stores()
            .executions()
            .count(new.app, ExecutionState::Waiting, None)
            .await?;
        if waiting >= MAX_WAITING {
            return Err(HostrixError::LimitExceeded(format!(
                "{MAX_WAITING} executions of this application wait already"
            )));
        }
        let added = self.stores().executions().add(new).await?;
        self.0.wake.notify_one();
        Ok(added)
    }

    // ----- looked at, stopped, tried again ----------------------------------

    /// Those of `app`, the newest first.
    pub async fn list(&self, app: AppId, which: &Which) -> HostrixResult<Vec<Execution>> {
        self.stores().executions().list(app, which).await
    }

    /// One of `app`, with its steps when it is a workflow.
    pub async fn get(
        &self,
        app: AppId,
        id: ExecutionId,
    ) -> HostrixResult<(Execution, Vec<Execution>)> {
        let execution = self.stores().executions().get(app, id).await?;
        let steps = match execution.source {
            Source::Workflow => self.stores().executions().steps(id).await?,
            _ => Vec::new(),
        };
        Ok((execution, steps))
    }

    /// Stops one that waits or is under way: the application may have done
    /// part of it.
    pub async fn cancel(&self, app: AppId, id: ExecutionId) -> HostrixResult<Execution> {
        let (execution, steps) = self.get(app, id).await?;
        if execution.parent.is_some() {
            return Err(HostrixError::Conflict(
                "a step is cancelled with its workflow".into(),
            ));
        }
        if execution.state.is_finished() {
            return Err(HostrixError::Conflict(format!(
                "this execution is {} already",
                execution.state
            )));
        }
        // The workflow first: no step starts after it.
        let cancelled = self.cancel_one(execution).await?;
        for step in steps {
            self.cancel_one(step).await?;
        }
        Ok(cancelled)
    }

    async fn cancel_one(&self, mut execution: Execution) -> HostrixResult<Execution> {
        // It may move on meanwhile, waiting to running or back.
        for _ in 0..10 {
            if execution.state.is_finished() {
                break;
            }
            let from = execution.state;
            let mut cancelled = execution.clone();
            cancelled.state = ExecutionState::Cancelled;
            cancelled.finished_at = Some(self.stores().now());
            if self.stores().executions().change(&cancelled, from).await? {
                if let Some(made) = lock(&self.0.made).get(&cancelled.id) {
                    made.abort();
                }
                return Ok(cancelled);
            }
            execution = self
                .stores()
                .executions()
                .get(execution.app, execution.id)
                .await?;
        }
        Ok(execution)
    }

    /// Tries again one that failed or was cancelled, as many times as the
    /// first time; of a workflow, the steps that did not succeed.
    pub async fn retry(&self, app: AppId, id: ExecutionId) -> HostrixResult<Execution> {
        let (mut execution, steps) = self.get(app, id).await?;
        let from = execution.state;
        if !matches!(from, ExecutionState::Failed | ExecutionState::Cancelled) {
            return Err(HostrixError::Conflict(format!(
                "this execution is {from}: only one that failed or was cancelled is tried again"
            )));
        }
        if execution.parent.is_some() {
            return Err(HostrixError::Conflict(
                "a step is tried again with its workflow".into(),
            ));
        }
        execution.finished_at = None;
        execution.error = None;
        if execution.source == Source::Workflow {
            execution.state = ExecutionState::Running;
            execution.attempts += 1;
        } else {
            self.afresh(&mut execution);
        }
        if !self.stores().executions().change(&execution, from).await? {
            return Err(HostrixError::Conflict(
                "this execution was tried again by someone else".into(),
            ));
        }
        for mut step in steps {
            let was = step.state;
            if matches!(was, ExecutionState::Failed | ExecutionState::Cancelled) {
                step.finished_at = None;
                step.error = None;
                self.afresh(&mut step);
                self.stores().executions().change(&step, was).await?;
            }
        }
        if execution.source == Source::Workflow {
            self.advance(&execution).await?;
        }
        self.0.wake.notify_one();
        Ok(execution)
    }

    fn afresh(&self, execution: &mut Execution) {
        execution.state = ExecutionState::Waiting;
        execution.attempts = 0;
        execution.due_at = self.stores().now();
    }

    // ----- made ---------------------------------------------------------------

    /// After a restart: what HOSTRIX was stopped in the middle of is made
    /// again. How many.
    pub async fn resume(&self) -> HostrixResult<usize> {
        let mut again = 0;
        for mut execution in self.stores().executions().under_way().await? {
            if execution.source == Source::Workflow {
                self.advance(&execution).await?;
                continue;
            }
            // Nobody knows what a command did: it is run again when it says that
            // it may be.
            if command_in(&execution.path).is_some() && execution.attempts >= execution.max_attempts
            {
                execution.state = ExecutionState::Failed;
                execution.error = Some("HOSTRIX stopped while it ran".to_owned());
                execution.finished_at = Some(self.stores().now());
                self.became(&execution).await?;
                continue;
            }
            execution.state = ExecutionState::Waiting;
            // Cut short, it is not an attempt that failed.
            execution.attempts = (execution.attempts - 1).max(0);
            execution.due_at = self.stores().now();
            self.stores()
                .executions()
                .change(&execution, ExecutionState::Running)
                .await?;
            again += 1;
        }
        Ok(again)
    }

    /// The lanes with no place left.
    fn busy(&self) -> Vec<String> {
        lock(&self.0.lanes)
            .iter()
            .filter(|(_, (count, width))| count >= width)
            .map(|(lane, _)| lane.clone())
            .collect()
    }

    /// Takes a place in the lane of `execution`, if there is one.
    fn place(&self, execution: &Execution) -> Option<Place> {
        let mut lanes = lock(&self.0.lanes);
        if lanes.values().map(|(count, _)| count).sum::<usize>() >= AT_ONCE {
            return None;
        }
        let width = usize::try_from(execution.lane_width).unwrap_or(1).max(1);
        let lane = lanes.entry(execution.lane.clone()).or_insert((0, width));
        // As its last message says, when a release changed it.
        lane.1 = width;
        if lane.0 >= width {
            return None;
        }
        lane.0 += 1;
        Some(Place {
            inner: Arc::clone(&self.0),
            id: execution.id,
            lane: execution.lane.clone(),
        })
    }

    /// Starts everything due that has a place; what each does.
    pub async fn turn(&self) -> HostrixResult<Vec<JoinHandle<()>>> {
        let mut started = Vec::new();
        loop {
            let due = self
                .stores()
                .executions()
                .due(&self.busy(), AT_ONCE as u64)
                .await?;
            let before = started.len();
            for mut execution in due {
                let Some(place) = self.place(&execution) else {
                    continue;
                };
                execution.state = ExecutionState::Running;
                execution.attempts += 1;
                execution.started_at = Some(self.stores().now());
                if !self
                    .stores()
                    .executions()
                    .change(&execution, ExecutionState::Waiting)
                    .await?
                {
                    continue;
                }
                let id = execution.id;
                let this = self.clone();
                // Known before it runs, else it could end before it is.
                let mut made = lock(&self.0.made);
                let task = tokio::spawn(async move {
                    let _place = place;
                    this.make(execution).await;
                });
                made.insert(id, task.abort_handle());
                drop(made);
                started.push(task);
            }
            if started.len() == before {
                return Ok(started);
            }
        }
    }

    /// Makes one attempt, and writes what became of it.
    async fn make(&self, mut execution: Execution) {
        // The caller has its own limit: this one is for what forgets it.
        // A command that lasts too long is stopped first.
        let more = if command_in(&execution.path).is_some() {
            60
        } else {
            10
        };
        let time = u64::try_from(execution.timeout_secs).unwrap_or(60) + more;
        let called = self.0.caller.call(&execution);
        let answer = tokio::time::timeout(Duration::from_secs(time), called)
            .await
            .unwrap_or_else(|_| Err(HostrixError::Timeout(format!("no answer in {time} s"))));
        let now = self.stores().now();
        let again = match answer {
            Ok(Answer {
                failed: Some(error),
                body,
                ..
            }) => {
                execution.status = None;
                execution.answer = Some(body);
                execution.error = Some(error);
                true
            }
            Ok(answer) => {
                execution.status = Some(i32::from(answer.status));
                let fine = (200..300).contains(&answer.status);
                let too_long = fine && answer.cut && execution.parent.is_some();
                execution.answer = Some(answer.body);
                execution.error = match (fine, too_long) {
                    // The steps after it would receive half of it.
                    (_, true) => Some(format!("a step answers {} KiB at most", MAX_BODY / 1024)),
                    (true, _) => None,
                    _ => Some(format!("answered {}", answer.status)),
                };
                matches!(answer.status, 408 | 425 | 429 | 500..)
            }
            Err(error) => {
                execution.status = None;
                execution.answer = None;
                execution.error = Some(error.to_string());
                true
            }
        };
        if execution.error.is_none() {
            execution.state = ExecutionState::Succeeded;
        } else if again && execution.attempts < execution.max_attempts {
            let tried = Attempts {
                backoff_secs: u32::try_from(execution.backoff_secs).unwrap_or(10),
                ..Attempts::default()
            };
            let wait = tried.wait_after(u32::try_from(execution.attempts).unwrap_or(1));
            execution.state = ExecutionState::Waiting;
            execution.due_at = now + TimeDelta::seconds(i64::from(wait));
        } else {
            execution.state = ExecutionState::Failed;
        }
        if execution.state.is_finished() {
            execution.finished_at = Some(now);
        }
        if let Err(error) = self.became(&execution).await {
            // Still running for the database: made again at the next start.
            tracing::error!(execution = %execution.id, %error, "what became of it was not written");
        }
    }

    async fn became(&self, execution: &Execution) -> HostrixResult<()> {
        let written = self
            .stores()
            .executions()
            .change(execution, ExecutionState::Running)
            .await?;
        if !written || !execution.state.is_finished() {
            return Ok(());
        }
        if execution.state == ExecutionState::Failed && execution.parent.is_none() {
            self.tell(execution);
        }
        if let Some(parent) = execution.parent {
            let run = self
                .stores()
                .executions()
                .get(execution.app, parent)
                .await?;
            self.advance(&run).await?;
        }
        Ok(())
    }

    /// Says that executions fail, once in a while for each queue; never for
    /// one an alert started, which would start another.
    fn tell(&self, execution: &Execution) {
        if execution.source == Source::Event && execution.name == "alert" {
            return;
        }
        let now = self.stores().now();
        let what = format!("{}/{}/{}", execution.app, execution.source, execution.name);
        let mut told = lock(&self.0.told);
        told.retain(|_, at| now - *at < TOLD_EVERY);
        if told.contains_key(&what) {
            return;
        }
        told.insert(what, now);
        drop(told);
        self.0.events.publish(Event::new(
            self.stores().clock().as_ref(),
            Some(execution.app),
            EventKind::Alert {
                severity: Severity::Warning,
                message: format!(
                    "an execution failed ({} {}, attempt {}): {}",
                    execution.source,
                    execution.name,
                    execution.attempts,
                    execution.error.as_deref().unwrap_or("no reason"),
                ),
            },
        ));
    }

    /// Starts the steps of the workflow `run` whose turn has come, or ends
    /// it. Done twice, it changes nothing.
    async fn advance(&self, run: &Execution) -> HostrixResult<()> {
        if run.state != ExecutionState::Running {
            return Ok(());
        }
        let workflow: Workflow = serde_json::from_str(run.definition.as_deref().unwrap_or("{}"))
            .map_err(|e| HostrixError::other(e.to_string()))?;
        let steps = self.stores().executions().steps(run.id).await?;
        let mut ended = run.clone();
        ended.finished_at = Some(self.stores().now());
        let name_of = |step: &Execution| step.step.clone().unwrap_or_default();
        if let Some(failed) = steps.iter().find(|s| s.state == ExecutionState::Failed) {
            ended.state = ExecutionState::Failed;
            ended.error = Some(format!(
                "the step {} failed: {}",
                name_of(failed),
                failed.error.as_deref().unwrap_or("no reason")
            ));
            if self
                .stores()
                .executions()
                .change(&ended, ExecutionState::Running)
                .await?
            {
                for step in steps.iter().filter(|s| !s.state.is_finished()) {
                    self.cancel_one(step.clone()).await?;
                }
                self.tell(&ended);
            }
            return Ok(());
        }
        let answers: BTreeMap<String, Value> = steps
            .iter()
            .filter(|step| step.state == ExecutionState::Succeeded)
            .map(|step| {
                let answer = step.answer.as_deref().unwrap_or_default();
                (name_of(step), read(answer))
            })
            .collect();
        let done: BTreeSet<&str> = answers.keys().map(String::as_str).collect();
        if done.len() == workflow.steps.len() {
            ended.state = ExecutionState::Succeeded;
            self.stores()
                .executions()
                .change(&ended, ExecutionState::Running)
                .await?;
            return Ok(());
        }
        for step in workflow.ready(&done) {
            if steps.iter().any(|s| s.step.as_deref() == Some(&step.name)) {
                continue;
            }
            let results: BTreeMap<&str, &Value> = step
                .after
                .iter()
                .filter_map(|name| Some((name.as_str(), answers.get(name)?)))
                .collect();
            let given = json!({
                "workflow": run.name,
                "run": run.id,
                "step": step.name,
                "input": read(&run.payload),
                "results": results,
            });
            let mut new = self.new_one(
                run.app,
                Source::Step,
                &run.name,
                &step.path,
                step.tried(),
                Asked {
                    key: Some(format!("{}:{}", run.id, step.name)),
                    ..Asked::default()
                },
            )?;
            // What HOSTRIX puts together may be larger than what is sent.
            new.payload = given.to_string();
            new.parent = Some(run.id);
            new.step = Some(step.name.clone());
            self.stores().executions().add(new).await?;
            self.0.wake.notify_one();
        }
        Ok(())
    }

    // ----- by itself ------------------------------------------------------------

    /// Starts what the hours since the last look ask for; when the next one
    /// is.
    pub async fn hours(&self) -> HostrixResult<Option<DateTime<Utc>>> {
        let now = self.stores().now();
        let looked = *lock(&self.0.looked);
        let mut next: Option<DateTime<Utc>> = None;
        for app in self.stores().apps().list().await? {
            // One application that cannot be read, or is full, stops no other.
            let (triggers, since) = match self.known(app.id).await {
                Ok(known) => known,
                Err(error) => {
                    tracing::warn!(app = %app.name, %error, "its hours are not known");
                    continue;
                }
            };
            for trigger in &triggers.triggers {
                let Some(expression) = &trigger.schedule else {
                    continue;
                };
                let Ok(schedule) = Schedule::parse(expression) else {
                    continue;
                };
                // Of several missed, the last one: it does what they would.
                let mut missed = None;
                let mut at = schedule.next_after(looked.max(since));
                while let Some(hour) = at.filter(|hour| *hour <= now) {
                    missed = Some(hour);
                    at = schedule.next_after(hour);
                }
                next = next.into_iter().chain(at).min();
                let Some(hour) = missed else {
                    continue;
                };
                let hour = hour.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                let asked = Asked {
                    payload: json!({ "schedule": expression, "at": hour }).to_string(),
                    key: Some(format!("{expression}:{}:{hour}", trigger.target())),
                    ..Asked::default()
                };
                let tried = trigger.tried();
                let new = self.new_one(
                    app.id,
                    Source::Schedule,
                    expression,
                    &trigger.target(),
                    tried,
                    asked,
                )?;
                if let Err(error) = self.add(new).await {
                    tracing::warn!(app = %app.name, schedule = %expression, %error, "not called");
                }
            }
        }
        *lock(&self.0.looked) = now;
        Ok(next)
    }

    /// Calls what asks for `event`, of its application.
    pub async fn event(&self, event: &Event) -> HostrixResult<Vec<Execution>> {
        let Some(app) = event.app else {
            return Ok(Vec::new());
        };
        let asked = Asked {
            payload: serde_json::to_string(event)
                .map_err(|e| HostrixError::other(e.to_string()))?,
            key: Some(event.id.to_string()),
            ..Asked::default()
        };
        self.happened(app, event.kind.name(), &asked).await
    }

    /// Forgets what ended long ago; how many.
    pub async fn prune(&self) -> HostrixResult<u64> {
        let before = self.stores().now() - TimeDelta::days(KEPT_DAYS);
        self.stores().executions().prune(before).await
    }

    /// Makes what is due, as it comes, until `stop`.
    pub async fn run(self, bus: Arc<EventBus>, mut stop: watch::Receiver<bool>) {
        let wanted = EVENTS
            .into_iter()
            .fold(Filter::all(), |filter, kind| filter.kind(kind));
        let mut happening = bus.every(wanted);
        let this = self.clone();
        let mut stopped = stop.clone();
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    event = happening.next() => event,
                    _ = stopped.wait_for(|stop| *stop) => return,
                };
                let Some(event) = event else { return };
                if let Err(error) = this.event(&event).await {
                    tracing::warn!(event = event.kind.name(), %error, "nothing called for it");
                }
            }
        });
        match self.resume().await {
            Ok(0) => {}
            Ok(again) => tracing::info!(again, "executions cut short are made again"),
            Err(error) => tracing::error!(%error, "the executions cut short were not read"),
        }
        let mut pruned = None;
        while !*stop.borrow() {
            let now = self.stores().now();
            if pruned.is_none_or(|at| now - at >= TimeDelta::hours(1)) {
                pruned = Some(now);
                if let Err(error) = self.prune().await {
                    tracing::warn!(%error, "the old executions were not forgotten");
                }
            }
            let wait = self.look().await.unwrap_or_else(|error| {
                tracing::error!(%error, "the executions due were not started");
                Duration::from_secs(5)
            });
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.0.wake.notified() => {}
                _ = stop.changed() => {}
            }
        }
    }

    /// One look; how long until the next.
    async fn look(&self) -> HostrixResult<Duration> {
        let hour = self.hours().await?;
        self.turn().await?;
        let due = self.stores().executions().next_due(&self.busy()).await?;
        let now = self.stores().now();
        let next = hour.into_iter().chain(due).min();
        Ok(match next.map(|next| (next - now).to_std()) {
            Some(Ok(wait)) => wait.min(LOOKS_EVERY),
            // Due, with no place: what ends wakes it.
            Some(Err(_)) | None => LOOKS_EVERY,
        })
    }
}

/// JSON as it is, anything else as a text.
fn read(text: &str) -> Value {
    if text.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

#[cfg(test)]
mod tests;
