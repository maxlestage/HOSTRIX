//! What this server gives beside the applications: databases, buckets.
//!
//! - `GET /v1/server/services`: each, whether it is on, what it has, why it
//!   cannot be turned on;
//! - `PUT /v1/server/services/:service` `{enabled, memory_mib?, disk_mib?}`:
//!   turns it on or off, and says what it has. hostrixd starts again with it:
//!   not while something is deployed, nor off while something is kept there.
//!
//! Both for who manages the settings of the server. Audited.

use async_trait::async_trait;
use hostrix_contracts::cloud::{Filter, ResourceKind, ResourceStore as _};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse as _, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::address::Address;
use crate::auth::{body, require};
use crate::destination::{Kept, NewBucket, ServerBackups};
use crate::{ApiError, record, state};

/// A service of this server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Service {
    /// `databases`, `objects`, `cluster`: the section of the configuration;
    /// `vulnerabilities`: whether they are looked up; or `previews`: whether
    /// each pull request has its own.
    pub name: &'static str,
    /// Whether it is on.
    pub enabled: bool,
    /// Why it cannot be turned on, or decided here.
    pub why_not: Option<String>,
    /// What it has.
    pub room: Option<Room>,
}

/// What a service has, and what there is, in MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Room {
    /// Its memory; what is proposed, while it is off.
    pub memory_mib: u64,
    /// Its disk.
    pub disk_mib: u64,
    /// The memory of the server.
    pub server_memory_mib: u64,
    /// What is free on its disk.
    pub free_disk_mib: u64,
}

/// What is wanted of a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    /// Whether it is on.
    pub enabled: bool,
    /// Its memory, in MiB; as it is without it.
    #[serde(default)]
    pub memory_mib: Option<u64>,
    /// Its disk, in MiB.
    #[serde(default)]
    pub disk_mib: Option<u64>,
}

/// What decides of the services of a server.
#[async_trait]
pub trait Services: Send + Sync {
    /// Each of them.
    async fn all(&self) -> Vec<Service>;
    /// Keeps what is wanted of the one called so. `true`: hostrixd starts
    /// again with it at once; `false`: at its next start.
    async fn choose(&self, name: &str, wanted: Wanted) -> HostrixResult<bool>;
    /// The backups of the server, each place asked what it holds.
    async fn backups(&self) -> ServerBackups;
    /// Sends them to a bucket, once it is known to work; `None`: no longer.
    async fn send_backups(&self, to: Option<NewBucket>) -> HostrixResult<Kept>;
    /// Where HOSTRIX itself is.
    async fn address(&self) -> Address;
    /// Puts it at a name that leads here; `None`: back to the address of its
    /// configuration. `true`: hostrixd starts again with it at once.
    async fn move_to(&self, name: Option<String>) -> HostrixResult<bool>;
    /// Gives each application a name under this domain, that leads here with
    /// all its sub-domains; `None`: back to the one of its configuration.
    /// `true`: hostrixd starts again with it at once.
    async fn name_applications(&self, domain: Option<String>) -> HostrixResult<bool>;
    /// Makes one now, in the background.
    async fn back_up(&self) -> HostrixResult<()>;
}

impl std::fmt::Debug for dyn Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Services")
    }
}

pub(crate) fn services(req: &Request) -> Result<std::sync::Arc<dyn Services>, ApiError> {
    Ok(state(req).services.clone().ok_or_else(|| {
        HostrixError::Unavailable("this server does not decide of its services".into())
    })?)
}

/// Refused while something is deployed: hostrixd is about to start again.
pub(crate) async fn settled(req: &Request) -> Result<(), ApiError> {
    if state(req)
        .stores
        .deployments()
        .unfinished()
        .await?
        .is_empty()
    {
        return Ok(());
    }
    Err(HostrixError::Conflict(
        "HOSTRIX starts again for it, and something is being deployed: once it is over".into(),
    )
    .into())
}

async fn list(req: Request) -> Result<Json<Vec<Service>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(Json(services(&req)?.all().await))
}

#[derive(Serialize)]
struct Chosen {
    /// Whether hostrixd starts again with it now.
    restarts: bool,
}

async fn choose(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let services = services(&req)?;
    let name = req.param("service").unwrap_or_default().to_owned();
    let wanted: Wanted = body(&req).await?;
    let now = services.all().await;
    let service = now
        .iter()
        .find(|one| one.name == name)
        .ok_or_else(|| HostrixError::not_found("service", &name))?;
    let stores = &state(&req).stores;
    if service.enabled && !wanted.enabled {
        let count = async |kind| {
            let all = stores.resources().list(&Filter::kind(kind)).await?;
            Ok::<_, HostrixError>(all.len())
        };
        let kept = match service.name {
            "databases" => count(ResourceKind::Database).await?,
            "objects" => count(ResourceKind::Bucket).await?,
            "cluster" => {
                let nodes = stores.nodes().list().await?;
                nodes.iter().filter(|node| node.state != "revoked").count()
            }
            _ => 0,
        };
        if kept > 0 {
            return Err(HostrixError::Conflict(format!(
                "{kept} of them are on this server: delete them before turning it off"
            ))
            .into());
        }
    }
    settled(&req).await?;
    let restarts = services.choose(&name, wanted).await?;
    record(
        &req,
        NewEntry::new(Actor::User(who.user.id), "server.service")
            .target(name)
            .details(serde_json::json!({
                "enabled": wanted.enabled,
                "memory_mib": wanted.memory_mib,
                "disk_mib": wanted.disk_mib,
            })),
    )
    .await;
    Ok((202, Json(Chosen { restarts })).into_response())
}

/// Mounts the routes of the services.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/server/services", list)
        .doc(operation("GET", "/v1/server/services"));
    app.put("/v1/server/services/:service", choose)
        .doc(operation("PUT", "/v1/server/services/:service"));
}
