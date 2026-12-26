//! The protocol of S3, for the programs that speak it: the bucket in the
//! path (`/bucket/key`), requests signed with AWS Signature Version 4.
//!
//! - buckets: listed, made, removed, asked for, `?versioning`, `?location`;
//! - objects: listed (both versions of the list, and `?versions`), read
//!   (in part, or if it changed), written, copied, deleted, a thousand at
//!   once;
//! - uploads in parts;
//! - addresses signed for a while.
//!
//! What is not there (policies, tags, ACLs…) answers `NotImplemented`: it is
//! never taken as done. Nothing here depends on cookies: any page of the web
//! may ask, and needs a signature like everyone.

mod body;
pub(crate) mod sign;
mod xml;

use std::collections::BTreeMap;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures_util::StreamExt as _;
use hostrix_contracts::prelude::*;
use hostrix_database::models::{ObjectKey, StoredObject};
use http_body_util::BodyExt as _;
use paquets::vitesse::{App, Body, Request, Response};

use self::sign::{Asked, Chunks, Signature, decode, encode};
use self::xml::Xml;
use crate::keys::SERVER;
use crate::{
    Bucket, Bytestream, DIGEST, MAX_LISTED, NewBucket, NewObject, Objects, Settings, THERE, Wanted,
    uploads,
};

/// The most a bucket made by a program holds, in MiB, until someone says
/// otherwise.
pub const DEFAULT_MIB: u64 = 10 * 1024;
/// The longest document read.
const MAX_XML: usize = 2 * 1024 * 1024;
/// The most the headers kept with an object take.
const MAX_HEADERS: usize = 8 * 1024;
/// The headers an object is given back with.
const KEPT: [&str; 5] = [
    "cache-control",
    "content-disposition",
    "content-encoding",
    "content-language",
    "expires",
];

/// Why a request is refused, as S3 says it.
#[derive(Debug)]
pub(crate) struct Refused {
    status: u16,
    code: &'static str,
    message: String,
    headers: Vec<(&'static str, String)>,
}

impl Refused {
    pub(crate) fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            headers: Vec::new(),
        }
    }

    fn denied(message: &str) -> Self {
        Self::new(403, "AccessDenied", message)
    }

    fn argument(message: impl Into<String>) -> Self {
        Self::new(400, "InvalidArgument", message)
    }

    fn unheard(what: &str) -> Self {
        Self::new(501, "NotImplemented", format!("{what} is not there"))
    }
}

impl From<HostrixError> for Refused {
    fn from(error: HostrixError) -> Self {
        let message = error.to_string();
        let said = |what: &str| message.contains(what);
        let (status, code) = match error.kind() {
            ErrorKind::NotFound if said("bucket") => (404, "NoSuchBucket"),
            ErrorKind::NotFound if said("upload") => (404, "NoSuchUpload"),
            ErrorKind::NotFound => (404, "NoSuchKey"),
            ErrorKind::InvalidInput if said(DIGEST) => (400, "BadDigest"),
            ErrorKind::InvalidInput if said(uploads::ORDER) => (400, "InvalidPartOrder"),
            ErrorKind::InvalidInput if said(uploads::PART) => (400, "InvalidPart"),
            ErrorKind::InvalidInput if said(" said") => (400, "IncompleteBody"),
            ErrorKind::InvalidInput => (400, "InvalidArgument"),
            ErrorKind::Conflict if said(THERE) => (412, "PreconditionFailed"),
            ErrorKind::Conflict => (409, "OperationAborted"),
            ErrorKind::PermissionDenied => (403, "AccessDenied"),
            ErrorKind::LimitExceeded => (403, "QuotaExceeded"),
            ErrorKind::StorageFull => (507, "InsufficientStorage"),
            ErrorKind::Unavailable | ErrorKind::Timeout => (503, "ServiceUnavailable"),
            _ => {
                tracing::error!(%error, "a request for an object failed");
                return Self::new(500, "InternalError", "the server failed: its log says why");
            }
        };
        Self::new(status, code, message)
    }
}

type Answer = Result<Response, Refused>;

/// The server programs speak S3 to.
pub fn app(objects: Objects) -> App {
    let mut app = App::new();
    app.fallback(move |req: Request| {
        let objects = objects.clone();
        async move { answer(&objects, req).await }
    });
    app
}

