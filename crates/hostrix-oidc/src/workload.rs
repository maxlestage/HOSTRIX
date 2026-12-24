//! Programs that prove who they are without a secret kept anywhere.
//!
//! Whoever runs a program (a CI, a cloud, another HOSTRIX) signs it a token
//! that says which one it is and for whom it is made. [`Workloads::verify`]
//! checks it as an ID token is: with the keys its issuer publishes, and its
//! dates. Which issuers are listened to, and what a program may do, is for
//! `hostrix-auth`: ask it before, nothing is read from an issuer nobody
//! trusts.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::*;
use serde::Deserialize;

use crate::token::{Keys, unverified_issuer};
use crate::web::Web;
use crate::{DISCOVERY_MINUTES, KEYS_AGAIN_SECS, refused, safe};

/// The most issuers whose keys are kept.
const MAX_ISSUERS: usize = 100;

/// Who a program is, once its token was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Who says so.
    pub issuer: String,
    /// The program, there.
    pub subject: String,
    /// For whom the token was made.
    pub audiences: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
}

#[derive(Debug, Clone)]
struct Known {
    keys: Arc<Keys>,
    read_at: Timestamp,
}

/// What checks the tokens of programs.
#[derive(Debug)]
pub struct Workloads {
    web: Web,
    clock: SharedClock,
    known: Mutex<HashMap<String, Known>>,
}

/// Who `token` says its issuer is, unchecked: to know whether it is worth
/// checking.
pub fn issuer_of(token: &str) -> HostrixResult<String> {
    unverified_issuer(token).ok_or_else(|| HostrixError::invalid("this is not a signed token"))
}

/// Refuses an issuer whose keys could not be read safely.
pub fn check_issuer(issuer: &str) -> HostrixResult<()> {
    if safe(issuer) {
        return Ok(());
    }
    Err(HostrixError::invalid(format!(
        "the issuer must be an https:// address (it is `{issuer}`)"
    )))
}

impl Workloads {
    /// Nothing is read yet.
    pub fn new(clock: SharedClock) -> HostrixResult<Self> {
        Ok(Workloads {
            web: Web::new()?,
            clock,
            known: Mutex::default(),
        })
    }

    async fn read(&self, issuer: &str) -> HostrixResult<Known> {
        check_issuer(issuer)?;
        let failed = |why: String| HostrixError::Unavailable(format!("{issuer}: {why}"));
        let url = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let discovery = self.web.read(&url, "its discovery document").await;
        let Discovery {
            issuer: said,
            jwks_uri,
        } = discovery.map_err(failed)?;
        if said != issuer {
            return Err(failed(format!("it says it is `{said}`")));
        }
        if !safe(&jwks_uri) {
            return Err(failed(format!("`{jwks_uri}` is not https://")));
        }
        let keys: Keys = self.web.read(&jwks_uri, "its keys").await.map_err(failed)?;
        let known = Known {
            keys: Arc::new(keys),
            read_at: self.clock.now(),
        };
        let mut all = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MAX_ISSUERS {
            all.clear();
        }
        all.insert(issuer.to_owned(), known.clone());
        Ok(known)
    }

    /// Who the holder of `token` is, according to `issuer`.
    pub async fn verify(&self, issuer: &str, token: &str) -> HostrixResult<Program> {
        let now = self.clock.now();
        let known = {
            let all = self.known.lock().unwrap_or_else(PoisonError::into_inner);
            all.get(issuer).cloned()
        };
        let known = match known {
            Some(known) => {
                let age = (now - known.read_at).num_seconds();
                // One that changed its keys is read again, not at each try.
                let missing = !known.keys.holds_that_of(token) && age >= KEYS_AGAIN_SECS;
                if missing || age >= DISCOVERY_MINUTES * 60 {
                    self.read(issuer).await?
                } else {
                    known
                }
            }
            None => self.read(issuer).await?,
        };
        let claims = known.keys.verify(token)?;
        claims.check_dates(issuer, now.timestamp())?;
        let audiences = claims.audiences();
        if audiences.is_empty() {
            return Err(refused("the token does not say for whom it is"));
        }
        Ok(Program {
            issuer: claims.iss,
            subject: claims.sub,
            audiences,
        })
    }
}
