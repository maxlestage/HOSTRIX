//! The history of what went wrong on the server.
//!
//! - `GET /v1/incidents` (`app`, `open`, `limit`): the newest first, without
//!   what was kept of each;
//! - `GET /v1/incidents/:id`: one, with what was measured before, the last
//!   lines of the application, how it changed, and every repair.
//!
//! Viewers and above.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::IncidentRecord;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;
use serde_json::Value;

use crate::auth::require;
use crate::repairs::RepairView;
use crate::{ApiError, state};

#[derive(Debug, Serialize)]
struct IncidentView {
    id: i64,
    subject: String,
    app: Option<AppId>,
    node: String,
    fault: String,
    symptom: String,
    level: String,
    message: String,
    confidence: i64,
    times: i64,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    /// How long it took to end, in seconds.
    lasted_secs: Option<i64>,
    how: Option<String>,
    outcome: Option<String>,
}

impl From<&IncidentRecord> for IncidentView {
    fn from(i: &IncidentRecord) -> Self {
        IncidentView {
            id: i.id,
            subject: i.subject.clone(),
            app: i.app,
            node: i.node.clone(),
            fault: i.fault.clone(),
            symptom: i.symptom.clone(),
            level: i.level.clone(),
            message: i.message.clone(),
            confidence: i.confidence,
            times: i.times,
            started_at: i.started_at,
            ended_at: i.ended_at,
            lasted_secs: i.ended_at.map(|end| (end - i.started_at).num_seconds()),
            how: i.how.clone(),
            outcome: i.outcome.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
struct IncidentDetail {
    #[serde(flatten)]
    incident: IncidentView,
    suggested: Value,
    timeline: Value,
    metrics: Value,
    logs: Value,
    repairs: Vec<RepairView>,
}

async fn list_incidents(req: Request) -> Result<Json<Vec<IncidentView>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let limit = req
        .query("limit")
        .and_then(|l| l.parse::<u64>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    let stores = &state(&req).stores;
    let app = match req.query("app") {
        Some(name) => Some(match name.parse::<AppId>() {
            Ok(id) => stores.apps().get(id).await?.id,
            Err(_) => stores.apps().by_name(&name).await?.id,
        }),
        None => None,
    };
    let open = req.query("open").is_some_and(|o| o == "true");
    let incidents = stores.incidents().recent(app, open, limit).await?;
    Ok(Json(incidents.iter().map(IncidentView::from).collect()))
}

async fn get_incident(req: Request) -> Result<Json<IncidentDetail>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let id = req
        .param("id")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| HostrixError::invalid("an incident is a number"))?;
    let stores = &state(&req).stores;
    let incident = stores.incidents().get(id).await?;
    let until = incident.ended_at.unwrap_or_else(|| stores.clock().now());
    let repairs = stores
        .repairs()
        .of_subject(&incident.subject, incident.started_at)
        .await?
        .into_iter()
        .filter(|r| r.created_at <= until)
        .map(RepairView::from)
        .collect();
    let read = |text: &str| serde_json::from_str(text).unwrap_or(Value::Null);
    Ok(Json(IncidentDetail {
        incident: IncidentView::from(&incident),
        suggested: read(&incident.suggested),
        timeline: read(&incident.timeline),
        metrics: read(&incident.metrics),
        logs: read(&incident.logs),
        repairs,
    }))
}

/// Adds the routes of the incidents.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/incidents", list_incidents)
        .doc(operation("GET", "/v1/incidents"));
    app.get("/v1/incidents/:id", get_incident)
        .doc(operation("GET", "/v1/incidents/:id"));
}
