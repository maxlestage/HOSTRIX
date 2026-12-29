//! The routes of the sign-in with a provider (OpenID Connect).
//!
//! - `POST /v1/auth/oidc/start` → `{url, ticket}`: the browser keeps the
//!   ticket, and goes to the address.
//! - The provider sends it back to the dashboard, with `state` and `code` in
//!   the address (or `error`).
//! - `POST /v1/auth/oidc/finish` `{ticket, state, authorization_code, code?,
//!   device?}` → the answer of a sign-in. When the account has two-factor
//!   authentication, a first `401` says `totp_required`: the same ticket,
//!   with the `code`, ends the sign-in.
//!
//! The ticket keeps an answer to the browser that asked for it: an address
//! sent by someone else signs nobody in.

use std::sync::Arc;

use hostrix_auth::SignIn;
use hostrix_auth::identities::ProvenIdentity;
use hostrix_contracts::prelude::*;
use hostrix_oidc::{Returned, SignOn};
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{answer, body};
use crate::{ApiError, state};

fn sign_on(req: &Request) -> Result<Arc<SignOn>, ApiError> {
    state(req).sign_on.get().ok_or_else(|| {
        ApiError(HostrixError::Unavailable(
            "no provider to sign in with: an owner chooses one in the page Users".to_owned(),
        ))
    })
}

#[derive(Debug, Serialize)]
struct StartedView {
    url: String,
    ticket: String,
}

async fn start(req: Request) -> Result<Json<StartedView>, ApiError> {
    let started = sign_on(&req)?
        .start(crate::client_ip(&req).as_deref())
        .await?;
    Ok(Json(StartedView {
        url: started.url,
        ticket: started.ticket.expose().clone(),
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishBody {
    ticket: String,
    state: Option<String>,
    authorization_code: Option<String>,
    code: Option<String>,
    device: Option<String>,
}

async fn finish(req: Request) -> Result<Response, ApiError> {
    let sign_on = sign_on(&req)?;
    let input: FinishBody = body(&req).await?;
    let returned = match (input.state, input.authorization_code) {
        (Some(state), Some(code)) => Some(Returned {
            state,
            code: Secret::new(code),
        }),
        _ => None,
    };
    let who = sign_on.finish(&input.ticket, returned.as_ref()).await?;
    let mut attempt = SignIn::new(who.email.clone().unwrap_or_default(), "");
    attempt.ip = crate::client_ip(&req);
    attempt.user_agent = req.header("user-agent").map(str::to_owned);
    attempt.code = input.code.map(Secret::new);
    attempt.device = input.device.map(Secret::new);
    let who = ProvenIdentity {
        issuer: who.issuer,
        subject: who.subject,
        email: who.email,
    };
    let opened = state(&req).auth.sign_in_as(&who, attempt).await;
    if opened.is_ok() {
        sign_on.forget(&input.ticket);
    }
    answer(&req, opened, who.email.as_deref().unwrap_or_default()).await
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.post("/v1/auth/oidc/start", start)
        .doc(crate::openapi::operation("POST", "/v1/auth/oidc/start"));
    app.post("/v1/auth/oidc/finish", finish)
        .doc(crate::openapi::operation("POST", "/v1/auth/oidc/finish"));
}
