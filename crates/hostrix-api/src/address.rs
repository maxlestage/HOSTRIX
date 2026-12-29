//! The address of HOSTRIX itself: its dashboard, its API, its webhooks.
//!
//! - `GET /v1/server/address`: where it is, and why that is not decided here;
//! - `PUT /v1/server/address` `{name}`: at a name of its own, once that name
//!   leads here and has its certificate. hostrixd starts again with it, and
//!   stays at the address it had in its configuration too;
//! - `DELETE /v1/server/address`: back to that one only.
//!
//! - `PUT /v1/server/domain` `{name}`: the domain each application has a name
//!   under, `<application>.<name>`, once `*.<name>` leads here;
//! - `DELETE /v1/server/domain`: no longer; the names given stay.
//!
//! All for who manages the settings of the server; all but the first are audited.

use hostrix_contracts::prelude::*;
use hostrix_core::error::ErrorKind;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::stores::normalize_hostname;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse as _, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::destination::Kept;
use crate::services::{services, settled};
use crate::{ApiError, record, state};

/// Where HOSTRIX is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Address {
    /// Its address, `https://` with it.
    pub at: Option<String>,
    /// That of its configuration, where it is too when `at` was chosen here.
    pub also: Option<String>,
    /// The address of the server on the Internet, for the DNS of a name.
    pub ip: Option<String>,
    /// Why it is not decided here.
    pub why_not: Option<String>,
    /// The domain the applications have a name under.
    pub applications: Option<String>,
    /// Why that one is not decided here.
    pub applications_why_not: Option<String>,
}

/// The name wanted for it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    /// `hostrix.example.com`, or its address.
    pub name: String,
}

/// The name in what was typed, that may be a whole address.
fn name_in(typed: &str) -> HostrixResult<String> {
    let typed = typed.trim();
    let rest = typed.split_once("://").map_or(typed, |(_, rest)| rest);
    let name = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let name = normalize_hostname(name)?;
    if name.contains('.') && name.parse::<std::net::IpAddr>().is_err() {
        return Ok(name);
    }
    Err(HostrixError::InvalidInput(
        "give a whole name, like hostrix.example.com".into(),
    ))
}

async fn show(req: Request) -> Result<Json<Address>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    Ok(Json(services(&req)?.address().await))
}

async fn choose(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let services = services(&req)?;
    let name = name_in(&body::<Named>(&req).await?.name)?;
    let stores = &state(&req).stores;
    match stores.domains().by_hostname(&name).await {
        Ok(_) => {
            return Err(HostrixError::Conflict(format!(
                "an application is at {name}: remove this domain from it first, or take another name"
            ))
            .into());
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    settled(&req).await?;
    let restarts = services.move_to(Some(name.clone())).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "server.address").target(name);
    record(&req, entry).await;
    let kept = Kept {
        restarts,
        ..Kept::default()
    };
    Ok((202, Json(kept)).into_response())
}

async fn forget(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let services = services(&req)?;
    settled(&req).await?;
    let restarts = services.move_to(None).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "server.address_removed");
    record(&req, entry).await;
    let kept = Kept {
        restarts,
        ..Kept::default()
    };
    Ok((202, Json(kept)).into_response())
}

/// Has the applications under `name`, or none.
async fn under(req: &Request, name: Option<String>) -> Result<Response, ApiError> {
    let who = require(req, Permission::ManageSettings).await?;
    let services = services(req)?;
    settled(req).await?;
    let restarts = services.name_applications(name.clone()).await?;
    let actor = Actor::User(who.user.id);
    let entry = match name {
        Some(name) => NewEntry::new(actor, "server.domain").target(name),
        None => NewEntry::new(actor, "server.domain_removed"),
    };
    record(req, entry).await;
    let kept = Kept {
        restarts,
        ..Kept::default()
    };
    Ok((202, Json(kept)).into_response())
}

async fn choose_domain(req: Request) -> Result<Response, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let typed = body::<Named>(&req).await?.name;
    // The record is typed as it is at the registrar, too.
    let name = name_in(typed.trim().trim_start_matches("*."))?;
    under(&req, Some(name)).await
}

async fn forget_domain(req: Request) -> Result<Response, ApiError> {
    under(&req, None).await
}

/// Mounts the routes of the address of HOSTRIX.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    const PATH: &str = "/v1/server/address";
    app.get(PATH, show).doc(operation("GET", PATH));
    app.put(PATH, choose).doc(operation("PUT", PATH));
    app.delete(PATH, forget).doc(operation("DELETE", PATH));
    const DOMAIN: &str = "/v1/server/domain";
    app.put(DOMAIN, choose_domain).doc(operation("PUT", DOMAIN));
    app.delete(DOMAIN, forget_domain)
        .doc(operation("DELETE", DOMAIN));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::name_in;

    #[test]
    fn a_name_is_read_in_what_a_person_types() {
        for typed in [
            "hostrix.example.com",
            " HTTPS://Hostrix.Example.com/apps?x ",
            "hostrix.example.com.",
        ] {
            assert_eq!(name_in(typed).unwrap(), "hostrix.example.com", "{typed}");
        }
        for typed in ["", "hostrix", "203.0.113.5", "https://203.0.113.5", "a b.c"] {
            assert!(name_in(typed).is_err(), "{typed}");
        }
    }
}
