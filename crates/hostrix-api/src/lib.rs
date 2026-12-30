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
//! The table also says what each route leaves in the audit log ([`Audit`]):
//! every call that changes something and succeeds leaves an entry. The few
//! routes that are not a `GET` and change nothing say why, and a net under
//! the routes writes the entry one would forget (`api.change`).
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
use paquets::securite::prelude::{BodyLimit, ContentTypeGuard, Quota, RateLimit};
use paquets::securite::{ClientIp, ClientIpSource, ShieldBuilder, waf::Waf};
use paquets::vitesse::problem::Problem;
use paquets::vitesse::{
    App, BoxFuture, IntoResponse, Json, Middleware, Next, Request, Response, Server,
};
use serde::Serialize;

/// The version of the API served by this HOSTRIX.
pub const API_VERSION: &str = "v1";

/// Every version of the API this HOSTRIX serves, oldest first: `/v1/…`, and
/// `/api/v2/…` ([`versions`]).
pub const SUPPORTED_VERSIONS: &[&str] = &["v1", "v2"];

/// The header that says which version of the API answered.
pub const VERSION_HEADER: &str = "hostrix-api-version";

pub mod access;
pub mod address;
pub mod advice;
pub mod alerts;
pub mod approvals;
pub mod apps;
pub mod auth;
pub mod backups;
pub mod billing;
mod bills;
pub mod buckets;
pub mod clusters;
pub mod copies;
pub mod dashboard;
pub mod databases;
pub mod destination;
pub mod destinations;
pub mod disks;
pub mod domains;
pub mod doors;
pub mod downloads;
pub mod edge;
pub mod environments;
pub mod events;
pub mod executions;
pub mod files;
pub mod github;
pub mod hooks;
pub mod identities;
pub mod images;
pub mod incidents;
pub mod inventory;
pub mod keys;
pub mod live;
pub mod logs;
pub mod machines;
pub mod marketplace;
pub mod metrics;
pub mod needs;
pub mod network;
pub mod networks;
pub mod nodes;
pub mod oidc;
pub mod openapi;
pub mod organizations;
pub mod plugins;
pub mod provider;
pub mod push;
pub mod quorum;
pub mod recommendations;
pub mod recovery;
pub mod regions;
pub mod registries;
pub mod repairs;
pub mod reports;
pub mod repositories;
pub mod rules;
pub mod secrets;
pub mod security;
pub mod services;
pub mod setup;
pub mod shared;
pub mod status;
pub mod status_pages;
pub mod templates;
pub mod traces;
pub mod updates;
pub mod users;
pub mod variables;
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

/// What a route leaves in the audit log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audit {
    /// It only reads: nothing.
    Reads,
    /// It changes something: every call that succeeds leaves an entry.
    Writes,
    /// It is not a `GET`, yet changes nothing to keep a trace of; why.
    Nothing(&'static str),
    /// It leaves an entry only for the calls that change something; which.
    Sometimes(&'static str),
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
    /// What it leaves in the audit log.
    pub audit: Audit,
}

impl RouteSpec {
    /// The same route, known to change nothing to keep a trace of.
    const fn unaudited(mut self, why: &'static str) -> Self {
        self.audit = Audit::Nothing(why);
        self
    }

    /// The same route, which says itself which of its calls leave an entry.
    const fn audited_when(mut self, which: &'static str) -> Self {
        self.audit = Audit::Sometimes(which);
        self
    }

    /// Whether `path`, as asked, is this route.
    pub fn answers(&self, method: &str, path: &str) -> bool {
        if !self.method.eq_ignore_ascii_case(method) {
            return false;
        }
        let mut asked = path.trim_end_matches('/').split('/');
        let mut own = self.path.split('/');
        loop {
            match (own.next(), asked.next()) {
                (None, None) => return true,
                (Some(own), Some(asked)) if own.starts_with(':') => {
                    if asked.is_empty() {
                        return false;
                    }
                }
                (Some(own), Some(asked)) if own == asked => {}
                _ => return false,
            }
        }
    }
}

/// The route that answers `path`, as asked. A path said literally wins
/// over a parameter (`/v1/apps/templates` over `/v1/apps/:id`).
pub fn route_of(method: &str, path: &str) -> Option<&'static RouteSpec> {
    ROUTES
        .iter()
        .filter(|spec| spec.answers(method, path))
        .min_by_key(|spec| spec.path.matches(':').count())
}

const fn route(method: &'static str, path: &'static str, access: Access) -> RouteSpec {
    // Everything but a `GET` changes something, unless it says otherwise.
    let audit = match method.as_bytes() {
        b"GET" => Audit::Reads,
        _ => Audit::Writes,
    };
    RouteSpec {
        method,
        path,
        access,
        audit,
    }
}

