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
use hostrix_permissions::{Access, Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;
use serde_json::Value;

use crate::auth::require_somewhere;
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

/// Whether what is about `app` (or about the server itself) is shown.
pub(crate) fn shown(access: &Access, app: Option<AppId>) -> bool {
    match app {
        Some(app) => access.sees(&Place::app(app)),
        None => access.allows(Permission::ViewApps, &Place::INSTALLATION),
    }
}

async fn list_incidents(req: Request) -> Result<Json<Vec<IncidentView>>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let limit = req
        .query("limit")
        .and_then(|l| l.parse::<u64>().ok())
        .unwrap_or(50)
        .clamp(1, 500);
    let stores = &state(&req).stores;
    let everything = caller
        .access
        .allows(Permission::ViewApps, &Place::INSTALLATION);
    let app = match req.query("app") {
        Some(name) => {
            let found = match name.parse::<AppId>() {
                Ok(id) => stores.apps().get(id).await,
                Err(_) => stores.apps().by_name(&name).await,
            };
            match found {
                Ok(app) => {
                    caller
                        .access
                        .check(Permission::ViewApps, &Place::app(app.id))?;
                    Some(app.id)
                }
                // Not said to be missing to whoever could not see it.
                Err(missing) if missing.kind() == ErrorKind::NotFound && !everything => {
                    caller
                        .access
                        .check(Permission::ViewApps, &Place::app(AppId::new()))?;
                    return Err(missing.into());
                }
                Err(error) => return Err(error.into()),
            }
        }
        None => None,
    };
    let open = req.query("open").is_some_and(|o| o == "true");
    // Whoever sees some applications only: theirs, among the last ones.
    let read = if everything { limit } else { 500 };
    let incidents = stores.incidents().recent(app, open, read).await?;
    Ok(Json(
        incidents
            .iter()
            .filter(|i| shown(&caller.access, i.app))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(IncidentView::from)
            .collect(),
    ))
}

async fn get_incident(req: Request) -> Result<Json<IncidentDetail>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let id = req
        .param("id")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| HostrixError::invalid("an incident is a number"))?;
    let stores = &state(&req).stores;
    let incident = match stores.incidents().get(id).await {
        Ok(incident) if shown(&caller.access, incident.app) => incident,
        // One of another application, and one that does not exist, alike.
        Ok(_) => return Err(HostrixError::not_found("incident", id).into()),
        Err(error) => return Err(error.into()),
    };
    let place = incident.app.map_or(Place::INSTALLATION, Place::app);
    let until = incident.ended_at.unwrap_or_else(|| stores.clock().now());
    let repairs = stores
        .repairs()
        .of_subject(&incident.subject, incident.started_at)
        .await?
        .into_iter()
        .filter(|r| r.created_at <= until)
        .filter(|r| shown(&caller.access, r.app))
        .map(RepairView::from)
        .collect();
    let read = |text: &str| serde_json::from_str(text).unwrap_or(Value::Null);
    Ok(Json(IncidentDetail {
        incident: IncidentView::from(&incident),
        suggested: read(&incident.suggested),
        timeline: read(&incident.timeline),
        // What was measured and written: for who may read them elsewhere.
        metrics: if caller.access.allows(Permission::ViewMetrics, &place) {
            read(&incident.metrics)
        } else {
            Value::Null
        },
        logs: if caller.access.allows(Permission::ViewLogs, &place) {
            read(&incident.logs)
        } else {
            Value::Array(Vec::new())
        },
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
