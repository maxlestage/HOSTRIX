//! What the server and its applications use.
//!
//! - `GET /v1/metrics?window=`: the server (CPU, load, memory, disk,
//!   network), its last sample and its history (viewers and above);
//! - `GET /v1/apps/:id/metrics?window=`: an application (its live
//!   instances, CPU, memory, volumes, network of its containers).
//!
//! `window` is how far back, like `15m`, `1h` (by default) or `24h` (at
//! most); the history comes averaged into at most 120 points.

use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::prelude::*;
use hostrix_metrics::{AppSample, History, HostSample, Metrics};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};

use crate::apps::find;
use crate::auth::require;
use crate::{ApiError, state};

fn metrics(req: &Request) -> Result<Arc<Metrics>, ApiError> {
    state(req)
        .metrics
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no metrics".into()).into())
}

/// `15m`, `1h`, `24h`: at most a day.
fn window(req: &Request) -> Result<Duration, ApiError> {
    let Some(text) = req.query("window") else {
        return Ok(Duration::from_secs(3600));
    };
    let refused = || ApiError::from(HostrixError::invalid("`window` is like 15m, 1h or 24h"));
    let (number, unit) = text.split_at(text.len().saturating_sub(1));
    let number: u64 = number.parse().map_err(|_| refused())?;
    let seconds = match unit {
        "m" => number * 60,
        "h" => number * 3600,
        _ => return Err(refused()),
    };
    if seconds == 0 {
        return Err(refused());
    }
    Ok(Duration::from_secs(seconds.min(24 * 3600)))
}

async fn host(req: Request) -> Result<Json<History<HostSample>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let window = window(&req)?;
    Ok(Json(metrics(&req)?.host(window)))
}

async fn app_metrics(req: Request) -> Result<Json<History<AppSample>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let app = find(&req).await?;
    let window = window(&req)?;
    Ok(Json(metrics(&req)?.app(app.id, window)))
}

/// Adds the routes of the metrics.
pub fn routes(app: &mut App) {
    app.get("/v1/metrics", host)
        .doc(crate::openapi::operation("GET", "/v1/metrics"));
    app.get("/v1/apps/:id/metrics", app_metrics)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/metrics"));
}
