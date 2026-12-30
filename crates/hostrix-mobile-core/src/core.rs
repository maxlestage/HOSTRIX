//! What a person can do, and what comes of it.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_sdk::models::{IncidentQuery, LogLine, LogQuery};
use hostrix_sdk::{Client, Error};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::device::Device;
use crate::state::{Link, Loaded, Notice, Opened, Server, SignIn, State};

/// How long the token of a device lasts, in days, when nobody uses it.
pub const TOKEN_DAYS: u32 = 90;
/// A token with fewer days than this left is replaced.
const RENEW_BEFORE_DAYS: i64 = 30;
/// How many lines of logs are kept for the screen.
const LINES: usize = 1000;
/// How many deployments and releases are listed.
const LISTED: u32 = 20;

/// Who signs in, and where.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    /// The address of the server.
    pub url: String,
    /// The account.
    pub email: String,
    /// Its password: sent once, never kept.
    pub password: String,
    /// The code of the authenticator app, once it was asked for.
    #[serde(default)]
    pub code: Option<String>,
    /// The name to show the server under; its host when not said.
    #[serde(default)]
    pub name: Option<String>,
    /// Accepts a server without TLS, on a private network.
    #[serde(default)]
    pub insecure: bool,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("url", &self.url)
            .field("email", &self.email)
            .field("password", &"***")
            .field("code", &self.code.as_ref().map(|_| "***"))
            .field("name", &self.name)
            .field("insecure", &self.insecure)
            .finish()
    }
}

/// What a person can do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    /// Signs in to a server, and shows it.
    SignIn(Credentials),
    /// Signs out of the server shown: its token is revoked.
    SignOut,
    /// Shows another server already known.
    Use {
        /// Its id.
        server: String,
    },
    /// Asks the server again: when the client comes to the screen, when the
    /// person pulls the page, after [`State::refresh_in`].
    Refresh,
    /// Opens an application.
    Open {
        /// Its id or its name.
        app: String,
    },
    /// Closes it.
    Close,
    /// Deploys an environment of the application on the screen.
    Deploy {
        /// `production`, `staging`…
        environment: String,
        /// The commit; the head of its branch when not said.
        #[serde(default)]
        commit: Option<String>,
    },
    /// Starts the instances of the application on the screen again.
    Restart,
    /// Takes the application on the screen back to a release.
    Rollback {
        /// The version; the one before when not said.
        #[serde(default)]
        version: Option<u32>,
    },
    /// The notice was read.
    Dismiss,
}

/// What is written in the settings of the device.
#[derive(Default, Serialize, Deserialize)]
struct Settings {
    current: Option<String>,
    servers: Vec<Server>,
}

/// The core of a client.
pub struct Core {
    device: Arc<dyn Device>,
    state: watch::Sender<State>,
    /// The client of the server shown, once signed in.
    client: Mutex<Option<Client>>,
    /// Goes up each time another server, or another account, is shown: an
    /// answer asked before is not for this one.
    era: AtomicU64,
}

