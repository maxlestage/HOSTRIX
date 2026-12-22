//! The external plugins: programs written by others, that a person approves.
//!
//! - `GET /v1/plugins`: whether they run here and why not, the adapters
//!   built in, the plugins installed, the packages waiting, what is revoked.
//!   Answers without any external plugin too;
//! - `POST /v1/plugins` `{digest, permissions, older?}`: installs a package
//!   waiting on the server. A package is not sent here: who puts one there
//!   already has a hand on the machine;
//! - `POST /v1/plugins/:name/enable` and `/disable`: lets it run again,
//!   stops it;
//! - `DELETE /v1/plugins/:name`: stops it and deletes its package;
//! - `POST /v1/plugin-revocations` `{what, reason}`: a key, a plugin or a
//!   version that never runs again here.
//!
//! Letting a program from outside run takes `manage_plugins`; reading and
//! stopping take `manage_settings` only: stopping one must never wait for
//! somebody. Each change is audited by [`Plugins`], which knows what was
//! tried, approved and kept.

use std::sync::Arc;

use hostrix_contracts::prelude::*;
use hostrix_permissions::Permission;
use hostrix_plugins::{PluginView, Plugins, PluginsView, Revocation};
use paquets::vitesse::{App, IntoResponse as _, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, state};

/// The plugins, and who asks; the permission is looked at first.
async fn asked(
    req: &Request,
    permission: Permission,
) -> Result<(&'static Arc<Plugins>, UserId), ApiError> {
    let who = require(req, permission).await?;
    let plugins = state(req).plugins.as_ref().ok_or_else(|| {
        HostrixError::Unavailable("this server does not run external plugins".into())
    })?;
    Ok((plugins, who.user.id))
}

fn named(req: &Request) -> String {
    req.param("name").unwrap_or_default().to_owned()
}

async fn list(req: Request) -> Result<Json<PluginsView>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let Some(plugins) = &state(&req).plugins else {
        return Ok(Json(PluginsView::default()));
    };
    // It reads the beginning of each package.
    let view = tokio::task::spawn_blocking(|| plugins.list())
        .await
        .map_err(|e| HostrixError::other(format!("reading the plugins ended badly: {e}")))?;
    Ok(Json(view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approved {
    digest: String,
    permissions: Vec<String>,
    #[serde(default)]
    older: bool,
}

async fn install(req: Request) -> Result<Response, ApiError> {
    let (plugins, by) = asked(&req, Permission::ManagePlugins).await?;
    let approved: Approved = body(&req).await?;
    let view = plugins
        .install(&approved.digest, &approved.permissions, approved.older, by)
        .await?;
    Ok((201, Json(view)).into_response())
}

async fn enable(req: Request) -> Result<Json<PluginView>, ApiError> {
    let (plugins, by) = asked(&req, Permission::ManagePlugins).await?;
    Ok(Json(plugins.enable(&named(&req), by).await?))
}

async fn disable(req: Request) -> Result<Json<PluginView>, ApiError> {
    let (plugins, by) = asked(&req, Permission::ManageSettings).await?;
    Ok(Json(plugins.disable(&named(&req), by).await?))
}

#[derive(Serialize)]
struct Removed {
    removed: String,
}

async fn remove(req: Request) -> Result<Json<Removed>, ApiError> {
    let (plugins, by) = asked(&req, Permission::ManagePlugins).await?;
    let removed = named(&req);
    plugins.remove(&removed, by).await?;
    Ok(Json(Removed { removed }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoked {
    what: String,
    reason: String,
}

async fn revoke(req: Request) -> Result<Response, ApiError> {
    let (plugins, by) = asked(&req, Permission::ManagePlugins).await?;
    let revoked: Revoked = body(&req).await?;
    let revocation: Revocation = plugins.revoke(&revoked.what, &revoked.reason, by).await?;
    Ok((201, Json(revocation)).into_response())
}

/// Adds the routes of the plugins.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/plugins", list)
        .doc(operation("GET", "/v1/plugins"));
    app.post("/v1/plugins", install)
        .doc(operation("POST", "/v1/plugins"));
    app.post("/v1/plugins/:name/enable", enable)
        .doc(operation("POST", "/v1/plugins/:name/enable"));
    app.post("/v1/plugins/:name/disable", disable)
        .doc(operation("POST", "/v1/plugins/:name/disable"));
    app.delete("/v1/plugins/:name", remove)
        .doc(operation("DELETE", "/v1/plugins/:name"));
    app.post("/v1/plugin-revocations", revoke)
        .doc(operation("POST", "/v1/plugin-revocations"));
}
