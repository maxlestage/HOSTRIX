//! # HOSTRIX API
//!
//! The HTTP API of `hostrixd`, served by Paquets (vitesse behind the securite
//! shield tuned for JSON APIs: request ids, body limit, rate limit, WAF,
//! security headers).
//!
//! - `GET /health`: whether `hostrixd` and its database answer (no version, for probes).
//! - `GET /v1/info`: the version of HOSTRIX and of the API, and the uptime.
//! - Accounts, sessions and API tokens: see [`auth`].
//! - Users and the audit log: see [`users`].
//!
//! [`ROUTES`] lists every route with what it takes: nothing, a signed-in
//! user, or a [`Permission`] of `hostrix-permissions`. The tests go through
//! the whole table, so a route cannot be added without saying who may use it.
//!
//! The routes are versioned (`/v1/…`); a version this HOSTRIX does not serve
//! gets a `404` that lists the versions it serves. Every error is a Problem
//! Details document (RFC 9457, `application/problem+json`) with a stable
//! `code` member (`not_found`, `conflict`…), and every response carries the
//! `Hostrix-Api-Version` header.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> hostrix_core::HostrixResult<()> {
//! # use std::sync::Arc;
//! # use hostrix_contracts::prelude::*;
//! # use hostrix_database::{Database, DatabaseOptions, migrations, stores::Stores};
//! # let dir = tempfile::tempdir()?;
//! # let db = Database::open(DatabaseOptions::new(dir.path().join("db"), dir.path().join("key")))?;
//! # migrations::migrate(&db).await?;
//! # let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
//! use hostrix_api::{ApiState, app};
//!
//! let client = paquets::test::TestClient::new(app(ApiState::new(stores)));
//! let res = client.get("/v1/info").await;
//! assert_eq!(res.status(), 200);
//! assert_eq!(res.json::<serde_json::Value>()["api"]["version"], "v1");
//! # Ok(()) }
//! ```

use std::net::SocketAddr;
use std::sync::Arc;

use hostrix_auth::Auth;

use hostrix_contracts::prelude::*;
use hostrix_database::stores::Stores;
use hostrix_events::EventBus;
use paquets::securite::prelude::{BodyLimit, Quota, RateLimit};
use paquets::securite::{ClientIp, ClientIpSource, ShieldBuilder};
use paquets::vitesse::problem::Problem;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response, Server};
use serde::Serialize;

/// The version of the API served by this HOSTRIX.
pub const API_VERSION: &str = "v1";

/// Every version of the API this HOSTRIX serves, oldest first: `/v1/…`, and
/// `/api/v2/…` ([`versions`]).
pub const SUPPORTED_VERSIONS: &[&str] = &["v1", "v2"];

/// The header that says which version of the API answered.
pub const VERSION_HEADER: &str = "hostrix-api-version";

pub mod access;
pub mod alerts;
pub mod apps;
pub mod auth;
pub mod dashboard;
pub mod domains;
pub mod environments;
pub mod events;
pub mod github;
pub mod incidents;
pub mod logs;
pub mod metrics;
pub mod needs;
pub mod nodes;
pub mod openapi;
pub mod organizations;
pub mod repairs;
pub mod secrets;
pub mod status;
pub mod templates;
pub mod users;
pub mod versions;
pub mod volumes;
pub mod webhooks;

pub use hostrix_permissions::Permission;

/// What a route takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Nothing: anyone may call it.
    Public,
    /// A signed-in user, whatever the role.
    Signed,
    /// A signed-in user who holds this permission: through their role on
    /// the installation, or, for what is about one application, through a
    /// role given to them on it or on its environment.
    Needs(Permission),
}

/// A route of the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteSpec {
    /// `GET`, `POST`…
    pub method: &'static str,
    /// The path, `:name` for a parameter.
    pub path: &'static str,
    /// What it takes.
    pub access: Access,
}

const fn route(method: &'static str, path: &'static str, access: Access) -> RouteSpec {
    RouteSpec {
        method,
        path,
        access,
    }
}

