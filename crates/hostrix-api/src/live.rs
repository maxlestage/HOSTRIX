//! Logs and measures as they come, over a WebSocket.
//!
//! - `GET /v1/apps/:id/logs/live?q=&instance=&tail=&after=&ticket=`: the
//!   lines of an application as it writes them, each one a message in JSON
//!   (`{"seq", "at", "instance", "line"}`). `tail` sends the last lines
//!   first (1000 at most), `after` goes on from the number of a line
//!   already read (nothing is lost across a reconnection), `q` keeps the
//!   lines containing a text, `instance` those of one instance;
//! - `GET /v1/metrics/live?ticket=`: the measures of the server, a message
//!   for each one taken (`{"type": "host", "sample": {…}}`);
//! - `GET /v1/apps/:id/metrics/live?ticket=`: those of an application
//!   (`{"type": "app", "sample": {…}}`) and its traffic as the proxy
//!   counted it (`{"type": "traffic", "sample": {…}}`).
//!
//! They are signed as `GET /v1/events` is: `Authorization: Bearer`, or
//! `?ticket=` from `POST /v1/events/ticket` for a browser. The credential
//! is checked again every minute, and what it allows on the application
//! with it. The other things that happen (builds, deployments, alerts, the
//! nodes of a cluster) are the events of `GET /v1/events`.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_logs::{LogLine, LogStore, Query};
use hostrix_metrics::Metrics;
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::ws::{Message, Upgrade, WebSocket};
use paquets::vitesse::{App, IntoResponse, Request, Response};
use serde_json::json;

use crate::apps::app_within;
use crate::events::{from_our_pages, opener, send, still};
use crate::{ApiError, ApiState, state};

/// The most lines `tail` sends first.
pub const MAX_TAIL: usize = 1000;
/// How long new lines are waited for before looking again.
const LOGS_WAIT: Duration = Duration::from_secs(20);
/// How often a new measure is looked for: they are taken every
/// [`Metrics::STEP`], and one is sent once.
const MEASURES_EVERY: Duration = Duration::from_secs(1);
/// The stretch the last measure is read from.
const LATEST_WITHIN: Duration = Duration::from_secs(120);

fn number<T: std::str::FromStr>(req: &Request, name: &str) -> Result<Option<T>, ApiError> {
    req.query(name)
        .map(|n| {
            n.parse::<T>()
                .map_err(|_| HostrixError::invalid(format!("`{name}` is not a number")).into())
        })
        .transpose()
}

fn upgrade(req: &Request) -> Result<Upgrade, Response> {
    match Upgrade::new(req) {
        Ok(upgrade) => Ok(upgrade.max_message_size(64 * 1024)),
        Err(e) => Err(e.into_response()),
    }
}

/// Which lines are wanted.
struct Wanted {
    /// Text they contain, in lower case.
    text: Option<String>,
    instance: Option<InstanceId>,
}

impl Wanted {
    fn takes(&self, line: &LogLine) -> bool {
        self.instance.is_none_or(|i| line.instance == Some(i))
            && self
                .text
                .as_ref()
                .is_none_or(|text| line.line.to_lowercase().contains(text))
    }
}

async fn logs(req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let (token, caller) = opener(&req, req.query("ticket").as_deref()).await?;
    let app = app_within(&req, &caller, Permission::ViewLogs).await?;
    caller
        .access
        .check(Permission::ViewLogs, &Place::app(app.id))?;
    from_our_pages(&req)?;
    let store = state
        .logs
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no logs".into()))?;
    let wanted = Wanted {
        text: req
            .query("q")
            .filter(|q| !q.is_empty())
            .map(|q| q.to_lowercase()),
        instance: req
            .query("instance")
            .map(|i| {
                i.parse::<InstanceId>().map_err(|_| {
                    ApiError::from(HostrixError::invalid("`instance` is not an instance id"))
                })
            })
            .transpose()?,
    };
    let tail = number::<usize>(&req, "tail")?.unwrap_or(0);
    if tail > MAX_TAIL {
        return Err(HostrixError::invalid(format!("`tail` is {MAX_TAIL} at most")).into());
    }
    let after = number::<u64>(&req, "after")?;
    let upgrade = match upgrade(&req) {
        Ok(upgrade) => upgrade,
        Err(refusal) => return Ok(refusal),
    };
    Ok(upgrade.on_upgrade(req, move |_req, socket| {
        follow_logs(state, token, app.id, store, wanted, tail, after, socket)
    }))
}

/// The last `tail` lines wanted, and the number of the last line there is:
/// what comes after it is new.
fn start(
    store: &LogStore,
    app: AppId,
    wanted: &Wanted,
    tail: usize,
) -> HostrixResult<(Vec<LogLine>, u64)> {
    let last = store
        .search(
            app,
            &Query {
                limit: Some(1),
                ..Query::default()
            },
        )?
        .last()
        .map_or(0, |line| line.seq);
    if tail == 0 {
        return Ok((Vec::new(), last));
    }
    let mut lines = store.search(
        app,
        &Query {
            text: wanted.text.clone(),
            instance: wanted.instance,
            limit: Some(tail),
            ..Query::default()
        },
    )?;
    // One written since is sent by what follows, not twice.
    lines.retain(|line| line.seq <= last);
    Ok((lines, last))
}

