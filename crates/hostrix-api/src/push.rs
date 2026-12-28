//! The notifications on one's own devices.
//!
//! - `GET /v1/me/push`: the key a browser needs to show them, and the
//!   devices that do;
//! - `POST /v1/me/push`: this browser shows them, from a severity on, in a
//!   language: the address and the keys it was given, and it is bound to
//!   the session that asks;
//! - `DELETE /v1/me/push/:id`: a device does not any more;
//! - `POST /v1/me/push/test`: a test to each of one's devices.
//!
//! Each person is told what they may see, as it is when it happens
//! ([`follow`]): the alerts and the deployments of their applications, the
//! budgets of who sees the bills, and what waits for the answer of who may
//! give it. A deployment that fails is told without why: that may hold a
//! line of a build, and a phone shows it to whoever stands by. Once a
//! person ends the session of a device, it is told nothing more.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::join_all;
use hostrix_alerts::push::{self, Message, Post, Sent};
use hostrix_auth::Credential;
use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::models::PushDevice;
use hostrix_events::Filter;
use hostrix_permissions::Access;
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::{access_of, body, session_principal};
use crate::{ApiError, ApiState, state};

/// The events people may be told of.
const KINDS: [&str; 6] = [
    "alert",
    "deployment_failed",
    "deployment_succeeded",
    "budget_alert",
    "repair_changed",
    "recommendation_changed",
];
/// The longest text shown, in characters.
const LONGEST: usize = 180;

/// What tells the devices.
#[derive(Debug, Clone)]
pub struct Push {
    post: Arc<dyn Post>,
    server: String,
    cooldown: Duration,
    retry_after: Duration,
    told: Arc<Mutex<HashMap<String, Timestamp>>>,
}

impl Push {
    /// Leaves messages with `post`, from the server called `server`, not
    /// twice the same within `cooldown`.
    pub fn new(post: Arc<dyn Post>, server: &str, cooldown: Duration) -> Self {
        Push {
            post,
            server: server.to_owned(),
            cooldown,
            retry_after: Duration::from_secs(5),
            told: Arc::default(),
        }
    }

    /// The same, trying again after `after` (tests).
    pub fn retrying_after(mut self, after: Duration) -> Self {
        self.retry_after = after;
        self
    }

    /// Whether `what` was not told within the cooldown; it is, from now on.
    fn anew(&self, what: String, now: Timestamp) -> bool {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let recent = |at: &Timestamp| {
            (now - *at)
                .to_std()
                .is_ok_and(|since| since < self.cooldown)
        };
        told.retain(|_, at| recent(at));
        if told.contains_key(&what) {
            return false;
        }
        told.insert(what, now);
        true
    }

    /// Leaves `message` for `device`, three times at most; why it was not,
    /// if it was not.
    async fn tell(
        &self,
        state: &ApiState,
        device: &PushDevice,
        message: &Message,
    ) -> Option<String> {
        let to = push::Device {
            endpoint: device.endpoint.clone(),
            public_key: device.public_key.clone(),
            auth: device.auth.clone(),
        };
        let mut trouble = None;
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(self.retry_after * attempt).await;
            }
            match self.post.send(&to, message).await {
                Ok(Sent::Taken) => {
                    trouble = None;
                    break;
                }
                Ok(Sent::Gone) => {
                    // Turned off in the browser, or the browser is gone.
                    if let Err(error) = state.stores.push().forget(device.id).await {
                        tracing::warn!(%error, "a device that is gone was not forgotten");
                    }
                    return Some("this device does not show notifications any more".into());
                }
                Err(error) => trouble = Some(error.to_string()),
            }
        }
        if let Some(trouble) = &trouble {
            tracing::warn!(device = device.id, %trouble, "a notification was not delivered");
        }
        // One write for each message would be many: when it changes only.
        let known = device.trouble == trouble
            && device
                .sent_at
                .is_some_and(|at| state.stores.now() - at < chrono::Duration::hours(1));
        if !known && let Err(error) = state.stores.push().sent(device.id, trouble.clone()).await {
            tracing::warn!(%error, "how a notification went was not written down");
        }
        trouble
    }
}

/// `en`, `fr` or `es`: what a device reads.
fn pick<'a>(lang: &str, en: &'a str, fr: &'a str, es: &'a str) -> &'a str {
    match lang {
        "fr" => fr,
        "es" => es,
        _ => en,
    }
}

