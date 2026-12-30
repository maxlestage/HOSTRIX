//! The persistent volumes of the applications.
//!
//! - `GET /v1/apps/:id/volumes`: its volumes, where the running release
//!   mounts them, what they hold, and its quota (viewers and above);
//! - `DELETE /v1/apps/:id/volumes/:name`: deletes a volume and its data
//!   (admins and owners, as deleting an application), refused while the
//!   running release of an environment mounts it. Audited.
//! - `POST /v1/apps/:id/volumes/:name/link`: the address of all it holds, in
//!   one file, for an hour (`downloads.rs`; who reads the secrets). Audited.
//! - `GET /v1/volumes/deleted`: what the applications deleted had in theirs,
//!   set aside for a while (admins and owners of the installation, for all
//!   of these);
//! - `POST /v1/volumes/deleted/:id/give` `{app}`: gives them to another,
//!   whose own are set aside in their place. Audited.
//! - `DELETE /v1/volumes/deleted/:id`: deletes them, for good. Audited.

use hostrix_contracts::prelude::*;
use hostrix_permissions::Permission;
use hostrix_storage::{QuotaState, Storage};
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use hostrix_contracts::events::{Event, EventKind};
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_storage::Deleted;

use crate::apps::{audit, on_app};
use crate::auth::{body, require};
use crate::downloads::{self, Held};
use crate::{ApiError, record, state};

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

/// The volumes the running releases of `app` mount, in all its environments:
/// name, then path.
async fn mounted(req: &Request, app: AppId) -> HostrixResult<Vec<(String, String)>> {
    let stores = &state(req).stores;
    let mut all = Vec::new();
    for environment in stores.environments().of_app(app).await? {
        let Some(current) = environment.current_release else {
            continue;
        };
        let release = stores.releases().get(current).await?;
        if let Ok(config) = hostrix_release::ReleaseConfig::parse(&release.config) {
            all.extend(config.volumes.into_iter().map(|v| (v.name, v.path)));
        }
    }
    Ok(all)
}

async fn list_volumes(req: Request) -> Result<Json<Volumes>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewApps).await?;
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
    let (who, app) = on_app(&req, Permission::DeleteApps).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    if mounted(&req, app.id).await?.iter().any(|(n, _)| *n == name) {
        return Err(HostrixError::Conflict(format!(
            "a running release mounts {name}: deploy one without it first"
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

async fn give_volume(req: Request) -> Result<Response, ApiError> {
    let (who, app) = on_app(&req, Permission::ManageSecrets).await?;
    let name = req.param("name").unwrap_or_default().to_string();
    let homes = state(&req).stores.nodes().volume_homes(app.id).await?;
    if let Some(home) = homes.iter().find(|home| home.volume == name) {
        return Err(HostrixError::Conflict(format!(
            "{name} is on the node {}: only what is on this server is given",
            home.node
        ))
        .into());
    }
    let (id, volume) = (app.id, name.clone());
    let unread = on_disk(&req, move |storage| {
        if !storage.names(id).contains(&volume) {
            return Err(HostrixError::not_found("volume", volume));
        }
        storage.unreadable_in(id, &volume)
    })
    .await?;
    // Said before: a file cut in the middle says nothing.
    if let Some(first) = unread.first() {
        return Err(HostrixError::Conflict(format!(
            "HOSTRIX may not read all of {name} ({} in all): {first}",
            unread.len()
        ))
        .into());
    }
    let details = serde_json::json!({ "name": name });
    audit(&req, who.user.id, "volume.take", &app, details).await;
    let file = format!("{}-{name}.tar.gz", app.name);
    downloads::give(&req, Held::Volume(app.id, name), file)
}

/// Does `work` with the files, away from the requests.
async fn on_disk<T: Send + 'static>(
    req: &Request,
    work: impl FnOnce(Storage) -> HostrixResult<T> + Send + 'static,
) -> Result<T, ApiError> {
    let storage = storage(req)?;
    let done = tokio::task::spawn_blocking(move || work(storage)).await;
    Ok(done.map_err(|e| HostrixError::other(e.to_string()))??)
}

async fn list_deleted(req: Request) -> Result<Json<Vec<Deleted>>, ApiError> {
    require(&req, Permission::DeleteApps).await?;
    Ok(Json(on_disk(&req, |storage| storage.deleted()).await?))
}

/// The one of the address.
async fn asked(req: &Request) -> Result<Deleted, ApiError> {
    let id = req.param("id").unwrap_or_default().to_owned();
    let all = on_disk(req, |storage| storage.deleted()).await?;
    let one = all.into_iter().find(|one| one.id == id);
    Ok(one.ok_or_else(|| HostrixError::not_found("volumes set aside", id))?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GiveBody {
    /// The application, by its name.
    app: String,
}

async fn give_deleted(req: Request) -> Result<Json<Vec<Deleted>>, ApiError> {
    let who = require(&req, Permission::DeleteApps).await?;
    let input: GiveBody = body(&req).await?;
    let one = asked(&req).await?;
    let state = state(&req);
    let app = state.stores.apps().by_name(input.app.trim()).await?;
    let homes = state.stores.nodes().volume_homes(app.id).await?;
    if let Some(home) = homes.first() {
        return Err(HostrixError::Conflict(format!(
            "the volumes of {} are on the node {}: only those of this server are given",
            app.name, home.node
        ))
        .into());
    }
    let (id, to, name) = (one.id.clone(), app.id, app.name.clone());
    let now = state.stores.clock().now();
    let given = on_disk(&req, move |storage| {
        let until = Some(storage.until(now));
        storage.give(&id, (to, &name), now, until)
    })
    .await?;
    // What runs still has the folders it started with.
    for environment in state.stores.environments().of_app(app.id).await? {
        if environment.current_release.is_some() {
            state.events.publish(Event::new(
                state.stores.clock().as_ref(),
                Some(app.id),
                EventKind::RestartRequested {
                    environment: environment.name,
                },
            ));
        }
    }
    let details = serde_json::json!({ "from": one.name, "volumes": given });
    audit(&req, who.user.id, "volume.give", &app, details).await;
    Ok(Json(on_disk(&req, |storage| storage.deleted()).await?))
}

async fn delete_deleted(req: Request) -> Result<Json<Vec<Deleted>>, ApiError> {
    let who = require(&req, Permission::DeleteApps).await?;
    let one = asked(&req).await?;
    let id = one.id;
    on_disk(&req, move |storage| storage.delete_aside(&id)).await?;
    let names: Vec<String> = one.volumes.into_iter().map(|v| v.name).collect();
    let entry = NewEntry::new(Actor::User(who.user.id), "volume.delete")
        .target(one.app.to_string())
        .details(serde_json::json!({ "app": one.name, "volumes": names }));
    record(&req, entry).await;
    Ok(Json(on_disk(&req, |storage| storage.deleted()).await?))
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
    app.post("/v1/apps/:id/volumes/:name/link", give_volume)
        .doc(crate::openapi::operation(
            "POST",
            "/v1/apps/:id/volumes/:name/link",
        ));
    app.get("/v1/volumes/deleted", list_deleted)
        .doc(crate::openapi::operation("GET", "/v1/volumes/deleted"));
    app.post("/v1/volumes/deleted/:id/give", give_deleted)
        .doc(crate::openapi::operation(
            "POST",
            "/v1/volumes/deleted/:id/give",
        ));
    app.delete("/v1/volumes/deleted/:id", delete_deleted)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/volumes/deleted/:id",
        ));
}
