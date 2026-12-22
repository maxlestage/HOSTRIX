//! What the server and its applications use.
//!
//! - `GET /v1/metrics?window=`: the server (CPU, load, memory, disk,
//!   network), its last sample and its history (viewers and above);
//! - `GET /v1/apps/:id/metrics?window=`: an application (its live
//!   instances, CPU, memory, volumes, network of its containers);
//! - `GET /v1/apps/:id/traffic?window=`: the requests for an application
//!   as the proxy counted them (per second, time to answer, errors,
//!   availability, requests and upgraded connections under way);
//! - `GET /v1/apps/:id/usage?days=&by=`: what an application used over
//!   the last days, by the hour or by the day, from the database.
//!
//! `window` is how far back, like `15m`, `1h` (by default) or `24h` (at
//! most); the history comes averaged into at most 120 points.

use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::prelude::*;
use hostrix_metrics::{
    AppSample, History, HostSample, Metrics, Step, TrafficHistory, UsageHistory, usage,
};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};

use crate::apps::on_app;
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
    require(&req, Permission::ViewMetrics).await?;
    let window = window(&req)?;
    Ok(Json(metrics(&req)?.host(window)))
}

async fn app_metrics(req: Request) -> Result<Json<History<AppSample>>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewMetrics).await?;
    let window = window(&req)?;
    Ok(Json(metrics(&req)?.app(app.id, window)))
}

async fn app_traffic(req: Request) -> Result<Json<TrafficHistory>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewMetrics).await?;
    let window = window(&req)?;
    metrics(&req)?
        .traffic(app.id, window)
        .map(Json)
        .ok_or_else(|| {
            HostrixError::Unavailable("this server does not count the requests of its proxy".into())
                .into()
        })
}

/// The most days a history of use goes back: what the settings may keep.
const MAX_DAYS: i64 = 730;

/// `days` (7 by default) and `by` (`hour` up to two days, `day` beyond).
fn stretch(req: &Request) -> Result<(i64, Step), ApiError> {
    let days = match req.query("days") {
        None => 7,
        Some(text) => text
            .parse::<i64>()
            .ok()
            .filter(|days| (1..=MAX_DAYS).contains(days))
            .ok_or_else(|| HostrixError::invalid("`days` is a number from 1 to 730"))?,
    };
    let by = match req.query("by") {
        None if days <= 2 => Step::Hour,
        None => Step::Day,
        Some(text) => {
            Step::parse(&text).ok_or_else(|| HostrixError::invalid("`by` is hour or day"))?
        }
    };
    Ok((days, by))
}

async fn app_usage(req: Request) -> Result<Json<UsageHistory>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewMetrics).await?;
    let (days, by) = stretch(&req)?;
    // The clock of the measures, which are taken as they come.
    let now = chrono::Utc::now();
    // Whole days when by the day (today and the days before), whole hours
    // otherwise; the hour under way is in.
    let since = match by {
        Step::Day => usage::day_of(now) - chrono::Duration::days(days - 1),
        Step::Hour => usage::hour_of(now) - chrono::Duration::hours(days * 24 - 1),
    };
    let until = usage::hour_of(now) + chrono::Duration::hours(1);
    metrics(&req)?
        .usage(app.id, since, until, by)
        .await?
        .map(Json)
        .ok_or_else(|| {
            HostrixError::Unavailable("this server does not keep the hours of use".into()).into()
        })
}

/// Adds the routes of the metrics.
pub fn routes(app: &mut App) {
    app.get("/v1/metrics", host)
        .doc(crate::openapi::operation("GET", "/v1/metrics"));
    app.get("/v1/apps/:id/metrics", app_metrics)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/metrics"));
    app.get("/v1/apps/:id/traffic", app_traffic)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/traffic"));
    app.get("/v1/apps/:id/usage", app_usage)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/usage"));
}
