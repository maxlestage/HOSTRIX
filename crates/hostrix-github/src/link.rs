//! The App made from the dashboard, in a few touches (the "manifest" flow
//! of GitHub): no key to copy on the server, no file to change, no restart.
//!
//! 1. [`Link::begin`] describes the App HOSTRIX needs; the browser sends
//!    this to GitHub, where the person names the App and accepts;
//! 2. GitHub sends the browser back with a code, good once and for an hour;
//! 3. [`Link::finish`] trades it for the App, its private key and the secret
//!    of its webhooks, keeps them in one file for hostrixd alone, and the
//!    [`GitHubApp`] everything else holds starts working.
//!
//! The `state` that comes back with the code was given to one person, once:
//! an address sent by someone else connects nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ApiRequest, AppKey, GitHubApp, Method, Owner, api_error, decode};

/// The file the App is kept in, among the keys of the server.
pub const LINK_FILE: &str = "github-app.json";
/// How long GitHub waits for the code it gave.
const PENDING_SECS: i64 = 60 * 60;
/// How many connections are waited for at once: the oldest is forgotten.
const MAX_PENDING: usize = 32;
/// GitHub refuses a longer name.
const MAX_NAME: usize = 34;

/// The App, as anyone who runs the server may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedApp {
    /// Its id.
    pub id: u64,
    /// Its name in addresses (`hostrix-max`).
    pub slug: String,
    /// Its name.
    pub name: String,
    /// Its page on GitHub.
    pub html_url: String,
    /// The account it belongs to.
    pub owner: String,
}

impl LinkedApp {
    /// Where one chooses the repositories it reaches.
    pub fn install_url(&self) -> String {
        format!("{}/installations/new", self.html_url.trim_end_matches('/'))
    }
}

/// What the file holds. No `Debug`: it holds the key.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    app: LinkedApp,
    private_key: String,
    webhook_secret: String,
}

/// What GitHub answers to the code.
#[derive(Deserialize)]
struct Converted {
    id: u64,
    slug: String,
    name: String,
    html_url: String,
    owner: Option<Owner>,
    pem: String,
    webhook_secret: Option<String>,
}

/// What the browser sends to GitHub: `manifest`, in a form, to `url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Begun {
    /// Where the form goes.
    pub url: String,
    /// The field `manifest`: the App, in JSON.
    pub manifest: String,
}

#[derive(Default)]
struct Inner {
    kept: Option<Kept>,
    /// The `state` given, to whom and when.
    pending: HashMap<String, (UserId, Timestamp)>,
}

/// The connection of this HOSTRIX to GitHub, made and undone from the
/// dashboard.
pub struct Link {
    app: GitHubApp,
    file: PathBuf,
    web: String,
    home: Option<String>,
    inner: Mutex<Inner>,
    /// One connection ends at a time.
    turn: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("app", &self.app())
            .finish_non_exhaustive()
    }
}

