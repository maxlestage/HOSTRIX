//! Git LFS: large files the repository keeps outside of git, as small
//! "pointer" files naming their SHA-256.
//!
//! When a request asks for it ([`FetchRequest::lfs`](crate::FetchRequest)),
//! the pointers of a checkout are replaced by the real files, downloaded
//! through the [batch API] of the LFS server: `<url>.git/info/lfs`, or the
//! `lfs.url` of the repository's `.lfsconfig`. Every file is checked
//! against the size and the hash of its pointer before it takes its place.
//!
//! The token of the repository goes to the LFS server only when it is on
//! the same host; the download links come with their own authorization.
//!
//! [batch API]: https://github.com/git-lfs/git-lfs/blob/main/docs/api/batch.md

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::TOKEN_USER;

/// The first line of every pointer.
pub const POINTER_VERSION: &str = "version https://git-lfs.github.com/spec/v1";
/// Pointers are smaller than this.
pub const MAX_POINTER_BYTES: u64 = 1024;
/// How many objects are asked for in one batch.
const BATCH_SIZE: usize = 100;
/// The media type of the batch API.
const LFS_JSON: &str = "application/vnd.git-lfs+json";

/// What a pointer file names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pointer {
    /// The SHA-256 of the file, in hexadecimal.
    pub oid: String,
    /// Its size, in bytes.
    pub size: u64,
}

/// Reads a pointer, `None` when `bytes` is not one.
pub fn pointer(bytes: &[u8]) -> Option<Pointer> {
    if bytes.len() as u64 >= MAX_POINTER_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    if lines.next()? != POINTER_VERSION {
        return None;
    }
    let (mut oid, mut size) = (None, None);
    for line in lines {
        if let Some(value) = line.strip_prefix("oid sha256:") {
            let hex = value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit());
            oid = hex.then(|| value.to_ascii_lowercase());
        } else if let Some(value) = line.strip_prefix("size ") {
            size = value.parse().ok();
        }
    }
    Some(Pointer {
        oid: oid?,
        size: size?,
    })
}

/// The pointer files under `dir`, links not followed.
pub fn pointers(dir: &Path) -> HostrixResult<Vec<(PathBuf, Pointer)>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file()
                && entry.metadata()?.len() < MAX_POINTER_BYTES
                && let Some(found_pointer) = pointer(&std::fs::read(entry.path())?)
            {
                found.push((entry.path(), found_pointer));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The LFS endpoint of the repository at `url`, whose checkout is in `dir`.
pub fn endpoint(url: &str, dir: &Path) -> HostrixResult<String> {
    let configured = std::fs::read(dir.join(".lfsconfig"))
        .ok()
        .and_then(|bytes| {
            let config = gix::config::File::from_bytes_no_includes(
                &bytes,
                gix::config::file::Metadata::from(gix::config::Source::Api),
                Default::default(),
            )
            .ok()?;
            config.string("lfs.url").map(|url| url.to_string())
        });
    let endpoint = match configured {
        Some(url) => url.trim_end_matches('/').to_owned(),
        None => {
            let base = url.trim_end_matches('/');
            if base.ends_with(".git") {
                format!("{base}/info/lfs")
            } else {
                format!("{base}.git/info/lfs")
            }
        }
    };
    let local = |rest: &str| {
        let host = rest.split(['/', ':']).next().unwrap_or_default();
        host == "127.0.0.1" || host == "localhost"
    };
    let allowed =
        endpoint.starts_with("https://") || endpoint.strip_prefix("http://").is_some_and(local);
    if allowed {
        Ok(endpoint)
    } else {
        Err(HostrixError::invalid(format!(
            "the LFS server {endpoint:?} is not allowed: only https:// is"
        )))
    }
}

fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split('/').next()?;
    Some(authority.rsplit('@').next().unwrap_or(authority))
}

#[derive(Serialize)]
struct BatchRequest<'a> {
    operation: &'static str,
    transfers: [&'static str; 1],
    objects: Vec<BatchObject<'a>>,
    hash_algo: &'static str,
}

#[derive(Serialize)]
struct BatchObject<'a> {
    oid: &'a str,
    size: u64,
}

#[derive(Deserialize)]
struct BatchResponse {
    #[serde(default)]
    objects: Vec<ObjectAnswer>,
}

#[derive(Deserialize)]
struct ObjectAnswer {
    oid: String,
    #[serde(default)]
    actions: Option<Actions>,
    #[serde(default)]
    error: Option<ObjectError>,
}

#[derive(Deserialize)]
struct Actions {
    download: Option<Action>,
}

