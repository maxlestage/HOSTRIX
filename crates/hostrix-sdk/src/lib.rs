//! The Rust client of the HOSTRIX API.
//!
//! ```no_run
//! # async fn example() -> Result<(), hostrix_sdk::Error> {
//! use hostrix_sdk::Client;
//!
//! let mut hostrix = Client::new("https://hostrix.example.com")?;
//! hostrix.sign_in("me@example.com", "my password", None).await?;
//! for app in hostrix.apps().await? {
//!     println!("{} ({})", app.name, app.id);
//! }
//! hostrix.deploy("shop", "production", None, false).await?;
//! # Ok(())
//! # }
//! ```
//!
//! - [`Client`] speaks to one server, as one caller: signed in with a
//!   password ([`Client::sign_in`]) or holding an API token
//!   ([`Client::with_token`]);
//! - every method is one route, answering a value of [`models`];
//! - what the API refuses comes back as [`Error::Api`], with its status, its
//!   code (`not_found`, `permission_denied`, `conflict`…), what it said, and
//!   whether trying again can help;
//! - a route without a method here is reached with [`Client::request`].
//!
//! The token is sent to the server the client was made for and nowhere
//! else: redirects are not followed. A server reached without TLS is
//! refused unless it is this machine, or [`Client::insecure`] is used on
//! purpose. An application is named by its id or its name, wherever one is
//! asked; a name is always one part of the address, whatever it holds.
//!
//! Backups have no route in the API: they are made, listed and restored on
//! the server (`hostrixd --list-backups`…). How they are is in
//! [`Client::status`]: `status.of("backup")`.

use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::{Method, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub mod models;

use models::{
    AccessAsked, AccessRule, Anomaly, App, AppBackups, AppChange, AppDetail, AppEdge, AppImage,
    AppVulnerabilities, Approval, AuditCollection, AuditEntry, BackupPolicy, BroughtPlugin, Bucket,
    BucketListing, BucketSettings, Catalog, CatalogEdition, Cluster, ClusterDetail,
    ClusterEnrollment, ClusterOrder, ClusterWork, CollectedEntry, ComplianceRule, CopiesOf,
    CreatedToken, DatabaseAddress, DatabaseBackups, DatabaseEngine, DatabaseSize, DatabaseUsage,
    Deploying, Deployment, Disk, Domain, DomainChecked, Download, Edge, Enrollment,
    EnvironmentDetail, Exchanged, Execution, ExecutionQuery, FilesReceived, Health, Incident,
    IncidentDetail, IncidentQuery, Info, Installation, Installed, JoinNetwork, LogDestination,
    LogLine, LogQuery, MachineConsole, MachineHost, MachineImage, MachineSize, MachineSnapshot,
    MachineUsage, ManagedDatabase, Me, NetworkChange, NetworkChecked, NetworkWelcome, NewApp,
    NewDatabase, NewDisk, NewInstallation, NewMachine, NewNetworkPeer, NewObjectKey, Node,
    ObjectKey, ObjectLink, ObjectQuery, Organization, Plugin, PluginOffer, PluginRevocation,
    Plugins, PrivateNetwork, ProjectVariables, ProjectVariablesChanged, ProvenanceKey, Purge,
    Purged, QuorumState, QuorumTicket, Recovery, RecoveryOverview, Region, Release, Restarting,
    Restorable, RollingBack, RotatedKey, Scale, SecurityIncident, ServerKey, ServiceAccount,
    SignedIn, StartExecution, Status, Token, TokenLimits, Triggers, Trust, Updates, Uplink,
    Variables, VariablesChange, VariablesChanged, VirtualMachine, Volumes, VulnerabilityCount,
    VulnerabilityWaiver, WholeExecution, WholeInstallation,
};

/// How long an answer is waited for, unless said otherwise.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

/// What the API said when it refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The HTTP status.
    pub status: u16,
    /// What kind of refusal: `unauthenticated`, `permission_denied`,
    /// `not_found`, `invalid_input`, `conflict`, `limit_exceeded`,
    /// `unavailable`…; `unknown` when what answered is not the API.
    pub code: String,
    /// In a few words.
    pub title: String,
    /// In full.
    pub detail: Option<String>,
    /// Whether the same request may pass later.
    pub retryable: bool,
    /// The number of the request, to find it in the journal of the server.
    pub request_id: Option<String>,
}

/// What went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The address is not one the client calls.
    Address(String),
    /// The server was not reached, or did not answer in time.
    Transport(String),
    /// The API refused.
    Api(Problem),
    /// The answer is not what this version of the client reads.
    Decode(String),
}

/// The route of where the logs of `app` go, or those of all.
fn destination(app: Option<&str>) -> Vec<&str> {
    match app {
        Some(app) => vec!["v1", "apps", app, "logs", "destination"],
        None => vec!["v1", "server", "logs"],
    }
}

impl Error {
    /// What the API said, when it is the API that refused.
    pub fn problem(&self) -> Option<&Problem> {
        match self {
            Error::Api(problem) => Some(problem),
            _ => None,
        }
    }

    /// Whether the API said this does not exist (or is not shown to the
    /// caller).
    pub fn is_not_found(&self) -> bool {
        self.problem().is_some_and(|p| p.status == 404)
    }

    /// Whether what was asked goes against what is there: a name already
    /// taken, a release that is already live.
    pub fn is_conflict(&self) -> bool {
        self.problem().is_some_and(|p| p.status == 409)
    }

    /// Whether signing in takes the code of the authenticator app too: the
    /// account has two-factor authentication, and none was given.
    pub fn needs_code(&self) -> bool {
        self.problem().is_some_and(|p| p.code == "totp_required")
    }

    /// Whether the same request may pass later.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Transport(_) => true,
            Error::Api(problem) => problem.retryable,
            Error::Address(_) | Error::Decode(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Address(why) => write!(f, "the address of the server: {why}"),
            Error::Transport(why) => write!(f, "the server was not reached: {why}"),
            Error::Api(problem) => {
                write!(f, "{} ({} {})", problem.title, problem.status, problem.code)?;
                if let Some(detail) = &problem.detail {
                    write!(f, ": {detail}")?;
                }
                Ok(())
            }
            Error::Decode(why) => write!(f, "the answer of the server is not understood: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// What a call answers.
pub type Result<T> = std::result::Result<T, Error>;

/// A client of one HOSTRIX server.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: Url,
    token: Option<String>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base.as_str())
            .field("token", &self.token.as_ref().map(|_| "***"))
            .finish_non_exhaustive()
    }
}

/// No body, where a request has none.
const NOTHING: Option<&()> = None;

/// What makes a token.
fn new_token(name: &str, valid_for_days: Option<u32>, limits: &TokenLimits) -> Result<Value> {
    let mut body = serde_json::to_value(limits).map_err(|e| Error::Decode(e.to_string()))?;
    body["name"] = Value::from(name);
    if let Some(days) = valid_for_days {
        body["valid_for_days"] = Value::from(days);
    }
    Ok(body)
}

impl Client {
    /// A client of the server at `address` (`https://hostrix.example.com`).
    /// Without TLS (`http://`), only a server on this machine is accepted:
    /// anywhere else the token would travel in the clear.
    pub fn new(address: &str) -> Result<Self> {
        Self::build(address, false)
    }

    /// The same, accepting `http://` to any server. For a private network
    /// only: whoever listens on the way reads the token.
    pub fn insecure(address: &str) -> Result<Self> {
        Self::build(address, true)
    }

