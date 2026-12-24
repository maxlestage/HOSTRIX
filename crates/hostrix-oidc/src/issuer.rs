//! What HOSTRIX signs itself: who enters an application, for the
//! application to check it without asking.
//!
//! The key is Ed25519; its public half is published as any provider does
//! (`/.well-known/jwks.json`), so what already reads the tokens of a
//! provider reads these.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hostrix_contracts::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::refused;

/// The longest token read back.
const MAX_TOKEN: usize = 8 * 1024;

/// A pair of keys, and the start of the SHA-256 of the public one.
#[derive(Debug)]
struct Pair {
    pair: Ed25519KeyPair,
    id: String,
}

impl Pair {
    fn of(seed: &[u8; 32]) -> HostrixResult<Arc<Self>> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed)
            .map_err(|_| HostrixError::other("the key that signs the identities is not one"))?;
        let digest = Sha256::digest(pair.public_key().as_ref());
        let id = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        Ok(Arc::new(Self { pair, id }))
    }
}

/// What signs.
#[derive(Debug)]
pub struct Issuer {
    pair: RwLock<Arc<Pair>>,
    url: String,
    clock: SharedClock,
}

impl Issuer {
    /// Signs with the key made of `seed`, as the HOSTRIX at `url`.
    pub fn new(seed: &[u8; 32], url: &str, clock: SharedClock) -> HostrixResult<Self> {
        Ok(Self {
            pair: RwLock::new(Pair::of(seed)?),
            url: url.trim_end_matches('/').to_owned(),
            clock,
        })
    }

    fn pair(&self) -> Arc<Pair> {
        let pair = self.pair.read().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&pair)
    }

    /// Signs with the key made of `seed` from now on: nothing signed before
    /// is read any more.
    pub fn renew(&self, seed: &[u8; 32]) -> HostrixResult<()> {
        let new = Pair::of(seed)?;
        *self.pair.write().unwrap_or_else(PoisonError::into_inner) = new;
        Ok(())
    }

    /// The start of the SHA-256 of its public key.
    pub fn id(&self) -> String {
        self.pair().id.clone()
    }

    /// Who it says it is: the address of HOSTRIX.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Its public key, as `/.well-known/jwks.json` gives it.
    pub fn keys(&self) -> Value {
        let pair = self.pair();
        json!({ "keys": [{
            "kty": "OKP", "crv": "Ed25519", "use": "sig", "alg": "EdDSA", "kid": pair.id,
            "x": URL_SAFE_NO_PAD.encode(pair.pair.public_key().as_ref()),
        }] })
    }

    /// `claims`, for `audience`, good for `valid`.
    pub fn sign(&self, audience: &str, valid: Duration, mut claims: Value) -> String {
        let now = self.clock.now().timestamp();
        claims["iss"] = json!(self.url);
        claims["aud"] = json!(audience);
        claims["iat"] = json!(now);
        claims["exp"] = json!(now.saturating_add_unsigned(valid.as_secs()));
        let pair = self.pair();
        let header = json!({ "alg": "EdDSA", "kid": pair.id, "typ": "JWT" });
        let [header, claims] =
            [&header, &claims].map(|part| URL_SAFE_NO_PAD.encode(part.to_string()));
        let message = format!("{header}.{claims}");
        let signature = URL_SAFE_NO_PAD.encode(pair.pair.sign(message.as_bytes()));
        format!("{message}.{signature}")
    }

    /// What `token` says, when this signed it for `audience` and it still
    /// holds.
    pub fn read(&self, audience: &str, token: &str) -> HostrixResult<Value> {
        let read = || {
            if token.len() > MAX_TOKEN {
                return None;
            }
            // Only what it wrote itself: there is no algorithm to choose.
            let (message, signature) = token.rsplit_once('.')?;
            let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
            UnparsedPublicKey::new(&ED25519, self.pair().pair.public_key().as_ref())
                .verify(message.as_bytes(), &signature)
                .ok()?;
            let claims = URL_SAFE_NO_PAD.decode(message.split_once('.')?.1).ok()?;
            let claims: Value = serde_json::from_slice(&claims).ok()?;
            let holds = claims["aud"] == audience
                && claims["iss"] == self.url
                && claims["exp"].as_i64()? > self.clock.now().timestamp();
            holds.then_some(claims)
        };
        read().ok_or_else(|| refused("this was not signed here for this, or it ended"))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use hostrix_core::clock::ManualClock;

    use super::*;

    #[test]
    fn what_is_signed_is_read_back_for_its_audience_and_its_time() {
        let clock = Arc::new(ManualClock::default());
        let issuer = |seed: u8, url: &str| Issuer::new(&[seed; 32], url, clock.clone()).unwrap();
        let ours = issuer(1, "https://hostrix.example.com/");
        assert_eq!(ours.url(), "https://hostrix.example.com");
        let minute = Duration::from_secs(60);
        let token = ours.sign("shop", minute, json!({ "sub": "usr_1", "aud": "blog" }));
        assert_eq!(ours.read("shop", &token).unwrap()["sub"], "usr_1");
        assert!(ours.read("blog", &token).is_err(), "for another");
        assert!(issuer(2, ours.url()).read("shop", &token).is_err());
        assert!(
            issuer(1, "https://other.example.com")
                .read("shop", &token)
                .is_err()
        );
        let mut forged: Vec<&str> = token.split('.').collect();
        let claims = URL_SAFE_NO_PAD.encode(json!({ "aud": "shop" }).to_string());
        forged[1] = &claims;
        for wrong in [
            forged.join("."),
            String::new(),
            "a.b".into(),
            token.replace('.', ""),
        ] {
            assert!(ours.read("shop", &wrong).is_err(), "{wrong}");
        }
        // The key replaced: what it signed is not read any more.
        let other = issuer(3, ours.url());
        ours.renew(&[3; 32]).unwrap();
        assert_eq!((ours.id(), ours.keys()), (other.id(), other.keys()));
        assert!(ours.read("shop", &token).is_err(), "signed before");
        let token = ours.sign("shop", minute, json!({}));
        assert!(ours.read("shop", &token).is_ok());
        clock.advance(minute);
        assert!(ours.read("shop", &token).is_err(), "it ended");
    }

    #[test]
    fn its_public_key_reads_what_it_signs() {
        let clock = Arc::new(ManualClock::default());
        let issuer = Issuer::new(&[7; 32], "https://hostrix.example.com", clock).unwrap();
        let keys: crate::token::Keys = serde_json::from_value(issuer.keys()).unwrap();
        let token = issuer.sign("shop", Duration::from_secs(60), json!({ "sub": "usr_1" }));
        assert_eq!(keys.verify(&token).unwrap().sub, "usr_1");
    }
}
