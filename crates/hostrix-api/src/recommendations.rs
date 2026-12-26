//! What HOSTRIX recommends, what it would cost, and what would happen if.
//!
//! - `GET /v1/recommendations` (`state=open|all`, `limit`, `before`): those
//!   about what the caller may see the metrics of, the newest first; those of
//!   before too, with what they gave;
//! - `GET /v1/recommendations/:id`: one of them;
//! - `POST /v1/recommendations/:id` `{decision: "approve" | "refuse",
//!   conditions?, note?}`: answers it. To approve, `conditions` are those
//!   read: they are checked again before anything is done. Who may: who
//!   deploys the application; who manages the applications of the
//!   organisation; for the server itself, who manages its settings. Audited;
//! - `GET /v1/apps/:id/environments/:env/forecast`: where what it takes is
//!   going, day by day;
//! - `GET /v1/apps/:id/environments/:env/estimate` (`instances`,
//!   `memory_mib`, `cpu_millis`): what that would cost a month, and whether
//!   there is room for it;
//! - `POST /v1/capacity/simulate` `{lose?, add?, place?}`: what a node lost,
//!   or one more, would change. Nothing is asked of any node.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::model::{Placement, Spread};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::RecommendationRecord;
use hostrix_healing::Advisor;
use hostrix_healing::advisor::{Estimate, Order, Outlook, stage};
use hostrix_nodes::placement::Request as PlacementRequest;
use hostrix_nodes::simulate::{Added, Scenario, Simulated};
use hostrix_permissions::{Access, Permission, Place, Scope};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::on_environment;
use crate::auth::{body, require, require_somewhere};
use crate::{ApiError, record, state};

fn advisor(req: &Request) -> Result<Arc<Advisor>, ApiError> {
    state(req)
        .advisor
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server recommends nothing".into()).into())
}

/// Where what `one` is about is.
fn place(one: &RecommendationRecord) -> Place {
    match (one.app, one.environment, one.organization) {
        (Some(app), Some(environment), _) => Place::environment(app, environment),
        (Some(app), None, _) => Place::app(app),
        (None, _, Some(organization)) => Place {
            project: one.project,
            ..Scope::Organization(organization).place()
        },
        (None, _, None) => Place::INSTALLATION,
    }
}

/// What a role needs to answer `one`.
fn needs(one: &RecommendationRecord) -> Permission {
    match (one.app, one.organization) {
        (Some(_), _) => Permission::Deploy,
        (None, Some(_)) => Permission::ManageApps,
        (None, None) => Permission::ManageSettings,
    }
}

/// Whether `access` may see `one`: what it is about, and what it costs.
fn shown(access: &Access, one: &RecommendationRecord) -> bool {
    access.allows(Permission::ViewMetrics, &place(one))
}

/// Whether `access` is told that something is recommended about these.
pub(crate) fn told(
    access: &Access,
    app: Option<AppId>,
    organization: Option<OrganizationId>,
) -> bool {
    let place = match (app, organization) {
        (Some(app), _) => Place::app(app),
        (None, Some(organization)) => Scope::Organization(organization).place(),
        (None, None) => Place::INSTALLATION,
    };
    access.allows(Permission::ViewMetrics, &place)
}

/// Whether `access` may answer `one` now.
pub(crate) fn answerable(access: &Access, one: &RecommendationRecord) -> bool {
    one.state == stage::OPEN && access.allows(needs(one), &place(one))
}

#[derive(Debug, Serialize)]
struct RecommendationView {
    id: i64,
    kind: String,
    subject: String,
    app: Option<AppId>,
    environment: Option<EnvironmentId>,
    organization: Option<OrganizationId>,
    cause: String,
    evidence: Vec<String>,
    confidence: i64,
    /// What approving does.
    action: Option<Order>,
    /// What to send back to approve it.
    conditions: String,
    risk: String,
    /// What it changes to what is paid a month, in millionths, at most.
    monthly_cost: Option<i64>,
    currency: Option<String>,
    rollback: String,
    /// What a role needs to answer.
    needs: Permission,
    /// Whether the caller may answer it now.
    answerable: bool,
    state: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    decided_by: Option<UserId>,
    decided_at: Option<DateTime<Utc>>,
    note: Option<String>,
    ended_at: Option<DateTime<Utc>>,
    outcome: Option<String>,
    result: Option<String>,
    result_note: Option<String>,
    judged_at: Option<DateTime<Utc>>,
}