impl Core {
    /// The core on this device, with the servers it knows. Nothing is asked
    /// of them yet: [`Action::Refresh`] does.
    pub fn new(device: Arc<dyn Device>) -> Self {
        let mut first = State::default();
        if let Some(text) = device.settings() {
            match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => {
                    first.servers = settings.servers;
                    first.current = settings.current;
                }
                Err(e) => {
                    first.notice = Some(Notice::Device {
                        why: format!("its settings cannot be read: {e}"),
                    });
                }
            }
        }
        if first.server().is_none() {
            first.current = None;
        }
        let core = Core {
            device,
            state: watch::Sender::new(first),
            client: Mutex::default(),
            era: AtomicU64::new(0),
        };
        core.take_client();
        core
    }

    /// What the screens show now.
    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// The state, each time it changes.
    pub fn watch(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    /// The state, as JSON.
    pub fn state_json(&self) -> String {
        serde_json::to_string(&*self.state.borrow()).unwrap_or_default()
    }

    /// Does an action written as JSON: `{"do": "open", "app": "shop"}`. The
    /// error says what is not understood.
    pub async fn act_json(&self, action: &str) -> Result<(), String> {
        // Its text is not repeated: it may hold a password.
        let action: Action = serde_json::from_str(action)
            .map_err(|e| format!("not an action (line {}, column {})", e.line(), e.column()))?;
        self.act(action).await;
        Ok(())
    }

    /// Does it. What came of it is in the state.
    pub async fn act(&self, action: Action) {
        match action {
            Action::SignIn(who) => self.sign_in(who).await,
            Action::SignOut => self.sign_out().await,
            Action::Use { server } => self.show(&server).await,
            Action::Refresh => self.refresh().await,
            Action::Open { app } => {
                self.change(|state| {
                    state.open = Some(Opened {
                        app,
                        ..Opened::default()
                    });
                });
                self.refresh_opened().await;
            }
            Action::Close => self.change(|state| state.open = None),
            Action::Deploy {
                environment,
                commit,
            } => self.deploy(&environment, commit.as_deref()).await,
            Action::Restart => self.restart().await,
            Action::Rollback { version } => self.rollback(version).await,
            Action::Dismiss => self.change(|state| state.notice = None),
        }
    }

    fn change(&self, how: impl FnOnce(&mut State)) {
        self.state.send_modify(how);
    }

    /// Changes the state with an answer, unless another server is shown
    /// since it was asked.
    fn settle(&self, era: u64, how: impl FnOnce(&mut State)) {
        self.state.send_if_modified(|state| {
            let same = self.era.load(Ordering::SeqCst) == era;
            if same {
                how(state);
            }
            same
        });
    }

    fn client(&self) -> Option<(Client, u64)> {
        let held = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        let client = held.clone()?;
        Some((client, self.era.load(Ordering::SeqCst)))
    }

    fn hold(&self, client: Option<Client>) {
        let mut held = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        *held = client;
        self.era.fetch_add(1, Ordering::SeqCst);
    }

    /// Makes the client of the server shown, from the safe.
    fn take_client(&self) {
        let Some(server) = self.state.borrow().server().cloned() else {
            return self.hold(None);
        };
        match self.device.secret(&server.id) {
            Ok(Some(token)) => match reach(&server.url, server.insecure) {
                Ok(client) => self.hold(Some(client.with_token(token))),
                Err(e) => {
                    self.hold(None);
                    self.change(|state| state.notice = Some(Notice::Device { why: e.to_string() }));
                }
            },
            // Put back from a backup of the phone, say: the safe did not
            // follow.
            Ok(None) => {
                self.hold(None);
                self.change(|state| {
                    state.notice = Some(Notice::SignedOut {
                        server: server.name,
                    });
                });
            }
            Err(e) => {
                self.hold(None);
                self.change(|state| state.notice = Some(Notice::Device { why: e.to_string() }));
            }
        }
    }

    fn save(&self) {
        let settings = {
            let state = self.state.borrow();
            Settings {
                current: state.current.clone(),
                servers: state.servers.clone(),
            }
        };
        let text = serde_json::to_string(&settings).unwrap_or_default();
        if let Err(e) = self.device.keep_settings(&text) {
            self.change(|state| state.notice = Some(Notice::Device { why: e.to_string() }));
        }
    }

    async fn sign_in(&self, who: Credentials) {
        let mut asked = false;
        self.state.send_if_modified(|state| {
            // Pressed twice: once is enough.
            asked = state.sign_in != SignIn::Sending;
            state.sign_in = SignIn::Sending;
            asked
        });
        if !asked {
            return;
        }
        match self.open_account(&who).await {
            Ok((server, client)) => {
                self.hold(Some(client));
                self.change(|state| {
                    match state.servers.iter_mut().find(|known| known.id == server.id) {
                        Some(known) => *known = server.clone(),
                        None => state.servers.push(server.clone()),
                    }
                    state.current = Some(server.id);
                    state.sign_in = SignIn::Idle;
                    state.notice = None;
                    state.forget_answers();
                });
                self.save();
                self.refresh().await;
            }
            Err(outcome) => self.change(|state| state.sign_in = outcome),
        }
    }

    /// Signs in with the password, takes a token for this device, and ends
    /// the session: the password and the session are not kept.
    async fn open_account(&self, who: &Credentials) -> Result<(Server, Client), SignIn> {
        let refused = |e: Error| SignIn::Refused { why: e.to_string() };
        let mut client = reach(&who.url, who.insecure).map_err(refused)?;
        let email = who.email.trim();
        if let Err(e) = client
            .sign_in(email, &who.password, who.code.as_deref())
            .await
        {
            return Err(if who.code.is_none() && e.needs_code() {
                SignIn::NeedsCode
            } else {
                refused(e)
            });
        }
        let id = format!("{email} {}", client.address());
        let made = client
            .create_device_token(&self.label(), Some(TOKEN_DAYS))
            .await;
        let mut made = made.map_err(refused);
        if let Ok(token) = &made
            && let Err(e) = self.device.keep_secret(&id, &token.token)
        {
            // Kept nowhere, it must not stay on the server.
            let _ = client.revoke_token(&token.about.id).await;
            made = Err(SignIn::Refused { why: e.to_string() });
        }
        // Signed in again to a server it knew: the token before is of no
        // use any more.
        let before = self
            .state
            .borrow()
            .servers
            .iter()
            .find(|known| known.id == id)
            .map(|known| known.token_id.clone());
        if made.is_ok()
            && let Some(before) = before
        {
            let _ = client.revoke_token(&before).await;
        }
        let _ = client.sign_out().await;
        let made = made?;
        let name = who
            .name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| host(client.address()));
        let server = Server {
            id,
            url: client.address().to_owned(),
            name,
            email: email.to_owned(),
            token_id: made.about.id,
            expires_at: made.about.expires_at,
            insecure: who.insecure,
        };
        Ok((server, client.with_token(made.token)))
    }

    fn label(&self) -> String {
        let name: String = self
            .device
            .name()
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect();
        match name.trim() {
            "" => "hostrix mobile".to_owned(),
            name => format!("hostrix on {name}"),
        }
    }

    async fn sign_out(&self) {
        let Some(server) = self.state.borrow().server().cloned() else {
            return;
        };
        // Out at once on the screen, whatever the network does.
        let client = self.client().map(|(client, _)| client);
        self.leave(&server.id, None);
        let revoked = match client {
            Some(client) => match client.revoke_token(&server.token_id).await {
                Ok(()) => true,
                // Already revoked, or ended.
                Err(e) => e.is_not_found() || is_signed_out(&e),
            },
            None => false,
        };
        if !revoked {
            self.change(|state| {
                state.notice = Some(Notice::NotRevoked {
                    server: server.name,
                });
            });
        }
    }

    /// Forgets a server: its token, its answers, its line in the settings.
    fn leave(&self, id: &str, notice: Option<Notice>) {
        self.hold(None);
        let forgotten = self.device.forget_secret(id);
        self.change(|state| {
            state.servers.retain(|known| known.id != id);
            state.current = None;
            state.sign_in = SignIn::Idle;
            state.notice = match forgotten {
                Ok(()) => notice,
                Err(e) => Some(Notice::Device { why: e.to_string() }),
            };
            state.forget_answers();
        });
        self.save();
    }

    async fn show(&self, id: &str) {
        if !self.state.borrow().servers.iter().any(|s| s.id == id) {
            return;
        }
        self.change(|state| {
            state.current = Some(id.to_owned());
            state.notice = None;
            state.forget_answers();
        });
        self.take_client();
        self.save();
        self.refresh().await;
    }

    async fn refresh(&self) {
        if self.client().is_none() {
            // The safe may have been locked: it is tried again.
            self.take_client();
        }
        let Some((client, era)) = self.client() else {
            return;
        };
        self.settle(era, |state| state.refreshing = true);
        // Who it is first: a token that ended, a server that does not
        // answer, are said once and not eight times.
        let me = client.me().await;
        let there = self.heard(era, &me);
        if !there {
            self.settle(era, |state| state.refreshing = false);
            return;
        }
        let nodes = me
            .as_ref()
            .is_ok_and(|me| me.permissions.iter().any(|p| p == "manage_settings"));
        let going_on = IncidentQuery {
            open: true,
            ..IncidentQuery::default()
        };
        let (info, status, apps, incidents, nodes, ()) = tokio::join!(
            client.info(),
            client.status(),
            client.apps(),
            client.incidents(&going_on),
            async {
                if !nodes {
                    return Ok(Vec::new());
                }
                match client.nodes().await {
                    // No cluster: no node, and nothing wrong.
                    Err(e) if e.problem().is_some_and(|p| p.status == 503) => Ok(Vec::new()),
                    answer => answer,
                }
            },
            self.refresh_opened(),
        );
        let now = self.device.now();
        self.settle(era, |state| {
            took(&mut state.me, me, now);
            took(&mut state.info, info, now);
            took(&mut state.status, status, now);
            took(&mut state.apps, apps, now);
            took(&mut state.incidents, incidents, now);
            took(&mut state.nodes, nodes, now);
            state.refreshing = false;
        });
        self.renew(&client, era).await;
    }

    /// Notes whether the server answered, and signs out when the token is
    /// not taken any more; `false` when there is nothing more to ask.
    fn heard<T>(&self, era: u64, answer: &Result<T, Error>) -> bool {
        match answer {
            Err(Error::Transport(why)) => {
                let now = self.device.now();
                self.settle(era, |state| {
                    let (since, tries) = match &state.link {
                        Link::Offline { since, tries, .. } => (*since, tries.saturating_add(1)),
                        _ => (now, 1),
                    };
                    state.link = Link::Offline {
                        since,
                        tries,
                        why: why.clone(),
                    };
                });
                false
            }
            Err(e) if is_signed_out(e) => {
                let server = self.state.borrow().server().cloned();
                if let Some(server) = server
                    && self.era.load(Ordering::SeqCst) == era
                {
                    let notice = Notice::SignedOut {
                        server: server.name,
                    };
                    self.leave(&server.id, Some(notice));
                }
                false
            }
            _ => {
                self.settle(era, |state| state.link = Link::Online);
                true
            }
        }
    }

    /// Replaces a token that ends soon: used, the client stays signed in.
    async fn renew(&self, client: &Client, era: u64) {
        let Some(server) = self.state.borrow().server().cloned() else {
            return;
        };
        let soon = self.device.now() + chrono::Duration::days(RENEW_BEFORE_DAYS);
        if server.expires_at.is_none_or(|ends| ends > soon) {
            return;
        }
        // Not given: the one it has still works, the next time will do.
        let Ok(made) = client
            .create_device_token(&self.label(), Some(TOKEN_DAYS))
            .await
        else {
            return;
        };
        let same = self.era.load(Ordering::SeqCst) == era;
        if !same || self.device.keep_secret(&server.id, &made.token).is_err() {
            let _ = client.revoke_token(&made.about.id).await;
            return;
        }
        let next = client.clone().with_token(&made.token);
        self.hold(Some(next.clone()));
        self.change(|state| {
            if let Some(known) = state.servers.iter_mut().find(|known| known.id == server.id) {
                known.token_id = made.about.id;
                known.expires_at = made.about.expires_at;
            }
        });
        self.save();
        let _ = next.revoke_token(&server.token_id).await;
    }

    async fn refresh_opened(&self) {
        let Some((client, era)) = self.client() else {
            return;
        };
        let Some((app, last)) = self.state.borrow().open.as_ref().map(|open| {
            let last = open.logs.value.as_ref().and_then(|l| l.last());
            (open.app.clone(), last.map(|line| line.seq))
        }) else {
            return;
        };
        let lines = LogQuery {
            after: last,
            limit: Some(LINES as u32),
            ..LogQuery::default()
        };
        let (detail, deployments, releases, logs) = tokio::join!(
            client.app(&app),
            client.deployments(&app, Some(LISTED)),
            client.releases(&app, Some(LISTED)),
            client.logs(&app, &lines),
        );
        if !self.heard(era, &detail) {
            return;
        }
        let now = self.device.now();
        self.settle(era, |state| {
            // Closed, or another one opened, since.
            let Some(open) = state.open.as_mut().filter(|open| open.app == app) else {
                return;
            };
            took(&mut open.detail, detail, now);
            took(&mut open.deployments, deployments, now);
            took(&mut open.releases, releases, now);
            let logs = logs.map(|new| joined(open.logs.value.take().unwrap_or_default(), new));
            took(&mut open.logs, logs, now);
        });
    }

    fn opened(&self) -> Option<String> {
        self.state.borrow().open.as_ref().map(|o| o.app.clone())
    }

    /// Tells what came of an action on the application on the screen, and
    /// looks at it again.
    async fn told(&self, era: u64, answer: Result<Notice, Error>) {
        if !self.heard(era, &answer) {
            if let Err(e @ Error::Transport(_)) = answer {
                let why = e.to_string();
                self.settle(era, |state| state.notice = Some(Notice::Refused { why }));
            }
            return;
        }
        let notice = answer.unwrap_or_else(|e| Notice::Refused { why: e.to_string() });
        self.settle(era, |state| state.notice = Some(notice));
        self.refresh_opened().await;
    }

    async fn deploy(&self, environment: &str, commit: Option<&str>) {
        let (Some((client, era)), Some(app)) = (self.client(), self.opened()) else {
            return;
        };
        let answer = client.deploy(&app, environment, commit, false).await;
        self.told(era, answer.map(|_| Notice::DeployAsked { app }))
            .await;
    }

    async fn restart(&self) {
        let (Some((client, era)), Some(app)) = (self.client(), self.opened()) else {
            return;
        };
        let answer = client.restart(&app).await;
        self.told(era, answer.map(|_| Notice::RestartAsked { app }))
            .await;
    }

    async fn rollback(&self, version: Option<u32>) {
        let (Some((client, era)), Some(app)) = (self.client(), self.opened()) else {
            return;
        };
        let answer = client.rollback(&app, version, false).await;
        self.told(
            era,
            answer.map(|back| Notice::RollbackAsked {
                app,
                version: back.to_version,
            }),
        )
        .await;
    }
}

fn reach(url: &str, insecure: bool) -> Result<Client, Error> {
    if insecure {
        Client::insecure(url)
    } else {
        Client::new(url)
    }
}

/// Whether the token is not taken any more.
fn is_signed_out(error: &Error) -> bool {
    error.problem().is_some_and(|p| p.status == 401)
}

/// The host of an address, to name a server.
fn host(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest).to_owned()
}

/// Notes an answer; refused, what was there stays, with why.
fn took<T>(into: &mut Loaded<T>, answer: Result<T, Error>, now: chrono::DateTime<chrono::Utc>) {
    match answer {
        Ok(value) => {
            *into = Loaded {
                value: Some(value),
                at: Some(now),
                error: None,
            };
        }
        Err(e) => into.error = Some(e.to_string()),
    }
}

/// The lines read before, then the new ones, each once, the last [`LINES`].
fn joined(mut lines: Vec<LogLine>, new: Vec<LogLine>) -> Vec<LogLine> {
    let last = lines.last().map(|line| line.seq);
    lines.extend(
        new.into_iter()
            .filter(|line| last.is_none_or(|last| line.seq > last)),
    );
    let over = lines.len().saturating_sub(LINES);
    lines.drain(..over);
    lines
}