#[allow(clippy::too_many_arguments)]
async fn follow_logs(
    state: &'static ApiState,
    token: crate::events::Held,
    app: AppId,
    store: LogStore,
    wanted: Wanted,
    tail: usize,
    after: Option<u64>,
    mut socket: WebSocket,
) {
    let mut after = match after {
        Some(after) => after,
        None => match start(&store, app, &wanted, tail) {
            Ok((lines, last)) => {
                for line in &lines {
                    if !send(&mut socket, line).await {
                        return;
                    }
                }
                last
            }
            Err(_) => {
                let _ = socket.close(1011, "the logs cannot be read").await;
                return;
            }
        },
    };
    let mut recheck = tokio::time::interval(state.recheck_every);
    recheck.tick().await;
    loop {
        tokio::select! {
            lines = store.follow(app, after, LOGS_WAIT) => {
                let Ok(lines) = lines else {
                    let _ = socket.close(1011, "the logs cannot be read").await;
                    return;
                };
                for line in &lines {
                    after = line.seq;
                    if wanted.takes(line) && !send(&mut socket, line).await {
                        return;
                    }
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {} // the client has nothing to say
            },
            _ = recheck.tick() => {
                if !still_allowed(state, &token, Permission::ViewLogs, Some(app)).await {
                    let _ = socket.close(4401, "the credential no longer gives access").await;
                    return;
                }
            }
        }
    }
}

/// Whether `token` still gives `permission`, on `app` when one is named
/// (which must still exist), on the whole server otherwise.
async fn still_allowed(
    state: &ApiState,
    token: &crate::events::Held,
    permission: Permission,
    app: Option<AppId>,
) -> bool {
    let Some(access) = still(state, token).await else {
        return false;
    };
    match app {
        Some(app) => {
            access.allows(permission, &Place::app(app))
                && state.stores.apps().get(app).await.is_ok()
        }
        None => access.allows(permission, &Place::INSTALLATION),
    }
}

fn measured(req: &Request) -> Result<Arc<Metrics>, ApiError> {
    state(req)
        .metrics
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no metrics".into()).into())
}

async fn host_measures(req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let (token, caller) = opener(&req, req.query("ticket").as_deref()).await?;
    caller
        .access
        .check(Permission::ViewMetrics, &Place::INSTALLATION)?;
    from_our_pages(&req)?;
    let metrics = measured(&req)?;
    let upgrade = match upgrade(&req) {
        Ok(upgrade) => upgrade,
        Err(refusal) => return Ok(refusal),
    };
    Ok(upgrade.on_upgrade(req, move |_req, socket| {
        follow_measures(state, token, metrics, None, socket)
    }))
}

async fn app_measures(req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let (token, caller) = opener(&req, req.query("ticket").as_deref()).await?;
    let app = app_within(&req, &caller, Permission::ViewMetrics).await?;
    caller
        .access
        .check(Permission::ViewMetrics, &Place::app(app.id))?;
    from_our_pages(&req)?;
    let metrics = measured(&req)?;
    let upgrade = match upgrade(&req) {
        Ok(upgrade) => upgrade,
        Err(refusal) => return Ok(refusal),
    };
    Ok(upgrade.on_upgrade(req, move |_req, socket| {
        follow_measures(state, token, metrics, Some(app.id), socket)
    }))
}

/// Sends `sample` as `kind` when it is newer than the last one sent.
/// `false`: the socket is gone.
async fn send_new<T: serde::Serialize>(
    socket: &mut WebSocket,
    kind: &str,
    sample: Option<(DateTime<Utc>, T)>,
    sent: &mut Option<DateTime<Utc>>,
) -> bool {
    let Some((at, sample)) = sample else {
        return true;
    };
    if sent.is_some_and(|sent| at <= sent) {
        return true;
    }
    *sent = Some(at);
    send(socket, &json!({ "type": kind, "sample": sample })).await
}

async fn follow_measures(
    state: &'static ApiState,
    token: crate::events::Held,
    metrics: Arc<Metrics>,
    app: Option<AppId>,
    mut socket: WebSocket,
) {
    let mut look = tokio::time::interval(MEASURES_EVERY);
    let mut recheck = tokio::time::interval(state.recheck_every);
    recheck.tick().await;
    // The last one taken is sent at once, then each new one.
    let (mut first, mut second) = (None, None);
    loop {
        tokio::select! {
            _ = look.tick() => {
                let alive = match app {
                    None => {
                        let latest = metrics.host(LATEST_WITHIN).latest;
                        send_new(&mut socket, "host", latest.map(|s| (s.at, s)), &mut first).await
                    }
                    Some(app) => {
                        let latest = metrics.app(app, LATEST_WITHIN).latest;
                        let traffic = metrics.traffic(app, LATEST_WITHIN).and_then(|t| t.latest);
                        send_new(&mut socket, "app", latest.map(|s| (s.at, s)), &mut first).await
                            && send_new(&mut socket, "traffic", traffic.map(|s| (s.at, s)), &mut second).await
                    }
                };
                if !alive {
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
            _ = recheck.tick() => {
                if !still_allowed(state, &token, Permission::ViewMetrics, app).await {
                    let _ = socket.close(4401, "the credential no longer gives access").await;
                    return;
                }
            }
        }
    }
}

/// Adds the live routes of the logs and of the measures.
pub fn routes(app: &mut App) {
    app.get("/v1/apps/:id/logs/live", logs)
        .doc(crate::openapi::operation("GET", "/v1/apps/:id/logs/live"));
    app.get("/v1/metrics/live", host_measures)
        .doc(crate::openapi::operation("GET", "/v1/metrics/live"));
    app.get("/v1/apps/:id/metrics/live", app_measures)
        .doc(crate::openapi::operation(
            "GET",
            "/v1/apps/:id/metrics/live",
        ));
}
