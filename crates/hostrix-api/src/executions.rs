//! What HOSTRIX calls of an application without a visitor.
//!
//! - `GET /v1/apps/:id/triggers`: what its release in production says, with
//!   what waits in its queues (viewers and above);
//! - `POST /v1/apps/:id/executions`: calls a `path`, puts a message in a
//!   `queue`, starts a `workflow` or says an `event` happened (developers);
//! - `GET /v1/apps/:id/executions` (`state`, `source`, `name`, `before`,
//!   `limit`): their history, the newest first (who reads the logs: they
//!   hold what was sent);
//! - `GET /v1/apps/:id/executions/:execution`: one, with what was sent and
//!   answered, and the steps of a workflow;
//! - `POST /v1/apps/:id/executions/:execution` `{do: "retry" | "cancel"}`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hostrix_contracts::execution::{Attempts, ExecutionState, Queue, Source, Trigger, Workflow};
use hostrix_contracts::prelude::*;
use hostrix_database::models::Execution;
use hostrix_executions::{Asked, Executions, Which};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app, on_production};
use crate::auth::body;
use crate::{ApiError, state};

fn executions(req: &Request) -> Result<Executions, ApiError> {
    state(req)
        .executions
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server makes no executions".into()).into())
}

#[derive(Debug, Serialize)]
struct QueueView {
    #[serde(flatten)]
    queue: Queue,
    /// How many of its messages wait, those to be tried again too.
    waiting: u64,
    /// How many are being given.
    running: u64,
}

#[derive(Debug, Serialize)]
struct TriggersView {
    queues: BTreeMap<String, QueueView>,
    triggers: Vec<Trigger>,
    workflows: BTreeMap<String, Workflow>,
}

/// An execution, as a list shows it.
#[derive(Debug, Serialize)]
struct ExecutionView {
    id: ExecutionId,
    source: Source,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<String>,
    path: String,
    state: ExecutionState,
    attempts: i32,
    max_attempts: i32,
    timeout_secs: i32,
    created_at: DateTime<Utc>,
    /// When it is tried; of one that waits only.
    due_at: Option<DateTime<Utc>>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    status: Option<i32>,
    error: Option<String>,
}

impl From<&Execution> for ExecutionView {
    fn from(e: &Execution) -> Self {
        ExecutionView {
            id: e.id,
            source: e.source,
            name: e.name.clone(),
            step: e.step.clone(),
            path: e.path.clone(),
            state: e.state,
            attempts: e.attempts,
            max_attempts: e.max_attempts,
            timeout_secs: e.timeout_secs,
            created_at: e.created_at,
            due_at: (e.state == ExecutionState::Waiting).then_some(e.due_at),
            started_at: e.started_at,
            finished_at: e.finished_at,
            status: e.status,
            error: e.error.clone(),
        }
    }
}

/// An execution, with what was said.
#[derive(Debug, Serialize)]
struct WholeExecution {
    #[serde(flatten)]
    execution: ExecutionView,
    content_type: String,
    payload: String,
    answer: Option<String>,
    /// A step has none of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    steps: Option<Vec<WholeExecution>>,
}

impl WholeExecution {
    fn new(execution: &Execution, steps: Option<&[Execution]>) -> Self {
        WholeExecution {
            execution: ExecutionView::from(execution),
            content_type: execution.content_type.clone(),
            payload: execution.payload.clone(),
            answer: execution.answer.clone(),
            steps: steps.map(|steps| {
                let of = steps.iter().map(|step| WholeExecution::new(step, None));
                of.collect()
            }),
        }
    }
}

async fn triggers(req: Request) -> Result<Json<TriggersView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let known = executions(&req)?.triggers(app.id).await?;
    let kept = state(&req).stores.executions();
    let mut queues = BTreeMap::new();
    for (name, queue) in &known.queues {
        let lane = Executions::lane_of(app.id, name);
        let count = |state| kept.count(app.id, state, Some(&lane));
        queues.insert(
            name.clone(),
            QueueView {
                queue: queue.clone(),
                waiting: count(ExecutionState::Waiting).await?,
                running: count(ExecutionState::Running).await?,
            },
        );
    }
    Ok(Json(TriggersView {
        queues,
        triggers: known.triggers.clone(),
        workflows: known.workflows.clone(),
    }))
}

async fn list(req: Request) -> Result<Json<Vec<ExecutionView>>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewLogs).await?;
    let which = Which {
        state: req.query("state").map(|v| v.parse()).transpose()?,
        source: req.query("source").map(|v| v.parse()).transpose()?,
        name: req.query("name").map(Into::into),
        before: req.query("before").map(|v| v.parse()).transpose()?,
        limit: req
            .query("limit")
            .and_then(|l| l.parse::<u64>().ok())
            .unwrap_or(50)
            .clamp(1, 500),
    };
    let found = executions(&req)?.list(app.id, &which).await?;
    Ok(Json(found.iter().map(ExecutionView::from).collect()))
}

/// The execution of the path.
fn asked_for(req: &Request) -> Result<ExecutionId, ApiError> {
    Ok(req.param("execution").unwrap_or_default().parse()?)
}

