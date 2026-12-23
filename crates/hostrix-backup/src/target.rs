//! Where the backups go: a folder (another disk, a mounted share), or an
//! S3-compatible bucket such as Cloudflare R2, signed with AWS Signature
//! Version 4.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use hmac::{Hmac, KeyInit as _, Mac as _};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A backup kept somewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    /// Its name (`hostrix-20261220T153000Z-snp_….hxb`).
    pub name: String,
    /// Its bytes.
    pub bytes: u64,
}

/// A place backups are sent to.
#[async_trait]
pub trait BackupTarget: Send + Sync + std::fmt::Debug {
    /// What it is, for the journal (never a secret).
    fn describe(&self) -> String;
    /// Sends the file `from` as `name`.
    async fn put(&self, name: &str, from: &Path) -> HostrixResult<()>;
    /// Fetches `name` into the file `to`.
    async fn get(&self, name: &str, to: &Path) -> HostrixResult<()>;
    /// The backups kept there, by name.
    async fn list(&self) -> HostrixResult<Vec<Stored>>;
    /// Those whose name begins with `prefix`.
    async fn list_of(&self, prefix: &str) -> HostrixResult<Vec<Stored>> {
        let mut all = self.list().await?;
        all.retain(|stored| stored.name.starts_with(prefix));
        Ok(all)
    }
    /// Deletes `name`.
    async fn delete(&self, name: &str) -> HostrixResult<()>;
}

fn check_name(name: &str) -> HostrixResult<()> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !name.starts_with('.');
    if ok {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "`{name}` is not a backup name"
        )))
    }
}

/// Backups in a folder.
#[derive(Debug, Clone)]
pub struct DirectoryTarget {
    dir: PathBuf,
}

impl DirectoryTarget {
    /// Backups kept in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        DirectoryTarget { dir: dir.into() }
    }
}

#[async_trait]
impl BackupTarget for DirectoryTarget {
    fn describe(&self) -> String {
        format!("folder {}", self.dir.display())
    }

    async fn put(&self, name: &str, from: &Path) -> HostrixResult<()> {
        check_name(name)?;
        tokio::fs::create_dir_all(&self.dir).await?;
        let partial = self.dir.join(format!("{name}.partial"));
        tokio::fs::copy(from, &partial).await?;
        tokio::fs::File::open(&partial).await?.sync_all().await?;
        tokio::fs::rename(&partial, self.dir.join(name)).await?;
        Ok(())
    }

    async fn get(&self, name: &str, to: &Path) -> HostrixResult<()> {
        check_name(name)?;
        let from = self.dir.join(name);
        if !from.exists() {
            return Err(HostrixError::not_found("backup", name));
        }
        tokio::fs::copy(from, to).await?;
        Ok(())
    }