async fn answer(objects: &Objects, req: Request) -> Response {
    let origin = req.header("origin").is_some();
    let asked = req.header("access-control-request-headers");
    let asked = asked.map(str::to_owned);
    let mut response = if req.method().as_str() == "OPTIONS" {
        let mut response = Response::new()
            .header(
                "access-control-allow-methods",
                "GET, HEAD, PUT, POST, DELETE",
            )
            .header("access-control-max-age", "3000");
        if let Some(asked) = asked {
            response.set_header("access-control-allow-headers", asked);
        }
        response
    } else {
        let path = req.uri().path().to_owned();
        match served(objects, req).await {
            Ok(response) => response,
            Err(refused) => {
                tracing::debug!(%path, code = refused.code, "refused");
                let mut xml = Xml::new("Error");
                xml.put("Code", refused.code)
                    .put("Message", &refused.message)
                    .put("Resource", &path);
                let mut response = document(xml).status(refused.status);
                for (name, value) in refused.headers {
                    response.set_header(name, value);
                }
                response
            }
        }
    };
    if origin {
        response.set_header("access-control-allow-origin", "*");
        response.set_header(
            "access-control-expose-headers",
            "etag, x-amz-version-id, x-amz-delete-marker",
        );
    }
    response.set_header("x-content-type-options", "nosniff");
    response
}

fn document(xml: Xml) -> Response {
    Response::new()
        .content_type("application/xml")
        .send(xml.done())
}

/// What a request asks.
struct Call {
    req: Request,
    method: String,
    bucket: String,
    /// Empty: the bucket itself.
    key: String,
    query: Vec<(String, String)>,
    /// How its body is signed.
    payload: String,
    chunks: Option<Chunks>,
}

/// Who asks.
enum Who {
    /// Someone without a key.
    Anyone,
    /// The holder of a key.
    Key(ObjectKey),
    /// The holder of an address signed by the server for this bucket.
    Address,
}

impl Who {
    /// Whether it may read `bucket`, or write in it.
    fn may(&self, bucket: &Bucket, write: bool) -> bool {
        match self {
            Who::Anyone => false,
            Who::Address => true,
            Who::Key(key) => {
                let reached = key.bucket.as_ref().is_none_or(|only| only == bucket.name());
                key.organization == bucket.organization && reached && (key.write || !write)
            }
        }
    }
}

impl Call {
    fn has(&self, name: &str) -> bool {
        self.query.iter().any(|(k, _)| k == name)
    }

    fn said(&self, name: &str) -> Option<&str> {
        let mut found = self.query.iter().filter(|(k, _)| k == name);
        found.next().map(|(_, v)| v.as_str())
    }

    fn number(&self, name: &str) -> Result<Option<u64>, Refused> {
        let Some(text) = self.said(name).filter(|text| !text.is_empty()) else {
            return Ok(None);
        };
        let number = text.parse().map(Some);
        number.map_err(|_| Refused::argument(format!("{name} is not a number")))
    }

    fn version(&self) -> Option<&str> {
        self.said("versionId").filter(|version| !version.is_empty())
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.req.header(name)
    }

    /// What it sends, checked as it says, and its bytes.
    fn body(&self) -> Result<(Bytestream, u64), Refused> {
        let stream = futures_util::stream::unfold(self.req.take_body(), |mut body| async move {
            loop {
                return match body.frame().await? {
                    Ok(frame) => match frame.into_data() {
                        Ok(bytes) => Some((Ok(bytes), body)),
                        Err(_) => continue,
                    },
                    Err(e) => {
                        let cut = HostrixError::invalid(format!("less came than was said: {e}"));
                        Some((Err(cut), body))
                    }
                };
            }
        });
        let stream: Bytestream = Box::pin(stream);
        let length = |name| match self.header(name) {
            Some(said) => said.parse::<u64>().ok(),
            // Nothing is said of a body: there is none.
            None => self.header("transfer-encoding").is_none().then_some(0),
        };
        let decoded = self
            .header("x-amz-decoded-content-length")
            .and_then(|said| said.parse::<u64>().ok());
        let (body, size) = match self.payload.as_str() {
            "UNSIGNED-PAYLOAD" => (
                body::plain(stream, body::Proof::Unsigned),
                length("content-length"),
            ),
            "STREAMING-AWS4-HMAC-SHA256-PAYLOAD" | "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER" => {
                (body::chunked(stream, self.chunks.clone()), decoded)
            }
            "STREAMING-UNSIGNED-PAYLOAD-TRAILER" => (body::chunked(stream, None), decoded),
            hash if hash.len() == 64 => (
                body::plain(stream, body::Proof::Hash(hash.to_owned())),
                length("content-length"),
            ),
            _ => {
                return Err(Refused::argument(
                    "x-amz-content-sha256 is not one that is read",
                ));
            }
        };
        let size = size
            .ok_or_else(|| Refused::new(411, "MissingContentLength", "the length is not said"))?;
        Ok((body, size))
    }

    /// A small document.
    async fn document(&self) -> Result<Vec<u8>, Refused> {
        let (mut body, size) = self.body()?;
        if size > MAX_XML as u64 {
            return Err(Refused::new(
                400,
                "MalformedXML",
                "the document is too long",
            ));
        }
        let mut read = Vec::new();
        while let Some(bytes) = body.next().await {
            read.extend_from_slice(&bytes?);
            if read.len() > MAX_XML {
                return Err(Refused::new(
                    400,
                    "MalformedXML",
                    "the document is too long",
                ));
            }
        }
        Ok(read)
    }

