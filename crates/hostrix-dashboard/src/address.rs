//! Where this dashboard is: a name of one's own in place of the address of
//! the server, chosen from here.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::manage::sure;
use crate::ui::{accent, amber, muted};
use crate::{Answer, Dashboard, Key, Load, parse, supply};

const PATH: &str = "/v1/server/address";

/// `GET /v1/server/address`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Address {
    /// Where it is.
    pub at: Option<String>,
    /// Where it is too, when `at` was chosen from here.
    pub also: Option<String>,
    /// The address of the server on the Internet.
    pub ip: Option<String>,
    /// Why it is not decided here.
    pub why_not: Option<String>,
}

/// What the page shows of it.
#[derive(Debug, Clone, Default)]
pub struct Place {
    /// Where it is.
    pub seen: Load<Address>,
    /// The name typed.
    pub name: String,
    /// Where it is about to be; `None`: back to the address it had.
    going: Option<String>,
}

/// The name in what was typed.
fn name_in(typed: &str) -> String {
    let typed = typed.trim().to_lowercase();
    let rest = typed.split_once("://").map_or(&*typed, |(_, rest)| rest);
    let name = rest.split('/').next().unwrap_or_default();
    name.trim_end_matches('.').to_owned()
}

impl Dashboard {
    pub(crate) fn ask_address(&mut self) {
        self.ask(Key::Address, "GET", PATH.into(), None);
    }

    /// Puts HOSTRIX at the name typed.
    pub fn take_name(&mut self) {
        let name = name_in(&self.address.name);
        self.address.going = Some(format!("https://{name}"));
        let body = serde_json::json!({ "name": name }).to_string();
        self.supply_asked(supply::ADDRESS, true, "PUT", PATH.into(), Some(body));
    }

    /// Puts it back at the address of its configuration.
    pub fn leave_name(&mut self) {
        self.address.going = None;
        self.supply_asked(supply::ADDRESS, false, "DELETE", PATH.into(), None);
    }

    pub(crate) fn address_data(&mut self, answer: &Answer) {
        self.address.seen = parse(answer);
    }

    /// Whether `answer` says it is where it was asked to be.
    pub(crate) fn arrived(&self, answer: &Answer) -> Option<bool> {
        let Load::Loaded(now) = parse::<Address>(answer) else {
            return None;
        };
        Some(match &self.address.going {
            Some(going) => now.at.as_ref() == Some(going),
            None => now.also.is_none(),
        })
    }
}

/// The part of the page of the server that says it, for who may.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    if supply::coming(d, ui) {
        if d.supply.sending {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(t("Its certificate is asked for first: up to a minute."));
            });
        }
        return;
    }
    let Load::Loaded(now) = d.address.seen.clone() else {
        return;
    };
    ui.label(RichText::new(t("Its address")).strong());
    for at in now.at.iter().chain(&now.also) {
        ui.hyperlink_to(RichText::new(at).color(accent()), at);
    }
    if let Some(why) = &now.why_not {
        ui.label(RichText::new(why).color(muted()));
        ui.add_space(8.0);
        return;
    }
    if now.also.is_some() {
        let text = t("Both work. You sign in again at an address opened for the first time.");
        ui.label(RichText::new(text).small().color(muted()));
        if sure(ui, &mut d.managing, "address", t("Only the second one")) {
            d.leave_name();
        }
    }
    let text = if now.also.is_some() {
        t("Another name")
    } else {
        t("A name of your own")
    };
    ui.collapsing(text, |ui| {
        let to = now.ip.as_deref().unwrap_or("?");
        let how = fill(
            t(
                "Where you bought the domain, add a record of type A for this name, that leads to {}. Then type it here: HOSTRIX checks it, has its certificate, and starts again, a few seconds.",
            ),
            &[to],
        );
        ui.label(RichText::new(how).small().color(muted()));
        let edit = egui::TextEdit::singleline(&mut d.address.name)
            .hint_text("hostrix.example.com")
            .desired_width(ui.available_width());
        ui.add(edit);
        let ready = name_in(&d.address.name).contains('.') && !d.supply.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Go to this name")))
            .clicked()
        {
            d.take_name();
        }
        if now.ip.is_none() {
            let text = t("The address of this server is not known: your provider shows it.");
            ui.label(RichText::new(text).small().color(amber()));
        }
    });
    ui.add_space(8.0);
}
