//! # Hostrix hostrix-alerts
//!
//! What happens on the server, told to the people who care, where they
//! look:
//!
//! - **what is told**: the alerts of the platform (the monitor, the
//!   supervisor, the backups, the certificates, the quotas…), the
//!   deployments that fail, and, when a rule asks for `info`, those that
//!   succeed ([`Notification::from_event`]);
//! - **where** ([`Channel`]): by e-mail through an SMTP server
//!   ([`EmailChannel`]), to a webhook ([`WebhookChannel`]) as JSON signed
//!   with HMAC-SHA256, or as a Slack or Discord message; and on the
//!   devices of people, to each what they may see ([`push`]);
//! - **rules** ([`Rule`]): from which severity, for which applications,
//!   to which channels; with no rule, every warning and critical goes to
//!   every channel;
//! - **not twice**: the same notification is not sent again within the
//!   cooldown; a channel that fails is tried three times, and every
//!   delivery is kept in the history ([`Alerter::history`]).

pub mod push;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit as _, Mac as _};
use hostrix_contracts::events::{Event, EventKind, Severity};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_core::secret::Secret;
use hostrix_database::stores::Stores;
use hostrix_events::{EventBus, Filter};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// How many deliveries the history keeps.
pub const HISTORY: usize = 200;

/// The kinds of event [`Notification::from_event`] has something to tell of.
const TOLD: [&str; 5] = [
    "alert",
    "budget_alert",
    "deployment_failed",
    "deployment_succeeded",
    "recommendation_changed",
];

/// Something to tell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// When it happened.
    pub at: DateTime<Utc>,
    /// How serious.
    pub severity: Severity,
    /// A short title.
    pub title: String,
    /// What happened.
    pub message: String,
    /// The application, if any.
    pub app: Option<AppId>,
    /// Its name.
    pub app_name: Option<String>,
    /// The server it comes from.
    pub server: String,
}

impl Notification {
    /// What `event` has to tell, if anything.
    pub fn from_event(event: &Event, server: &str) -> Option<Self> {
        let (severity, title, message) = match &event.kind {
            EventKind::Alert { severity, message } => {
                (*severity, "Alert".to_owned(), message.clone())
            }
            EventKind::BudgetAlert { message, .. } => {
                (Severity::Warning, "Budget".to_owned(), message.clone())
            }
            EventKind::RecommendationChanged { what, state, .. } if state == "open" => (
                Severity::Info,
                "Recommendation".to_owned(),
                format!("{what}: something is recommended; nothing changes until it is approved"),
            ),
            EventKind::DeploymentFailed { error, .. } => (
                Severity::Warning,
                "Deployment failed".to_owned(),
                format!("the deployment failed: {error}; the release before keeps running"),
            ),
            EventKind::DeploymentSucceeded { .. } => (
                Severity::Info,
                "Deployed".to_owned(),
                "a new release is live".to_owned(),
            ),
            _ => return None,
        };
        Some(Notification {
            at: event.at,
            severity,
            title,
            message,
            app: event.app,
            app_name: None,
            server: server.to_owned(),
        })
    }

    /// One line: `[critical] shop: …`.
    pub fn line(&self) -> String {
        let level = match self.severity {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Critical => "critical",
        };
        match &self.app_name {
            Some(app) => format!("[{level}] {app}: {}", self.message),
            None => format!("[{level}] {}", self.message),
        }
    }

    fn key(&self) -> String {
        format!(
            "{:?}|{:?}|{:?}|{}|{}",
            self.severity, self.app, self.app_name, self.title, self.message
        )
    }
}

/// Where notifications go.
#[async_trait]
pub trait Channel: Send + Sync + std::fmt::Debug {
    /// Its name, as rules call it.
    fn name(&self) -> &str;
    /// Sends `notification`.
    async fn send(&self, notification: &Notification) -> HostrixResult<()>;
}

/// The body a webhook receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookFormat {
    /// The notification as JSON, signed in `X-Hostrix-Signature` when the
    /// webhook has a secret.
    Json,
    /// An incoming webhook of Slack (`{"text": …}`).
    Slack,
    /// A webhook of Discord (`{"content": …}`).
    Discord,
    /// A topic of ntfy, read by its application on a phone: the text alone.
    /// The secret of the webhook is its access token.
    Ntfy,
    /// A chat of Telegram: the address is that of `sendMessage`, with the
    /// token of the bot in it, and the secret is the id of the chat.
    Telegram,
}

/// A webhook.
#[derive(Clone)]
pub struct WebhookChannel {
    name: String,
    url: String,
    format: WebhookFormat,
    secret: Option<Secret<String>>,
    client: reqwest::Client,
}

impl std::fmt::Debug for WebhookChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookChannel")
            .field("name", &self.name)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

