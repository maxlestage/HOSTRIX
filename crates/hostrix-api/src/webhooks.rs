//! The webhooks of GitHub.
//!
//! - `POST /v1/webhooks/github`: a delivery of the GitHub App. Its signature
//!   (`X-Hub-Signature-256`, the webhook secret of the configuration) is
//!   checked before anything else; its identifier (`X-GitHub-Delivery`) is
//!   noted, and the same delivery received again is not handled twice.
//!
//! Answers: `202` accepted, `200` for a `ping` or a delivery already
//! received, `401` for a wrong signature, `503` when no GitHub App is
//! configured.

use hostrix_core::prelude::*;
use hostrix_webhooks::{Delivery, MAX_BODY_BYTES};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::Serialize;

use crate::{ApiError, state};

/// The answer to a delivery.
#[derive(Debug, Serialize)]
struct Received {
    status: &'static str,
    delivery: String,
    event: String,
}

async fn github(mut req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let Some(secret) = &state.webhook_secret else {
        return Err(ApiError(HostrixError::Unavailable(
            "no GitHub App is configured on this HOSTRIX".into(),
        )));
    };
    req.set_body_limit(MAX_BODY_BYTES);
    let body = match req.bytes().await {
        Ok(body) => body,
        Err(e) => return Ok(e.into_response()),
    };
    let delivery =
        Delivery::from_github(secret.expose().as_bytes(), |name| req.header(name), &body)
            .inspect_err(|e| {
                tracing::warn!(error = %e, ip = ?crate::client_ip(&req), "GitHub delivery refused");
            })?;
    let first = state
        .stores
        .deliveries()
        .record("github", &delivery.id, &delivery.event)
        .await?;
    let answer = |code: u16, status| {
        (
            code,
            Json(Received {
                status,
                delivery: delivery.id.clone(),
                event: delivery.event.clone(),
            }),
        )
            .into_response()
    };
    if !first {
        tracing::info!(delivery = %delivery.id, event = %delivery.event, "GitHub delivery already received");
        return Ok(answer(200, "duplicate"));
    }
    tracing::info!(delivery = %delivery.id, event = %delivery.event, "GitHub delivery received");
    Ok(match delivery.event.as_str() {
        "ping" => answer(200, "pong"),
        _ => answer(202, "accepted"),
    })
}

/// Adds the routes of the webhooks.
pub fn routes(app: &mut App) {
    app.post("/v1/webhooks/github", github)
        .doc(crate::openapi::operation("POST", "/v1/webhooks/github"));
}