    async fn list(&self) -> HostrixResult<Vec<Stored>> {
        let mut found = Vec::new();
        let Ok(mut entries) = tokio::fs::read_dir(&self.dir).await else {
            return Ok(found);
        };
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".partial") || check_name(&name).is_err() {
                continue;
            }
            let bytes = entry.metadata().await?.len();
            found.push(Stored { name, bytes });
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    async fn delete(&self, name: &str) -> HostrixResult<()> {
        check_name(name)?;
        match tokio::fs::remove_file(self.dir.join(name)).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Percent-encodes as SigV4 wants: unreserved characters kept, `/` kept
/// in paths.
pub fn encode(text: &str, keep_slash: bool) -> String {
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

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256>>::new_from_slice(key).unwrap_or_else(|_| {
        // HMAC takes keys of any length.
        unreachable!()
    });
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a request signed with SigV4 needs.
#[derive(Debug, Clone)]
pub struct SigningRequest<'a> {
    /// `GET`, `PUT`…
    pub method: &'a str,
    /// The path, not yet encoded (`/bucket/key`).
    pub path: &'a str,
    /// The query parameters, not yet encoded.
    pub query: &'a [(String, String)],
    /// The headers signed (`host`, `x-amz-*`…), names in lower case.
    pub headers: &'a BTreeMap<String, String>,
    /// The SHA-256 of the body, or `UNSIGNED-PAYLOAD`.
    pub payload_hash: &'a str,
    /// The time, `20130524T000000Z`.
    pub amz_date: &'a str,
    /// The region (`auto` for R2).
    pub region: &'a str,
}

/// The `Authorization` header of `request` (AWS Signature Version 4, S3).
pub fn authorization(request: &SigningRequest<'_>, access_key: &str, secret_key: &str) -> String {
    let mut query: Vec<(String, String)> = request
        .query
        .iter()
        .map(|(k, v)| (encode(k, false), encode(v, false)))
        .collect();
    query.sort();
    let canonical_query = query
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical_headers: String = request
        .headers
        .iter()
        .map(|(k, v)| format!("{}:{}\n", k.to_ascii_lowercase(), v.trim()))
        .collect();
    let signed_headers = request
        .headers
        .keys()
        .map(|k| k.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{}",
        request.method,
        encode(request.path, true),
        request.payload_hash
    );
    let date = &request.amz_date[..8];
    let scope = format!("{date}/{}/s3/aws4_request", request.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
        request.amz_date,
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let k_date = hmac(format!("AWS4{secret_key}").as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, request.region.as_bytes());
    let k_service = hmac(&k_region, b"s3");
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = hex(&hmac(&k_signing, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    )
}

/// Backups in an S3-compatible bucket (Cloudflare R2, MinIO, AWS S3).
#[derive(Clone)]
pub struct S3Target {
    endpoint: String,
    bucket: String,
    prefix: String,
    region: String,
    access_key: String,
    secret_key: Secret<String>,
    client: reqwest::Client,
}

impl std::fmt::Debug for S3Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Target")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

fn s3_error(what: &str, error: impl std::fmt::Display) -> HostrixError {
    HostrixError::Unavailable(format!("the bucket ({what}): {error}"))
}

/// The values of `<tag>…</tag>` in `xml`, in order.
fn tags<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else {
            break;
        };
        found.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    found
}

impl S3Target {
    /// The bucket `bucket` at `endpoint` (`https://<account>.r2.cloudflarestorage.com`
    /// for R2, whose region is `auto`), the backups under `prefix`.
    pub fn new(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        region: &str,
        access_key: &str,
        secret_key: Secret<String>,
    ) -> HostrixResult<Self> {
        let endpoint = endpoint.trim_end_matches('/').to_owned();
        if !(endpoint.starts_with("https://") || endpoint.starts_with("http://")) {
            return Err(HostrixError::Config(format!(
                "the bucket endpoint `{endpoint}` is not an http(s) address"
            )));
        }
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(3600))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| s3_error("client", e))?;
        Ok(S3Target {
            endpoint,
            bucket: bucket.to_owned(),
            prefix: prefix.trim_matches('/').to_owned(),
            region: region.to_owned(),
            access_key: access_key.to_owned(),
            secret_key,
            client,
        })
    }

    fn key(&self, name: &str) -> String {
        if self.prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{name}", self.prefix)
        }
    }

    fn host(&self) -> String {
        self.endpoint
            .split_once("://")
            .map_or(self.endpoint.as_str(), |(_, h)| h)
            .to_owned()
    }

    /// A signed request.
    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(String, String)],
    ) -> reqwest::RequestBuilder {
        let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let payload = "UNSIGNED-PAYLOAD";
        let headers = BTreeMap::from([
            ("host".to_owned(), self.host()),
            ("x-amz-content-sha256".to_owned(), payload.to_owned()),
            ("x-amz-date".to_owned(), amz_date.clone()),
        ]);
        let auth = authorization(
            &SigningRequest {
                method: method.as_str(),
                path,
                query,
                headers: &headers,
                payload_hash: payload,
                amz_date: &amz_date,
                region: &self.region,
            },
            &self.access_key,
            self.secret_key.expose(),
        );
        let mut url = format!("{}{}", self.endpoint, encode(path, true));
        if !query.is_empty() {
            let q: Vec<String> = query
                .iter()
                .map(|(k, v)| format!("{}={}", encode(k, false), encode(v, false)))
                .collect();
            url = format!("{url}?{}", q.join("&"));
        }
        self.client
            .request(method, url)
            .header("x-amz-content-sha256", payload)
            .header("x-amz-date", amz_date)
            .header("authorization", auth)
    }

    async fn checked(response: reqwest::Response, what: &str) -> HostrixResult<reqwest::Response> {
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let code = tags(&text, "Code")
            .first()
            .copied()
            .unwrap_or("")
            .to_owned();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(HostrixError::not_found("backup", what));
        }
        Err(s3_error(what, format!("{status} {code}")))
    }
}