fn severity(name: &str) -> Severity {
    match name {
        "info" => Severity::Info,
        "critical" => Severity::Critical,
        _ => Severity::Warning,
    }
}

/// `text`, on one line, not longer than a phone shows.
fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LONGEST {
        return line;
    }
    let kept: String = line.chars().take(LONGEST - 1).collect();
    format!("{}…", kept.trim_end())
}

/// How serious `event` is for a person; `None`: nobody is told.
fn worth(event: &Event) -> Option<Severity> {
    match &event.kind {
        EventKind::Alert { severity, .. } => Some(*severity),
        EventKind::DeploymentFailed { .. } | EventKind::BudgetAlert { .. } => {
            Some(Severity::Warning)
        }
        EventKind::DeploymentSucceeded { .. } => Some(Severity::Info),
        EventKind::RepairChanged { state, .. } if state == "asked" => Some(Severity::Warning),
        EventKind::RecommendationChanged { state, .. } if state == "open" => Some(Severity::Info),
        _ => None,
    }
}

/// What `event` says in `lang`: of the application `app`, or of `server`.
fn written(event: &Event, app: Option<&str>, server: &str, lang: &str) -> Option<Message> {
    let severity = worth(event)?;
    let of_app = app.map(|app| format!("app/{app}"));
    let (body, open) = match &event.kind {
        EventKind::Alert { message, .. } => {
            (short(message), of_app.unwrap_or_else(|| "alerts".into()))
        }
        EventKind::BudgetAlert { message, .. } => (short(message), "bills".into()),
        EventKind::DeploymentFailed { .. } => (
            pick(
                lang,
                "The deployment failed. The release before keeps running.",
                "Le déploiement a échoué. La version précédente reste en ligne.",
                "El despliegue ha fallado. La versión anterior sigue en línea.",
            )
            .to_owned(),
            of_app?,
        ),
        EventKind::DeploymentSucceeded { .. } => (
            pick(
                lang,
                "The new release is live.",
                "La nouvelle version est en ligne.",
                "La nueva versión está en línea.",
            )
            .to_owned(),
            of_app?,
        ),
        EventKind::RepairChanged { .. } => (
            pick(
                lang,
                "HOSTRIX offers a repair and waits for your answer.",
                "HOSTRIX propose une réparation et attend votre réponse.",
                "HOSTRIX propone una reparación y espera su respuesta.",
            )
            .to_owned(),
            "approvals".into(),
        ),
        EventKind::RecommendationChanged { .. } => (
            pick(
                lang,
                "HOSTRIX recommends something. Nothing changes until you agree.",
                "HOSTRIX a une recommandation. Rien ne change sans votre accord.",
                "HOSTRIX tiene una recomendación. Nada cambia sin su acuerdo.",
            )
            .to_owned(),
            "approvals".into(),
        ),
        _ => return None,
    };
    let title = app.unwrap_or(server);
    let title = match severity {
        Severity::Critical => format!("⚠ {title}"),
        _ => title.to_owned(),
    };
    Some(Message {
        title,
        tag: format!("{} {}", event.kind.name(), app.unwrap_or_default()),
        body,
        open,
        severity,
    })
}

/// Whether who has `access` is told of `event`.
async fn concerns(state: &ApiState, access: &Access, event: &Event) -> bool {
    if !crate::events::shown(access, event) {
        return false;
    }
    match &event.kind {
        // A question, for who may answer it.
        EventKind::RepairChanged { repair, .. } => {
            match state.stores.repairs().get(*repair).await {
                Ok(repair) => crate::repairs::answerable(access, &repair),
                Err(_) => false,
            }
        }
        EventKind::RecommendationChanged { recommendation, .. } => {
            let one = state.stores.recommendations().get(*recommendation).await;
            one.is_ok_and(|one| crate::recommendations::answerable(access, &one))
        }
        _ => true,
    }
}

