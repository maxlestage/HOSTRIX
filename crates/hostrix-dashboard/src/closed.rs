//! Closing a site for works, and opening it again: what its visitors read
//! meanwhile. The people of the application still come in.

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

impl Dashboard {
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

/// Each environment closed, and the button that opens it again.
pub(crate) fn those_closed(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(detail) = &d.app else { return };
    let app = detail.app.name.clone();
    let shut = detail.environments.iter().filter(|e| e.closed.is_some());
    for place in shut.cloned().collect::<Vec<_>>() {
        one(d, ui, &app, &place);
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
    if !places.contains(&closing.place)
        && let Some(first) = places.first()
    {
        closing.place.clone_from(first);
    }
    if places.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for place in &places {
                ui.selectable_value(&mut closing.place, place.clone(), place);
            }
        });
    }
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