    fn md5(&self) -> Result<Option<[u8; 16]>, Refused> {
        let Some(text) = self.header("content-md5") else {
            return Ok(None);
        };
        let read = base64::engine::general_purpose::STANDARD.decode(text);
        let read = read.ok().and_then(|bytes| bytes.try_into().ok());
        let refused = || Refused::new(400, "InvalidDigest", "content-md5 is not one");
        read.map(Some).ok_or_else(refused)
    }

    /// The object its headers describe.
    fn described(&self) -> Result<NewObject, Refused> {
        let mut headers = BTreeMap::new();
        for (name, value) in self.req.headers() {
            let name = name.as_str();
            if !KEPT.contains(&name) && !name.starts_with("x-amz-meta-") {
                continue;
            }
            // Written as they came: not always text.
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            let value = match name {
                "content-encoding" => {
                    let left = value.split(',').map(str::trim);
                    let left: Vec<&str> = left.filter(|v| *v != "aws-chunked").collect();
                    left.join(",")
                }
                _ => value,
            };
            if !value.is_empty() {
                headers.insert(name.to_owned(), value);
            }
        }
        if headers
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum::<usize>()
            > MAX_HEADERS
        {
            return Err(Refused::new(
                400,
                "MetadataTooLarge",
                "8 KiB of headers are kept with an object, at most",
            ));
        }
        let absent = match self.header("if-none-match") {
            None => false,
            Some("*") => true,
            Some(_) => return Err(Refused::unheard("if-none-match with a digest")),
        };
        if self.header("if-match").is_some() {
            return Err(Refused::unheard("if-match when writing"));
        }
        Ok(NewObject {
            key: self.key.clone(),
            size: 0,
            content_type: self.header("content-type").map(str::to_owned),
            headers,
            md5: self.md5()?,
            absent,
        })
    }
}

async fn served(objects: &Objects, req: Request) -> Answer {
    let malformed = || Refused::new(400, "InvalidURI", "the address is not text");
    let path = decode(req.uri().path()).ok_or_else(malformed)?;
    let mut query = Vec::new();
    for pair in req.uri().query().unwrap_or("").split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if !name.is_empty() {
            let read = (decode(name), decode(value));
            let (Some(name), Some(value)) = read else {
                return Err(malformed());
            };
            query.push((name, value));
        }
    }
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in req.headers() {
        let value = String::from_utf8_lossy(value.as_bytes());
        headers
            .entry(name.as_str().to_owned())
            .and_modify(|said| {
                said.push(',');
                said.push_str(&value);
            })
            .or_insert_with(|| value.clone().into_owned());
    }
    let method = req.method().as_str().to_owned();
    let now = objects.0.stores.now();
    let asked = Asked {
        method: &method,
        path: &path,
        query: &query,
        headers: &headers,
    };
    let signature = Signature::read(asked, now)?;
    let (bucket, key) = path
        .strip_prefix('/')
        .unwrap_or("")
        .split_once('/')
        .map_or((path.trim_start_matches('/'), ""), |(b, k)| (b, k));
    let (bucket, key) = (bucket.to_owned(), key.to_owned());
    let mut who = Who::Anyone;
    let mut chunks = None;
    if let Some(signature) = &signature {
        let secret = match signature.key.strip_prefix(SERVER) {
            Some(id) => {
                let there = objects.bucket(&bucket).await?;
                if there.resource.id.to_string() != id {
                    return Err(Refused::denied("this address is for another bucket"));
                }
                who = Who::Address;
                objects.secret_of(&signature.key).await?
            }
            None => {
                let (key, secret) = objects.known(&signature.key).await?.ok_or_else(|| {
                    Refused::new(403, "InvalidAccessKeyId", "there is no such key")
                })?;
                who = Who::Key(key);
                secret
            }
        };
        chunks = Some(signature.check(asked, &secret)?);
    }
    let call = Call {
        req,
        method,
        bucket,
        key,
        query,
        payload: signature.map_or_else(|| "UNSIGNED-PAYLOAD".to_owned(), |s| s.payload),
        chunks,
    };
    if call.bucket.is_empty() {
        return match (call.method.as_str(), &who) {
            ("GET", Who::Key(key)) => list_buckets(objects, key).await,
            _ => Err(Refused::denied("a key is needed")),
        };
    }
    if call.method == "PUT" && call.key.is_empty() && call.query.is_empty() {
        return create_bucket(objects, &call, &who).await;
    }
    let bucket = objects.bucket(&call.bucket).await?;
    let read = matches!(call.method.as_str(), "GET" | "HEAD");
    let open = read && bucket.settings.public && !call.key.is_empty() && call.query.is_empty();
    if !open && !who.may(&bucket, !read) {
        return Err(Refused::denied(match who {
            Who::Anyone => "a key is needed",
            _ => "this key does not reach that",
        }));
    }
    objects.carry(&bucket.id(), |now| now.requests += 1);
    match call.key.is_empty() {
        true => on_bucket(objects, &call, &bucket).await,
        false => on_object(objects, &call, &who, &bucket).await,
    }
}

