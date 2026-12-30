//! The files taken away: all a database held, a volume.
//!
//! What is asked for with a session gives an address
//! (`{"path", "url", "name", "until"}`): a browser takes the file there, or
//! `curl`, with nothing else than the address.
//!
//! - `GET /v1/downloads/:key`: the file. For an hour, to whoever has the
//!   address; kept nowhere but in memory, by its hash.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_auth::{new_token, token_hash};
use hostrix_contracts::cloud::Resource;
use hostrix_contracts::prelude::*;
use hostrix_databases::Databases;
use hostrix_storage::Storage;
use paquets::vitesse::{App, Body, Bytes, IntoResponse, Json, Request, Response};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::openapi::operation;
use crate::{ApiError, state};

/// How the secret of an address that gives a file starts.
const PREFIX: &str = "hxf_";
/// How long it gives it: a browser asks more than once.
const KEPT: chrono::Duration = chrono::Duration::hours(1);
/// How many files may be written at once: each reads the disk, and
/// compresses.
const AT_ONCE: usize = 3;
/// How much goes at once.
const PART: usize = 64 * 1024;

/// What an address gives.
#[derive(Debug, Clone)]
pub(crate) enum Held {
    /// What was taken out of a database.
    Export(Box<Resource>),
    /// A volume of an application, as it is when it is taken.
    Volume(AppId, String),
}

#[derive(Debug, Clone)]
struct Given {
    held: Held,
    name: String,
    until: Timestamp,
}

/// The files that may be taken now, by the hash of what is secret in their
/// address.
#[derive(Debug, Clone)]
pub struct Downloads {
    given: Arc<Mutex<HashMap<String, Given>>>,
    writing: Arc<Semaphore>,
}

impl Default for Downloads {
    fn default() -> Self {
        Downloads {
            given: Arc::default(),
            writing: Arc::new(Semaphore::new(AT_ONCE)),
        }
    }
}

impl Downloads {
    fn give(&self, held: Held, name: String, now: Timestamp) -> HostrixResult<(String, Timestamp)> {
        let key = new_token(PREFIX)?;
        let mut all = self.given.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, one| one.until > now);
        if all.len() >= 1000 {
            return Err(HostrixError::LimitExceeded(
                "too many files are being taken: try again later".into(),
            ));
        }
        let until = now + KEPT;
        all.insert(token_hash(&key), Given { held, name, until });
        Ok((key, until))
    }

    fn of(&self, key: &str, now: Timestamp) -> Option<Given> {
        let all = self.given.lock().unwrap_or_else(PoisonError::into_inner);
        let one = all.get(&token_hash(key))?;
        (one.until > now).then(|| one.clone())
    }
}

/// An address that gives a file to who has it.
#[derive(Serialize)]
struct DownloadView {
    /// Its path on this server.
    path: String,
    /// Whole, when this HOSTRIX knows its own.
    url: Option<String>,
    /// The name of the file.
    name: String,
    until: Timestamp,
}

/// Answers the address of a file.
pub(crate) fn give(req: &Request, held: Held, name: String) -> Result<Response, ApiError> {
    let state = state(req);
    let now = state.stores.now();
    let (key, until) = state.downloads.give(held, name.clone(), now)?;
    let path = format!("/v1/downloads/{key}");
    let url = state.public_url.as_ref();
    let url = url.map(|at| format!("{}{path}", at.trim_end_matches('/')));
    let view = DownloadView {
        path,
        url,
        name,
        until,
    };
    Ok((201, Json(view)).into_response())
}

async fn download(req: Request) -> Result<Response, ApiError> {
    let key = req.param("key").unwrap_or_default();
    let state = state(&req);
    // Without saying it back.
    let unknown = || HostrixError::not_found("file at", "this address, or no longer");
    let given = state.downloads.of(key, state.stores.now());
    let given = given.ok_or_else(unknown)?;
    let kind = match given.name.ends_with(".gz") {
        true => "application/gzip",
        false => "application/octet-stream",
    };
    let response = Response::new()
        .header("content-type", kind)
        .header(
            "content-disposition",
            format!("attachment; filename=\"{}\"", given.name),
        )
        .header("cache-control", "no-store");
    match given.held {
        Held::Export(database) => {
            let databases = crate::databases::databases(&req)?;
            let bytes = crate::databases::there(&databases, &database).map_err(|_| unknown())?;
            let response = response.header("content-length", bytes.to_string());
            Ok(response.send(export(databases, *database, bytes)))
        }
        Held::Volume(app, name) => {
            let storage = state.storage.clone().ok_or_else(unknown)?;
            // Gone since, with its application or without.
            if !storage.names(app).contains(&name) {
                return Err(unknown().into());
            }
            let place = Arc::clone(&state.downloads.writing);
            let place = place.try_acquire_owned().map_err(|_| {
                HostrixError::Unavailable("several files are being written: try again soon".into())
            })?;
            Ok(response.send(volume(storage, app, name, place)))
        }
    }
}

/// What was taken out of a database, part after part.
fn export(databases: Databases, database: Resource, bytes: u64) -> Body {
    Body::from_stream(futures_util::stream::try_unfold(0u64, move |from| {
        let (databases, database) = (databases.clone(), database.clone());
        async move {
            if from >= bytes {
                return Ok::<_, std::io::Error>(None);
            }
            let part = databases.exported(&database, from).await;
            let part = part.map_err(std::io::Error::other)?;
            if part.is_empty() {
                return Err(std::io::Error::other("the file is shorter than it was"));
            }
            let next = from + part.len() as u64;
            Ok(Some((Bytes::from(part), next)))
        }
    }))
}

type Part = std::io::Result<Bytes>;

/// Writes to who takes the file: waits for them, stops when they leave.
struct Taker(mpsc::Sender<Part>);

impl std::io::Write for Taker {
    fn write(&mut self, part: &[u8]) -> std::io::Result<usize> {
        let sent = self.0.blocking_send(Ok(Bytes::copy_from_slice(part)));
        sent.map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(part.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A volume, compressed as it is read: nothing is written on the disk.
fn volume(storage: Storage, app: AppId, name: String, place: OwnedSemaphorePermit) -> Body {
    let (give, take) = mpsc::channel::<Part>(4);
    tokio::task::spawn_blocking(move || {
        let _place = place;
        let to = std::io::BufWriter::with_capacity(PART, Taker(give.clone()));
        if let Err(error) = storage.archive(app, &name, to) {
            // Cut there, it is not taken for the whole of it.
            let _ = give.blocking_send(Err(std::io::Error::other(error)));
        }
    });
    Body::from_stream(futures_util::stream::unfold(take, async |mut take| {
        let part = take.recv().await?;
        Some((part, take))
    }))
}

/// Adds the route.
pub fn routes(app: &mut App) {
    app.get("/v1/downloads/:key", download)
        .doc(operation("GET", "/v1/downloads/:key"));
}
