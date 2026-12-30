//! The address another service calls to have an environment built and
//! deployed again: what is published in a CMS (Contentful, Strapi, Sanity…),
//! or what changes with the time of day, shows in the site without a push.
//!
//! - `PUT /v1/apps/:id/environments/:env/hook`: gives the address, once; the
//!   one before leads nowhere any more (developers and above, audited);
//! - `DELETE /v1/apps/:id/environments/:env/hook`: takes it back;
//! - `POST /v1/hooks/:key`: that address. Whoever has it can only have this
//!   environment deployed, from the tip of its branch. What is sent with it is
//!   not read.
//!
//! Called again while a deployment runs, one more follows it, however many
//! times it was called.

use chrono::{DateTime, Utc};
use hostrix_auth::{new_token, token_hash};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::DeployHook;
use hostrix_permissions::Permission;
use paquets::vitesse::http::header::{CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING};
use paquets::vitesse::{App, BoxFuture, IntoResponse, Json, Middleware, Next, Request, Response};
use serde::Serialize;

use crate::apps::{audit, on_environment};
use crate::environments::DeployAsked;
use crate::{ApiError, state};

/// How the secret of an address starts.
const PREFIX: &str = "hxd_";

/// Puts aside what is sent to these addresses before anything looks at it:
/// each service has its own way to say what changed, and none is refused for
/// it.
pub(crate) struct Unread;

impl Middleware for Unread {
    fn handle(&'static self, mut req: Request, next: Next) -> BoxFuture<Response> {
        let path = req.path();
        if path.starts_with("/v1/hooks/") || path.starts_with("/api/v2/hooks/") {
            for header in [CONTENT_TYPE, CONTENT_LENGTH, TRANSFER_ENCODING] {
                req.headers_mut().remove(header);
            }
            req.set_body("");
        }
        next.run(req)
    }
}

/// The address that deploys an environment, but for what is secret in it.
#[derive(Debug, Serialize)]
pub(crate) struct HookView {
    since: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
}

impl From<DeployHook> for HookView {
    fn from(hook: DeployHook) -> Self {
        HookView {
            since: hook.since,
            used_at: hook.used_at,
        }
    }
}

/// An address just made.
#[derive(Serialize)]
struct Made {
    /// What is secret in it.
    token: String,
    /// Whole, when this HOSTRIX knows its own.
    url: Option<String>,
    since: DateTime<Utc>,
}

async fn hang(req: Request) -> Result<(u16, Json<Made>), ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let token = new_token(PREFIX)?;
    let state = state(&req);
    let environments = state.stores.environments();
    let hook = environments
        .hang(environment.id, token_hash(&token))
        .await?;
    let details = serde_json::json!({ "environment": environment.name });
    audit(&req, who.user.id, "environment.hook.add", &app, details).await;
    let url = state.public_url.as_ref();
    let url = url.map(|at| format!("{}/v1/hooks/{token}", at.trim_end_matches('/')));
    let since = hook.since;
    Ok((201, Json(Made { token, url, since })))
}

async fn unhang(req: Request) -> Result<Response, ApiError> {
    let (who, app, environment) = on_environment(&req, Permission::Deploy).await?;
    let environments = state(&req).stores.environments();
    environments.unhang(environment.id).await?;
    let details = serde_json::json!({ "environment": environment.name });
    audit(&req, who.user.id, "environment.hook.remove", &app, details).await;
    Ok(Response::new().status(204))
}

async fn call(req: Request) -> Result<Response, ApiError> {
    let key = req.param("key").unwrap_or_default();
    let stores = &state(&req).stores;
    let known = match key.starts_with(PREFIX) {
        true => stores.environments().called(&token_hash(key)).await?,
        false => None,
    };
    let Some(environment) = known else {
        // Without saying it back: it may be one that was taken back.
        return Err(HostrixError::not_found("deploy address", "this one").into());
    };
    let app = stores.apps().get(environment.app).await?;
    stores.installations().deployable(&app).await?;
    let entry = NewEntry::new(Actor::Webhook("hook".into()), "environment.deploy")
        .target(app.name.clone())
        .app(app.id)
        .details(serde_json::json!({ "environment": environment.name, "rebuild": true }));
    stores.audit().record(entry).await?;
    state(&req).events.publish(Event::new(
        stores.clock().as_ref(),
        Some(app.id),
        EventKind::DeployRequested {
            environment: environment.name.clone(),
            commit: None,
            rebuild: true,
            hook: true,
        },
    ));
    let asked = DeployAsked {
        environment: environment.name,
        commit: None,
        rebuild: true,
    };
    Ok((202, Json(asked)).into_response())
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    const OF: &str = "/v1/apps/:id/environments/:env/hook";
    const AT: &str = "/v1/hooks/:key";
    app.put(OF, hang).doc(crate::openapi::operation("PUT", OF));
    app.delete(OF, unhang)
        .doc(crate::openapi::operation("DELETE", OF));
    app.post(AT, call)
        .doc(crate::openapi::operation("POST", AT));
}
