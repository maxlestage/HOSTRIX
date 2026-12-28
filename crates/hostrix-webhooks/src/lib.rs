//! # HOSTRIX webhooks
//!
//! A GitHub delivery is accepted only when its `X-Hub-Signature-256` is the
//! HMAC-SHA256 of its exact body with the secret of the App, compared in
//! constant time. Its `X-GitHub-Delivery` identifies it: the caller notes it
//! (in the database) and refuses it a second time, so that a delivery caught
//! on the way cannot be played again.
//!
//! ```
//! use hostrix_webhooks::{Delivery, sign};
//!
//! let body = br#"{"zen":"Keep it logically awesome."}"#;
//! let signature = sign(b"s3cr3t", body);
//! let headers = [
//!     ("x-hub-signature-256", signature.as_str()),
//!     ("x-github-event", "ping"),
//!     ("x-github-delivery", "72d3162e-cc78-11e3-81ab-4c9367dc0958"),
//! ];
//! let header = |name: &str| headers.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
//! let delivery = Delivery::from_github(b"s3cr3t", header, body).unwrap();
//! assert_eq!(delivery.event, "ping");
//! assert!(Delivery::from_github(b"another secret", header, body).is_err());
//! ```

pub mod github;

pub use github::{GitHubEvent, PullRequest, Push, Release};

use hmac::{Hmac, KeyInit, Mac};
use hostrix_contracts::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The header of the signature.
pub const SIGNATURE_HEADER: &str = "x-hub-signature-256";
/// The header naming the event (`push`).
pub const EVENT_HEADER: &str = "x-github-event";
/// The header identifying the delivery.
pub const DELIVERY_HEADER: &str = "x-github-delivery";
/// The largest delivery GitHub sends.
pub const MAX_BODY_BYTES: usize = 25 * 1024 * 1024;

type HmacSha256 = Hmac<Sha256>;

fn mac(secret: &[u8]) -> HmacSha256 {
    // HMAC takes a key of any length.
    <HmacSha256 as KeyInit>::new_from_slice(secret).unwrap_or_else(|_| unreachable!())
}

/// The signature GitHub puts on `body`: `sha256=` and the HMAC in hexadecimal.
pub fn sign(secret: &[u8], body: &[u8]) -> String {
    let mut mac = mac(secret);
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    // Hexadecimal digits only (`from_str_radix` would take a `+` too).
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// What the header of a signature holds, when it is one: to know, before the
/// body is read, that it is worth reading.
pub fn signature(header: Option<&str>) -> HostrixResult<Vec<u8>> {
    let signature = header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            HostrixError::Unauthenticated(format!(
                "the delivery is not signed: set a secret on the webhook ({SIGNATURE_HEADER})"
            ))
        })?;
    signature
        .strip_prefix("sha256=")
        .and_then(unhex)
        .filter(|bytes| bytes.len() == 32)
        .ok_or_else(|| {
            HostrixError::Unauthenticated(format!("{SIGNATURE_HEADER} is not `sha256=<hex>`"))
        })
}

/// Checks the signature of `body`, in constant time.
pub fn verify(secret: &[u8], body: &[u8], header: Option<&str>) -> HostrixResult<()> {
    let expected = signature(header)?;
    let mut mac = mac(secret);
    mac.update(body);
    mac.verify_slice(&expected).map_err(|_| {
        HostrixError::Unauthenticated(
            "the signature of the delivery does not match the webhook secret".into(),
        )
    })
}