/// Every route of the API and what it takes.
pub const ROUTES: &[RouteSpec] = &[
    route("GET", "/health", Access::Public),
    route("GET", "/v1/info", Access::Public),
    route("GET", "/v1/openapi.json", Access::Public),
    route("POST", "/v1/auth/sign-in", Access::Public),
    route("POST", "/v1/auth/sign-out", Access::Signed),
    route("GET", "/v1/me", Access::Signed),
    route("POST", "/v1/me/totp/setup", Access::Signed),
    route("POST", "/v1/me/totp/enable", Access::Signed),
    route("POST", "/v1/me/totp/disable", Access::Signed),
    route("POST", "/v1/me/recovery-codes", Access::Signed),
    route("POST", "/v1/me/password", Access::Signed),
    route("GET", "/v1/me/sessions", Access::Signed),
    route("POST", "/v1/me/sessions/end-others", Access::Signed),
    route("DELETE", "/v1/me/sessions/:id", Access::Signed),
    route("GET", "/v1/me/devices", Access::Signed),
    route("DELETE", "/v1/me/devices/:id", Access::Signed),
    route(
        "GET",
        "/v1/tokens",
        Access::Needs(Permission::ManageOwnTokens),
    ),
    route(
        "POST",
        "/v1/tokens",
        Access::Needs(Permission::ManageOwnTokens),
    ),
    route(
        "DELETE",
        "/v1/tokens/:id",
        Access::Needs(Permission::ManageOwnTokens),
    ),
    route("GET", "/v1/users", Access::Needs(Permission::ViewUsers)),
    route("POST", "/v1/users", Access::Needs(Permission::ManageUsers)),
    route(
        "PATCH",
        "/v1/users/:id",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "POST",
        "/v1/users/:id/totp/reset",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "GET",
        "/v1/users/:id/access",
        Access::Needs(Permission::ViewUsers),
    ),
    route(
        "POST",
        "/v1/users/:id/lock",
        Access::Needs(Permission::LockUsers),
    ),
    route("GET", "/v1/audit", Access::Needs(Permission::ViewAudit)),
    route("GET", "/v1/roles", Access::Signed),
    route(
        "GET",
        "/v1/apps/:id/access",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "PUT",
        "/v1/apps/:id/access/:user",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/access/:user",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "GET",
        "/v1/organizations",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations",
        Access::Needs(Permission::ManageOrganizations),
    ),
    route(
        "GET",
        "/v1/organizations/:org",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PATCH",
        "/v1/organizations/:org",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org",
        Access::Needs(Permission::ManageOrganizations),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/quotas",
        Access::Needs(Permission::ManageOrganizations),
    ),
    route(
        "GET",
        "/v1/organizations/:org/members",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/members/:user",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/members/:user",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "GET",
        "/v1/organizations/:org/invitations",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "POST",
        "/v1/organizations/:org/invitations",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/invitations/:invitation",
        Access::Needs(Permission::ManageAccess),
    ),
    route("POST", "/v1/invitations/look", Access::Public),
    route("POST", "/v1/invitations/accept", Access::Public),
    route(
        "GET",
        "/v1/organizations/:org/projects",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/projects",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/projects/:project",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/projects/:project",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/projects/:project/access",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/projects/:project/access/:user",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/projects/:project/access/:user",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "PUT",
        "/v1/apps/:id/project",
        Access::Needs(Permission::ManageAccess),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/project",
        Access::Needs(Permission::ManageAccess),
    ),
    route("GET", "/v1/apps", Access::Needs(Permission::ViewApps)),
    route("POST", "/v1/apps", Access::Needs(Permission::ManageApps)),
    route("GET", "/v1/apps/:id", Access::Needs(Permission::ViewApps)),
    route(
        "GET",
        "/v1/apps/:id/mode",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/releases",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/deployments",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/restart",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "POST",
        "/v1/apps/:id/rollback",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/apps/:id/domains",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/domains",
        Access::Needs(Permission::ManageDomains),
    ),
    route(
        "POST",
        "/v1/apps/:id/domains/:hostname/verify",
        Access::Needs(Permission::ManageDomains),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/domains/:hostname",
        Access::Needs(Permission::ManageDomains),
    ),
    route("GET", "/v1/metrics", Access::Needs(Permission::ViewMetrics)),
    route("GET", "/v1/status", Access::Needs(Permission::ViewApps)),
    route("GET", "/v1/incidents", Access::Needs(Permission::ViewApps)),
    route(
        "GET",
        "/v1/incidents/:id",
        Access::Needs(Permission::ViewApps),
    ),
    route("GET", "/v1/repairs", Access::Needs(Permission::ViewApps)),
    route("POST", "/v1/repairs/:id", Access::Needs(Permission::Deploy)),
    route(
        "GET",
        "/v1/alerts",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/alerts/test",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/apps/:id/metrics",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/apps/:id/logs",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "GET",
        "/v1/apps/:id/logs/follow",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "GET",
        "/v1/apps/:id/volumes",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/volumes/:name",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/environments",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/environments",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/environments/:env",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/environments/:env",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/environments/:env/deploy",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "POST",
        "/v1/apps/:id/environments/:env/scale",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "PUT",
        "/v1/apps/:id/environments/:env/bounds",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/apps/:id/autoscaling",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/autoscaling",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/nodes",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/nodes",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/nodes/:name",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/nodes/:name/drain",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/nodes/:name/reintegrate",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/nodes/:name/labels",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/apps/:id/placement",
        Access::Needs(Permission::Deploy),
    ),
    route("GET", "/v1/templates", Access::Needs(Permission::ViewApps)),
    route(
        "GET",
        "/v1/templates/:name",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/previews",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/needs",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/needs/:key",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/needs/:key",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/secrets",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/secrets/:name",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "PUT",
        "/v1/apps/:id/secrets/:name",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/apps/:id/secrets/:name/revoke",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/apps/:id/secrets/:name/restore",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/secrets/:name",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/apps/:id/mode",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/canary",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/canary",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/apps/:id/strategy",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/strategy",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "PATCH",
        "/v1/apps/:id",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/events/ticket",
        Access::Needs(Permission::ViewApps),
    ),
    route("GET", "/v1/events", Access::Needs(Permission::ViewApps)),
    route("POST", "/v1/webhooks/github", Access::Public),
    route(
        "GET",
        "/v1/github/repositories",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/repository",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/repository",
        Access::Needs(Permission::ManageApps),
    ),
];

