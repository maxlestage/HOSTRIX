//! The live events, over a WebSocket: deployments, builds, instances, alerts.
//!
//! - `POST /v1/events/ticket`: a ticket for a browser, which cannot sign a
//!   WebSocket with a header. It works once, within 30 seconds.
//! - `GET /v1/events?app=&kinds=&replay=&ticket=`: the WebSocket. Signed with
//!   `Authorization: Bearer` or `?ticket=`. Each message is an event in JSON
//!   (`{"id", "at", "app", "type", …}`); `app` keeps one application (id or
//!   name), `kinds` a comma-separated list of types, and `replay=true` sends the
//!   last events kept first.
//!
//! A subscriber too slow to follow receives `{"type": "missed", "count": n}`
//! instead of the events it skipped. The credential is checked again every
//! minute (see [`ApiState::recheck_every`]): a session that ends or a user who loses access is disconnected.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::prelude::*;
use hostrix_events::Filter;
use hostrix_permissions::{Access, Permission, Place};
use paquets::vitesse::ws::{Message, Upgrade, WebSocket};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{Caller, access_of, principal, require_somewhere};
use crate::{ApiError, ApiState, state};

/// How long a ticket works.
pub const TICKET_TTL: Duration = Duration::from_secs(30);
/// How often the credential of a socket is checked again, by default.
pub const RECHECK_EVERY: Duration = Duration::from_secs(60);
const TICKET_PREFIX: &str = "hxw_";
const MAX_TICKETS: usize = 10_000;

/// The tickets waiting to be used: the credential they stand for, and until when.
#[derive(Debug, Clone, Default)]
pub struct Tickets(Arc<Mutex<HashMap<String, (String, Timestamp)>>>);

impl Tickets {
    fn issue(&self, token: &str, now: Timestamp) -> HostrixResult<String> {
        let ticket = hostrix_auth::new_token(TICKET_PREFIX)?;
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.retain(|_, (_, until)| *until > now);
        if map.len() >= MAX_TICKETS {
            return Err(HostrixError::LimitExceeded(
                "too many tickets waiting: try again later".into(),
            ));
        }
        let until = now + chrono::Duration::seconds(TICKET_TTL.as_secs().cast_signed());
        map.insert(
            hostrix_auth::token_hash(&ticket),
            (token.to_string(), until),
        );
        Ok(ticket)
    }

    fn redeem(&self, ticket: &str, now: Timestamp) -> Option<String> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (token, until) = map.remove(&hostrix_auth::token_hash(ticket))?;
        (until > now).then_some(token)
    }
}

#[derive(Debug, Serialize)]
struct TicketView {
    ticket: String,
    expires_in: u64,
}

