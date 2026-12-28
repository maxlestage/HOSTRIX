//! # HOSTRIX GitHub
//!
//! HOSTRIX acts on GitHub as a GitHub App: it signs a short JWT with the
//! private key of the App ([`AppKey`]), trades it for a token of each
//! installation, and keeps these tokens until shortly before they expire
//! ([`GitHubApp::installation_token`]). Two tasks that need the same token at
//! once make one request to GitHub, not two.
//!
//! The requests go through a [`Transport`]: HTTPS in production
//! ([`HttpTransport`]), a fake GitHub in the tests.
//!
//! ```no_run
//! # async fn demo() -> hostrix_contracts::prelude::HostrixResult<()> {
//! use std::sync::Arc;
//! use hostrix_contracts::prelude::*;
//! use hostrix_github::{AppKey, GitHubApp};
//!
//! let key = AppKey::from_file("/etc/hostrix/github.pem".as_ref())?;
//! let app = GitHubApp::https(123456, key, Arc::new(SystemClock))?;
//! for installation in app.installations().await? {
//!     let token = app.installation_token(installation.id).await?;
//!     println!("{}: token until {}", installation.account.login, token.expires_at);
//! }
//! # Ok(())
//! # }
//! ```

pub mod checks;
pub mod jwt;
mod link;
pub mod repos;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod transport;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use checks::{CheckReporter, DeploymentTarget, Deployments};
pub use jwt::{AppKey, Claims};
pub use link::{Begun, LINK_FILE, Link, LinkedApp};
pub use repos::{Reachable, Repository, clone_url};
pub use transport::{
    ApiRequest, ApiResponse, GITHUB_API, HttpTransport, Method, REST_API_VERSION, Transport,
    api_error,
};

/// A token is renewed when it has less than this left (GitHub gives an hour).
pub const REFRESH_BEFORE_SECS: i64 = 5 * 60;
/// The installations listed per page.
const PAGE: usize = 100;

/// The App, as GitHub describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    /// Its id.
    pub id: u64,
    /// Its name in addresses (`hostrix-max`).
    pub slug: String,
    /// Its name.
    pub name: String,
    /// Its page on GitHub.
    #[serde(default)]
    pub html_url: String,
    /// The account it belongs to.
    #[serde(default)]
    pub owner: Option<Owner>,
}

/// Who an App belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    /// The account.
    #[serde(default)]
    pub login: String,
}

/// The account an App is installed on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Its login.
    pub login: String,
    /// `User` or `Organization`.
    #[serde(rename = "type")]
    pub kind: String,
}

/// An installation of the App.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installation {
    /// Its id.
    pub id: u64,
    /// Where.
    pub account: Account,
    /// `all` or `selected` repositories.
    pub repository_selection: String,
    /// When it was suspended, if it is.
    #[serde(default)]
    pub suspended_at: Option<Timestamp>,
}

/// A token of an installation: it acts on the repositories of that
/// installation, for an hour.
#[derive(Clone, PartialEq, Eq)]
pub struct InstallationToken {
    /// The installation.
    pub installation: u64,
    /// The token (`ghs_…`).
    pub token: Secret<String>,
    /// When it stops working.
    pub expires_at: Timestamp,
}

impl fmt::Debug for InstallationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstallationToken")
            .field("installation", &self.installation)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
struct TokenAnswer {
    token: String,
    expires_at: Timestamp,
}

#[derive(Debug, Default)]
struct Cache {
    tokens: HashMap<u64, InstallationToken>,
    /// Those that read one repository.
    reading: HashMap<String, InstallationToken>,
    /// One lock per installation being fetched: the others wait for it.
    fetching: HashMap<u64, Arc<tokio::sync::Mutex<()>>>,
}

/// Which App it is, and the key it signs with.
#[derive(Debug, Clone)]
struct Identity {
    app_id: String,
    key: AppKey,
}

/// The GitHub App HOSTRIX acts as. Cheap to clone: clones share the tokens,
/// and the App itself, which may be connected later ([`GitHubApp::waiting`]).
#[derive(Debug, Clone)]
pub struct GitHubApp {
    identity: Arc<RwLock<Option<Identity>>>,
    transport: Arc<dyn Transport>,
    clock: SharedClock,
    cache: Arc<Mutex<Cache>>,
}

