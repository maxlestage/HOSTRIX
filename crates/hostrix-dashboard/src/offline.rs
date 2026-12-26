//! Without the network, in reading only, for who asked for it: a few
//! answers of the server are kept on the device, shown with their age, and
//! erased at sign-out. Nothing is done meanwhile, and nothing is queued to
//! be done later: the server would have changed since.

use std::collections::BTreeMap;

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, t};
use crate::ui::{amber, muted};
use crate::{Answer, Dashboard, Failure, Load, Screen};

/// Where the browser keeps them.
const KEPT_KEY: &str = "hostrix.copies";
/// How long a copy is shown, in seconds: a week.
const OLDEST: i64 = 7 * 86_400;
/// The most of them, and the most bytes of one.
const MOST: usize = 40;
const LARGEST: usize = 100_000;
/// How long before the server is tried again, in seconds.
const AGAIN: f64 = 10.0;

/// What is kept: how things are. Never what is secret, nor what is only
/// shown once, nor what must be answered as it is now.
const KEPT: [&str; 10] = [
    "/v1/me",
    "/v1/status",
    "/v1/apps",
    "/v1/nodes",
    "/v1/regions",
    "/v1/clusters",
    "/v1/uplink",
    "/v1/quorum",
    "/v1/edges",
    "/v1/incidents?limit=50",
];

/// What goes to the server even when it did not answer the last time: what
/// opens the session again, and what closes it.
const TRIED: [&str; 3] = ["/v1/events/ticket", "/v1/auth/sign-in", "/v1/auth/sign-out"];

/// Whether the answer of `path` is kept.
fn is_kept(path: &str) -> bool {
    // An application, by its name, and its deployments: nothing below.
    let app = path
        .strip_prefix("/v1/apps/")
        .is_some_and(|rest| !rest.contains(['/', '?']) || rest.ends_with("/deployments?limit=10"));
    let incident = path
        .strip_prefix("/v1/incidents/")
        .is_some_and(|id| id.parse::<i64>().is_ok());
    KEPT.contains(&path) || app || incident
}