#[async_trait]
impl BackupTarget for S3Target {
    fn describe(&self) -> String {
        format!("bucket {} at {}", self.bucket, self.host())
    }

    async fn put(&self, name: &str, from: &Path) -> HostrixResult<()> {
        check_name(name)?;
        let file = tokio::fs::File::open(from).await?;
        let length = file.metadata().await?.len();
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
        let path = format!("/{}/{}", self.bucket, self.key(name));
        let response = self
            .request(reqwest::Method::PUT, &path, &[])
            .header("content-length", length)
            .body(body)
            .send()
            .await
            .map_err(|e| s3_error(name, e))?;
        Self::checked(response, name).await?;
        Ok(())
    }

    async fn get(&self, name: &str, to: &Path) -> HostrixResult<()> {
        use futures_util::StreamExt as _;
        use tokio::io::AsyncWriteExt as _;
        check_name(name)?;
        let path = format!("/{}/{}", self.bucket, self.key(name));
        let response = self
            .request(reqwest::Method::GET, &path, &[])
            .send()
            .await
            .map_err(|e| s3_error(name, e))?;
        let response = Self::checked(response, name).await?;
        let mut file = tokio::fs::File::create(to).await?;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            file.write_all(&chunk.map_err(|e| s3_error(name, e))?)
                .await?;
        }
        file.sync_all().await?;
        Ok(())
    }

    async fn list(&self) -> HostrixResult<Vec<Stored>> {
        self.list_of("").await
    }

    async fn list_of(&self, of: &str) -> HostrixResult<Vec<Stored>> {
        let mut found = Vec::new();
        let mut token: Option<String> = None;
        let prefix = if self.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.prefix)
        };
        loop {
            let mut query = vec![
                ("list-type".to_owned(), "2".to_owned()),
                ("prefix".to_owned(), format!("{prefix}{of}")),
            ];
            if let Some(token) = &token {
                query.push(("continuation-token".to_owned(), token.clone()));
            }
            let path = format!("/{}", self.bucket);
            let response = self
                .request(reqwest::Method::GET, &path, &query)
                .send()
                .await
                .map_err(|e| s3_error("list", e))?;
            let xml = Self::checked(response, "list")
                .await?
                .text()
                .await
                .map_err(|e| s3_error("list", e))?;
            for contents in tags(&xml, "Contents") {
                let key = tags(contents, "Key").first().copied().unwrap_or("");
                let bytes = tags(contents, "Size")
                    .first()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let name = key.strip_prefix(&prefix).unwrap_or(key);
                if check_name(name).is_ok() {
                    found.push(Stored {
                        name: name.to_owned(),
                        bytes,
                    });
                }
            }
            let truncated = tags(&xml, "IsTruncated").first() == Some(&"true");
            token = tags(&xml, "NextContinuationToken")
                .first()
                .map(|t| (*t).to_owned());
            if !truncated || token.is_none() {
                break;
            }
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    async fn delete(&self, name: &str) -> HostrixResult<()> {
        check_name(name)?;
        let path = format!("/{}/{}", self.bucket, self.key(name));
        let response = self
            .request(reqwest::Method::DELETE, &path, &[])
            .send()
            .await
            .map_err(|e| s3_error(name, e))?;
        match Self::checked(response, name).await {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == hostrix_core::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}
