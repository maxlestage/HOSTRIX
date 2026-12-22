//! The notifications of the server.
//!
//! - `GET /v1/alerts`: the channels, and the last deliveries, the newest
//!   first, with why each failed if it did (admins and owners);
//! - `POST /v1/alerts/test`: sends a test to every channel, rules and
//!   cooldown aside, and answers how each went.

use std::sync::Arc;

use hostrix_alerts::{Alerter, Delivery};
use hostrix_contracts::prelude::*;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::auth::require;
use crate::{ApiError, state};

fn alerter(req: &Request) -> Result<Arc<Alerter>, ApiError> {
    state(req)
        .alerts
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("no alert channel is configured".into()).into())
}

#[derive(Serialize)]
struct Alerts {
    channels: Vec<String>,
    deliveries: Vec<Delivery>,
}

async fn list(req: Request) -> Result<Json<Alerts>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let alerter = alerter(&req)?;
    Ok(Json(Alerts {
        channels: alerter.channels(),
        deliveries: alerter.history(),
    }))
}

async fn test(req: Request) -> Result<Json<Vec<Delivery>>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let deliveries = alerter(&req)?.test().await;
    let failed = deliveries.iter().filter(|d| d.error.is_some()).count();
    let entry = hostrix_database::audit::NewEntry::new(
        hostrix_database::audit::Actor::User(who.user.id),
        "alerts.test",
    )
    .details(serde_json::json!({ "sent": deliveries.len(), "failed": failed }));
    crate::record(&req, entry).await;
    Ok(Json(deliveries))
}

/// Adds the routes of the alerts.
pub fn routes(app: &mut App) {
    app.get("/v1/alerts", list)
        .doc(crate::openapi::operation("GET", "/v1/alerts"));
    app.post("/v1/alerts/test", test)
        .doc(crate::openapi::operation("POST", "/v1/alerts/test"));
}