/// What the handlers share.
#[derive(Debug, Clone)]
pub struct ApiState {
    /// The data.
    pub stores: Stores,
    /// Accounts, sessions and tokens.
    pub auth: Auth,
    /// When `hostrixd` started.
    pub started_at: Timestamp,
    /// The address the API is reached at from outside, if known.
    pub public_url: Option<String>,
    /// Requests allowed per second and per address, and the burst above it.
    pub rate_limit: (u32, u32),
    /// Whether the client address is read from `X-Forwarded-For`, set by the
    /// proxy in front of the API.
    pub trust_proxy: bool,
    /// The event bus, followed by the WebSocket.
    pub events: Arc<EventBus>,
    /// The tickets of the WebSocket, for browsers.
    pub tickets: events::Tickets,
    /// How often the credential of a WebSocket is checked again.
    pub recheck_every: std::time::Duration,
    /// The GitHub App, when it is configured.
    pub github: Option<hostrix_github::GitHubApp>,
    /// The secret that signs the webhooks of the App.
    pub webhook_secret: Option<Secret<String>>,
    /// The secrets of the applications, when the server keeps them.
    pub secrets: Option<hostrix_secrets::Vault>,
    /// The domains: verified by DNS, automatic sub-domains.
    pub domains: Option<hostrix_domains::Domains>,
    /// The persistent volumes of the applications.
    pub storage: Option<hostrix_storage::Storage>,
    /// The nodes of the cluster, when the server has one.
    pub nodes: Option<hostrix_nodes::Registry>,
    /// The logs of the applications.
    pub logs: Option<hostrix_logs::LogStore>,
    /// The canary releases under way (those of the deployer).
    pub canaries: hostrix_release::canary::Canaries,
    /// What the server and its applications use.
    pub metrics: Option<std::sync::Arc<hostrix_metrics::Metrics>>,
    /// The state of the whole server.
    pub monitor: Option<std::sync::Arc<hostrix_monitor::Monitor>>,
    /// What repairs what goes wrong.
    pub healer: Option<std::sync::Arc<hostrix_healing::Healer>>,
    /// Who is told what happens.
    pub alerts: Option<std::sync::Arc<hostrix_alerts::Alerter>>,
    /// The folder of the dashboard, served at `/` when set.
    pub dashboard_dir: Option<std::path::PathBuf>,
}

impl ApiState {
    /// The state over `stores`, started now.
    pub fn new(stores: Stores) -> Self {
        let started_at = stores.now();
        Self {
            auth: Auth::new(stores.clone()),
            stores,
            started_at,
            public_url: None,
            rate_limit: (20, 50),
            trust_proxy: false,
            events: EventBus::new(256, 1000),
            tickets: events::Tickets::default(),
            recheck_every: events::RECHECK_EVERY,
            github: None,
            webhook_secret: None,
            secrets: None,
            domains: None,
            storage: None,
            nodes: None,
            logs: None,
            metrics: None,
            canaries: Default::default(),
            monitor: None,
            healer: None,
            alerts: None,
            dashboard_dir: None,
        }
    }
}