/// The parameters that ask for something else than a list, an object or its
/// parts, whatever the method.
const UNHEARD: [&str; 25] = [
    "accelerate",
    "acl",
    "analytics",
    "attributes",
    "cors",
    "encryption",
    "intelligent-tiering",
    "inventory",
    "legal-hold",
    "lifecycle",
    "logging",
    "metrics",
    "notification",
    "object-lock",
    "ownershipControls",
    "policy",
    "policyStatus",
    "publicAccessBlock",
    "replication",
    "requestPayment",
    "restore",
    "retention",
    "select",
    "tagging",
    "website",
];

fn heard(call: &Call) -> Result<(), Refused> {
    let mut unheard = UNHEARD.iter().filter(|name| call.has(name));
    if let Some(name) = unheard.next() {
        return Err(Refused::unheard(name));
    }
    // Ignored, they would be believed.
    for (name, value) in call.req.headers() {
        let name = name.as_str();
        let left = name.starts_with("x-amz-server-side-encryption-customer")
            || name.starts_with("x-amz-object-lock")
            || name.starts_with("x-amz-tagging")
            || name.starts_with("x-amz-grant-")
            || (name == "x-amz-acl" && value.as_bytes() != b"private");
        if left {
            return Err(Refused::unheard(name));
        }
    }
    Ok(())
}

// ----- the buckets --------------------------------------------------------

