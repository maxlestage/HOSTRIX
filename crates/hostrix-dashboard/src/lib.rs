//! # Hostrix hostrix-dashboard
//!
//! The dashboard of HOSTRIX: an Egui application, compiled to WebAssembly
//! and served by `hostrixd` at the root of its address (`/`), next to the
//! API (`/v1/…`) it talks to.
//!
//! - [`Dashboard`] is the whole interface, written once for egui: it is
//!   tested natively, without a browser;
//! - what it asks goes through the [`Platform`] port: in the page, the
//!   browser's `fetch`, its WebSocket and the storage of the tab (`web`,
//!   WebAssembly only); anything in the tests;
//! - answers arrive later: they are kept in an inbox and taken at the next
//!   frame, the interface never waits.
//!
//! Screens: sign-in (with the code of two-factor authentication when the
//! account has it), overview (the state of the server), applications, and
//! one application with its domains and its deployments, those running
//! followed live, step by step.
//!
//! Built by `scripts/build-dashboard.sh` into `dist/dashboard/`, which
//! `hostrixd` serves from `api.dashboard_dir`.

use std::sync::{Arc, Mutex, PoisonError};

use serde::de::DeserializeOwned;

pub mod model;
mod pages;
mod ui;
mod ui_pages;
#[cfg(target_arch = "wasm32")]
pub mod web;

pub use model::{Info, LiveDeployments};

/// The least height of what a finger touches, in points.
pub const TOUCH: f32 = 36.0;

/// The sizes of the dashboard: text of 16 points, targets of at least
/// [`TOUCH`] points high, room between them.
fn touch(style: &mut egui::Style) {
    use egui::{FontId, TextStyle};
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(13.0)),
        (TextStyle::Body, FontId::proportional(16.0)),
        (TextStyle::Button, FontId::proportional(16.0)),
        (TextStyle::Heading, FontId::proportional(22.0)),
        (TextStyle::Monospace, FontId::monospace(14.0)),
    ]
    .into();
    style.spacing.interact_size.y = TOUCH;
    style.spacing.button_padding = egui::vec2(12.0, 8.0);
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.icon_width = 20.0;
    style.spacing.scroll.bar_width = 8.0;
}

/// The color of HOSTRIX (emerald).
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(16, 185, 129);

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The HTTP status; 0 when the server was not reached.
    pub status: u16,
    /// What went wrong: the body of the answer, or why there was none.
    pub message: String,
}

impl Failure {
    /// The server was not reached.
    pub fn network(message: impl Into<String>) -> Self {
        Failure {
            status: 0,
            message: message.into(),
        }
    }
}

/// What a request answered: the body, or why it failed.
pub type Answer = Result<String, Failure>;

/// What is called with the answer.
pub type Done = Box<dyn FnOnce(Answer) + Send>;

/// A request to the API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// `GET`, `POST`…
    pub method: &'static str,
    /// The path (`/v1/apps`).
    pub path: String,
    /// The JSON sent.
    pub body: Option<String>,
    /// The session's token.
    pub token: Option<String>,
}

/// What the live stream says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Live {
    /// Connected.
    Opened,
    /// An event, in JSON.
    Message(String),
    /// Disconnected.
    Closed,
}

/// What is called with what the live stream says.
pub type OnLive = Box<dyn Fn(Live) + Send + Sync>;

/// What the dashboard needs from where it runs.
pub trait Platform: Send + Sync {
    /// Sends `call`, then calls `done` with the answer.
    fn call(&self, call: Call, done: Done);
    /// Opens the WebSocket at `path` (same origin), telling `on` what
    /// happens on it.
    fn live(&self, path: &str, on: OnLive);
    /// Keeps the session's token for the tab (`None`: forgets it).
    fn remember(&self, _token: Option<&str>) {}
    /// The token kept, if any.
    fn recall(&self) -> Option<String> {
        None
    }
    /// Keeps the token of this device, beyond the tab: it signs nobody in,
    /// it only says that the device is known.
    fn keep_device(&self, _token: &str) {}
    /// The token of this device, if it was given one.
    fn device(&self) -> Option<String> {
        None
    }
    /// The time, in seconds, for waiting before trying again.
    fn now(&self) -> f64 {
        0.0
    }
}