/// A HOSTRIX error, answered as Problem Details.
#[derive(Debug)]
pub struct ApiError(pub HostrixError);

impl From<HostrixError> for ApiError {
    fn from(e: HostrixError) -> Self {
        Self(e)
    }
}

/// The `code` of an HTTP status that no HOSTRIX error chose (404 of the
/// router, 405, 413 of the shield…).
pub fn code_for_status(status: u16) -> &'static str {
    match status {
        400 | 422 => "invalid_input",
        401 => "unauthenticated",
        403 => "permission_denied",
        404 => "not_found",
        405 => "method_not_allowed",
        409 => "conflict",
        413 => "payload_too_large",
        415 => "unsupported_media_type",
        429 => "limit_exceeded",
        501 => "not_implemented",
        503 => "unavailable",
        504 => "timeout",
        _ if status >= 500 => "internal",
        _ => "error",
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let kind = self.0.kind();
        let status = kind.http_status();
        // The details of an internal error stay in the logs.
        let detail = match kind {
            // Said as it is: the owner has room to make.
            ErrorKind::StorageFull => {
                tracing::error!(error = %self.0, "the disk of the server is full");
                "the disk of the server is full: nothing can be written until room is made"
                    .to_string()
            }
            ErrorKind::Unavailable | ErrorKind::NotImplemented => self.0.to_string(),
            _ if status >= 500 => {
                tracing::error!(error = %self.0, "internal error in the API");
                "an internal error occurred; it is in the logs of hostrixd".to_string()
            }
            _ => self.0.to_string(),
        };
        // A name of its own: whoever asked sends it again with the code.
        let code = match &self.0 {
            HostrixError::Unauthenticated(why) if why == hostrix_auth::TOTP_REQUIRED => {
                "totp_required"
            }
            _ => kind.code(),
        };
        Problem::new(status)
            .detail(detail)
            .extension("code", code)
            .extension("retryable", kind.is_retryable())
            .into_response()
    }
}

/// The result of a handler.
pub type ApiResult<T> = Result<Json<T>, ApiError>;

/// The client address, as the shield resolved it: behind a trusted proxy,
/// the one the proxy forwarded.
pub(crate) fn client_ip(req: &Request) -> Option<String> {
    req.get::<ClientIp>()
        .map(|ip| ip.0)
        .or_else(|| req.ip())
        .map(|ip| ip.to_string())
}

/// Writes an entry of the audit log with the client address. A failure is
/// logged: the action itself is already done.
pub(crate) async fn record(req: &Request, entry: hostrix_database::audit::NewEntry) {
    let entry = match client_ip(req) {
        Some(ip) => entry.ip(ip),
        None => entry,
    };
    if let Err(e) = state(req).stores.audit().record(entry).await {
        tracing::error!(error = %e, "could not write the audit log");
    }
}

fn state(req: &Request) -> &'static ApiState {
    req.state::<ApiState>()
}

/// What `GET /health` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Health {
    /// `ok` or `degraded`.
    pub status: &'static str,
    /// `ok`, or why the database does not answer.
    pub database: String,
}

async fn health(req: Request) -> Response {
    let state = state(&req);
    match state.stores.database().tables().await {
        Ok(_) => Json(Health {
            status: "ok",
            database: "ok".into(),
        })
        .into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "health: the database does not answer");
            (
                503,
                Json(Health {
                    status: "degraded",
                    database: e.to_string(),
                }),
            )
                .into_response()
        }
    }
}

/// What `GET /v1/info` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Info {
    /// `HOSTRIX`.
    pub name: &'static str,
    /// The version of HOSTRIX.
    pub version: &'static str,
    /// The versions of the API.
    pub api: ApiVersions,
    /// When `hostrixd` started.
    pub started_at: Timestamp,
    /// Seconds since then.
    pub uptime_secs: i64,
    /// The address of the API from outside, if known.
    pub public_url: Option<String>,
}

/// The versions of the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiVersions {
    /// The current one.
    pub version: &'static str,
    /// Every one served.
    pub supported: &'static [&'static str],
}

async fn info(req: Request) -> ApiResult<Info> {
    let state = state(&req);
    let now = state.stores.now();
    Ok(Json(Info {
        name: "HOSTRIX",
        version: hostrix_core::version(),
        api: ApiVersions {
            version: API_VERSION,
            supported: SUPPORTED_VERSIONS,
        },
        started_at: state.started_at,
        uptime_secs: (now - state.started_at).num_seconds().max(0),
        public_url: state.public_url.clone(),
    }))
}

