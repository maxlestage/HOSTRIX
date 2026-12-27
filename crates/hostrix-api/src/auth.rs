//! The routes of accounts, sessions and API tokens.
//!
//! - `POST /v1/auth/sign-in` `{email, password}` → `201` with a session token.
//! - `POST /v1/auth/sign-out` → `204`: ends the session that signs the request.
//! - `GET /v1/me` → who signs the request, and with what.
//! - `GET /v1/tokens`, `POST /v1/tokens` `{name, valid_for_days?, role?, on?}`,
//!   `DELETE /v1/tokens/:id`.
//! - Two-factor authentication, from a session: `POST /v1/me/totp/setup`,
//!   `POST /v1/me/totp/enable` `{password, secret, code}`,
//!   `POST /v1/me/totp/disable` `{password, code}`,
//!   `POST /v1/me/recovery-codes` `{password, code}`.
//! - `POST /v1/me/password` `{password, code?, new}`, from a session.
//! - Where one is signed in, from a session: `GET /v1/me/sessions`,
//!   `DELETE /v1/me/sessions/:id`, `POST /v1/me/sessions/end-others`,
//!   `GET /v1/me/devices`, `DELETE /v1/me/devices/:id`.
//!
//! A sign-in of an account with two-factor authentication and no `code`
//! gets a `401` whose `code` is `totp_required`: ask for the code and send
//! the sign-in again with it. So does what protects the account.
//!
//! With a provider ([`crate::oidc`]): `POST /v1/auth/oidc/start`, then
//! `POST /v1/auth/oidc/finish`, which answers as a sign-in does.
//!
//! A sign-in from a device HOSTRIX does not know answers a `device_token`:
//! the device keeps it and sends it (`device`) at its next sign-ins, to be
//! recognised. It signs nobody in.
//!
//! Requests are signed with `Authorization: Bearer <token>` (a session or an
//! API token).

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_auth::services::Limits;
use hostrix_auth::{Credential, NewSession, OpenSession, Principal, Proof, SignIn};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{ApiToken, Device, GrantRecord, Role, User, scope};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use hostrix_permissions::{Access, Barrier, Homes, Permission, Place, Reaches};

use crate::identities::{Thing, limits};
use crate::{ApiError, ApiState, state};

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
    /// Whether two-factor authentication is on.
    pub two_factor: bool,
    /// Whether the user is locked out: they sign in no more.
    pub disabled: bool,
    /// Whether it is a program: a service account.
    pub service: bool,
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
            two_factor: u.totp_secret.is_some(),
            disabled: u.disabled,
            service: hostrix_auth::services::is_service(u),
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
    /// The role it does not go beyond.
    pub role: Option<Role>,
    /// The one thing it works on.
    pub on: Option<Thing>,
}

impl TokenView {
    pub(crate) async fn all(state: &ApiState, tokens: &[ApiToken]) -> HostrixResult<Vec<Self>> {
        let mut views = Vec::new();
        for token in tokens {
            views.push(Self::of(state, token).await?);
        }
        Ok(views)
    }