fn iso(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

async fn list_buckets(objects: &Objects, key: &ObjectKey) -> Answer {
    let mut xml = Xml::new("ListAllMyBucketsResult");
    xml.begin("Owner").put("ID", key.organization).end();
    xml.begin("Buckets");
    let who = Who::Key(key.clone());
    for bucket in objects.buckets(Some(key.organization)).await? {
        if who.may(&bucket, false) {
            xml.begin("Bucket")
                .put("Name", bucket.name())
                .put("CreationDate", iso(bucket.resource.audit.created_at))
                .end();
        }
    }
    Ok(document(xml))
}

async fn create_bucket(objects: &Objects, call: &Call, who: &Who) -> Answer {
    let key = match who {
        Who::Key(key) if key.write && key.bucket.is_none() => key,
        _ => return Err(Refused::denied("this key makes no bucket")),
    };
    if let Ok(bucket) = objects.bucket(&call.bucket).await {
        return Err(match bucket.organization == key.organization {
            true => Refused::new(409, "BucketAlreadyOwnedByYou", "it is there already"),
            false => Refused::new(409, "BucketAlreadyExists", "someone has it already"),
        });
    }
    let new = NewBucket {
        organization: key.organization,
        name: call.bucket.clone(),
        limit_mib: DEFAULT_MIB,
        settings: Settings::default(),
    };
    let once = crate::blob::hex(&crate::blob::random::<16>()?);
    let made = objects.create(format!("s3-{once}"), key.created_by, new);
    made.await.map_err(|error| match error.kind() {
        ErrorKind::InvalidInput => Refused::new(400, "InvalidBucketName", error.to_string()),
        ErrorKind::Conflict => Refused::new(409, "BucketAlreadyExists", error.to_string()),
        _ => error.into(),
    })?;
    Ok(Response::new().header("location", format!("/{}", call.bucket)))
}

async fn on_bucket(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    heard(call)?;
    match call.method.as_str() {
        "HEAD" => Ok(Response::new().header("x-amz-bucket-region", "auto")),
        "GET" if call.has("location") => Ok(document(Xml::new("LocationConstraint"))),
        "GET" if call.has("versioning") => {
            let mut xml = Xml::new("VersioningConfiguration");
            if bucket.settings.versions {
                xml.put("Status", "Enabled");
            }
            Ok(document(xml))
        }
        "GET" if call.has("versions") => list_versions(objects, call, bucket).await,
        "GET" if call.has("uploads") => list_uploads(objects, call, bucket).await,
        "GET" => list_objects(objects, call, bucket).await,
        "PUT" if call.has("versioning") => {
            let said = xml::read(&call.document().await?, "")?;
            let versions = match said.root.get("Status").map(String::as_str) {
                Some("Enabled") => true,
                Some("Suspended") => false,
                _ => return Err(Refused::new(400, "MalformedXML", "Status is not one")),
            };
            let settings = Settings {
                versions,
                ..bucket.settings.clone()
            };
            let once = crate::blob::hex(&crate::blob::random::<16>()?);
            objects
                .change(format!("s3-{once}"), None, bucket, None, settings, None)
                .await?;
            Ok(Response::new())
        }
        "POST" if call.has("delete") => delete_objects(objects, call, bucket).await,
        "DELETE" => {
            let once = crate::blob::hex(&crate::blob::random::<16>()?);
            let done = objects.remove(format!("s3-{once}"), None, bucket).await;
            done.map_err(|error| match error.kind() {
                ErrorKind::Conflict => Refused::new(409, "BucketNotEmpty", error.to_string()),
                _ => error.into(),
            })?;
            Ok(Response::new().status(204))
        }
        _ => Err(Refused::unheard("this")),
    }
}

/// How the keys are written: in clear, or as in an address.
fn written(call: &Call) -> Result<fn(&str) -> String, Refused> {
    match call.said("encoding-type") {
        None | Some("") => Ok(str::to_owned),
        Some("url") => Ok(|key| encode(key, true)),
        Some(_) => Err(Refused::argument("encoding-type is not `url`")),
    }
}

async fn list_objects(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    let second = call.said("list-type") == Some("2");
    let base64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let token = call.said("continuation-token").filter(|_| second);
    let after = match token {
        Some(token) => {
            let read = base64.decode(token).ok();
            let read = read.and_then(|bytes| String::from_utf8(bytes).ok());
            let refused = || Refused::argument("continuation-token is not one given here");
            Some(read.ok_or_else(refused)?)
        }
        None => call
            .said(if second { "start-after" } else { "marker" })
            .filter(|after| !after.is_empty())
            .map(str::to_owned),
    };
    let limit = call.number("max-keys")?.unwrap_or(MAX_LISTED);
    let wanted = Wanted {
        prefix: call.said("prefix").unwrap_or("").to_owned(),
        delimiter: call.said("delimiter").unwrap_or("").to_owned(),
        after,
        limit,
        ..Wanted::default()
    };
    let found = objects.list(bucket, &wanted).await?;
    let written = written(call)?;
    let mut xml = Xml::new("ListBucketResult");
    xml.put("Name", bucket.name())
        .put("Prefix", written(&wanted.prefix))
        .put("MaxKeys", limit)
        .put("IsTruncated", found.next.is_some());
    if !wanted.delimiter.is_empty() {
        xml.put("Delimiter", written(&wanted.delimiter));
    }
    xml.maybe("EncodingType", call.said("encoding-type"));
    let next = found.next.map(|(key, _)| key);
    if second {
        xml.put("KeyCount", found.objects.len() + found.folders.len())
            .maybe("ContinuationToken", token)
            .maybe("StartAfter", call.said("start-after").map(written))
            .maybe("NextContinuationToken", next.map(|key| base64.encode(key)));
    } else {
        xml.put("Marker", written(call.said("marker").unwrap_or("")))
            .maybe("NextMarker", next.map(|key| written(&key)));
    }
    for object in &found.objects {
        xml.begin("Contents").put("Key", written(&object.key));
        about(&mut xml, object);
        xml.end();
    }
    folders(&mut xml, &found.folders, written);
    Ok(document(xml))
}

fn about(xml: &mut Xml, object: &StoredObject) {
    xml.put("LastModified", iso(object.written_at))
        .put("ETag", format!("\"{}\"", object.etag))
        .put("Size", object.size)
        .put("StorageClass", "STANDARD");
}

fn folders(xml: &mut Xml, folders: &[String], written: fn(&str) -> String) {
    for folder in folders {
        xml.begin("CommonPrefixes")
            .put("Prefix", written(folder))
            .end();
    }
}

async fn list_versions(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    let said = |name| call.said(name).filter(|v| !v.is_empty()).map(str::to_owned);
    let limit = call.number("max-keys")?.unwrap_or(MAX_LISTED);
    let wanted = Wanted {
        prefix: call.said("prefix").unwrap_or("").to_owned(),
        delimiter: call.said("delimiter").unwrap_or("").to_owned(),
        after: said("key-marker"),
        after_version: said("version-id-marker"),
        versions: true,
        limit,
    };
    let found = objects.list(bucket, &wanted).await?;
    let written = written(call)?;
    let mut xml = Xml::new("ListVersionsResult");
    xml.put("Name", bucket.name())
        .put("Prefix", written(&wanted.prefix))
        .put("MaxKeys", limit)
        .put("KeyMarker", written(wanted.after.as_deref().unwrap_or("")))
        .put("IsTruncated", found.next.is_some())
        .maybe("EncodingType", call.said("encoding-type"))
        .maybe("VersionIdMarker", wanted.after_version.as_deref());
    if let Some((key, version)) = &found.next {
        xml.put("NextKeyMarker", written(key))
            .maybe("NextVersionIdMarker", version.as_deref());
    }
    for object in &found.objects {
        xml.begin(match object.deleted {
            true => "DeleteMarker",
            false => "Version",
        });
        xml.put("Key", written(&object.key))
            .put("VersionId", &object.version)
            .put("IsLatest", object.latest);
        match object.deleted {
            true => {
                xml.put("LastModified", iso(object.written_at));
            }
            false => about(&mut xml, object),
        }
        xml.end();
    }
    folders(&mut xml, &found.folders, written);
    Ok(document(xml))
}

async fn list_uploads(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    let mut xml = Xml::new("ListMultipartUploadsResult");
    xml.put("Bucket", bucket.name()).put("IsTruncated", false);
    let written = written(call)?;
    let prefix = call.said("prefix").unwrap_or("");
    for upload in objects.uploads(bucket).await? {
        if upload.key.starts_with(prefix) {
            xml.begin("Upload")
                .put("Key", written(&upload.key))
                .put("UploadId", &upload.id)
                .put("Initiated", iso(upload.started_at))
                .end();
        }
    }
    Ok(document(xml))
}

async fn delete_objects(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    let said = xml::read(&call.document().await?, "Object")?;
    if said.items.is_empty() || said.items.len() as u64 > MAX_LISTED {
        return Err(Refused::new(
            400,
            "MalformedXML",
            "1 to 1000 objects are deleted at once",
        ));
    }
    let quiet = said.root.get("Quiet").is_some_and(|q| q == "true");
    let mut xml = Xml::new("DeleteResult");
    for item in &said.items {
        let key = item.get("Key").map_or("", String::as_str);
        let version = item.get("VersionId").map(String::as_str);
        let version = version.filter(|version| !version.is_empty());
        match objects.delete(bucket, key, version).await {
            Ok(_) if quiet => {}
            Ok(done) => {
                xml.begin("Deleted")
                    .put("Key", key)
                    .maybe("VersionId", version);
                if let Some(done) = done.filter(|done| done.deleted) {
                    xml.put("DeleteMarker", true)
                        .put("DeleteMarkerVersionId", done.version);
                }
                xml.end();
            }
            Err(error) => {
                let refused = Refused::from(error);
                xml.begin("Error")
                    .put("Key", key)
                    .maybe("VersionId", version)
                    .put("Code", refused.code)
                    .put("Message", refused.message)
                    .end();
            }
        }
    }
    Ok(document(xml))
}

// ----- the objects --------------------------------------------------------

async fn on_object(objects: &Objects, call: &Call, who: &Who, bucket: &Bucket) -> Answer {
    heard(call)?;
    let upload = call.said("uploadId");
    match (call.method.as_str(), upload) {
        ("GET", Some(upload)) => list_parts(objects, call, bucket, upload).await,
        ("GET" | "HEAD", None) => read(objects, call, bucket).await,
        ("PUT", _) => match copied(objects, call, who).await? {
            Some((from, object)) => copy(objects, call, bucket, (from, object)).await,
            None => write(objects, call, bucket).await,
        },
        ("POST", None) if call.has("uploads") => {
            let id = objects.begin(bucket, call.described()?).await?;
            let mut xml = Xml::new("InitiateMultipartUploadResult");
            xml.put("Bucket", bucket.name())
                .put("Key", &call.key)
                .put("UploadId", id);
            Ok(document(xml))
        }
        ("POST", Some(upload)) => {
            let said = xml::read(&call.document().await?, "Part")?;
            let mut parts = Vec::new();
            for item in &said.items {
                let number = item.get("PartNumber").and_then(|n| n.trim().parse().ok());
                let (Some(number), Some(etag)) = (number, item.get("ETag")) else {
                    return Err(Refused::new(
                        400,
                        "MalformedXML",
                        "a part is not said whole",
                    ));
                };
                parts.push((number, etag.trim().to_owned()));
            }
            let absent = call.described()?.absent;
            let made = objects.complete(bucket, &call.key, upload, &parts, absent);
            let made = made.await?;
            let mut xml = Xml::new("CompleteMultipartUploadResult");
            xml.put("Bucket", bucket.name())
                .put("Key", &call.key)
                .put("ETag", format!("\"{}\"", made.etag));
            Ok(versioned(document(xml), bucket, &made))
        }
        ("DELETE", Some(upload)) => {
            objects.abort(bucket, &call.key, upload).await?;
            Ok(Response::new().status(204))
        }
        ("DELETE", None) => {
            let version = call.version();
            let done = objects.delete(bucket, &call.key, version).await?;
            let mut response = Response::new().status(204);
            if let Some(done) = done {
                if done.deleted {
                    response.set_header("x-amz-delete-marker", "true");
                }
                if version.is_some() || done.deleted {
                    response = versioned(response, bucket, &done);
                }
            }
            Ok(response)
        }
        _ => Err(Refused::unheard("this")),
    }
}

/// Says the version, where there are some.
fn versioned(response: Response, bucket: &Bucket, object: &StoredObject) -> Response {
    if bucket.settings.versions || object.version != crate::NULL_VERSION {
        return response.header("x-amz-version-id", object.version.clone());
    }
    response
}

/// What `If-…` headers say of an object: whether to answer it.
/// Whether the conditions of the request hold; `on`: before their names, for
/// what is copied.
fn conditions(call: &Call, on: &str, object: &StoredObject) -> Result<(), Refused> {
    let said = |name: &str| call.header(&format!("{on}{name}"));
    let written = object.written_at.timestamp();
    let date = |name: &str| {
        let read = DateTime::parse_from_rfc2822(said(name)?);
        read.ok().map(|time| time.timestamp())
    };
    let named = |said: &str| {
        said.split(',').map(str::trim).any(|tag| {
            let tag = tag.strip_prefix("W/").unwrap_or(tag).trim_matches('"');
            tag == "*" || tag == object.etag
        })
    };
    let kept = match said("if-match") {
        Some(said) => named(said),
        None => date("if-unmodified-since").is_none_or(|since| written <= since),
    };
    if !kept {
        return Err(Refused::new(
            412,
            "PreconditionFailed",
            "it is not the one that was said",
        ));
    }
    let changed = match said("if-none-match") {
        Some(said) => !named(said),
        None => date("if-modified-since").is_none_or(|since| written > since),
    };
    if !changed {
        let mut same = Refused::new(304, "NotModified", "it is still the same");
        same.headers.push(("etag", format!("\"{}\"", object.etag)));
        return Err(same);
    }
    Ok(())
}

/// The bytes a `Range` header says of `size`: from, to (not included); none
/// when it is not one that is read, and all is answered.
fn range(said: &str, size: u64) -> Result<Option<(u64, u64)>, Refused> {
    let Some((from, to)) = said.strip_prefix("bytes=").and_then(|r| r.split_once('-')) else {
        return Ok(None);
    };
    let read = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(from), Ok(to)) if from <= to => (from, to.saturating_add(1).min(size)),
        (Ok(from), Err(_)) if to.is_empty() => (from, size),
        (Err(_), Ok(last)) if from.is_empty() => (size - last.min(size), size),
        _ => return Ok(None),
    };
    if read.0 >= read.1 {
        let mut refused = Refused::new(416, "InvalidRange", "it does not have these bytes");
        refused
            .headers
            .push(("content-range", format!("bytes */{size}")));
        return Err(refused);
    }
    Ok(Some(read))
}

