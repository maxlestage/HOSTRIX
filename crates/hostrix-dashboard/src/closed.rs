//! Closing a site for works, and opening it again: what its visitors read
//! meanwhile. The people of the application still come in. And asking its
//! visitors for a password.

use egui::RichText;

use crate::i18n::{fill, t};
use crate::manage::sure;
use crate::model::{Environment, encode};
use crate::ui::{amber, field, muted};
use crate::{Dashboard, Load};

/// What is being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    /// The environment.
    pub place: String,
    /// What the visitors will read.
    pub message: String,
}

impl Default for Closing {
    fn default() -> Self {
        Closing {
            place: "production".into(),
            message: String::new(),
        }
    }
}

/// The password being typed for the visitors of a site.
#[derive(Clone, PartialEq, Eq)]
pub struct Locking {
    /// The environment.
    pub place: String,
    /// What they will type.
    pub password: String,
}

impl Default for Locking {
    fn default() -> Self {
        Locking {
            place: "production".into(),
            password: String::new(),
        }
    }
}

impl std::fmt::Debug for Locking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Locking")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

/// The shortest password a site takes.
const SHORTEST: usize = 6;

impl Dashboard {
    /// Asks the visitors of `place` of `app` for `password`.
    pub fn lock_site(&mut self, app: &str, place: &str, password: &str) {
        let body = serde_json::json!({ "password": password.trim() });
        self.manage("PUT", lock(app, place), Some(body));
    }

    /// Asks them for none any more.
    pub fn unlock_site(&mut self, app: &str, place: &str) {
        self.manage("DELETE", lock(app, place), None);
    }

    /// Closes `place` of `app`, its visitors reading `message`.
    pub fn close_site(&mut self, app: &str, place: &str, message: &str) {
        let body = serde_json::json!({ "message": message.trim() });
        self.manage("PUT", door(app, place), Some(body));
    }

    /// Opens `place` of `app` again.
    pub fn open_site(&mut self, app: &str, place: &str) {
        self.manage("DELETE", door(app, place), None);
    }
}

fn door(app: &str, place: &str) -> String {
    format!("/v1/apps/{app}/environments/{}/closed", encode(place))
}

fn lock(app: &str, place: &str) -> String {
    format!("/v1/apps/{app}/environments/{}/password", encode(place))
}

/// Which environment it is about, when there are several.
pub(crate) fn which(ui: &mut egui::Ui, places: &[String], place: &mut String) {
    if !places.contains(place)
        && let Some(first) = places.first()
    {
        place.clone_from(first);
    }
    if places.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for one in places {
                ui.selectable_value(place, one.clone(), one);
            }
        });
    }
}

/// Asks the visitors of one of them for a password, or for none any more.
pub(crate) fn password(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(detail) = &d.app else { return };
    let places: Vec<String> = detail.environments.iter().map(|e| e.name.clone()).collect();
    let locked = detail
        .environments
        .iter()
        .filter(|e| e.locked_since.is_some());
    let locked: Vec<String> = locked.map(|e| e.name.clone()).collect();
    ui.label(RichText::new(t("A password for its visitors")).strong());
    let text = t(
        "To show a site before it is ready: whoever has the password comes in, without an account. You come in as yourself.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    for place in &locked {
        ui.horizontal_wrapped(|ui| {
            let text = fill(t("{}: a password is asked for"), &[place]);
            ui.label(RichText::new(text).color(amber()));
            let id = format!("unlock {place}");
            if sure(ui, &mut d.managing, &id, t("Open it to everybody")) {
                d.unlock_site(app, place);
            }
        });
    }
    let locking = &mut d.settings.locking;
    which(ui, &places, &mut locking.place);
    let width = ui.available_width().min(320.0);
    ui.add(
        field(&mut locking.password)
            .hint_text(t("the password, 6 characters at the least"))
            .char_limit(200)
            .desired_width(width),
    );
    let Locking { place, password } = locking.clone();
    let ready = !d.managing.sending && password.trim().chars().count() >= SHORTEST;
    let label = match locked.contains(&place) {
        true => t("Change the password"),
        false => t("Ask for this password"),
    };
    if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
        d.lock_site(app, &place, &password);
        d.settings.locking.password.clear();
    }
    ui.add_space(8.0);
}

/// Each environment closed, and the button that opens it again.
pub(crate) fn those_closed(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(detail) = &d.app else { return };
    let app = detail.app.name.clone();
    let shut = detail.environments.iter().filter(|e| e.closed.is_some());
    for place in shut.cloned().collect::<Vec<_>>() {
        one(d, ui, &app, &place);
    }
}

/// Each environment that asks its visitors for a password.
pub(crate) fn those_locked(d: &Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(detail) = &d.app else { return };
    for place in detail
        .environments
        .iter()
        .filter(|e| e.locked_since.is_some())
    {
        let text = fill(t("{}: a password is asked for"), &[&place.name]);
        ui.label(RichText::new(text).small().color(amber()));
    }
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, app: &str, place: &Environment) {
    let Some(closed) = &place.closed else { return };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let since = closed.since.get(..16).unwrap_or(&closed.since);
        let text = fill(
            t("{}: closed for works since {}"),
            &[&place.name, &since.replace('T', " ")],
        );
        ui.label(RichText::new(text).color(amber()).strong());
        if !closed.message.is_empty() {
            ui.label(format!("“{}”", closed.message));
        }
        let open = egui::Button::new(t("Open it again"));
        if ui.add_enabled(!d.managing.sending, open).clicked() {
            d.open_site(app, &place.name);
        }
    });
    ui.add_space(8.0);
}

/// Closes one of them.
pub(crate) fn section(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(detail) = &d.app else { return };
    let places: Vec<String> = detail.environments.iter().map(|e| e.name.clone()).collect();
    ui.label(RichText::new(t("Close it for works")).strong());
    let text = t(
        "Its visitors read a message, at once, and it goes on running behind. You still come in, by the link under the message.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    those_closed(d, ui);
    let closing = &mut d.settings.closing;
    which(ui, &places, &mut closing.place);
    let width = ui.available_width().min(320.0);
    ui.add(
        field(&mut closing.message)
            .hint_text(t("the message; nothing: HOSTRIX writes it"))
            .char_limit(300)
            .desired_width(width),
    );
    let Closing { place, message } = closing.clone();
    if sure(ui, &mut d.managing, "close the site", t("Close the site")) {
        d.close_site(app, &place, &message);
        d.settings.closing.message.clear();
    }
    ui.add_space(8.0);
}
