//! What HOSTRIX repaired, is repairing, or asks to repair.
//!
//! - `GET /v1/repairs` (`limit`): the last ones, the newest first (viewers
//!   and above);
//! - `POST /v1/repairs/:id` `{decision: "approve" | "refuse"}`: answers a
//!   question. Who may depends on what the action costs: a developer for an
//!   interruption, an admin for what deletes, an owner for what may lose
//!   data. Audited.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::RepairRecord;
use hostrix_healing::{Action, Healer, Risk};
use hostrix_permissions::{Permission, check};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, record, state};

/// What a role needs to allow, or refuse, an action of this `risk`.
fn permission(risk: Risk) -> Permission {
    match risk {
        Risk::Safe | Risk::Interrupts => Permission::Deploy,
        Risk::Discards => Permission::ManageSettings,
        Risk::Destroys => Permission::ManageOwners,
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct RepairView {
    id: i64,
    subject: String,
    app: Option<AppId>,
    fault: String,
    symptom: String,
    since: DateTime<Utc>,
    confidence: i64,
    evidence: Vec<String>,
    action: String,
    /// What the action may cost.
    risk: Option<Risk>,
    /// What a role needs to answer.
    needs: Option<Permission>,
    state: String,
    created_at: DateTime<Utc>,
    decided_by: Option<UserId>,
    started_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
    outcome: Option<String>,
}

impl From<RepairRecord> for RepairView {
    fn from(r: RepairRecord) -> Self {
        let risk = Action::named(&r.action).map(Action::risk);
        RepairView {
            id: r.id,
            subject: r.subject,
            app: r.app,
            fault: r.fault,
            symptom: r.symptom,
            since: r.since,
            confidence: r.confidence,
            evidence: serde_json::from_str(&r.evidence).unwrap_or_default(),
            action: r.action,
            risk,
            needs: risk.map(permission),
            state: r.state,
            created_at: r.created_at,
            decided_by: r.decided_by,
            started_at: r.started_at,
            ended_at: r.ended_at,
            outcome: r.outcome,
        }
    }
}

async fn list_repairs(req: Request) -> Result<Json<Vec<RepairView>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let limit = req
        .query("limit")
        .and_then(|l| l.parse::<u64>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    let repairs = state(&req).stores.repairs().recent(limit).await?;
    Ok(Json(repairs.into_iter().map(RepairView::from).collect()))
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
}

async fn answer_repair(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::Deploy).await?;
    let id = req
        .param("id")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| HostrixError::invalid("a repair is a number"))?;
    let input: AnswerBody = body(&req).await?;
    let asked = state(&req).stores.repairs().get(id).await?;
    // An action this version does not know: only an owner.
    let risk = Action::named(&asked.action).map_or(Risk::Destroys, Action::risk);
    check(who.user.role, permission(risk))?;
    let healer: Arc<Healer> = state(&req)
        .healer
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server repairs nothing by itself".into()))?;
    let repair = healer
        .answer(id, who.user.id, input.decision == Answer::Approve)
        .await?;
    let mut entry = NewEntry::new(Actor::User(who.user.id), "repair.answer")
        .target(repair.subject.clone())
        .details(serde_json::json!({
            "repair": id,
            "action": repair.action,
            "decision": input.decision,
            "state": repair.state,
        }));
    if let Some(app) = repair.app {
        entry = entry.app(app);
    }
    record(&req, entry).await;
    Ok((202, Json(RepairView::from(repair))).into_response())
}

/// Adds the routes of the repairs.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/repairs", list_repairs)
        .doc(operation("GET", "/v1/repairs"));
    app.post("/v1/repairs/:id", answer_repair)
        .doc(operation("POST", "/v1/repairs/:id"));
}