/// Something loaded from the API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Load<T> {
    /// Not asked yet.
    #[default]
    NotAsked,
    /// Asked, no answer yet.
    Loading,
    /// Answered.
    Loaded(T),
    /// Failed, and why.
    Failed(String),
}

/// `3 d 4 h`, `5 h 2 min`, `42 s`.
pub fn uptime(secs: i64) -> String {
    let secs = secs.max(0);
    let (days, hours, minutes) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min")
    } else {
        format!("{secs} s")
    }
}

/// The screens.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Screen {
    /// The state of the server.
    #[default]
    Overview,
    /// The applications.
    Apps,
    /// One application, by name.
    App(String),
    /// The server: what it uses, its backups, its certificates.
    Server,
    /// The users.
    Users,
}

/// The tabs of an application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppTab {
    /// Its domains and deployments.
    #[default]
    Overview,
    /// Its logs.
    Logs,
    /// What it uses.
    Metrics,
    /// Its domains and certificates.
    Domains,
    /// Its secrets.
    Secrets,
}

/// What an answer is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Key {
    Logs(String),
    Follow(String),
    AppMetrics(String),
    AppTraffic(String),
    AppUsage(String),
    HostMetrics,
    Domains(String),
    DomainChanged(String),
    Secrets(String),
    SecretChanged(String),
    Users,
    UserCreated,
}

/// The form of a new user.
#[derive(Debug, Clone, Default)]
pub struct UserForm {
    /// E-mail.
    pub email: String,
    /// Name.
    pub name: String,
    /// Role.
    pub role: String,
    /// First password.
    pub password: String,
}

/// The sign-in form.
#[derive(Debug, Clone, Default)]
pub struct SignInForm {
    /// The e-mail address.
    pub email: String,
    /// The password (kept only while typed).
    pub password: String,
    /// The code of two-factor authentication.
    pub code: String,
    /// Whether the account asked for the code.
    pub needs_code: bool,
    /// Sent, waiting for the answer.
    pub sending: bool,
    /// Why the last try failed.
    pub error: Option<String>,
}

/// How the live stream is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LiveState {
    /// Not opened.
    #[default]
    Off,
    /// Asking a ticket, or opening.
    Connecting,
    /// Connected.
    On,
    /// Closed at this time: opened again a little later.
    Closed(f64),
}

/// How long after a drop the live stream is opened again, in seconds.
pub const RECONNECT_AFTER: f64 = 3.0;

enum Message {
    Ignored,
    Data(Key, Answer),
    Info(Answer),
    SignedIn(Answer),
    Me(Answer),
    Status(Answer),
    Apps(Answer),
    App(String, Answer),
    Deployments(String, Answer),
    Ticket(Answer),
    Live(Live),
}

/// The dashboard.
pub struct Dashboard {
    platform: Arc<dyn Platform>,
    inbox: Arc<Mutex<Vec<Message>>>,
    token: Option<String>,
    /// What `/v1/info` says.
    pub info: Load<Info>,
    /// Who is signed in.
    pub me: Load<model::User>,
    /// The sign-in form.
    pub form: SignInForm,
    /// What a person is told once (a session that ended…).
    pub notice: Option<String>,
    /// The screen shown.
    pub screen: Screen,
    /// The state of the server.
    pub status: Load<model::Status>,
    /// The applications.
    pub apps: Load<Vec<model::App>>,
    /// The application shown.
    pub app: Load<model::AppDetail>,
    /// Its last deployments.
    pub deployments: Load<Vec<model::Deployment>>,
    /// The deployments followed live.
    pub live: LiveDeployments,
    /// The live stream.
    pub live_state: LiveState,
    /// The tab of the application shown.
    pub app_tab: AppTab,
    /// The lines of its log shown.
    pub logs: Load<Vec<model::LogLine>>,
    /// The text searched in them.
    pub log_query: String,
    /// Whether new lines are followed.
    pub following: bool,
    following_pending: bool,
    /// What the application uses.
    pub app_metrics: Load<model::History<model::AppSample>>,
    /// The requests the proxy counted for the application.
    pub app_traffic: Load<model::Traffic>,
    /// What the application used over the last days.
    pub app_usage: Load<model::Usage>,
    /// What the server uses.
    pub host_metrics: Load<model::History<model::HostSample>>,
    /// Its domains.
    pub domains: Load<Vec<model::Domain>>,
    /// A domain being added.
    pub new_domain: String,
    /// A secret being set: its name, its value (gone once sent).
    pub secret_form: (String, String),
    /// Its secrets.
    pub secrets: Load<Vec<model::SecretInfo>>,
    /// The users.
    pub users: Load<Vec<model::User>>,
    /// A user being created.
    pub user_form: UserForm,
    /// What the last action said (an error, or what to do next).
    pub said: Option<(bool, String)>,
}