/// Every route of the API and what it takes.
pub const ROUTES: &[RouteSpec] = &[
    route("GET", "/health", Access::Public),
    route("GET", "/health/leader", Access::Public),
    route("GET", "/v1/info", Access::Public),
    route("GET", "/v1/openapi.json", Access::Public),
    route("POST", "/v1/setup/look", Access::Public)
        .unaudited("it only says until when the link of the first account works"),
    route("POST", "/v1/setup", Access::Public),
    route("POST", "/v1/auth/sign-in", Access::Public),
    route("POST", "/v1/auth/oidc/start", Access::Public)
        .unaudited("it only gives the address to sign in at: `finish` is what signs in"),
    route("POST", "/v1/auth/oidc/finish", Access::Public),
    route("POST", "/v1/auth/workload", Access::Public),
    route("POST", "/v1/doors", Access::Signed),
    route("GET", "/.well-known/jwks.json", Access::Public),
    route(
        "GET",
        "/.well-known/openid-configuration",
        Access::Public,
    ),
    route("POST", "/v1/auth/sign-out", Access::Signed),
    route("GET", "/v1/me", Access::Signed),
    route("POST", "/v1/me/totp/setup", Access::Signed)
        .unaudited("it only proposes a secret: `enable` is what turns the second factor on"),
    route("POST", "/v1/me/totp/enable", Access::Signed),
    route("POST", "/v1/me/totp/disable", Access::Signed),
    route("POST", "/v1/me/recovery-codes", Access::Signed),
    route("POST", "/v1/me/password", Access::Signed),
    route("GET", "/v1/me/sessions", Access::Signed),
    route("POST", "/v1/me/sessions/end-others", Access::Signed),
    route("DELETE", "/v1/me/sessions/:id", Access::Signed),
    route("GET", "/v1/me/devices", Access::Signed),
    route("DELETE", "/v1/me/devices/:id", Access::Signed),
    route("GET", "/v1/me/push", Access::Signed),
    route("POST", "/v1/me/push", Access::Signed),
    route("POST", "/v1/me/push/test", Access::Signed)
        .unaudited("it shows a test on one's own devices"),
    route("DELETE", "/v1/me/push/:id", Access::Signed),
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
        "DELETE",
        "/v1/users/:id/identity",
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
    route(
        "GET",
        "/v1/service-accounts",
        Access::Needs(Permission::ViewUsers),
    ),
    route(
        "POST",
        "/v1/service-accounts",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "GET",
        "/v1/service-accounts/:name",
        Access::Needs(Permission::ViewUsers),
    ),
    route(
        "PATCH",
        "/v1/service-accounts/:name",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "DELETE",
        "/v1/service-accounts/:name",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "POST",
        "/v1/service-accounts/:name/keys",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "DELETE",
        "/v1/service-accounts/:name/keys/:id",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "POST",
        "/v1/service-accounts/:name/trusts",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "DELETE",
        "/v1/service-accounts/:name/trusts/:id",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "GET",
        "/v1/access-rules",
        Access::Needs(Permission::ViewUsers),
    ),
    route(
        "PUT",
        "/v1/access-rules/:name",
        Access::Needs(Permission::ManageUsers),
    ),
    route(
        "DELETE",
        "/v1/access-rules/:name",
        Access::Needs(Permission::ManageUsers),
    ),
    route("GET", "/v1/anomalies", Access::Needs(Permission::ViewAudit)),
    route(
        "PUT",
        "/v1/anomalies/:id",
        Access::Needs(Permission::LockUsers),
    ),
    route(
        "GET",
        "/v1/security-incidents",
        Access::Needs(Permission::ViewAudit),
    ),
    route(
        "POST",
        "/v1/security-incidents",
        Access::Needs(Permission::LockUsers),
    ),
    route(
        "GET",
        "/v1/security-incidents/:id",
        Access::Needs(Permission::ViewAudit),
    ),
    route(
        "POST",
        "/v1/security-incidents/:id/close",
        Access::Needs(Permission::LockUsers),
    ),
    route(
        "POST",
        "/v1/security-incidents/:id/measures/:measure",
        Access::Needs(Permission::LockUsers),
    ),
    route("GET", "/v1/compliance", Access::Needs(Permission::ViewAudit)),
    route("POST", "/v1/compliance/look", Access::Needs(Permission::ViewAudit)),
    route("GET", "/v1/audit/collection", Access::Needs(Permission::ViewAudit)),
    route("GET", "/v1/audit/regions", Access::Needs(Permission::ViewAudit)),
    route("GET", "/v1/vulnerabilities", Access::Needs(Permission::ViewApps)),
    route("GET", "/v1/apps/:id/vulnerabilities", Access::Needs(Permission::ViewApps)),
    route("POST", "/v1/apps/:id/vulnerabilities/look", Access::Needs(Permission::Deploy)),
    route("PUT", "/v1/apps/:id/vulnerabilities/waivers/:advisory", Access::Needs(Permission::ManageApps)),
    route("DELETE", "/v1/apps/:id/vulnerabilities/waivers/:advisory", Access::Needs(Permission::ManageApps)),
    route("GET", "/v1/apps/:id/builds/:build/sbom", Access::Needs(Permission::ViewApps)),
    route("GET", "/v1/apps/:id/builds/:build/provenance", Access::Needs(Permission::ViewApps)),
    route("GET", "/v1/provenance-key", Access::Needs(Permission::ViewApps)),
    route("GET", "/v1/keys", Access::Needs(Permission::ViewAudit)),
    route("POST", "/v1/keys/rotate", Access::Needs(Permission::ManageSettings)),
    route("DELETE", "/v1/keys/retired", Access::Needs(Permission::ManageSettings)),
    route("GET", "/v1/audit", Access::Needs(Permission::ViewAudit)),
    route(
        "GET",
        "/v1/audit/integrity",
        Access::Needs(Permission::ViewAudit),
    ),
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
        "/v1/apps/:id/network",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/network/reaches/:other",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/network/reaches/:other",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/network/reached-by/:other",
        Access::Needs(Permission::ManageApps),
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
        "/v1/organizations/:org/capacity",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/capacity",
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
    route("POST", "/v1/invitations/look", Access::Public)
        .unaudited("it only reads an invitation: a `POST` keeps its token out of the address"),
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
        "/v1/organizations/:org/projects/:project/variables",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PATCH",
        "/v1/organizations/:org/projects/:project/variables",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/status-pages",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/status-pages/:page",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/status-pages/:page",
        Access::Needs(Permission::ManageApps),
    ),
    route("GET", "/status/:page", Access::Public),
    route(
        "GET",
        "/v1/organizations/:org/projects/:project/secrets",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/projects/:project/secrets/:name",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/projects/:project/secrets/:name",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/organizations/:org/projects/:project/secrets/:name/revoke",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/organizations/:org/projects/:project/secrets/:name/restore",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/projects/:project/secrets/:name",
        Access::Needs(Permission::ManageSecrets),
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
    route(
        "PUT",
        "/v1/apps/:id/domains/:hostname/forward",
        Access::Needs(Permission::ManageDomains),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/domains/:hostname/forward",
        Access::Needs(Permission::ManageDomains),
    ),
    route("GET", "/v1/metrics", Access::Needs(Permission::ViewMetrics)),
    route(
        "GET",
        "/v1/metrics/live",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/apps/:id/metrics/live",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/runtimes",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/database",
        Access::Needs(Permission::ViewMetrics),
    ),
    route("GET", "/v1/status", Access::Needs(Permission::ViewApps)),
    route("GET", "/v1/incidents", Access::Needs(Permission::ViewApps)),
    route(
        "GET",
        "/v1/incidents/:id",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/incidents/:id",
        Access::Needs(Permission::Deploy),
    ),
    route("GET", "/v1/approvals", Access::Signed),
    route(
        "GET",
        "/v1/recommendations",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/recommendations/:id",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "POST",
        "/v1/recommendations/:id",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/apps/:id/environments/:env/forecast",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/apps/:id/environments/:env/estimate",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "POST",
        "/v1/capacity/simulate",
        Access::Needs(Permission::ManageSettings),
    )
    .unaudited("it only says what would happen: nothing is changed"),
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
        "PUT",
        "/v1/alerts/channels/:channel",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/alerts/channels/:channel",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/apps/:id/metrics",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/apps/:id/traffic",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "GET",
        "/v1/apps/:id/usage",
        Access::Needs(Permission::ViewMetrics),
    ),
    route("GET", "/v1/advice", Access::Needs(Permission::ViewMetrics)),
    route("GET", "/v1/report", Access::Needs(Permission::ViewMetrics)),
    route("GET", "/v1/consumption", Access::Needs(Permission::ViewMetrics)),
    route(
        "GET",
        "/v1/organizations/:org/consumption",
        Access::Needs(Permission::ViewMetrics),
    ),
    route("GET", "/v1/billing/settings", Access::Needs(Permission::ViewMetrics)),
    route("PUT", "/v1/billing/settings", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/billing/tariffs", Access::Needs(Permission::ViewMetrics)),
    route("POST", "/v1/billing/tariffs", Access::Needs(Permission::ManageOrganizations)),
    route("DELETE", "/v1/billing/tariffs/:tariff", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/billing/plans", Access::Needs(Permission::ViewMetrics)),
    route("PUT", "/v1/billing/plans/:plan", Access::Needs(Permission::ManageOrganizations)),
    route("DELETE", "/v1/billing/plans/:plan", Access::Needs(Permission::ManageOrganizations)),
    route("POST", "/v1/billing/close", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/billing/reconciliation", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/billing/invoices", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/billing/invoices/:number", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/organizations/:org/billing", Access::Needs(Permission::ViewMetrics)),
    route("GET", "/v1/organizations/:org/bill", Access::Needs(Permission::ViewMetrics)),
    route("GET", "/v1/organizations/:org/bills", Access::Needs(Permission::ViewMetrics)),
    route("GET", "/v1/organizations/:org/invoices/:number", Access::Needs(Permission::ViewMetrics)),
    route("PUT", "/v1/organizations/:org/plan", Access::Needs(Permission::ManageOrganizations)),
    route("PUT", "/v1/organizations/:org/discount", Access::Needs(Permission::ManageOrganizations)),
    route("PUT", "/v1/organizations/:org/budget", Access::Needs(Permission::ManageApps)),
    route("POST", "/v1/organizations/:org/credits", Access::Needs(Permission::ManageOrganizations)),
    route("DELETE", "/v1/organizations/:org/credits/:credit", Access::Needs(Permission::ManageOrganizations)),
    route("GET", "/v1/recovery", Access::Needs(Permission::ViewApps)),
    route(
        "GET",
        "/v1/apps/:id/recovery",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/recovery",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/environments/:env/advice",
        Access::Needs(Permission::ViewMetrics),
    ),
    route(
        "POST",
        "/v1/apps/:id/environments/:env/advice/apply",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/apps/:id/triggers",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/executions",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "POST",
        "/v1/apps/:id/executions",
        Access::Needs(Permission::Deploy),
    )
    .audited_when("a call and a workflow; the messages of a queue and the events, which programs send by the thousand, are in the history of the executions"),
    route(
        "GET",
        "/v1/apps/:id/executions/:execution",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "POST",
        "/v1/apps/:id/executions/:execution",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/apps/:id/traces",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "GET",
        "/v1/apps/:id/traces/:trace",
        Access::Needs(Permission::ViewLogs),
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
        "/v1/apps/:id/logs/live",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "GET",
        "/v1/apps/:id/logs/destination",
        Access::Needs(Permission::ViewLogs),
    ),
    route(
        "PUT",
        "/v1/apps/:id/logs/destination",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/logs/destination",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/server/logs",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/server/logs",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/server/logs",
        Access::Needs(Permission::ManageSettings),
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
        "POST",
        "/v1/apps/:id/volumes/:name/link",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "GET",
        "/v1/volumes/deleted",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/volumes/deleted/:id/give",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "DELETE",
        "/v1/volumes/deleted/:id",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/apps/:id/backups",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/backups",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/backups",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "GET",
        "/v1/apps/:id/backups/restorable",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/backups/check",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "POST",
        "/v1/apps/:id/backups/restore",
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
        "GET",
        "/v1/apps/:id/environments/:env/variables",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PATCH",
        "/v1/apps/:id/environments/:env/variables",
        Access::Needs(Permission::ManageApps),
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
        "PUT",
        "/v1/apps/:id/environments/:env/closed",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/environments/:env/closed",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "PUT",
        "/v1/apps/:id/environments/:env/password",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/environments/:env/password",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "PUT",
        "/v1/apps/:id/environments/:env/hook",
        Access::Needs(Permission::Deploy),
    ),
    route(
        "DELETE",
        "/v1/apps/:id/environments/:env/hook",
        Access::Needs(Permission::Deploy),
    ),
    route("POST", "/v1/hooks/:key", Access::Public),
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
        "/v1/edges",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/apps/:id/edge",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/apps/:id/edge/purge",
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
        "POST",
        "/v1/nodes/invitations",
        Access::Needs(Permission::ManageSettings),
    ),
    route("POST", "/v1/nodes/join", Access::Public),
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
        "PUT",
        "/v1/nodes/:name/zone",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/clusters",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/clusters",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/clusters/:cluster",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/clusters/:cluster",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/clusters/:cluster/orders",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/clusters/:cluster/orders/:order",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/uplink",
        Access::Needs(Permission::ManageSettings),
    ),
    route("GET", "/v1/machine-images", Access::Signed),
    route(
        "GET",
        "/v1/machine-hosts",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/organizations/:org/machines",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/machines/:machine",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/machines/:machine",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/machines/:machine",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/start",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/stop",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/restart",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/retry",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/machines/:machine/usage",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/machines/:machine/console",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/console",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/machines/:machine/snapshots",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/snapshots",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/machines/:machine/snapshots/:snapshot",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/machines/:machine/snapshots/:snapshot/restore",
        Access::Needs(Permission::DeleteApps),
    ),
    route("GET", "/v1/catalog", Access::Signed),
    route("GET", "/v1/catalog/:service", Access::Signed),
    route(
        "GET",
        "/v1/organizations/:org/installations",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/installations",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/installations/:installation",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/installations/:installation",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/installations/:installation/update",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/installations/:installation/rollback",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/installations/:installation/retry",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/plugin-offers",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/plugin-offers/:name",
        Access::Needs(Permission::ManagePlugins),
    ),
    route("GET", "/v1/database-engines", Access::Signed),
    route(
        "GET",
        "/v1/organizations/:org/databases",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/databases/:database",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/databases/:database",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/databases/:database",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/start",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/stop",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/restart",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/retry",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/databases/:database/apps/:app",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/databases/:database/apps/:app",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/password",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/address",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "GET",
        "/v1/organizations/:org/databases/:database/usage",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/databases/:database/backups",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/backups",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/restore",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/export",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/export/link",
        Access::Needs(Permission::ManageSecrets),
    ),
    route("GET", "/v1/downloads/:key", Access::Public),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/copy",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/import",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/update",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/databases/:database/standbys",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/databases/:database/switch",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/networks",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/networks",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/networks/:network",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/networks/:network",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/networks/:network",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/networks/:network/check",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/networks/:network/members/:machine",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/networks/:network/members/:machine",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/networks/:network/peers",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/networks/:network/peers/:peer",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/disks",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/disks",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/disks/:disk",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/disks/:disk",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/disks/:disk",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/disks/:disk/attach",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/disks/:disk/detach",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/disks/:disk/retry",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/disks/:disk/snapshots",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/disks/:disk/snapshots",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/disks/:disk/snapshots/:snapshot",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/disks/:disk/snapshots/:snapshot/restore",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/copies",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/copies/:copy",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/copies/:copy/restore",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/buckets",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/buckets",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/buckets/:bucket",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/organizations/:org/buckets/:bucket",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/buckets/:bucket",
        Access::Needs(Permission::DeleteApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/buckets/:bucket/objects",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/buckets/:bucket/objects",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/organizations/:org/buckets/:bucket/links",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "GET",
        "/v1/organizations/:org/object-keys",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/organizations/:org/object-keys",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "DELETE",
        "/v1/organizations/:org/object-keys/:key",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "GET",
        "/v1/quorum",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/quorum/servers",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/quorum/servers/:server",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/quorum/servers/:server/lead",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/regions",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/regions",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/regions/:region",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/regions/:region",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/regions/:region/drain",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/regions/:region/reintegrate",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/regions/:region/zones",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/regions/:region/zones/:zone",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/server/sign-in",
        Access::Needs(Permission::ManageOwners),
    ),
    route(
        "PUT",
        "/v1/server/sign-in",
        Access::Needs(Permission::ManageOwners),
    ),
    route(
        "DELETE",
        "/v1/server/sign-in",
        Access::Needs(Permission::ManageOwners),
    ),
    route(
        "GET",
        "/v1/server/address",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/server/address",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/server/address",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/server/domain",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/server/domain",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/server/backups",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/server/backups",
        Access::Needs(Permission::ManageOwners),
    ),
    route(
        "DELETE",
        "/v1/server/backups",
        Access::Needs(Permission::ManageOwners),
    ),
    route(
        "POST",
        "/v1/server/backups",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/server/services",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/server/services/:service",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/updates",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/updates",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/plugins",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/plugins",
        Access::Needs(Permission::ManagePlugins),
    ),
    route(
        "POST",
        "/v1/plugins/:name/enable",
        Access::Needs(Permission::ManagePlugins),
    ),
    route(
        "POST",
        "/v1/plugins/:name/disable",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/plugins/:name",
        Access::Needs(Permission::ManagePlugins),
    ),
    route(
        "POST",
        "/v1/plugin-revocations",
        Access::Needs(Permission::ManagePlugins),
    ),
    route(
        "POST",
        "/v1/apps/:id/placement",
        Access::Needs(Permission::Deploy),
    )
    .unaudited("it only plans where a release would run: nothing is placed"),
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
        "POST",
        "/v1/apps/:id/needs/keys",
        Access::Needs(Permission::ManageSecrets),
    ),
    route(
        "POST",
        "/v1/apps/:id/needs/database",
        Access::Needs(Permission::ManageSecrets),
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
        "/v1/apps/:id/nodes",
        Access::Needs(Permission::ViewApps),
    ),
    route(
        "PUT",
        "/v1/apps/:id/nodes",
        Access::Needs(Permission::ManageApps),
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
    )
    .unaudited("a ticket of one minute to follow the events: it only reads"),
    route("GET", "/v1/events", Access::Needs(Permission::ViewApps)),
    route("POST", "/v1/webhooks/github", Access::Public).audited_when(
        "a push, a pull request or a release of the repository of an application \
         (`github.push`, `github.pull_request`, `github.release`), and the App \
         installed, removed or suspended (`github.installation.*`); a ping, a delivery \
         already received or one that concerns no application changes nothing",
    ),
    route("GET", "/v1/github", Access::Needs(Permission::ManageApps)),
    route(
        "GET",
        "/v1/repositories/look",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "PUT",
        "/v1/repositories/token",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/repositories/servers",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/repositories/servers/:server",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "GET",
        "/v1/registries",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "PUT",
        "/v1/registries",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/registries/:registry",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/github/connect",
        Access::Needs(Permission::ManageSettings),
    )
    .unaudited("the form the browser sends to GitHub: nothing is connected yet"),
    route(
        "POST",
        "/v1/github/finish",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "POST",
        "/v1/github/here",
        Access::Needs(Permission::ManageSettings),
    ),
    route(
        "DELETE",
        "/v1/github",
        Access::Needs(Permission::ManageSettings),
    ),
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
    route(
        "PUT",
        "/v1/apps/:id/image",
        Access::Needs(Permission::ManageApps),
    ),
    route(
        "POST",
        "/v1/files/:id",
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
    /// What the proxy of HOSTRIX says in
    /// [`PROXY_PROOF`](hostrix_contracts::ports::PROXY_PROOF) when it publishes
    /// this API: the client address is then the one it forwards. Anyone
    /// else (an application of the server, a tunnel) is taken for itself.
    pub proxy_proof: Option<Secret<String>>,
    /// The event bus, followed by the WebSocket.
    pub events: Arc<EventBus>,
    /// The tickets of the WebSocket, for browsers.
    pub tickets: events::Tickets,
    /// The files that may be taken now.
    pub downloads: downloads::Downloads,
    /// How often the credential of a WebSocket is checked again.
    pub recheck_every: std::time::Duration,
    /// The GitHub App, when it is configured.
    pub github: Option<hostrix_github::GitHubApp>,
    /// The repositories, wherever they are.
    pub repositories: Option<repositories::Repositories>,
    /// The accounts that read private images.
    pub registries: Option<Arc<dyn registries::Accounts>>,
    /// The files sent for the applications that have no repository.
    pub sent: Option<hostrix_artifacts::sent::Sent>,
    /// The App made from the dashboard, unless the configuration has one.
    pub github_link: Option<Arc<hostrix_github::Link>>,
    /// The secret that signs the webhooks of the App of the configuration.
    pub webhook_secret: Option<Secret<String>>,
    /// The provider people may sign in with.
    pub sign_on: hostrix_oidc::Current,
    /// What keeps the one chosen from the dashboard.
    pub providers: Option<Arc<dyn provider::Providers>>,
    /// What checks the tokens of programs, once one comes.
    /// What signs who enters the applications that ask it; none without an
    /// address of its own.
    pub issuer: Option<Arc<hostrix_oidc::issuer::Issuer>>,
    /// Where the files of the keys are (`secrets/`), to list them.
    pub key_files: Option<std::path::PathBuf>,
    /// The vulnerabilities known in what runs; `None`: nobody is asked.
    pub watch: Option<hostrix_security::watch::Watch>,
    /// The security incidents.
    pub incidents: hostrix_security::incidents::Incidents,
    /// What the installation asks of itself.
    pub compliance: Option<Arc<hostrix_security::compliance::Compliance>>,
    /// What counts what is used.
    pub meter: hostrix_billing::meter::Meter,
    /// Who sends the audit log on; `None`: it stays here.
    pub forwarder: Option<Arc<hostrix_security::forward::Forwarder>>,
    workloads: Arc<std::sync::OnceLock<hostrix_oidc::workload::Workloads>>,
    /// The secrets of the applications, when the server keeps them.
    pub secrets: Option<hostrix_secrets::Vault>,
    /// The domains: verified by DNS, automatic sub-domains.
    pub domains: Option<hostrix_domains::Domains>,
    /// The persistent volumes of the applications.
    pub storage: Option<hostrix_storage::Storage>,
    /// The backups of the applications that have a policy of their own,
    /// when the server has a destination.
    pub backups: Option<hostrix_backup::AppBackups>,
    /// The nodes of the cluster, when the server has one.
    pub nodes: Option<hostrix_nodes::Registry>,
    /// The machines awaited, to be nodes.
    pub invited: Arc<nodes::Invited>,
    /// The name, or the address, the proxy of this server publishes HOSTRIX
    /// at: where its nodes join.
    pub home: Option<String>,
    /// Those that answer the visitors near them, when it has a cluster.
    pub edges: Option<hostrix_nodes::edges::Edges>,
    /// What answers before the instances, here and at the edges.
    pub proxy: Option<edge::Front>,
    /// The link with a global Control Plane, when this server is in one of
    /// its regions.
    pub uplink: Option<Arc<hostrix_nodes::uplink::Uplink>>,
    /// The other servers this one leads, when there are.
    pub quorum: Option<Arc<hostrix_quorum::quorum::Leading>>,
    /// The virtual machines, when this server makes some.
    pub compute: Option<hostrix_compute::Compute>,
    /// Their private networks.
    pub networks: Option<hostrix_network::private::Networks>,
    /// What is called of the applications without a visitor.
    pub executions: Option<hostrix_executions::Executions>,
    /// What is installed from the catalogue.
    pub marketplace: Option<hostrix_marketplace::Marketplace>,
    /// The databases of the applications, when this server runs some.
    pub databases: Option<hostrix_databases::Databases>,
    /// The buckets, when this server has some.
    pub buckets: Option<buckets::Buckets>,
    /// The copies of the disks and of the buckets, when they go somewhere.
    pub copies: Option<hostrix_backup::Copies>,
    /// What prepares the updates of HOSTRIX itself.
    pub updates: Option<updates::Updates>,
    /// The other addresses this HOSTRIX is at, beside `public_url`.
    pub also_at: Vec<String>,
    /// What keeps the channels of the alerts added from the dashboard.
    pub channels: Option<Arc<dyn alerts::Channels>>,
    /// What decides of the services of this server.
    pub services: Option<Arc<dyn services::Services>>,
    /// The external plugins, when the server holds some or may.
    pub plugins: Option<Arc<hostrix_plugins::Plugins>>,
    /// The logs of the applications.
    pub logs: Option<hostrix_logs::LogStore>,
    /// Where the logs are sent as they are written.
    pub elsewhere: Option<Arc<hostrix_logs::elsewhere::Elsewhere>>,
    /// The canary releases under way (those of the deployer).
    pub canaries: hostrix_release::canary::Canaries,
    /// What the server and its applications use.
    pub metrics: Option<std::sync::Arc<hostrix_metrics::Metrics>>,
    /// Where the runtimes are installed.
    pub runtimes: Option<hostrix_dependency::Installer>,
    /// What was checked of the database engine at start.
    pub engine: Option<hostrix_database::capabilities::Capabilities>,
    /// The requests the proxy recorded.
    pub traces: Option<hostrix_traces::Traces>,
    /// The state of the whole server.
    pub monitor: Option<std::sync::Arc<hostrix_monitor::Monitor>>,
    /// The copy of the audit log kept apart from the database.
    pub audit_copy: Option<hostrix_database::audit::archive::AuditArchive>,
    /// The internal network of the applications (that of the deployer).
    pub network: Option<hostrix_network::Network>,
    /// What repairs what goes wrong.
    pub healer: Option<std::sync::Arc<hostrix_healing::Healer>>,
    /// What recommends, and says what things would cost.
    pub advisor: Option<std::sync::Arc<hostrix_healing::Advisor>>,
    /// One writes of an incident at a time.
    pub incident_notes: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// The link that makes the first account.
    pub first_account: Option<std::sync::Arc<hostrix_auth::setup::FirstAccount>>,
    /// Who is told what happens.
    pub alerts: Option<std::sync::Arc<hostrix_alerts::Alerter>>,
    /// What tells people on their own devices.
    pub push: Option<push::Push>,
    /// The folder of the dashboard, served at `/` when set.
    pub dashboard_dir: Option<std::path::PathBuf>,
}

