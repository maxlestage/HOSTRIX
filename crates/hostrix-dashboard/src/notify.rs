//! Notifications on this device: turned on by the person, from their
//! account, and shown by the browser even when the dashboard is closed. On
//! an iPhone, once it is on the home screen.

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, t};
use crate::model::day_time;
use crate::ui::{accent, amber, loading, muted};
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// Where the browser keeps whose device it is.
const KEPT_KEY: &str = "hostrix.push";
/// From which severity one is told.
const LEVELS: [&str; 3] = ["info", "warning", "critical"];

/// What the browser gave for this device: where its messages are left, and
/// the keys that encrypt them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Given {
    /// The address.
    pub endpoint: String,
    /// The keys.
    pub keys: GivenKeys,
}

/// The keys of a device.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GivenKeys {
    /// Its public key.
    pub p256dh: String,
    /// What it shares with the server.
    pub auth: String,
}

/// How this browser stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Here {
    /// It cannot show notifications.
    Cannot,
    /// It could, once the dashboard is on the home screen (iPhone, iPad).
    ToInstall,
    /// The person refused them, in the settings of the device.
    Refused,
    /// It shows none.
    Off,
    /// It may show those of this server.
    On(Given),
    /// Something went wrong.
    Failed(String),
}

/// Called with how the browser stands.
pub type OnHere = Box<dyn FnOnce(Here) + Send>;

/// Why the browser was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// To show it.
    Look,
    /// The person turned them on.
    Turn,
    /// Someone signed in: the device is theirs again.
    Again,
}

/// A device that shows notifications.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Device {
    /// Its number.
    pub id: i64,
    /// What it looks like.
    pub name: String,
    /// From which severity.
    pub level: String,
    /// When a message was taken for it last.
    pub sent_at: Option<String>,
    /// Why the last one was not.
    pub trouble: Option<String>,
}

/// What the server says of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Devices {
    /// What the browser needs; none: the server sends none.
    pub key: Option<String>,
    /// Those of the person.
    pub devices: Vec<Device>,
}

/// Whose this device is, as it is kept here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    who: String,
    level: String,
    /// Its number on the server.
    id: i64,
}