/// `body` without the values of the variables, wherever they are.
fn without_values(body: &str) -> Option<String> {
    fn clean(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(fields) => {
                fields.remove("env");
                fields.values_mut().for_each(clean);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(clean),
            _ => {}
        }
    }
    let mut value = serde_json::from_str(body).ok()?;
    clean(&mut value);
    Some(value.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Copy {
    /// When it was read, in seconds.
    at: i64,
    body: String,
}

/// The copies of this device.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Offline {
    /// Whether the person asked for them.
    on: bool,
    /// Whose they are.
    who: Option<String>,
    copies: BTreeMap<String, Copy>,
    /// Whether the server did not answer the last time.
    #[serde(skip)]
    away: bool,
    /// Whether something the page shown asked for did not come.
    #[serde(skip)]
    missed: bool,
    /// When the oldest copy shown was read.
    #[serde(skip)]
    shown: Option<i64>,
    /// Whether they are read without a session.
    #[serde(skip)]
    reading: bool,
    /// When the server was tried last.
    #[serde(skip)]
    tried: f64,
}

impl Offline {
    /// Those `platform` kept.
    pub(crate) fn kept(platform: &dyn crate::Platform) -> Self {
        platform
            .kept(KEPT_KEY)
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default()
    }

    /// Whether the person asked for them.
    pub fn on(&self) -> bool {
        self.on
    }

    /// Whether the server does not answer.
    pub fn away(&self) -> bool {
        self.away
    }

    /// Whether they are read without a session.
    pub fn reading(&self) -> bool {
        self.reading
    }

    fn put(&mut self, path: &str, body: String, at: i64) {
        self.copies.insert(path.to_owned(), Copy { at, body });
        while self.copies.len() > MOST {
            // The list of what there is stays, whatever its age.
            let details = self.copies.iter();
            let details = details.filter(|(path, _)| !KEPT.contains(&path.as_str()));
            let oldest = details.min_by_key(|(_, copy)| copy.at);
            let Some(oldest) = oldest.map(|(path, _)| path.clone()) else {
                return;
            };
            self.copies.remove(&oldest);
        }
    }
}

impl Dashboard {
    /// Keeps copies on this device from now on, or erases them.
    pub fn set_offline(&mut self, on: bool) {
        self.offline = Offline {
            on,
            who: match &self.me {
                Load::Loaded(me) => Some(me.id.clone()),
                _ => None,
            },
            ..Offline::default()
        };
        self.keep_copies();
        if on {
            // Something to read at once, whatever is opened next.
            self.send("GET", "/v1/me".into(), None, crate::Message::Me);
            self.send("GET", "/v1/status".into(), None, crate::Message::Status);
            self.send("GET", "/v1/apps".into(), None, crate::Message::Apps);
        }
    }

    fn keep_copies(&self) {
        let kept = self
            .offline
            .on
            .then(|| serde_json::to_string(&self.offline));
        let kept = kept.and_then(Result::ok);
        self.platform.keep(KEPT_KEY, kept.as_deref());
    }

    /// The session is over: nothing of it stays on the device, but the
    /// choice.
    pub(crate) fn erase_copies(&mut self) {
        self.offline = Offline {
            on: self.offline.on,
            ..Offline::default()
        };
        self.keep_copies();
    }

    /// `id` signed in: the copies of someone else are not theirs.
    pub(crate) fn copies_of(&mut self, id: &str) {
        if self.offline.who.as_deref() != Some(id) {
            self.erase_copies();
            self.offline.who = Some(id.to_owned());
        }
        self.offline.reading = false;
    }

    /// Whether there is something to read without the network.
    pub fn can_read_copies(&self) -> bool {
        let fresh = |copy: &Copy| self.platform.clock() - copy.at <= OLDEST;
        self.offline.on && self.offline.copies.get("/v1/status").is_some_and(fresh)
    }

    /// Reads the copies, without a session.
    pub fn read_copies(&mut self) {
        if !self.can_read_copies() {
            return;
        }
        self.offline.reading = true;
        self.offline.away = true;
        self.offline.tried = self.platform.now();
        self.me = Load::Loading;
        self.send("GET", "/v1/me".into(), None, crate::Message::Me);
        self.open(Screen::Overview);
    }

    /// Why `method` on `path` is not even sent: without the network, one
    /// only reads.
    pub(crate) fn held_back(&self, method: &str, path: &str) -> Option<Failure> {
        let held =
            self.offline.on && self.offline.away && method != "GET" && !TRIED.contains(&path);
        held.then(|| Failure::network(t("Without the network one can only read: try again later.")))
    }

    /// What the server answered, or what is kept of it.
    pub(crate) fn through(&mut self, method: &str, path: &str, answer: Answer) -> Answer {
        let now = self.platform.clock();
        let missed = matches!(&answer, Err(Failure { status: 0, .. }));
        if !missed {
            self.back();
            if let (true, true, true, Ok(body)) = (
                self.offline.on && method == "GET",
                self.signed_in(),
                is_kept(path),
                answer.as_ref(),
            ) && body.len() <= LARGEST
                && let Some(body) = without_values(body)
            {
                self.offline.put(path, body, now);
                self.keep_copies();
            }
            return answer;
        }
        self.offline.away = true;
        self.offline.tried = self.platform.now();
        if method != "GET" {
            return answer;
        }
        self.offline.missed = true;
        if !self.offline.on {
            return answer;
        }
        let Some(copy) = self.offline.copies.get(path) else {
            return answer;
        };
        if now - copy.at > OLDEST {
            return answer;
        }
        let shown = self.offline.shown.unwrap_or(copy.at);
        self.offline.shown = Some(shown.min(copy.at));
        Ok(copy.body.clone())
    }

    /// The server answers again: what is shown is asked again, and who read
    /// without a session signs in.
    fn back(&mut self) {
        if !std::mem::take(&mut self.offline.away) {
            return;
        }
        self.offline.shown = None;
        let missed = std::mem::take(&mut self.offline.missed);
        if std::mem::take(&mut self.offline.reading) && !self.signed_in() {
            self.leave_copies();
            self.notice = Some(t("The server answers again: sign in.").to_owned());
        } else if missed && self.signed_in() {
            if !matches!(self.me, Load::Loaded(_)) {
                self.send("GET", "/v1/me".into(), None, crate::Message::Me);
            }
            self.ask_approvals();
            self.open(self.screen.clone());
        }
    }

    /// Tries the server again from time to time, without a session to do it.
    pub(crate) fn try_again(&mut self) {
        if self.offline.reading && self.platform.now() - self.offline.tried >= AGAIN {
            self.offline.tried = self.platform.now();
            self.ask_info();
        }
    }

    /// Another screen: how old what it shows is remains to be seen.
    pub(crate) fn another_screen(&mut self) {
        self.offline.shown = None;
        self.offline.missed = false;
    }

    /// Back to the sign-in; the copies stay for the next time.
    pub fn leave_copies(&mut self) {
        let mut kept = std::mem::take(&mut self.offline);
        self.forget_session(None);
        kept.reading = false;
        self.offline = kept;
        self.keep_copies();
    }
}

/// How old what is shown is, above the page.
pub(crate) fn banner(d: &mut Dashboard, ui: &mut egui::Ui) {
    if !d.offline.on || !d.offline.away {
        return;
    }
    let text = match d.offline.shown {
        Some(at) => {
            let age = crate::uptime(d.platform.clock() - at);
            fill(
                t("Without the network: as it was {} ago, to read only"),
                &[&age],
            )
        }
        None => t("Without the network: to read only").to_owned(),
    };
    ui.label(RichText::new(text).color(amber()).strong());
}

/// The choice, in one's own account.
pub(crate) fn choice(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Without the network")).strong());
    let mut on = d.offline.on;
    let label = t("Keep on this device what I read, for a week");
    if ui.checkbox(&mut on, label).changed() {
        d.set_offline(on);
    }
    let what = t(
        "How the server, the applications and the incidents are: no secret, no value of a variable. Who holds this device can read it. Signing out erases it.",
    );
    ui.label(RichText::new(what).small().color(muted()));
}

/// Before signing in, when the server does not answer.
pub(crate) fn door(d: &mut Dashboard, ui: &mut egui::Ui) {
    if d.can_read_copies() && ui.button(t("Read what is kept on this device")).clicked() {
        d.read_copies();
    }
}
