//! The notifications of the server.
//!
//! - `GET /v1/alerts`: the channels, and the last deliveries, the newest
//!   first, with why each failed if it did (admins and owners);
//! - `POST /v1/alerts/test`: sends a test to every channel, rules and
//!   cooldown aside, and answers how each went;
//! - `PUT /v1/alerts/channels/:channel`: adds a channel, or changes one added
//!   from here, once a test reached it. Audited;
//! - `DELETE /v1/alerts/channels/:channel`: removes it. Audited.
//!
//! Those of the configuration are changed there only.

use std::sync::Arc;

use async_trait::async_trait;
use hostrix_alerts::{Alerter, Delivery};
use hostrix_contracts::prelude::*;
use hostrix_permissions::Permission;
use paquets::vitesse::{App, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{body, require};
use crate::{ApiError, state};

/// A channel added from here, without its secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Added {
    /// Its name.
    pub name: String,
    /// What it is (`slack`, `email`…).
    pub kind: String,
    /// Where it leads: the host of its address, the addresses of its e-mails.
    pub to: String,
}

/// A channel to add.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewChannel {
    /// `email`, `slack`, `discord`, `ntfy`, `telegram` or `webhook`.
    pub kind: String,
    /// Its address.
    #[serde(default)]
    pub url: Option<String>,
    /// What signs the JSON of a webhook; the token of ntfy, or of the bot.
    #[serde(default)]
    pub secret: Option<Secret<String>>,
    /// The addresses of e-mails, or the id of the chat.
    #[serde(default)]
    pub to: Vec<String>,
    /// The server of the e-mails; that of the configuration without it.
    #[serde(default)]
    pub smtp: Option<NewSmtp>,
}

/// A server of e-mails, reached with TLS.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSmtp {
    /// Its name.
    pub host: String,
    /// Its port: 465 for TLS from the start, else 587, 2525 or 25.
    pub port: u16,
    /// The account.
    pub username: String,
    /// Its password.
    pub password: Secret<String>,
    /// Who the e-mails come from.
    pub from: String,
}

/// What keeps the channels added from here.
#[async_trait]
pub trait Channels: Send + Sync {
    /// Each of them.
    fn added(&self) -> Vec<Added>;
    /// Adds `name`, or changes it, once a test reached it.
    async fn add(&self, name: &str, new: NewChannel) -> HostrixResult<Added>;
    /// Removes it; `false`: it is not there.
    async fn remove(&self, name: &str) -> HostrixResult<bool>;
}

impl std::fmt::Debug for dyn Channels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Channels")
    }
}

fn keeper(req: &Request) -> Result<Arc<dyn Channels>, ApiError> {
    state(req).channels.clone().ok_or_else(|| {
        HostrixError::Unavailable("channels are not added from here on this server".into()).into()
    })
}

async fn add(req: Request) -> Result<Json<Added>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = req.param("channel").unwrap_or_default().to_owned();
    let new: NewChannel = body(&req).await?;
    let added = keeper(&req)?.add(&name, new).await?;
    let entry = hostrix_database::audit::NewEntry::new(
        hostrix_database::audit::Actor::User(who.user.id),
        "alerts.channel_add",
    )
    .target(name)
    .details(serde_json::json!({ "kind": added.kind, "to": added.to }));
    crate::record(&req, entry).await;
    Ok(Json(added))
}

async fn remove(req: Request) -> Result<Response, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let name = req.param("channel").unwrap_or_default().to_owned();
    if !keeper(&req)?.remove(&name).await? {
        return Err(HostrixError::not_found("channel", &name).into());
    }
    let entry = hostrix_database::audit::NewEntry::new(
        hostrix_database::audit::Actor::User(who.user.id),
        "alerts.channel_remove",
    )
    .target(name);
    crate::record(&req, entry).await;
    Ok(Response::new().status(204))
}

fn alerter(req: &Request) -> Result<Arc<Alerter>, ApiError> {
    state(req)
        .alerts
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("no alert channel is configured".into()).into())
}

#[derive(Serialize)]
struct Alerts {
    channels: Vec<String>,
    /// Those added from here, `null` when none can be.
    added: Option<Vec<Added>>,
    deliveries: Vec<Delivery>,
}

async fn list(req: Request) -> Result<Json<Alerts>, ApiError> {
    require(&req, Permission::ManageSettings).await?;
    let alerter = alerter(&req)?;
    Ok(Json(Alerts {
        channels: alerter.channels(),
        added: state(&req).channels.as_ref().map(|keeper| keeper.added()),
        deliveries: alerter.history(),
    }))
}

async fn test(req: Request) -> Result<Json<Vec<Delivery>>, ApiError> {
    let who = require(&req, Permission::ManageSettings).await?;
    let deliveries = alerter(&req)?.test().await;
    let failed = deliveries.iter().filter(|d| d.error.is_some()).count();
    let entry = hostrix_database::audit::NewEntry::new(
        hostrix_database::audit::Actor::User(who.user.id),
        "alerts.test",
    )
    .details(serde_json::json!({ "sent": deliveries.len(), "failed": failed }));
    crate::record(&req, entry).await;
    Ok(Json(deliveries))
}

/// Adds the routes of the alerts.
pub fn routes(app: &mut App) {
    const ONE: &str = "/v1/alerts/channels/:channel";
    app.put(ONE, add).doc(crate::openapi::operation("PUT", ONE));
    app.delete(ONE, remove)
        .doc(crate::openapi::operation("DELETE", ONE));
    app.get("/v1/alerts", list)
        .doc(crate::openapi::operation("GET", "/v1/alerts"));
    app.post("/v1/alerts/test", test)
        .doc(crate::openapi::operation("POST", "/v1/alerts/test"));
}