/// The notifications of this device.
#[derive(Debug, Clone, Default)]
pub struct Notify {
    /// Those of the person.
    pub list: Load<Devices>,
    /// How this browser stands.
    pub here: Option<Here>,
    /// From which severity, once chosen.
    pub level: String,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Dashboard {
    fn kept_device(&self) -> Option<Kept> {
        serde_json::from_str(&self.platform.kept(KEPT_KEY)?).ok()
    }

    fn ask_devices(&mut self) {
        self.notify.list = Load::Loading;
        self.ask(Key::PushDevices, "GET", "/v1/me/push".into(), None);
    }

    /// Asks the server for the devices, and the browser how it stands.
    pub(crate) fn ask_notify(&mut self) {
        self.notify = Notify {
            level: match self.kept_device() {
                Some(kept) => kept.level,
                None => "warning".into(),
            },
            ..Notify::default()
        };
        self.ask_devices();
        self.platform.notices(self.on_here(Why::Look));
    }

    /// Asks the browser to show them, which asks the person.
    pub fn turn_notices_on(&mut self) {
        let Load::Loaded(Devices { key: Some(key), .. }) = &self.notify.list else {
            return;
        };
        let key = key.clone();
        self.said = None;
        self.notify.sending = true;
        self.platform.show_notices(&key, self.on_here(Why::Turn));
    }

    /// Shows them on this device no more.
    pub fn turn_notices_off(&mut self) {
        let known = self.this_device();
        self.platform.hide_notices();
        self.platform.keep(KEPT_KEY, None);
        self.notify.here = Some(Here::Off);
        if let Some(id) = known {
            self.forget_device(id);
        }
    }

    /// Tells the device `id` nothing more.
    pub fn forget_device(&mut self, id: i64) {
        self.notify.sending = true;
        let path = format!("/v1/me/push/{id}");
        self.ask(Key::PushChanged, "DELETE", path, None);
    }

    /// Sends a test to every device of the person.
    pub fn test_notices(&mut self) {
        self.said = None;
        self.notify.sending = true;
        self.ask(Key::PushTested, "POST", "/v1/me/push/test".into(), None);
    }

    /// The number of this device, when the server knows it as this person's.
    fn this_device(&self) -> Option<i64> {
        let kept = self.kept_device()?;
        let Load::Loaded(list) = &self.notify.list else {
            return None;
        };
        let known = list.devices.iter().any(|device| device.id == kept.id);
        known.then_some(kept.id)
    }

    /// Someone signed in: the notifications this device showed are theirs
    /// still, or are nobody's any more.
    pub(crate) fn notices_of(&mut self, who: &str) {
        match self.kept_device() {
            None => {}
            Some(kept) if kept.who == who => {
                self.notify.level = kept.level;
                self.platform.notices(self.on_here(Why::Again));
            }
            Some(_) => {
                self.platform.hide_notices();
                self.platform.keep(KEPT_KEY, None);
            }
        }
    }

    pub(crate) fn stands(&mut self, why: Why, here: Here) {
        if let (Why::Turn | Why::Again, Here::On(given)) = (why, &here) {
            self.tell_server(given.clone());
        } else if why == Why::Turn {
            self.notify.sending = false;
        }
        // Turned off in the browser: it is not this person's any more.
        if why == Why::Again && matches!(here, Here::Off | Here::Refused) {
            self.platform.keep(KEPT_KEY, None);
        }
        self.notify.here = Some(here);
    }

    fn tell_server(&mut self, given: Given) {
        let body = serde_json::json!({
            "endpoint": given.endpoint,
            "p256dh": given.keys.p256dh.trim_end_matches('='),
            "auth": given.keys.auth.trim_end_matches('='),
            "level": self.notify.level,
            "lang": self.lang.code(),
        });
        let path = "/v1/me/push".to_owned();
        self.ask(Key::PushOn, "POST", path, Some(body.to_string()));
    }

    /// The answers about them.
    pub(crate) fn notify_data(&mut self, key: &Key, answer: &Answer) {
        if *key == Key::PushDevices {
            self.notify.list = parse(answer);
            return;
        }
        self.notify.sending = false;
        let shown = self.screen == Screen::Me;
        if let Err(failure) = answer {
            if shown {
                self.said = Some((false, problem(failure)));
            }
            return;
        }
        match key {
            Key::PushOn => {
                if let (Load::Loaded(device), Load::Loaded(me)) =
                    (parse::<Device>(answer), &self.me)
                {
                    let kept = Kept {
                        who: me.id.clone(),
                        level: device.level,
                        id: device.id,
                    };
                    let kept = serde_json::to_string(&kept).ok();
                    self.platform.keep(KEPT_KEY, kept.as_deref());
                }
            }
            Key::PushTested => {
                #[derive(Deserialize)]
                struct Tested {
                    name: String,
                    error: Option<String>,
                }
                if let Load::Loaded(tested) = parse::<Vec<Tested>>(answer) {
                    let failed = tested.iter().find(|one| one.error.is_some());
                    self.said = Some(match failed {
                        Some(one) => {
                            let why = one.error.as_deref().unwrap_or_default();
                            (false, format!("{}: {why}", one.name))
                        }
                        None => (true, t("Sent: it arrives in a few seconds").to_owned()),
                    });
                }
            }
            _ => {}
        }
        if shown {
            self.ask_devices();
        }
    }

    /// The page a notification asks for, once one is signed in.
    pub(crate) fn follow_notice(&mut self) {
        let Some(screen) = self.platform.opened().as_deref().and_then(page_of) else {
            return;
        };
        if self.signed_in() && matches!(self.me, Load::Loaded(_)) {
            self.open(screen);
        } else {
            self.landing = Some(screen);
        }
    }
}

/// The page called `name` in a notification.
fn page_of(name: &str) -> Option<Screen> {
    if let Some(app) = name.strip_prefix("app/") {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        let named = !app.is_empty() && app.len() <= 40 && app.chars().all(plain);
        return named.then(|| Screen::App(app.to_owned()));
    }
    match name {
        "alerts" => Some(Screen::Alerts),
        "approvals" => Some(Screen::Approvals),
        "bills" => Some(Screen::Bills),
        "me" => Some(Screen::Me),
        _ => None,
    }
}

fn level_name(level: &str) -> &'static str {
    match level {
        "info" => t("Everything, successes too"),
        "critical" => t("Only what is critical"),
        _ => t("What needs attention"),
    }
}