/// The signature of `body` with `secret`: `sha256=<hex>`.
pub fn signature(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC takes keys of any length"));
    mac.update(body);
    let digest: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256={digest}")
}

impl WebhookChannel {
    /// The same, through `client`: which addresses it may reach is its own.
    #[must_use]
    pub fn through(mut self, client: reqwest::Client) -> Self {
        self.client = client;
        self
    }

    /// A webhook named `name` at `url`.
    pub fn new(
        name: &str,
        url: &str,
        format: WebhookFormat,
        secret: Option<Secret<String>>,
    ) -> HostrixResult<Self> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(HostrixError::Config(format!(
                "the webhook {name}: `{url}` is not an http(s) address"
            )));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(WebhookChannel {
            name: name.to_owned(),
            url: url.to_owned(),
            format,
            secret,
            client,
        })
    }
}

#[async_trait]
impl Channel for WebhookChannel {
    fn name(&self) -> &str {
        &self.name
    }

    async fn send(&self, notification: &Notification) -> HostrixResult<()> {
        let text = format!("{} ({})", notification.line(), notification.server);
        let body = match self.format {
            WebhookFormat::Json => serde_json::to_vec(notification),
            WebhookFormat::Slack => serde_json::to_vec(&serde_json::json!({ "text": text })),
            WebhookFormat::Discord => serde_json::to_vec(&serde_json::json!({ "content": text })),
            WebhookFormat::Ntfy => Ok(text.into_bytes()),
            WebhookFormat::Telegram => serde_json::to_vec(&serde_json::json!({
                "chat_id": self.secret.as_ref().map(Secret::expose),
                "text": text,
            })),
        }
        .map_err(|e| HostrixError::other(e.to_string()))?;
        let mut request = self
            .client
            .post(&self.url)
            .header("user-agent", "hostrix-alerts");
        if self.format == WebhookFormat::Ntfy {
            let critical = notification.severity == Severity::Critical;
            request = request
                .header("title", "HOSTRIX")
                // The loudest, or as usual.
                .header("priority", if critical { "5" } else { "3" });
        } else {
            request = request.header("content-type", "application/json");
        }
        match (&self.secret, self.format) {
            (Some(token), WebhookFormat::Ntfy) => request = request.bearer_auth(token.expose()),
            (Some(secret), WebhookFormat::Json) => {
                request = request.header("x-hostrix-signature", signature(secret.expose(), &body));
            }
            _ => {}
        }
        let response =
            // Without its address: whoever has it can write there.
            request.body(body).send().await.map_err(|e| {
                let why = root_cause(&e.without_url());
                HostrixError::Unavailable(format!(
                    "the webhook {} could not be reached: {why}",
                    self.name
                ))
            })?;
        if !response.status().is_success() {
            return Err(HostrixError::Unavailable(format!(
                "the webhook {} answered {}",
                self.name,
                response.status()
            )));
        }
        Ok(())
    }
}

/// What made `error` happen in the end: a name nobody has, a certificate.
/// What is above only says that sending failed.
fn root_cause(error: &dyn std::error::Error) -> String {
    let mut deepest = error;
    while let Some(source) = deepest.source() {
        deepest = source;
    }
    deepest.to_string()
}

/// How the SMTP server is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmtpSecurity {
    /// TLS from the start (port 465).
    Tls,
    /// Plain, then STARTTLS, required (port 587).
    Starttls,
    /// No encryption: a relay on the server itself only.
    None,
}

/// An SMTP server.
#[derive(Debug, Clone)]
pub struct Smtp {
    /// Its host.
    pub host: String,
    /// Its port.
    pub port: u16,
    /// How it is reached.
    pub security: SmtpSecurity,
    /// The account, with its password.
    pub login: Option<(String, Secret<String>)>,
    /// Who the e-mails come from.
    pub from: String,
}

type Mailer = lettre::AsyncSmtpTransport<lettre::Tokio1Executor>;

/// E-mails through an SMTP server.
#[derive(Clone)]
pub struct EmailChannel {
    name: String,
    mailer: Mailer,
    from: lettre::message::Mailbox,
    to: Vec<lettre::message::Mailbox>,
}

impl std::fmt::Debug for EmailChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailChannel")
            .field("name", &self.name)
            .field("to", &self.to.len())
            .finish_non_exhaustive()
    }
}

