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
use hostrix_database::models::Domain;
use hostrix_domains::{Domains, Verification};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::apps::{DomainView, at_environment, audit, caller_and_app, seen_app};
use crate::auth::body;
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
    let (caller, app) = seen_app(&req).await?;
    let domains = state(&req).stores.domains();
    let found = domains.of_app(app.id).await?;
    let forwards = domains.forwards(app.id).await?;
    Ok(Json(
        found
            .iter()
            .filter(|d| {
                let place = Place::environment(app.id, d.environment);
                caller.access.allows(Permission::ViewApps, &place)
            })
            .map(|domain| DomainView::new(domain, &forwards))
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewDomain {
    hostname: String,
    /// The environment it serves; production when not said.
    #[serde(default)]
    environment: Option<String>,
    /// The domain its visitors are sent to, when it only leads there.
    #[serde(default)]
    forward_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Forward {
    /// The domain the visitors are sent to.
    to: String,
}

/// `domain` as it is answered.
async fn shown(req: &Request, domain: &Domain) -> Result<DomainView, ApiError> {
    let forwards = state(req).stores.domains().forwards(domain.app).await?;
    Ok(DomainView::new(domain, &forwards))
}

async fn add_domain(req: Request) -> Result<Response, ApiError> {
    let (caller, app) = caller_and_app(&req, Permission::ManageDomains).await?;
    let input: NewDomain = body(&req).await?;
    let environment = input.environment.as_deref().unwrap_or("production");
    at_environment(&req, &caller, &app, environment, Permission::ManageDomains).await?;
    let who = caller.who;
    let (domain, verification) = domains(&req)?
        .add_to(app.id, environment, &input.hostname)
        .await?;
    if let Some(to) = &input.forward_to {
        let store = state(&req).stores.domains();
        if let Err(error) = store.forward(&domain, Some(to)).await {
            // All of it, or nothing.
            store.remove(domain.id).await?;
            return Err(error.into());
        }
    }
    changed(&req, app.id, &domain.hostname, domain.verified);
    audit(
        &req,
        who.user.id,
        "domain.add",
        &app,
        serde_json::json!({ "hostname": domain.hostname, "verified": domain.verified, "forward_to": input.forward_to }),
    )
    .await;
    Ok((
        201,
        Json(Checked {
            domain: shown(&req, &domain).await?,
            verification,
        }),
    )
        .into_response())
}

/// Who signs the request, its application and the domain of its path
/// (`:hostname`), if they manage the domains of the environment it serves.
async fn on_domain(
    req: &Request,
) -> Result<
    (
        hostrix_auth::Principal,
        hostrix_database::models::App,
        String,
    ),
    ApiError,
> {
    let (caller, app) = caller_and_app(req, Permission::ManageDomains).await?;
    let hostname = req.param("hostname").unwrap_or_default().to_string();
    let serves = state(req)
        .stores
        .domains()
        .of_app(app.id)
        .await?
        .into_iter()
        .find(|d| d.hostname.eq_ignore_ascii_case(hostname.trim()))
        .map(|d| d.environment);
    let place = match serves {
        Some(environment) => Place::environment(app.id, environment),
        None => Place::app(app.id),
    };
    caller.access.check(Permission::ManageDomains, &place)?;
    Ok((caller.who, app, hostname))
}

async fn verify_domain(req: Request) -> Result<Json<Checked>, ApiError> {
    let (who, app, hostname) = on_domain(&req).await?;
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
        domain: shown(&req, &domain).await?,
        verification: Some(verification),
    }))
}

async fn remove_domain(req: Request) -> Result<Response, ApiError> {
    let (who, app, hostname) = on_domain(&req).await?;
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

/// Has a domain send its visitors where the body says, or show the site
/// itself.
async fn sent(req: &Request, away: bool) -> Result<Domain, ApiError> {
    let (who, app, hostname) = on_domain(req).await?;
    let to = match away {
        true => Some(body::<Forward>(req).await?.to),
        false => None,
    };
    let store = state(req).stores.domains();
    let domain = store.by_hostname(&hostname).await?;
    if domain.app != app.id {
        return Err(HostrixError::not_found("domain", hostname).into());
    }
    if let Some(to) = to.as_ref().filter(|_| domain.verified) {
        let all = store.of_app(app.id).await?;
        let there = all
            .iter()
            .find(|one| one.hostname.eq_ignore_ascii_case(to.trim()));
        if there.is_some_and(|there| !there.verified) {
            // Its visitors would arrive nowhere.
            let why = format!("`{}` is not verified yet: verify it first", to.trim());
            return Err(HostrixError::Conflict(why).into());
        }
    }
    store.forward(&domain, to.as_deref()).await?;
    changed(req, app.id, &domain.hostname, domain.verified);
    let details = serde_json::json!({ "hostname": domain.hostname, "to": to });
    audit(req, who.user.id, "domain.forward", &app, details).await;
    Ok(domain)
}

async fn forward_domain(req: Request) -> Result<Json<DomainView>, ApiError> {
    let domain = sent(&req, true).await?;
    Ok(Json(shown(&req, &domain).await?))
}

async fn unforward_domain(req: Request) -> Result<Response, ApiError> {
    sent(&req, false).await?;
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
    const FORWARD: &str = "/v1/apps/:id/domains/:hostname/forward";
    app.put(FORWARD, forward_domain)
        .doc(crate::openapi::operation("PUT", FORWARD));
    app.delete(FORWARD, unforward_domain)
        .doc(crate::openapi::operation("DELETE", FORWARD));
    app.delete("/v1/apps/:id/domains/:hostname", remove_domain)
        .doc(crate::openapi::operation(
            "DELETE",
            "/v1/apps/:id/domains/:hostname",
        ));
}
