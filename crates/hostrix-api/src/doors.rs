//! The door of the applications that ask who comes in (`[access]`).
//!
//! The proxy asks [`Door`] at each request to one of them. A browser that is
//! not known is sent to the dashboard, signs in there if it has to, and
//! comes back with a pass; from then on a cookie of the application says who
//! it is. A program shows its key instead (`x-hostrix-token`). Neither is
//! believed for long: the session, the account, its roles and the rules of
//! access are looked at again as one goes.
//!
//! Where the environment asks its visitors for a password
//! (`PUT /v1/apps/:id/environments/:env/password`), whoever types it comes in
//! too, without an account: the application is told of nobody.
//!
//! - `POST /v1/doors` `{url, ask}` → `201` `{url}`: the address to go back
//!   to, with a pass.
//! - `GET /.well-known/jwks.json`, `GET /.well-known/openid-configuration`:
//!   what checks who the application is told comes in.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit as _, Mac as _};
use hostrix_auth::{Credential, Principal, Throttle, ThrottleSettings};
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

/// The password the visitors of an environment are asked for.
#[derive(Debug)]
struct Asked {
    environment: EnvironmentId,
    /// Its hash, which also signs who came in with it: another password, and
    /// everybody is asked again.
    hash: String,
}

/// How a cookie of the door starts, when it was given for a password.
const GUEST: &str = "guest.";
/// What signs the cookie of a guest.
type Signed = Hmac<Sha256>;

impl Asked {
    fn signs(&self, until: i64) -> Option<Signed> {
        let mut mac = <Signed>::new_from_slice(self.hash.as_bytes()).ok()?;
        mac.update(format!("guest {} {until}", self.environment).as_bytes());
        Some(mac)
    }

    /// What a browser shows until `until`, in seconds.
    fn pass(&self, until: i64) -> Option<String> {
        let mac = self.signs(until)?.finalize().into_bytes();
        let mac: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        Some(format!("{GUEST}{until}.{mac}"))
    }

    /// Whether `held` was given for this password, and is good at `now`.
    fn admits(&self, held: &str, now: i64) -> bool {
        let known = || {
            let (until, mac) = held.strip_prefix(GUEST)?.split_once('.')?;
            let until = until.parse().ok().filter(|until| now < *until)?;
            let bytes: Option<Vec<u8>> = (0..mac.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(mac.get(at..at + 2)?, 16).ok())
                .collect();
            self.signs(until)?.verify_slice(&bytes?).ok()
        };
        known().is_some()
    }
}

/// The field `name` of the form `sent`.
fn typed_in(sent: &str, name: &str) -> Option<String> {
    let value = sent.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })?;
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => {
                let digits = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
            }
            b'+' => b' ',
            other => other,
        });
    }
    String::from_utf8(out).ok()
}

/// Only a path of the application: `//elsewhere` is another one, and a pass
/// is asked for once.
fn path_only(to: &str) -> String {
    let path = to.trim_start_matches(['/', '\\']);
    match path.contains(char::is_control) || path.starts_with(ENTER.trim_start_matches('/')) {
        true => "/".to_owned(),
        false => format!("/{path}"),
    }
}

/// How many wrong passwords are taken: a visitor may be wrong, and nobody
/// keeps the others of a site out by being so.
const WRONG: ThrottleSettings = ThrottleSettings {
    account_failures: 500,
    address_failures: 10,
    window: Duration::from_secs(15 * 60),
    first_lock: Duration::from_secs(60),
    max_lock: Duration::from_secs(3600),
};

/// The password of a host, and when it was looked at.
type Password = (Instant, Option<Arc<Asked>>);