fn random() -> HostrixResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| HostrixError::Unavailable(format!("no randomness from the system: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Writes `text` in `path`, for this user alone from its first byte.
fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    match std::fs::remove_file(&partial) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(partial, path)?;
    Ok(())
}

impl Link {
    /// The connection kept in `dir` (the keys of the server), given to `app`
    /// when there is one. `web` is where GitHub is for people
    /// (`https://github.com`), `home` the address of this HOSTRIX.
    pub fn open(
        app: GitHubApp,
        dir: &Path,
        web: &str,
        home: Option<String>,
    ) -> HostrixResult<Self> {
        let file = dir.join(LINK_FILE);
        let kept = match std::fs::read_to_string(&file) {
            Ok(text) => {
                let kept: Kept = serde_json::from_str(&text).map_err(|_| {
                    // Not the error: it could repeat what the file holds.
                    HostrixError::Config(format!(
                        "{} does not hold a GitHub App: delete it, then connect GitHub again",
                        file.display()
                    ))
                })?;
                app.connect(kept.app.id, AppKey::from_pem(&kept.private_key)?);
                Some(kept)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            app,
            file,
            web: web.trim_end_matches('/').to_owned(),
            home: home.map(|h| h.trim_end_matches('/').to_owned()),
            inner: Mutex::new(Inner {
                kept,
                pending: HashMap::new(),
            }),
            turn: tokio::sync::Mutex::default(),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The App connected, if one is.
    pub fn app(&self) -> Option<LinkedApp> {
        self.inner().kept.as_ref().map(|k| k.app.clone())
    }

    /// The secret that signs the webhooks of the App connected.
    pub fn webhook_secret(&self) -> Option<Secret<String>> {
        self.inner()
            .kept
            .as_ref()
            .map(|k| Secret::new(k.webhook_secret.clone()))
    }

    /// Where GitHub is, for people.
    pub fn web(&self) -> &str {
        &self.web
    }

    /// Why an App cannot be made from here, if it cannot.
    pub fn obstacle(&self) -> Option<&'static str> {
        if !self.web.starts_with("https://") && !self.web.starts_with("http://") {
            return Some("the repositories come from a mirror (github.url), not from GitHub");
        }
        match &self.home {
            Some(home) if home.starts_with("https://") => None,
            _ => Some(
                "GitHub must reach this HOSTRIX in HTTPS, at a name of its own: \
                 give it one (api.public_url, or HOSTRIX_DOMAIN to the installer)",
            ),
        }
    }

    fn free(&self) -> HostrixResult<()> {
        match self.app() {
            Some(app) => Err(HostrixError::Conflict(format!(
                "the GitHub App {} is connected already: disconnect it first",
                app.name
            ))),
            None => Ok(()),
        }
    }

    /// Begins a connection asked by `by`: the App is made on the account of
    /// who accepts it on GitHub, or on `organization`.
    pub fn begin(&self, by: UserId, organization: Option<&str>) -> HostrixResult<Begun> {
        self.free()?;
        if let Some(why) = self.obstacle() {
            return Err(HostrixError::Conflict(why.to_owned()));
        }
        let home = self.home.as_deref().unwrap_or_default();
        let page = match organization.map(str::trim).filter(|o| !o.is_empty()) {
            None => "settings/apps/new".to_owned(),
            Some(o)
                if o.len() <= 39 && o.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
            {
                format!("organizations/{o}/settings/apps/new")
            }
            Some(_) => {
                return Err(HostrixError::invalid(
                    "the organisation is its name on GitHub: letters, digits and `-`",
                ));
            }
        };
        let state = random()?;
        let now = self.app.clock.now();
        {
            let pending = &mut self.inner().pending;
            pending.retain(|_, (_, at)| (now - *at).num_seconds() < PENDING_SECS);
            if pending.len() >= MAX_PENDING
                && let Some(oldest) = pending
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(state, _)| state.clone())
            {
                pending.remove(&oldest);
            }
            pending.insert(state.clone(), (by, now));
        }
        Ok(Begun {
            url: format!("{}/{page}?state={state}", self.web),
            manifest: manifest(home).to_string(),
        })
    }

    /// Ends the connection `state` began for `by`, with the `code` GitHub
    /// sent the browser back with.
    pub async fn finish(&self, by: UserId, state: &str, code: &str) -> HostrixResult<LinkedApp> {
        let _turn = self.turn.lock().await;
        self.free()?;
        let now = self.app.clock.now();
        let known = self
            .inner()
            .pending
            .get(state)
            .is_some_and(|(who, at)| *who == by && (now - *at).num_seconds() < PENDING_SECS);
        if !known {
            return Err(HostrixError::invalid(
                "this connection was not begun by you, or more than an hour ago: begin again",
            ));
        }
        if code.is_empty()
            || code.len() > 100
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(HostrixError::invalid("this is not a code of GitHub"));
        }
        let answer = self
            .app
            .transport
            .send(ApiRequest {
                method: Method::Post,
                path: format!("/app-manifests/{code}/conversions"),
                // The code alone proves who asks.
                bearer: Secret::new(String::new()),
                body: None,
            })
            .await?;
        if answer.status != 201 {
            return Err(match api_error(&answer, "the App just made") {
                e if e.kind() == ErrorKind::NotFound => HostrixError::invalid(
                    "GitHub no longer knows this code (it is good once, for an hour): begin again",
                ),
                e => e,
            });
        }
        let made: Converted = decode(answer.body, "the App just made")?;
        let key = AppKey::from_pem(&made.pem)?;
        let Some(webhook_secret) = made.webhook_secret.filter(|s| !s.is_empty()) else {
            return Err(HostrixError::Unavailable(
                "GitHub made the App without the secret of its webhooks: delete it there, then begin again"
                    .into(),
            ));
        };
        let kept = Kept {
            app: LinkedApp {
                id: made.id,
                slug: made.slug,
                name: made.name,
                html_url: made.html_url,
                owner: made.owner.map(|o| o.login).unwrap_or_default(),
            },
            private_key: made.pem,
            webhook_secret,
        };
        let text = serde_json::to_string(&kept)
            .map_err(|e| HostrixError::other(format!("writing the App: {e}")))?;
        write_private(&self.file, &text)?;
        let app = kept.app.clone();
        self.app.connect(app.id, key);
        let mut inner = self.inner();
        inner.pending.clear();
        inner.kept = Some(kept);
        tracing::info!(app = %app.slug, "GitHub App connected");
        Ok(app)
    }

    /// Where GitHub sends the pushes, when it is not here: HOSTRIX changed of
    /// address, or it is another server that has its keys. `None`: they come
    /// here, or there is no App made from the dashboard.
    pub async fn sends_elsewhere(&self) -> HostrixResult<Option<String>> {
        #[derive(Deserialize)]
        struct Config {
            url: Option<String>,
        }
        if self.app().is_none() || self.obstacle().is_some() {
            return Ok(None);
        }
        let path = "/app/hook/config".to_owned();
        let answer = self.app.as_app(Method::Get, path, None).await?;
        if answer.status != 200 {
            return Err(api_error(&answer, "where the App sends the pushes"));
        }
        let now: Config = decode(answer.body, "where the App sends the pushes")?;
        let here = self.home.as_deref().map(hook);
        Ok(now.url.filter(|url| Some(url) != here.as_ref()))
    }

    /// Has GitHub send the pushes to this HOSTRIX.
    pub async fn send_here(&self) -> HostrixResult<LinkedApp> {
        let _turn = self.turn.lock().await;
        let (Some(app), Some(secret)) = (self.app(), self.webhook_secret()) else {
            return Err(HostrixError::not_found("GitHub App", "connected here"));
        };
        if let Some(why) = self.obstacle() {
            return Err(HostrixError::Conflict(why.to_owned()));
        }
        let to = hook(self.home.as_deref().unwrap_or_default());
        let body = json!({ "url": to, "secret": secret.expose() });
        let path = "/app/hook/config".to_owned();
        let answer = self.app.as_app(Method::Patch, path, Some(body)).await?;
        if answer.status != 200 {
            return Err(api_error(&answer, "where the App sends the pushes"));
        }
        tracing::info!(app = %app.slug, to, "GitHub sends the pushes here");
        Ok(app)
    }

    /// The same when they still go to `last`, the address this very HOSTRIX
    /// had before; where they go when it is to another one.
    pub async fn follow_from(&self, last: Option<&str>) -> HostrixResult<Option<String>> {
        let Some(elsewhere) = self.sends_elsewhere().await? else {
            return Ok(None);
        };
        let ours = last.map(|last| hook(last.trim_end_matches('/')));
        if ours.as_ref() != Some(&elsewhere) {
            return Ok(Some(elsewhere));
        }
        self.send_here().await?;
        Ok(None)
    }

    /// The address of this HOSTRIX, that GitHub is given.
    pub fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// Forgets the App: its key is deleted here. On GitHub, it stays until
    /// its owner deletes it.
    pub async fn forget(&self) -> HostrixResult<LinkedApp> {
        let _turn = self.turn.lock().await;
        let Some(app) = self.app() else {
            return Err(HostrixError::not_found("GitHub App", "connected here"));
        };
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        self.app.disconnect();
        self.inner().kept = None;
        tracing::info!(app = %app.slug, "GitHub App forgotten");
        Ok(app)
    }
}

/// Where a HOSTRIX at `home` is told of the pushes.
fn hook(home: &str) -> String {
    format!("{home}/v1/webhooks/github")
}

/// The App a HOSTRIX at `home` needs: read the code, say how deployments go,
/// answer on pull requests; told of pushes, pull requests and releases.
fn manifest(home: &str) -> Value {
    let host = home.split("//").nth(1).unwrap_or(home);
    let name: String = format!("HOSTRIX {host}").chars().take(MAX_NAME).collect();
    json!({
        "name": name.trim_end_matches(['.', '-', ' ']),
        "url": home,
        "description": "Deploys what is pushed here on HOSTRIX.",
        "hook_attributes": { "url": hook(home), "active": true },
        "redirect_url": format!("{home}/"),
        "setup_url": format!("{home}/"),
        "setup_on_update": true,
        "public": false,
        "default_permissions": {
            "metadata": "read",
            "contents": "read",
            "checks": "write",
            "statuses": "write",
            "pull_requests": "write"
        },
        "default_events": ["push", "pull_request", "release"]
    })
}
