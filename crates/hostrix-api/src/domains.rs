//! The domains of the applications.
//!
//! - `GET /v1/apps/:id/domains`: its domains, with their verification and
//!   certificate (viewers and above);
//! - `POST /v1/apps/:id/domains` `{hostname}`: adds a custom domain to its
//!   production and checks its DNS at once (developers and above); a
//!   domain not pointing here yet is kept, and the answer says what record
//!   to set;
//! - `POST /v1/apps/:id/domains/:hostname/verify`: checks its DNS again;
//! - `DELETE /v1/apps/:id/domains/:hostname`: removes it, and its route.
//!
//! Each change is audited and published as `domain_changed`: the routes
//! follow, and a verified domain gets its certificate.

use hostrix_contracts::events::{Event, EventKind};
use hostrix_contracts::prelude::*;
use hostrix_domains::{Domains, Verification};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{DomainView, audit, find};
use crate::auth::{body, require};
use crate::{ApiError, state};

pub(crate) fn domains(req: &Request) -> Result<Domains, ApiError> {
    state(req)
        .domains
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server manages no domains".into()).into())
}

#[derive(Serialize)]
struct Checked {
    domain: DomainView,
    verification: Option<Verification>,
}

fn changed(req: &Request, app: AppId, domain: &str, verified: bool) {
    let state = state(req);
    state.events.publish(Event::new(
        state.stores.clock().as_ref(),
        Some(app),
        EventKind::DomainChanged {
            domain: domain.to_owned(),
            verified,
        },
    ));
}

async fn list_domains(req: Request) -> Result<Json<Vec<DomainView>>, ApiError> {
    require(&req, Permission::ViewApps).await?;
    let app = find(&req).await?;
    let found = state(&req).stores.domains().of_app(app.id).await?;
    Ok(Json(found.iter().map(DomainView::from).collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewDomain {
    hostname: String,
    /// The environment it serves; production when not said.
    #[serde(default)]
    environment: Option<String>,
}

async fn add_domain(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageDomains).await?;
    let app = find(&req).await?;
    let input: NewDomain = body(&req).await?;
    let environment = input.environment.as_deref().unwrap_or("production");
    let (domain, verification) = domains(&req)?
        .add_to(app.id, environment, &input.hostname)
        .await?;
    changed(&req, app.id, &domain.hostname, domain.verified);
    audit(
        &req,
        who.user.id,
        "domain.add",
        &app,
        serde_json::json!({ "hostname": domain.hostname, "verified": domain.verified }),
    )
    .await;
    Ok((
        201,
        Json(Checked {
            domain: DomainView::from(&domain),
            verification,
        }),
    )
        .into_response())
}

async fn verify_domain(req: Request) -> Result<Json<Checked>, ApiError> {
    let who = require(&req, Permission::ManageDomains).await?;
    let app = find(&req).await?;
    let hostname = req.param("hostname").unwrap_or_default().to_string();
    let (domain, verification) = domains(&req)?.verify(app.id, &hostname).await?;
    changed(&req, app.id, &domain.hostname, domain.verified);
    audit(
        &req,
        who.user.id,
        "domain.verify",
        &app,
        serde_json::json!({ "hostname": domain.hostname, "verified": domain.verified }),
    )
    .await;
    Ok(Json(Checked {
        domain: DomainView::from(&domain),
        verification: Some(verification),
    }))
}

async fn remove_domain(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageDomains).await?;
    let app = find(&req).await?;
    let hostname = req.param("hostname").unwrap_or_default().to_string();
    let domain = domains(&req)?.remove(app.id, &hostname).await?;
    changed(&req, app.id, &domain.hostname, false);
    audit(
        &req,
        who.user.id,
        "domain.remove",
        &app,
        serde_json::json!({ "hostname": domain.hostname }),
    )
    .await;
    Ok(Response::new().status(204))
}

/// Adds the routes of the domains.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/domains", list_domains)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/domains"));
    app.post("/v1/apps/:id/domains", add_domain)
        .doc(crate::openapi::operation("POST", "/v1/apps/:id/domains"));
    app.post("/v1/apps/:id/domains/:hostname/verify", verify_domain)
        .doc(crate::openapi::operation(
            "POST",
            "/v1/apps/:id/domains/:hostname/verify",
        ));
    app.delete("/v1/apps/:id/domains/:hostname", remove_domain)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/domains/:hostname",
        ));
}
