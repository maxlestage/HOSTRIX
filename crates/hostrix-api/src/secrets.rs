//! The secrets of the applications. No route ever answers a value.
//!
//! - `GET /v1/apps/:id/secrets`: their names, versions, when each was set
//!   and when it is given (viewers and above: the names are in the releases
//!   already);
//! - `GET /v1/apps/:id/secrets/:name`: its versions, the environments
//!   whose instances hold it, and its history;
//! - `PUT /v1/apps/:id/secrets/:name` `{value, at}`: sets it, as a new
//!   version, and decides when it is given (`build`, `run`, or both; to the
//!   instances alone unless said). The next deployment uses it;
//! - `POST /v1/apps/:id/secrets/:name/revoke` `{version}`, `{older}` or
//!   `{all}`: erases versions for good, and says what still holds them;
//! - `POST /v1/apps/:id/secrets/:name/restore` `{version}`: the value of a
//!   version kept, as a new version;
//! - `DELETE /v1/apps/:id/secrets/:name`: forgets it, every version.
//!
//! Every change is audited, with the name and the version, never the
//! value.

use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_permissions::Permission;
use hostrix_secrets::{Revoke, SecretHistory, SecretInfo, Stage, Uses, Vault};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{audit, on_app};
use crate::auth::body;
use crate::{ApiError, state};

pub(crate) fn vault(req: &Request) -> Result<Vault, ApiError> {
    state(req).secrets.clone().ok_or_else(|| {
        HostrixError::Unavailable("this server keeps no secrets (no keyring)".into()).into()
    })
}

fn name_of(req: &Request) -> String {
    req.param("name").unwrap_or_default().to_string()
}

async fn list_secrets(req: Request) -> Result<Json<Vec<SecretInfo>>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
    Ok(Json(vault(&req)?.list(app.id).await?))
}

async fn secret_history(req: Request) -> Result<Json<SecretHistory>, ApiError> {
    let (_, app) = on_app(&req, Permission::ManageSecrets).await?;
    Ok(Json(vault(&req)?.history(app.id, &name_of(&req)).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetSecret {
    value: Option<Secret<String>>,
    at: Option<Vec<Stage>>,
}

/// A secret set.
#[derive(Serialize)]
struct SecretSet {
    name: String,
    version: i64,
    at: Vec<Stage>,
}

async fn set_secret(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageSecrets).await?;
    let name = name_of(&req);
    let input: SetSecret = body(&req).await?;
    let uses = input.at.as_deref().map(Uses::of).transpose()?;
    if input.value.is_none() && uses.is_none() {
        return Err(HostrixError::invalid(
            "nothing to change: give `value` (a new version), `at` (when it is given), or both",
        )
        .into());
    }
    let vault = vault(&req)?;
    let by = Some(who.user.id);
    let mut status = 200;
    if let Some(value) = &input.value {
        let version = vault.set(app.id, &name, value, by).await?;
        if version == 1 {
            status = 201;
        }
        audit(
            &req,
            who.user.id,
            "secret.set",
            &app,
            serde_json::json!({ "name": name, "version": version }),
        )
        .await;
    }
    if let Some(uses) = uses {
        vault.set_use(app.id, &name, uses, by).await?;
        audit(
            &req,
            who.user.id,
            "secret.use",
            &app,
            serde_json::json!({ "name": name, "at": uses.stages() }),
        )
        .await;
    }
    let now = vault
        .list(app.id)
        .await?
        .into_iter()
        .find(|secret| secret.name == name)
        .ok_or_else(|| HostrixError::not_found("secret", name.clone()))?;
    let set = SecretSet {
        name,
        version: now.version,
        at: now.at,
    };
    Ok((status, Json(set)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeBody {
    version: Option<i64>,
    #[serde(default)]
    older: bool,
    #[serde(default)]
    all: bool,
}

/// What a revocation did.
#[derive(Serialize)]
struct RevokedView {
    name: String,
    versions: Vec<i64>,
    held_by: Vec<String>,
}

async fn revoke_secret(req: Request) -> Result<Json<RevokedView>, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageSecrets).await?;
    let name = name_of(&req);
    let input: RevokeBody = body(&req).await?;
    let which = match (input.version, input.older, input.all) {
        (Some(version), false, false) => Revoke::Version(version),
        (None, true, false) => Revoke::Older,
        (None, false, true) => Revoke::All,
        _ => {
            return Err(HostrixError::invalid(
                "say what to revoke, one of: `version` (that one), `older: true` (every \
                 version before the current one), `all: true` (the current one too)",
            )
            .into());
        }
    };
    let revoked = vault(&req)?
        .revoke(app.id, &name, which, Some(who.user.id))
        .await?;
    audit(
        &req,
        who.user.id,
        "secret.revoke",
        &app,
        serde_json::json!({
            "name": name,
            "versions": revoked.versions,
            "held_by": revoked.held_by,
        }),
    )
    .await;
    Ok(Json(RevokedView {
        name,
        versions: revoked.versions,
        held_by: revoked.held_by,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreBody {
    version: i64,
}

async fn restore_secret(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageSecrets).await?;
    let name = name_of(&req);
    let input: RestoreBody = body(&req).await?;
    let vault = vault(&req)?;
    let version = vault
        .restore(app.id, &name, input.version, Some(who.user.id))
        .await?;
    audit(
        &req,
        who.user.id,
        "secret.restore",
        &app,
        serde_json::json!({ "name": name, "version": version, "from": input.version }),
    )
    .await;
    let at = vault.history(app.id, &name).await?.at;
    Ok((201, Json(SecretSet { name, version, at })).into_response())
}

async fn delete_secret(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageSecrets).await?;
    let name = name_of(&req);
    if !vault(&req)?
        .delete(app.id, &name, Some(who.user.id))
        .await?
    {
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
    for (method, path) in [
        ("GET", "/v1/apps/:id/secrets/:name"),
        ("PUT", "/v1/apps/:id/secrets/:name"),
        ("DELETE", "/v1/apps/:id/secrets/:name"),
        ("POST", "/v1/apps/:id/secrets/:name/revoke"),
        ("POST", "/v1/apps/:id/secrets/:name/restore"),
    ] {
        let doc = crate::openapi::operation(method, path);
        match (method, path.rsplit('/').next()) {
            ("GET", _) => app.get(path, secret_history).doc(doc),
            ("PUT", _) => app.put(path, set_secret).doc(doc),
            ("DELETE", _) => app.delete(path, delete_secret).doc(doc),
            (_, Some("revoke")) => app.post(path, revoke_secret).doc(doc),
            _ => app.post(path, restore_secret).doc(doc),
        };
    }
}
