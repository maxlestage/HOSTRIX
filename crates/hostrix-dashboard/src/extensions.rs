//! The plugins and the updates of HOSTRIX itself.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::manage::{renew, sure};
use crate::model::encode;
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Failure, Key, Load, Screen};

/// A plugin installed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Plugin {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// Who made it.
    pub publisher: String,
    /// What it is for.
    pub summary: String,
    /// Where it is.
    pub status: String,
    /// What it may do.
    pub permissions: Vec<String>,
    /// What is wrong with it.
    pub problem: Option<String>,
}

/// A package on the server, that waits to be approved.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Package {
    /// What proves which it is.
    pub digest: Option<String>,
    /// Whether it is installed.
    pub installed: bool,
    /// Its name.
    pub name: Option<String>,
    /// Its version.
    pub version: Option<String>,
    /// Who made it.
    pub publisher: Option<String>,
    /// What it asks for.
    pub permissions: Vec<String>,
    /// What is wrong with it.
    pub problem: Option<String>,
}

/// `GET /v1/plugins`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Plugins {
    /// Whether they run here.
    pub ready: bool,
    /// Why not.
    pub why_not: Option<String>,
    /// Those installed.
    pub plugins: Vec<Plugin>,
    /// Those that wait.
    pub packages: Vec<Package>,
}

/// One that a source offers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Offer {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it is for.
    pub about: String,
    /// Who made it.
    pub publisher: String,
}

/// A machine being updated.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Updated {
    /// Its name.
    pub node: String,
    /// Where it is.
    pub state: String,
    /// Why it was left, or failed.
    pub note: Option<String>,
}

/// An update being prepared.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Preparation {
    /// The version it goes to.
    pub version: String,
    /// `checking`, `backing_up`, `nodes`, `ready` or `failed`.
    pub phase: String,
    /// The machines.
    pub nodes: Vec<Updated>,
    /// Why it stopped.
    pub error: Option<String>,
}

/// `GET /v1/updates`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Updates {
    /// The version that runs.
    pub version: String,
    /// The last update prepared.
    pub preparation: Option<Preparation>,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Extensions {
    /// The plugins.
    pub plugins: Load<Plugins>,
    /// Those offered, once asked.
    pub offers: Load<Vec<Offer>>,
    /// The updates; nothing: this server does not prepare them.
    pub updates: Load<Option<Updates>>,
}

impl Dashboard {
    /// Asks for the plugins and the updates.
    pub(crate) fn ask_extensions(&mut self) {
        if !matches!(self.extensions.plugins, Load::Loaded(_)) {
            self.extensions.plugins = Load::Loading;
        }
        self.ask(Key::Plugins, "GET", "/v1/plugins".into(), None);
        self.ask(Key::Updates, "GET", "/v1/updates".into(), None);
    }

    /// The answers of this page.
    pub(crate) fn extensions_data(&mut self, key: &Key, answer: &Answer) {
        let page = &mut self.extensions;
        match key {
            Key::Plugins => renew(&mut page.plugins, answer),
            Key::Offers => renew(&mut page.offers, answer),
            Key::Updates => match answer {
                Err(Failure { status: 503, .. }) => page.updates = Load::Loaded(None),
                _ => renew(&mut page.updates, answer),
            },
            _ => {}
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Extensions")) {
        d.open(Screen::Extensions);
        return;
    }
    said(d, ui);
    updates(d, ui);
    ui.add_space(8.0);
    ui.label(RichText::new(t("Plugins")).strong());
    if loading(ui, &d.extensions.plugins) {
        return;
    }
    let Load::Loaded(all) = d.extensions.plugins.clone() else {
        return;
    };
    if let (false, Some(why)) = (all.ready, &all.why_not) {
        ui.label(RichText::new(why).color(muted()));
    }
    for plugin in &all.plugins {
        installed(d, ui, plugin);
    }
    for package in all.packages.iter().filter(|one| !one.installed) {
        waiting(d, ui, package);
    }
    offers(d, ui);
}

fn installed(d: &mut Dashboard, ui: &mut egui::Ui, plugin: &Plugin) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let on = plugin.status == "enabled";
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&plugin.name).strong());
            ui.label(RichText::new(&plugin.version).color(muted()));
            let color = if on { accent() } else { amber() };
            ui.label(RichText::new(tw(&plugin.status)).color(color));
        });
        ui.label(&plugin.summary);
        ui.label(
            RichText::new(plugin.permissions.join(", "))
                .small()
                .color(muted()),
        );
        if let Some(problem) = &plugin.problem {
            ui.label(RichText::new(problem).color(red()));
        }
        let path = format!("/v1/plugins/{}", encode(&plugin.name));
        ui.horizontal_wrapped(|ui| {
            let ready = !d.managing.sending;
            let (text, to) = if on {
                (t("Turn it off"), "disable")
            } else {
                (t("Turn it on"), "enable")
            };
            if ui.add_enabled(ready, egui::Button::new(text)).clicked() {
                d.manage("POST", format!("{path}/{to}"), None);
            }
            let id = format!("plugin {}", plugin.name);
            if sure(ui, &mut d.managing, &id, t("Remove")) {
                d.manage("DELETE", path.clone(), None);
            }
        });
    });
}

