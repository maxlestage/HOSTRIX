//! `GET /v1/status`: the state of the whole server in one report (its
//! applications, certificates, backups and disk), the worst first, checked
//! now (viewers and above).

use std::sync::Arc;

use hostrix_contracts::prelude::*;
use hostrix_monitor::Report;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};

use crate::auth::require;
use crate::{ApiError, state};

async fn status(req: Request) -> Result<Json<Report>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let monitor: Arc<hostrix_monitor::Monitor> = state(&req)
        .monitor
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server has no monitor".into()))?;
    Ok(Json(monitor.check().await?))
}

/// Adds the route of the status.
pub fn routes(app: &mut App) {
    app.get("/v1/status", status)
        .doc(crate::openapi::operation("GET", "/v1/status"));
}
