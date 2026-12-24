//! The routes of the service accounts, and of the programs they trust.
//!
//! - `GET /v1/service-accounts`, `POST /v1/service-accounts`
//!   `{name, description?, role?}`.
//! - `GET`, `PATCH` `{description?, role?, disabled?}` and `DELETE`
//!   `/v1/service-accounts/:name`.
//! - `POST /v1/service-accounts/:name/keys` `{name, valid_for_days?, role?, on?}`
//!   answers a key, shown once; `DELETE …/keys/:id` revokes it.
//! - `POST /v1/service-accounts/:name/trusts` `{issuer, subject, audience?}`
//!   lets a program act as the account without a key; `DELETE …/trusts/:id`.
//! - `POST /v1/auth/workload` `{service_account, token}`: a program proves who
//!   it is, with a token its CI or its cloud signed, and gets a key of an
//!   hour.
//!
//! The roles of one on an application, a project or an organisation are given
//! as to anyone, by its address or its identifier.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_auth::services::{KEY_DAYS, Limits, MAX_KEY_DAYS, NOT_TRUSTED, ProvenProgram};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::{Role, ServiceAccount, ServiceTrust, User};
use hostrix_oidc::workload;
use hostrix_permissions::{Permission, Scope};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, CreatedToken, TokenView, body, require, require_role};
use crate::{ApiError, ApiState, state};

/// For whom a program has its token signed when nothing is said.
const AUDIENCE: &str = "hostrix";

/// One thing, by its names: an organisation, a project of it, an
/// application, or an environment of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thing {
    /// The organisation, or that of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The application, or that of the environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// It is not there any more.
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub gone: bool,
}

impl Thing {
    /// What it names, as it is now.
    pub(crate) async fn scope(&self, state: &ApiState) -> HostrixResult<Scope> {
        let organizations = state.stores.organizations();
        let named = (
            self.organization.as_deref(),
            self.project.as_deref(),
            self.app.as_deref(),
            self.environment.as_deref(),
        );
        match named {
            (Some(organization), None, None, None) => Ok(Scope::Organization(
                organizations.find(organization).await?.id,
            )),
            (Some(organization), Some(project), None, None) => {
                let organization = organizations.find(organization).await?.id;
                let project = organizations.project_of(organization, project).await?;
                Ok(Scope::Project(project.id))
            }
            (None, None, Some(app), environment) => {
                let apps = state.stores.apps();
                let app = match app.parse::<AppId>() {
                    Ok(id) => apps.get(id).await?.id,
                    Err(_) => apps.by_name(app).await?.id,
                };
                let Some(environment) = environment else {
                    return Ok(Scope::App(app));
                };
                let environments = state.stores.environments();
                Ok(Scope::Environment {
                    app,
                    environment: environments.named(app, environment).await?.id,
                })
            }
            _ => Err(HostrixError::invalid(
                "`on` names an organisation, a project with its organisation, an application, \
                 or an environment with its application",
            )),
        }
    }

    /// The names of `scope`.
    pub(crate) async fn of(state: &ApiState, scope: Option<Scope>) -> HostrixResult<Thing> {
        let organizations = state.stores.organizations();
        let found = async {
            let mut thing = Thing::default();
            match scope {
                Some(Scope::Organization(id)) => {
                    thing.organization = Some(organizations.get(id).await?.name);
                }
                Some(Scope::Project(id)) => {
                    let project = organizations.project(id).await?;
                    let organization = organizations.get(project.organization).await?;
                    thing.organization = Some(organization.name);
                    thing.project = Some(project.name);
                }
                Some(Scope::App(id)) => {
                    thing.app = Some(state.stores.apps().get(id).await?.name);
                }
                Some(Scope::Environment { app, environment }) => {
                    let environment = state.stores.environments().get(environment).await?;
                    thing.app = Some(state.stores.apps().get(app).await?.name);
                    thing.environment = Some(environment.name);
                }
                None => return Err(HostrixError::not_found("thing", "?")),
            }
            Ok(thing)
        };
        match found.await {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Thing {
                gone: true,
                ..Thing::default()
            }),
            found => found,
        }
    }
}