    pub(crate) async fn of(state: &ApiState, t: &ApiToken) -> HostrixResult<Self> {
        let limit = state.stores.tokens().limit(t.id).await?;
        let on = match &limit {
            Some(limit) if limit.scope.is_some() => {
                Some(Thing::of(state, Limits::read(limit).on).await?)
            }
            _ => None,
        };
        Ok(Self {
            role: limit.and_then(|limit| limit.role),
            on,
            id: t.id,
            name: t.name.clone(),
            prefix: t.prefix.clone(),
            created_at: t.created_at,
            last_used_at: t.last_used_at,
            expires_at: t.expires_at,
        })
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

/// Who signs the request, let in by the rules of access.
pub async fn principal(req: &Request) -> Result<Principal, ApiError> {
    let token = bearer(req)?;
    let from = crate::client_address(req);
    Ok(state(req).auth.admit(token, from).await?)
}

/// Who signs the request, if their role has `permission`.
pub async fn require(req: &Request, permission: Permission) -> Result<Principal, ApiError> {
    Ok(require_role(req, permission).await?.who)
}

/// Who signs the request, with everything they may do, if their role has
/// `permission`.
pub(crate) async fn require_role(
    req: &Request,
    permission: Permission,
) -> Result<Caller, ApiError> {
    let caller = caller(req).await?;
    caller.access.check(permission, &Place::INSTALLATION)?;
    Ok(caller)
}

/// Who signs a request, and everything they may do.
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    /// Who.
    pub who: Principal,
    /// What their role, and the roles given to them on one thing, allow.
    pub access: Access,
}

/// Everything `who` may do with this request, as it is now.
pub(crate) async fn access_of(state: &ApiState, who: &Principal) -> HostrixResult<Access> {
    let given = state.stores.grants().of_user(who.user.id).await?;
    let access = Access::of(who.user.role, &given).less(who.barriers.clone());
    let everywhere = |b: &Barrier| b.on == Reaches::Everywhere;
    if given.is_empty() && who.barriers.iter().all(everywhere) {
        return Ok(access);
    }
    // A role on an organisation or a project counts on their applications:
    // where things are is read with the roles.
    let organizations = state.stores.organizations();
    let homes = Homes::of(
        &organizations.homes().await?,
        &organizations.all_projects().await?,
    );
    Ok(access.knowing(homes))
}

/// Who signs the request, with everything they may do.
pub(crate) async fn caller(req: &Request) -> Result<Caller, ApiError> {
    let who = principal(req).await?;
    let access = access_of(state(req), &who).await?;
    Ok(Caller { who, access })
}

/// Who signs the request, if they hold `permission` on anything at all:
/// the installation, or one thing they were given a role on.
pub(crate) async fn require_somewhere(
    req: &Request,
    permission: Permission,
) -> Result<Caller, ApiError> {
    let caller = caller(req).await?;
    caller.access.check_somewhere(permission)?;
    Ok(caller)
}

/// A role given on one thing, as the API shows it.
#[derive(Debug, Serialize)]
pub(crate) struct GivenView {
    role: Role,
    /// The organisation it is given on, or of the project it is given on.
    organization: Option<String>,
    /// The project it is given on.
    project: Option<String>,
    /// The application it is given on, or of the environment.
    app: Option<AppId>,
    app_name: Option<String>,
    /// The environment it is given on alone.
    environment: Option<String>,
}

/// `None` for what is not there any more, instead of an error.
fn found<T>(result: HostrixResult<T>) -> HostrixResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// What `records` give, with the names of the things.
pub(crate) async fn given_views(
    state: &ApiState,
    records: &[GrantRecord],
) -> HostrixResult<Vec<GivenView>> {
    let organizations = state.stores.organizations();
    let mut views = Vec::new();
    for record in records {
        let mut view = GivenView {
            role: record.role,
            organization: None,
            project: None,
            app: None,
            app_name: None,
            environment: None,
        };
        match record.scope.as_str() {
            scope::ORGANIZATION => {
                let Ok(id) = record.target.parse() else {
                    continue;
                };
                let Some(organization) = found(organizations.get(id).await)? else {
                    continue;
                };
                view.organization = Some(organization.name);
            }
            scope::PROJECT => {
                let Ok(id) = record.target.parse() else {
                    continue;
                };
                let Some(project) = found(organizations.project(id).await)? else {
                    continue;
                };
                view.organization = Some(organizations.get(project.organization).await?.name);
                view.project = Some(project.name);
            }
            scope::APP | scope::ENVIRONMENT => {
                let Some(app) = record.app else { continue };
                view.app = Some(app);
                view.app_name = Some(state.stores.apps().get(app).await?.name);
                if record.scope == scope::ENVIRONMENT {
                    let Ok(id) = record.target.parse() else {
                        continue;
                    };
                    view.environment = Some(state.stores.environments().get(id).await?.name);
                }
            }
            _ => continue,
        }
        views.push(view);
    }
    Ok(views)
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
    device: Option<String>,
}

/// The answer to a sign-in.
#[derive(Debug, Serialize)]
struct SignedIn {
    token: String,
    session: SessionView,
    user: UserView,
    /// Whether it is another device than those the user already had.
    new_device: bool,
    /// For the device to keep, when it was not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    device_token: Option<String>,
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
    attempt.ip = ip;
    attempt.user_agent = req.header("user-agent").map(str::to_string);
    if let Some(code) = input.code {
        attempt = attempt.code(code);
    }
    attempt.device = input.device.map(Secret::new);
    let opened = state(&req).auth.sign_in(attempt).await;
    answer(&req, opened, &email).await
}

/// What a sign-in of `email` answers.
pub(crate) async fn answer(
    req: &Request,
    opened: HostrixResult<NewSession>,
    email: &str,
) -> Result<Response, ApiError> {
    let auth = &state(req).auth;
    let opened = match opened {
        Ok(opened) => opened,
        Err(e @ HostrixError::LimitExceeded(_)) => {
            let wait = auth
                .locked(email, crate::client_ip(req).as_deref())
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
            new_device: opened.new_device.is_some(),
            device_token: opened.device.map(|token| token.expose().clone()),
        }),
    )
        .into_response())
}

async fn sign_out(req: Request) -> Result<Response, ApiError> {
    // Wherever they are: no rule keeps anyone signed in.
    let who = state(&req).auth.authenticate(bearer(&req)?).await?;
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
    /// What the role allows on the whole installation, with this request.
    permissions: Vec<Permission>,
    /// The roles given on one application or environment, beside it.
    access: Vec<GivenView>,
}

