//! AWS Signature Version 4, as S3 wants it: what a request must be signed
//! with, said in its headers or in its address, and the signatures of a body
//! sent by chunks.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDateTime, Utc};
use hostrix_core::secret::Secret;
use sha2::{Digest as _, Sha256};

use super::Refused;
use crate::blob::hex;
use crate::keys::hmac;

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// How far the clock of a client may be from this one, in seconds.
const DRIFT: i64 = 15 * 60;
/// The longest an address is good for, in seconds.
pub(crate) const LONGEST: u64 = 7 * 24 * 3600;
/// Of no bytes.
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Percent-encodes as the signature wants; `/` kept in paths.
pub(crate) fn encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let kept = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~')
            || (keep_slash && byte == b'/');
        if kept {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// What a part of an address says; none when it is not text.
pub(crate) fn decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            let digits = std::str::from_utf8(&digits).ok()?;
            out.push(u8::from_str_radix(digits, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

/// What of a request is signed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub(crate) method: &'a str,
    /// Decoded.
    pub(crate) path: &'a str,
    /// Decoded.
    pub(crate) query: &'a [(String, String)],
    /// In lower case; what is said twice is joined by commas.
    pub(crate) headers: &'a BTreeMap<String, String>,
}

/// Who signed, when and for what.
#[derive(Debug, Clone)]
pub(crate) struct Signature {
    /// The identifier of the key.
    pub(crate) key: String,
    /// `<date>/<region>/s3/aws4_request`.
    scope: String,
    date: String,
    signed: Vec<String>,
    signature: String,
    /// The hash of the body, or what says how it is signed.
    pub(crate) payload: String,
}

fn time(date: &str) -> Option<DateTime<Utc>> {
    let read = NaiveDateTime::parse_from_str(date, "%Y%m%dT%H%M%SZ");
    read.ok().map(|t| t.and_utc())
}

fn wrong(what: &str) -> Refused {
    Refused::new(400, "AuthorizationHeaderMalformed", what)
}

fn credential(text: &str) -> Result<(String, String), Refused> {
    let malformed = || wrong("the credential is not <key>/<date>/<region>/s3/aws4_request");
    let (key, scope) = text.split_once('/').ok_or_else(malformed)?;
    let parts: Vec<&str> = scope.split('/').collect();
    if parts.len() != 4 || parts[2] != "s3" || parts[3] != "aws4_request" {
        return Err(malformed());
    }
    Ok((key.to_owned(), scope.to_owned()))
}

impl Signature {
    /// How a request says it is signed; none when it is not.
    pub(crate) fn read(asked: Asked<'_>, now: DateTime<Utc>) -> Result<Option<Self>, Refused> {
        let said = |name: &str| {
            let mut found = asked.query.iter().filter(|(k, _)| k == name);
            found.next().map(|(_, v)| v.as_str())
        };
        let header = |name: &str| asked.headers.get(name).map(String::as_str);
        if let Some(algorithm) = said("X-Amz-Algorithm") {
            let malformed = |what| Refused::new(400, "AuthorizationQueryParametersError", what);
            let given = |name| said(name).ok_or_else(|| malformed("a parameter is missing"));
            if algorithm != ALGORITHM {
                return Err(malformed("only AWS4-HMAC-SHA256 is read"));
            }
            let (key, scope) = credential(given("X-Amz-Credential")?)?;
            let date = given("X-Amz-Date")?.to_owned();
            let from = time(&date).ok_or_else(|| malformed("X-Amz-Date is not a date"))?;
            let seconds = given("X-Amz-Expires")?.parse().ok();
            let seconds = seconds
                .filter(|s| (1..=LONGEST).contains(s))
                .ok_or_else(|| malformed("X-Amz-Expires is between 1 and 604800"))?;
            let age = (now - from).num_seconds();
            if age < -DRIFT {
                return Err(Refused::new(403, "AccessDenied", "not good yet"));
            }
            if age > seconds.cast_signed() {
                return Err(Refused::new(403, "AccessDenied", "the address has expired"));
            }
            let signed = given("X-Amz-SignedHeaders")?;
            let read = Self {
                key,
                scope,
                date,
                signed: signed.split(';').map(str::to_owned).collect(),
                signature: given("X-Amz-Signature")?.to_owned(),
                payload: header("x-amz-content-sha256")
                    .unwrap_or("UNSIGNED-PAYLOAD")
                    .to_owned(),
            };
            return read.sound(asked).map(Some);
        }
        // What some programs still do for an address, unless told otherwise.
        if said("AWSAccessKeyId").is_some() {
            return Err(wrong(
                "this address is signed the old way: ask the program for s3v4",
            ));
        }
        let Some(authorization) = header("authorization") else {
            return Ok(None);
        };
        let rest = authorization
            .strip_prefix(ALGORITHM)
            .ok_or_else(|| wrong("only AWS4-HMAC-SHA256 is read"))?;
        let fields: BTreeMap<&str, &str> = rest
            .split(',')
            .filter_map(|field| field.trim().split_once('='))
            .collect();
        let given = |name| {
            let value = fields.get(name).copied();
            value.ok_or_else(|| wrong("a part of the header is missing"))
        };
        let (key, scope) = credential(given("Credential")?)?;
        let date = header("x-amz-date").ok_or_else(|| wrong("x-amz-date is missing"))?;
        let from = time(date).ok_or_else(|| wrong("x-amz-date is not a date"))?;
        if (now - from).num_seconds().abs() > DRIFT {
            return Err(Refused::new(
                403,
                "RequestTimeTooSkewed",
                "the clock of the client is more than 15 minutes away from that of the server",
            ));
        }
        let payload = header("x-amz-content-sha256")
            .ok_or_else(|| Refused::new(400, "InvalidRequest", "x-amz-content-sha256 is missing"))?
            .to_owned();
        let read = Self {
            key,
            scope,
            date: date.to_owned(),
            signed: given("SignedHeaders")?
                .split(';')
                .map(str::to_owned)
                .collect(),
            signature: given("Signature")?.to_owned(),
            payload,
        };
        read.sound(asked).map(Some)
    }

    /// Refuses one that leaves out of the signature what changes the
    /// request.
    fn sound(self, asked: Asked<'_>) -> Result<Self, Refused> {
        if self.date.get(..8) != self.scope.get(..8) {
            return Err(wrong(
                "the date of the credential is not that of the request",
            ));
        }
        let has = |name: &str| self.signed.iter().any(|signed| signed == name);
        let mut left = asked.headers.keys();
        let left = left.find(|name| {
            let presigned = asked.query.iter().any(|(k, _)| k == "X-Amz-Signature");
            let must = *name == "host" || name.starts_with("x-amz-");
            // The hash of the body is in what is signed, whatever it is.
            let hash = presigned && *name == "x-amz-content-sha256";
            must && !hash && !has(name)
        });
        match left {
            Some(name) => Err(Refused::new(
                403,
                "AccessDenied",
                format!("the header {name} is not signed"),
            )),
            None if has("host") => Ok(self),
            None => Err(wrong("the host is not signed")),
        }
    }

    /// Whether `secret` signed this request; what signs the chunks of its
    /// body.
    pub(crate) fn check(
        &self,
        asked: Asked<'_>,
        secret: &Secret<String>,
    ) -> Result<Chunks, Refused> {
        let canonical = canonical(asked, &self.signed, &self.payload);
        let key = signing_key(secret, &self.scope);
        let made = sign(&key, ALGORITHM, &self.date, &self.scope, &canonical);
        if !same(made.as_bytes(), self.signature.as_bytes()) {
            return Err(Refused::new(
                403,
                "SignatureDoesNotMatch",
                "the signature is not the one of this request with this key",
            ));
        }
        Ok(Chunks {
            key,
            date: self.date.clone(),
            scope: self.scope.clone(),
            previous: self.signature.clone(),
        })
    }
}

/// Whether two texts are the same, in a time that says nothing of where they
/// differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn canonical(asked: Asked<'_>, signed: &[String], payload: &str) -> String {
    let mut query: Vec<(String, String)> = asked
        .query
        .iter()
        .filter(|(k, _)| k != "X-Amz-Signature")
        .map(|(k, v)| (encode(k, false), encode(v, false)))
        .collect();
    query.sort();
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let headers: String = signed
        .iter()
        .map(|name| {
            let value = asked.headers.get(name).map_or("", String::as_str);
            let words: Vec<&str> = value.split_ascii_whitespace().collect();
            format!("{name}:{}\n", words.join(" "))
        })
        .collect();
    format!(
        "{}\n{}\n{}\n{headers}\n{}\n{payload}",
        asked.method,
        encode(asked.path, true),
        query.join("&"),
        signed.join(";"),
    )
}

fn signing_key(secret: &Secret<String>, scope: &str) -> [u8; 32] {
    let first = format!("AWS4{}", secret.expose());
    let mut key = first.into_bytes();
    for part in scope.split('/') {
        key = hmac(&key, part.as_bytes()).to_vec();
    }
    let mut last = [0; 32];
    last.copy_from_slice(&key);
    last
}

fn sign(key: &[u8; 32], algorithm: &str, date: &str, scope: &str, what: &str) -> String {
    let hash = hex(&Sha256::digest(what.as_bytes()));
    let text = format!("{algorithm}\n{date}\n{scope}\n{hash}");
    hex(&hmac(key, text.as_bytes()))
}

/// What signs the chunks of a body, each after the one before.
#[derive(Clone)]
pub(crate) struct Chunks {
    key: [u8; 32],
    date: String,
    scope: String,
    previous: String,
}

impl Chunks {
    /// Whether `signature` is that of the next chunk, whose hash is `hash`.
    pub(crate) fn next(&mut self, hash: &str, signature: &str) -> bool {
        let text = format!(
            "{ALGORITHM}-PAYLOAD\n{}\n{}\n{}\n{EMPTY}\n{hash}",
            self.date, self.scope, self.previous
        );
        self.goes_on(&text, signature)
    }

    /// The same, for what comes after the last one.
    pub(crate) fn trailer(&mut self, hash: &str, signature: &str) -> bool {
        let text = format!(
            "{ALGORITHM}-TRAILER\n{}\n{}\n{}\n{hash}",
            self.date, self.scope, self.previous
        );
        self.goes_on(&text, signature)
    }

    fn goes_on(&mut self, text: &str, signature: &str) -> bool {
        self.previous = hex(&hmac(&self.key, text.as_bytes()));
        same(self.previous.as_bytes(), signature.as_bytes())
    }
}

/// The parameters that let whoever has them do `method` on `path`, asked at
/// `host`, for `seconds` from `now`.
pub(crate) fn presign(
    method: &str,
    path: &str,
    host: &str,
    seconds: u64,
    now: DateTime<Utc>,
    key: &str,
    secret: &Secret<String>,
) -> String {
    let date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let scope = format!("{}/auto/s3/aws4_request", now.format("%Y%m%d"));
    let query: Vec<(String, String)> = [
        ("X-Amz-Algorithm", ALGORITHM.to_owned()),
        ("X-Amz-Credential", format!("{key}/{scope}")),
        ("X-Amz-Date", date.clone()),
        ("X-Amz-Expires", seconds.min(LONGEST).to_string()),
        ("X-Amz-SignedHeaders", "host".to_owned()),
    ]
    .map(|(k, v)| (k.to_owned(), v))
    .to_vec();
    let headers = BTreeMap::from([("host".to_owned(), host.to_owned())]);
    let asked = Asked {
        method,
        path,
        query: &query,
        headers: &headers,
    };
    let canonical = canonical(asked, &["host".to_owned()], "UNSIGNED-PAYLOAD");
    let signature = sign(
        &signing_key(secret, &scope),
        ALGORITHM,
        &date,
        &scope,
        &canonical,
    );
    let said: Vec<String> = query
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v, false)))
        .collect();
    format!("{}&X-Amz-Signature={signature}", said.join("&"))
}
