//! The first account, made in a browser with the link `hostrixd
//! --setup-link` gives.
//!
//! - `POST /v1/setup/look` `{token}`: until when the link works;
//! - `POST /v1/setup` `{token, email, name, password}`: makes the owner, and
//!   opens their session, as a sign-in.
//!
//! The token comes in the fragment of the address (`#setup=…`), that a
//! browser does not send: neither the proxy nor a log sees it. Without a
//! link, or once there is an account, both answer 404.

use chrono::{DateTime, Utc};
use hostrix_auth::SignIn;
use hostrix_auth::setup::FirstAccount;
use hostrix_contracts::prelude::*;
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::body;
use crate::{ApiError, state};

fn link(req: &Request) -> Result<std::sync::Arc<FirstAccount>, ApiError> {
    state(req).first_account.clone().ok_or_else(|| {
        HostrixError::not_found("link", "for the first account: not on this server").into()
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LookBody {
    token: String,
}

#[derive(Debug, Serialize)]
struct Look {
    expires_at: DateTime<Utc>,
}

async fn look(req: Request) -> Result<Json<Look>, ApiError> {
    let input: LookBody = body(&req).await?;
    let auth = &state(&req).auth;
    let expires_at = auth.first_account(&*link(&req)?, &input.token).await?;
    Ok(Json(Look { expires_at }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupBody {
    token: String,
    email: String,
    name: String,
    password: String,
}

async fn setup(req: Request) -> Result<Response, ApiError> {
    let input: SetupBody = body(&req).await?;
    let auth = &state(&req).auth;
    let link = link(&req)?;
    let made = auth.make_first_account(
        &link,
        &input.token,
        &input.email,
        &input.name,
        &input.password,
    );
    let user = made.await?;
    let mut attempt = SignIn::new(user.email.clone(), input.password);
    attempt.ip = crate::client_ip(&req);
    attempt.user_agent = req.header("user-agent").map(str::to_string);
    let opened = auth.sign_in(attempt).await;
    crate::auth::answer(&req, opened, &user.email).await
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.post("/v1/setup/look", look)
        .doc(operation("POST", "/v1/setup/look"));
    app.post("/v1/setup", setup)
        .doc(operation("POST", "/v1/setup"));
}
