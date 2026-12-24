//! What answers the visitors before the instances: the cache, the limits
//! and the edges (`hostrix-proxy`, `hostrix_nodes::edges`).
//!
//! - `GET /v1/edges`: each edge, its region, whether it answers for what it
//!   should, what is wrong, what it answered in the last hour (those who
//!   manage the settings of the server);
//! - `GET /v1/apps/:id/edge`: what the application asked for, what the
//!   cache of this server did, what each region answered in the last hour;
//! - `POST /v1/apps/:id/edge/purge` `{everything?, paths?, prefixes?,
//!   tags?}`: what was kept is asked again, here and at every edge
//!   (developers and above). Audited.

use std::sync::Arc;

use hostrix_contracts::edge::{CacheCounts, EdgePolicy, Purge};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_nodes::edges::{EdgeView, RegionView};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::auth::{body, require};
use crate::{ApiError, record, state};

/// What answers before the instances.
#[derive(Clone)]
pub struct Front(pub Arc<dyn Proxy>);

impl std::fmt::Debug for Front {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Front")
    }
}

fn proxy(req: &Request) -> Result<Arc<dyn Proxy>, ApiError> {
    let front = state(req).proxy.clone();
    front
        .map(|front| front.0)
        .ok_or_else(|| HostrixError::Unavailable("this server has no proxy".into()).into())
}

async fn list_edges(req: Request) -> Result<Json<Vec<EdgeView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(Json(match &state(&req).edges {
        Some(edges) => edges.all().await?,
        None => Vec::new(),
    }))
}

/// What answers before the instances of an application.
#[derive(Serialize)]
struct AppEdge {
    /// What its release in production asked for.
    policy: EdgePolicy,
    /// What the cache of this server did since it started.
    here: CacheCounts,
    /// What each region with edges answered in the last hour.
    regions: Vec<RegionView>,
}

async fn app_edge(req: Request) -> Result<Json<AppEdge>, ApiError> {
    let (_, app) = crate::apps::on_app(&req, Permission::ViewApps).await?;
    let proxy = proxy(&req)?;
    let policy = proxy.routes().await?.into_iter().find(|r| r.app == app.id);
    let regions = match &state(&req).edges {
        Some(edges) => edges.regions(app.id).await?,
        None => Vec::new(),
    };
    Ok(Json(AppEdge {
        policy: policy.map(|r| r.edge).unwrap_or_default(),
        here: proxy.cache_counts(app.id).await?.unwrap_or_default(),
        regions,
    }))
}

#[derive(Serialize)]
struct Purged {
    /// How many answers this server no longer gives.
    removed: u64,
    /// The edges that have not taken it yet, away or slow: they go on with
    /// what they kept until they do.
    waiting: Vec<String>,
}

async fn purge(req: Request) -> Result<Json<Purged>, ApiError> {
    let (who, app) = crate::apps::on_app(&req, Permission::Deploy).await?;
    let wanted: Purge = body(&req).await?;
    if let Some(problem) = wanted.problem() {
        return Err(HostrixError::invalid(problem).into());
    }
    let removed = proxy(&req)?.purge(app.id, &wanted).await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "app.purge")
            .target(app.id.to_string())
            .details(serde_json::json!({ "purge": wanted, "removed": removed })),
    )
    .await;
    let waiting = state(&req).edges.as_ref().map(|edges| edges.behind());
    Ok(Json(Purged {
        removed,
        waiting: waiting.unwrap_or_default(),
    }))
}

/// Adds the routes of what answers before the instances.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/edges", list_edges)
        .doc(operation("GET", "/v1/edges"));
    app.get("/v1/apps/:id/edge", app_edge)
        .doc(operation("GET", "/v1/apps/:id/edge"));
    app.post("/v1/apps/:id/edge/purge", purge)
        .doc(operation("POST", "/v1/apps/:id/edge/purge"));
}
