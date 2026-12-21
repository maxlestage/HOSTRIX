//! The routes of accounts, sessions and API tokens.
//!
//! - `POST /v1/auth/sign-in` `{email, password}` → `201` with a session token.
//! - `POST /v1/auth/sign-out` → `204`: ends the session that signs the request.
//! - `GET /v1/me` → who signs the request, and with what.
//! - `GET /v1/tokens`, `POST /v1/tokens` `{name, valid_for_days?}`, `DELETE /v1/tokens/:id`.
//! - Two-factor authentication, from a session: `POST /v1/me/totp/setup`,
//!   `POST /v1/me/totp/enable` `{secret, code}`, `POST /v1/me/totp/disable`
//!   `{password}`, `POST /v1/me/recovery-codes` `{password}`.
//!
//! A sign-in of an account with two-factor authentication and no `code`
//! gets a `401` whose `code` is `totp_required`: ask for the code and send
//! the sign-in again with it.
//!
//! Requests are signed with `Authorization: Bearer <token>` (a session or an
//! API token).

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_auth::{Credential, Principal, SignIn, TOTP_REQUIRED};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{ApiToken, Role, User};
use paquets::vitesse::problem::Problem;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use hostrix_permissions::{Permission, check};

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
pub(crate) fn bearer(req: &Request) -> Result<&str, ApiError> {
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

/// Who signs the request, if their role has `permission`.
pub async fn require(req: &Request, permission: Permission) -> Result<Principal, ApiError> {
    let who = principal(req).await?;
    check(who.user.role, permission)?;
    Ok(who)
}

pub(crate) async fn body<T: serde::de::DeserializeOwned>(req: &Request) -> Result<T, ApiError> {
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
    code: Option<String>,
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
    let email = input.email.clone();
    let ip = crate::client_ip(&req);
    let mut attempt = SignIn::new(input.email, input.password);
    attempt.ip = ip.clone();
    attempt.user_agent = req.header("user-agent").map(str::to_string);
    if let Some(code) = input.code {
        attempt = attempt.code(code);
    }
    let auth = &state(&req).auth;
    let opened = match auth.sign_in(attempt).await {
        Ok(opened) => opened,
        Err(HostrixError::Unauthenticated(why)) if why == TOTP_REQUIRED => {
            return Ok(Problem::new(401)
                .detail(TOTP_REQUIRED)
                .extension("code", "totp_required")
                .extension("retryable", false)
                .into_response());
        }
        Err(e @ HostrixError::LimitExceeded(_)) => {
            let wait = auth
                .locked(&email, ip.as_deref())
                .map_or(60, |lock| lock.retry_after().as_secs().max(1));
            let mut res = ApiError(e).into_response();
            if let Ok(value) = wait.to_string().parse() {
                res.headers_mut().insert("retry-after", value);
            }
            return Ok(res);
        }
        Err(e) => return Err(e.into()),
    };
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
    let who = require(&req, Permission::ManageOwnTokens).await?;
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
    let who = require(&req, Permission::ManageOwnTokens).await?;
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
    let who = require(&req, Permission::ManageOwnTokens).await?;
    let id: ApiTokenId = req.param("id").unwrap_or_default().parse().map_err(|_| {
        ApiError(HostrixError::not_found(
            "API token",
            req.param("id").unwrap_or_default(),
        ))
    })?;
    state(&req).auth.revoke_token(who.user.id, id).await?;
    Ok(Response::new().status(204))
}

/// Who signs the request, with a session (not an API token).
async fn session_principal(req: &Request) -> Result<Principal, ApiError> {
    let who = principal(req).await?;
    match who.via {
        Credential::Session(_) => Ok(who),
        Credential::Token(_) => Err(ApiError(HostrixError::Permission(
            "two-factor authentication is managed from a signed-in session, not with an API token"
                .into(),
        ))),
    }
}

async fn totp_setup(req: Request) -> Result<Json<serde_json::Value>, ApiError> {
    let who = session_principal(&req).await?;
    let setup = state(&req).auth.begin_totp(who.user.id).await?;
    Ok(Json(serde_json::json!({
        "secret": setup.secret.expose(),
        "uri": setup.uri.expose(),
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnableTotpBody {
    secret: String,
    code: String,
}

async fn totp_enable(req: Request) -> Result<Json<serde_json::Value>, ApiError> {
    let who = session_principal(&req).await?;
    let input: EnableTotpBody = body(&req).await?;
    let codes = state(&req)
        .auth
        .enable_totp(who.user.id, &input.secret, &input.code)
        .await?;
    Ok(Json(serde_json::json!({ "recovery_codes": codes })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordBody {
    password: String,
}

async fn totp_disable(req: Request) -> Result<Response, ApiError> {
    let who = session_principal(&req).await?;
    let input: PasswordBody = body(&req).await?;
    state(&req)
        .auth
        .disable_totp(who.user.id, &input.password)
        .await?;
    Ok(Response::new().status(204))
}

async fn recovery_codes(req: Request) -> Result<Json<serde_json::Value>, ApiError> {
    let who = session_principal(&req).await?;
    let input: PasswordBody = body(&req).await?;
    let codes = state(&req)
        .auth
        .regenerate_recovery_codes(who.user.id, &input.password)
        .await?;
    Ok(Json(serde_json::json!({ "recovery_codes": codes })))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.post("/v1/auth/sign-in", sign_in)
        .doc(crate::openapi::operation("POST", "/v1/auth/sign-in"));
    app.post("/v1/auth/sign-out", sign_out)
        .doc(crate::openapi::operation("POST", "/v1/auth/sign-out"));
    app.get("/v1/me", me)
        .doc(crate::openapi::operation("GET", "/v1/me"));
    app.get("/v1/tokens", list_tokens)
        .doc(crate::openapi::operation("GET", "/v1/tokens"));
    app.post("/v1/tokens", create_token)
        .doc(crate::openapi::operation("POST", "/v1/tokens"));
    app.delete("/v1/tokens/:id", revoke_token)
        .doc(crate::openapi::operation("DELETE", "/v1/tokens/:id"));
    app.post("/v1/me/totp/setup", totp_setup)
        .doc(crate::openapi::operation("POST", "/v1/me/totp/setup"));
    app.post("/v1/me/totp/enable", totp_enable)
        .doc(crate::openapi::operation("POST", "/v1/me/totp/enable"));
    app.post("/v1/me/totp/disable", totp_disable)
        .doc(crate::openapi::operation("POST", "/v1/me/totp/disable"));
    app.post("/v1/me/recovery-codes", recovery_codes)
        .doc(crate::openapi::operation("POST", "/v1/me/recovery-codes"));
}
