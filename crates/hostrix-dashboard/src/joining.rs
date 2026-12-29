//! Another machine for the applications: a line to run on it, once, makes it
//! a node of this server.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::ui::{accent, amber, muted};
use crate::{Answer, Dashboard, Key, Load, problem, supply};

const PATH: &str = "/v1/nodes/invitations";
/// How long between two looks at the nodes while one is awaited, in seconds.
const AGAIN: f64 = 3.0;

/// The machine being added.
#[derive(Debug, Clone, Default)]
pub struct Form {
    /// Its name.
    pub name: String,
    /// Whether it may hold copies of the databases.
    pub databases: bool,
    /// Whether the line is being asked.
    pub sending: bool,
    /// The machine awaited, and the line to run on it.
    pub line: Option<(String, String)>,
    asked_at: f64,
}

/// What the server answers.
#[derive(Deserialize)]
struct Line {
    command: String,
}

/// Whether `name` may be that of a node.
fn is_name(name: &str) -> bool {
    let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=63).contains(&name.len())
        && name.chars().all(fine)
        && !name.starts_with('-')
        && !name.ends_with('-')
}

impl Dashboard {
    /// Asks for the line that adds the machine typed.
    pub fn invite_node(&mut self) {
        let form = &mut self.joining;
        let name = form.name.trim();
        if form.sending || !is_name(name) {
            return;
        }
        let body = serde_json::json!({ "name": name, "databases": form.databases });
        form.sending = true;
        self.said = None;
        self.ask(Key::Invited, "POST", PATH.into(), Some(body.to_string()));
    }

    pub(crate) fn joining_data(&mut self, answer: &Answer) {
        self.joining.sending = false;
        match answer {
            Err(failure) => self.said = Some((false, problem(failure))),
            Ok(body) => {
                if let Ok(line) = serde_json::from_str::<Line>(body) {
                    let name = self.joining.name.trim().to_owned();
                    self.joining.line = Some((name, line.command));
                }
            }
        }
    }

    /// Whether the machine awaited is there.
    fn joined(&self) -> bool {
        let Some((name, _)) = &self.joining.line else {
            return false;
        };
        matches!(&self.nodes, Load::Loaded(all)
            if all.iter().any(|node| node.name == *name && node.state == "online"))
    }
}

/// The part of the page of the nodes that adds one, and has some or not.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    // It starts again with it, or is not known to have nodes yet.
    if d.supply.coming.is_some() || !d.has("cluster") {
        let how = t("Who may change the settings of this server can turn it on here.");
        supply::part(d, ui, "cluster", how);
        return;
    }
    if d.joined() {
        let name = d.joining.line.take().unwrap_or_default().0;
        d.joining = Form::default();
        d.said = Some((true, fill(t("{} is there."), &[&name])));
    }
    if let Some((name, line)) = d.joining.line.clone() {
        awaited(d, ui, &name, &line);
        return;
    }
    ui.collapsing(t("Add a machine"), |ui| {
        let text = t(
            "Another server, new, with the same kind of processor. It opens no port: it calls this one.",
        );
        ui.label(RichText::new(text).small().color(muted()));
        ui.label(t("Its name"));
        let form = &mut d.joining;
        ui.add(egui::TextEdit::singleline(&mut form.name).hint_text("paris-1"));
        ui.checkbox(&mut form.databases, t("Copies of the databases too"));
        let ready = is_name(form.name.trim()) && !form.sending;
        let give = egui::Button::new(t("Give me the line"));
        if ui.add_enabled(ready, give).clicked() {
            d.invite_node();
        }
    });
    ui.collapsing(t("No longer have nodes"), |ui| {
        supply::part(d, ui, "cluster", "");
    });
}

/// The line to run on the machine, until it is there.
fn awaited(d: &mut Dashboard, ui: &mut egui::Ui, name: &str, line: &str) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = fill(
            t(
                "Run this line on the machine that will be {}, as root: in the console of its provider, or as its start-up script when it is made. It works once, within an hour: keep it for yourself.",
            ),
            &[name],
        );
        ui.label(RichText::new(text).color(accent()));
        ui.add(egui::Label::new(RichText::new(line).monospace().small()).wrap());
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(line.to_owned());
            }
            if ui.button(t("Cancel")).clicked() {
                d.joining.line = None;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(RichText::new(t("Waiting for it…")).color(amber()));
        });
    });
    let now = ui.input(|i| i.time);
    if now - d.joining.asked_at > AGAIN {
        d.joining.asked_at = now;
        d.ask(Key::Nodes, "GET", "/v1/nodes".into(), None);
    }
    let after = std::time::Duration::from_secs(1);
    ui.ctx().request_repaint_after(after);
}