fn view(access: &Access, one: RecommendationRecord) -> RecommendationView {
    let needs = needs(&one);
    RecommendationView {
        id: one.id,
        answerable: answerable(access, &one),
        kind: one.kind,
        subject: one.subject,
        app: one.app,
        environment: one.environment,
        organization: one.organization,
        cause: one.cause,
        evidence: serde_json::from_str(&one.evidence).unwrap_or_default(),
        confidence: one.confidence,
        action: serde_json::from_str(&one.action).ok(),
        conditions: one.conditions,
        risk: one.risk,
        monthly_cost: one.cost,
        currency: one.currency,
        rollback: one.rollback,
        needs,
        state: one.state,
        created_at: one.created_at,
        updated_at: one.updated_at,
        expires_at: one.expires_at,
        decided_by: one.decided_by,
        decided_at: one.decided_at,
        note: one.note,
        ended_at: one.ended_at,
        outcome: one.outcome,
        result: one.result,
        result_note: one.result_note,
        judged_at: one.judged_at,
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    state: Option<String>,
    limit: Option<u64>,
    before: Option<i64>,
}

async fn list(req: Request) -> Result<Json<Vec<RecommendationView>>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewMetrics).await?;
    let which: Which = req
        .query_as()
        .map_err(|e| HostrixError::invalid(e.to_string()))?;
    let limit = which.limit.unwrap_or(50).clamp(1, 500);
    let store = state(&req).stores.recommendations();
    let mut all = match which.state.as_deref() {
        None | Some("open") => {
            let mut open = store.in_states(&[stage::OPEN, stage::APPLYING]).await?;
            open.reverse();
            open.retain(|one| which.before.is_none_or(|before| one.id < before));
            open
        }
        Some("all") => {
            // As many as are asked, whatever is hidden from the caller.
            let (mut before, mut kept) = (which.before, Vec::new());
            loop {
                let page = store.recent(before, 500).await?;
                let last = page.len() < 500;
                before = page.last().map(|one| one.id);
                kept.extend(page.into_iter().filter(|one| shown(&caller.access, one)));
                if last || kept.len() as u64 >= limit {
                    break kept;
                }
            }
        }
        Some(_) => return Err(HostrixError::invalid("`state` is `open` or `all`").into()),
    };
    all.retain(|one| shown(&caller.access, one));
    all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let all = all.into_iter().map(|one| view(&caller.access, one));
    Ok(Json(all.collect()))
}

/// The one asked, if `access` may see it: another is not there.
async fn asked(req: &Request, access: &Access) -> Result<RecommendationRecord, ApiError> {
    let id = req
        .param("id")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| HostrixError::invalid("a recommendation is a number"))?;
    let one = state(req).stores.recommendations().get(id).await?;
    if !shown(access, &one) {
        return Err(HostrixError::not_found("recommendation", id).into());
    }
    Ok(one)
}

async fn read(req: Request) -> Result<Json<RecommendationView>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewMetrics).await?;
    let one = asked(&req, &caller.access).await?;
    Ok(Json(view(&caller.access, one)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Approve,
    Refuse,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    decision: Answer,
    conditions: Option<String>,
    note: Option<String>,
}

async fn answer(req: Request) -> Result<Response, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewMetrics).await?;
    let input: AnswerBody = body(&req).await?;
    let one = asked(&req, &caller.access).await?;
    caller.access.check(needs(&one), &place(&one))?;
    let yes = input.decision == Answer::Approve;
    if yes && input.conditions.is_none() {
        return Err(HostrixError::invalid("`conditions`: those read, to approve it").into());
    }
    let note = input.note.map(|note| note.trim().to_owned());
    let note = note.filter(|note| !note.is_empty());
    if note.as_ref().is_some_and(|note| note.chars().count() > 500) {
        return Err(HostrixError::invalid("`note`: 500 characters at most").into());
    }
    let who = caller.who.user.id;
    let conditions = input.conditions.unwrap_or_default();
    let one = advisor(&req)?
        .answer(one.id, who, yes, &conditions, note)
        .await?;
    let mut entry = NewEntry::new(Actor::User(who), "recommendation.answer")
        .target(one.subject.clone())
        .details(serde_json::json!({
            "recommendation": one.id,
            "kind": one.kind,
            "decision": input.decision,
            "conditions": one.conditions,
            "action": serde_json::from_str::<serde_json::Value>(&one.action).unwrap_or_default(),
            "note": one.note,
            "state": one.state,
        }));
    if let Some(app) = one.app {
        entry = entry.app(app);
    }
    record(&req, entry).await;
    Ok((202, Json(view(&caller.access, one))).into_response())
}