/// Tells `event` to the devices of those it concerns; how many took it.
pub async fn tell(state: &ApiState, push: &Push, event: &Event) -> HostrixResult<usize> {
    let Some(serious) = worth(event) else {
        return Ok(0);
    };
    let mut devices = state.stores.push().all().await?;
    devices.retain(|device| serious >= severity(&device.level));
    if devices.is_empty() {
        return Ok(0);
    }
    let app = match event.app {
        // Deleted since: there is nothing to look at.
        Some(app) => match state.stores.apps().get(app).await {
            Ok(app) => Some(app.name),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        },
        None => None,
    };
    let Some(said) = written(event, app.as_deref(), &push.server, "en") else {
        return Ok(0);
    };
    // Two deployments that fail are two things; the same alert is one.
    let which = match &event.kind {
        EventKind::DeploymentFailed { deployment, .. }
        | EventKind::DeploymentSucceeded { deployment, .. } => deployment.to_string(),
        EventKind::RepairChanged { repair, .. } => repair.to_string(),
        _ => said.body,
    };
    if !push.anew(
        format!("{serious:?} {} {which}", said.tag),
        state.stores.now(),
    ) {
        return Ok(0);
    }
    let mut told = Vec::new();
    let mut person: Option<(UserId, bool)> = None;
    for device in &devices {
        // Those of one person follow each other.
        let concerned = match person {
            Some((user, concerned)) if user == device.user => concerned,
            _ => {
                let concerned = match state.auth.away(device.user, device.session).await {
                    Ok(who) => match access_of(state, &who).await {
                        Ok(access) => concerns(state, &access, event).await,
                        Err(_) => false,
                    },
                    // Disabled, or kept out by a rule of access.
                    Err(_) => false,
                };
                person = Some((device.user, concerned));
                concerned
            }
        };
        if concerned
            && let Some(message) = written(event, app.as_deref(), &push.server, &device.lang)
        {
            told.push((device, message));
        }
    }
    let sent = told
        .iter()
        .map(|(device, message)| push.tell(state, device, message));
    let troubles = join_all(sent).await;
    Ok(troubles.iter().filter(|trouble| trouble.is_none()).count())
}

/// Tells people on their devices what happens, until `stop` turns true.
pub fn follow(
    state: ApiState,
    push: Push,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let filter = KINDS.iter().fold(Filter::all(), |f, kind| f.kind(kind));
    let mut events = state.events.every(filter);
    tokio::spawn(async move {
        let state = Arc::new(state);
        loop {
            let event = tokio::select! {
                event = events.next() => event,
                _ = stop.wait_for(|s| *s) => None,
            };
            let Some(event) = event else { break };
            // Not in the way of the next events.
            let (state, push) = (Arc::clone(&state), push.clone());
            tokio::spawn(async move {
                if let Err(error) = tell(&state, &push, &event).await {
                    tracing::warn!(%error, "nobody was told on their devices");
                }
            });
        }
    })
}

fn push(req: &Request) -> Result<&Push, ApiError> {
    state(req).push.as_ref().ok_or_else(|| {
        ApiError(HostrixError::Unavailable(
            "notifications on devices need the dashboard at an https:// address of its own \
             (api.public_url), and alerts.push on"
                .into(),
        ))
    })
}

#[derive(Debug, Serialize)]
struct DeviceView {
    id: i64,
    /// Whether it was turned on in this session.
    current: bool,
    name: String,
    lang: String,
    level: String,
    created_at: Timestamp,
    sent_at: Option<Timestamp>,
    trouble: Option<String>,
}

fn view(device: PushDevice, here: Option<SessionId>) -> DeviceView {
    DeviceView {
        id: device.id,
        current: Some(device.session) == here,
        name: device.name,
        lang: device.lang,
        level: device.level,
        created_at: device.created_at,
        sent_at: device.sent_at,
        trouble: device.trouble,
    }
}

/// Who asks, and the session they ask from.
async fn signed(req: &Request) -> Result<(UserId, SessionId), ApiError> {
    let who = session_principal(req).await?;
    match who.via {
        Credential::Session(session) => Ok((who.user.id, session)),
        Credential::Token(_) => {
            Err(HostrixError::Permission("not with an API token".into()).into())
        }
    }
}

#[derive(Debug, Serialize)]
struct PushView {
    /// What a browser is given to show them; none: this server sends none.
    key: Option<String>,
    devices: Vec<DeviceView>,
}

