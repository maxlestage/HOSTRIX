//! What applications reach of each other on the internal network.
//!
//! - `GET /v1/apps/:id/network`: whether applications are kept apart here,
//!   the service port of the application, what it was given to reach and
//!   what was given it;
//! - `PUT /v1/apps/:id/network/reaches/:other`: lets the application reach
//!   `:other`. It takes managing **both**: the one that connects, and the
//!   one that is reached (nobody opens an application they do not manage);
//! - `DELETE /v1/apps/:id/network/reaches/:other`: takes it back, from the
//!   side that connects;
//! - `DELETE /v1/apps/:id/network/reached-by/:other`: takes it back, from
//!   the side that is reached (who manages an application closes it to
//!   another without managing that other).
//!
//! `:id` and `:other` are an id or a name. A link goes one way. With
//! `[network] between_apps = "open"` the links are kept but change nothing:
//! every application reaches every other. Audited.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{App as AppModel, AppLink};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::apps::{audit, caller_and_app};
use crate::auth::Caller;
use crate::{ApiError, state};

#[derive(Debug, Serialize)]
struct LinkView {
    /// The other application.
    app: AppId,
    /// Its name.
    name: String,
    /// Since when.
    since: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct NetworkView {
    app: AppId,
    /// `open` or `restricted`.
    between_apps: &'static str,
    /// Whether the kernel refuses what was not given (the agent keeps the
    /// applications apart), or only what each application learns differs.
    enforced: bool,
    /// The service port of the application, once it has one.
    service_port: Option<u16>,
    /// The variable the others find it by.
    variable: String,
    /// What it may reach.
    reaches: Vec<LinkView>,
    /// What may reach it.
    reached_by: Vec<LinkView>,
    /// Why the rules of the server do not say this yet, when they do not:
    /// the links are kept, and told again at the next change.
    pending: Option<String>,
}

async fn links(req: &Request, links: Vec<AppLink>, other: fn(&AppLink) -> AppId) -> Vec<LinkView> {
    let apps = state(req).stores.apps();
    let mut views = Vec::with_capacity(links.len());
    for link in &links {
        let app = other(link);
        // Gone in the meantime: its links went with it.
        if let Ok(record) = apps.get(app).await {
            views.push(LinkView {
                app,
                name: record.name,
                since: link.created_at,
            });
        }
    }
    views
}

async fn view(
    req: &Request,
    app: &AppModel,
    pending: Option<String>,
) -> HostrixResult<NetworkView> {
    let state = state(req);
    let store = state.stores.links();
    let network = state.network.as_ref();
    Ok(NetworkView {
        app: app.id,
        between_apps: network.map_or("open", |n| n.between().as_str()),
        enforced: network.is_some_and(hostrix_network::Network::enforced),
        service_port: network.and_then(|n| n.port(app.id)),
        variable: hostrix_network::variable(&app.name),
        reaches: links(req, store.from(app.id).await?, |link| link.to_app).await,
        reached_by: links(req, store.to(app.id).await?, |link| link.from_app).await,
        pending,
    })
}

/// The application `:other` of the path: an id or a name.
async fn other(req: &Request) -> HostrixResult<AppModel> {
    let key = req.param("other").unwrap_or_default();
    let apps = state(req).stores.apps();
    match key.parse::<AppId>() {
        Ok(id) => apps.get(id).await,
        Err(_) => apps.by_name(key).await,
    }
}

/// What is answered when there is no such link, whether `:other` exists
/// or not: who manages one side learns nothing of the applications they do
/// not see.
fn no_link(req: &Request, what: &'static str) -> ApiError {
    HostrixError::not_found(what, req.param("other").unwrap_or_default()).into()
}

/// `:other`, to take a link back; one that does not exist is answered as
/// a link that does not ([`no_link`]).
async fn linked(req: &Request, what: &'static str) -> Result<AppModel, ApiError> {
    other(req).await.map_err(|error| match error.kind() {
        ErrorKind::NotFound => no_link(req, what),
        _ => ApiError(error),
    })
}

/// `:other`, for who manages it; refused alike whether it exists or not
/// for who manages no such application.
async fn other_managed(req: &Request, caller: &Caller) -> Result<AppModel, ApiError> {
    match other(req).await {
        Ok(app) => {
            caller
                .access
                .check(Permission::ManageApps, &Place::app(app.id))?;
            Ok(app)
        }
        Err(missing) if missing.kind() == ErrorKind::NotFound => {
            caller
                .access
                .check(Permission::ManageApps, &Place::app(AppId::new()))?;
            Err(ApiError(missing))
        }
        Err(error) => Err(ApiError(error)),
    }
}

/// Tells the network what the database now says, and the agent with it.
/// Answers why the rules of the server could not follow, when they could
/// not.
async fn follow(req: &Request, from: AppId, to: AppId, allowed: bool) -> Option<String> {
    let network = state(req).network.as_ref()?;
    if allowed {
        network.allow(from, to);
    } else {
        network.deny(from, to);
    }
    match network.enforce().await {
        Ok(()) => None,
        Err(error) => {
            tracing::warn!(%error, "what applications reach of each other could not be told to the agent");
            Some(error.to_string())
        }
    }
}

async fn show(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ViewApps).await?;
    caller
        .access
        .check(Permission::ViewApps, &Place::app(app.id))?;
    Ok(Json(view(&req, &app, None).await?))
}

async fn allow(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let to = other_managed(&req, &caller).await?;
    let new = state(&req)
        .stores
        .links()
        .allow(app.id, to.id, Some(caller.who.user.id))
        .await?;
    let pending = follow(&req, app.id, to.id, true).await;
    audit(
        &req,
        caller.who.user.id,
        "app.network.allow",
        &app,
        serde_json::json!({ "reaches": to.name, "new": new }),
    )
    .await;
    Ok(Json(view(&req, &app, pending).await?))
}

async fn deny(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let to = linked(&req, "link to").await?;
    if !state(&req).stores.links().deny(app.id, to.id).await? {
        return Err(no_link(&req, "link to"));
    }
    let pending = follow(&req, app.id, to.id, false).await;
    audit(
        &req,
        caller.who.user.id,
        "app.network.deny",
        &app,
        serde_json::json!({ "reaches": to.name }),
    )
    .await;
    Ok(Json(view(&req, &app, pending).await?))
}

async fn close(req: Request) -> Result<Json<NetworkView>, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageApps).await?;
    caller
        .access
        .check(Permission::ManageApps, &Place::app(app.id))?;
    let from = linked(&req, "link from").await?;
    if !state(&req).stores.links().deny(from.id, app.id).await? {
        return Err(no_link(&req, "link from"));
    }
    let pending = follow(&req, from.id, app.id, false).await;
    audit(
        &req,
        caller.who.user.id,
        "app.network.deny",
        &app,
        serde_json::json!({ "reached_by": from.name }),
    )
    .await;
    Ok(Json(view(&req, &app, pending).await?))
}

/// Adds the routes of the internal network.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/apps/:id/network", show)
        .doc(operation("GET", "/v1/apps/:id/network"));
    app.put("/v1/apps/:id/network/reaches/:other", allow)
        .doc(operation("PUT", "/v1/apps/:id/network/reaches/:other"));
    app.delete("/v1/apps/:id/network/reaches/:other", deny)
        .doc(operation("DELETE", "/v1/apps/:id/network/reaches/:other"));
    app.delete("/v1/apps/:id/network/reached-by/:other", close)
        .doc(operation(
            "DELETE",
            "/v1/apps/:id/network/reached-by/:other",
        ));
}
