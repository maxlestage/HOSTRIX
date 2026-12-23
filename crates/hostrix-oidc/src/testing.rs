//! A provider on this machine, for the tests: real HTTP, real signatures,
//! and what it says at will.

#![allow(clippy::unwrap_used, clippy::missing_panics_doc)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// A key it signs with.
#[derive(Debug)]
pub struct SigningKey {
    id: String,
    pair: EcdsaKeyPair,
}

impl SigningKey {
    /// A new one, called `id`.
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            pair: EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap(),
        }
    }

    /// Its public half, as a provider publishes it.
    pub fn public(&self) -> Value {
        let point = self.pair.public_key().as_ref();
        json!({
            "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256", "kid": self.id,
            "x": URL_SAFE_NO_PAD.encode(&point[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&point[33..]),
        })
    }

    /// `claims`, signed.
    pub fn sign(&self, claims: &Value) -> String {
        let header = json!({ "alg": "ES256", "kid": self.id, "typ": "JWT" });
        let [header, claims] =
            [&header, claims].map(|part| URL_SAFE_NO_PAD.encode(part.to_string()));
        let message = format!("{header}.{claims}");
        let signature = self.pair.sign(&SystemRandom::new(), message.as_bytes());
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature.unwrap()))
    }
}

/// What the provider does.
#[derive(Debug)]
pub struct Said {
    /// The key it signs with, and publishes.
    pub key: SigningKey,
    /// What the next ID tokens say, over what is right; `null` takes a claim
    /// away.
    pub claims: Value,
    /// What `userinfo` answers.
    pub info: Value,
    /// Put over its discovery document.
    pub discovery: Value,
    /// The requests received: the first line, the headers, the body.
    pub asked: Vec<(String, String, String)>,
}

/// The provider.
#[derive(Debug, Clone)]
pub struct Provider {
    /// Its issuer.
    pub issuer: String,
    /// What it does.
    pub said: Arc<Mutex<Said>>,
}

fn put(over: &Value, base: &mut Value) {
    for (key, value) in over.as_object().into_iter().flatten() {
        match value {
            Value::Null => base.as_object_mut().unwrap().remove(key),
            value => base
                .as_object_mut()
                .unwrap()
                .insert(key.clone(), value.clone()),
        };
    }
}

/// The fields of a form or of an address.
pub fn fields(form: &str) -> HashMap<String, String> {
    let query = form.split_once('?').map_or(form, |(_, query)| query);
    reqwest::Url::parse(&format!("http://x/?{query}"))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

impl Provider {
    /// One that listens on a free port of this machine, for the client
    /// `hostrix`. People sign in there with [`Provider::sign_in`].
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = Provider {
            issuer: format!("http://{}", listener.local_addr().unwrap()),
            said: Arc::new(Mutex::new(Said {
                key: SigningKey::new("k1"),
                claims: json!({}),
                info: json!({}),
                discovery: json!({}),
                asked: Vec::new(),
            })),
        };
        let here = provider.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(here.clone().serve(stream));
            }
        });
        provider
    }

    /// Someone signs in at `url`, given by HOSTRIX: the `state` and the
    /// `code` they come back with. The code holds what the ID token needs.
    pub fn sign_in(&self, url: &str) -> (String, String) {
        assert!(
            url.starts_with(&format!("{}/authorize?", self.issuer)),
            "{url}"
        );
        let asked = fields(url);
        assert_eq!(asked["response_type"], "code");
        assert_eq!(asked["client_id"], "hostrix");
        assert_eq!(asked["code_challenge_method"], "S256");
        let code = format!("{}.{}", asked["nonce"], asked["code_challenge"]);
        (asked["state"].clone(), code)
    }

    async fn serve(self, mut stream: tokio::net::TcpStream) {
        let mut got = Vec::new();
        let (head, body) = loop {
            let mut part = [0; 4096];
            let Ok(read @ 1..) = stream.read(&mut part).await else {
                return;
            };
            got.extend_from_slice(&part[..read]);
            let text = String::from_utf8_lossy(&got).into_owned();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length:")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            if body.len() >= length {
                break (head.to_owned(), body.to_owned());
            }
        };
        let (first, headers) = head.split_once("\r\n").unwrap();
        let path = first.split(' ').nth(1).unwrap().to_owned();
        let (status, answer) = self.answer(&path, headers, &body);
        self.said
            .lock()
            .unwrap()
            .asked
            .push((first.to_owned(), headers.to_owned(), body));
        let answer = answer.to_string();
        let head = format!(
            "HTTP/1.1 {status} Said\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n",
            answer.len()
        );
        let _ = stream.write_all((head + &answer).as_bytes()).await;
    }

    fn answer(&self, path: &str, headers: &str, body: &str) -> (u16, Value) {
        let said = self.said.lock().unwrap();
        let issuer = &self.issuer;
        match path {
            "/.well-known/openid-configuration" => {
                let mut discovery = json!({
                    "issuer": issuer,
                    "authorization_endpoint": format!("{issuer}/authorize"),
                    "token_endpoint": format!("{issuer}/token"),
                    "jwks_uri": format!("{issuer}/keys"),
                    "userinfo_endpoint": format!("{issuer}/userinfo"),
                });
                put(&said.discovery, &mut discovery);
                (200, discovery)
            }
            "/keys" => (
                200,
                json!({ "keys": [{ "kty": "new", "strange": 1 }, said.key.public()] }),
            ),
            "/token" => {
                let asked = fields(body);
                let Some((nonce, challenge)) = asked["code"].split_once('.') else {
                    return (400, json!({ "error": "invalid_grant" }));
                };
                if crate::sha256(&asked["code_verifier"]) != challenge {
                    return (400, json!({ "error": "invalid_grant" }));
                }
                let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
                let mut claims = json!({
                    "iss": issuer, "sub": "person-1", "aud": "hostrix", "nonce": nonce,
                    "iat": now, "exp": now + 300,
                    "email": "max@example.com", "email_verified": true,
                });
                put(&said.claims, &mut claims);
                (
                    200,
                    json!({
                        "token_type": "Bearer", "access_token": "at-1",
                        "id_token": said.key.sign(&claims),
                    }),
                )
            }
            "/userinfo" if headers.contains("Bearer at-1") => (200, said.info.clone()),
            _ => (404, json!({ "error": "not here" })),
        }
    }
}
