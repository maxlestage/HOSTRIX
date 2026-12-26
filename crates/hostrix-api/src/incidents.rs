//! The history of what went wrong on the server.
//!
//! - `GET /v1/incidents` (`app`, `open`, `limit`): the newest first, without
//!   what was kept of each;
//! - `GET /v1/incidents/:id`: one, with what was measured before, the last
//!   lines of the application, how it changed, every repair, and what was
//!   done and said of it;
//! - `POST /v1/incidents/:id` `{action, text}`: someone sees to it (`take`),
//!   no longer does (`release`), or says something (`note`). Audited.
//!
//! Viewers and above read; whoever may deploy what it is about acts.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{IncidentNote, IncidentRecord};
use hostrix_database::stores::Stores;
use hostrix_permissions::{Access, Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::{body, require_somewhere};
use crate::repairs::RepairView;
use crate::{ApiError, record, state};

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
    /// Who sees to it.
    taken_by: Option<UserId>,
    taken_by_name: Option<String>,
    taken_at: Option<DateTime<Utc>>,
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
            taken_by: None,
            taken_by_name: None,
            taken_at: None,
        }
    }
}

impl IncidentView {
    /// With who sees to it, from what was done of it (`notes`, the oldest
    /// first).
    fn taken(mut self, notes: &[IncidentNote], people: &People) -> Self {
        let of_it = notes.iter().filter(|note| note.incident == self.id);
        if let Some(note) = holder(of_it) {
            self.taken_by = Some(note.by);
            self.taken_by_name = people.get(&note.by).cloned();
            self.taken_at = Some(note.at);
        }
        self
    }
}

/// The names of people, by their account.
type People = HashMap<UserId, String>;

/// The names of who wrote `notes`; those of accounts gone since are not
/// known.
async fn people(stores: &Stores, notes: &[IncidentNote]) -> People {
    let mut out = People::new();
    for note in notes {
        if !out.contains_key(&note.by)
            && let Ok(user) = stores.users().get(note.by).await
        {
            out.insert(note.by, user.name);
        }
    }
    out
}

/// The note of who took it, if nobody released it since.
fn holder<'a>(notes: impl Iterator<Item = &'a IncidentNote>) -> Option<&'a IncidentNote> {
    let last = notes.filter(|note| note.kind != "note").last()?;
    (last.kind == "take").then_some(last)
}

/// What a person did, or said, of it.
#[derive(Debug, Serialize)]
struct NoteView {
    at: DateTime<Utc>,
    by: UserId,
    by_name: Option<String>,
    kind: String,
    text: String,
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
    notes: Vec<NoteView>,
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
    let shown: Vec<&IncidentRecord> = incidents
        .iter()
        .filter(|i| shown(&caller.access, i.app))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .collect();
    let numbers: Vec<i64> = shown.iter().map(|i| i.id).collect();
    let notes = stores.incidents().notes(&numbers).await?;
    let people = people(stores, &notes).await;
    Ok(Json(
        shown
            .into_iter()
            .map(|i| IncidentView::from(i).taken(&notes, &people))
            .collect(),
    ))
}

/// The incident of the address, if `access` is shown it.
async fn asked(req: &Request, access: &Access) -> Result<IncidentRecord, ApiError> {
    let id = req
        .param("id")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| HostrixError::invalid("an incident is a number"))?;
    let incident = state(req).stores.incidents().get(id).await?;
    if !shown(access, incident.app) {
        // One of another application, and one that does not exist, alike.
        return Err(HostrixError::not_found("incident", id).into());
    }
    Ok(incident)
}

async fn get_incident(req: Request) -> Result<Json<IncidentDetail>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let incident = asked(&req, &caller.access).await?;
    whole(&req, &caller.access, &incident).await
}