/// The notifications, in one's own account.
pub(crate) fn choice(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Notifications")).strong());
    if loading(ui, &d.notify.list) {
        return;
    }
    let Load::Loaded(list) = d.notify.list.clone() else {
        return;
    };
    let this = d.this_device();
    if list.key.is_none() {
        let what = t(
            "This server sends none: it needs an https:// address of its own (api.public_url in its configuration).",
        );
        ui.label(RichText::new(what).color(muted()));
    } else {
        here(d, ui, this);
    }
    for device in list.devices.iter().filter(|device| Some(device.id) != this) {
        ui.horizontal_wrapped(|ui| {
            ui.label(&device.name);
            ui.label(
                RichText::new(level_name(&device.level))
                    .small()
                    .color(muted()),
            );
            state(ui, device);
            let id = format!("push {}", device.id);
            if crate::manage::sure(ui, &mut d.managing, &id, t("Remove")) {
                d.managing.armed = None;
                d.forget_device(device.id);
            }
        });
    }
}

/// How the last one went.
fn state(ui: &mut egui::Ui, device: &Device) {
    if let Some(trouble) = &device.trouble {
        ui.label(RichText::new(trouble).small().color(amber()));
    } else if let Some(at) = &device.sent_at {
        let last = fill(t("last one {}"), &[&day_time(at)]);
        ui.label(RichText::new(last).small().color(muted()));
    }
}

/// Those of this device.
fn here(d: &mut Dashboard, ui: &mut egui::Ui, this: Option<i64>) {
    let said = match &d.notify.here {
        None => {
            ui.spinner();
            return;
        }
        Some(Here::Cannot) => Some(t("This browser cannot show them.").to_owned()),
        Some(Here::ToInstall) => Some(
            t("On an iPhone or an iPad: Share, then Add to Home Screen. Open HOSTRIX from there, and come back here.")
                .to_owned(),
        ),
        Some(Here::Refused) => Some(
            t("This device refuses them: allow them for HOSTRIX in its settings, then open this page again.")
                .to_owned(),
        ),
        Some(Here::Failed(why)) => {
            ui.label(RichText::new(why).color(amber()));
            None
        }
        Some(Here::Off | Here::On(_)) => None,
    };
    if let Some(said) = said {
        ui.label(RichText::new(said).color(muted()));
        return;
    }
    let on = this.filter(|_| matches!(d.notify.here, Some(Here::On(_))));
    if on.is_some() {
        ui.label(RichText::new(t("On, on this device")).color(accent()));
    } else {
        ui.label(t(
            "Told here of what needs you, even when HOSTRIX is closed.",
        ));
    }
    let before = d.notify.level.clone();
    ui.add_enabled_ui(!d.notify.sending, |ui| {
        for level in LEVELS {
            ui.radio_value(&mut d.notify.level, level.to_owned(), level_name(level));
        }
    });
    if on.is_some() && d.notify.level != before {
        d.turn_notices_on();
    }
    ui.horizontal_wrapped(|ui| {
        let ready = !d.notify.sending;
        let button = |ui: &mut egui::Ui, text| ui.add_enabled(ready, egui::Button::new(text));
        if on.is_none() {
            if button(ui, t("Show them on this device")).clicked() {
                d.turn_notices_on();
            }
            return;
        }
        if button(ui, t("Send a test")).clicked() {
            d.test_notices();
        }
        if button(ui, t("Turn them off here")).clicked() {
            d.turn_notices_off();
        }
    });
    let what = t(
        "Each one is encrypted for this device: Apple, Google or Mozilla carry it without reading it. Signing out stops them until you sign in again.",
    );
    ui.label(RichText::new(what).small().color(muted()));
}
