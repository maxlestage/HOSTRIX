//! What would be lost, and how long it would take to be back.
//!
//! - `GET /v1/recovery?days=`: the server (for who sees the whole
//!   installation) and each application the caller may see: their
//!   objectives, and what is measured, at worst over the last `days` (30 by
//!   default, 1 to 365);
//! - `GET /v1/apps/:id/recovery?days=`: one application (viewers and
//!   above);
//! - `PUT /v1/apps/:id/recovery`: its objectives (who may manage it).
//!   Audited.

use hostrix_backup::Recovery;
use hostrix_contracts::prelude::*;
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app};
use crate::auth::{body, require_somewhere};
use crate::backups::backups;
use crate::{ApiError, state};

/// Every one the caller may see.
#[derive(Debug, Serialize)]
struct Everything {
    /// The days the worst measures are taken over.
    days: i64,
    /// Null for who does not see the whole installation.
    server: Option<Recovery>,
    apps: Vec<Recovery>,
}

fn days(req: &Request) -> Result<i64, ApiError> {
    Ok(match req.query("days") {
        None => 30,
        Some(text) => text
            .parse::<i64>()
            .ok()
            .filter(|days| (1..=365).contains(days))
            .ok_or_else(|| HostrixError::invalid("`days` is a number from 1 to 365"))?,
    })
}

async fn all(req: Request) -> Result<Json<Everything>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let own = backups(&req)?;
    let days = days(&req)?;
    let sees = |place: &Place| caller.access.allows(Permission::ViewApps, place);
    let server = match sees(&Place::INSTALLATION) {
        true => Some(own.recovery(None, days).await?),
        false => None,
    };
    let mut apps = Vec::new();
    for app in state(&req).stores.apps().list().await? {
        if sees(&Place::app(app.id)) {
            apps.push(own.recovery(Some(app.id), days).await?);
        }
    }
    Ok(Json(Everything { days, server, apps }))
}

async fn one(req: Request) -> Result<Json<Recovery>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    let days = days(&req)?;
    Ok(Json(backups(&req)?.recovery(Some(app.id), days).await?))
}

/// The objectives: null, or not said, is as the server says; 0 is none.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Objectives {
    #[serde(default)]
    rpo_hours: Option<i64>,
    #[serde(default)]
    rto_minutes: Option<i64>,
}

async fn set(req: Request) -> Result<Json<Recovery>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageApps).await?;
    let own = backups(&req)?;
    let input: Objectives = body(&req).await?;
    state(&req)
        .stores
        .backups()
        .set_objective(app.id, input.rpo_hours, input.rto_minutes)
        .await?;
    audit(
        &req,
        who.user.id,
        "app.recovery_objectives",
        &app,
        serde_json::to_value(&input).unwrap_or_default(),
    )
    .await;
    Ok(Json(own.recovery(Some(app.id), 30).await?))
}

/// Adds the routes of the recovery.
pub fn routes(app: &mut App) {
    app.get("/v1/recovery", all)
        .doc(crate::openapi::operation("GET", "/v1/recovery"));
    app.get("/v1/apps/:id/recovery", one)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/recovery"));
    app.put("/v1/apps/:id/recovery", set)
        .doc(crate::openapi::operation("PUT", "/v1/apps/:id/recovery"));
}
