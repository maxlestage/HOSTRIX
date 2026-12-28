//! Notifications on the devices of people: the phone, once the dashboard is
//! on its home screen, or the browser of a computer.
//!
//! They go through the push service of the browser (Apple, Google, Mozilla,
//! Microsoft), as Web Push says (RFC 8030): no account there, no
//! application to install. The service carries what it cannot read: each
//! message is encrypted for the device alone (RFC 8291, [`encrypt`]), and
//! the server says who it is with a key of its own (RFC 8292, [`Key`]).
//!
//! The address of a device is given by its browser, so by who asks: only
//! those of the push services known are written to ([`check_endpoint`]).

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ECDH_P256};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use hostrix_contracts::events::Severity;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// Where browsers have their messages kept: `*.` is any name below.
pub const SERVICES: [&str; 5] = [
    "fcm.googleapis.com",
    "updates.push.services.mozilla.com",
    "web.push.apple.com",
    "*.push.apple.com",
    "*.notify.windows.com",
];

/// The most a message holds, in bytes: every service takes 4096 of them once
/// encrypted.
const LARGEST: usize = 3000;
/// Messages are filled up to a multiple of this: their length says nothing.
const BLOCK: usize = 512;
/// The size of a record, as the header says it.
const RECORD: u32 = 4096;
/// How long a signature is used, and how long it is good for.
const SIGNED_FOR: i64 = 3600;
const GOOD_FOR: i64 = 12 * 3600;

/// A device to write to, as its browser describes it.
#[derive(Clone, PartialEq, Eq)]
pub struct Device {
    /// Where its messages are left.
    pub endpoint: String,
    /// Its public key (`p256dh`), in base64url.
    pub public_key: String,
    /// The secret it shares with this server (`auth`), in base64url.
    pub auth: String,
}

/// Whoever has the address can be told apart: it is not written in the logs.
impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device").finish_non_exhaustive()
    }
}

/// What a device shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// The first line.
    pub title: String,
    /// The next ones.
    pub body: String,
    /// What it is about: a newer one takes the place of an older one.
    pub tag: String,
    /// The page of the dashboard it opens.
    pub open: String,
    /// How serious.
    pub severity: Severity,
}

/// How a message went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// The service took it.
    Taken,
    /// The device is not there any more: it must be forgotten.
    Gone,
}

/// What leaves messages for devices.
#[async_trait::async_trait]
pub trait Post: Send + Sync + std::fmt::Debug {
    /// The key the browsers are given, in base64url.
    fn key(&self) -> String;
    /// Whether messages may be left at `endpoint`.
    fn check(&self, endpoint: &str) -> HostrixResult<()>;
    /// Leaves `message` for `device`.
    async fn send(&self, device: &Device, message: &Message) -> HostrixResult<Sent>;
}

fn unusable(what: &str) -> HostrixError {
    HostrixError::invalid(format!("the notifications of this device: {what}"))
}

fn decode(what: &str, text: &str) -> HostrixResult<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .map_err(|_| unusable(&format!("`{what}` is not base64url")))
}

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256>>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes keys of any length"));
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// Whether `host` is `service`, or below it when it begins with `*.`.
fn is_of(host: &str, service: &str) -> bool {
    match service.strip_prefix('*') {
        Some(below) => host.len() > below.len() && host.ends_with(below),
        None => host == service,
    }
}

/// Refuses `endpoint` unless it is at one of `services`, over HTTPS: whoever
/// has an account gives it, and must not make this server write anywhere
/// else.
pub fn check_endpoint(endpoint: &str, services: &[String]) -> HostrixResult<reqwest::Url> {
    let url = reqwest::Url::parse(endpoint).map_err(|_| unusable("not an address"))?;
    let plain = url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && endpoint.len() <= 2048;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if !plain || !services.iter().any(|service| is_of(&host, service)) {
        return Err(unusable(&format!(
            "`{host}` is not a push service known here (alerts.push_services)"
        )));
    }
    Ok(url)
}

