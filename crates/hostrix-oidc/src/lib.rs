//! # HOSTRIX sign-in with a provider
//!
//! OpenID Connect over OAuth 2.0: people sign in to HOSTRIX with the account
//! they have at a provider (Google, GitLab, Keycloak, Microsoft Entra…), one
//! per installation. This crate speaks the protocol and says **who** the
//! provider recognised; which account of HOSTRIX that is, and whether it may
//! sign in, is for `hostrix-auth`.
//!
//! - The **authorization code** flow, with PKCE (S256), a `state` and a
//!   `nonce`: [`SignOn::start`] gives the address to go to and a **ticket**
//!   for the browser to keep; [`SignOn::finish`] takes the ticket with what
//!   the provider sent back. An answer brought by another browser than the
//!   one that started is refused: it does not hold the ticket.
//! - What the provider sends is **checked**: its discovery document is of the
//!   issuer configured, its ID token is signed (RS256, ES256 or Ed25519) with
//!   one of its keys, is for this client, for this very sign-in, and current.
//! - An **e-mail address** counts only when the provider says it verified it,
//!   unless told to trust it ([`Settings::trust_email`]).
//! - Every address is `https`, but on this machine; no redirect is followed;
//!   an answer is read up to 1 MiB, in 10 seconds.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hostrix_contracts::prelude::*;
use reqwest::Url;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};

mod token;

#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;

use token::{Claims, Keys};

/// How long someone has to sign in at the provider.
pub const ATTEMPT_MINUTES: i64 = 10;
/// The most sign-ins under way at once.
const MAX_ATTEMPTS: usize = 2000;
/// The most of one address: the oldest gives way.
const MAX_ATTEMPTS_PER_ADDRESS: usize = 20;
/// How long what the provider says of itself is kept, in minutes.
const DISCOVERY_MINUTES: i64 = 60;
/// How long between two reads of its keys for one that is not known, in
/// seconds.
const KEYS_AGAIN_SECS: i64 = 60;
/// The most read of an answer.
const MAX_ANSWER: usize = 1024 * 1024;

/// The provider, and how HOSTRIX is known there.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Its issuer (`https://accounts.google.com`).
    pub issuer: String,
    /// What people call it (`Google`).
    pub name: String,
    /// The identifier of HOSTRIX there.
    pub client_id: String,
    /// Its secret there, unless it is a public client.
    pub client_secret: Option<Secret<String>>,
    /// Where the provider sends people back: the dashboard.
    pub redirect_uri: String,
    /// Whether an address the provider does not say it verified counts.
    pub trust_email: bool,
}

/// A sign-in that begins.
#[derive(Debug, Clone)]
pub struct Started {
    /// Where to send the browser.
    pub url: String,
    /// For the browser to keep, and to give back with the answer.
    pub ticket: Secret<String>,
}

/// Who the provider recognised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The provider.
    pub issuer: String,
    /// The person, there: never given to another one.
    pub subject: String,
    /// Their e-mail address, when it counts.
    pub email: Option<String>,
}

/// What the browser brings back from the provider.
#[derive(Debug, Clone)]
pub struct Returned {
    /// The `state` of the address it came back to.
    pub state: String,
    /// The `code` of that address.
    pub code: Secret<String>,
}

/// What the provider says of itself.
#[derive(Debug, Clone, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    userinfo_endpoint: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

#[derive(Debug)]
struct Known {
    discovery: Discovery,
    read_at: Timestamp,
    keys: Keys,
    keys_at: Timestamp,
}

#[derive(Debug)]
struct Attempt {
    /// The SHA-256 of its `state`.
    state: String,
    nonce: String,
    verifier: Secret<String>,
    address: Option<String>,
    started_at: Timestamp,
    /// Once the provider answered: a second factor may still be asked.
    identity: Option<Identity>,
}

/// The sign-ins with the provider.
#[derive(Debug)]
pub struct SignOn {
    settings: Settings,
    clock: SharedClock,
    client: reqwest::Client,
    known: tokio::sync::Mutex<Option<Known>>,
    attempts: Mutex<HashMap<String, Attempt>>,
}