async fn get(req: Request) -> Result<Json<WholeExecution>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewLogs).await?;
    let (execution, steps) = executions(&req)?.get(app.id, asked_for(&req)?).await?;
    Ok(Json(WholeExecution::new(&execution, Some(&steps))))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct StartBody {
    path: Option<String>,
    command: Option<String>,
    queue: Option<String>,
    workflow: Option<String>,
    event: Option<String>,
    /// JSON; a text goes as it is with a `content_type`.
    payload: serde_json::Value,
    content_type: Option<String>,
    delay_secs: u32,
    key: Option<String>,
    attempts: Option<u32>,
    timeout_secs: Option<u32>,
    backoff_secs: Option<u32>,
}

fn nothing_said() -> ApiError {
    HostrixError::invalid("one of path, command, queue, workflow or event says what is started")
        .into()
}

async fn start(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_production(&req, Permission::Deploy).await?;
    let input: StartBody = body(&req).await?;
    let all = executions(&req)?;
    let asked = Asked {
        payload: match (&input.payload, &input.content_type) {
            (serde_json::Value::Null, _) => String::new(),
            (serde_json::Value::String(text), Some(_)) => text.clone(),
            (value, _) => value.to_string(),
        },
        content_type: input.content_type,
        delay_secs: input.delay_secs,
        key: input.key,
    };
    let said = input.attempts.or(input.timeout_secs).or(input.backoff_secs);
    if input.path.is_none() && input.command.is_none() && said.is_some() {
        return Err(HostrixError::invalid(
            "attempts, timeout_secs and backoff_secs go with path or command: the others say \
             theirs in hostrix.toml",
        )
        .into());
    }
    if let Some(command) = &input.command {
        let others = [&input.path, &input.queue, &input.workflow, &input.event];
        if others.iter().any(|other| other.is_some()) {
            return Err(nothing_said());
        }
        // It can write the secrets of the application where they are read.
        on_production(&req, Permission::ManageSecrets).await?;
        let tried = Attempts::of_command(input.attempts, input.timeout_secs, input.backoff_secs);
        let one = all.run_once(app.id, command, tried, asked).await?;
        let details = serde_json::json!({ "what": format!("command {command}") });
        audit(&req, who.user.id, "execution.start", &app, details).await;
        return Ok((202, Json([ExecutionView::from(&one)])).into_response());
    }
    let (what, started) = match (input.path, input.queue, input.workflow, input.event) {
        (Some(path), None, None, None) => {
            let tried = Attempts::or_usual(input.attempts, input.timeout_secs, input.backoff_secs);
            let one = all.ask(app.id, &path, tried, asked).await?;
            (format!("path {path}"), vec![one])
        }
        (None, Some(queue), None, None) => {
            let one = all.send(app.id, &queue, asked).await?;
            (format!("queue {queue}"), vec![one])
        }
        (None, None, Some(workflow), None) => {
            let one = all.start(app.id, &workflow, asked).await?;
            (format!("workflow {workflow}"), vec![one])
        }
        (None, None, None, Some(event)) => {
            let started = all.emit(app.id, &event, asked).await?;
            // Those of other applications are theirs to see.
            let own = started.into_iter().filter(|e| e.app == app.id).collect();
            (format!("event {event}"), own)
        }
        _ => return Err(nothing_said()),
    };
    // Messages come by the thousand: the history keeps them, the audit log
    // what a person starts now and then.
    if !what.starts_with("queue ") && !what.starts_with("event ") {
        let details = serde_json::json!({ "what": what });
        audit(&req, who.user.id, "execution.start", &app, details).await;
    }
    let started: Vec<ExecutionView> = started.iter().map(ExecutionView::from).collect();
    Ok((202, Json(started)).into_response())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Order {
    Retry,
    Cancel,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderBody {
    #[serde(rename = "do")]
    order: Order,
}

async fn order(req: Request) -> Result<Json<ExecutionView>, ApiError> {
    let (who, app) = on_production(&req, Permission::Deploy).await?;
    let id = asked_for(&req)?;
    let OrderBody { order } = body(&req).await?;
    let all = executions(&req)?;
    let execution = match order {
        Order::Retry => all.retry(app.id, id).await?,
        Order::Cancel => all.cancel(app.id, id).await?,
    };
    let details = serde_json::json!({ "execution": id, "do": order });
    audit(&req, who.user.id, "execution.change", &app, details).await;
    Ok(Json(ExecutionView::from(&execution)))
}

/// Adds the routes of the executions.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    const ALL: &str = "/v1/apps/:id/executions";
    const ONE: &str = "/v1/apps/:id/executions/:execution";
    app.get("/v1/apps/:id/triggers", triggers)
        .doc(operation("GET", "/v1/apps/:id/triggers"));
    app.get(ALL, list).doc(operation("GET", ALL));
    app.post(ALL, start).doc(operation("POST", ALL));
    app.get(ONE, get).doc(operation("GET", ONE));
    app.post(ONE, order).doc(operation("POST", ONE));
}