#[derive(Deserialize)]
struct Action {
    href: String,
    #[serde(default)]
    header: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct ObjectError {
    code: u16,
    message: String,
}

fn unavailable(what: &str, e: impl std::fmt::Display) -> HostrixError {
    HostrixError::Unavailable(format!("{what}: {e}"))
}

/// Replaces the pointers under `dir`, a checkout of the repository at
/// `url`, by their files. Answers how many files were downloaded.
pub async fn download(
    client: &reqwest::Client,
    url: &str,
    token: Option<&Secret<String>>,
    dir: &Path,
) -> HostrixResult<usize> {
    let scan = dir.to_path_buf();
    let found = tokio::task::spawn_blocking(move || pointers(&scan))
        .await
        .map_err(|e| HostrixError::other(format!("the LFS scan failed: {e}")))??;
    if found.is_empty() {
        return Ok(0);
    }
    let endpoint = endpoint(url, dir)?;
    let authorization = token
        .filter(|_| host(&endpoint).is_some() && host(&endpoint) == host(url))
        .map(|token| {
            let pair = format!("{TOKEN_USER}:{}", token.expose());
            Secret::new(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(pair)
            ))
        });

    let mut by_oid: BTreeMap<&Pointer, Vec<&Path>> = BTreeMap::new();
    for (path, pointer) in &found {
        by_oid.entry(pointer).or_default().push(path);
    }
    let wanted: Vec<_> = by_oid.into_iter().collect();
    let mut downloaded = 0;
    for chunk in wanted.chunks(BATCH_SIZE) {
        let body = BatchRequest {
            operation: "download",
            transfers: ["basic"],
            objects: chunk
                .iter()
                .map(|(p, _)| BatchObject {
                    oid: &p.oid,
                    size: p.size,
                })
                .collect(),
            hash_algo: "sha256",
        };
        let mut request = client
            .post(format!("{endpoint}/objects/batch"))
            .header("accept", LFS_JSON)
            .header("content-type", LFS_JSON)
            .body(serde_json::to_vec(&body).map_err(|e| HostrixError::other(e.to_string()))?);
        if let Some(authorization) = &authorization {
            request = request.header("authorization", authorization.expose());
        }
        let answer = request
            .send()
            .await
            .map_err(|e| unavailable("the LFS server cannot be reached", e))?;
        match answer.status().as_u16() {
            200 => {}
            401 | 403 => {
                return Err(HostrixError::Unauthenticated(
                    "the LFS server refused the credentials".into(),
                ));
            }
            404 => return Err(HostrixError::not_found("LFS server", &endpoint)),
            status => {
                return Err(HostrixError::Unavailable(format!(
                    "the LFS server answered {status}"
                )));
            }
        }
        let answer: BatchResponse = answer
            .json()
            .await
            .map_err(|e| unavailable("the LFS server sent an unreadable answer", e))?;
        for (pointer, paths) in chunk {
            let object = answer
                .objects
                .iter()
                .find(|o| o.oid.eq_ignore_ascii_case(&pointer.oid))
                .ok_or_else(|| {
                    HostrixError::Unavailable(format!(
                        "the LFS server did not answer for {}",
                        pointer.oid
                    ))
                })?;
            if let Some(error) = &object.error {
                return Err(match error.code {
                    404 | 410 => HostrixError::not_found("LFS object", &pointer.oid),
                    _ => HostrixError::Unavailable(format!(
                        "LFS object {}: {}",
                        pointer.oid, error.message
                    )),
                });
            }
            let action = object
                .actions
                .as_ref()
                .and_then(|a| a.download.as_ref())
                .ok_or_else(|| {
                    HostrixError::Unavailable(format!("no download link for {}", pointer.oid))
                })?;
            fetch_object(client, action, pointer, paths).await?;
            downloaded += paths.len();
        }
    }
    tracing::debug!(files = downloaded, "LFS files downloaded");
    Ok(downloaded)
}

/// Downloads one object, checks it, and puts it in place of its pointers.
async fn fetch_object(
    client: &reqwest::Client,
    action: &Action,
    pointer: &Pointer,
    paths: &[&Path],
) -> HostrixResult<()> {
    let mut request = client.get(&action.href);
    for (name, value) in &action.header {
        request = request.header(name, value);
    }
    let mut answer = request
        .send()
        .await
        .map_err(|e| unavailable("the LFS download failed", e))?;
    if !answer.status().is_success() {
        return Err(HostrixError::Unavailable(format!(
            "the LFS download of {} answered {}",
            pointer.oid,
            answer.status().as_u16()
        )));
    }
    let first = paths[0];
    let partial = first.with_file_name(format!(
        ".{}.hostrix-lfs",
        first
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    ));
    let mut file = tokio::fs::File::create(&partial).await?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let written: HostrixResult<()> = async {
        use tokio::io::AsyncWriteExt as _;
        while let Some(chunk) = answer
            .chunk()
            .await
            .map_err(|e| unavailable("the LFS download broke off", e))?
        {
            size += chunk.len() as u64;
            if size > pointer.size {
                return Err(HostrixError::Unavailable(format!(
                    "the LFS object {} is larger than announced",
                    pointer.oid
                )));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    drop(file);
    let hash: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let checked = written.and_then(|()| {
        if size == pointer.size && hash == pointer.oid {
            Ok(())
        } else {
            Err(HostrixError::Unavailable(format!(
                "the LFS object {} does not match its pointer",
                pointer.oid
            )))
        }
    });
    if let Err(error) = checked {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(error);
    }
    for other in &paths[1..] {
        tokio::fs::copy(&partial, other).await?;
    }
    tokio::fs::rename(&partial, first).await?;
    Ok(())
}