async fn read(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    let object = objects.get(bucket, &call.key, call.version()).await?;
    if object.deleted {
        let mut refused = match call.version() {
            Some(_) => Refused::new(405, "MethodNotAllowed", "this version says it was deleted"),
            None => Refused::new(404, "NoSuchKey", "it was deleted"),
        };
        refused.headers = vec![
            ("x-amz-delete-marker", "true".to_owned()),
            ("x-amz-version-id", object.version),
        ];
        return Err(refused);
    }
    conditions(call, "", &object)?;
    let size = object.size.cast_unsigned();
    let part = match call.header("range") {
        Some(said) if size > 0 => range(said, size)?,
        _ => None,
    };
    let (from, to) = part.unwrap_or((0, size));
    let headers: BTreeMap<String, String> = serde_json::from_str(&object.headers)
        .map_err(|e| HostrixError::other(format!("the headers of an object: {e}")))?;
    let kind = object.content_type.as_deref();
    let mut response = Response::new()
        .status(if part.is_some() { 206 } else { 200 })
        .header("content-type", kind.unwrap_or("binary/octet-stream"))
        .header("etag", format!("\"{}\"", object.etag))
        .header("accept-ranges", "bytes")
        .header("content-length", (to - from).to_string())
        .header(
            "last-modified",
            object
                .written_at
                .format("%a, %d %b %Y %H:%M:%S GMT")
                .to_string(),
        );
    for (name, value) in headers {
        response.set_header(name.as_str(), value);
    }
    // What a signed address says of itself.
    for name in KEPT.iter().chain(&["content-type"]) {
        if let Some(value) = call.said(&format!("response-{name}")) {
            response.set_header(*name, value.to_owned());
        }
    }
    if part.is_some() {
        response.set_header(
            "content-range",
            format!("bytes {from}-{}/{size}", to.saturating_sub(1)),
        );
    }
    let response = versioned(response, bucket, &object);
    if call.method == "HEAD" {
        return Ok(response);
    }
    let body = objects.read(bucket, &object, from, to).await?;
    let (key, of, objects) = (object.key, bucket.id(), objects.clone());
    let body = body.inspect(move |bytes| match bytes {
        Ok(bytes) => objects.carry(&of, |now| now.tx_bytes += bytes.len() as i64),
        Err(error) => tracing::error!(%key, %error, "an object is not given whole"),
    });
    Ok(response.send(Body::from_stream(body)))
}