/// Encrypts `plain` for the device whose keys are `public_key` and `auth`,
/// with a key pair and a `salt` that serve once (RFC 8291).
fn encrypt_with(
    plain: &[u8],
    public_key: &[u8],
    auth: &[u8],
    own: &agreement::PrivateKey,
    salt: [u8; 16],
) -> HostrixResult<Vec<u8>> {
    let failed = || HostrixError::other("a notification could not be encrypted");
    let own_public = own.compute_public_key().map_err(|_| failed())?;
    let peer = agreement::UnparsedPublicKey::new(&ECDH_P256, public_key);
    let first = agreement::agree(own, peer, unusable("`p256dh` is not a key"), |shared| {
        Ok(mac(auth, &[shared]))
    })?;
    let ikm = mac(
        &first,
        &[b"WebPush: info\0", public_key, own_public.as_ref(), &[1]],
    );
    let second = mac(&salt, &[&ikm]);
    let key = mac(&second, &[b"Content-Encoding: aes128gcm\0", &[1]]);
    let nonce = mac(&second, &[b"Content-Encoding: nonce\0", &[1]]);
    let mut once = [0; 12];
    once.copy_from_slice(&nonce[..12]);

    let mut sealed = plain.to_vec();
    let key = UnboundKey::new(&AES_128_GCM, &key[..16]).map_err(|_| failed())?;
    LessSafeKey::new(key)
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(once),
            Aad::empty(),
            &mut sealed,
        )
        .map_err(|_| failed())?;

    let mut body = Vec::with_capacity(86 + sealed.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&RECORD.to_be_bytes());
    body.push(65);
    body.extend_from_slice(own_public.as_ref());
    body.extend_from_slice(&sealed);
    Ok(body)
}

/// `plain`, then the mark of the last record, then zeros: messages of close
/// lengths are of the same one.
fn filled(plain: &[u8]) -> Vec<u8> {
    let mut filled = plain.to_vec();
    filled.push(2);
    filled.resize(filled.len().next_multiple_of(BLOCK), 0);
    filled
}

/// Encrypts `plain` for `device`: nobody else reads it, the push service
/// included.
pub fn encrypt(plain: &[u8], device: &Device) -> HostrixResult<Vec<u8>> {
    if plain.len() > LARGEST {
        return Err(HostrixError::invalid("the notification is too long"));
    }
    let (public_key, auth) = keys(device)?;
    let own = agreement::PrivateKey::generate(&ECDH_P256)
        .map_err(|_| HostrixError::Unavailable("no randomness from the system".into()))?;
    let mut salt = [0; 16];
    aws_lc_rs::rand::fill(&mut salt)
        .map_err(|_| HostrixError::Unavailable("no randomness from the system".into()))?;
    encrypt_with(&filled(plain), &public_key, &auth, &own, salt)
}

/// The keys of `device`, if they are ones.
fn keys(device: &Device) -> HostrixResult<(Vec<u8>, Vec<u8>)> {
    let public_key = decode("p256dh", &device.public_key)?;
    let auth = decode("auth", &device.auth)?;
    if public_key.len() != 65 || public_key[0] != 4 {
        return Err(unusable("`p256dh` is not a key"));
    }
    if auth.len() != 16 {
        return Err(unusable("`auth` is not 16 bytes"));
    }
    Ok((public_key, auth))
}

/// Whether messages can be encrypted for `device`.
pub fn check_keys(device: &Device) -> HostrixResult<()> {
    encrypt(b"", device).map(drop)
}

/// Who this server is for the push services: the devices take messages
/// signed with it alone.
pub struct Key {
    pair: EcdsaKeyPair,
    /// The signatures made, by service, with when they were.
    signed: Mutex<HashMap<String, (i64, String)>>,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Key").field(&self.public()).finish()
    }
}

impl Key {
    /// The key that comes from `seed`, always the same.
    pub fn from_seed(seed: &Secret<[u8; 32]>) -> HostrixResult<Self> {
        // Nearly every number is a private key; the next one, if not.
        for turn in 0..=u8::MAX {
            let mut hash = Sha256::new();
            hash.update(b"hostrix push key\n");
            hash.update(seed.expose());
            hash.update([turn]);
            let scalar: [u8; 32] = hash.finalize().into();
            let Ok(private) = agreement::PrivateKey::from_private_key(&ECDH_P256, &scalar) else {
                continue;
            };
            let Ok(public) = private.compute_public_key() else {
                continue;
            };
            if let Ok(pair) = EcdsaKeyPair::from_private_key_and_public_key(
                &ECDSA_P256_SHA256_FIXED_SIGNING,
                &scalar,
                public.as_ref(),
            ) {
                return Ok(Key {
                    pair,
                    signed: Mutex::default(),
                });
            }
        }
        Err(HostrixError::other("no key for the notifications"))
    }