/// A delivery whose signature was checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    /// Its identifier.
    pub id: String,
    /// The event (`push`, `pull_request`, `ping`…).
    pub event: String,
    /// The JSON payload.
    pub payload: Value,
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn valid_event(event: &str) -> bool {
    (1..=64).contains(&event.len()) && event.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// What tells `body` from any other. The signature covers the body only: a
/// delivery played again under another identifier is known by this.
pub fn fingerprint(body: &[u8]) -> String {
    let digest = Sha256::digest(body);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

impl Delivery {
    /// A GitHub delivery: its headers (looked up by lower-case name) and its
    /// exact body. The signature is checked before anything else is read.
    pub fn from_github<'a>(
        secret: &[u8],
        header: impl Fn(&str) -> Option<&'a str>,
        body: &[u8],
    ) -> HostrixResult<Self> {
        verify(secret, body, header(SIGNATURE_HEADER))?;
        let id = header(DELIVERY_HEADER).map(str::trim).unwrap_or_default();
        if !valid_id(id) {
            return Err(HostrixError::invalid(format!(
                "{DELIVERY_HEADER} is missing or not a delivery identifier"
            )));
        }
        let event = header(EVENT_HEADER).map(str::trim).unwrap_or_default();
        if !valid_event(event) {
            return Err(HostrixError::invalid(format!(
                "{EVENT_HEADER} is missing or not an event name"
            )));
        }
        if body.starts_with(b"payload=") {
            return Err(HostrixError::invalid(
                "set the content type of the webhook to application/json",
            ));
        }
        let payload = serde_json::from_slice(body)
            .map_err(|e| HostrixError::invalid(format!("the delivery is not JSON: {e}")))?;
        Ok(Self {
            id: id.to_string(),
            event: event.to_string(),
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"It's a Secret to Everybody";

    #[test]
    fn the_signature_is_the_one_github_documents() {
        // The example of the GitHub documentation on validating deliveries.
        assert_eq!(
            sign(SECRET, b"Hello, World!"),
            "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17"
        );
        assert!(
            verify(
                SECRET,
                b"Hello, World!",
                Some("sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17")
            )
            .is_ok()
        );
    }

    #[test]
    fn the_signature_is_hexadecimal_and_nothing_else() {
        let right = "757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        let upper = format!("sha256={}", right.to_ascii_uppercase());
        assert!(verify(SECRET, b"Hello, World!", Some(&upper)).is_ok());
        // `+7` reads as 7 for `from_str_radix`: not here.
        let signed = format!("sha256=+7{}", &right[2..]);
        assert!(verify(SECRET, b"Hello, World!", Some(&signed)).is_err());
    }

    #[test]
    fn a_wrong_or_missing_signature_is_refused() {
        let good = sign(SECRET, b"{}");
        for (body, signature) in [
            (&b"{} "[..], Some(good.as_str())),
            (b"{}", None),
            (b"{}", Some("")),
            (b"{}", Some("sha1=abc")),
            (b"{}", Some("sha256=zz")),
            (b"{}", Some("sha256=00")),
        ] {
            let err = verify(SECRET, body, signature).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Unauthenticated, "{signature:?}");
        }
        assert!(verify(b"another", b"{}", Some(&good)).is_err());
    }

    #[test]
    fn a_delivery_needs_its_identity_and_json() {
        let body = br#"{"ref":"refs/heads/main"}"#;
        let read = |id: &'static str, event: &'static str, body: &[u8]| {
            let signature = sign(SECRET, body);
            let headers = [
                (SIGNATURE_HEADER, signature),
                (EVENT_HEADER, event.to_string()),
                (DELIVERY_HEADER, id.to_string()),
            ];
            Delivery::from_github(
                SECRET,
                |n| {
                    headers
                        .iter()
                        .find(|(k, _)| *k == n)
                        .map(|(_, v)| v.as_str())
                },
                body,
            )
        };
        let ok = read("72d3162e-cc78-11e3-81ab-4c9367dc0958", "push", body).unwrap();
        assert_eq!(ok.payload["ref"], "refs/heads/main");
        assert_eq!(
            read("", "push", body).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            read("not a guid!", "push", body).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            read("abc", "Push Event", body).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert!(
            read("abc", "push", b"payload=%7B%7D")
                .unwrap_err()
                .to_string()
                .contains("application/json")
        );
        assert_eq!(
            read("abc", "push", b"{nope").unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        // The signature is checked first: nothing else is said to a stranger.
        let err = Delivery::from_github(SECRET, |_| None, body).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Unauthenticated);
    }
}