async fn me(req: Request) -> Result<Json<Me>, ApiError> {
    let Caller { who, access } = caller(&req).await?;
    let state = state(&req);
    let given = state.stores.grants().of_user(who.user.id).await?;
    Ok(Json(Me {
        permissions: Permission::ALL
            .into_iter()
            .filter(|p| hostrix_permissions::allows(who.user.role, *p))
            .filter(|p| access.barred(*p, &Place::INSTALLATION).is_none())
            .collect(),
        access: given_views(state, &given).await?,
        user: UserView::from(&who.user),
        via: match who.via {
            Credential::Session(_) => "session",
            Credential::Token(_) => "token",
        },
    }))
}

async fn list_tokens(req: Request) -> Result<Json<Vec<TokenView>>, ApiError> {
    let who = require_somewhere(&req, Permission::ManageOwnTokens)
        .await?
        .who;
    let tokens = state(&req).auth.tokens(who.user.id).await?;
    Ok(Json(TokenView::all(state(&req), &tokens).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTokenBody {
    name: String,
    valid_for_days: Option<u32>,
    /// The role it does not go beyond.
    role: Option<Role>,
    /// The one thing it works on.
    on: Option<Thing>,
}

#[derive(Debug, Serialize)]
pub(crate) struct CreatedToken {
    pub(crate) token: String,
    #[serde(flatten)]
    pub(crate) view: TokenView,
}

/// Those `limits`, unless they are to something `access` does not see:
/// refused the same whether it is there or not.
fn on_what_is_seen(access: &Access, limits: HostrixResult<Limits>) -> HostrixResult<Limits> {
    let seen = |limits: &Limits| limits.on.is_none_or(|on| access.sees(&on.place()));
    match limits {
        Ok(limits) if seen(&limits) => Ok(limits),
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        hidden => {
            access.check(Permission::ViewApps, &Place::app(AppId::new()))?;
            hidden
        }
    }
}

async fn create_token(req: Request) -> Result<Response, ApiError> {
    let caller = require_somewhere(&req, Permission::ManageOwnTokens).await?;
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
    let state = state(&req);
    let limits = limits(state, input.role, input.on.as_ref()).await;
    let limits = on_what_is_seen(&caller.access, limits)?;
    let who = caller.who;
    let made = state
        .auth
        .make_token(who.user.id, &input.name, valid_for, limits)
        .await?;
    let view = TokenView::of(state, &made.record).await?;
    let entry = NewEntry::new(Actor::User(who.user.id), "token.create")
        .target(view.id.to_string())
        .details(serde_json::json!({
            "name": view.name, "expires_at": view.expires_at, "role": view.role, "on": view.on,
        }));
    crate::record(&req, entry).await;
    Ok((
        201,
        Json(CreatedToken {
            token: made.token.expose().clone(),
            view,
        }),
    )
        .into_response())
}

async fn revoke_token(req: Request) -> Result<Response, ApiError> {
    let who = require_somewhere(&req, Permission::ManageOwnTokens)
        .await?
        .who;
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
pub(crate) async fn session_principal(req: &Request) -> Result<Principal, ApiError> {
    let who = principal(req).await?;
    match who.via {
        Credential::Session(_) => Ok(who),
        Credential::Token(_) => Err(ApiError(HostrixError::Permission(
            "what protects an account is managed from a signed-in session, not with an API token"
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
    password: String,
    secret: String,
    code: String,
}

async fn totp_enable(req: Request) -> Result<Json<serde_json::Value>, ApiError> {
    let who = session_principal(&req).await?;
    let input: EnableTotpBody = body(&req).await?;
    let codes = state(&req)
        .auth
        .enable_totp(
            who.user.id,
            &Proof::new(input.password),
            &input.secret,
            &input.code,
            session_of(&who),
        )
        .await?;
    Ok(Json(serde_json::json!({ "recovery_codes": codes })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProofBody {
    password: String,
    code: Option<String>,
}

/// The password, and the code if there is one.
fn proof(password: String, code: Option<String>) -> Proof {
    let proof = Proof::new(password);
    match code {
        Some(code) => proof.code(code),
        None => proof,
    }
}

/// The session that signs the request.
fn session_of(who: &Principal) -> Option<SessionId> {
    match who.via {
        Credential::Session(id) => Some(id),
        Credential::Token(_) => None,
    }
}

async fn totp_disable(req: Request) -> Result<Response, ApiError> {
    let who = session_principal(&req).await?;
    let input: ProofBody = body(&req).await?;
    state(&req)
        .auth
        .disable_totp(who.user.id, &proof(input.password, input.code))
        .await?;
    Ok(Response::new().status(204))
}

async fn recovery_codes(req: Request) -> Result<Json<serde_json::Value>, ApiError> {
    let who = session_principal(&req).await?;
    let input: ProofBody = body(&req).await?;
    let codes = state(&req)
        .auth
        .regenerate_recovery_codes(who.user.id, &proof(input.password, input.code))
        .await?;
    Ok(Json(serde_json::json!({ "recovery_codes": codes })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPasswordBody {
    password: String,
    code: Option<String>,
    new: String,
}

async fn change_password(req: Request) -> Result<Response, ApiError> {
    let who = session_principal(&req).await?;
    let input: NewPasswordBody = body(&req).await?;
    state(&req)
        .auth
        .change_password(
            who.user.id,
            &proof(input.password, input.code),
            &input.new,
            session_of(&who),
        )
        .await?;
    Ok(Response::new().status(204))
}

/// An open session as its user sees it.
#[derive(Debug, Serialize)]
struct OpenSessionView {
    id: SessionId,
    /// Whether it signs this very request.
    current: bool,
    device: Option<DeviceId>,
    /// What it was opened with (`Safari on iPhone`).
    name: String,
    ip: Option<String>,
    created_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

async fn list_sessions(req: Request) -> Result<Json<Vec<OpenSessionView>>, ApiError> {
    let who = session_principal(&req).await?;
    let here = session_of(&who);
    let open = state(&req).auth.sessions(who.user.id).await?;
    Ok(Json(
        open.into_iter()
            .map(|OpenSession { session, device }| OpenSessionView {
                id: session.id,
                current: Some(session.id) == here,
                device,
                name: hostrix_auth::device::name(session.user_agent.as_deref()),
                ip: session.ip,
                created_at: session.created_at,
                last_seen_at: session.last_seen_at,
                expires_at: session.expires_at,
            })
            .collect(),
    ))
}

async fn end_session(req: Request) -> Result<Response, ApiError> {
    let who = session_principal(&req).await?;
    let given = req.param("id").unwrap_or_default();
    let id: SessionId = given
        .parse()
        .map_err(|_| ApiError(HostrixError::not_found("session", given)))?;
    state(&req).auth.end_session(who.user.id, id).await?;
    Ok(Response::new().status(204))
}

/// How many sessions ended.
#[derive(Debug, Serialize)]
struct Ended {
    sessions: u64,
}

async fn end_other_sessions(req: Request) -> Result<Json<Ended>, ApiError> {
    let who = session_principal(&req).await?;
    let sessions = state(&req)
        .auth
        .sign_out_everywhere(who.user.id, session_of(&who))
        .await?;
    Ok(Json(Ended { sessions }))
}

/// A device as its user sees it (never its token).
#[derive(Debug, Serialize)]
struct DeviceView {
    id: DeviceId,
    name: String,
    created_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    last_ip: Option<String>,
}

impl From<Device> for DeviceView {
    fn from(d: Device) -> Self {
        Self {
            id: d.id,
            name: d.name,
            created_at: d.created_at,
            last_seen_at: d.last_seen_at,
            last_ip: d.last_ip,
        }
    }
}

async fn list_devices(req: Request) -> Result<Json<Vec<DeviceView>>, ApiError> {
    let who = session_principal(&req).await?;
    let devices = state(&req).auth.devices(who.user.id).await?;
    Ok(Json(devices.into_iter().map(DeviceView::from).collect()))
}

async fn revoke_device(req: Request) -> Result<Json<Ended>, ApiError> {
    let who = session_principal(&req).await?;
    let given = req.param("id").unwrap_or_default();
    let id: DeviceId = given
        .parse()
        .map_err(|_| ApiError(HostrixError::not_found("device", given)))?;
    let sessions = state(&req).auth.revoke_device(who.user.id, id).await?;
    Ok(Json(Ended { sessions }))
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
    app.post("/v1/me/password", change_password)
        .doc(crate::openapi::operation("POST", "/v1/me/password"));
    app.get("/v1/me/sessions", list_sessions)
        .doc(crate::openapi::operation("GET", "/v1/me/sessions"));
    app.post("/v1/me/sessions/end-others", end_other_sessions)
        .doc(crate::openapi::operation(
            "POST",
            "/v1/me/sessions/end-others",
        ));
    app.delete("/v1/me/sessions/:id", end_session)
        .doc(crate::openapi::operation("DELETE", "/v1/me/sessions/:id"));
    app.get("/v1/me/devices", list_devices)
        .doc(crate::openapi::operation("GET", "/v1/me/devices"));
    app.delete("/v1/me/devices/:id", revoke_device)
        .doc(crate::openapi::operation("DELETE", "/v1/me/devices/:id"));
}
