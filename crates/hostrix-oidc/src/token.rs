//! ID tokens: their signature, and what they must say.

use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ED25519, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents,
    UnparsedPublicKey,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Deserializer};

use crate::refused;

/// How far apart the two clocks may be, in seconds.
const LEEWAY: i64 = 60;
/// The longest ID token read.
const MAX_TOKEN: usize = 64 * 1024;

/// `true`, or the `"true"` some providers write.
pub(crate) fn yes<'de, D: Deserializer<'de>>(from: D) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(from)?;
    Ok(value == true || value == "true")
}

/// The keys a provider signs with.
#[derive(Debug, Deserialize)]
pub(crate) struct Keys {
    /// Each read apart: a kind not known does not hide the others.
    keys: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct Key {
    kty: String,
    kid: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    crv: Option<String>,
    n: Option<String>,
    e: Option<String>,
    x: Option<String>,
    y: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
    crit: Option<serde_json::Value>,
}

/// What an ID token says.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Claims {
    pub iss: String,
    pub sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: i64,
    iat: i64,
    nonce: Option<String>,
    pub email: Option<String>,
    #[serde(default, deserialize_with = "yes")]
    pub email_verified: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Several(Vec<String>),
}

fn decoded(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

fn header(token: &str) -> Option<Header> {
    serde_json::from_slice(&decoded(token.split('.').next()?)?).ok()
}

impl Key {
    /// Whether it may have signed what `header` heads.
    fn suits(&self, header: &Header) -> bool {
        let curve = self.crv.as_deref();
        self.usage.as_deref().is_none_or(|u| u == "sig")
            && (header.kid.is_none() || self.kid == header.kid)
            && match header.alg.as_str() {
                "RS256" => self.kty == "RSA",
                "ES256" => self.kty == "EC" && curve == Some("P-256"),
                "EdDSA" => self.kty == "OKP" && curve == Some("Ed25519"),
                // `none`, and those whose key is the client's secret, too.
                _ => false,
            }
    }

    fn signed(&self, message: &[u8], signature: &[u8]) -> Option<()> {
        let part = |text: &Option<String>| decoded(text.as_deref()?);
        match self.kty.as_str() {
            "RSA" => {
                let (n, e) = (part(&self.n)?, part(&self.e)?);
                RsaPublicKeyComponents { n: &n, e: &e }
                    .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
                    .ok()
            }
            "EC" => {
                let (x, y) = (part(&self.x)?, part(&self.y)?);
                let point = [&[4][..], &x, &y].concat();
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
                    .verify(message, signature)
                    .ok()
            }
            "OKP" => UnparsedPublicKey::new(&ED25519, part(&self.x)?)
                .verify(message, signature)
                .ok(),
            _ => None,
        }
    }
}

impl Keys {
    fn suiting(&self, header: &Header) -> impl Iterator<Item = Key> {
        self.keys
            .iter()
            .filter_map(|key| serde_json::from_value::<Key>(key.clone()).ok())
            .filter(|key| key.suits(header))
    }

    /// Whether one of them may have signed `token`.
    pub(crate) fn holds_that_of(&self, token: &str) -> bool {
        header(token).is_some_and(|header| self.suiting(&header).next().is_some())
    }

    /// What `token` says, if one of them signed it.
    pub(crate) fn verify(&self, token: &str) -> HostrixResult<Claims> {
        self.verified(token)
            .ok_or_else(|| refused("the ID token is not signed by the provider"))
    }

    fn signed(&self, header: &Header, message: &str, signature: &[u8]) -> Option<()> {
        self.suiting(header)
            .find_map(|key| key.signed(message.as_bytes(), signature))
    }

    /// Whether one of them signed `message`, headed by `head`.
    #[cfg(test)]
    pub(crate) fn signs(&self, head: &str, message: &str, signature: &[u8]) -> bool {
        header(head).is_some_and(|header| self.signed(&header, message, signature).is_some())
    }

    fn verified(&self, token: &str) -> Option<Claims> {
        if token.len() > MAX_TOKEN {
            return None;
        }
        let (message, signature) = token.rsplit_once('.')?;
        let (_, claims) = message.split_once('.')?;
        // Three parts, no more.
        if claims.contains('.') {
            return None;
        }
        let header = header(token)?;
        if header.crit.is_some() {
            return None;
        }
        self.signed(&header, message, &decoded(signature)?)?;
        serde_json::from_slice(&decoded(claims)?).ok()
    }
}

/// The issuer `token` says it has, whoever wrote it.
pub(crate) fn unverified_issuer(token: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Issuer {
        iss: String,
    }
    if token.len() > MAX_TOKEN {
        return None;
    }
    let claims = decoded(token.split('.').nth(1)?)?;
    serde_json::from_slice::<Issuer>(&claims)
        .ok()
        .map(|claims| claims.iss)
}

impl Claims {
    /// For whom they are.
    pub(crate) fn audiences(&self) -> Vec<String> {
        match &self.aud {
            Audience::One(one) => vec![one.clone()],
            Audience::Several(all) => all.clone(),
        }
    }

    /// Checks that they are of `issuer`, of someone, and current at `now`.
    pub(crate) fn check_dates(&self, issuer: &str, now: i64) -> HostrixResult<()> {
        let wrong = if self.iss != issuer {
            "is of another issuer"
        } else if self.exp <= now.saturating_sub(LEEWAY) {
            "is over: are the clocks right?"
        } else if self.iat > now.saturating_add(LEEWAY) {
            "is of later: are the clocks right?"
        } else if self.sub.is_empty() || self.sub.len() > 255 {
            "does not say who"
        } else {
            return Ok(());
        };
        Err(refused(format!("the ID token {wrong}")))
    }

    /// Checks that they are of `issuer`, for `client`, for the sign-in of
    /// `nonce`, and current at `now`.
    pub(crate) fn check(
        &self,
        issuer: &str,
        client: &str,
        nonce: &str,
        now: i64,
    ) -> HostrixResult<()> {
        let ours = match &self.aud {
            Audience::One(one) => one == client,
            Audience::Several(all) => {
                all.iter().any(|one| one == client)
                    && (all.len() == 1 || self.azp.as_deref() == Some(client))
            }
        } && self.azp.as_deref().is_none_or(|azp| azp == client);
        self.check_dates(issuer, now)?;
        let wrong = if !ours {
            "is for another client"
        } else if self.nonce.as_deref() != Some(nonce) {
            "is of another sign-in"
        } else {
            return Ok(());
        };
        Err(refused(format!("the ID token {wrong}")))
    }
}
