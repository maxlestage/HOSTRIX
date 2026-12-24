//! The door of the applications that ask who comes in (`[access]`).
//!
//! The proxy asks [`Door`] at each request to one of them. A browser that is
//! not known is sent to the dashboard, signs in there if it has to, and
//! comes back with a pass; from then on a cookie of the application says who
//! it is. A program shows its key instead (`x-hostrix-token`). Neither is
//! believed for long: the session, the account, its roles and the rules of
//! access are looked at again as one goes.
//!
//! - `POST /v1/doors` `{url, ask}` → `201` `{url}`: the address to go back
//!   to, with a pass.
//! - `GET /.well-known/jwks.json`, `GET /.well-known/openid-configuration`:
//!   what checks who the application is told comes in.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostrix_auth::{Credential, Principal};
use hostrix_contracts::access::{
    COOKIES, ENTER, Gate, People, SAID_HEADERS, Verdict, Visit, cookie,
};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_oidc::issuer::Issuer;
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::auth::{access_of, body, principal};
use crate::{ApiError, ApiState, record, state};

/// How long what was found of someone is believed.
const BELIEVED: Duration = Duration::from_secs(5);
/// How many are remembered.
const REMEMBERED: usize = 10_000;
/// How long a pass is good: the time to go back.
const PASS: Duration = Duration::from_secs(60);
/// How long a browser has to sign in.
const ASKED: Duration = Duration::from_secs(1800);
/// How long the application may believe what it is told.
const TOLD: Duration = Duration::from_secs(300);

/// What tells one who comes in from another: their credential, from where,
/// to which application, at which host.
type Seen = ([u8; 32], IpAddr, AppId, String);
/// What an application is told of who comes in.
type Told = Vec<(&'static str, String)>;

/// Who opens the applications that ask who comes in.
pub struct Door {
    state: ApiState,
    seen: Mutex<HashMap<Seen, (Instant, Told)>>,
}

impl std::fmt::Debug for Door {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Door").finish_non_exhaustive()
    }
}

/// `text`, for the query of an address.
fn encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// For whom a pass to `host` is, and the cookie of one who came in.
fn for_pass(host: &str) -> String {
    format!("pass {}", host.to_ascii_lowercase())
}

fn for_door(app: AppId, host: &str) -> String {
    format!("door {app} {}", host.to_ascii_lowercase())
}

/// Whether `ask` is a number this server makes.
fn is_ask(ask: &str) -> bool {
    ask.len() == 32 && ask.bytes().all(|b| b.is_ascii_hexdigit())
}

fn new_ask() -> HostrixResult<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn scheme(https: bool) -> &'static str {
    if https { "https" } else { "http" }
}