impl GitHubApp {
    /// The App `app_id` (its id or its client id), signing with `key`,
    /// talking to GitHub through `transport`.
    pub fn new(
        app_id: impl fmt::Display,
        key: AppKey,
        transport: Arc<dyn Transport>,
        clock: SharedClock,
    ) -> Self {
        let app = Self::waiting(transport, clock);
        app.connect(app_id, key);
        app
    }

    /// No App yet: everything answers that none is connected, until
    /// [`connect`](Self::connect).
    pub fn waiting(transport: Arc<dyn Transport>, clock: SharedClock) -> Self {
        Self {
            identity: Arc::default(),
            transport,
            clock,
            cache: Arc::default(),
        }
    }

    /// Acts as the App `app_id` from now on, in every clone.
    pub fn connect(&self, app_id: impl fmt::Display, key: AppKey) {
        self.act_as(Some(Identity {
            app_id: app_id.to_string(),
            key,
        }));
    }

    /// Acts as no App from now on, in every clone.
    pub fn disconnect(&self) {
        self.act_as(None);
    }

    fn act_as(&self, identity: Option<Identity>) {
        *self
            .identity
            .write()
            .unwrap_or_else(PoisonError::into_inner) = identity;
        // The tokens are those of the App before.
        *self.cache() = Cache::default();
    }