impl EmailChannel {
    /// E-mails named `name`, through `smtp`, to `to`.
    pub fn new(name: &str, smtp: &Smtp, to: &[String]) -> HostrixResult<Self> {
        let bad = |what: &str, e: &dyn std::fmt::Display| {
            HostrixError::Config(format!("the e-mails {name}: {what}: {e}"))
        };
        let from = smtp.from.parse().map_err(|e| bad("from", &e))?;
        let to = to
            .iter()
            .map(|t| t.parse().map_err(|e| bad("to", &e)))
            .collect::<HostrixResult<Vec<_>>>()?;
        if to.is_empty() {
            return Err(HostrixError::Config(format!(
                "the e-mails {name}: nobody to send to"
            )));
        }
        let builder = match smtp.security {
            SmtpSecurity::Tls => Mailer::relay(&smtp.host).map_err(|e| bad("host", &e))?,
            SmtpSecurity::Starttls => {
                Mailer::starttls_relay(&smtp.host).map_err(|e| bad("host", &e))?
            }
            SmtpSecurity::None => Mailer::builder_dangerous(&smtp.host),
        };
        let mut builder = builder
            .port(smtp.port)
            .timeout(Some(Duration::from_secs(20)));
        if let Some((user, password)) = &smtp.login {
            builder =
                builder.credentials(lettre::transport::smtp::authentication::Credentials::new(
                    user.clone(),
                    password.expose().clone(),
                ));
        }
        Ok(EmailChannel {
            name: name.to_owned(),
            mailer: builder.build(),
            from,
            to,
        })
    }
}

#[async_trait]
impl Channel for EmailChannel {
    fn name(&self) -> &str {
        &self.name
    }

    async fn send(&self, notification: &Notification) -> HostrixResult<()> {
        use lettre::AsyncTransport as _;
        let mut message = lettre::Message::builder()
            .from(self.from.clone())
            .subject(format!(
                "HOSTRIX {}: {}",
                notification.server,
                notification.line()
            ));
        for to in &self.to {
            message = message.to(to.clone());
        }
        let body = format!(
            "{}\n\n{}\nServer: {}\nWhen: {}\n",
            notification.title,
            notification.line(),
            notification.server,
            notification.at.format("%Y-%m-%d %H:%M:%S UTC")
        );
        let email = message
            .body(body)
            .map_err(|e| HostrixError::other(format!("the e-mail: {e}")))?;
        self.mailer
            .send(email)
            .await
            .map_err(|e| HostrixError::Unavailable(format!("the e-mails {}: {e}", self.name)))?;
        Ok(())
    }
}

/// Who is told what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// From this severity.
    pub min_severity: Severity,
    /// For these applications (by name); none: all, and what concerns no
    /// application.
    #[serde(default)]
    pub apps: Vec<String>,
    /// To these channels; none: all.
    #[serde(default)]
    pub channels: Vec<String>,
}

impl Rule {
    fn takes(&self, n: &Notification) -> bool {
        n.severity >= self.min_severity
            && (self.apps.is_empty() || n.app_name.as_ref().is_some_and(|a| self.apps.contains(a)))
    }
}

/// A delivery, as kept in the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    /// When it was sent.
    pub at: DateTime<Utc>,
    /// The channel.
    pub channel: String,
    /// What was sent.
    pub notification: Notification,
    /// Why it failed, after three tries.
    pub error: Option<String>,
}

/// Tells what happens.
pub struct Alerter {
    server: String,
    channels: Vec<Arc<dyn Channel>>,
    /// Those added from the dashboard, while it runs.
    added: RwLock<Vec<Arc<dyn Channel>>>,
    rules: Vec<Rule>,
    cooldown: Duration,
    stores: Option<Stores>,
    sent: Mutex<HashMap<String, Instant>>,
    history: Mutex<VecDeque<Delivery>>,
    retry_after: Duration,
}

impl std::fmt::Debug for Alerter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Alerter")
            .field("channels", &self.channels)
            .field("rules", &self.rules)
            .finish_non_exhaustive()
    }
}

impl Alerter {
    /// Tells through `channels`, by `rules` (none: warnings and critical to
    /// all), as the server `server`, not twice within `cooldown`.
    pub fn new(
        server: &str,
        channels: Vec<Arc<dyn Channel>>,
        rules: Vec<Rule>,
        cooldown: Duration,
    ) -> HostrixResult<Self> {
        for rule in &rules {
            for name in &rule.channels {
                if !channels.iter().any(|c| c.name() == name) {
                    return Err(HostrixError::Config(format!(
                        "an alert rule names the channel `{name}`, which does not exist"
                    )));
                }
            }
        }
        Ok(Alerter {
            server: server.to_owned(),
            channels,
            added: RwLock::default(),
            rules,
            cooldown,
            stores: None,
            sent: Mutex::default(),
            history: Mutex::default(),
            retry_after: Duration::from_secs(5),
        })
    }

    /// The same, naming the applications from `stores`.
    pub fn with_stores(mut self, stores: Stores) -> Self {
        self.stores = Some(stores);
        self
    }

    /// The same, trying again after `after` (tests).
    pub fn retrying_after(mut self, after: Duration) -> Self {
        self.retry_after = after;
        self
    }