/// What it asks for is read before it is approved, and approved as read.
fn waiting(d: &mut Dashboard, ui: &mut egui::Ui, package: &Package) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let named = |text: &Option<String>| text.clone().unwrap_or_else(|| "?".into());
        let name = format!("{} {}", named(&package.name), named(&package.version));
        ui.label(RichText::new(name).strong());
        let by = fill(t("From {}"), &[&named(&package.publisher)]);
        ui.label(RichText::new(by).color(muted()));
        if let Some(problem) = &package.problem {
            ui.label(RichText::new(problem).color(red()));
            return;
        }
        ui.label(t("It asks for:"));
        for permission in &package.permissions {
            ui.label(RichText::new(format!("· {permission}")).monospace());
        }
        let Some(digest) = &package.digest else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            if sure(ui, &mut d.managing, digest, t("Install it")) {
                let body = serde_json::json!({
                    "digest": digest, "permissions": package.permissions,
                });
                d.manage("POST", "/v1/plugins".into(), Some(body));
            }
        });
    });
}

fn offers(d: &mut Dashboard, ui: &mut egui::Ui) {
    if matches!(d.extensions.offers, Load::NotAsked) {
        if ui.button(t("See those offered")).clicked() {
            d.extensions.offers = Load::Loading;
            d.ask(Key::Offers, "GET", "/v1/plugin-offers".into(), None);
        }
        return;
    }
    if loading(ui, &d.extensions.offers) {
        return;
    }
    let Load::Loaded(offers) = d.extensions.offers.clone() else {
        return;
    };
    if offers.is_empty() {
        ui.label(t("None is offered."));
    }
    for offer in &offers {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&offer.name).strong());
            let from = format!("{} · {}", offer.version, offer.publisher);
            ui.label(RichText::new(from).color(muted()));
            let ready = !d.managing.sending;
            let bring = egui::Button::new(t("Bring it here"));
            if ui.add_enabled(ready, bring).clicked() {
                let path = format!("/v1/plugin-offers/{}", encode(&offer.name));
                let body = serde_json::json!({ "version": offer.version });
                d.manage("POST", path, Some(body));
            }
        });
        ui.label(&offer.about);
    }
}

fn updates(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(Some(updates)) = &d.extensions.updates else {
        return;
    };
    ui.label(RichText::new(format!("HOSTRIX {}", updates.version)).strong());
    let Some(next) = &updates.preparation else {
        let text = t("No update was prepared. On the server: hostrix-agent --update");
        ui.label(RichText::new(text).color(muted()));
        return;
    };
    let color = match next.phase.as_str() {
        "failed" => red(),
        "ready" => accent(),
        _ => amber(),
    };
    let text = fill(t("Update to {}: {}"), &[&next.version, tw(&next.phase)]);
    ui.label(RichText::new(text).color(color));
    if let Some(error) = &next.error {
        ui.label(error);
    }
    for node in &next.nodes {
        let line = format!("· {}: {}", node.node, tw(&node.state));
        ui.label(line);
        if let Some(note) = &node.note {
            ui.label(RichText::new(note).small().color(muted()));
        }
    }
}