async fn forecast(req: Request) -> Result<Json<Vec<Outlook>>, ApiError> {
    let (_, _, environment) = on_environment(&req, Permission::ViewMetrics).await?;
    Ok(Json(advisor(&req)?.outlook(&environment).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    instances: Option<u16>,
    memory_mib: Option<u32>,
    cpu_millis: Option<u32>,
}

async fn estimate(req: Request) -> Result<Json<Estimate>, ApiError> {
    let (_, app, environment) = on_environment(&req, Permission::ViewMetrics).await?;
    let wanted: Wanted = req
        .query_as()
        .map_err(|e| HostrixError::invalid(e.to_string()))?;
    let out = |value: Option<u32>, from: u32, to: u32| {
        value.is_some_and(|value| !(from..=to).contains(&value))
    };
    if out(wanted.instances.map(u32::from), 1, 1000) {
        return Err(HostrixError::invalid("instances: from 1 to 1000").into());
    }
    if out(wanted.memory_mib, 16, 1024 * 1024) {
        return Err(HostrixError::invalid("memory_mib: from 16 to 1048576").into());
    }
    if out(wanted.cpu_millis, 10, 1024 * 1000) {
        return Err(HostrixError::invalid("cpu_millis: from 10 to 1024000").into());
    }
    let made = advisor(&req)?
        .estimate(
            &app,
            &environment,
            wanted.instances,
            wanted.memory_mib,
            wanted.cpu_millis,
        )
        .await?;
    Ok(Json(made))
}

/// What is to be placed besides what runs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Besides {
    instances: u16,
    memory_mib: u64,
    #[serde(default)]
    cpu_millis: u64,
    #[serde(default)]
    constraints: BTreeMap<String, String>,
    #[serde(default)]
    regions: Vec<String>,
    #[serde(default)]
    countries: Vec<String>,
    #[serde(default)]
    spread: Spread,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioBody {
    #[serde(default)]
    lose: Vec<String>,
    #[serde(default)]
    add: Vec<Added>,
    place: Option<Besides>,
}

async fn simulate(req: Request) -> Result<Json<Simulated>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let input: ScenarioBody = body(&req).await?;
    if input.lose.is_empty() && input.add.is_empty() && input.place.is_none() {
        return Err(HostrixError::invalid("say what changes: `lose`, `add` or `place`").into());
    }
    let added: u32 = input.add.iter().map(|one| u32::from(one.count)).sum();
    let placed = input.place.as_ref().map_or(1, |one| one.instances);
    if added > 100 || input.lose.len() > 100 || !(1..=1000).contains(&placed) {
        return Err(HostrixError::invalid(
            "at most 100 nodes added, 100 lost and 1000 instances placed",
        )
        .into());
    }
    let scenario = Scenario {
        lose: input.lose,
        add: input.add,
        place: input.place.map(|one| PlacementRequest {
            instances: one.instances,
            memory_mib: one.memory_mib,
            cpu_millis: one.cpu_millis,
            constraints: one.constraints,
            placement: Placement {
                nodes: true,
                regions: one.regions,
                countries: one.countries,
                spread: one.spread,
                ..Placement::default()
            },
            ..PlacementRequest::default()
        }),
    };
    Ok(Json(advisor(&req)?.simulate(&scenario).await?))
}

/// Adds the routes of the recommendations.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/recommendations", list)
        .doc(operation("GET", "/v1/recommendations"));
    app.get("/v1/recommendations/:id", read)
        .doc(operation("GET", "/v1/recommendations/:id"));
    app.post("/v1/recommendations/:id", answer)
        .doc(operation("POST", "/v1/recommendations/:id"));
    app.get("/v1/apps/:id/environments/:env/forecast", forecast)
        .doc(operation("GET", "/v1/apps/:id/environments/:env/forecast"));
    app.get("/v1/apps/:id/environments/:env/estimate", estimate)
        .doc(operation("GET", "/v1/apps/:id/environments/:env/estimate"));
    app.post("/v1/capacity/simulate", simulate)
        .doc(operation("POST", "/v1/capacity/simulate"));
}