async fn list(req: Request) -> Result<Json<PushView>, ApiError> {
    let (user, session) = signed(&req).await?;
    let state = state(&req);
    let devices = state.stores.push().of_user(user).await?;
    Ok(Json(PushView {
        key: state.push.as_ref().map(|push| push.post.key()),
        devices: devices
            .into_iter()
            .map(|device| view(device, Some(session)))
            .collect(),
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnOn {
    endpoint: String,
    p256dh: String,
    auth: String,
    level: Option<String>,
    lang: Option<String>,
}

async fn turn_on(req: Request) -> Result<Response, ApiError> {
    let (user, session) = signed(&req).await?;
    let push = push(&req)?;
    let state = state(&req);
    let input: TurnOn = body(&req).await?;
    let level = input.level.unwrap_or_else(|| "warning".into());
    if !["info", "warning", "critical"].contains(&level.as_str()) {
        return Err(HostrixError::invalid("`level` is info, warning or critical").into());
    }
    let lang = input.lang.unwrap_or_else(|| "en".into());
    if !["en", "fr", "es"].contains(&lang.as_str()) {
        return Err(HostrixError::invalid("`lang` is en, fr or es").into());
    }
    push.post.check(&input.endpoint)?;
    let device = push::Device {
        endpoint: input.endpoint,
        public_key: input.p256dh,
        auth: input.auth,
    };
    push::check_keys(&device)?;
    let kept = state
        .stores
        .push()
        .put(PushDevice {
            id: 0,
            user,
            session,
            endpoint_hash: hostrix_auth::token_hash(&device.endpoint),
            endpoint: device.endpoint,
            public_key: device.public_key,
            auth: device.auth,
            name: hostrix_auth::device::name(req.header("user-agent")),
            lang,
            level,
            created_at: state.stores.now(),
            sent_at: None,
            trouble: None,
        })
        .await?;
    let entry = NewEntry::new(Actor::User(user), "user.push_on")
        .target(kept.id.to_string())
        .details(serde_json::json!({ "device": kept.name, "level": kept.level }));
    crate::record(&req, entry).await;
    Ok((201, Json(view(kept, Some(session)))).into_response())
}

async fn turn_off(req: Request) -> Result<Response, ApiError> {
    let (user, _) = signed(&req).await?;
    let state = state(&req);
    let given = req.param("id").unwrap_or_default().to_owned();
    // Another's is not said to exist.
    let device = state
        .stores
        .push()
        .of_user(user)
        .await?
        .into_iter()
        .find(|device| device.id.to_string() == given)
        .ok_or_else(|| HostrixError::not_found("device", given))?;
    state.stores.push().forget(device.id).await?;
    let entry = NewEntry::new(Actor::User(user), "user.push_off")
        .target(device.id.to_string())
        .details(serde_json::json!({ "device": device.name }));
    crate::record(&req, entry).await;
    Ok(Response::new().status(204))
}

#[derive(Debug, Serialize)]
struct Tested {
    id: i64,
    name: String,
    /// Why it did not go, if it did not.
    error: Option<String>,
}

async fn test(req: Request) -> Result<Json<Vec<Tested>>, ApiError> {
    let (user, _) = signed(&req).await?;
    let push = push(&req)?;
    let state = state(&req);
    let devices = state.stores.push().of_user(user).await?;
    let sent = devices.iter().map(|device| async {
        let body = pick(
            &device.lang,
            "The notifications of HOSTRIX reach this device.",
            "Les notifications de HOSTRIX arrivent sur cet appareil.",
            "Las notificaciones de HOSTRIX llegan a este dispositivo.",
        );
        let message = Message {
            title: push.server.clone(),
            body: body.to_owned(),
            tag: "test".into(),
            open: "me".into(),
            severity: Severity::Warning,
        };
        Tested {
            id: device.id,
            name: device.name.clone(),
            error: push.tell(state, device, &message).await,
        }
    });
    Ok(Json(join_all(sent).await))
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    app.get("/v1/me/push", list)
        .doc(crate::openapi::operation("GET", "/v1/me/push"));
    app.post("/v1/me/push", turn_on)
        .doc(crate::openapi::operation("POST", "/v1/me/push"));
    app.post("/v1/me/push/test", test)
        .doc(crate::openapi::operation("POST", "/v1/me/push/test"));
    app.delete("/v1/me/push/:id", turn_off)
        .doc(crate::openapi::operation("DELETE", "/v1/me/push/:id"));
}