impl std::fmt::Debug for Dashboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dashboard")
            .field("screen", &self.screen)
            .field("signed_in", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

fn parse<T: DeserializeOwned>(answer: &Answer) -> Load<T> {
    match answer {
        Ok(body) => serde_json::from_str(body).map_or_else(
            |e| Load::Failed(format!("the server answered oddly: {e}")),
            Load::Loaded,
        ),
        Err(failure) => Load::Failed(problem(failure)),
    }
}

/// The message of a problem the API answered (`{"detail": …}`), or the
/// failure as it is.
pub fn problem(failure: &Failure) -> String {
    serde_json::from_str::<serde_json::Value>(&failure.message)
        .ok()
        .and_then(|v| v.get("detail").and_then(|d| d.as_str()).map(str::to_owned))
        .unwrap_or_else(|| failure.message.clone())
}

impl Dashboard {
    /// The dashboard, on `platform`; signed in already when the tab kept a
    /// session.
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        let token = platform.recall();
        Dashboard {
            platform,
            inbox: Arc::default(),
            me: if token.is_some() {
                Load::Loading
            } else {
                Load::NotAsked
            },
            token,
            info: Load::NotAsked,
            form: SignInForm::default(),
            notice: None,
            screen: Screen::Overview,
            status: Load::NotAsked,
            apps: Load::NotAsked,
            app: Load::NotAsked,
            deployments: Load::NotAsked,
            live: LiveDeployments::new(),
            live_state: LiveState::Off,
            app_tab: AppTab::Overview,
            logs: Load::NotAsked,
            log_query: String::new(),
            following: false,
            following_pending: false,
            app_metrics: Load::NotAsked,
            app_traffic: Load::NotAsked,
            app_usage: Load::NotAsked,
            host_metrics: Load::NotAsked,
            domains: Load::NotAsked,
            new_domain: String::new(),
            secret_form: (String::new(), String::new()),
            secrets: Load::NotAsked,
            users: Load::NotAsked,
            user_form: UserForm {
                role: "developer".into(),
                ..UserForm::default()
            },
            said: None,
        }
    }

    /// Whether a session is open.
    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    fn send(
        &self,
        method: &'static str,
        path: String,
        body: Option<String>,
        wrap: impl FnOnce(Answer) -> Message + Send + 'static,
    ) {
        let inbox = Arc::clone(&self.inbox);
        self.platform.call(
            Call {
                method,
                path,
                body,
                token: self.token.clone(),
            },
            Box::new(move |answer| {
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(wrap(answer));
            }),
        );
    }

    /// Asks `/v1/info` (again).
    pub fn ask_info(&mut self) {
        self.info = Load::Loading;
        self.send("GET", "/v1/info".into(), None, Message::Info);
    }

    /// Sends the sign-in form.
    pub fn sign_in(&mut self) {
        let mut body = serde_json::json!({
            "email": self.form.email.trim(),
            "password": self.form.password,
        });
        if self.form.needs_code && !self.form.code.trim().is_empty() {
            body["code"] = serde_json::Value::String(self.form.code.trim().to_owned());
        }
        if let Some(device) = self.platform.device() {
            body["device"] = serde_json::Value::String(device);
        }
        self.form.sending = true;
        self.form.error = None;
        self.send(
            "POST",
            "/v1/auth/sign-in".into(),
            Some(body.to_string()),
            Message::SignedIn,
        );
    }

    /// Closes the session, here and on the server.
    pub fn sign_out(&mut self) {
        if self.token.is_some() {
            self.send("POST", "/v1/auth/sign-out".into(), None, |_| {
                Message::Ignored
            });
        }
        self.forget_session(None);
    }

    fn forget_session(&mut self, notice: Option<String>) {
        self.token = None;
        self.platform.remember(None);
        self.me = Load::NotAsked;
        self.status = Load::NotAsked;
        self.apps = Load::NotAsked;
        self.app = Load::NotAsked;
        self.deployments = Load::NotAsked;
        self.live.clear();
        self.live_state = LiveState::Off;
        self.screen = Screen::Overview;
        self.notice = notice;
        self.logs = Load::NotAsked;
        self.following = false;
        self.app_metrics = Load::NotAsked;
        self.app_traffic = Load::NotAsked;
        self.app_usage = Load::NotAsked;
        self.host_metrics = Load::NotAsked;
        self.domains = Load::NotAsked;
        self.secrets = Load::NotAsked;
        self.secret_form = (String::new(), String::new());
        self.users = Load::NotAsked;
        self.said = None;
    }

    /// Shows `screen`, asking what it needs.
    pub fn open(&mut self, screen: Screen) {
        match &screen {
            Screen::Overview => {
                self.status = Load::Loading;
                self.send("GET", "/v1/status".into(), None, Message::Status);
            }
            Screen::Apps => {
                self.apps = Load::Loading;
                self.send("GET", "/v1/apps".into(), None, Message::Apps);
            }
            Screen::Server => {
                self.status = Load::Loading;
                self.send("GET", "/v1/status".into(), None, Message::Status);
                self.ask(
                    Key::HostMetrics,
                    "GET",
                    "/v1/metrics?window=1h".into(),
                    None,
                );
            }
            Screen::Users => {
                self.users = Load::Loading;
                self.ask(Key::Users, "GET", "/v1/users".into(), None);
            }
            Screen::App(name) => {
                self.app_tab = AppTab::Overview;
                self.following = false;
                self.said = None;
                self.app = Load::Loading;
                self.deployments = Load::Loading;
                let shown = name.clone();
                self.send("GET", format!("/v1/apps/{name}"), None, move |a| {
                    Message::App(shown, a)
                });
                self.ask_deployments(name);
            }
        }
        self.screen = screen;
    }

    fn ask_deployments(&self, name: &str) {
        let shown = name.to_owned();
        self.send(
            "GET",
            format!("/v1/apps/{name}/deployments?limit=10"),
            None,
            move |a| Message::Deployments(shown, a),
        );
    }

    fn open_live(&mut self) {
        self.live_state = LiveState::Connecting;
        self.send("POST", "/v1/events/ticket".into(), None, Message::Ticket);
    }

    /// A failure that means the session is over.
    fn expired(&mut self, answer: &Answer) -> bool {
        if matches!(answer, Err(Failure { status: 401, .. })) && self.token.is_some() {
            self.forget_session(Some("Your session ended: sign in again.".into()));
            return true;
        }
        false
    }

    /// Takes the answers arrived since the last frame.
    pub fn receive(&mut self) {
        let messages: Vec<Message> =
            std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        for message in messages {
            self.take(message);
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Ignored => {}
            Message::Data(key, answer) => {
                if !self.expired(&answer) {
                    self.data(key, answer);
                }
            }
            Message::Info(answer) => self.info = parse(&answer),
            Message::SignedIn(answer) => self.signed_in_with(answer),
            Message::Me(answer) => {
                if !self.expired(&answer) {
                    self.me = match parse::<model::Me>(&answer) {
                        Load::Loaded(me) => Load::Loaded(me.user),
                        Load::Failed(why) => Load::Failed(why),
                        _ => Load::NotAsked,
                    };
                }
            }
            Message::Status(answer) => {
                if !self.expired(&answer) {
                    self.status = parse(&answer);
                }
            }
            Message::Apps(answer) => {
                if !self.expired(&answer) {
                    self.apps = parse(&answer);
                }
            }
            Message::App(name, answer) => {
                if !self.expired(&answer) && self.screen == Screen::App(name) {
                    self.app = parse(&answer);
                }
            }
            Message::Deployments(name, answer) => {
                if !self.expired(&answer) && self.screen == Screen::App(name) {
                    self.deployments = parse(&answer);
                }
            }
            Message::Ticket(answer) => {
                if !self.expired(&answer) {
                    self.live_with(&answer);
                }
            }
            Message::Live(Live::Opened) => self.live_state = LiveState::On,
            Message::Live(Live::Closed) => {
                self.live_state = LiveState::Closed(self.platform.now());
            }
            Message::Live(Live::Message(text)) => self.event(&text),
        }
    }

    fn signed_in_with(&mut self, answer: Answer) {
        self.form.sending = false;
        match answer {
            Ok(body) => match serde_json::from_str::<model::SignedIn>(&body) {
                Ok(signed) => {
                    self.platform.remember(Some(&signed.token));
                    if let Some(device) = &signed.device_token {
                        self.platform.keep_device(device);
                    }
                    self.token = Some(signed.token);
                    self.me = Load::Loaded(signed.user);
                    self.form = SignInForm {
                        email: self.form.email.clone(),
                        ..SignInForm::default()
                    };
                    self.notice = None;
                    self.open(Screen::Overview);
                    self.open_live();
                }
                Err(e) => self.form.error = Some(format!("the server answered oddly: {e}")),
            },
            Err(failure) => {
                let message = problem(&failure);
                if message.to_lowercase().contains("code") {
                    self.form.needs_code = true;
                }
                self.form.password.clear();
                self.form.error = Some(message);
            }
        }
    }

    fn live_with(&mut self, answer: &Answer) {
        let Load::Loaded(ticket) = parse::<model::Ticket>(answer) else {
            self.live_state = LiveState::Closed(self.platform.now());
            return;
        };
        let inbox = Arc::clone(&self.inbox);
        self.platform.live(
            &format!(
                "/v1/events?ticket={}&replay=true&kinds=deployment_queued,deployment_step,deployment_succeeded,deployment_failed",
                ticket.ticket
            ),
            Box::new(move |live| {
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Message::Live(live));
            }),
        );
    }

    fn event(&mut self, text: &str) {
        let Ok(event) = serde_json::from_str::<model::LiveEvent>(text) else {
            return;
        };
        let finished = matches!(
            event.kind.as_str(),
            "deployment_succeeded" | "deployment_failed"
        );
        if model::follow(&mut self.live, &event)
            && finished
            && let Screen::App(name) = self.screen.clone()
        {
            // The list says how it ended.
            self.ask_deployments(&name);
        }
    }

    /// What happens on its own: the first questions, the live stream
    /// opened again after a drop.
    pub fn tick(&mut self) {
        self.receive();
        if self.info == Load::NotAsked {
            self.ask_info();
        }
        if self.token.is_some() {
            if self.me == Load::Loading && self.status == Load::NotAsked {
                // A session kept by the tab: who is it, is it still valid?
                self.send("GET", "/v1/me".into(), None, Message::Me);
                self.open(Screen::Overview);
                self.open_live();
            }
            if let LiveState::Closed(at) = self.live_state
                && self.platform.now() - at >= RECONNECT_AFTER
            {
                self.open_live();
            }
        }
    }

    /// The colors of HOSTRIX on `ctx`.
    pub fn style(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.selection.bg_fill = ACCENT;
        visuals.hyperlink_color = ACCENT;
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT);
        // Dark whatever the system prefers: the colors are chosen for it.
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_visuals_of(egui::Theme::Dark, visuals);
        // Made for fingers: larger text, buttons and fields than egui's.
        ctx.all_styles_mut(touch);
    }

    /// Draws one frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.tick();
        ui::draw(self, ui);
        if self.waiting() {
            // Answers come outside of a frame.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn waiting(&self) -> bool {
        self.form.sending
            || matches!(self.info, Load::Loading)
            || matches!(self.status, Load::Loading)
            || matches!(self.apps, Load::Loading)
            || matches!(self.app, Load::Loading)
            || !matches!(self.live_state, LiveState::On | LiveState::Off)
            || self.live.values().any(|d| d.done.is_none())
    }
}

#[cfg(test)]
mod tests;
