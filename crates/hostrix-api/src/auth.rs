//! The routes of accounts, sessions and API tokens.
//!
//! - `POST /v1/auth/sign-in` `{email, password}` → `201` with a session token.
//! - `POST /v1/auth/sign-out` → `204`: ends the session that signs the request.
//! - `GET /v1/me` → who signs the request, and with what.
//! - `GET /v1/tokens`, `POST /v1/tokens` `{name, valid_for_days?}`, `DELETE /v1/tokens/:id`.
//!
//! Requests are signed with `Authorization: Bearer <token>` (a session or an
//! API token).

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_auth::{Credential, Principal, SignIn};
use hostrix_core::prelude::*;
use hostrix_database::models::{ApiToken, Role, User};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::{ApiError, state};

/// A user as the API shows it (never the password hash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserView {
    /// The user.
    pub id: UserId,
    /// The e-mail address.
    pub email: String,
    /// The name.
    pub name: String,
    /// What the user may do.
    pub role: Role,
    /// Since when.
    pub created_at: DateTime<Utc>,
}

impl From<&User> for UserView {
    fn from(u: &User) -> Self {
        Self {
            id: u.id,
            email: u.email.clone(),
            name: u.name.clone(),
            role: u.role,
            created_at: u.created_at,
        }
    }
}

/// An API token as the API shows it (never the token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenView {
    /// The token.
    pub id: ApiTokenId,
    /// What it is for.
    pub name: String,
    /// Its first characters.
    pub prefix: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// When it stops working.
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<&ApiToken> for TokenView {
    fn from(t: &ApiToken) -> Self {
        Self {
            id: t.id,
            name: t.name.clone(),
            prefix: t.prefix.clone(),
            created_at: t.created_at,
            last_used_at: t.last_used_at,
            expires_at: t.expires_at,
        }
    }
}

/// The token in `Authorization: Bearer …`.
fn bearer(req: &Request) -> Result<&str, ApiError> {
    req.header("authorization")
        .and_then(|h| {
            let (scheme, token) = h.trim().split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("bearer")
                .then_some(token.trim())
        })
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            ApiError(HostrixError::Unauthenticated(
                "sign the request with `Authorization: Bearer <token>`".into(),
            ))
        })
}

/// Who signs the request.
pub async fn principal(req: &Request) -> Result<Principal, ApiError> {
    let token = bearer(req)?;
    Ok(state(req).auth.authenticate(token).await?)
}

async fn body<T: serde::de::DeserializeOwned>(req: &Request) -> Result<T, ApiError> {
    req.json::<T>().await.map_err(|e| {
        ApiError(HostrixError::invalid(format!(
            "the body is not the JSON expected: {}",
            e.message()
        )))
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignInBody {
    email: String,
    password: String,
}

/// The answer to a sign-in.
#[derive(Debug, Serialize)]
struct SignedIn {
    token: String,
    session: SessionView,
    user: UserView,
}

#[derive(Debug, Serialize)]
struct SessionView {
    id: SessionId,
    expires_at: DateTime<Utc>,
}

async fn sign_in(req: Request) -> Result<Response, ApiError> {
    let input: SignInBody = body(&req).await?;
    let mut attempt = SignIn::new(input.email, input.password);
    attempt.ip = req.ip().map(|ip| ip.to_string());
    attempt.user_agent = req.header("user-agent").map(str::to_string);
    let auth = &state(&req).auth;
    let opened = auth.sign_in(attempt).await?;
    let user = auth.stores().users().get(opened.session.user).await?;
    Ok((
        201,
        Json(SignedIn {
            token: opened.token.expose().clone(),
            session: SessionView {
                id: opened.session.id,
                expires_at: opened.session.expires_at,
            },
            user: UserView::from(&user),
        }),
    )
        .into_response())
}

async fn sign_out(req: Request) -> Result<Response, ApiError> {
    let who = principal(&req).await?;
    if !matches!(who.via, Credential::Session(_)) {
        return Err(ApiError(HostrixError::invalid(
            "an API token is not signed out: revoke it with DELETE /v1/tokens/:id",
        )));
    }
    state(&req).auth.sign_out(bearer(&req)?).await?;
    Ok(Response::new().status(204))
}

/// The answer of `GET /v1/me`.
#[derive(Debug, Serialize)]
struct Me {
    user: UserView,
    via: &'static str,
}

async fn me(req: Request) -> Result<Json<Me>, ApiError> {
    let who = principal(&req).await?;
    Ok(Json(Me {
        user: UserView::from(&who.user),
        via: match who.via {
            Credential::Session(_) => "session",
            Credential::Token(_) => "token",
        },
    }))
}

async fn list_tokens(req: Request) -> Result<Json<Vec<TokenView>>, ApiError> {
    let who = principal(&req).await?;
    let tokens = state(&req).auth.tokens(who.user.id).await?;
    Ok(Json(tokens.iter().map(TokenView::from).collect()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTokenBody {
    name: String,
    valid_for_days: Option<u32>,
}

#[derive(Debug, Serialize)]
struct CreatedToken {
    token: String,
    #[serde(flatten)]
    view: TokenView,
}

async fn create_token(req: Request) -> Result<Response, ApiError> {
    let who = principal(&req).await?;
    let input: NewTokenBody = body(&req).await?;
    let valid_for = match input.valid_for_days {
        Some(0) => {
            return Err(ApiError(HostrixError::invalid(
                "valid_for_days must be at least 1",
            )));
        }
        Some(days) => Some(Duration::from_secs(u64::from(days) * 86_400)),
        None => None,
    };
    let made = state(&req)
        .auth
        .create_token(who.user.id, &input.name, valid_for)
        .await?;
    Ok((
        201,
        Json(CreatedToken {
            token: made.token.expose().clone(),
            view: TokenView::from(&made.record),
        }),
    )
        .into_response())
}

async fn revoke_token(req: Request) -> Result<Response, ApiError> {
    let who = principal(&req).await?;
    let id: ApiTokenId = req.param("id").unwrap_or_default().parse().map_err(|_| {
        ApiError(HostrixError::not_found(
            "API token",
            req.param("id").unwrap_or_default(),
        ))
    })?;
    state(&req).auth.revoke_token(who.user.id, id).await?;
    Ok(Response::new().status(204))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.post("/v1/auth/sign-in", sign_in);
    app.post("/v1/auth/sign-out", sign_out);
    app.get("/v1/me", me);
    app.get("/v1/tokens", list_tokens);
    app.post("/v1/tokens", create_token);
    app.delete("/v1/tokens/:id", revoke_token);
}
