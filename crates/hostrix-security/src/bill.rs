//! What a build is made of and what made it, written as others read it.
//!
//! - [`sbom`]: a CycloneDX 1.6 bill of materials;
//! - [`statement`]: a SLSA 1.0 provenance, as an in-toto statement;
//! - [`Signer`]: signs a statement (DSSE, Ed25519). Whoever has the public
//!   key checks it without asking HOSTRIX.

use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hostrix_contracts::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::parts::Parts;

/// The type of what is signed.
pub const PAYLOAD: &str = "application/vnd.in-toto+json";

/// What starts the DER of an Ed25519 public key.
const SPKI: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// A build, as these documents say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// Its application.
    pub app: String,
    /// The build.
    pub build: String,
    /// Where its source is (`https://github.com/acme/shop`).
    pub source: Option<String>,
    /// The commit it was made of.
    pub commit: String,
    /// The SHA-256 of its artifact.
    pub sha256: String,
    /// When it began, in RFC 3339.
    pub started: String,
    /// When it ended, in RFC 3339.
    pub finished: Option<String>,
    /// The HOSTRIX that made it: its address, or `urn:hostrix`.
    pub builder: String,
}

/// The CycloneDX bill of materials of `built`, made of `parts`.
pub fn sbom(built: &Built, parts: &Parts) -> Value {
    let components: Vec<Value> = parts
        .parts
        .iter()
        .map(|part| {
            let purl = part.purl();
            json!({
                "type": "library", "bom-ref": purl, "name": part.name,
                "version": part.version, "purl": purl,
            })
        })
        .collect();
    let mut main = json!({
        "type": "application", "bom-ref": built.build, "name": built.app,
        "version": built.commit,
        "hashes": [{ "alg": "SHA-256", "content": built.sha256 }],
    });
    if let Some(source) = &built.source {
        main["externalReferences"] = json!([{ "type": "vcs", "url": source }]);
    }
    json!({
        "$schema": "http://cyclonedx.org/schema/bom-1.6.schema.json",
        "bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1,
        "serialNumber": serial(&built.build, &parts.digest()),
        "metadata": {
            "timestamp": built.finished.as_ref().unwrap_or(&built.started),
            "tools": { "components": [{
                "type": "application", "name": "HOSTRIX",
                "version": env!("CARGO_PKG_VERSION"),
            }] },
            "component": main,
            "properties": parts.files.iter()
                .map(|file| json!({ "name": "hostrix:lock-file", "value": file }))
                .collect::<Vec<_>>(),
        },
        "components": components,
        // Whether everything is there: only what the lock files name is known.
        "compositions": [{
            "aggregate": if parts.cut || parts.files.is_empty() { "incomplete" } else { "unknown" },
            "assemblies": [built.build],
        }],
    })
}

/// The same document has the same number: a UUID made of what it is about.
fn serial(build: &str, digest: &str) -> String {
    let hash = Sha256::digest(format!("{build}\n{digest}"));
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The provenance of `built`: which HOSTRIX made it, of what, when.
pub fn statement(built: &Built, parts: &Parts) -> Value {
    let source = built
        .source
        .as_deref()
        .map(|url| json!({ "uri": format!("git+{url}"), "digest": { "gitCommit": built.commit } }));
    json!({
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{ "name": built.app, "digest": { "sha256": built.sha256 } }],
        "predicateType": "https://slsa.dev/provenance/v1",
        "predicate": {
            "buildDefinition": {
                "buildType": "urn:hostrix:build:v1",
                "externalParameters": { "app": built.app, "commit": built.commit },
                "internalParameters": { "partsSha256": parts.digest() },
                "resolvedDependencies": source.into_iter().collect::<Vec<_>>(),
            },
            "runDetails": {
                "builder": {
                    "id": built.builder, "version": { "hostrix": env!("CARGO_PKG_VERSION") },
                },
                "metadata": {
                    "invocationId": built.build,
                    "startedOn": built.started, "finishedOn": built.finished,
                },
            },
        },
    })
}

/// What is signed for a payload: its type and its length with it (DSSE).
fn sealed(payload: &[u8]) -> Vec<u8> {
    let mut out = format!("DSSEv1 {} {PAYLOAD} {} ", PAYLOAD.len(), payload.len()).into_bytes();
    out.extend_from_slice(payload);
    out
}

/// Signs what HOSTRIX says of a build.
#[derive(Debug)]
pub struct Signer {
    pair: Ed25519KeyPair,
}

impl Signer {
    /// Signs with the key made of `seed`.
    pub fn new(seed: &[u8; 32]) -> HostrixResult<Self> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed)
            .map_err(|_| HostrixError::other("the key that signs the builds is not one"))?;
        Ok(Self { pair })
    }

    /// The start of the SHA-256 of its public key.
    pub fn id(&self) -> String {
        let digest = Sha256::digest(self.pair.public_key().as_ref());
        digest[..8].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Its public key, in PEM, as `cosign` and `openssl` read it.
    pub fn public_pem(&self) -> String {
        let mut der = SPKI.to_vec();
        der.extend_from_slice(self.pair.public_key().as_ref());
        let text = STANDARD.encode(der);
        format!("-----BEGIN PUBLIC KEY-----\n{text}\n-----END PUBLIC KEY-----\n")
    }

    /// The signature of `bytes` as they are, in base64.
    pub fn signature(&self, bytes: &[u8]) -> String {
        STANDARD.encode(self.pair.sign(bytes))
    }

    /// `statement`, signed.
    pub fn sign(&self, statement: &Value) -> Value {
        let payload = statement.to_string().into_bytes();
        let signature = self.pair.sign(&sealed(&payload));
        json!({
            "payloadType": PAYLOAD,
            "payload": STANDARD.encode(payload),
            "signatures": [{ "keyid": self.id(), "sig": STANDARD.encode(signature) }],
        })
    }
}

/// The public key of `pem`.
fn key_of(pem: &str) -> Option<Vec<u8>> {
    let text: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = STANDARD.decode(text.trim()).ok()?;
    Some(der.strip_prefix(&SPKI)?.to_vec())
}

/// Whether the holder of the key `pem` signed `bytes` ([`Signer::signature`]).
pub fn signed(bytes: &[u8], signature: &str, pem: &str) -> bool {
    let read = || Some((key_of(pem)?, STANDARD.decode(signature).ok()?));
    read().is_some_and(|(key, signature)| {
        let key = UnparsedPublicKey::new(&ED25519, key);
        key.verify(bytes, &signature).is_ok()
    })
}

/// What `envelope` says, when the holder of the key `pem` signed it.
pub fn verify(envelope: &Value, pem: &str) -> HostrixResult<Value> {
    let read = || -> Option<Value> {
        let key = key_of(pem)?;
        if envelope["payloadType"] != PAYLOAD {
            return None;
        }
        let payload = STANDARD.decode(envelope["payload"].as_str()?).ok()?;
        let key = UnparsedPublicKey::new(&ED25519, key);
        let signed = envelope["signatures"].as_array()?.iter().any(|one| {
            let signature = one["sig"].as_str().and_then(|s| STANDARD.decode(s).ok());
            signature.is_some_and(|s| key.verify(&sealed(&payload), &s).is_ok())
        });
        signed
            .then(|| serde_json::from_slice(&payload).ok())
            .flatten()
    };
    read().ok_or_else(|| {
        HostrixError::Unauthenticated("this provenance was not signed by this key".into())
    })
}