/// The version in a path (`/v2/apps` → `v2`), if it starts with one.
fn path_version(path: &str) -> Option<&str> {
    let path = path.strip_prefix("/api").unwrap_or(path);
    let first = path.trim_start_matches('/').split('/').next()?;
    let digits = first.strip_prefix('v')?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(first)
}

/// Whether `path` is under a version this HOSTRIX serves, where it serves
/// it: `/v1/…` and `/api/v2/…`.
fn served(path: &str) -> bool {
    let under = |prefix: &str| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    under("/v1") || under(versions::V2_PREFIX)
}

async fn not_found(req: Request) -> Response {
    let path = req.path().to_string();
    match path_version(&path) {
        Some(version) if !served(&path) => Problem::new(404)
            .detail(format!(
                "this HOSTRIX does not serve the API {version} there; it serves {} (/v1/…, /api/v2/…)",
                SUPPORTED_VERSIONS.join(", ")
            ))
            .extension("code", "unsupported_version")
            .extension("supported", SUPPORTED_VERSIONS.to_vec())
            .instance(path)
            .into_response(),
        _ => Problem::new(404)
            .detail(format!("there is nothing at {path}"))
            .extension("code", "not_found")
            .instance(path)
            .into_response(),
    }
}

/// The application: the routes, the shield and the error format.
pub fn app(state: ApiState) -> App {
    let mut app = App::new();
    let (per_second, burst) = state.rate_limit;
    // Behind the proxy of HOSTRIX the peer is the proxy itself: the client
    // address is the last one it added.
    let client_ip = if state.trust_proxy {
        ClientIpSource::XForwardedFor { trusted_hops: 0 }
    } else {
        ClientIpSource::Peer
    };
    let dashboard_dir = state.dashboard_dir.clone();
    app.state(state);
    app.middleware(
        ShieldBuilder::api()
            .client_ip(client_ip)
            .guard(RateLimit::new(Quota::per_second(per_second).burst(burst)))
            // A push to GitHub can weigh up to 25 MiB; the rest stays small.
            .guard(
                BodyLimit::new(1024 * 1024)
                    .route("/v1/webhooks/", hostrix_webhooks::MAX_BODY_BYTES as u64)
                    .route("/api/v2/webhooks/", hostrix_webhooks::MAX_BODY_BYTES as u64),
            )
            .build(),
    );
    // `/api/v2/…` answered by the routes of `/v1/…`.
    app.middleware(versions::V2);
    // The dashboard's files, before the routes (which never answer them).
    if let Some(dir) = dashboard_dir {
        app.middleware(dashboard::DashboardFiles::new(dir));
    }
    app.problem_details_with(|err, problem| {
        problem.extension("code", code_for_status(err.status().as_u16()))
    });
    app.on_response(|res| {
        // `/api/v2/…` said its own version already.
        if !res.headers().contains_key(VERSION_HEADER)
            && let Ok(value) = API_VERSION.parse()
        {
            res.headers_mut().insert(VERSION_HEADER, value);
        }
    });
    app.get("/health", health)
        .doc(crate::openapi::operation("GET", "/health"));
    app.get("/v1/info", info)
        .doc(crate::openapi::operation("GET", "/v1/info"));
    auth::routes(&mut app);
    access::routes(&mut app);
    organizations::routes(&mut app);
    users::routes(&mut app);
    apps::routes(&mut app);
    secrets::routes(&mut app);
    domains::routes(&mut app);
    volumes::routes(&mut app);
    needs::routes(&mut app);
    environments::routes(&mut app);
    templates::routes(&mut app);
    nodes::routes(&mut app);
    logs::routes(&mut app);
    metrics::routes(&mut app);
    incidents::routes(&mut app);
    repairs::routes(&mut app);
    status::routes(&mut app);
    alerts::routes(&mut app);
    events::routes(&mut app);
    webhooks::routes(&mut app);
    github::routes(&mut app);
    openapi::serve(&mut app);
    app.fallback(not_found);
    app
}

/// Opens the port of the API: serve it with
/// [`Server::with_graceful_shutdown`], and read the port actually opened
/// with [`Server::local_addr`].
pub async fn bind(app: App, addr: SocketAddr) -> HostrixResult<Server> {
    app.bind(addr).await.map_err(|e| {
        HostrixError::from(e).context(format!("opening the port of the API on {addr}"))
    })
}

#[cfg(test)]
mod tests;
