//! `GET /v1/status`: the state of the whole server in one report (its
//! applications, certificates, backups and disk), the worst first, checked
//! now (viewers and above).

use std::sync::Arc;

use hostrix_contracts::prelude::*;
use hostrix_monitor::Level;
use hostrix_monitor::Report;
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, Json, Request};

use crate::auth::require_somewhere;
use crate::{ApiError, state};

async fn status(req: Request) -> Result<Json<Report>, ApiError> {
    let caller = require_somewhere(&req, Permission::ViewApps).await?;
    let monitor: Arc<hostrix_monitor::Monitor> = state(&req)
        .monitor
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server has no monitor".into()))?;
    let mut report = monitor.check().await?;
    // The server itself is shown to whoever sees all of it; the others get
    // their applications, and the worst of those.
    if !caller
        .access
        .allows(Permission::ViewApps, &Place::INSTALLATION)
    {
        report.checks.retain(|c| {
            c.app
                .is_some_and(|app| caller.access.sees(&Place::app(app)))
        });
        report.level = report
            .checks
            .iter()
            .map(|c| c.level)
            .max()
            .unwrap_or(Level::Ok);
    }
    Ok(Json(report))
}

/// Adds the route of the status.
pub fn routes(app: &mut App) {
    app.get("/v1/status", status)
        .doc(crate::openapi::operation("GET", "/v1/status"));
}
