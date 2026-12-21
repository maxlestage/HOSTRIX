//! The persistent volumes of the applications.
//!
//! - `GET /v1/apps/:id/volumes`: its volumes, where the running release
//!   mounts them, what they hold, and its quota (viewers and above);
//! - `DELETE /v1/apps/:id/volumes/:name`: deletes a volume and its data
//!   (admins and owners, as deleting an application), refused while the
//!   running release mounts it. Audited.

use hostrix_contracts::prelude::*;
use hostrix_permissions::Permission;
use hostrix_storage::{QuotaState, Storage};
use paquets::vitesse::{App, Json, Request, Response};
use serde::Serialize;

use crate::apps::{audit, find};
use crate::auth::require;
use crate::{ApiError, state};

fn storage(req: &Request) -> Result<Storage, ApiError> {
    state(req)
        .storage
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no volumes".into()).into())
}

#[derive(Serialize)]
struct VolumeView {
    name: String,
    /// Where the running release mounts it, if it does.
    path: Option<String>,
    bytes: u64,
    files: u64,
}

#[derive(Serialize)]
struct Volumes {
    quota: QuotaState,
    volumes: Vec<VolumeView>,
}

/// The volumes the running release of `app` mounts: name, then path.
async fn mounted(req: &Request, app: AppId) -> HostrixResult<Vec<(String, String)>> {
    let stores = &state(req).stores;
    let environment = stores.environments().production(app).await?;
    let Some(current) = environment.current_release else {
        return Ok(Vec::new());
    };
    let release = stores.releases().get(current).await?;
    Ok(hostrix_release::ReleaseConfig::parse(&release.config)
        .map(|c| c.volumes.into_iter().map(|v| (v.name, v.path)).collect())
        .unwrap_or_default())
}

async fn list_volumes(req: Request) -> Result<Json<Volumes>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let app = find(&req).await?;
    let storage = storage(&req)?;
    let mounted = mounted(&req, app.id).await?;
    let mut volumes: Vec<VolumeView> = storage
        .usage(app.id)?
        .into_iter()
        .map(|u| VolumeView {
            path: mounted
                .iter()
                .find(|(n, _)| *n == u.name)
                .map(|(_, p)| p.clone()),
            name: u.name,
            bytes: u.bytes,
            files: u.files,
        })
        .collect();
    // Mounted, but nothing written yet (or not made yet).
    for (name, path) in mounted {
        if !volumes.iter().any(|v| v.name == name) {
            volumes.push(VolumeView {
                name,
                path: Some(path),
                bytes: 0,
                files: 0,
            });
        }
    }
    volumes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(Volumes {
        quota: storage.state(app.id)?,
        volumes,
    }))
}

async fn delete_volume(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::DeleteApps).await?;
    let app = find(&req).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    if mounted(&req, app.id).await?.iter().any(|(n, _)| *n == name) {
        return Err(HostrixError::Conflict(format!(
            "the running release mounts {name}: deploy a release without it first"
        ))
        .into());
    }
    if !storage(&req)?.remove(app.id, &name)? {
        return Err(HostrixError::not_found("volume", name).into());
    }
    audit(
        &req,
        who.user.id,
        "volume.delete",
        &app,
        serde_json::json!({ "name": name }),
    )
    .await;
    Ok(Response::new().status(204))
}

/// Adds the routes of the volumes.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/volumes", list_volumes)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/volumes"));
    app.delete("/v1/apps/:id/volumes/:name", delete_volume)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/volumes/:name",
        ));
}
