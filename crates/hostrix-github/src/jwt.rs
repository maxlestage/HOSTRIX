//! The private key of the GitHub App and the JWTs it signs (RS256).
//!
//! GitHub accepts a JWT valid for at most ten minutes, whose `iss` is the App.
//! It is dated a minute in the past, so that a clock a little ahead of
//! GitHub's still works.

use std::fmt;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hostrix_contracts::prelude::*;
use rsa::PrivateKey;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use serde::{Deserialize, Serialize};

/// How far in the past a JWT starts, for clocks a little ahead.
pub const JWT_BACKDATE_SECS: i64 = 60;
/// How long a JWT lasts, under the ten minutes GitHub allows.
pub const JWT_LIFETIME_SECS: i64 = 9 * 60;

/// The private key of the App. Its `Debug` never shows it.
#[derive(Clone)]
pub struct AppKey(SigningKey<Sha256>);

impl fmt::Debug for AppKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AppKey(***)")
    }
}

impl AppKey {
    /// The key, from the PEM GitHub gives (`BEGIN RSA PRIVATE KEY`) or PKCS#8
    /// (`BEGIN PRIVATE KEY`).
    pub fn from_pem(pem: &str) -> HostrixResult<Self> {
        let pem = pem.trim();
        let key = if pem.starts_with("-----BEGIN RSA PRIVATE KEY-----") {
            PrivateKey::from_pkcs1_pem(pem).map_err(|e| e.to_string())
        } else if pem.starts_with("-----BEGIN PRIVATE KEY-----") {
            PrivateKey::from_pkcs8_pem(pem).map_err(|e| e.to_string())
        } else {
            Err("expected `BEGIN RSA PRIVATE KEY` or `BEGIN PRIVATE KEY`".into())
        }
        .map_err(|e| {
            HostrixError::Config(format!(
                "the private key of the GitHub App is not valid: {e}"
            ))
        })?;
        Ok(Self::from_key(key))
    }

    /// The key in a file.
    pub fn from_file(path: &Path) -> HostrixResult<Self> {
        let pem = std::fs::read_to_string(path).map_err(|e| {
            HostrixError::Config(format!(
                "cannot read the private key of the GitHub App at {}: {e}",
                path.display()
            ))
        })?;
        Self::from_pem(&pem)
    }

    /// A key already decoded.
    pub fn from_key(key: PrivateKey) -> Self {
        Self(SigningKey::new(key))
    }

    /// A JWT for the App `app_id` (its id or its client id), at `now`.
    pub fn jwt(&self, app_id: &str, now: Timestamp) -> String {
        let iat = now.timestamp() - JWT_BACKDATE_SECS;
        let claims = Claims {
            iat,
            exp: iat + JWT_BACKDATE_SECS + JWT_LIFETIME_SECS,
            iss: app_id.to_string(),
        };
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap_or_default());
        let signed = format!("{header}.{claims}");
        let signature = self.0.sign(signed.as_bytes()).to_vec();
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

/// What a JWT of the App says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// When it starts (seconds since 1970).
    pub iat: i64,
    /// When it ends.
    pub exp: i64,
    /// The App.
    pub iss: String,
}