    /// Its public half, in base64url.
    pub fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref())
    }

    /// The `Authorization` of a message left at `service` (`https://host`)
    /// at `now`, that names `contact` as who answers for it (RFC 8292).
    fn authorization(&self, service: &str, contact: &str, now: i64) -> HostrixResult<String> {
        let mut signed = self.signed.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, authorization)) = signed.get(service)
            && (0..SIGNED_FOR).contains(&(now - at))
        {
            return Ok(authorization.clone());
        }
        let header = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = serde_json::json!({ "aud": service, "exp": now + GOOD_FOR, "sub": contact });
        let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
        let said = format!("{header}.{claims}");
        let signature = self
            .pair
            .sign(&SystemRandom::new(), said.as_bytes())
            .map_err(|_| HostrixError::other("a notification could not be signed"))?;
        let signature = URL_SAFE_NO_PAD.encode(signature.as_ref());
        let authorization = format!("vapid t={said}.{signature}, k={}", self.public());
        signed.retain(|_, (at, _)| (0..SIGNED_FOR).contains(&(now - *at)));
        signed.insert(service.to_owned(), (now, authorization.clone()));
        Ok(authorization)
    }
}

/// Leaves the messages at the push services of the browsers.
#[derive(Debug)]
pub struct WebPush {
    key: Key,
    contact: String,
    services: Vec<String>,
    client: reqwest::Client,
}

impl WebPush {
    /// Signs with `key`, naming `contact` (`https://…` or `mailto:…`), and
    /// writes to the services known and to `more`.
    pub fn new(key: Key, contact: &str, more: &[String]) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            // Where one was sent on to was not checked.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        let known = SERVICES.iter().map(|&service| service.to_owned());
        Ok(WebPush {
            key,
            contact: contact.to_owned(),
            services: known.chain(more.iter().cloned()).collect(),
            client,
        })
    }

    /// The request that leaves `message` for `device`, at `now`.
    fn request(
        &self,
        url: reqwest::Url,
        device: &Device,
        message: &Message,
        now: i64,
    ) -> HostrixResult<reqwest::RequestBuilder> {
        let plain = serde_json::to_vec(message).map_err(|e| HostrixError::other(e.to_string()))?;
        let body = encrypt(&plain, device)?;
        let service = url.origin().ascii_serialization();
        let authorization = self.key.authorization(&service, &self.contact, now)?;
        // A newer one replaces it if the device was away: 32 characters at
        // most, that say nothing.
        let about: [u8; 32] = Sha256::digest(message.tag.as_bytes()).into();
        let (urgency, kept) = match message.severity {
            Severity::Critical => ("high", 3 * 86_400),
            Severity::Warning => ("normal", 86_400),
            Severity::Info => ("low", 6 * 3600),
        };
        Ok(self
            .client
            .post(url)
            .header("authorization", authorization)
            .header("content-type", "application/octet-stream")
            .header("content-encoding", "aes128gcm")
            .header("ttl", kept.to_string())
            .header("urgency", urgency)
            .header("topic", URL_SAFE_NO_PAD.encode(&about[..24]))
            .body(body))
    }
}

/// What the answer `status` of a push service means.
fn outcome(status: u16) -> HostrixResult<Sent> {
    match status {
        200..=299 => Ok(Sent::Taken),
        404 | 410 => Ok(Sent::Gone),
        _ => Err(HostrixError::Unavailable(format!(
            "the push service answered {status}"
        ))),
    }
}

#[async_trait::async_trait]
impl Post for WebPush {
    fn key(&self) -> String {
        self.key.public()
    }

    fn check(&self, endpoint: &str) -> HostrixResult<()> {
        check_endpoint(endpoint, &self.services).map(drop)
    }

    async fn send(&self, device: &Device, message: &Message) -> HostrixResult<Sent> {
        let url = check_endpoint(&device.endpoint, &self.services)?;
        let now = chrono::Utc::now().timestamp();
        let request = self.request(url, device, message, now)?;
        // Without the address: whoever has it knows the device.
        let answer = request.send().await.map_err(|e| {
            HostrixError::Unavailable(format!("the push service: {}", e.without_url()))
        })?;
        outcome(answer.status().as_u16())
    }
}

#[cfg(test)]
mod tests;