    /// Every channel: those it was made with, then those added.
    fn all(&self) -> Vec<Arc<dyn Channel>> {
        let added = self.added.read().unwrap_or_else(PoisonError::into_inner);
        self.channels.iter().chain(added.iter()).cloned().collect()
    }

    /// Tells through `channels` too, in place of those added before.
    pub fn add(&self, channels: Vec<Arc<dyn Channel>>) {
        *self.added.write().unwrap_or_else(PoisonError::into_inner) = channels;
    }

    /// Whether `channel` takes a test, before it is added. Once: a person
    /// waits for the answer.
    pub async fn try_on(&self, channel: &dyn Channel) -> HostrixResult<()> {
        channel.send(&self.trial()).await
    }

    /// The channels `notification` goes to, by the rules.
    fn channels_for(&self, n: &Notification) -> Vec<Arc<dyn Channel>> {
        let all = self.all();
        let names: Option<Vec<&str>> = if self.rules.is_empty() {
            (n.severity >= Severity::Warning).then(|| all.iter().map(|c| c.name()).collect())
        } else {
            let matching: Vec<&Rule> = self.rules.iter().filter(|r| r.takes(n)).collect();
            (!matching.is_empty()).then(|| {
                matching
                    .iter()
                    .flat_map(|r| {
                        if r.channels.is_empty() {
                            all.iter().map(|c| c.name()).collect::<Vec<_>>()
                        } else {
                            r.channels.iter().map(String::as_str).collect()
                        }
                    })
                    .collect()
            })
        };
        let Some(names) = names else {
            return Vec::new();
        };
        all.iter()
            .filter(|c| names.contains(&c.name()))
            .cloned()
            .collect()
    }

    async fn deliver(&self, channel: &dyn Channel, n: &Notification) -> Delivery {
        let mut error = None;
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(self.retry_after * attempt).await;
            }
            match channel.send(n).await {
                Ok(()) => {
                    error = None;
                    break;
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        if let Some(error) = &error {
            tracing::warn!(channel = channel.name(), %error, "notification not delivered");
        }
        let delivery = Delivery {
            at: Utc::now(),
            channel: channel.name().to_owned(),
            notification: n.clone(),
            error,
        };
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(delivery.clone());
        delivery
    }

    /// Tells `notification` where the rules say, unless it was told within
    /// the cooldown.
    pub async fn notify(&self, mut notification: Notification) -> Vec<Delivery> {
        if notification.app_name.is_none()
            && let (Some(app), Some(stores)) = (notification.app, &self.stores)
        {
            notification.app_name = stores.apps().get(app).await.ok().map(|a| a.name);
        }
        let channels = self.channels_for(&notification);
        if channels.is_empty() {
            return Vec::new();
        }
        {
            let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
            let key = notification.key();
            if sent
                .get(&key)
                .is_some_and(|at| at.elapsed() < self.cooldown)
            {
                return Vec::new();
            }
            sent.insert(key, Instant::now());
            sent.retain(|_, at| at.elapsed() < self.cooldown);
        }
        self.deliver_all(&channels, &notification).await
    }

    /// What a test says.
    fn trial(&self) -> Notification {
        Notification {
            at: Utc::now(),
            severity: Severity::Info,
            title: "Test".into(),
            message: "the alerts of HOSTRIX reach this channel".into(),
            app: None,
            app_name: None,
            server: self.server.clone(),
        }
    }

    /// Sends a test to every channel, rules and cooldown aside.
    pub async fn test(&self) -> Vec<Delivery> {
        self.deliver_all(&self.all(), &self.trial()).await
    }

    /// Every channel at once, their answers in their order: one that does
    /// not answer holds no other back.
    async fn deliver_all(
        &self,
        channels: &[Arc<dyn Channel>],
        notification: &Notification,
    ) -> Vec<Delivery> {
        futures_util::future::join_all(
            channels
                .iter()
                .map(|channel| self.deliver(channel.as_ref(), notification)),
        )
        .await
    }

    /// The last deliveries, the newest first.
    pub fn history(&self) -> Vec<Delivery> {
        self.history
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .cloned()
            .collect()
    }

    /// The channels.
    pub fn channels(&self) -> Vec<String> {
        self.all().iter().map(|c| c.name().to_owned()).collect()
    }

    /// Tells what `bus` carries until `stop` turns true.
    pub fn follow(
        self: Arc<Self>,
        bus: &Arc<EventBus>,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let told = TOLD
            .iter()
            .fold(Filter::all(), |filter, kind| filter.kind(kind));
        let mut events = bus.every(told);
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    event = events.next() => event,
                    _ = stop.wait_for(|s| *s) => None,
                };
                let Some(event) = event else { break };
                if let Some(notification) = Notification::from_event(&event, &self.server) {
                    // Not in the way of the next events.
                    let this = Arc::clone(&self);
                    tokio::spawn(async move {
                        this.notify(notification).await;
                    });
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
