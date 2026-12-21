//! The logs of the applications.
//!
//! - `GET /v1/apps/:id/logs?q=&instance=&since=&until=&after=&limit=`: the
//!   lines kept, the last `limit` (200 by default), or the first after the
//!   number `after`; `q` is text they contain, case ignored; `since` and
//!   `until` are RFC 3339 times (viewers and above);
//! - `GET /v1/apps/:id/logs/follow?after=&wait=`: the lines after `after`,
//!   waiting up to `wait` seconds (25 by default, 30 at most) for them when
//!   there are none yet: call it again with the number of the last line to
//!   follow the logs live.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_logs::{LogLine, LogStore, Query};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};

use crate::apps::find;
use crate::auth::require;
use crate::{ApiError, state};

fn store(req: &Request) -> Result<LogStore, ApiError> {
    state(req)
        .logs
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no logs".into()).into())
}

fn time(req: &Request, name: &str) -> Result<Option<DateTime<Utc>>, ApiError> {
    req.query(name)
        .map(|t| {
            DateTime::parse_from_rfc3339(&t)
                .map(|t| t.with_timezone(&Utc))
                .map_err(|_| {
                    HostrixError::invalid(format!("`{name}` is not an RFC 3339 time")).into()
                })
        })
        .transpose()
}

fn number<T: std::str::FromStr>(req: &Request, name: &str) -> Result<Option<T>, ApiError> {
    req.query(name)
        .map(|n| {
            n.parse::<T>()
                .map_err(|_| HostrixError::invalid(format!("`{name}` is not a number")).into())
        })
        .transpose()
}

async fn search(req: Request) -> Result<Json<Vec<LogLine>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let app = find(&req).await?;
    let instance = req
        .query("instance")
        .map(|i| {
            i.parse::<InstanceId>().map_err(|_| {
                ApiError::from(HostrixError::invalid("`instance` is not an instance id"))
            })
        })
        .transpose()?;
    let query = Query {
        text: req
            .query("q")
            .filter(|q| !q.is_empty())
            .map(|q| q.into_owned()),
        instance,
        since: time(&req, "since")?,
        until: time(&req, "until")?,
        after: number(&req, "after")?,
        limit: number(&req, "limit")?,
    };
    let store = store(&req)?;
    let lines = tokio::task::spawn_blocking(move || store.search(app.id, &query))
        .await
        .map_err(|e| HostrixError::other(e.to_string()))??;
    Ok(Json(lines))
}

async fn follow(req: Request) -> Result<Json<Vec<LogLine>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let app = find(&req).await?;
    let after = number::<u64>(&req, "after")?.unwrap_or(0);
    let wait = number::<u64>(&req, "wait")?.unwrap_or(25).min(30);
    let lines = store(&req)?
        .follow(app.id, after, Duration::from_secs(wait))
        .await?;
    Ok(Json(lines))
}

/// Adds the routes of the logs.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/logs", search)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/logs"));
    app.get("/v1/apps/:id/logs/follow", follow)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/logs/follow"));
}
