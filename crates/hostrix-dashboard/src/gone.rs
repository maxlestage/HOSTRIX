//! What the applications deleted had in their volumes: set aside for a
//! while, given to another application or deleted for good.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::manage::{renew, sure};
use crate::model::{bytes, day_time, encode};
use crate::settings::Volume;
use crate::ui::muted;
use crate::{Answer, Dashboard, Key, Load};

const PATH: &str = "/v1/volumes/deleted";

/// One of `GET /v1/volumes/deleted`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Gone {
    /// What it is asked for by.
    pub id: String,
    /// The name of the application.
    pub name: String,
    /// When it was deleted.
    pub deleted_at: String,
    /// When they go; none: never.
    pub until: Option<String>,
    /// Its volumes.
    pub volumes: Vec<Volume>,
}

impl Gone {
    /// What they are and until when, in a line.
    fn told(&self) -> String {
        let names: Vec<&str> = self.volumes.iter().map(|v| v.name.as_str()).collect();
        let held = bytes(self.volumes.iter().map(|v| v.bytes).sum());
        let until = match &self.until {
            Some(until) => fill(t("kept until {} (UTC)"), &[&day_time(until)]),
            None => t("kept until you delete them").to_owned(),
        };
        format!("{} · {held} · {until}", names.join(", "))
    }
}

/// The part of the page.
#[derive(Debug, Clone, Default)]
pub struct Aside {
    /// What is set aside.
    pub all: Load<Vec<Gone>>,
    /// The one being given, and the application typed.
    pub giving: Option<(String, String)>,
}

impl Dashboard {
    /// Asks what is set aside.
    pub(crate) fn ask_gone(&mut self) {
        self.ask(Key::Gone, "GET", PATH.into(), None);
    }

    pub(crate) fn gone_data(&mut self, answer: &Answer) {
        renew(&mut self.gone.all, answer);
    }

    /// Gives what is set aside as `id` to the application `app`.
    pub fn give_gone(&mut self, id: &str, app: &str) {
        let body = serde_json::json!({ "app": app.trim() });
        let path = format!("{PATH}/{}/give", encode(id));
        self.gone.giving = None;
        self.manage("POST", path, Some(body));
    }
}

/// On the page of the backups: all of them. Nothing when there is none, or
/// when who looks may not have them.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(all) = d.gone.all.clone() else {
        return;
    };
    if all.is_empty() {
        return;
    }
    ui.add_space(16.0);
    ui.label(RichText::new(t("Data of the applications deleted")).strong());
    for one in &all {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(&one.name).strong());
            let when = fill(t("Deleted {} (UTC)"), &[&day_time(&one.deleted_at)]);
            ui.label(RichText::new(when).color(muted()));
            ui.label(one.told());
            match &mut d.gone.giving {
                Some((id, app)) if *id == one.id => {
                    ui.label(t(
                        "The application takes them and starts again. What it had under the same names is set aside in their place.",
                    ));
                    let width = ui.available_width().min(280.0);
                    let name = crate::ui::field(app).hint_text(t("name"));
                    ui.add(name.desired_width(width));
                    let (id, app) = (id.clone(), app.clone());
                    ui.horizontal_wrapped(|ui| {
                        let ready = !app.trim().is_empty() && !d.managing.sending;
                        let give = egui::Button::new(t("Give them"));
                        if ui.add_enabled(ready, give).clicked() {
                            d.give_gone(&id, &app);
                        }
                        if ui.button(t("Cancel")).clicked() {
                            d.gone.giving = None;
                        }
                    });
                }
                _ => {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(t("Give them to an application")).clicked() {
                            d.gone.giving = Some((one.id.clone(), one.name.clone()));
                        }
                        if sure(ui, &mut d.managing, &one.id, t("Delete")) {
                            let path = format!("{PATH}/{}", encode(&one.id));
                            d.manage("DELETE", path, None);
                        }
                    });
                }
            }
        });
    }
}

/// On the page of an application: those of one that had its name.
pub(crate) fn of_the_same_name(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(all) = &d.gone.all else {
        return;
    };
    for one in all.clone().iter().filter(|one| one.name == app) {
        ui.add_space(8.0);
        let text = t("Data of an application of this name, deleted {} (UTC):");
        ui.label(fill(text, &[&day_time(&one.deleted_at)]));
        ui.label(RichText::new(one.told()).color(muted()));
        ui.horizontal_wrapped(|ui| {
            if sure(ui, &mut d.managing, &one.id, t("Take them back")) {
                d.give_gone(&one.id, app);
            }
        });
    }
}

/// A volume that no running release has: it may be deleted.
pub(crate) fn unused(d: &mut Dashboard, ui: &mut egui::Ui, app: &str, volume: &Volume) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(t("Nothing that runs uses it.")).color(muted()));
        let id = format!("volume {}", volume.name);
        if sure(ui, &mut d.managing, &id, t("Delete it and its data")) {
            let volume = encode(&volume.name);
            let path = format!("/v1/apps/{app}/volumes/{volume}");
            d.manage("DELETE", path, None);
        }
    });
}