fn set_cookie(name: &str, value: &str, seconds: i64, https: bool) -> String {
    let secure = if https { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; Max-Age={seconds}; HttpOnly; SameSite=Lax{secure}")
}

fn refuse(status: u16, why: impl Into<String>) -> Verdict {
    Verdict::Refuse {
        status,
        why: why.into(),
    }
}

impl Door {
    /// The door kept with what `state` knows.
    pub fn new(state: ApiState) -> Self {
        Self {
            state,
            seen: Mutex::default(),
        }
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, HashMap<Seen, (Instant, Told)>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the application is told of `who`, when they may come in.
    async fn told(&self, issuer: &Issuer, visit: &Visit, who: &Principal) -> HostrixResult<Told> {
        if visit.people == People::Members {
            let access = access_of(&self.state, who).await?;
            access.check(Permission::ViewApps, &Place::app(visit.app))?;
        }
        let user = &who.user;
        let audience = format!("{}://{}", scheme(visit.https), visit.host);
        let identity = issuer.sign(
            &audience.to_ascii_lowercase(),
            TOLD,
            json!({
                "sub": user.id, "email": user.email, "name": user.name, "program": who.service,
            }),
        );
        let [id, email, signed] = SAID_HEADERS;
        Ok(vec![
            (id, user.id.to_string()),
            (email, user.email.clone()),
            (signed, identity),
        ])
    }

    /// Lets in whoever `known` finds, or remembers it did.
    async fn let_in(
        &self,
        issuer: &Issuer,
        visit: &Visit,
        credential: &str,
        known: impl Future<Output = HostrixResult<Principal>>,
    ) -> HostrixResult<Told> {
        let key = (
            Sha256::digest(credential.as_bytes()).into(),
            visit.from,
            visit.app,
            visit.host.clone(),
        );
        if let Some((at, told)) = self.seen().get(&key)
            && at.elapsed() < BELIEVED
        {
            return Ok(told.clone());
        }
        let told = self.told(issuer, visit, &known.await?).await?;
        let mut seen = self.seen();
        if seen.len() >= REMEMBERED {
            seen.retain(|_, (at, _)| at.elapsed() < BELIEVED);
        }
        if seen.len() < REMEMBERED {
            seen.insert(key, (Instant::now(), told.clone()));
        }
        Ok(told)
    }

    /// Back from the dashboard with a pass.
    async fn arrive(&self, issuer: &Issuer, visit: &Visit) -> Verdict {
        let [door, ask] = COOKIES[usize::from(visit.https)];
        let pass = visit
            .path_and_query
            .split_once("?pass=")
            .and_then(|(_, pass)| issuer.read(&for_pass(&visit.host), pass).ok());
        // The browser that asked, and no other: a link sent to someone does
        // not sign them in as whoever made it.
        let asked = cookie(&visit.cookies, ask).filter(|ask| is_ask(ask));
        let Some(pass) = pass.filter(|p| asked.is_some_and(|asked| p["ask"] == asked)) else {
            return refuse(
                400,
                "this link is not for this browser, or it is too old: open the \
                                application again",
            );
        };
        let (Some(session), Some(to)) = (pass["sid"].as_str(), pass["to"].as_str()) else {
            return refuse(400, "this link holds nothing");
        };
        let Ok(id) = session.parse() else {
            return refuse(400, "this link holds nothing");
        };
        let known = self.state.auth.admit_session(id, Some(visit.from));
        if let Err(error) = self.let_in(issuer, visit, session, known).await {
            return refused(&error);
        }
        let valid = Duration::from_secs(visit.session_secs.unsigned_abs());
        let inside = issuer.sign(
            &for_door(visit.app, &visit.host),
            valid,
            json!({ "sub": pass["sub"], "sid": session }),
        );
        Verdict::Go {
            to: to.to_owned(),
            cookie: Some(set_cookie(door, &inside, visit.session_secs, visit.https)),
        }
    }

    /// Who comes in with the cookie of this application, if they do.
    async fn inside(&self, issuer: &Issuer, visit: &Visit) -> Option<HostrixResult<Told>> {
        let [door, _] = COOKIES[usize::from(visit.https)];
        let held = cookie(&visit.cookies, door)?;
        let claims = issuer.read(&for_door(visit.app, &visit.host), held).ok()?;
        let session = claims["sid"].as_str()?;
        let known = self
            .state
            .auth
            .admit_session(session.parse().ok()?, Some(visit.from));
        Some(self.let_in(issuer, visit, session, known).await)
    }
}

fn refused(error: &HostrixError) -> Verdict {
    match error.kind() {
        ErrorKind::PermissionDenied => {
            let detail = error.to_string();
            refuse(
                403,
                format!("this application is not open to you ({detail}): ask whoever manages it"),
            )
        }
        ErrorKind::Unauthenticated => refuse(401, error.to_string()),
        _ => {
            tracing::error!(%error, "nobody can be let in");
            refuse(503, "nobody can be let in for now: try again in a minute")
        }
    }
}

#[async_trait::async_trait]
impl Gate for Door {
    async fn enter(&self, visit: Visit) -> Verdict {
        let Some(issuer) = self.state.issuer.as_deref() else {
            return refuse(
                503,
                "this application asks who comes in, and its HOSTRIX has no address to sign in \
                 at (`api.public_url`)",
            );
        };
        let path = visit.path_and_query.split('?').next().unwrap_or_default();
        if path == ENTER {
            return self.arrive(issuer, &visit).await;
        }
        if let Some(key) = &visit.key {
            let known = self.state.auth.admit(key, Some(visit.from));
            return match self.let_in(issuer, &visit, key, known).await {
                Ok(told) => Verdict::Enter(told),
                Err(error) => refused(&error),
            };
        }
        match self.inside(issuer, &visit).await {
            Some(Ok(told)) => return Verdict::Enter(told),
            // An ended session signs in again.
            Some(Err(error)) if error.kind() != ErrorKind::Unauthenticated => {
                return refused(&error);
            }
            _ => {}
        }
        if !visit.page {
            return refuse(
                401,
                "sign in to HOSTRIX, or show a key in `x-hostrix-token`",
            );
        }
        let [_, name] = COOKIES[usize::from(visit.https)];
        // Several tabs ask with the same number.
        let ask = match cookie(&visit.cookies, name).filter(|ask| is_ask(ask)) {
            Some(ask) => ask.to_owned(),
            None => match new_ask() {
                Ok(ask) => ask,
                Err(error) => return refused(&error),
            },
        };
        let here = format!(
            "{}://{}{}",
            scheme(visit.https),
            visit.host,
            visit.path_and_query
        );
        Verdict::Go {
            to: format!("{}/?open={}&ask={ask}", issuer.url(), encoded(&here)),
            cookie: Some(set_cookie(
                name,
                &ask,
                ASKED.as_secs().cast_signed(),
                visit.https,
            )),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DoorBody {
    /// The address asked for.
    url: String,
    /// The number of the browser that asks.
    ask: String,
}

#[derive(Debug, Serialize)]
struct Pass {
    /// The address to go to.
    url: String,
}

async fn open_door(req: Request) -> Result<Response, ApiError> {
    let who = principal(&req).await?;
    let Credential::Session(session) = who.via else {
        return Err(ApiError(HostrixError::invalid(
            "a program shows its key to the application itself, in `x-hostrix-token`",
        )));
    };
    let input: DoorBody = body(&req).await?;
    let wrong = || HostrixError::invalid("`url` is not the address of an application");
    let (scheme, rest) = input.url.split_once("://").ok_or_else(wrong)?;
    if !matches!(scheme, "http" | "https") || !is_ask(&input.ask) {
        return Err(wrong().into());
    }
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(at);
    let path = path.split('#').next().unwrap_or_default();
    // Only a path of that host: `//elsewhere` is another one.
    let to = if path.starts_with('/') {
        format!("/{}", path.trim_start_matches(['/', '\\']))
    } else {
        format!("/{path}")
    };
    let state = state(&req);
    let issuer = issuer(&req)?;
    let name = host
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(name, _)| name)
        .to_ascii_lowercase();
    let domains = state.stores.domains();
    let domain = domains.by_hostname(&name).await?;
    let app = state.stores.apps().get(domain.app).await?;
    let pass = issuer.sign(
        &for_pass(host),
        PASS,
        json!({ "sub": who.user.id, "sid": session, "ask": input.ask, "to": to }),
    );
    let entry = NewEntry::new(Actor::User(who.user.id), "app.enter")
        .target(app.name)
        .app(app.id)
        .details(json!({ "domain": name }));
    record(&req, entry).await;
    let url = format!("{scheme}://{host}{ENTER}?pass={pass}");
    Ok((201, Json(Pass { url })).into_response())
}

fn issuer(req: &Request) -> Result<&Issuer, ApiError> {
    let none = "this HOSTRIX has no address (`api.public_url`)";
    let issuer = state(req).issuer.as_deref();
    issuer.ok_or_else(|| ApiError(HostrixError::Unavailable(none.into())))
}

async fn keys(req: Request) -> Result<Json<Value>, ApiError> {
    Ok(Json(issuer(&req)?.keys()))
}

async fn configuration(req: Request) -> Result<Json<Value>, ApiError> {
    let url = issuer(&req)?.url();
    Ok(Json(json!({
        "issuer": url,
        "jwks_uri": format!("{url}/.well-known/jwks.json"),
        "response_types_supported": ["id_token"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"],
    })))
}

/// The routes of this module.
pub(crate) fn routes(app: &mut App) {
    use crate::openapi::operation;
    const OPEN: &str = "/v1/doors";
    const KEYS: &str = "/.well-known/jwks.json";
    const ISSUER: &str = "/.well-known/openid-configuration";
    app.post(OPEN, open_door).doc(operation("POST", OPEN));
    app.get(KEYS, keys).doc(operation("GET", KEYS));
    app.get(ISSUER, configuration).doc(operation("GET", ISSUER));
}