    /// Whether there is an App to act as.
    pub fn is_connected(&self) -> bool {
        self.identity
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Whether `app`, as GitHub names one (`id`, `client_id`), is this App.
    pub(crate) fn is(&self, app: &Value) -> bool {
        let identity = self.identity.read().unwrap_or_else(PoisonError::into_inner);
        let Some(Identity { app_id, .. }) = &*identity else {
            return false;
        };
        app["id"]
            .as_u64()
            .is_some_and(|id| id.to_string() == *app_id)
            || app["client_id"].as_str() == Some(app_id)
    }

    /// The App on github.com, over HTTPS.
    pub fn https(
        app_id: impl fmt::Display,
        key: AppKey,
        clock: SharedClock,
    ) -> HostrixResult<Self> {
        let transport = HttpTransport::new(GITHUB_API)?;
        Ok(Self::new(app_id, key, Arc::new(transport), clock))
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A JWT of the App, valid for nine minutes.
    pub fn jwt(&self) -> HostrixResult<Secret<String>> {
        let identity = self
            .identity
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(Identity { app_id, key }) = identity else {
            return Err(HostrixError::Unavailable(
                "no GitHub App is connected to this HOSTRIX".into(),
            ));
        };
        Ok(Secret::new(key.jwt(&app_id, self.clock.now())))
    }

    pub(crate) async fn as_app(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
    ) -> HostrixResult<ApiResponse> {
        self.transport
            .send(ApiRequest {
                method,
                path,
                bearer: self.jwt()?,
                body,
            })
            .await
    }

    /// The App itself: a way to check that its id and key are right.
    pub async fn app(&self) -> HostrixResult<AppInfo> {
        let answer = self.as_app(Method::Get, "/app".into(), None).await?;
        if answer.status != 200 {
            return Err(api_error(&answer, "the description of the App"));
        }
        decode(answer.body, "the App")
    }

    /// Every installation of the App.
    pub async fn installations(&self) -> HostrixResult<Vec<Installation>> {
        let mut all = Vec::new();
        for page in 1.. {
            let path = format!("/app/installations?per_page={PAGE}&page={page}");
            let answer = self.as_app(Method::Get, path, None).await?;
            if answer.status != 200 {
                return Err(api_error(&answer, "the installations of the App"));
            }
            let batch: Vec<Installation> = decode(answer.body, "the installations")?;
            let last = batch.len() < PAGE;
            all.extend(batch);
            if last {
                break;
            }
        }
        Ok(all)
    }

    fn cached(&self, installation: u64) -> Option<InstallationToken> {
        let now = self.clock.now();
        self.cache()
            .tokens
            .get(&installation)
            .filter(|t| (t.expires_at - now).num_seconds() > REFRESH_BEFORE_SECS)
            .cloned()
    }

    /// A token of `installation`: the one kept while it has more than five
    /// minutes left, otherwise a new one.
    pub async fn installation_token(&self, installation: u64) -> HostrixResult<InstallationToken> {
        if let Some(token) = self.cached(installation) {
            return Ok(token);
        }
        let lock = Arc::clone(self.cache().fetching.entry(installation).or_default());
        let _turn = lock.lock().await;
        // Another task may have fetched it while this one waited.
        if let Some(token) = self.cached(installation) {
            return Ok(token);
        }
        let token = self.new_token(installation, None).await?;
        self.cache().tokens.insert(installation, token.clone());
        Ok(token)
    }

    /// A token of `installation` that reads the contents of `full_name`, and
    /// does nothing else.
    pub(crate) async fn reading_token(
        &self,
        installation: u64,
        full_name: &str,
    ) -> HostrixResult<InstallationToken> {
        let now = self.clock.now();
        let left = |t: &InstallationToken| (t.expires_at - now).num_seconds();
        let kept = self.cache().reading.get(full_name).cloned();
        if let Some(token) = kept
            && token.installation == installation
            && left(&token) > REFRESH_BEFORE_SECS
        {
            return Ok(token);
        }
        let name = full_name.rsplit('/').next().unwrap_or(full_name);
        let only = json!({ "repositories": [name], "permissions": { "contents": "read" } });
        let token = match self.new_token(installation, Some(only)).await {
            // Renamed on GitHub, which still answers to the name it had:
            // asked for by its number.
            Err(error)
                if matches!(
                    error.kind(),
                    hostrix_core::ErrorKind::NotFound | hostrix_core::ErrorKind::InvalidInput
                ) =>
            {
                let path = format!("/repos/{full_name}");
                let answer = self.request(installation, Method::Get, &path, None).await?;
                let Some(id) = answer.body["id"].as_u64().filter(|_| answer.status == 200) else {
                    return Err(error);
                };
                let only = json!({ "repository_ids": [id], "permissions": { "contents": "read" } });
                self.new_token(installation, Some(only)).await?
            }
            token => token?,
        };
        let mut cache = self.cache();
        cache.reading.retain(|_, token| left(token) > 0);
        cache.reading.insert(full_name.to_owned(), token.clone());
        Ok(token)
    }

    async fn new_token(
        &self,
        installation: u64,
        only: Option<Value>,
    ) -> HostrixResult<InstallationToken> {
        let path = format!("/app/installations/{installation}/access_tokens");
        let answer = self.as_app(Method::Post, path, only).await?;
        if answer.status != 201 {
            let error = api_error(&answer, &format!("installation {installation}"));
            if answer.status == 404 {
                self.forget(installation);
            }
            return Err(error);
        }
        let answer: TokenAnswer = decode(answer.body, "the installation token")?;
        let token = InstallationToken {
            installation,
            token: Secret::new(answer.token),
            expires_at: answer.expires_at,
        };
        tracing::debug!(installation, expires_at = %token.expires_at, "new GitHub installation token");
        Ok(token)
    }

    /// Drops the token kept for `installation` (revoked, or the App was
    /// uninstalled): the next request gets a new one.
    pub fn forget(&self, installation: u64) {
        let mut cache = self.cache();
        cache.tokens.remove(&installation);
        cache
            .reading
            .retain(|_, token| token.installation != installation);
    }

    /// How many installation tokens are kept.
    pub fn kept_tokens(&self) -> usize {
        self.cache().tokens.len()
    }

    /// A request on behalf of `installation`. A token GitHub no longer
    /// accepts is replaced and the request sent once more.
    pub async fn request(
        &self,
        installation: u64,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> HostrixResult<ApiResponse> {
        let mut retried = false;
        loop {
            let token = self.installation_token(installation).await?;
            let answer = self
                .transport
                .send(ApiRequest {
                    method,
                    path: path.to_string(),
                    bearer: token.token,
                    body: body.clone(),
                })
                .await?;
            if answer.status == 401 && !retried {
                self.forget(installation);
                retried = true;
                continue;
            }
            return Ok(answer);
        }
    }
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(body: Value, what: &str) -> HostrixResult<T> {
    serde_json::from_value(body).map_err(|e| {
        HostrixError::Unavailable(format!("GitHub sent {what} in an unknown form: {e}"))
    })
}

#[cfg(test)]
mod tests;
