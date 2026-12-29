//! The backups of the whole server: where they go, what is kept there.
//!
//! - `GET /v1/server/backups`: each place, what it holds, and the bucket
//!   chosen from the dashboard (who manages the settings);
//! - `PUT /v1/server/backups`: sends them to a bucket, tried first (an
//!   owner: whoever holds the bucket and the passphrase holds the server).
//!   hostrixd starts again with it;
//! - `DELETE /v1/server/backups`: no longer to that one (an owner);
//! - `POST /v1/server/backups`: one now, in the background (who manages the
//!   settings).
//!
//! The last three are audited.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse as _, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::services::{services, settled};
use crate::{ApiError, record};

/// The backups of the server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ServerBackups {
    /// Why where they go is not decided here.
    pub why_not: Option<String>,
    /// The bucket chosen from here.
    pub bucket: Option<Bucket>,
    /// Where they go.
    pub places: Vec<Place>,
    /// Hours between two.
    pub every_hours: u32,
    /// Whether the keys of the server go with them, sealed: without them, a
    /// new server restores nothing.
    pub sealed: bool,
    /// Whether one is being made.
    pub running: bool,
    /// Why the last one failed.
    pub last_error: Option<String>,
}

/// A place they go to, and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    /// Its name, for the policies of the applications.
    pub name: String,
    /// What it is, without a secret.
    pub at: String,
    /// How many it holds.
    pub kept: u64,
    /// When the newest was made.
    pub newest_at: Option<DateTime<Utc>>,
    /// Why it does not answer.
    pub error: Option<String>,
}

/// A bucket, without its secret key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bucket {
    /// Its address.
    pub endpoint: String,
    /// Its name.
    pub bucket: String,
    /// The folder in it.
    pub prefix: String,
    /// Its region.
    pub region: String,
    /// The id of the key.
    pub access_key_id: String,
}

/// A bucket to send them to.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBucket {
    /// Its address, the bucket in its path or not.
    pub endpoint: String,
    /// Its name.
    #[serde(default)]
    pub bucket: String,
    /// A folder in it.
    #[serde(default)]
    pub prefix: String,
    /// Its region; empty: the one its address says.
    #[serde(default)]
    pub region: String,
    /// The id of the key.
    pub access_key_id: String,
    /// The key.
    pub secret_access_key: Secret<String>,
    /// What seals the keys of the server; without it, the one there is, or a
    /// new one, answered once.
    #[serde(default)]
    pub passphrase: Option<Secret<String>>,
    /// The backups found there are those of this server.
    #[serde(default)]
    pub mine: bool,
}

/// What came of a choice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Kept {
    /// Whether hostrixd starts again with it now.
    pub restarts: bool,
    /// The passphrase made for it: said once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

async fn show(req: Request) -> Result<Json<ServerBackups>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(Json(services(&req)?.backups().await))
}

async fn choose(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOwners).await?;
    let services = services(&req)?;
    let new: NewBucket = body(&req).await?;
    settled(&req).await?;
    let (endpoint, bucket) = (new.endpoint.clone(), new.bucket.clone());
    let kept = services.send_backups(Some(new)).await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "server.backups_sent")
            .target(bucket)
            .details(serde_json::json!({ "endpoint": endpoint })),
    )
    .await;
    Ok((202, Json(kept)).into_response())
}

async fn forget(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOwners).await?;
    let services = services(&req)?;
    settled(&req).await?;
    let kept = services.send_backups(None).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "server.backups_stopped");
    record(&req, entry).await;
    Ok((202, Json(kept)).into_response())
}

async fn now(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    services(&req)?.back_up().await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "server.backup_asked");
    record(&req, entry).await;
    Ok((202, Json(serde_json::json!({}))).into_response())
}

/// Mounts the routes of the backups of the server.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    const PATH: &str = "/v1/server/backups";
    app.get(PATH, show).doc(operation("GET", PATH));
    app.put(PATH, choose).doc(operation("PUT", PATH));
    app.delete(PATH, forget).doc(operation("DELETE", PATH));
    app.post(PATH, now).doc(operation("POST", PATH));
}