/// What a token asked for does not go beyond.
pub(crate) async fn limits(
    state: &ApiState,
    role: Option<Role>,
    on: Option<&Thing>,
) -> HostrixResult<Limits> {
    let on = match on {
        Some(thing) => Some(thing.scope(state).await?),
        None => None,
    };
    Ok(Limits { role, on })
}

#[derive(Debug, Serialize)]
struct TrustView {
    id: i64,
    issuer: String,
    subject: String,
    audience: String,
    created_at: DateTime<Utc>,
}

impl From<ServiceTrust> for TrustView {
    fn from(trust: ServiceTrust) -> Self {
        TrustView {
            id: trust.id,
            issuer: trust.issuer,
            subject: trust.subject,
            audience: trust.audience,
            created_at: trust.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct ServiceView {
    /// The user it acts as: roles are given to it.
    id: UserId,
    name: String,
    email: String,
    description: String,
    role: Role,
    disabled: bool,
    created_at: DateTime<Utc>,
    created_by: Option<UserId>,
    /// When one of its keys last signed something.
    last_used_at: Option<DateTime<Utc>>,
    keys: Vec<TokenView>,
    trusts: Vec<TrustView>,
}

async fn view(state: &ApiState, account: ServiceAccount) -> HostrixResult<ServiceView> {
    let stores = &state.stores;
    let user = stores.users().get(account.user).await?;
    let mut keys = stores.tokens().of_user(user.id).await?;
    let last_used_at = keys.iter().filter_map(|key| key.last_used_at).max();
    let now = stores.now();
    keys.retain(|key| key.expires_at.is_none_or(|at| at > now));
    let trusts = stores.services().trusts(user.id).await?;
    Ok(ServiceView {
        id: user.id,
        name: account.name,
        email: user.email,
        description: account.description,
        role: user.role,
        disabled: user.disabled,
        created_at: account.created_at,
        created_by: account.created_by,
        last_used_at,
        keys: TokenView::all(state, &keys).await?,
        trusts: trusts.into_iter().map(TrustView::from).collect(),
    })
}

/// The service account of the path.
async fn named(req: &Request) -> HostrixResult<ServiceAccount> {
    let name = req.param("name").unwrap_or_default();
    state(req).stores.services().by_name(name).await
}

/// Who signs the request and the service account of its path, if they may
/// change it: its role is not above theirs.
async fn managed(req: &Request) -> Result<(Caller, ServiceAccount, User), ApiError> {
    let caller = require_role(req, Permission::ManageUsers).await?;
    let account = named(req).await?;
    let user = state(req).stores.users().get(account.user).await?;
    caller.access.check_user_change(user.role, user.role)?;
    Ok((caller, account, user))
}

async fn note(
    req: &Request,
    caller: &Caller,
    action: &str,
    account: &str,
    details: serde_json::Value,
) {
    let entry = NewEntry::new(Actor::User(caller.who.user.id), action)
        .target(account)
        .details(details);
    crate::record(req, entry).await;
}

async fn list(req: Request) -> Result<Json<Vec<ServiceView>>, ApiError> {
    require(&req, Permission::ViewUsers).await?;
    let state = state(&req);
    let mut views = Vec::new();
    for account in state.stores.services().list().await? {
        views.push(view(state, account).await?);
    }
    Ok(Json(views))
}

async fn get(req: Request) -> Result<Json<ServiceView>, ApiError> {
    require(&req, Permission::ViewUsers).await?;
    let account = named(&req).await?;
    Ok(Json(view(state(&req), account).await?))
}

fn guest() -> Role {
    Role::Guest
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewServiceBody {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "guest")]
    role: Role,
}

fn not_owner(role: Role) -> HostrixResult<()> {
    if role == Role::Owner {
        return Err(HostrixError::invalid(
            "a service account does not own the installation",
        ));
    }
    Ok(())
}

async fn create(req: Request) -> Result<Response, ApiError> {
    let caller = require_role(&req, Permission::ManageUsers).await?;
    let input: NewServiceBody = body(&req).await?;
    not_owner(input.role)?;
    caller.access.check_user_change(input.role, input.role)?;
    let state = state(&req);
    let by = Some(caller.who.user.id);
    let services = state.stores.services();
    let (account, user) = services
        .create(&input.name, &input.description, input.role, by)
        .await?;
    let details = serde_json::json!({ "role": user.role });
    note(&req, &caller, "service.create", &account.name, details).await;
    Ok((201, Json(view(state, account).await?)).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeServiceBody {
    description: Option<String>,
    role: Option<Role>,
    disabled: Option<bool>,
}

async fn change(req: Request) -> Result<Json<ServiceView>, ApiError> {
    let (caller, account, mut user) = managed(&req).await?;
    let input: ChangeServiceBody = body(&req).await?;
    let state = state(&req);
    if let Some(role) = input.role {
        not_owner(role)?;
        caller.access.check_user_change(user.role, role)?;
        user.role = role;
    }
    if let Some(disabled) = input.disabled {
        user.disabled = disabled;
    }
    let account = match input.description {
        Some(description) => {
            let services = state.stores.services();
            services.describe(account.user, &description).await?
        }
        None => account,
    };
    let user = state.stores.users().update(user).await?;
    let details = serde_json::json!({ "role": user.role, "disabled": user.disabled });
    note(&req, &caller, "service.update", &account.name, details).await;
    Ok(Json(view(state, account).await?))
}

async fn delete(req: Request) -> Result<Response, ApiError> {
    let (caller, account, _) = managed(&req).await?;
    let services = state(&req).stores.services();
    services.delete(account.user).await?;
    let details = serde_json::json!({ "user": account.user });
    note(&req, &caller, "service.delete", &account.name, details).await;
    Ok(Response::new().status(204))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NewKeyBody {
    name: String,
    valid_for_days: Option<u32>,
    role: Option<Role>,
    on: Option<Thing>,
}

async fn create_key(req: Request) -> Result<Response, ApiError> {
    let (caller, account, user) = managed(&req).await?;
    let input: NewKeyBody = body(&req).await?;
    let days = input.valid_for_days.unwrap_or(KEY_DAYS);
    if !(1..=MAX_KEY_DAYS).contains(&days) {
        return Err(ApiError(HostrixError::invalid(format!(
            "a key of a service account lasts 1 to {MAX_KEY_DAYS} days"
        ))));
    }
    let state = state(&req);
    let limits = limits(state, input.role, input.on.as_ref()).await?;
    let lasts = Duration::from_secs(u64::from(days) * 86_400);
    let made = state
        .auth
        .make_token(user.id, &input.name, Some(lasts), limits)
        .await?;
    let view = TokenView::of(state, &made.record).await?;
    let details = serde_json::json!({
        "key": view.id, "name": view.name, "expires_at": view.expires_at,
        "role": view.role, "on": view.on,
    });
    note(&req, &caller, "service.key_create", &account.name, details).await;
    Ok((
        201,
        Json(CreatedToken {
            token: made.token.expose().clone(),
            view,
        }),
    )
        .into_response())
}

async fn revoke_key(req: Request) -> Result<Response, ApiError> {
    let (caller, account, user) = managed(&req).await?;
    let given = req.param("id").unwrap_or_default();
    let id: ApiTokenId = given
        .parse()
        .map_err(|_| HostrixError::not_found("API token", given))?;
    let revoked = state(&req).stores.tokens().revoke(user.id, id).await?;
    let details = serde_json::json!({ "key": id, "name": revoked.name });
    note(&req, &caller, "service.key_revoke", &account.name, details).await;
    Ok(Response::new().status(204))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustBody {
    issuer: String,
    subject: String,
    audience: Option<String>,
}

async fn trust(req: Request) -> Result<Response, ApiError> {
    let (caller, account, user) = managed(&req).await?;
    let input: TrustBody = body(&req).await?;
    workload::check_issuer(&input.issuer)?;
    let audience = input.audience.as_deref().unwrap_or(AUDIENCE);
    let auth = &state(&req).auth;
    let by = Some(caller.who.user.id);
    let trust = auth
        .trust(user.id, &input.issuer, &input.subject, audience, by)
        .await?;
    let trust = TrustView::from(trust);
    let details = serde_json::to_value(&trust).unwrap_or_default();
    note(&req, &caller, "service.trust", &account.name, details).await;
    Ok((201, Json(trust)).into_response())
}

async fn distrust(req: Request) -> Result<Response, ApiError> {
    let (caller, account, user) = managed(&req).await?;
    let given = req.param("id").unwrap_or_default();
    let id: i64 = given
        .parse()
        .map_err(|_| HostrixError::not_found("trust", given))?;
    let services = state(&req).stores.services();
    let trust = TrustView::from(services.distrust(user.id, id).await?);
    let details = serde_json::to_value(&trust).unwrap_or_default();
    note(&req, &caller, "service.distrust", &account.name, details).await;
    Ok(Response::new().status(204))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkloadBody {
    service_account: String,
    token: String,
}

/// What a program gets for its proof.
#[derive(Debug, Serialize)]
struct Exchanged {
    token: String,
    expires_at: Option<DateTime<Utc>>,
}

async fn exchange(req: Request) -> Result<Response, ApiError> {
    let input: WorkloadBody = body(&req).await?;
    let state = state(&req);
    let name = &input.service_account;
    let issuer = workload::issuer_of(&input.token)?;
    // Nothing is read from an issuer nobody trusts.
    if !state.auth.trusts_issuer(name, &issuer).await? {
        return Err(HostrixError::Unauthenticated(NOT_TRUSTED.into()).into());
    }
    let program = state.workloads()?.verify(&issuer, &input.token).await?;
    let who = ProvenProgram {
        issuer: program.issuer,
        subject: program.subject,
        audiences: program.audiences,
    };
    let from = crate::client_ip(&req);
    let made = state.auth.act_as(name, &who, from.as_deref()).await?;
    Ok((
        201,
        Json(Exchanged {
            token: made.token.expose().clone(),
            expires_at: made.record.expires_at,
        }),
    )
        .into_response())
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    const ALL: &str = "/v1/service-accounts";
    const ONE: &str = "/v1/service-accounts/:name";
    const KEYS: &str = "/v1/service-accounts/:name/keys";
    const KEY: &str = "/v1/service-accounts/:name/keys/:id";
    const TRUSTS: &str = "/v1/service-accounts/:name/trusts";
    const TRUST: &str = "/v1/service-accounts/:name/trusts/:id";
    app.get(ALL, list).doc(operation("GET", ALL));
    app.post(ALL, create).doc(operation("POST", ALL));
    app.get(ONE, get).doc(operation("GET", ONE));
    app.patch(ONE, change).doc(operation("PATCH", ONE));
    app.delete(ONE, delete).doc(operation("DELETE", ONE));
    app.post(KEYS, create_key).doc(operation("POST", KEYS));
    app.delete(KEY, revoke_key).doc(operation("DELETE", KEY));
    app.post(TRUSTS, trust).doc(operation("POST", TRUSTS));
    app.delete(TRUST, distrust).doc(operation("DELETE", TRUST));
    app.post("/v1/auth/workload", exchange)
        .doc(operation("POST", "/v1/auth/workload"));
}