/// Who opens the applications that ask who comes in.
pub struct Door {
    state: ApiState,
    seen: Mutex<HashMap<Seen, (Instant, Told)>>,
    passwords: Mutex<HashMap<String, Password>>,
    wrong: Throttle,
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
            passwords: Mutex::default(),
            wrong: Throttle::new(WRONG),
        }
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, HashMap<Seen, (Instant, Told)>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The password the visitors of `host` are asked for.
    async fn asked_at(&self, host: &str) -> HostrixResult<Option<Arc<Asked>>> {
        let name = named(host);
        let known = || {
            self.passwords
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if let Some((at, asked)) = known().get(&name)
            && at.elapsed() < BELIEVED
        {
            return Ok(asked.clone());
        }
        let stores = &self.state.stores;
        let environment = match stores.domains().by_hostname(&name).await {
            Ok(domain) => Some(domain.environment),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let asked = match environment {
            Some(environment) => stores.environments().password(environment).await?,
            None => None,
        };
        let asked = asked.map(|asked| {
            Arc::new(Asked {
                environment: asked.environment,
                hash: asked.hash,
            })
        });
        let mut known = known();
        if known.len() >= REMEMBERED {
            known.retain(|_, (at, _)| at.elapsed() < BELIEVED);
        }
        if known.len() < REMEMBERED {
            known.insert(name, (Instant::now(), asked.clone()));
        }
        Ok(asked)
    }

    /// The answer to a visitor who typed a password.
    async fn typed(&self, asked: &Asked, visit: &Visit, sent: &str) -> Verdict {
        let to = path_only(&typed_in(sent, "to").unwrap_or_default());
        let password = typed_in(sent, "password").unwrap_or_default();
        let (site, from) = (asked.environment.to_string(), visit.from.to_string());
        let now = self.state.stores.clock().now();
        let Ok(trying) = self.wrong.begin(&site, Some(&from), now) else {
            return refuse(429, "too many passwords tried: wait a few minutes");
        };
        if !hostrix_auth::verify_password(password.trim(), &asked.hash).await {
            self.wrong.failed(&site, Some(&from), now);
            return Verdict::Ask {
                wrong: true,
                team: self.state.issuer.is_some(),
                to,
            };
        }
        drop(trying);
        let [door, _] = COOKIES[usize::from(visit.https)];
        let pass = asked.pass(now.timestamp() + visit.session_secs);
        Verdict::Go {
            to,
            cookie: pass.map(|pass| set_cookie(door, &pass, visit.session_secs, visit.https)),
        }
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

/// The name in `host`, without its port.
fn named(host: &str) -> String {
    host.rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(host, |(name, _)| name)
        .to_ascii_lowercase()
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
        let asked = match self.asked_at(&visit.host).await {
            Ok(asked) => asked.filter(|_| !visit.team),
            Err(error) => return refused(&error),
        };
        if let Some(sent) = &visit.typed {
            return match &asked {
                Some(asked) => self.typed(asked, &visit, sent.expose()).await,
                // None is asked for any more.
                None => Verdict::Go {
                    to: "/".to_owned(),
                    cookie: None,
                },
            };
        }
        if let Some(asked) = &asked {
            let [door, _] = COOKIES[usize::from(visit.https)];
            let now = self.state.stores.clock().now().timestamp();
            if cookie(&visit.cookies, door).is_some_and(|held| asked.admits(held, now)) {
                return Verdict::Enter(Vec::new());
            }
            // The page that asks, looked at again.
            if visit.path_and_query == ENTER {
                return Verdict::Go {
                    to: "/".to_owned(),
                    cookie: None,
                };
            }
        }
        let first = |team| Verdict::Ask {
            wrong: false,
            team,
            to: path_only(&visit.path_and_query),
        };
        let Some(issuer) = self.state.issuer.as_deref() else {
            if asked.is_some() {
                return match visit.page {
                    true => first(false),
                    false => refuse(401, "this site asks its visitors for a password"),
                };
            }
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
            // An ended session signs in again; an account that sees nothing
            // here may still know the password.
            Some(Err(error))
                if error.kind() != ErrorKind::Unauthenticated
                    && (asked.is_none() || error.kind() != ErrorKind::PermissionDenied) =>
            {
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
        if asked.is_some() {
            return first(true);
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
    let to = path_only(path);
    let state = state(&req);
    let issuer = issuer(&req)?;
    let name = named(host);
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
