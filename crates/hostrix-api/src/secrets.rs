//! The secrets of the applications. No route ever answers a value.
//!
//! - `GET /v1/apps/:id/secrets`: their names, versions and when each was
//!   set (viewers and above: the names are in the releases already);
//! - `PUT /v1/apps/:id/secrets/:name` `{value}`: sets one, as a new version
//!   (developers and above); the next deployment uses it;
//! - `DELETE /v1/apps/:id/secrets/:name`: forgets it, every version.
//!
//! Both changes are audited, with the name and the version, never the
//! value.

use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_permissions::Permission;
use hostrix_secrets::{SecretInfo, Vault};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, find};
use crate::auth::{body, require};
use crate::{ApiError, state};

fn vault(req: &Request) -> Result<Vault, ApiError> {
    state(req).secrets.clone().ok_or_else(|| {
        HostrixError::Unavailable("this server keeps no secrets (no keyring)".into()).into()
    })
}

async fn list_secrets(req: Request) -> Result<Json<Vec<SecretInfo>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let app = find(&req).await?;
    Ok(Json(vault(&req)?.list(app.id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetSecret {
    value: Secret<String>,
}

/// A secret set.
#[derive(Serialize)]
struct SecretSet {
    name: String,
    version: i64,
}

async fn set_secret(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSecrets).await?;
    let app = find(&req).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let input: SetSecret = body(&req).await?;
    let version = vault(&req)?
        .set(app.id, &name, &input.value, Some(who.user.id))
        .await?;
    audit(
        &req,
        who.user.id,
        "secret.set",
        &app,
        serde_json::json!({ "name": name, "version": version }),
    )
    .await;
    let status = if version == 1 { 201 } else { 200 };
    Ok((status, Json(SecretSet { name, version })).into_response())
}

async fn delete_secret(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSecrets).await?;
    let app = find(&req).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    if !vault(&req)?.delete(app.id, &name).await? {
        return Err(HostrixError::not_found("secret", name).into());
    }
    audit(
        &req,
        who.user.id,
        "secret.delete",
        &app,
        serde_json::json!({ "name": name }),
    )
    .await;
    Ok(Response::new().status(204))
}

/// Adds the routes of the secrets.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/secrets", list_secrets)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/secrets"));
    app.put("/v1/apps/:id/secrets/:name", set_secret)
        .doc(crate::openapi::operation(
            "PUT",
            "/v1/apps/:id/secrets/:name",
        ));
    app.delete("/v1/apps/:id/secrets/:name", delete_secret)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/secrets/:name",
        ));
}