impl ApiState {
    /// What checks the tokens of programs.
    pub(crate) fn workloads(&self) -> HostrixResult<&hostrix_oidc::workload::Workloads> {
        if self.workloads.get().is_none() {
            let clock = self.stores.clock().clone();
            let made = hostrix_oidc::workload::Workloads::new(clock)?;
            // Two at once make the same.
            let _ = self.workloads.set(made);
        }
        let made = self.workloads.get();
        made.ok_or_else(|| HostrixError::other("what checks the programs is not there"))
    }

    /// The state over `stores`, started now.
    pub fn new(stores: Stores) -> Self {
        let started_at = stores.now();
        Self {
            auth: Auth::new(stores.clone()),
            incidents: hostrix_security::incidents::Incidents::new(stores.clone()),
            meter: hostrix_billing::meter::Meter::new(stores.clone()),
            stores,
            started_at,
            public_url: None,
            rate_limit: (20, 50),
            trust_proxy: false,
            proxy_proof: None,
            events: EventBus::new(256, 1000),
            tickets: events::Tickets::default(),
            downloads: downloads::Downloads::default(),
            recheck_every: events::RECHECK_EVERY,
            github: None,
            github_link: None,
            repositories: None,
            registries: None,
            sent: None,
            webhook_secret: None,
            sign_on: Default::default(),
            providers: None,
            issuer: None,
            key_files: None,
            watch: None,
            forwarder: None,
            compliance: None,
            workloads: Arc::default(),
            secrets: None,
            domains: None,
            storage: None,
            backups: None,
            nodes: None,
            invited: Arc::default(),
            home: None,
            edges: None,
            proxy: None,
            uplink: None,
            quorum: None,
            compute: None,
            networks: None,
            executions: None,
            marketplace: None,
            databases: None,
            buckets: None,
            copies: None,
            updates: None,
            also_at: Vec::new(),
            channels: None,
            services: None,
            plugins: None,
            logs: None,
            elsewhere: None,
            metrics: None,
            runtimes: None,
            engine: None,
            traces: None,
            canaries: Default::default(),
            monitor: None,
            audit_copy: None,
            network: None,
            healer: None,
            advisor: None,
            incident_notes: Default::default(),
            first_account: None,
            alerts: None,
            push: None,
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
    client_address(req).map(|ip| ip.to_string())
}

/// [`client_ip`], as an address.
pub(crate) fn client_address(req: &Request) -> Option<std::net::IpAddr> {
    req.get::<ClientIp>().map(|ip| ip.0).or_else(|| req.ip())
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

/// The net under the audit log: a call that changed something ([`Audit::Writes`])
/// and succeeded without an entry being written gets one all the same
/// (`api.change`, with the route and the address), and is logged as the
/// fault it is: a handler forgot its entry. In the tests of this crate, it
/// stops the test.
struct AuditNet;

impl paquets::vitesse::Middleware for AuditNet {
    fn handle(
        &'static self,
        req: Request,
        next: paquets::vitesse::Next,
    ) -> paquets::vitesse::BoxFuture<Response> {
        let Some(spec) =
            route_of(req.method().as_str(), req.path()).filter(|spec| spec.audit == Audit::Writes)
        else {
            return next.run(req);
        };
        let stores = state(&req).stores.clone();
        let (path, ip) = (req.path().to_owned(), client_ip(&req));
        Box::pin(async move {
            let before = stores.audit().head().await.ok().map(|head| head.seq);
            let res = next.run(req).await;
            let status = res.status_code();
            if !status.is_success() {
                return res;
            }
            let after = stores.audit().head().await.ok().map(|head| head.seq);
            if before.is_none() || before != after {
                return res;
            }
            // In the tests of this crate, a route that forgot its entry
            // stops the test.
            if cfg!(test) {
                panic!(
                    "{} {} answered {status} and left nothing in the audit log",
                    spec.method, spec.path
                );
            }
            unaudited_change(&stores, spec, &path, ip, status.as_u16()).await;
            res
        })
    }
}

/// Writes the entry a route forgot (`api.change`), and says so.
async fn unaudited_change(
    stores: &Stores,
    spec: &RouteSpec,
    path: &str,
    ip: Option<String>,
    status: u16,
) {
    tracing::error!(
        method = spec.method,
        route = spec.path,
        "a change was not audited by its route"
    );
    let entry = hostrix_database::audit::NewEntry::new(
        hostrix_database::audit::Actor::System("api".into()),
        "api.change",
    )
    .target(format!("{} {path}", spec.method))
    .details(serde_json::json!({ "route": spec.path, "status": status }));
    let entry = match ip {
        Some(ip) => entry.ip(ip),
        None => entry,
    };
    if let Err(e) = stores.audit().record(entry).await {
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
    /// The provider people may sign in with (`POST /v1/auth/oidc/start`), by
    /// its name.
    pub sign_in_with: Option<String>,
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
        sign_in_with: state.sign_on.get().map(|s| s.name().to_owned()),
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
/// Takes away the client address forwarded by someone who is not the proxy.
struct FromProxy {
    anyone: bool,
    proof: Option<Secret<String>>,
}

impl Middleware for FromProxy {
    fn handle(&'static self, mut req: Request, next: Next) -> BoxFuture<Response> {
        let said = req
            .headers_mut()
            .remove(hostrix_contracts::ports::PROXY_PROOF);
        let known = match (&said, &self.proof) {
            (Some(said), Some(proof)) => same(said.as_bytes(), proof.expose().as_bytes()),
            _ => false,
        };
        if !known && !self.anyone {
            req.headers_mut().remove("x-forwarded-for");
        }
        next.run(req)
    }
}

/// Whether two secrets are the same, in a time that says nothing of where
/// they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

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
    // Behind a proxy the peer is the proxy itself: the client address is the
    // last one it added, once `FromProxy` let it through.
    let client_ip = ClientIpSource::XForwardedFor { trusted_hops: 0 };
    app.middleware(FromProxy {
        anyone: state.trust_proxy,
        proof: state.proxy_proof.clone(),
    });
    let dashboard_dir = state.dashboard_dir.clone();
    // The dashboard sends one form: that which makes the App, to GitHub.
    let form_to = state.github_link.as_ref().map(|link| link.web().to_owned());
    app.state(state);
    app.middleware(hooks::Unread);
    app.middleware(
        ShieldBuilder::api()
            .client_ip(client_ip)
            .guard(RateLimit::new(Quota::per_second(per_second).burst(burst)))
            // Random, the key of a WebSocket may look like an attack.
            .guard(Waf::new().skip_headers(["sec-websocket-key"]))
            // JSON, but for the files of a project: their route checks theirs.
            .guard(
                ContentTypeGuard::json()
                    .skip("/v1/files/")
                    .skip("/api/v2/files/"),
            )
            // A push to GitHub can weigh up to 25 MiB, the files of a project more;
            // the rest stays small.
            .guard(
                BodyLimit::new(1024 * 1024)
                    .route("/v1/files/", hostrix_artifacts::sent::LARGEST)
                    .route("/api/v2/files/", hostrix_artifacts::sent::LARGEST)
                    .route("/v1/webhooks/", hostrix_webhooks::MAX_BODY_BYTES as u64)
                    .route("/api/v2/webhooks/", hostrix_webhooks::MAX_BODY_BYTES as u64),
            )
            .build(),
    );
    // `/api/v2/…` answered by the routes of `/v1/…`.
    app.middleware(versions::V2);
    // The dashboard's files, before the routes (which never answer them).
    if let Some(dir) = dashboard_dir {
        app.middleware(dashboard::DashboardFiles::new(dir, form_to.as_deref()));
    }
    // A change is answered once most of the servers have it, its entry in the
    // audit log included.
    app.middleware(quorum::Kept);
    // No change goes without an entry of the audit log.
    app.middleware(AuditNet);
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
    oidc::routes(&mut app);
    provider::routes(&mut app);
    access::routes(&mut app);
    organizations::routes(&mut app);
    shared::routes(&mut app);
    users::routes(&mut app);
    apps::routes(&mut app);
    secrets::routes(&mut app);
    variables::routes(&mut app);
    domains::routes(&mut app);
    volumes::routes(&mut app);
    backups::routes(&mut app);
    needs::routes(&mut app);
    environments::routes(&mut app);
    templates::routes(&mut app);
    nodes::routes(&mut app);
    edge::routes(&mut app);
    clusters::routes(&mut app);
    machines::routes(&mut app);
    disks::routes(&mut app);
    networks::routes(&mut app);
    copies::routes(&mut app);
    databases::routes(&mut app);
    downloads::routes(&mut app);
    marketplace::routes(&mut app);
    buckets::routes(&mut app);
    quorum::routes(&mut app);
    regions::routes(&mut app);
    updates::routes(&mut app);
    services::routes(&mut app);
    address::routes(&mut app);
    destination::routes(&mut app);
    plugins::routes(&mut app);
    network::routes(&mut app);
    destinations::routes(&mut app);
    logs::routes(&mut app);
    live::routes(&mut app);
    inventory::routes(&mut app);
    metrics::routes(&mut app);
    advice::routes(&mut app);
    recommendations::routes(&mut app);
    traces::routes(&mut app);
    recovery::routes(&mut app);
    reports::routes(&mut app);
    billing::routes(&mut app);
    bills::routes(&mut app);
    incidents::routes(&mut app);
    approvals::routes(&mut app);
    setup::routes(&mut app);
    executions::routes(&mut app);
    repairs::routes(&mut app);
    identities::routes(&mut app);
    doors::routes(&mut app);
    keys::routes(&mut app);
    security::routes(&mut app);
    rules::routes(&mut app);
    status::routes(&mut app);
    status_pages::routes(&mut app);
    alerts::routes(&mut app);
    push::routes(&mut app);
    events::routes(&mut app);
    hooks::routes(&mut app);
    webhooks::routes(&mut app);
    github::routes(&mut app);
    repositories::routes(&mut app);
    registries::routes(&mut app);
    files::routes(&mut app);
    images::routes(&mut app);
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