async fn write(objects: &Objects, call: &Call, bucket: &Bucket) -> Answer {
    let part = call.number("partNumber")?;
    let (body, size) = call.body()?;
    let (of, counting) = (bucket.id(), objects.clone());
    let body: Bytestream = Box::pin(body.inspect(move |bytes| {
        if let Ok(bytes) = bytes {
            counting.carry(&of, |now| now.rx_bytes += bytes.len() as i64);
        }
    }));
    if let (Some(number), Some(upload)) = (part, call.said("uploadId")) {
        let number = u32::try_from(number).unwrap_or(u32::MAX);
        let to = (call.key.as_str(), upload);
        let sent = objects.send(bucket, to, number, size, call.md5()?, body);
        return Ok(Response::new().header("etag", format!("\"{}\"", sent.await?.etag)));
    }
    let new = NewObject {
        size,
        ..call.described()?
    };
    let made = objects.put(bucket, new, body).await?;
    let response = Response::new().header("etag", format!("\"{}\"", made.etag));
    Ok(versioned(response, bucket, &made))
}

/// The object a request copies.
async fn copied(
    objects: &Objects,
    call: &Call,
    who: &Who,
) -> Result<Option<(Bucket, StoredObject)>, Refused> {
    let Some(source) = call.header("x-amz-copy-source") else {
        return Ok(None);
    };
    let malformed = || Refused::argument("x-amz-copy-source is not <bucket>/<key>");
    let (path, version) = match source.split_once("?versionId=") {
        Some((path, version)) => (path, Some(version)),
        None => (source, None),
    };
    let path = decode(path).ok_or_else(malformed)?;
    let (bucket, key) = path
        .trim_start_matches('/')
        .split_once('/')
        .ok_or_else(malformed)?;
    let bucket = objects.bucket(bucket).await?;
    // An address is for one object, not for those around it.
    if !who.may(&bucket, false) || matches!(who, Who::Address) {
        return Err(Refused::denied("this key does not read what is copied"));
    }
    let object = objects.get(&bucket, key, version).await?;
    if object.deleted {
        return Err(Refused::new(404, "NoSuchKey", "it was deleted"));
    }
    Ok(Some((bucket, object)))
}

