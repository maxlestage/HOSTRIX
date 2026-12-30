//! Where this dashboard is: a name of one's own in place of the address of
//! the server, chosen from here.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::manage::sure;
use crate::ui::{accent, amber, muted};
use crate::{Answer, Dashboard, Key, Load, parse, supply};

const PATH: &str = "/v1/server/address";
const DOMAIN: &str = "/v1/server/domain";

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
    /// The domain the applications have a name under.
    #[serde(default)]
    pub applications: Option<String>,
    /// Why that one is not decided here.
    #[serde(default)]
    pub applications_why_not: Option<String>,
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
    /// The domain typed for the applications.
    pub domain: String,
    /// The one they are about to be under.
    under: Option<String>,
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

    /// Gives the applications names under the domain typed.
    pub fn take_domain(&mut self) {
        let domain = name_in(&self.address.domain);
        let domain = domain.trim_start_matches("*.").to_owned();
        self.address.under = Some(domain.clone());
        let body = serde_json::json!({ "name": domain }).to_string();
        self.supply_asked(supply::DOMAIN, true, "PUT", DOMAIN.into(), Some(body));
    }

    /// Gives them no more.
    pub fn leave_domain(&mut self) {
        self.address.under = None;
        self.supply_asked(supply::DOMAIN, false, "DELETE", DOMAIN.into(), None);
    }

    /// Whether `answer` says the applications are where they were asked to be.
    pub(crate) fn named(&self, answer: &Answer) -> Option<bool> {
        match parse::<Address>(answer) {
            Load::Loaded(now) => Some(now.applications == self.address.under),
            _ => None,
        }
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
        let itself = matches!(&d.supply.coming, Some((name, _)) if name == supply::ADDRESS);
        if d.supply.sending && itself {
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
    own(d, ui, &now);
    applications(d, ui, &now);
}

/// The names of the applications.
fn applications(d: &mut Dashboard, ui: &mut egui::Ui, now: &Address) {
    ui.label(RichText::new(t("The addresses of the applications")).strong());
    let given = match &now.applications {
        Some(domain) => {
            let text = t("Each has its own at once, with its certificate:");
            ui.label(RichText::new(text).small().color(muted()));
            fill(t("<application>.{}"), &[domain])
        }
        None => t("None by themselves: each needs its domain.").to_owned(),
    };
    ui.label(given);
    if let Some(why) = &now.applications_why_not {
        ui.label(RichText::new(why).color(muted()));
        ui.add_space(8.0);
        return;
    }
    if now.applications.is_some() && sure(ui, &mut d.managing, "domain", t("Give no more of them"))
    {
        d.leave_domain();
    }
    let text = if now.applications.is_some() {
        t("Another domain")
    } else {
        t("Give them a name each")
    };
    ui.collapsing(text, |ui| {
        let to = now.ip.as_deref().unwrap_or("?");
        let how = fill(
            t(
                "Where you bought the domain, add a record of type A named *, that leads to {}: every name under it comes here. Then type the domain here. HOSTRIX checks it and starts again, a few seconds; the applications that are there get theirs too.",
            ),
            &[to],
        );
        ui.label(RichText::new(how).small().color(muted()));
        let edit = crate::ui::field(&mut d.address.domain)
            .hint_text("example.com")
            .desired_width(ui.available_width());
        ui.add(edit);
        let ready = name_in(&d.address.domain).contains('.') && !d.supply.sending;
        let give = egui::Button::new(t("Give these names"));
        if ui.add_enabled(ready, give).clicked() {
            d.take_domain();
        }
    });
    ui.add_space(8.0);
}

/// That of HOSTRIX.
fn own(d: &mut Dashboard, ui: &mut egui::Ui, now: &Address) {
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
    if let Load::Loaded(info) = &d.info
        && let Some(provider) = &info.sign_in_with
    {
        let text = t(
            "People sign in with {}: once the address changed, give it the new one it sends them back to. The page Users shows it.",
        );
        let text = fill(text, &[provider]);
        ui.label(RichText::new(text).small().color(muted()));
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
        let edit = crate::ui::field(&mut d.address.name)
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