#[derive(Deserialize)]
struct Tokens {
    id_token: Option<String>,
    access_token: Option<String>,
}

#[derive(Deserialize)]
struct Refusal {
    error: Option<String>,
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
    email: Option<String>,
    #[serde(default, deserialize_with = "token::yes")]
    email_verified: bool,
}

/// Whether `url` is HTTPS, or HTTP to this very machine.
fn safe(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    })
}

fn refused(why: impl Into<String>) -> HostrixError {
    HostrixError::Unauthenticated(why.into())
}

/// 256 random bits, fit for an address.
fn random() -> HostrixResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| HostrixError::Unavailable(format!("no randomness from the system: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn sha256(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

/// `pairs` as a form is sent.
fn form(pairs: &[(&str, &str)]) -> HostrixResult<String> {
    let mut url = Url::parse("http://form/").map_err(|e| HostrixError::other(e.to_string()))?;
    url.query_pairs_mut().extend_pairs(pairs);
    Ok(url.query().unwrap_or_default().to_owned())
}

/// One value, as a form writes it.
fn encoded(value: &str) -> HostrixResult<String> {
    Ok(form(&[("", value)])?.trim_start_matches('=').to_owned())
}

impl SignOn {
    /// With the provider of `settings`. Nothing is asked of it yet: HOSTRIX
    /// starts without it.
    pub fn new(settings: Settings, clock: SharedClock) -> HostrixResult<Self> {
        for (what, url) in [
            ("the issuer", &settings.issuer),
            ("the address to come back to", &settings.redirect_uri),
        ] {
            if !safe(url) {
                return Err(HostrixError::Config(format!(
                    "{what} of the sign-in must be https:// (it is `{url}`)"
                )));
            }
        }
        let client = reqwest::Client::builder()
            .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HostrixError::other(format!("cannot build the HTTP client: {e}")))?;
        Ok(SignOn {
            settings,
            clock,
            client,
            known: tokio::sync::Mutex::new(None),
            attempts: Mutex::default(),
        })
    }

    /// What people call the provider.
    pub fn name(&self) -> &str {
        &self.settings.name
    }

    fn attempts(&self) -> std::sync::MutexGuard<'_, HashMap<String, Attempt>> {
        let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.clock.now();
        attempts.retain(|_, a| (now - a.started_at).num_minutes() < ATTEMPT_MINUTES);
        attempts
    }

    fn unreachable(&self, why: impl std::fmt::Display) -> HostrixError {
        HostrixError::Unavailable(format!("{}: {why}", self.settings.name))
    }

    /// The JSON answered to `request`, with its status.
    async fn answer(&self, request: reqwest::RequestBuilder) -> HostrixResult<(u16, Vec<u8>)> {
        // Without the address: it may hold what is not to be written.
        let failed = |e: reqwest::Error| self.unreachable(e.without_url());
        let mut response = request
            .header("accept", "application/json")
            .send()
            .await
            .map_err(failed)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(part) = response.chunk().await.map_err(failed)? {
            body.extend_from_slice(&part);
            if body.len() > MAX_ANSWER {
                return Err(self.unreachable("its answer is longer than 1 MiB"));
            }
        }
        Ok((status, body))
    }

    async fn read<T: DeserializeOwned>(&self, url: &str, what: &str) -> HostrixResult<T> {
        let (status, body) = self.answer(self.client.get(url)).await?;
        if status != 200 {
            return Err(self.unreachable(format!("{what} answered {status}")));
        }
        serde_json::from_slice(&body)
            .map_err(|e| self.unreachable(format!("{what} is not what is expected: {e}")))
    }

    /// What the provider says of itself, read again after an hour.
    async fn discovery(&self) -> HostrixResult<Discovery> {
        let mut known = self.known.lock().await;
        let now = self.clock.now();
        if let Some(known) = known.as_ref()
            && (now - known.read_at).num_minutes() < DISCOVERY_MINUTES
        {
            return Ok(known.discovery.clone());
        }
        let issuer = &self.settings.issuer;
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let found: Discovery = self.read(&url, "its discovery document").await?;
        if found.issuer != *issuer {
            return Err(HostrixError::Config(format!(
                "{}: its issuer is `{}`, not `{issuer}`: write it so in oidc.issuer",
                self.settings.name, found.issuer
            )));
        }
        let endpoints = [
            Some(&found.authorization_endpoint),
            Some(&found.token_endpoint),
            Some(&found.jwks_uri),
            found.userinfo_endpoint.as_ref(),
        ];
        if let Some(url) = endpoints.into_iter().flatten().find(|url| !safe(url)) {
            return Err(self.unreachable(format!("`{url}` is not https://")));
        }
        let keys = self.read(&found.jwks_uri, "its keys").await?;
        *known = Some(Known {
            discovery: found.clone(),
            read_at: now,
            keys,
            keys_at: now,
        });
        Ok(found)
    }

    /// Begins a sign-in, asked from `address`.
    pub async fn start(&self, address: Option<&str>) -> HostrixResult<Started> {
        let discovery = self.discovery().await?;
        let (ticket, state, nonce, verifier) = (random()?, random()?, random()?, random()?);
        let mut url = Url::parse(&discovery.authorization_endpoint)
            .map_err(|e| self.unreachable(format!("its address to sign in at: {e}")))?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &self.settings.client_id),
            ("redirect_uri", &self.settings.redirect_uri),
            ("scope", "openid email"),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &sha256(&verifier)),
            ("code_challenge_method", "S256"),
        ]);
        let mut attempts = self.attempts();
        let mut own: Vec<(Timestamp, String)> = attempts
            .iter()
            .filter(|(_, a)| a.address.as_deref() == address)
            .map(|(key, a)| (a.started_at, key.clone()))
            .collect();
        if own.len() >= MAX_ATTEMPTS_PER_ADDRESS {
            own.sort();
            attempts.remove(&own[0].1);
        }
        if attempts.len() >= MAX_ATTEMPTS {
            return Err(HostrixError::LimitExceeded(
                "too many sign-ins are under way: try again in a few minutes".to_owned(),
            ));
        }
        attempts.insert(
            sha256(&ticket),
            Attempt {
                state: sha256(&state),
                nonce,
                verifier: Secret::new(verifier),
                address: address.map(str::to_owned),
                started_at: self.clock.now(),
                identity: None,
            },
        );
        Ok(Started {
            url: url.into(),
            ticket: Secret::new(ticket),
        })
    }

    /// Who signed in, for the browser that holds `ticket`, with what it
    /// brought back. An answer is used once; the ticket then says who it
    /// was, without it, until [`forget`](Self::forget) or its end: HOSTRIX
    /// may ask a second factor in between.
    pub async fn finish(
        &self,
        ticket: &str,
        returned: Option<&Returned>,
    ) -> HostrixResult<Identity> {
        let over = || refused("this sign-in is over: start again");
        let key = sha256(ticket);
        // Taken out meanwhile: the same answer is not tried twice.
        let mut attempt = {
            let mut attempts = self.attempts();
            if let Some(identity) = attempts.get(&key).and_then(|a| a.identity.clone()) {
                return Ok(identity);
            }
            let returned = returned.ok_or_else(over)?;
            // Not of this sign-in: it still waits for its own.
            if attempts.get(&key).ok_or_else(over)?.state != sha256(&returned.state) {
                return Err(over());
            }
            attempts.remove(&key).ok_or_else(over)?
        };
        let returned = returned.ok_or_else(over)?;
        let identity = self.exchange(&attempt, returned).await?;
        attempt.identity = Some(identity.clone());
        self.attempts().insert(key, attempt);
        Ok(identity)
    }

    /// The sign-in of `ticket` is done.
    pub fn forget(&self, ticket: &str) {
        self.attempts().remove(&sha256(ticket));
    }

    async fn exchange(&self, attempt: &Attempt, returned: &Returned) -> HostrixResult<Identity> {
        let discovery = self.discovery().await?;
        let settings = &self.settings;
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", returned.code.expose().as_str()),
            ("redirect_uri", &settings.redirect_uri),
            ("code_verifier", attempt.verifier.expose()),
        ];
        let mut request = self.client.post(&discovery.token_endpoint);
        // `Basic` is what every provider takes unless it says otherwise.
        let methods = discovery.token_endpoint_auth_methods_supported.as_deref();
        let takes = |method: &str| methods.is_some_and(|m| m.iter().any(|m| m == method));
        match &settings.client_secret {
            Some(secret) if takes("client_secret_post") && !takes("client_secret_basic") => {
                fields.push(("client_id", &settings.client_id));
                fields.push(("client_secret", secret.expose()));
            }
            Some(secret) => {
                let pair = format!(
                    "{}:{}",
                    encoded(&settings.client_id)?,
                    encoded(secret.expose())?
                );
                request =
                    request.header("authorization", format!("Basic {}", STANDARD.encode(pair)));
            }
            None => fields.push(("client_id", &settings.client_id)),
        }
        let request = request
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form(&fields)?);
        let (status, body) = self.answer(request).await?;
        if status != 200 {
            let said = serde_json::from_slice::<Refusal>(&body)
                .ok()
                .and_then(|r| r.error)
                .unwrap_or_default();
            tracing::warn!(
                provider = settings.name,
                status,
                error = said,
                "a sign-in was refused"
            );
            return Err(match said.as_str() {
                "invalid_client" | "unauthorized_client" => HostrixError::Config(format!(
                    "{} does not know this HOSTRIX: check oidc.client_id and its secret",
                    settings.name
                )),
                "invalid_grant" => refused("this sign-in is over: start again"),
                _ => self.unreachable(format!("it refused the sign-in ({status})")),
            });
        }
        let tokens: Tokens = serde_json::from_slice(&body)
            .map_err(|_| self.unreachable("its answer is not what is expected"))?;
        let id_token = tokens
            .id_token
            .ok_or_else(|| self.unreachable("it sent no ID token: is it OpenID Connect?"))?;
        let claims = self.claims(&id_token).await?;
        claims.check(
            &settings.issuer,
            &settings.client_id,
            &attempt.nonce,
            self.clock.now().timestamp(),
        )?;
        let mut email = (claims.email, claims.email_verified);
        // Some only give it apart.
        if email.0.is_none()
            && let (Some(url), Some(token)) = (&discovery.userinfo_endpoint, &tokens.access_token)
        {
            match self.user_info(url, token).await {
                Ok(info) if info.sub == claims.sub => email = (info.email, info.email_verified),
                Ok(_) => return Err(refused("the provider answered about someone else")),
                Err(error) => tracing::warn!(%error, "the address of a sign-in was not read"),
            }
        }
        Ok(Identity {
            issuer: claims.iss,
            subject: claims.sub,
            email: email
                .0
                .filter(|address| address.contains('@') && (email.1 || settings.trust_email)),
        })
    }

    async fn user_info(&self, url: &str, token: &str) -> HostrixResult<UserInfo> {
        let (status, body) = self.answer(self.client.get(url).bearer_auth(token)).await?;
        serde_json::from_slice(&body)
            .ok()
            .filter(|_| status == 200)
            .ok_or_else(|| self.unreachable(format!("who signed in: it answered {status}")))
    }

    /// What `id_token` says, once its signature is checked: with the keys
    /// known, then with those of now, for a provider that changed them.
    async fn claims(&self, id_token: &str) -> HostrixResult<Claims> {
        let mut known = self.known.lock().await;
        let Some(known) = known.as_mut() else {
            return Err(self.unreachable("its keys are not known"));
        };
        let now = self.clock.now();
        if !known.keys.holds_that_of(id_token)
            && (now - known.keys_at).num_seconds() >= KEYS_AGAIN_SECS
        {
            known.keys = self.read(&known.discovery.jwks_uri, "its keys").await?;
            known.keys_at = now;
        }
        known.keys.verify(id_token)
    }
}