async fn copy(
    objects: &Objects,
    call: &Call,
    bucket: &Bucket,
    (from, object): (Bucket, StoredObject),
) -> Answer {
    // Nothing is said to be the same here: what is copied is not read.
    conditions(call, "x-amz-copy-source-", &object).map_err(|refused| match refused.status {
        304 => Refused::new(412, "PreconditionFailed", "it is still the same"),
        _ => refused,
    })?;
    let size = object.size.cast_unsigned();
    if let (Some(number), Some(upload)) = (call.number("partNumber")?, call.said("uploadId")) {
        let part = match call.header("x-amz-copy-source-range") {
            Some(said) => range(said, size)?,
            None => None,
        };
        let (first, end) = part.unwrap_or((0, size));
        let body = objects.read(&from, &object, first, end).await?;
        let number = u32::try_from(number).unwrap_or(u32::MAX);
        let to = (call.key.as_str(), upload);
        let sent = objects.send(bucket, to, number, end - first, None, body);
        let sent = sent.await?;
        let mut xml = Xml::new("CopyPartResult");
        xml.put("ETag", format!("\"{}\"", sent.etag))
            .put("LastModified", iso(sent.sent_at));
        return Ok(document(xml));
    }
    let described = call.described()?;
    let replaced = call.header("x-amz-metadata-directive") == Some("REPLACE");
    let new = NewObject {
        size,
        ..match replaced {
            true => described,
            false => NewObject {
                content_type: object.content_type.clone(),
                headers: serde_json::from_str(&object.headers)
                    .map_err(|e| HostrixError::other(format!("the headers of an object: {e}")))?,
                ..described
            },
        }
    };
    let body = objects.read(&from, &object, 0, size).await?;
    let made = objects.put(bucket, new, body).await?;
    let mut xml = Xml::new("CopyObjectResult");
    xml.put("ETag", format!("\"{}\"", made.etag))
        .put("LastModified", iso(made.written_at));
    Ok(versioned(document(xml), bucket, &made))
}

async fn list_parts(objects: &Objects, call: &Call, bucket: &Bucket, upload: &str) -> Answer {
    let after = call.number("part-number-marker")?.unwrap_or(0);
    let limit = call.number("max-parts")?.unwrap_or(MAX_LISTED);
    let limit = limit.min(MAX_LISTED) as usize;
    let parts = objects.sent(bucket, &call.key, upload).await?;
    let mut left = parts.iter().filter(|p| u64::from(p.number) > after);
    let page: Vec<_> = left.by_ref().take(limit).collect();
    let more = left.next().is_some();
    let mut xml = Xml::new("ListPartsResult");
    xml.put("Bucket", bucket.name())
        .put("Key", &call.key)
        .put("UploadId", upload)
        .put("MaxParts", limit)
        .put("PartNumberMarker", after)
        .put("IsTruncated", more);
    if let Some(last) = page.last().filter(|_| more) {
        xml.put("NextPartNumberMarker", last.number);
    }
    for part in page {
        xml.begin("Part")
            .put("PartNumber", part.number)
            .put("ETag", format!("\"{}\"", part.etag))
            .put("Size", part.size)
            .put("LastModified", iso(part.sent_at))
            .end();
    }
    Ok(document(xml))
}