async fn ticket(req: Request) -> Result<Response, ApiError> {
    require_somewhere(&req, Permission::ViewApps).await?;
    let token = crate::auth::bearer(&req)?;
    let state = state(&req);
    let ticket = state.tickets.issue(token, state.stores.now())?;
    Ok((
        201,
        Json(TicketView {
            ticket,
            expires_in: TICKET_TTL.as_secs(),
        }),
    )
        .into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsQuery {
    app: Option<String>,
    kinds: Option<String>,
    replay: Option<bool>,
    ticket: Option<String>,
}

/// The filter asked for by the query.
async fn filter(
    state: &ApiState,
    query: &EventsQuery,
    access: &Access,
) -> Result<Filter, ApiError> {
    let mut filter = Filter::all();
    if let Some(app) = query.app.as_deref().filter(|a| !a.is_empty()) {
        let apps = state.stores.apps();
        let found = match app.parse::<AppId>() {
            Ok(id) => apps.get(id).await,
            Err(_) => apps.by_name(app).await,
        };
        let app = match found {
            Ok(app) if access.sees(&Place::app(app.id)) => app,
            // One they may not see, and one that does not exist, alike.
            Ok(_) => {
                access.check(Permission::ViewApps, &Place::app(AppId::new()))?;
                return Err(HostrixError::not_found("app", app).into());
            }
            Err(missing) => {
                if missing.kind() == ErrorKind::NotFound {
                    access.check(Permission::ViewApps, &Place::app(AppId::new()))?;
                }
                return Err(missing.into());
            }
        };
        filter = filter.app(app.id);
    }
    for kind in query
        .kinds
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        let name = EventKind::NAMES
            .iter()
            .find(|name| **name == kind)
            .ok_or_else(|| {
                ApiError(HostrixError::invalid(format!(
                    "unknown event type `{kind}` (known: {})",
                    EventKind::NAMES.join(", ")
                )))
            })?;
        filter = filter.kind(name);
    }
    Ok(filter)
}

/// Whether the page that opens the socket may: a browser always says where
/// it comes from, and only the dashboard itself is let in.
fn origin_allowed(req: &Request, public_url: Option<&str>, also_at: &[String]) -> bool {
    let Some(origin) = req.header("origin").map(str::trim) else {
        return true; // not a browser: the credential is enough
    };
    let host = req.header("host").unwrap_or_default();
    if let Some(url) = public_url {
        let mut at = also_at.iter().map(String::as_str).chain([url]);
        if at.any(|url| origin.eq_ignore_ascii_case(url.trim_end_matches('/'))) {
            return true;
        }
        // Or through a tunnel (`ssh -L`), from this computer only.
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        if !matches!(name, "localhost" | "127.0.0.1" | "[::1]") {
            return false;
        }
    }
    ["http://", "https://"]
        .iter()
        .any(|scheme| origin.eq_ignore_ascii_case(&format!("{scheme}{host}")))
}

async fn events(req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let query: EventsQuery = req.query_as().map_err(|e| {
        ApiError(HostrixError::invalid(format!(
            "the query is not understood: {}",
            e.message()
        )))
    })?;
    let (token, caller) = opener(&req, query.ticket.as_deref()).await?;
    let access = caller.access;
    access.check_somewhere(Permission::ViewApps)?;
    from_our_pages(&req)?;
    let filter = filter(state, &query, &access).await?;
    let upgrade = match Upgrade::new(&req) {
        Ok(upgrade) => upgrade.max_message_size(64 * 1024),
        Err(e) => return Ok(e.into_response()),
    };
    let replay = query.replay.unwrap_or(false);
    Ok(upgrade.on_upgrade(req, move |_req, socket| {
        stream(state, token, access, filter, replay, socket)
    }))
}

/// The credential a socket was opened with, and from where: both are looked
/// at again as long as it is open.
#[derive(Debug)]
pub(crate) struct Held {
    token: String,
    from: Option<std::net::IpAddr>,
}

/// Who opens a socket, and the credential they hold: the one of
/// `Authorization: Bearer`, or the one `ticket` stands for.
pub(crate) async fn opener(
    req: &Request,
    ticket: Option<&str>,
) -> Result<(Held, Caller), ApiError> {
    let state = state(req);
    let from = crate::client_address(req);
    let (token, who) = match ticket {
        Some(ticket) => {
            let token = state
                .tickets
                .redeem(ticket, state.stores.now())
                .ok_or_else(|| {
                    ApiError(HostrixError::Unauthenticated(
                        "this ticket is unknown, used or expired".into(),
                    ))
                })?;
            let who = state.auth.admit(&token, from).await?;
            (token, who)
        }
        None => (crate::auth::bearer(req)?.to_string(), principal(req).await?),
    };
    let access = access_of(state, &who).await?;
    Ok((Held { token, from }, Caller { who, access }))
}

/// Refuses a socket opened by a page that is not the dashboard's.
pub(crate) fn from_our_pages(req: &Request) -> Result<(), ApiError> {
    if origin_allowed(req, state(req).public_url.as_deref(), &state(req).also_at) {
        return Ok(());
    }
    Err(ApiError(HostrixError::Permission(
        "this page may not open the events of HOSTRIX".into(),
    )))
}

/// What the credential `held` allows now; `None` once it gives nothing
/// (a session that ended, an account disabled).
pub(crate) async fn still(state: &ApiState, held: &Held) -> Option<Access> {
    let who = state.auth.admit(&held.token, held.from).await.ok()?;
    access_of(state, &who).await.ok()
}

pub(crate) async fn send(socket: &mut WebSocket, value: &impl Serialize) -> bool {
    match serde_json::to_string(value) {
        Ok(text) => socket.send(text).await.is_ok(),
        Err(_) => true,
    }
}

/// Whether `event` is shown: it is about an application they see, or, when
/// it is about the server itself, they see all of it. A budget is for who
/// may see the bills it is about, and for nobody else.
pub(crate) fn shown(access: &Access, event: &Event) -> bool {
    if let EventKind::BudgetAlert { organization, .. } = &event.kind {
        return crate::billing::seen_whole(access, *organization);
    }
    if let EventKind::RecommendationChanged { organization, .. } = &event.kind {
        return crate::recommendations::told(access, event.app, *organization);
    }
    crate::incidents::shown(access, event.app)
}

async fn stream(
    state: &'static ApiState,
    token: Held,
    mut access: Access,
    filter: Filter,
    replay: bool,
    mut socket: WebSocket,
) {
    let (past, mut events) = if replay {
        state.events.replay_and_subscribe(filter)
    } else {
        (Vec::new(), state.events.subscribe(filter))
    };
    for event in past {
        if shown(&access, &event) && !send(&mut socket, event.as_ref()).await {
            return;
        }
    }
    let mut recheck = tokio::time::interval(state.recheck_every);
    recheck.tick().await;
    let mut missed = 0;
    loop {
        tokio::select! {
            event = events.next() => {
                let Some(event) = event else {
                    let _ = socket.close(1001, "HOSTRIX is stopping").await;
                    return;
                };
                if events.missed() > missed {
                    let count = events.missed() - missed;
                    missed = events.missed();
                    if !send(&mut socket, &serde_json::json!({ "type": "missed", "count": count })).await {
                        return;
                    }
                }
                if shown(&access, &event) && !send(&mut socket, event.as_ref()).await {
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {} // the client has nothing to say
            },
            _ = recheck.tick() => {
                // What they may see is read again too: a role taken back
                // stops showing its application.
                match still(state, &token).await.filter(|a| a.somewhere(Permission::ViewApps)) {
                    Some(now) => access = now,
                    None => {
                        let _ = socket.close(4401, "the credential no longer gives access").await;
                        return;
                    }
                }
            }
        }
    }
}

/// Adds the routes of the events.
pub fn routes(app: &mut App) {
    app.post("/v1/events/ticket", ticket)
        .doc(crate::openapi::operation("POST", "/v1/events/ticket"));
    app.get("/v1/events", events)
        .doc(crate::openapi::operation("GET", "/v1/events"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use hostrix_database::models::Role;
    use hostrix_permissions::{Barrier, Grant, Reaches, Scope};

    #[test]
    fn a_budget_is_told_to_who_sees_the_bills_alone() {
        let (acme, other) = (OrganizationId::new(), OrganizationId::new());
        let kind = EventKind::BudgetAlert {
            organization: acme,
            message: "80 %".into(),
        };
        let clock = hostrix_core::clock::SystemClock;
        let event = Event::new(&clock, None, kind);
        let on = |of| {
            let scope = Scope::Organization(of);
            let role = Role::Admin;
            Access::new(Role::Guest, vec![Grant { role, scope }])
        };
        assert!(shown(&on(acme), &event));
        assert!(!shown(&on(other), &event));
        let viewer = Access::new(Role::Admin, Vec::new());
        assert!(shown(&viewer, &event));
        let barred = viewer.less(vec![Barrier {
            permissions: vec![Permission::ViewMetrics],
            on: Reaches::Within(Scope::Organization(acme)),
            why: String::new(),
        }]);
        assert!(!shown(&barred, &event));
    }
}
