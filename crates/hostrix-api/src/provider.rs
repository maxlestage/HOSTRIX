//! The provider people sign in with, chosen from the dashboard.
//!
//! - `GET /v1/server/sign-in`: the one there is, and the address it sends
//!   people back to;
//! - `PUT /v1/server/sign-in` `{issuer, name, client_id, client_secret?,
//!   trust_unverified_email?}`: another one, once it answered;
//! - `DELETE /v1/server/sign-in`: none.
//!
//! By an owner only: the provider says who someone is, an owner too. It counts
//! at once; the passwords go on working. Audited, without its secret.

use std::sync::Arc;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, record, state};

/// The provider, as it is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Provider {
    /// What people call it.
    pub name: String,
    /// Its issuer.
    pub issuer: String,
    /// The identifier of HOSTRIX there.
    pub client_id: String,
    /// Whether HOSTRIX has a secret there.
    pub secret: bool,
    /// Whether an address it does not say it verified counts.
    pub trust_unverified_email: bool,
}

/// The one there is, or what is missing to have one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Provided {
    /// The one there is.
    pub provider: Option<Provider>,
    /// Where it sends people back: to be declared there.
    pub callback: Option<String>,
    /// Why it is not decided here.
    pub why_not: Option<String>,
}

/// Another one, as it is typed.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProvider {
    /// Its issuer.
    pub issuer: String,
    /// What people call it.
    pub name: String,
    /// The identifier of HOSTRIX there.
    pub client_id: String,
    /// Its secret there; without it, the one kept for this identifier.
    #[serde(default)]
    pub client_secret: Option<Secret<String>>,
    /// Whether an address it does not say it verified counts.
    #[serde(default)]
    pub trust_unverified_email: bool,
}

/// What keeps the provider chosen from here.
#[async_trait]
pub trait Providers: Send + Sync {
    /// The one there is.
    fn provided(&self) -> Provided;
    /// Signs people in with `new` from now on, once it answered.
    async fn choose(&self, new: NewProvider) -> HostrixResult<Provided>;
    /// With none from now on.
    fn forget(&self) -> HostrixResult<Provided>;
}

impl std::fmt::Debug for dyn Providers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Providers")
    }
}

fn keeper(req: &Request) -> Result<Arc<dyn Providers>, ApiError> {
    state(req).providers.clone().ok_or_else(|| {
        HostrixError::Unavailable("the sign-in is not decided from here on this server".into())
            .into()
    })
}

async fn show(req: Request) -> Result<Json<Provided>, ApiError> {
    require(&req, Permission::ManageOwners).await?;
    Ok(Json(keeper(&req)?.provided()))
}

async fn choose(req: Request) -> Result<Json<Provided>, ApiError> {
    let who = require(&req, Permission::ManageOwners).await?;
    let new: NewProvider = body(&req).await?;
    let now = keeper(&req)?.choose(new).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "server.sign_in")
        .details(serde_json::json!({ "provider": now.provider }));
    record(&req, entry).await;
    Ok(Json(now))
}

async fn forget(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageOwners).await?;
    keeper(&req)?.forget()?;
    let entry = NewEntry::new(Actor::User(who.user.id), "server.sign_in")
        .details(serde_json::json!({ "provider": null }));
    record(&req, entry).await;
    Ok(Response::new().status(204))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/server/sign-in", show)
        .doc(operation("GET", "/v1/server/sign-in"));
    app.put("/v1/server/sign-in", choose)
        .doc(operation("PUT", "/v1/server/sign-in"));
    app.delete("/v1/server/sign-in", forget)
        .doc(operation("DELETE", "/v1/server/sign-in"));
}