    fn build(address: &str, any_http: bool) -> Result<Self> {
        let mut base = Url::parse(address.trim())
            .map_err(|e| Error::Address(format!("`{address}` is not an address: {e}")))?;
        let host = base
            .host_str()
            .ok_or_else(|| Error::Address(format!("`{address}` names no server")))?
            .to_owned();
        match base.scheme() {
            "https" => {}
            "http" => {
                let local = host == "localhost"
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback());
                if !local && !any_http {
                    return Err(Error::Address(format!(
                        "`{address}` is reached without TLS: the token would travel in the \
                         clear (use https, or Client::insecure on a private network)"
                    )));
                }
            }
            other => {
                return Err(Error::Address(format!("`{other}` is not http or https")));
            }
        }
        if !base.username().is_empty() || base.password().is_some() {
            return Err(Error::Address(
                "no user or password goes in the address: sign in, or give a token".into(),
            ));
        }
        base.set_query(None);
        base.set_fragment(None);
        // Everything is asked under it.
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        let http = reqwest::Client::builder()
            .timeout(ANSWER_WITHIN)
            // The token goes to this server and nowhere it would send us.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("hostrix-sdk/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| Error::Transport(e.to_string()))?;
        Ok(Client {
            http,
            base,
            token: None,
        })
    }

    /// The same client, calling with this token: an API token
    /// (`POST /v1/tokens`) or the token of a session.
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// The same client, waiting this long for each answer (30 seconds when
    /// not said).
    pub fn with_timeout(mut self, within: Duration) -> Result<Self> {
        self.http = reqwest::Client::builder()
            .timeout(within)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("hostrix-sdk/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| Error::Transport(e.to_string()))?;
        Ok(self)
    }

    /// The address of the server.
    pub fn address(&self) -> &str {
        self.base.as_str()
    }

    /// The token it calls with, to keep it between two runs.
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// The address of a route, each part of its path written safely: a
    /// name with a `/` in it stays one part.
    fn url(&self, path: &[&str], query: &[(&str, String)]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut parts) = url.path_segments_mut() {
            parts.pop_if_empty().extend(path);
        }
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(name, value)| (*name, value.as_str())));
        }
        url
    }

    /// Sends, and answers the body as text with what kind it is.
    async fn send<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> Result<String> {
        let mut request = self.request_to(method, path, query)?;
        if let Some(body) = body {
            request = request.json(body);
        }
        Self::answered(request).await
    }

    fn request_to(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, String)],
    ) -> Result<reqwest::RequestBuilder> {
        // A name that is no name would lead to another route.
        if let Some(odd) = path.iter().find(|part| matches!(**part, "" | "." | "..")) {
            return Err(Error::Address(format!("`{odd}` names nothing")));
        }
        let mut request = self.http.request(method, self.url(path, query));
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        Ok(request)
    }

    async fn answered(request: reqwest::RequestBuilder) -> Result<String> {
        let response = request
            .send()
            .await
            .map_err(|e| Error::Transport(e.without_url().to_string()))?;
        let status = response.status();
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|id| id.to_str().ok())
            .map(str::to_owned);
        let text = response
            .text()
            .await
            .map_err(|e| Error::Transport(e.without_url().to_string()))?;
        if status.is_success() {
            return Ok(text);
        }
        let said: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let word = |name: &str| said.get(name).and_then(Value::as_str).map(str::to_owned);
        Err(Error::Api(Problem {
            status: status.as_u16(),
            code: word("code").unwrap_or_else(|| "unknown".into()),
            title: word("title").unwrap_or_else(|| {
                status
                    .canonical_reason()
                    .unwrap_or("the request was refused")
                    .to_owned()
            }),
            detail: word("detail"),
            retryable: said
                .get("retryable")
                .and_then(Value::as_bool)
                .unwrap_or(status.is_server_error()),
            request_id,
        }))
    }

    async fn call<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, String)],
        body: Option<&B>,
    ) -> Result<T> {
        let text = self.send(method, path, query, body).await?;
        serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string()))
    }

    async fn get<T: DeserializeOwned>(&self, path: &[&str], query: &[(&str, String)]) -> Result<T> {
        self.call(Method::GET, path, query, NOTHING).await
    }

    /// Any route, for what has no method here: `path` is written as in the
    /// reference (`/v1/apps/shop/secrets`), each `query` pair is added to
    /// it, `body` is sent as JSON. The answer is read as `T`
    /// (`serde_json::Value` reads anything; a route that answers nothing
    /// reads as `Value::Null`).
    pub async fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<T> {
        let method = Method::from_bytes(method.to_ascii_uppercase().as_bytes())
            .map_err(|_| Error::Address(format!("`{method}` is not a method")))?;
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let query: Vec<(&str, String)> = query
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect();
        let text = self.send(method, &parts, &query, body).await?;
        let text = if text.trim().is_empty() {
            "null"
        } else {
            &text
        };
        serde_json::from_str(text).map_err(|e| Error::Decode(e.to_string()))
    }

    // The server.

    /// Whether the server is up, without signing in.
    pub async fn health(&self) -> Result<Health> {
        self.get(&["health"], &[]).await
    }

    /// Its version and the versions of the API it speaks.
    pub async fn info(&self) -> Result<Info> {
        self.get(&["v1", "info"], &[]).await
    }

    // Who calls.

    /// Signs in with a password, and with the code of the authenticator
    /// when two-factor authentication is on. The client then calls with the
    /// session it opened.
    pub async fn sign_in(
        &mut self,
        email: &str,
        password: &str,
        code: Option<&str>,
    ) -> Result<SignedIn> {
        let mut body = serde_json::json!({ "email": email, "password": password });
        if let Some(code) = code {
            body["code"] = Value::from(code);
        }
        let opened: SignedIn = self
            .call(Method::POST, &["v1", "auth", "sign-in"], &[], Some(&body))
            .await?;
        self.token = Some(opened.token.clone());
        Ok(opened)
    }

    /// Ends the session the client calls with, and forgets its token.
    pub async fn sign_out(&mut self) -> Result<()> {
        self.send(Method::POST, &["v1", "auth", "sign-out"], &[], NOTHING)
            .await?;
        self.token = None;
        Ok(())
    }

    /// Who the caller is, and what they may do.
    pub async fn me(&self) -> Result<Me> {
        self.get(&["v1", "me"], &[]).await
    }

    /// The API tokens of the caller.
    pub async fn tokens(&self) -> Result<Vec<Token>> {
        self.get(&["v1", "tokens"], &[]).await
    }

    /// Makes an API token, ending after `valid_for_days` when given. Its
    /// value is answered only now.
    pub async fn create_token(
        &self,
        name: &str,
        valid_for_days: Option<u32>,
    ) -> Result<CreatedToken> {
        self.create_limited_token(name, valid_for_days, &TokenLimits::default())
            .await
    }

    /// The same, for a token that does less than the caller.
    pub async fn create_limited_token(
        &self,
        name: &str,
        valid_for_days: Option<u32>,
        limits: &TokenLimits,
    ) -> Result<CreatedToken> {
        let body = new_token(name, valid_for_days, limits)?;
        self.call(Method::POST, &["v1", "tokens"], &[], Some(&body))
            .await
    }

    /// Makes an API token for a device, named after it: `name`, or
    /// `name (2)`, `name (3)`… when the caller already has one of that name
    /// (two phones called the same, a device whose token was lost).
    pub async fn create_device_token(
        &self,
        name: &str,
        valid_for_days: Option<u32>,
    ) -> Result<CreatedToken> {
        let mut answer = self.create_token(name, valid_for_days).await;
        for number in 2..=20 {
            if !answer.as_ref().is_err_and(Error::is_conflict) {
                break;
            }
            answer = self
                .create_token(&format!("{name} ({number})"), valid_for_days)
                .await;
        }
        answer
    }

    /// Revokes one of the caller's tokens.
    pub async fn revoke_token(&self, id: &str) -> Result<()> {
        self.send(Method::DELETE, &["v1", "tokens", id], &[], NOTHING)
            .await
            .map(drop)
    }

    // Programs that act by themselves, and the rules of access.

    /// The service accounts.
    pub async fn service_accounts(&self) -> Result<Vec<ServiceAccount>> {
        self.get(&["v1", "service-accounts"], &[]).await
    }

    /// One of them.
    pub async fn service_account(&self, name: &str) -> Result<ServiceAccount> {
        self.get(&["v1", "service-accounts", name], &[]).await
    }

    /// Makes a service account; without a role, it may do nothing until
    /// roles are given to its address.
    pub async fn create_service_account(
        &self,
        name: &str,
        description: &str,
        role: Option<&str>,
    ) -> Result<ServiceAccount> {
        let mut body = serde_json::json!({ "name": name, "description": description });
        if let Some(role) = role {
            body["role"] = Value::from(role);
        }
        let path = ["v1", "service-accounts"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Changes what is given.
    pub async fn change_service_account(
        &self,
        name: &str,
        description: Option<&str>,
        role: Option<&str>,
        disabled: Option<bool>,
    ) -> Result<ServiceAccount> {
        let mut body = serde_json::Map::new();
        for (what, value) in [("description", description), ("role", role)] {
            if let Some(value) = value {
                body.insert(what.to_owned(), Value::from(value));
            }
        }
        if let Some(disabled) = disabled {
            body.insert("disabled".to_owned(), Value::from(disabled));
        }
        let path = ["v1", "service-accounts", name];
        self.call(Method::PATCH, &path, &[], Some(&body)).await
    }

    /// Deletes a service account, with its keys and its roles.
    pub async fn delete_service_account(&self, name: &str) -> Result<()> {
        let path = ["v1", "service-accounts", name];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// Makes a key of a service account. Its value is answered only now.
    pub async fn create_service_key(
        &self,
        account: &str,
        name: &str,
        valid_for_days: Option<u32>,
        limits: &TokenLimits,
    ) -> Result<CreatedToken> {
        let body = new_token(name, valid_for_days, limits)?;
        let path = ["v1", "service-accounts", account, "keys"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Revokes a key of a service account.
    pub async fn revoke_service_key(&self, account: &str, id: &str) -> Result<()> {
        let path = ["v1", "service-accounts", account, "keys", id];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// Lets the program `issuer` says is `subject` act as a service account.
    pub async fn trust(
        &self,
        account: &str,
        issuer: &str,
        subject: &str,
        audience: Option<&str>,
    ) -> Result<Trust> {
        let mut body = serde_json::json!({ "issuer": issuer, "subject": subject });
        if let Some(audience) = audience {
            body["audience"] = Value::from(audience);
        }
        let path = ["v1", "service-accounts", account, "trusts"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// No longer trusts it.
    pub async fn distrust(&self, account: &str, id: i64) -> Result<()> {
        let path = ["v1", "service-accounts", account, "trusts", &id.to_string()];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// A key of an hour of the service account `account`, for the token the
    /// CI or the cloud of this program signed.
    pub async fn exchange(&self, account: &str, token: &str) -> Result<Exchanged> {
        let body = serde_json::json!({ "service_account": account, "token": token });
        let path = ["v1", "auth", "workload"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// The audit log, the newest first: the actions that start with `action`,
    /// before the entry `before`, `limit` at most.
    pub async fn audit(
        &self,
        action: Option<&str>,
        before: Option<i64>,
        limit: u64,
    ) -> Result<Vec<AuditEntry>> {
        let query = audit_query(action, before, limit);
        self.get(&["v1", "audit"], &query).await
    }

    /// The same of the regions, collected here; of the server `cluster` of
    /// one, or of all.
    pub async fn collected_audit(
        &self,
        cluster: Option<&str>,
        action: Option<&str>,
        before: Option<i64>,
        limit: u64,
    ) -> Result<Vec<CollectedEntry>> {
        let mut query = audit_query(action, before, limit);
        query.extend(cluster.map(|cluster| ("cluster", cluster.to_owned())));
        self.get(&["v1", "audit", "regions"], &query).await
    }

    /// How far the audit logs were collected and sent on.
    pub async fn audit_collection(&self) -> Result<AuditCollection> {
        self.get(&["v1", "audit", "collection"], &[]).await
    }

    /// What was unusual in the audit log, the latest first; only what nobody
    /// said was expected when `open`.
    pub async fn anomalies(&self, open: bool) -> Result<Vec<Anomaly>> {
        let open = open.to_string();
        self.get(&["v1", "anomalies"], &[("open", open)]).await
    }

    /// Says whether `id` was expected.
    pub async fn answer_anomaly(&self, id: i64, expected: bool) -> Result<Anomaly> {
        let id = id.to_string();
        let body = serde_json::json!({ "expected": expected });
        self.call(Method::PUT, &["v1", "anomalies", &id], &[], Some(&body))
            .await
    }

    /// The security incidents, the latest first; only those that are not over
    /// when `open`.
    pub async fn security_incidents(&self, open: bool) -> Result<Vec<SecurityIncident>> {
        let query = [("open", open.to_string())];
        self.get(&["v1", "security-incidents"], &query).await
    }

    /// One of them.
    pub async fn security_incident(&self, id: i64) -> Result<SecurityIncident> {
        let id = id.to_string();
        self.get(&["v1", "security-incidents", &id], &[]).await
    }

    /// Opens one, about `account` (an e-mail address) when there is one.
    pub async fn open_security_incident(
        &self,
        title: &str,
        account: Option<&str>,
    ) -> Result<SecurityIncident> {
        let body = serde_json::json!({ "title": title, "account": account });
        self.call(
            Method::POST,
            &["v1", "security-incidents"],
            &[],
            Some(&body),
        )
        .await
    }

    /// Answers what could contain one: `approve`, `refuse` or `undo`.
    pub async fn answer_security_measure(
        &self,
        incident: i64,
        measure: i64,
        decision: &str,
    ) -> Result<SecurityIncident> {
        let (incident, measure) = (incident.to_string(), measure.to_string());
        let path = ["v1", "security-incidents", &incident, "measures", &measure];
        let body = serde_json::json!({ "decision": decision });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Says what one was: it is over.
    pub async fn close_security_incident(&self, id: i64, cause: &str) -> Result<SecurityIncident> {
        let id = id.to_string();
        let path = ["v1", "security-incidents", &id, "close"];
        let body = serde_json::json!({ "cause": cause });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// What the installation asks of itself, and who does not follow it.
    pub async fn compliance(&self) -> Result<Vec<ComplianceRule>> {
        self.get(&["v1", "compliance"], &[]).await
    }

    /// The same, and what changed is told and written in the audit log.
    pub async fn look_at_compliance(&self) -> Result<Vec<ComplianceRule>> {
        let path = ["v1", "compliance", "look"];
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// How many vulnerabilities each application has.
    pub async fn all_vulnerabilities(&self) -> Result<Vec<VulnerabilityCount>> {
        self.get(&["v1", "vulnerabilities"], &[]).await
    }

    /// The vulnerabilities known in what an application runs.
    pub async fn vulnerabilities(&self, app: &str) -> Result<AppVulnerabilities> {
        self.get(&["v1", "apps", app, "vulnerabilities"], &[]).await
    }

    /// Looks them up now.
    pub async fn look_vulnerabilities_up(&self, app: &str) -> Result<AppVulnerabilities> {
        let path = ["v1", "apps", app, "vulnerabilities", "look"];
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Lets an application live with a vulnerability for `days`, saying why.
    pub async fn waive_vulnerability(
        &self,
        app: &str,
        advisory: &str,
        reason: &str,
        days: i64,
    ) -> Result<VulnerabilityWaiver> {
        let path = ["v1", "apps", app, "vulnerabilities", "waivers", advisory];
        let body = serde_json::json!({ "reason": reason, "days": days });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// No longer lets it.
    pub async fn unwaive_vulnerability(&self, app: &str, advisory: &str) -> Result<()> {
        let path = ["v1", "apps", app, "vulnerabilities", "waivers", advisory];
        let _: Value = self.call(Method::DELETE, &path, &[], NOTHING).await?;
        Ok(())
    }

    /// What a build of an application is made of (CycloneDX); `current` is
    /// the one production runs.
    pub async fn build_sbom(&self, app: &str, build: &str) -> Result<Value> {
        let path = ["v1", "apps", app, "builds", build, "sbom"];
        self.get(&path, &[]).await
    }

    /// What made a build of an application (SLSA), in a signed envelope.
    pub async fn build_provenance(&self, app: &str, build: &str) -> Result<Value> {
        let path = ["v1", "apps", app, "builds", build, "provenance"];
        self.get(&path, &[]).await
    }

    /// The public key that checks it, in PEM.
    pub async fn provenance_key(&self) -> Result<ProvenanceKey> {
        self.get(&["v1", "provenance-key"], &[]).await
    }

    /// The keys of the server, by their fingerprints.
    pub async fn keys(&self) -> Result<Vec<ServerKey>> {
        self.get(&["v1", "keys"], &[]).await
    }

    /// Ends the replacement of the authority of the nodes without those still
    /// awaited: they are to be revoked and registered again.
    pub async fn leave_awaited_nodes(&self) -> Result<RotatedKey> {
        let body = serde_json::json!({ "key": "nodes", "leave": true });
        let path = ["v1", "keys", "rotate"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Replaces the key `secrets`, `identities` or `nodes`.
    pub async fn rotate_key(&self, key: &str) -> Result<RotatedKey> {
        let body = serde_json::json!({ "key": key });
        let path = ["v1", "keys", "rotate"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Forgets the master keys replaced, for one that leaked: the secrets of
    /// a backup made with one of them open no more. Their ids.
    pub async fn forget_retired_keys(&self) -> Result<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct Gone {
            forgotten: Vec<String>,
        }
        let path = ["v1", "keys", "retired"];
        let gone: Gone = self.call(Method::DELETE, &path, &[], NOTHING).await?;
        Ok(gone.forgotten)
    }

    /// The rules of access.
    pub async fn access_rules(&self) -> Result<Vec<AccessRule>> {
        self.get(&["v1", "access-rules"], &[]).await
    }

    /// Writes one.
    pub async fn set_access_rule(&self, name: &str, asked: &AccessAsked) -> Result<AccessRule> {
        let path = ["v1", "access-rules", name];
        self.call(Method::PUT, &path, &[], Some(asked)).await
    }

    /// Removes one.
    pub async fn delete_access_rule(&self, name: &str) -> Result<()> {
        let path = ["v1", "access-rules", name];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    // Applications.

    /// The applications the caller may see.
    pub async fn apps(&self) -> Result<Vec<App>> {
        self.get(&["v1", "apps"], &[]).await
    }

    /// One application, with its environments and its domains.
    pub async fn app(&self, app: &str) -> Result<AppDetail> {
        self.get(&["v1", "apps", app], &[]).await
    }

    /// Makes an application.
    pub async fn create_app(&self, new: &NewApp) -> Result<App> {
        self.call(Method::POST, &["v1", "apps"], &[], Some(new))
            .await
    }

    /// Deploys an application from `image` from now on.
    pub async fn set_image(&self, app: &str, image: &AppImage) -> Result<App> {
        self.call(Method::PUT, &["v1", "apps", app, "image"], &[], Some(image))
            .await
    }

    /// Sends the files of an application that has no repository, as an archive
    /// (`.zip`, `.tar.gz`) or as one page: it is deployed from them after that,
    /// and nothing is deployed yet.
    pub async fn send_files(
        &self,
        app: &str,
        name: &str,
        content: Vec<u8>,
    ) -> Result<FilesReceived> {
        let file = reqwest::multipart::Part::bytes(content).file_name(name.to_owned());
        let request = self
            .request_to(Method::POST, &["v1", "files", app], &[])?
            // A slow line has the time it needs.
            .timeout(Duration::from_secs(3600))
            .multipart(reqwest::multipart::Form::new().part("file", file));
        let text = Self::answered(request).await?;
        serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string()))
    }

    /// Changes an application.
    pub async fn update_app(&self, app: &str, change: &AppChange) -> Result<App> {
        self.call(Method::PATCH, &["v1", "apps", app], &[], Some(change))
            .await
    }

    /// Deletes an application, with everything it has. `name` is its name,
    /// said again: the API deletes nothing without it.
    pub async fn delete_app(&self, app: &str, name: &str) -> Result<()> {
        self.send(
            Method::DELETE,
            &["v1", "apps", app],
            &[("confirm", name.to_owned())],
            NOTHING,
        )
        .await
        .map(drop)
    }

    /// Starts the instances of its production again, one after the other.
    pub async fn restart(&self, app: &str) -> Result<Restarting> {
        self.call(Method::POST, &["v1", "apps", app, "restart"], &[], NOTHING)
            .await
    }

    // Its own backups.

    /// The backups an application has of its own: its policy, how they go,
    /// and those kept.
    pub async fn app_backups(&self, app: &str) -> Result<AppBackups> {
        self.get(&["v1", "apps", app, "backups"], &[]).await
    }

    /// Sets how an application is backed up: how often, what is kept, on
    /// which destinations.
    pub async fn set_backup_policy(&self, app: &str, policy: &BackupPolicy) -> Result<AppBackups> {
        self.call(
            Method::PUT,
            &["v1", "apps", app, "backups"],
            &[],
            Some(policy),
        )
        .await
    }

    /// Backs an application up now, in the background; follow it with
    /// [`Client::app_backups`].
    pub async fn back_up_app(&self, app: &str) -> Result<AppBackups> {
        self.call(Method::POST, &["v1", "apps", app, "backups"], &[], NOTHING)
            .await
    }

    /// The backups an application can be restored from: its own, and those
    /// of the whole server.
    pub async fn restorable(&self, app: &str) -> Result<Vec<Restorable>> {
        self.get(&["v1", "apps", app, "backups", "restorable"], &[])
            .await
    }

    /// Restores a backup of an application aside (its last one when not
    /// said), in the background, to know that it can be: which one.
    pub async fn check_app_backup(&self, app: &str, backup: Option<&str>) -> Result<String> {
        #[derive(serde::Deserialize)]
        struct Begun {
            backup: String,
        }
        let begun: Begun = self
            .call(
                Method::POST,
                &["v1", "apps", app, "backups", "check"],
                &[],
                Some(&serde_json::json!({ "backup": backup })),
            )
            .await?;
        Ok(begun.backup)
    }

    /// Brings the volumes of an application back from `backup`, or only
    /// `volume`, in the background; what they replace is backed up first.
    /// `name` is its name said again: the API replaces nothing without it.
    pub async fn restore_app(
        &self,
        app: &str,
        backup: &str,
        volume: Option<&str>,
        name: &str,
    ) -> Result<AppBackups> {
        self.call(
            Method::POST,
            &["v1", "apps", app, "backups", "restore"],
            &[],
            Some(&serde_json::json!({ "backup": backup, "volume": volume, "confirm": name })),
        )
        .await
    }

    /// The version of HOSTRIX that runs, and its last update prepared: the
    /// backup made first, each node of the cluster.
    pub async fn updates(&self) -> Result<Updates> {
        self.get(&["v1", "updates"], &[]).await
    }

    /// What is built in, the external plugins installed, the packages
    /// waiting on the server and what is revoked.
    pub async fn plugins(&self) -> Result<Plugins> {
        self.get(&["v1", "plugins"], &[]).await
    }

    /// Installs the package `digest`, waiting on the server, approving
    /// `permissions`: all those it asks for, as they were read. `older`
    /// accepts a version before the one installed.
    pub async fn install_plugin(
        &self,
        digest: &str,
        permissions: &[String],
        older: bool,
    ) -> Result<Plugin> {
        self.call(
            Method::POST,
            &["v1", "plugins"],
            &[],
            Some(
                &serde_json::json!({ "digest": digest, "permissions": permissions, "older": older }),
            ),
        )
        .await
    }

    /// Lets a plugin run again.
    pub async fn enable_plugin(&self, name: &str) -> Result<Plugin> {
        self.call(
            Method::POST,
            &["v1", "plugins", name, "enable"],
            &[],
            NOTHING,
        )
        .await
    }

    /// Stops a plugin, at once.
    pub async fn disable_plugin(&self, name: &str) -> Result<Plugin> {
        self.call(
            Method::POST,
            &["v1", "plugins", name, "disable"],
            &[],
            NOTHING,
        )
        .await
    }

    /// Stops a plugin and deletes its package.
    pub async fn remove_plugin(&self, name: &str) -> Result<()> {
        self.send(Method::DELETE, &["v1", "plugins", name], &[], NOTHING)
            .await
            .map(drop)
    }

    /// Never lets `what` run again there: `key:<64 hexadecimal digits>`,
    /// `plugin:<name>` or `version:<name>@<version>`.
    pub async fn revoke_plugin(&self, what: &str, reason: &str) -> Result<PluginRevocation> {
        self.call(
            Method::POST,
            &["v1", "plugin-revocations"],
            &[],
            Some(&serde_json::json!({ "what": what, "reason": reason })),
        )
        .await
    }

    /// What would be lost of the server and of each application, and how
    /// long it would take to be back.
    pub async fn recovery(&self) -> Result<RecoveryOverview> {
        self.get(&["v1", "recovery"], &[]).await
    }

    /// The same, of one application.
    pub async fn app_recovery(&self, app: &str) -> Result<Recovery> {
        self.get(&["v1", "apps", app, "recovery"], &[]).await
    }

    /// Says what may be lost of an application, in hours, and how long a
    /// restore may take, in minutes: 0 is no objective, `None` is as the
    /// server says.
    pub async fn set_app_recovery(
        &self,
        app: &str,
        rpo_hours: Option<u32>,
        rto_minutes: Option<u32>,
    ) -> Result<Recovery> {
        self.call(
            Method::PUT,
            &["v1", "apps", app, "recovery"],
            &[],
            Some(&serde_json::json!({ "rpo_hours": rpo_hours, "rto_minutes": rto_minutes })),
        )
        .await
    }

    // Deployments.

    /// The environments of an application, with their settings.
    pub async fn environments(&self, app: &str) -> Result<Vec<EnvironmentDetail>> {
        self.get(&["v1", "apps", app, "environments"], &[]).await
    }

    /// Deploys an environment: `commit` (40 hexadecimal characters), or the
    /// head of its branch. The deployment is queued; follow it with
    /// [`Client::deployments`].
    pub async fn deploy(
        &self,
        app: &str,
        environment: &str,
        commit: Option<&str>,
        rebuild: bool,
    ) -> Result<Deploying> {
        let mut body = serde_json::json!({ "rebuild": rebuild });
        if let Some(commit) = commit {
            body["commit"] = commit.into();
        }
        self.call(
            Method::POST,
            &["v1", "apps", app, "environments", environment, "deploy"],
            &[],
            Some(&body),
        )
        .await
    }

    /// The last deployments of an application, the newest first.
    pub async fn deployments(&self, app: &str, limit: Option<u32>) -> Result<Vec<Deployment>> {
        self.get(&["v1", "apps", app, "deployments"], &limited(limit))
            .await
    }

    /// The releases of its production, the newest first.
    pub async fn releases(&self, app: &str, limit: Option<u32>) -> Result<Vec<Release>> {
        self.get(&["v1", "apps", app, "releases"], &limited(limit))
            .await
    }

    /// Goes back to the release before the one live, or to `version`.
    /// `force` goes back even over what would otherwise hold it (a
    /// migration that cannot be undone).
    pub async fn rollback(
        &self,
        app: &str,
        version: Option<u32>,
        force: bool,
    ) -> Result<RollingBack> {
        let mut body = serde_json::json!({});
        if let Some(version) = version {
            body["version"] = Value::from(version);
        }
        if force {
            body["force"] = Value::from(true);
        }
        self.call(
            Method::POST,
            &["v1", "apps", app, "rollback"],
            &[],
            Some(&body),
        )
        .await
    }

    /// Gives an environment more or fewer instances, memory or CPU; what
    /// is `None` in `scale` stays as it is.
    pub async fn scale(&self, app: &str, environment: &str, scale: &Scale) -> Result<Scale> {
        self.call(
            Method::POST,
            &["v1", "apps", app, "environments", environment, "scale"],
            &[],
            Some(scale),
        )
        .await
    }

    /// Closes an environment for works: its visitors read `message` (nothing:
    /// what HOSTRIX says by itself), its people still come in.
    pub async fn close_site(
        &self,
        app: &str,
        environment: &str,
        message: &str,
    ) -> Result<models::ClosedSite> {
        self.call(
            Method::PUT,
            &["v1", "apps", app, "environments", environment, "closed"],
            &[],
            Some(&serde_json::json!({ "message": message })),
        )
        .await
    }

    /// Opens it again.
    pub async fn open_site(&self, app: &str, environment: &str) -> Result<()> {
        let path = ["v1", "apps", app, "environments", environment, "closed"];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// Asks the visitors of an environment for `password`: whoever knows it
    /// comes in, without an account.
    pub async fn lock_site(
        &self,
        app: &str,
        environment: &str,
        password: &str,
    ) -> Result<models::LockedSite> {
        self.call(
            Method::PUT,
            &["v1", "apps", app, "environments", environment, "password"],
            &[],
            Some(&serde_json::json!({ "password": password })),
        )
        .await
    }

    /// Asks them for none any more.
    pub async fn unlock_site(&self, app: &str, environment: &str) -> Result<()> {
        let path = ["v1", "apps", app, "environments", environment, "password"];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// Gives the address another service calls to have an environment built
    /// and deployed again; the one before leads nowhere any more.
    pub async fn add_deploy_hook(
        &self,
        app: &str,
        environment: &str,
    ) -> Result<models::DeployHook> {
        let path = ["v1", "apps", app, "environments", environment, "hook"];
        self.call(Method::PUT, &path, &[], NOTHING).await
    }

    /// Takes it back.
    pub async fn remove_deploy_hook(&self, app: &str, environment: &str) -> Result<()> {
        let path = ["v1", "apps", app, "environments", environment, "hook"];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// The variables of an environment written in HOSTRIX: the secrets
    /// without their value.
    pub async fn variables(&self, app: &str, environment: &str) -> Result<Variables> {
        self.get(
            &["v1", "apps", app, "environments", environment, "variables"],
            &[],
        )
        .await
    }

    /// Changes some of them.
    pub async fn change_variables(
        &self,
        app: &str,
        environment: &str,
        change: &VariablesChange,
    ) -> Result<VariablesChanged> {
        self.call(
            Method::PATCH,
            &["v1", "apps", app, "environments", environment, "variables"],
            &[],
            Some(change),
        )
        .await
    }

    /// The variables that a project gives to all its applications: the
    /// secrets without their value.
    pub async fn project_variables(
        &self,
        organization: &str,
        project: &str,
    ) -> Result<ProjectVariables> {
        let path = ["v1", "organizations", organization, "projects", project];
        self.get(&[&path[..], &["variables"]].concat(), &[]).await
    }

    /// Changes some of them.
    pub async fn change_project_variables(
        &self,
        organization: &str,
        project: &str,
        change: &VariablesChange,
    ) -> Result<ProjectVariablesChanged> {
        let path = ["v1", "organizations", organization, "projects", project];
        let path = [&path[..], &["variables"]].concat();
        self.call(Method::PATCH, &path, &[], Some(change)).await
    }

    // What HOSTRIX calls of an application without a visitor.

    /// What starts its executions, as its release in production says.
    pub async fn triggers(&self, app: &str) -> Result<Triggers> {
        self.get(&["v1", "apps", app, "triggers"], &[]).await
    }

    /// Its executions, the newest first.
    pub async fn executions(&self, app: &str, which: &ExecutionQuery) -> Result<Vec<Execution>> {
        let mut query = Vec::new();
        for (name, value) in [
            ("state", &which.state),
            ("source", &which.source),
            ("name", &which.name),
            ("before", &which.before),
        ] {
            if let Some(value) = value {
                query.push((name, value.clone()));
            }
        }
        if let Some(limit) = which.limit {
            query.push(("limit", limit.to_string()));
        }
        self.get(&["v1", "apps", app, "executions"], &query).await
    }

    /// One execution, with what was sent and answered, and its steps.
    pub async fn execution(&self, app: &str, id: &str) -> Result<WholeExecution> {
        self.get(&["v1", "apps", app, "executions", id], &[]).await
    }

    /// Has HOSTRIX call an application, without waiting for what it
    /// answers: a path, a message for a queue, a workflow or an event.
    pub async fn start_execution(
        &self,
        app: &str,
        start: &StartExecution,
    ) -> Result<Vec<Execution>> {
        self.call(
            Method::POST,
            &["v1", "apps", app, "executions"],
            &[],
            Some(start),
        )
        .await
    }

    /// Asks an execution to `retry` or to `cancel`.
    pub async fn change_execution(&self, app: &str, id: &str, order: &str) -> Result<Execution> {
        self.call(
            Method::POST,
            &["v1", "apps", app, "executions", id],
            &[],
            Some(&serde_json::json!({ "do": order })),
        )
        .await
    }

    // Logs.

    /// The lines an application wrote, the oldest first.
    pub async fn logs(&self, app: &str, which: &LogQuery) -> Result<Vec<LogLine>> {
        let mut query = Vec::new();
        if let Some(text) = &which.contains {
            query.push(("q", text.clone()));
        }
        if let Some(instance) = &which.instance {
            query.push(("instance", instance.clone()));
        }
        if let Some(since) = which.since {
            query.push(("since", moment(since)));
        }
        if let Some(until) = which.until {
            query.push(("until", moment(until)));
        }
        if let Some(after) = which.after {
            query.push(("after", after.to_string()));
        }
        if let Some(limit) = which.limit {
            query.push(("limit", limit.to_string()));
        }
        self.get(&["v1", "apps", app, "logs"], &query).await
    }

    /// Where the logs of an application go as they are written, or, without
    /// one, those of all of them.
    pub async fn log_destination(&self, app: Option<&str>) -> Result<LogDestination> {
        self.get(&destination(app), &[]).await
    }

    /// Sends them to `address`, opened by `headers`, from now on: once it
    /// took a test.
    pub async fn send_logs(
        &self,
        app: Option<&str>,
        address: &str,
        headers: &std::collections::BTreeMap<String, String>,
    ) -> Result<LogDestination> {
        let body = serde_json::json!({ "address": address, "headers": headers });
        self.call(Method::PUT, &destination(app), &[], Some(&body))
            .await
    }

    /// Sends them there no longer.
    pub async fn keep_logs_here(&self, app: Option<&str>) -> Result<LogDestination> {
        self.call(Method::DELETE, &destination(app), &[], NOTHING)
            .await
    }

    /// Waits up to `wait_secs` for lines after the line numbered `after`,
    /// and answers them (none when nothing was written meanwhile). Called
    /// in a loop with the number of the last line read, it follows the
    /// logs.
    pub async fn follow_logs(&self, app: &str, after: u64, wait_secs: u32) -> Result<Vec<LogLine>> {
        self.get(
            &["v1", "apps", app, "logs", "follow"],
            &[
                ("after", after.to_string()),
                ("wait", wait_secs.to_string()),
            ],
        )
        .await
    }

    // Monitoring.

    /// How the server and everything on it are: applications,
    /// certificates, backups, disk, nodes.
    pub async fn status(&self) -> Result<Status> {
        self.get(&["v1", "status"], &[]).await
    }

    /// What went wrong lately, the newest first.
    pub async fn incidents(&self, which: &IncidentQuery) -> Result<Vec<Incident>> {
        let mut query = Vec::new();
        if let Some(app) = &which.app {
            query.push(("app", app.clone()));
        }
        if which.open {
            query.push(("open", "true".to_owned()));
        }
        if let Some(limit) = which.limit {
            query.push(("limit", limit.to_string()));
        }
        self.get(&["v1", "incidents"], &query).await
    }

    /// One incident, with what was seen, said and done of it.
    pub async fn incident(&self, id: i64) -> Result<IncidentDetail> {
        self.get(&["v1", "incidents", &id.to_string()], &[]).await
    }

    /// Sees to an incident (`take`), no longer does (`release`), or says
    /// something of it (`note`).
    pub async fn act_on_incident(
        &self,
        id: i64,
        action: &str,
        text: &str,
    ) -> Result<IncidentDetail> {
        let id = id.to_string();
        let body = serde_json::json!({ "action": action, "text": text });
        self.call(Method::POST, &["v1", "incidents", &id], &[], Some(&body))
            .await
    }

    /// What waits for the answer of who asks, what expires first coming
    /// first.
    pub async fn approvals(&self) -> Result<Vec<Approval>> {
        self.get(&["v1", "approvals"], &[]).await
    }

    /// The processor, memory, disk and network of the server over a window
    /// (`15m`, `1h` or `24h`), as the reference describes them.
    pub async fn metrics(&self, over: Option<&str>) -> Result<Value> {
        self.get(&["v1", "metrics"], &window(over)).await
    }

    /// What the instances of an application use, over a window (`15m`,
    /// `1h` or `24h`).
    pub async fn app_metrics(&self, app: &str, over: Option<&str>) -> Result<Value> {
        self.get(&["v1", "apps", app, "metrics"], &window(over))
            .await
    }

    /// The requests of an application as the proxy saw them, over a window
    /// (`15m`, `1h` or `24h`): rate, errors, time to answer.
    pub async fn traffic(&self, app: &str, over: Option<&str>) -> Result<Value> {
        self.get(&["v1", "apps", app, "traffic"], &window(over))
            .await
    }

    /// What an application used over the last `days`, by day.
    pub async fn usage(&self, app: &str, days: Option<u32>) -> Result<Value> {
        let query: Vec<(&str, String)> = days.iter().map(|d| ("days", d.to_string())).collect();
        self.get(&["v1", "apps", app, "usage"], &query).await
    }

    /// What was used over `period`, by an organisation, or by the whole
    /// installation when none is said.
    pub async fn consumption(
        &self,
        organization: Option<&str>,
        period: &models::Period,
    ) -> Result<models::Consumption> {
        let query = period.query();
        match organization {
            Some(name) => {
                let path = ["v1", "organizations", name, "consumption"];
                self.get(&path, &query).await
            }
            None => self.get(&["v1", "consumption"], &query).await,
        }
    }

    /// What HOSTRIX recommends, the newest first: those to answer, or
    /// (`all`) those of before too.
    pub async fn recommendations(
        &self,
        all: bool,
        limit: Option<u32>,
    ) -> Result<Vec<models::Recommendation>> {
        let mut query = Vec::new();
        if all {
            query.push(("state", "all".to_owned()));
        }
        query.extend(limit.map(|limit| ("limit", limit.to_string())));
        self.get(&["v1", "recommendations"], &query).await
    }

    /// One recommendation.
    pub async fn recommendation(&self, id: i64) -> Result<models::Recommendation> {
        self.get(&["v1", "recommendations", &id.to_string()], &[])
            .await
    }

    /// Approves `read` as it was read: refused if it changed since.
    pub async fn approve_recommendation(
        &self,
        read: &models::Recommendation,
        note: Option<&str>,
    ) -> Result<models::Recommendation> {
        let body = serde_json::json!({
            "decision": "approve", "conditions": read.conditions, "note": note,
        });
        let path = ["v1", "recommendations", &read.id.to_string()];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Refuses the recommendation `id`.
    pub async fn refuse_recommendation(
        &self,
        id: i64,
        note: Option<&str>,
    ) -> Result<models::Recommendation> {
        let body = serde_json::json!({ "decision": "refuse", "note": note });
        let path = ["v1", "recommendations", &id.to_string()];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Where what an environment takes is going: its memory, then its CPU.
    pub async fn forecast(&self, app: &str, environment: &str) -> Result<Vec<models::Outlook>> {
        let path = ["v1", "apps", app, "environments", environment, "forecast"];
        self.get(&path, &[]).await
    }

    /// What an environment would cost with these; those not said are left as
    /// they are.
    pub async fn estimate(
        &self,
        app: &str,
        environment: &str,
        with: &models::Scale,
    ) -> Result<models::Estimate> {
        let mut query = Vec::new();
        query.extend(with.instances.map(|n| ("instances", n.to_string())));
        query.extend(with.memory_mib.map(|n| ("memory_mib", n.to_string())));
        query.extend(with.cpu_millis.map(|n| ("cpu_millis", n.to_string())));
        let path = ["v1", "apps", app, "environments", environment, "estimate"];
        self.get(&path, &query).await
    }

    /// What `scenario` would change; no node is touched.
    pub async fn simulate_capacity(
        &self,
        scenario: &models::Scenario,
    ) -> Result<models::Simulated> {
        let path = ["v1", "capacity", "simulate"];
        self.call(Method::POST, &path, &[], Some(scenario)).await
    }

    /// Who bills, in what, and with which taxes.
    pub async fn billing_settings(&self) -> Result<models::BillingSettings> {
        self.get(&["v1", "billing", "settings"], &[]).await
    }

    /// Changes it: all of it.
    pub async fn set_billing_settings(
        &self,
        settings: &models::BillingSettings,
    ) -> Result<models::BillingSettings> {
        let path = ["v1", "billing", "settings"];
        self.call(Method::PUT, &path, &[], Some(settings)).await
    }

    /// The prices there were, are and will be.
    pub async fn tariffs(&self) -> Result<Vec<models::Tariff>> {
        self.get(&["v1", "billing", "tariffs"], &[]).await
    }

    /// New prices, from `since` on (`2026-11-01`; today when not said).
    pub async fn add_tariff(
        &self,
        since: Option<&str>,
        rates: &models::Rates,
        kinds: &std::collections::BTreeMap<String, models::Rates>,
    ) -> Result<models::Tariff> {
        let body = serde_json::json!({ "since": since, "rates": rates, "kinds": kinds });
        let path = ["v1", "billing", "tariffs"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Takes back prices that do not apply yet.
    pub async fn delete_tariff(&self, id: i64) -> Result<()> {
        let path = ["v1", "billing", "tariffs", &id.to_string()];
        let done = self.send(Method::DELETE, &path, &[], NOTHING);
        done.await.map(drop)
    }

    /// What an organisation may subscribe to.
    pub async fn plans(&self) -> Result<Vec<models::Plan>> {
        self.get(&["v1", "billing", "plans"], &[]).await
    }

    /// Makes a plan, or changes it for who subscribes from now on.
    pub async fn set_plan(&self, plan: &models::Plan) -> Result<models::Plan> {
        let body = serde_json::json!({
            "description": plan.description,
            "monthly": plan.monthly,
            "included": plan.included,
        });
        let path = ["v1", "billing", "plans", &plan.name];
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Offers a plan no more: who has it keeps it.
    pub async fn delete_plan(&self, name: &str) -> Result<()> {
        let path = ["v1", "billing", "plans", name];
        let done = self.send(Method::DELETE, &path, &[], NOTHING);
        done.await.map(drop)
    }

    /// Closes a month (`2026-11`) for every organisation: the numbers of the
    /// invoices made.
    pub async fn close_month(&self, month: &str) -> Result<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct Closed {
            invoices: Vec<String>,
        }
        let body = serde_json::json!({ "month": month });
        let path = ["v1", "billing", "close"];
        let closed: Closed = self.call(Method::POST, &path, &[], Some(&body)).await?;
        Ok(closed.invoices)
    }

    /// Compares what was counted in a month; the one under way when not
    /// said.
    pub async fn reconciliation(&self, month: Option<&str>) -> Result<models::Reconciliation> {
        let query: Vec<_> = month.iter().map(|m| ("month", (*m).to_owned())).collect();
        self.get(&["v1", "billing", "reconciliation"], &query).await
    }

    /// How `organization` is billed.
    pub async fn billing(&self, organization: &str) -> Result<models::Billing> {
        let path = ["v1", "organizations", organization, "billing"];
        self.get(&path, &[]).await
    }

    /// What a month costs `organization`; the one under way when not said.
    pub async fn bill(&self, organization: &str, month: Option<&str>) -> Result<models::Bill> {
        let query: Vec<_> = month.iter().map(|m| ("month", (*m).to_owned())).collect();
        let path = ["v1", "organizations", organization, "bill"];
        self.get(&path, &query).await
    }

    /// The last months of `organization`, the newest first.
    pub async fn bills(
        &self,
        organization: &str,
        months: Option<u32>,
    ) -> Result<Vec<models::BillMonth>> {
        let query: Vec<_> = months.iter().map(|m| ("months", m.to_string())).collect();
        let path = ["v1", "organizations", organization, "bills"];
        self.get(&path, &query).await
    }

    /// The invoices of every organisation, the newest first; of a month
    /// (`2026-11`) when it is said.
    pub async fn invoices(&self, month: Option<&str>) -> Result<Vec<models::Invoice>> {
        let query: Vec<_> = month.iter().map(|m| ("month", (*m).to_owned())).collect();
        self.get(&["v1", "billing", "invoices"], &query).await
    }

    /// An invoice as a text to keep: `format` is `json`, `csv`, `markdown`
    /// or `html`. Without its organisation, it takes to manage them all.
    pub async fn invoice(
        &self,
        organization: Option<&str>,
        number: &str,
        format: &str,
    ) -> Result<String> {
        let query = [("format", format.to_owned())];
        let path = match organization {
            Some(of) => vec!["v1", "organizations", of, "invoices", number],
            None => vec!["v1", "billing", "invoices", number],
        };
        self.send(Method::GET, &path, &query, NOTHING).await
    }

    /// Subscribes `organization` to a plan, or to none, from a month on
    /// (`2026-11`): the one under way for a first plan, else the next one.
    pub async fn subscribe(
        &self,
        organization: &str,
        plan: Option<&str>,
        since: Option<&str>,
    ) -> Result<models::Billing> {
        let body = serde_json::json!({ "plan": plan, "since": since });
        let path = ["v1", "organizations", organization, "plan"];
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Takes `percent` off what `organization` pays, from a month to
    /// another, both included; 0: nothing any more.
    pub async fn set_discount(
        &self,
        organization: &str,
        percent: i64,
        reason: &str,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<models::Billing> {
        let body = serde_json::json!({
            "percent": percent, "reason": reason, "since": since, "until": until,
        });
        let path = ["v1", "organizations", organization, "discount"];
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// What `organization` means to spend a month at most: it is told of,
    /// nothing stops.
    pub async fn set_budget(
        &self,
        organization: &str,
        amount: Option<i64>,
    ) -> Result<models::Billing> {
        let body = serde_json::json!({ "amount": amount });
        let path = ["v1", "organizations", organization, "budget"];
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Gives a credit to `organization`, worth something until `expires`
    /// (`2026-12-31`), or for good.
    pub async fn give_credit(
        &self,
        organization: &str,
        amount: i64,
        reason: &str,
        expires: Option<&str>,
    ) -> Result<models::Credit> {
        let body = serde_json::json!({ "amount": amount, "reason": reason, "expires": expires });
        let path = ["v1", "organizations", organization, "credits"];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Takes back what is left of a credit.
    pub async fn take_credit_back(&self, organization: &str, id: i64) -> Result<()> {
        let id = id.to_string();
        let path = ["v1", "organizations", organization, "credits", &id];
        let done = self.send(Method::DELETE, &path, &[], NOTHING);
        done.await.map(drop)
    }

    /// The report of the last `days`: what each application used, and the
    /// incidents.
    pub async fn report(&self, days: Option<u32>) -> Result<Value> {
        let query: Vec<(&str, String)> = days.iter().map(|d| ("days", d.to_string())).collect();
        self.get(&["v1", "report"], &query).await
    }

    /// The same report as a text to keep: `format` is `markdown` or `csv`;
    /// with `csv`, `section` is `apps` or `incidents`.
    pub async fn report_text(
        &self,
        days: Option<u32>,
        format: &str,
        section: Option<&str>,
    ) -> Result<String> {
        let mut query = vec![("format", format.to_owned())];
        if let Some(days) = days {
            query.push(("days", days.to_string()));
        }
        if let Some(section) = section {
            query.push(("section", section.to_owned()));
        }
        self.send(Method::GET, &["v1", "report"], &query, NOTHING)
            .await
    }

    // Domains.

    /// The domains of an application.
    pub async fn domains(&self, app: &str) -> Result<Vec<Domain>> {
        self.get(&["v1", "apps", app, "domains"], &[]).await
    }

    /// Has a domain send its visitors to another one of its application
    /// (`www.shop.com` to `shop.com`); `None`: it shows the site itself.
    pub async fn forward_domain(&self, app: &str, hostname: &str, to: Option<&str>) -> Result<()> {
        let path = ["v1", "apps", app, "domains", hostname, "forward"];
        match to {
            Some(to) => {
                let body = serde_json::json!({ "to": to });
                self.send(Method::PUT, &path, &[], Some(&body)).await
            }
            None => self.send(Method::DELETE, &path, &[], NOTHING).await,
        }
        .map(drop)
    }

    /// Gives an application a domain, leading to `environment` (its
    /// production when not said), that shows the site or sends its visitors
    /// to the domain `forward_to`. Its DNS is checked at once.
    pub async fn add_domain(
        &self,
        app: &str,
        hostname: &str,
        environment: Option<&str>,
        forward_to: Option<&str>,
    ) -> Result<DomainChecked> {
        let mut body = serde_json::json!({ "hostname": hostname });
        if let Some(to) = forward_to {
            body["forward_to"] = Value::from(to);
        }
        if let Some(environment) = environment {
            body["environment"] = Value::from(environment);
        }
        self.call(
            Method::POST,
            &["v1", "apps", app, "domains"],
            &[],
            Some(&body),
        )
        .await
    }

    /// Checks the DNS of a domain again.
    pub async fn verify_domain(&self, app: &str, hostname: &str) -> Result<DomainChecked> {
        self.call(
            Method::POST,
            &["v1", "apps", app, "domains", hostname, "verify"],
            &[],
            NOTHING,
        )
        .await
    }

    /// Takes a domain away from an application.
    pub async fn remove_domain(&self, app: &str, hostname: &str) -> Result<()> {
        self.send(
            Method::DELETE,
            &["v1", "apps", app, "domains", hostname],
            &[],
            NOTHING,
        )
        .await
        .map(drop)
    }

    // What answers before the instances.

    /// The nodes that answer the visitors near them.
    pub async fn edges(&self) -> Result<Vec<Edge>> {
        self.get(&["v1", "edges"], &[]).await
    }

    /// What answers before the instances of an application: what it asked
    /// for, its cache, its edges.
    pub async fn app_edge(&self, app: &str) -> Result<AppEdge> {
        self.get(&["v1", "apps", app, "edge"], &[]).await
    }

    /// What was kept of an application is asked of it again, here and at
    /// every edge.
    pub async fn purge(&self, app: &str, purge: &Purge) -> Result<Purged> {
        let path = ["v1", "apps", app, "edge", "purge"];
        self.call(Method::POST, &path, &[], Some(purge)).await
    }

    // Nodes.

    /// The nodes of the cluster.
    pub async fn nodes(&self) -> Result<Vec<Node>> {
        self.get(&["v1", "nodes"], &[]).await
    }

    /// The regions, their zones, and the machines in them.
    pub async fn regions(&self) -> Result<Vec<Region>> {
        self.get(&["v1", "regions"], &[]).await
    }

    /// Takes a region out of placement for a maintenance (`true`), or puts
    /// it back.
    pub async fn drain_region(&self, name: &str, drain: bool) -> Result<Region> {
        let action = if drain { "drain" } else { "reintegrate" };
        self.call(Method::POST, &["v1", "regions", name, action], &[], NOTHING)
            .await
    }

    /// The clusters of the regions: servers of HOSTRIX of their own.
    pub async fn clusters(&self) -> Result<Vec<Cluster>> {
        self.get(&["v1", "clusters"], &[]).await
    }

    /// A cluster, what it runs, what happened there and what was asked of it.
    pub async fn cluster(&self, name: &str) -> Result<ClusterDetail> {
        self.get(&["v1", "clusters", name], &[]).await
    }

    /// Registers the cluster of a region. What it needs to join is answered
    /// once: save it on that server as the file of `[region] enrollment`.
    pub async fn register_cluster(&self, name: &str, region: &str) -> Result<ClusterEnrollment> {
        let body = serde_json::json!({ "name": name, "region": region });
        self.call(Method::POST, &["v1", "clusters"], &[], Some(&body))
            .await
    }

    /// Removes a cluster: cut and refused from now on. What it runs goes on.
    pub async fn remove_cluster(&self, name: &str) -> Result<()> {
        self.send(Method::DELETE, &["v1", "clusters", name], &[], NOTHING)
            .await
            .map(drop)
    }

    /// Asks something of a cluster: given now when it is connected, when it
    /// comes back otherwise, and done there once.
    pub async fn ask_cluster(&self, name: &str, work: &ClusterWork) -> Result<ClusterOrder> {
        let path = ["v1", "clusters", name, "orders"];
        self.call(Method::POST, &path, &[], Some(work)).await
    }

    /// Cancels an order not given to its cluster yet.
    pub async fn cancel_order(&self, name: &str, order: &str) -> Result<ClusterOrder> {
        let path = ["v1", "clusters", name, "orders", order];
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// How this server is joined to a global one.
    pub async fn uplink(&self) -> Result<Uplink> {
        self.get(&["v1", "uplink"], &[]).await
    }

    /// The organisations shown to the client.
    pub async fn organizations(&self) -> Result<Vec<Organization>> {
        self.get(&["v1", "organizations"], &[]).await
    }

    /// What virtual machines are made from.
    pub async fn machine_images(&self) -> Result<Vec<MachineImage>> {
        self.get(&["v1", "machine-images"], &[]).await
    }

    /// What runs the virtual machines, and what is taken of it.
    pub async fn machine_hosts(&self) -> Result<Vec<MachineHost>> {
        self.get(&["v1", "machine-hosts"], &[]).await
    }

    /// The virtual machines of an organisation.
    pub async fn machines(&self, organization: &str) -> Result<Vec<VirtualMachine>> {
        let path = ["v1", "organizations", organization, "machines"];
        self.get(&path, &[]).await
    }

    /// A virtual machine, by its name or its identifier.
    pub async fn machine(&self, organization: &str, name: &str) -> Result<VirtualMachine> {
        let path = ["v1", "organizations", organization, "machines", name];
        self.get(&path, &[]).await
    }

    /// Makes a virtual machine: answered now, there in a moment.
    pub async fn create_machine(
        &self,
        organization: &str,
        new: &NewMachine,
    ) -> Result<VirtualMachine> {
        let path = ["v1", "organizations", organization, "machines"];
        self.call(Method::POST, &path, &[], Some(new)).await
    }

    /// Asks a virtual machine to `start`, `stop`, `restart`, or to `retry`
    /// what failed.
    pub async fn ask_machine(
        &self,
        organization: &str,
        name: &str,
        action: &str,
    ) -> Result<VirtualMachine> {
        let path = [
            "v1",
            "organizations",
            organization,
            "machines",
            name,
            action,
        ];
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Gives a virtual machine another size; `version`: the one it was
    /// decided on.
    pub async fn resize_machine(
        &self,
        organization: &str,
        name: &str,
        size: MachineSize,
        version: Option<u64>,
    ) -> Result<VirtualMachine> {
        let path = ["v1", "organizations", organization, "machines", name];
        let body = serde_json::json!({ "size": size, "version": version });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// What a virtual machine takes of its server now.
    pub async fn machine_usage(&self, organization: &str, name: &str) -> Result<MachineUsage> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["usage"]].concat();
        self.get(&path, &[]).await
    }

    /// What the console of a virtual machine said after `after` (0: all that
    /// is kept). Without anything new, it answers in ten seconds.
    pub async fn machine_console(
        &self,
        organization: &str,
        name: &str,
        after: u64,
    ) -> Result<MachineConsole> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["console"]].concat();
        self.get(&path, &[("after", after.to_string())]).await
    }

    /// Types on the console of a virtual machine.
    pub async fn type_on_machine(&self, organization: &str, name: &str, text: &str) -> Result<()> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["console"]].concat();
        let body = serde_json::json!({ "text": text });
        self.send(Method::POST, &path, &[], Some(&body))
            .await
            .map(drop)
    }

    /// The snapshots of a virtual machine, the oldest first.
    pub async fn machine_snapshots(
        &self,
        organization: &str,
        name: &str,
    ) -> Result<Vec<MachineSnapshot>> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["snapshots"]].concat();
        self.get(&path, &[]).await
    }

    /// Keeps the disk of a virtual machine as it is now.
    pub async fn snapshot_machine(
        &self,
        organization: &str,
        name: &str,
        snapshot: &str,
    ) -> Result<Vec<MachineSnapshot>> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["snapshots"]].concat();
        let body = serde_json::json!({ "name": snapshot });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Puts the disk of a virtual machine back as it was: what it holds
    /// since is lost.
    pub async fn restore_machine(
        &self,
        organization: &str,
        name: &str,
        snapshot: &str,
    ) -> Result<()> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["snapshots", snapshot, "restore"]].concat();
        self.send(Method::POST, &path, &[], NOTHING).await.map(drop)
    }

    /// Lets a snapshot of a virtual machine go.
    pub async fn remove_machine_snapshot(
        &self,
        organization: &str,
        name: &str,
        snapshot: &str,
    ) -> Result<()> {
        let path = ["v1", "organizations", organization, "machines", name];
        let path = [&path[..], &["snapshots", snapshot]].concat();
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// Removes a virtual machine and its disk.
    pub async fn remove_machine(&self, organization: &str, name: &str) -> Result<VirtualMachine> {
        let path = ["v1", "organizations", organization, "machines", name];
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// The disks apart of an organisation.
    pub async fn disks(&self, organization: &str) -> Result<Vec<Disk>> {
        let path = ["v1", "organizations", organization, "disks"];
        self.get(&path, &[]).await
    }

    /// A disk apart, by its name or its identifier.
    pub async fn disk(&self, organization: &str, name: &str) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks", name];
        self.get(&path, &[]).await
    }

    /// Makes a disk, empty: answered now, there in a moment.
    pub async fn create_disk(&self, organization: &str, new: &NewDisk) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks"];
        self.call(Method::POST, &path, &[], Some(new)).await
    }

    /// Makes a disk larger; `version`: the one it was decided on.
    pub async fn grow_disk(
        &self,
        organization: &str,
        name: &str,
        size_mib: u64,
        version: Option<u64>,
    ) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks", name];
        let body = serde_json::json!({ "size_mib": size_mib, "version": version });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Gives a disk to a virtual machine.
    pub async fn attach_disk(&self, organization: &str, name: &str, machine: &str) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["attach"]].concat();
        let body = serde_json::json!({ "machine": machine });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Takes a disk back from its virtual machine.
    pub async fn detach_disk(&self, organization: &str, name: &str) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["detach"]].concat();
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Tries again what failed of a disk.
    pub async fn retry_disk(&self, organization: &str, name: &str) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["retry"]].concat();
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Removes a disk and what it holds.
    pub async fn remove_disk(&self, organization: &str, name: &str) -> Result<Disk> {
        let path = ["v1", "organizations", organization, "disks", name];
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// The snapshots of a disk, the oldest first.
    pub async fn disk_snapshots(
        &self,
        organization: &str,
        name: &str,
    ) -> Result<Vec<MachineSnapshot>> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["snapshots"]].concat();
        self.get(&path, &[]).await
    }

    /// Keeps a disk as it is now.
    pub async fn snapshot_disk(
        &self,
        organization: &str,
        name: &str,
        snapshot: &str,
    ) -> Result<Vec<MachineSnapshot>> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["snapshots"]].concat();
        let body = serde_json::json!({ "name": snapshot });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Puts a disk back as it was: what it holds since is lost.
    pub async fn restore_disk(&self, organization: &str, name: &str, snapshot: &str) -> Result<()> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["snapshots", snapshot, "restore"]].concat();
        self.send(Method::POST, &path, &[], NOTHING).await.map(drop)
    }

    /// The private networks of an organisation.
    pub async fn networks(&self, organization: &str) -> Result<Vec<PrivateNetwork>> {
        let path = ["v1", "organizations", organization, "networks"];
        self.get(&path, &[]).await
    }

    /// A private network, by its name or its identifier.
    pub async fn network(&self, organization: &str, name: &str) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks", name];
        self.get(&path, &[]).await
    }

    /// Makes a private network of these addresses (`10.1.0.0/16`).
    pub async fn create_network(
        &self,
        organization: &str,
        name: &str,
        range: &str,
    ) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks"];
        let body = serde_json::json!({ "name": name, "range": range });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Changes what a private network is, all of it at once.
    pub async fn change_network(
        &self,
        organization: &str,
        name: &str,
        wanted: &NetworkChange,
    ) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks", name];
        self.call(Method::PUT, &path, &[], Some(wanted)).await
    }

    /// Removes a private network nobody is in.
    pub async fn remove_network(&self, organization: &str, name: &str) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks", name];
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// Puts a machine in a private network, or changes how it is there.
    pub async fn join_network(
        &self,
        organization: &str,
        name: &str,
        machine: &str,
        how: &JoinNetwork,
    ) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks", name];
        let path = [&path[..], &["members", machine]].concat();
        self.call(Method::PUT, &path, &[], Some(how)).await
    }

    /// Takes a machine out of a private network.
    pub async fn leave_network(
        &self,
        organization: &str,
        name: &str,
        machine: &str,
    ) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks", name];
        let path = [&path[..], &["members", machine]].concat();
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// Lets a device or another network in a private network by WireGuard.
    pub async fn add_network_peer(
        &self,
        organization: &str,
        name: &str,
        peer: &NewNetworkPeer,
    ) -> Result<NetworkWelcome> {
        let path = ["v1", "organizations", organization, "networks", name];
        let path = [&path[..], &["peers"]].concat();
        self.call(Method::POST, &path, &[], Some(peer)).await
    }

    /// Lets it in no more.
    pub async fn remove_network_peer(
        &self,
        organization: &str,
        name: &str,
        peer: &str,
    ) -> Result<PrivateNetwork> {
        let path = ["v1", "organizations", organization, "networks", name];
        let path = [&path[..], &["peers", peer]].concat();
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// Whether the rules let the machine `from` reach `to`, a name or an
    /// address, by `protocol` (`tcp`, `udp`, `icmp`) on `port`.
    pub async fn check_network(
        &self,
        organization: &str,
        name: &str,
        (from, to): (&str, &str),
        protocol: &str,
        port: Option<u16>,
    ) -> Result<NetworkChecked> {
        let path = ["v1", "organizations", organization, "networks", name];
        let path = [&path[..], &["check"]].concat();
        let mut asked = vec![
            ("from", from.to_owned()),
            ("to", to.to_owned()),
            ("protocol", protocol.to_owned()),
        ];
        asked.extend(port.map(|port| ("port", port.to_string())));
        self.get(&path, &asked).await
    }

    /// The copies of the disks and of the buckets, away from the server.
    pub async fn copies(&self, organization: &str) -> Result<Vec<CopiesOf>> {
        let path = ["v1", "organizations", organization, "copies"];
        self.get(&path, &[]).await
    }

    /// Copies a machine, a disk or a bucket now, by its name or its
    /// identifier.
    pub async fn copy_now(&self, organization: &str, of: &str) -> Result<CopiesOf> {
        let path = ["v1", "organizations", organization, "copies", of];
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Puts back the copy of `at`, or the newest; in the disk `into`, or
    /// where it comes from.
    pub async fn restore_copy(
        &self,
        organization: &str,
        of: &str,
        at: Option<&str>,
        into: Option<&str>,
    ) -> Result<CopiesOf> {
        let path = ["v1", "organizations", organization, "copies", of, "restore"];
        let body = serde_json::json!({ "at": at, "into": into });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Lets a snapshot of a disk go.
    pub async fn remove_disk_snapshot(
        &self,
        organization: &str,
        name: &str,
        snapshot: &str,
    ) -> Result<()> {
        let path = ["v1", "organizations", organization, "disks", name];
        let path = [&path[..], &["snapshots", snapshot]].concat();
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// The engines of the databases, and their versions.
    pub async fn database_engines(&self) -> Result<Vec<DatabaseEngine>> {
        self.get(&["v1", "database-engines"], &[]).await
    }

    /// The databases of an organisation.
    pub async fn databases(&self, organization: &str) -> Result<Vec<ManagedDatabase>> {
        let path = ["v1", "organizations", organization, "databases"];
        self.get(&path, &[]).await
    }

    /// A database, by its name or its identifier.
    pub async fn database(&self, organization: &str, name: &str) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        self.get(&path, &[]).await
    }

    /// Makes a database: answered now, there in a moment.
    pub async fn create_database(
        &self,
        organization: &str,
        new: &NewDatabase,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases"];
        self.call(Method::POST, &path, &[], Some(new)).await
    }

    /// Gives a database another size: it starts again with it; `version`:
    /// the one it was decided on.
    pub async fn resize_database(
        &self,
        organization: &str,
        name: &str,
        size: DatabaseSize,
        version: Option<u64>,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let body = serde_json::json!({ "size": size, "version": version });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Asks a database to `start`, `stop`, `restart` or `retry`, to have
    /// another `password`, or one more of its `backups` now.
    pub async fn ask_database(
        &self,
        organization: &str,
        name: &str,
        what: &str,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name, what];
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Gives a database to an application: it reads the address in
    /// `secret`, or in the one of the engine.
    pub async fn give_database(
        &self,
        organization: &str,
        name: &str,
        app: &str,
        secret: Option<&str>,
        environment: Option<&str>,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["apps", app]].concat();
        let body = serde_json::json!({ "secret": secret, "environment": environment });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Takes a database back from an application.
    pub async fn take_database_back(
        &self,
        organization: &str,
        name: &str,
        app: &str,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["apps", app]].concat();
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    /// The address of a database, with its password, from the server
    /// itself.
    pub async fn database_address(
        &self,
        organization: &str,
        name: &str,
    ) -> Result<DatabaseAddress> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["address"]].concat();
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// Has all a database holds written in one file; its `exported` says
    /// when it is there.
    pub async fn export_database(&self, organization: &str, name: &str) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["export"]].concat();
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// The address of that file, for an hour.
    pub async fn take_database_export(&self, organization: &str, name: &str) -> Result<Download> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["export", "link"]].concat();
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// The address of all a volume of an application holds, in one file,
    /// for an hour.
    pub async fn take_volume(&self, app: &str, name: &str) -> Result<Download> {
        let path = ["v1", "apps", app, "volumes", name, "link"];
        self.call(Method::POST, &path, &[], NOTHING).await
    }

    /// The volumes of an application, and what they may hold.
    pub async fn volumes(&self, app: &str) -> Result<Volumes> {
        let path = ["v1", "apps", app, "volumes"];
        self.call(Method::GET, &path, &[], NOTHING).await
    }

    /// Takes the file of an address made by this server, given to `write`
    /// part after part; its size. Cut in the middle, it is an error.
    pub async fn download(
        &self,
        file: &Download,
        mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<u64> {
        let transport = |e: reqwest::Error| Error::Transport(e.without_url().to_string());
        let parts: Vec<&str> = file.path.split('/').filter(|one| !one.is_empty()).collect();
        let request = self.http.get(self.url(&parts, &[]));
        // As long as it takes.
        let request = request.timeout(Duration::from_secs(24 * 3600));
        let mut response = request.send().await.map_err(transport)?;
        if !response.status().is_success() {
            let why = format!("the file is not given: {}", response.status());
            return Err(Error::Transport(why));
        }
        let mut size = 0;
        while let Some(part) = response.chunk().await.map_err(transport)? {
            write(&part).map_err(|e| Error::Transport(format!("writing the file: {e}")))?;
            size += part.len() as u64;
        }
        Ok(size)
    }

    /// What a database takes, now and since a day.
    pub async fn database_usage(&self, organization: &str, name: &str) -> Result<DatabaseUsage> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["usage"]].concat();
        self.get(&path, &[]).await
    }

    /// What a database can be put back from.
    pub async fn database_backups(
        &self,
        organization: &str,
        name: &str,
    ) -> Result<DatabaseBackups> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["backups"]].concat();
        self.get(&path, &[]).await
    }

    /// Makes `copy`, another database that holds what `name` holds now.
    pub async fn copy_database(
        &self,
        organization: &str,
        name: &str,
        copy: &str,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["copy"]].concat();
        let body = serde_json::json!({ "name": copy });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Has a database, empty, take what the one at the address `from` holds,
    /// hosted elsewhere: `postgresql://user:password@host:5432/name`.
    pub async fn import_database(
        &self,
        organization: &str,
        name: &str,
        from: &str,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["import"]].concat();
        let body = serde_json::json!({ "from": from });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Gives a database a later version, or the newest of a series; none:
    /// the newest of its own.
    pub async fn update_database(
        &self,
        organization: &str,
        name: &str,
        version: Option<&str>,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["update"]].concat();
        let body = serde_json::json!({ "engine_version": version });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Has a copy of a database follow it on this many other servers, to
    /// take its place when it is lost.
    pub async fn set_database_standbys(
        &self,
        organization: &str,
        name: &str,
        count: u32,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["standbys"]].concat();
        let body = serde_json::json!({ "count": count });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Has the copy of the server `to` take the place of a database; none:
    /// the one that is the least behind.
    pub async fn switch_database(
        &self,
        organization: &str,
        name: &str,
        to: Option<&str>,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["switch"]].concat();
        let body = serde_json::json!({ "to": to });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Puts a database back as it was at the end of the second `at`; none:
    /// as it was last kept.
    pub async fn restore_database(
        &self,
        organization: &str,
        name: &str,
        at: Option<DateTime<Utc>>,
    ) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        let path = [&path[..], &["restore"]].concat();
        let body = serde_json::json!({ "at": at, "confirm": name });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Removes a database and its data.
    pub async fn remove_database(&self, organization: &str, name: &str) -> Result<ManagedDatabase> {
        let path = ["v1", "organizations", organization, "databases", name];
        self.call(Method::DELETE, &path, &[], NOTHING).await
    }

    // What is installed in one click.

    /// What may be installed; `refresh`: the publishers are asked again.
    pub async fn catalog(&self, refresh: bool) -> Result<Catalog> {
        self.get(&["v1", "catalog"], &[("refresh", refresh.to_string())])
            .await
    }

    /// A service before it is installed, at `version` or the newest.
    pub async fn catalog_service(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> Result<CatalogEdition> {
        let query: Vec<_> = version
            .map(|v| ("version", v.to_owned()))
            .into_iter()
            .collect();
        self.get(&["v1", "catalog", name], &query).await
    }

    /// What an organisation has installed.
    pub async fn installations(&self, organization: &str) -> Result<Vec<Installation>> {
        let path = ["v1", "organizations", organization, "installations"];
        self.get(&path, &[]).await
    }

    /// Something installed, by its name or its identifier.
    pub async fn installation(&self, organization: &str, name: &str) -> Result<WholeInstallation> {
        let path = ["v1", "organizations", organization, "installations", name];
        self.get(&path, &[]).await
    }

    /// Installs a service, or every part of an infrastructure.
    pub async fn install(
        &self,
        organization: &str,
        new: &NewInstallation,
    ) -> Result<Vec<Installed>> {
        let path = ["v1", "organizations", organization, "installations"];
        self.call(Method::POST, &path, &[], Some(new)).await
    }

    /// Takes something installed away with everything of it, or leaves its
    /// data; `name` is given twice, against mistakes.
    pub async fn uninstall(
        &self,
        organization: &str,
        name: &str,
        confirm: &str,
        keep_data: bool,
    ) -> Result<()> {
        let path = ["v1", "organizations", organization, "installations", name];
        let query = [
            ("confirm", confirm.to_owned()),
            ("keep_data", keep_data.to_string()),
        ];
        self.send(Method::DELETE, &path, &query, NOTHING)
            .await
            .map(drop)
    }

    async fn ask_installation(
        &self,
        organization: &str,
        name: &str,
        what: &str,
        body: Value,
    ) -> Result<Installation> {
        let path = [
            "v1",
            "organizations",
            organization,
            "installations",
            name,
            what,
        ];
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Goes to another version, the newest without `version`; `digest`: of
    /// what was read.
    pub async fn update_installation(
        &self,
        organization: &str,
        name: &str,
        version: Option<&str>,
        digest: Option<&str>,
    ) -> Result<Installation> {
        let body = serde_json::json!({ "version": version, "digest": digest });
        self.ask_installation(organization, name, "update", body)
            .await
    }

    /// Goes back to the version before the last update; `data`: with its
    /// data as it was then.
    pub async fn rollback_installation(
        &self,
        organization: &str,
        name: &str,
        data: bool,
    ) -> Result<Installation> {
        let body = serde_json::json!({ "data": data });
        self.ask_installation(organization, name, "rollback", body)
            .await
    }

    /// Tries again what never ran.
    pub async fn retry_installation(&self, organization: &str, name: &str) -> Result<Installation> {
        let body = serde_json::json!({});
        self.ask_installation(organization, name, "retry", body)
            .await
    }

    /// The plugins the publishers offer.
    pub async fn plugin_offers(&self, refresh: bool) -> Result<Vec<PluginOffer>> {
        self.get(
            &["v1", "plugin-offers"],
            &[("refresh", refresh.to_string())],
        )
        .await
    }

    /// Brings a plugin a publisher offers to the server, where it waits to
    /// be approved.
    pub async fn bring_plugin(&self, name: &str, version: Option<&str>) -> Result<BroughtPlugin> {
        let body = serde_json::json!({ "version": version });
        self.call(
            Method::POST,
            &["v1", "plugin-offers", name],
            &[],
            Some(&body),
        )
        .await
    }

    /// The buckets of an organisation.
    pub async fn buckets(&self, organization: &str) -> Result<Vec<Bucket>> {
        let path = ["v1", "organizations", organization, "buckets"];
        self.get(&path, &[]).await
    }

    /// A bucket, by its name or its identifier.
    pub async fn bucket(&self, organization: &str, name: &str) -> Result<Bucket> {
        let path = ["v1", "organizations", organization, "buckets", name];
        self.get(&path, &[]).await
    }

    /// Makes a bucket that holds `limit_mib` at most (10 GiB when not said).
    pub async fn create_bucket(
        &self,
        organization: &str,
        name: &str,
        limit_mib: Option<u64>,
        settings: &BucketSettings,
    ) -> Result<Bucket> {
        let path = ["v1", "organizations", organization, "buckets"];
        let mut body = serde_json::json!({ "name": name, "settings": settings });
        if let Some(limit) = limit_mib {
            body["limit_mib"] = limit.into();
        }
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Changes what a bucket does, and the most it holds when `limit_mib`
    /// is said; `version`: the one it was decided on.
    pub async fn change_bucket(
        &self,
        organization: &str,
        name: &str,
        settings: &BucketSettings,
        limit_mib: Option<u64>,
        version: Option<u64>,
    ) -> Result<Bucket> {
        let path = ["v1", "organizations", organization, "buckets", name];
        let body = serde_json::json!({
            "settings": settings, "limit_mib": limit_mib, "version": version,
        });
        self.call(Method::PUT, &path, &[], Some(&body)).await
    }

    /// Removes a bucket, once it is empty.
    pub async fn remove_bucket(&self, organization: &str, name: &str) -> Result<()> {
        let path = ["v1", "organizations", organization, "buckets", name];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// What is in a bucket, a folder at a time.
    pub async fn objects(
        &self,
        organization: &str,
        bucket: &str,
        wanted: &ObjectQuery,
    ) -> Result<BucketListing> {
        let path = ["v1", "organizations", organization, "buckets", bucket];
        let path = [&path[..], &["objects"]].concat();
        let yes = |asked: bool| asked.then(|| "true".to_owned());
        let query: Vec<(&str, String)> = [
            ("prefix", wanted.prefix.clone()),
            ("all", yes(wanted.all)),
            ("versions", yes(wanted.versions)),
            ("after", wanted.after.clone()),
            ("after_version", wanted.after_version.clone()),
            ("limit", wanted.limit.map(|limit| limit.to_string())),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect();
        self.get(&path, &query).await
    }

    /// Deletes an object, or for good this `version` of it.
    pub async fn remove_object(
        &self,
        organization: &str,
        bucket: &str,
        key: &str,
        version: Option<&str>,
    ) -> Result<()> {
        let path = ["v1", "organizations", organization, "buckets", bucket];
        let path = [&path[..], &["objects"]].concat();
        let mut query = vec![("key", key.to_owned())];
        query.extend(version.map(|version| ("version", version.to_owned())));
        self.send(Method::DELETE, &path, &query, NOTHING)
            .await
            .map(drop)
    }

    /// Makes an address that reads one object, or writes it, for `seconds`
    /// (an hour when not said).
    pub async fn link_object(
        &self,
        organization: &str,
        bucket: &str,
        key: &str,
        write: bool,
        seconds: Option<u64>,
    ) -> Result<ObjectLink> {
        let path = ["v1", "organizations", organization, "buckets", bucket];
        let path = [&path[..], &["links"]].concat();
        let does = if write { "write" } else { "read" };
        let body = serde_json::json!({ "key": key, "does": does, "seconds": seconds });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// The keys programs reach the buckets of an organisation with.
    pub async fn object_keys(&self, organization: &str) -> Result<Vec<ObjectKey>> {
        let path = ["v1", "organizations", organization, "object-keys"];
        self.get(&path, &[]).await
    }

    /// Makes a key for a program, for one `bucket` or for all of them. Its
    /// secret is answered this once.
    pub async fn create_object_key(
        &self,
        organization: &str,
        name: &str,
        bucket: Option<&str>,
        write: bool,
    ) -> Result<NewObjectKey> {
        let path = ["v1", "organizations", organization, "object-keys"];
        let body = serde_json::json!({ "name": name, "bucket": bucket, "write": write });
        self.call(Method::POST, &path, &[], Some(&body)).await
    }

    /// Revokes a key.
    pub async fn revoke_object_key(&self, organization: &str, key: &str) -> Result<()> {
        let path = ["v1", "organizations", organization, "object-keys", key];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// The servers this Control Plane goes on with.
    pub async fn quorum(&self) -> Result<QuorumState> {
        self.get(&["v1", "quorum"], &[]).await
    }

    /// Adds a server to the quorum. What it needs to join is answered once:
    /// save it on that server as the file of `[quorum] ticket`.
    pub async fn add_quorum_server(&self, name: &str, address: &str) -> Result<QuorumTicket> {
        let body = serde_json::json!({ "name": name, "address": address });
        self.call(Method::POST, &["v1", "quorum", "servers"], &[], Some(&body))
            .await
    }

    /// Sends a server of the quorum away: it is refused from now on.
    pub async fn remove_quorum_server(&self, name: &str) -> Result<()> {
        let path = ["v1", "quorum", "servers", name];
        self.send(Method::DELETE, &path, &[], NOTHING)
            .await
            .map(drop)
    }

    /// Gives the lead to a server of the quorum: the API is away for some
    /// seconds, then answers there.
    pub async fn give_quorum_lead(&self, name: &str) -> Result<()> {
        let path = ["v1", "quorum", "servers", name, "lead"];
        self.send(Method::POST, &path, &[], NOTHING).await.map(drop)
    }

    /// Registers a node. What it needs to connect is answered once: save
    /// it on that machine as `/etc/hostrix/node.json`.
    pub async fn register_node(&self, name: &str) -> Result<Enrollment> {
        let body = serde_json::json!({ "name": name });
        self.call(Method::POST, &["v1", "nodes"], &[], Some(&body))
            .await
    }

    /// Sends a node away: its certificate is refused from now on.
    pub async fn revoke_node(&self, name: &str) -> Result<Node> {
        self.call(Method::DELETE, &["v1", "nodes", name], &[], NOTHING)
            .await
    }

    /// Empties a node: its instances are started elsewhere, nothing new is
    /// placed on it.
    pub async fn drain_node(&self, name: &str) -> Result<Node> {
        self.call(Method::POST, &["v1", "nodes", name, "drain"], &[], NOTHING)
            .await
    }

    /// Lets a node held out take instances again.
    pub async fn reintegrate_node(&self, name: &str) -> Result<Node> {
        self.call(
            Method::POST,
            &["v1", "nodes", name, "reintegrate"],
            &[],
            NOTHING,
        )
        .await
    }

    /// Replaces the labels of a node.
    pub async fn label_node<'a>(
        &self,
        name: &str,
        labels: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Node> {
        let labels: serde_json::Map<String, Value> = labels
            .into_iter()
            .map(|(key, value)| (key.to_owned(), Value::from(value)))
            .collect();
        let body = serde_json::json!({ "labels": labels });
        self.call(
            Method::PUT,
            &["v1", "nodes", name, "labels"],
            &[],
            Some(&body),
        )
        .await
    }
}

fn limited(limit: Option<u32>) -> Vec<(&'static str, String)> {
    limit.iter().map(|l| ("limit", l.to_string())).collect()
}

fn window(over: Option<&str>) -> Vec<(&'static str, String)> {
    over.iter().map(|w| ("window", (*w).to_owned())).collect()
}

fn moment(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn audit_query(
    action: Option<&str>,
    before: Option<i64>,
    limit: u64,
) -> Vec<(&'static str, String)> {
    let mut query = vec![("limit", limit.to_string())];
    query.extend(action.map(|action| ("action", action.to_owned())));
    query.extend(before.map(|before| ("before", before.to_string())));
    query
}

#[cfg(test)]
mod tests;
