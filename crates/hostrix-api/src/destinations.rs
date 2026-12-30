//! The logs, sent as they are written to a service outside this server.
//!
//! - `GET /v1/apps/:id/logs/destination`: where those of an application go,
//!   and how it goes (viewers and above);
//! - `PUT /v1/apps/:id/logs/destination` `{address, headers}`: sends them
//!   there from now on, once a test was taken; an address on the Internet
//!   only (maintainers and above, audited);
//! - `DELETE /v1/apps/:id/logs/destination`: no longer;
//! - `GET`, `PUT`, `DELETE /v1/server/logs`: the same for those of all the
//!   applications at once, for who manages the server.
//!
//! What opens the place is never shown again: the names of the headers are.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_logs::elsewhere::{Elsewhere, Place, Shown, Whose};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app};
use crate::auth::{body, require};
use crate::{ApiError, record, state};

fn elsewhere(req: &Request) -> HostrixResult<&'static Arc<Elsewhere>> {
    let none = || HostrixError::Unavailable("this server sends its logs nowhere".into());
    state(req).elsewhere.as_ref().ok_or_else(none)
}

#[derive(Debug, Serialize)]
struct PlaceView {
    /// Its address, without what follows `?`: it could open it.
    address: String,
    /// The names of the headers that open it.
    headers: Vec<String>,
    sent: u64,
    lost: u64,
    last_at: Option<DateTime<Utc>>,
    failing_since: Option<DateTime<Utc>>,
    error: Option<String>,
}

impl From<Shown> for PlaceView {
    fn from(shown: Shown) -> Self {
        let (place, progress) = (shown.place, shown.progress);
        let address = place.url.split('?').next().unwrap_or_default().to_owned();
        PlaceView {
            address,
            headers: place.headers.into_keys().collect(),
            sent: progress.sent,
            lost: progress.lost,
            last_at: progress.last_at,
            failing_since: progress.failing_since,
            error: progress.error,
        }
    }
}

#[derive(Debug, Serialize)]
struct DestinationView {
    /// Where they go, of their own.
    to: Option<PlaceView>,
    /// The server that those of all the applications go to.
    all_to: Option<String>,
}

fn view(req: &Request, whose: Whose) -> HostrixResult<DestinationView> {
    let elsewhere = elsewhere(req)?;
    Ok(DestinationView {
        to: elsewhere.of(whose).map(PlaceView::from),
        all_to: elsewhere.of(None).map(|shown| shown.place.host()),
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DestinationBody {
    address: String,
    #[serde(default)]
    headers: BTreeMap<String, Secret<String>>,
}

/// Sends the logs of `whose` where the body says; what the audit tells of it.
async fn keep(req: &Request, whose: Whose) -> Result<serde_json::Value, ApiError> {
    let input: DestinationBody = body(req).await?;
    let headers = input.headers.into_iter();
    let headers = headers.map(|(name, value)| (name, value.expose().clone()));
    let place = Place::new(&input.address, headers.collect(), whose.is_some())?;
    let host = place.host();
    let elsewhere = elsewhere(req)?;
    let replaced = elsewhere.of(whose).map(|shown| shown.place.host());
    elsewhere.set(whose, place).await?;
    Ok(serde_json::json!({ "to": host, "replaced": replaced }))
}

/// Sends them nowhere any more; where they went.
fn forget(req: &Request, whose: Whose) -> HostrixResult<serde_json::Value> {
    let elsewhere = elsewhere(req)?;
    let went = elsewhere.of(whose).map(|shown| shown.place.host());
    if !elsewhere.remove(whose)? {
        return Err(HostrixError::not_found("destination", "of these logs"));
    }
    Ok(serde_json::json!({ "to": went }))
}

async fn of_app(req: Request) -> Result<Json<DestinationView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewLogs).await?;
    Ok(Json(view(&req, Some(app.id))?))
}

async fn keep_of_app(req: Request) -> Result<Json<DestinationView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    // Who sends them somewhere reads them there.
    on_app(&req, Permission::ViewLogs).await?;
    let details = keep(&req, Some(app.id)).await?;
    audit(&req, who.user.id, "logs.destination", &app, details).await;
    Ok(Json(view(&req, Some(app.id))?))
}

async fn forget_of_app(req: Request) -> Result<Json<DestinationView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let details = forget(&req, Some(app.id))?;
    audit(&req, who.user.id, "logs.destination.remove", &app, details).await;
    Ok(Json(view(&req, Some(app.id))?))
}

async fn of_all(req: Request) -> Result<Json<DestinationView>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(Json(view(&req, None)?))
}

async fn keep_of_all(req: Request) -> Result<Json<DestinationView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let details = keep(&req, None).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "logs.destination");
    record(&req, entry.details(details)).await;
    Ok(Json(view(&req, None)?))
}

async fn forget_of_all(req: Request) -> Result<Json<DestinationView>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let details = forget(&req, None)?;
    let entry = NewEntry::new(Actor::User(who.user.id), "logs.destination.remove");
    record(&req, entry.details(details)).await;
    Ok(Json(view(&req, None)?))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    const OF: &str = "/v1/apps/:id/logs/destination";
    const ALL: &str = "/v1/server/logs";
    app.get(OF, of_app)
        .doc(crate::openapi::operation("GET", OF));
    app.put(OF, keep_of_app)
        .doc(crate::openapi::operation("PUT", OF));
    app.delete(OF, forget_of_app)
        .doc(crate::openapi::operation("DELETE", OF));
    app.get(ALL, of_all)
        .doc(crate::openapi::operation("GET", ALL));
    app.put(ALL, keep_of_all)
        .doc(crate::openapi::operation("PUT", ALL));
    app.delete(ALL, forget_of_all)
        .doc(crate::openapi::operation("DELETE", ALL));
}