/// All of `incident` that `access` reads.
async fn whole(
    req: &Request,
    access: &Access,
    incident: &IncidentRecord,
) -> Result<Json<IncidentDetail>, ApiError> {
    let stores = &state(req).stores;
    let notes = stores.incidents().notes(&[incident.id]).await?;
    let people = people(stores, &notes).await;
    let place = incident.app.map_or(Place::INSTALLATION, Place::app);
    let until = incident.ended_at.unwrap_or_else(|| stores.clock().now());
    let repairs = stores
        .repairs()
        .of_subject(&incident.subject, incident.started_at)
        .await?
        .into_iter()
        .filter(|r| r.created_at <= until)
        .filter(|r| shown(access, r.app))
        .map(RepairView::from)
        .collect();
    let read = |text: &str| serde_json::from_str(text).unwrap_or(Value::Null);
    Ok(Json(IncidentDetail {
        incident: IncidentView::from(incident).taken(&notes, &people),
        suggested: read(&incident.suggested),
        timeline: read(&incident.timeline),
        // What was measured and written: for who may read them elsewhere.
        metrics: if access.allows(Permission::ViewMetrics, &place) {
            read(&incident.metrics)
        } else {
            Value::Null
        },
        logs: if access.allows(Permission::ViewLogs, &place) {
            read(&incident.logs)
        } else {
            Value::Array(Vec::new())
        },
        repairs,
        notes: notes
            .into_iter()
            .map(|note| NoteView {
                at: note.at,
                by: note.by,
                by_name: people.get(&note.by).cloned(),
                kind: note.kind,
                text: note.text,
            })
            .collect(),
    }))
}

/// What one does of an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Doing {
    Take,
    Release,
    Note,
}

impl Doing {
    fn name(self) -> &'static str {
        match self {
            Doing::Take => "take",
            Doing::Release => "release",
            Doing::Note => "note",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DoingBody {
    action: Doing,
    #[serde(default)]
    text: String,
}

/// The longest thing said of an incident.
const LONGEST: usize = 2000;

async fn act(req: Request) -> Result<Json<IncidentDetail>, ApiError> {
    let caller = require_somewhere(&req, Permission::Deploy).await?;
    let incident = asked(&req, &caller.access).await?;
    let place = incident.app.map_or(Place::INSTALLATION, Place::app);
    caller.access.check(Permission::Deploy, &place)?;
    let input: DoingBody = body(&req).await?;
    let text = input.text.trim();
    if text.chars().count() > LONGEST {
        let why = format!("at most {LONGEST} characters");
        return Err(HostrixError::invalid(why).into());
    }
    let (me, id) = (caller.who.user.id, incident.id);
    let state = state(&req);
    let store = state.stores.incidents();
    // One at a time: two people who take it at once are told apart.
    let one = state.incident_notes.lock().await;
    let notes = store.notes(&[id]).await?;
    let holder = holder(notes.iter()).map(|note| note.by);
    let conflict = |why: &str| Err(HostrixError::Conflict(why.to_owned()).into());
    match input.action {
        Doing::Take if incident.ended_at.is_some() => return conflict("it is over"),
        Doing::Take if holder == Some(me) => return conflict("you see to it already"),
        Doing::Take if holder.is_some() => {
            return conflict("someone sees to it: it is released first");
        }
        Doing::Release if holder.is_none() => return conflict("nobody sees to it"),
        Doing::Note if text.is_empty() => {
            return Err(HostrixError::invalid("a note says something").into());
        }
        _ => {}
    }
    let note = IncidentNote {
        id: 0,
        incident: id,
        by: me,
        kind: input.action.name().into(),
        text: text.to_owned(),
        at: state.stores.clock().now(),
    };
    store.note(note).await?;
    drop(one);
    let mut entry = NewEntry::new(Actor::User(me), format!("incident.{}", input.action.name()))
        .target(incident.subject.clone())
        .details(serde_json::json!({ "incident": id }));
    if let Some(app) = incident.app {
        entry = entry.app(app);
    }
    record(&req, entry).await;
    whole(&req, &caller.access, &incident).await
}

/// Adds the routes of the incidents.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/incidents", list_incidents)
        .doc(operation("GET", "/v1/incidents"));
    app.get("/v1/incidents/:id", get_incident)
        .doc(operation("GET", "/v1/incidents/:id"));
    app.post("/v1/incidents/:id", act)
        .doc(operation("POST", "/v1/incidents/:id"));
}
