//! The accounts that read private images, one for each registry.
//!
//! - `GET /v1/registries`: the registries one is kept for, and who it is.
//! - `PUT /v1/registries` `{image, user, token}`: keeps the account that reads
//!   this image, once it did, for all those of its registry.
//! - `DELETE /v1/registries/:registry`: forgets it.

use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, record, state};

/// Where the accounts are kept, and what tries them.
#[async_trait::async_trait]
pub trait Accounts: std::fmt::Debug + Send + Sync {
    /// The registries one is kept for, by name, and who it is.
    fn known(&self) -> Vec<(String, String)>;
    /// Keeps the account `user` for the registry of `image`, that it reads:
    /// the registry, and whether there was one for it.
    async fn keep(
        &self,
        image: &str,
        user: &str,
        token: &Secret<String>,
    ) -> HostrixResult<(String, bool)>;
    /// Whether the registry of `image` has it, for the account kept there
    /// (`given`) or for anybody.
    async fn look(&self, image: &str, given: bool) -> HostrixResult<()>;
    /// Forgets that of `registry`; whether there was one.
    fn forget(&self, registry: &str) -> HostrixResult<bool>;
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountBody {
    image: String,
    user: String,
    token: Secret<String>,
}

#[derive(Debug, Serialize)]
struct RegistryView {
    registry: String,
    user: String,
}

fn accounts(req: &Request) -> HostrixResult<&'static dyn Accounts> {
    let none = || HostrixError::Unavailable("no container engine on this server".into());
    state(req).registries.as_deref().ok_or_else(none)
}

fn views(accounts: &dyn Accounts) -> Json<Vec<RegistryView>> {
    let of = |(registry, user)| RegistryView { registry, user };
    Json(accounts.known().into_iter().map(of).collect())
}

async fn list(req: Request) -> Result<Json<Vec<RegistryView>>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(views(accounts(&req)?))
}

async fn keep(req: Request) -> Result<Json<Vec<RegistryView>>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: AccountBody = body(&req).await?;
    let image = input.image.trim();
    let accounts = accounts(&req)?;
    let (registry, replaced) = accounts.keep(image, &input.user, &input.token).await?;
    let said = serde_json::json!({
        "image": image, "user": input.user.trim(), "replaced": replaced,
    });
    let entry = NewEntry::new(Actor::User(who.user.id), "registry.account").target(registry);
    record(&req, entry.details(said)).await;
    Ok(views(accounts))
}

async fn forget(req: Request) -> Result<Json<Vec<RegistryView>>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let registry = req.param("registry").unwrap_or_default().to_owned();
    let accounts = accounts(&req)?;
    if !accounts.forget(&registry)? {
        return Err(HostrixError::not_found("account for", &registry).into());
    }
    let entry = NewEntry::new(Actor::User(who.user.id), "registry.account.forget");
    record(&req, entry.target(registry)).await;
    Ok(views(accounts))
}

/// Adds the routes of the registries.
pub fn routes(app: &mut App) {
    app.get("/v1/registries", list)
        .doc(crate::openapi::operation("GET", "/v1/registries"));
    app.put("/v1/registries", keep)
        .doc(crate::openapi::operation("PUT", "/v1/registries"));
    app.delete("/v1/registries/:registry", forget)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/registries/:registry",
        ));
}
