//! The other servers this Control Plane goes on with (`hostrix_quorum`), and
//! what a server that waits answers.
//!
//! - `GET /v1/quorum`: the servers, which one leads, how far each follows;
//! - `POST /v1/quorum/servers` `{name, address}`: adds one and answers,
//!   once, what it needs to join;
//! - `DELETE /v1/quorum/servers/:server`: sends one away for good;
//! - `POST /v1/quorum/servers/:server/lead`: gives it the lead;
//! - `GET /health/leader`: `200` on the server that leads, `503` on the
//!   others, for what shares the traffic between them.
//!
//! Without `[quorum] listen`, there is none: `503`. Audited, never with the
//! keys. With one, a change is answered once a majority of the servers has
//! it.

use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_permissions::Permission;
use hostrix_quorum::kinds::Peer;
use hostrix_quorum::quorum::{Leading, Quorum, Status};
use paquets::vitesse::problem::Problem;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::openapi::operation;
use crate::{ApiError, record, state};

fn leading(req: &Request) -> Result<Arc<Leading>, ApiError> {
    let quorum = state(req).quorum.clone();
    Ok(quorum.ok_or_else(|| {
        HostrixError::Unavailable("this server is alone: [quorum] listen is not set".into())
    })?)
}

#[derive(Serialize)]
struct QuorumView {
    /// The quorum; null: this server is alone.
    quorum: Option<Status>,
}

async fn show_quorum(req: Request) -> Result<Json<QuorumView>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let quorum = state(&req).quorum.as_ref().map(|quorum| quorum.status());
    Ok(Json(QuorumView { quorum }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewServer {
    name: String,
    address: String,
}

async fn add_server(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let input: NewServer = body(&req).await?;
    let ticket = leading(&req)?
        .invite(Peer {
            name: input.name.clone(),
            address: input.address.clone(),
        })
        .await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "quorum.add")
        .target(input.name)
        .details(serde_json::json!({ "address": input.address }));
    record(&req, entry).await;
    Ok((201, Json(ticket)).into_response())
}

fn server(req: &Request) -> String {
    req.param("server").unwrap_or_default().to_owned()
}

async fn remove_server(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = server(&req);
    leading(&req)?.dismiss(&name).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "quorum.remove").target(name);
    record(&req, entry).await;
    Ok(Response::new().status(204))
}

/// Time for the answer to leave before this server stops leading.
const PARTING: Duration = Duration::from_millis(500);

async fn give_the_lead(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = server(&req);
    let quorum = leading(&req)?;
    quorum.may_lead(&name)?;
    let entry = NewEntry::new(Actor::User(who.user.id), "quorum.lead").target(name.clone());
    record(&req, entry).await;
    tokio::spawn(async move {
        tokio::time::sleep(PARTING).await;
        if let Err(error) = quorum.give_place(&name).await {
            tracing::warn!(%error, %name, "the lead was not given");
        }
    });
    Ok(Response::new().status(202))
}

/// A change is answered once a majority of the servers has it.
pub(crate) struct Kept;

impl paquets::vitesse::Middleware for Kept {
    fn handle(
        &'static self,
        req: Request,
        next: paquets::vitesse::Next,
    ) -> paquets::vitesse::BoxFuture<Response> {
        let quorum = state(&req).quorum.clone();
        let Some(quorum) = quorum.filter(|_| req.method().as_str() != "GET") else {
            return next.run(req);
        };
        Box::pin(async move {
            let res = next.run(req).await;
            if !res.status_code().is_success() {
                return res;
            }
            match quorum.keep().await {
                Ok(()) => res,
                Err(error) => {
                    tracing::error!(%error, "a change was made here, and not kept by the others");
                    Problem::new(503)
                        .detail(
                            "this was done here, but most of the other servers do not have it: \
                             it is undone if another one takes over. See what is there before \
                             asking again",
                        )
                        .extension("code", "not_kept")
                        .into_response()
                }
            }
        })
    }
}

async fn leads(_: Request) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "leader" }))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/health/leader", leads)
        .doc(operation("GET", "/health/leader"));
    app.get("/v1/quorum", show_quorum)
        .doc(operation("GET", "/v1/quorum"));
    app.post("/v1/quorum/servers", add_server)
        .doc(operation("POST", "/v1/quorum/servers"));
    app.delete("/v1/quorum/servers/:server", remove_server)
        .doc(operation("DELETE", "/v1/quorum/servers/:server"));
    app.post("/v1/quorum/servers/:server/lead", give_the_lead)
        .doc(operation("POST", "/v1/quorum/servers/:server/lead"));
}

async fn standing_by(_: Request) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "standby" }))
}

async fn elsewhere(req: Request) -> Response {
    let detail = match req.state::<Quorum>().leader() {
        Some(leader) => format!("this server waits: {} leads", leader.name),
        None => "this server waits, and none leads for now".to_owned(),
    };
    let mut res = Problem::new(503)
        .detail(detail)
        .extension("code", "standby")
        .into_response();
    if let Ok(soon) = "5".parse() {
        res.headers_mut().insert("retry-after", soon);
    }
    res
}

/// What a server that waits answers: that it is well, and that another
/// leads.
pub fn standby(quorum: Quorum) -> App {
    let mut app = App::new();
    app.state(quorum);
    app.get("/health", standing_by);
    app.fallback(elsewhere);
    app
}
