//! One incident, whole: what was seen, who sees to it, what was said of it
//! and done about it.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t, tw};
use crate::model::{self, day_time};
use crate::ui::{accent, amber, level_color, loading, muted, said};
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// How it was, at some time.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Moment {
    /// When.
    pub at: String,
    /// How bad.
    pub level: String,
    /// What was seen.
    pub message: String,
}

/// What a person did, or said, of it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Note {
    /// When.
    pub at: String,
    /// Who; nobody when the account is gone.
    pub by_name: Option<String>,
    /// `take`, `release` or `note`.
    pub kind: String,
    /// What they said.
    pub text: String,
}

/// A repair of it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Repair {
    /// What it does.
    pub action: String,
    /// Where it is.
    pub state: String,
    /// When it was made, or asked.
    pub created_at: String,
    /// What it did.
    pub outcome: Option<String>,
}

/// An incident, whole.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Whole {
    /// What the list says of it.
    #[serde(flatten)]
    pub incident: model::Incident,
    /// How it changed.
    pub timeline: Vec<Moment>,
    /// The last lines of the application when it began.
    pub logs: Vec<String>,
    /// What HOSTRIX did about it.
    pub repairs: Vec<Repair>,
    /// What people did, and said.
    #[serde(default)]
    pub notes: Vec<Note>,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    /// The incident.
    pub whole: Load<Whole>,
    /// What is typed.
    pub text: String,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Dashboard {
    pub(crate) fn ask_incident(&mut self, id: i64) {
        self.incident = Shown {
            whole: Load::Loading,
            ..Shown::default()
        };
        self.ask(
            Key::Incident(id),
            "GET",
            format!("/v1/incidents/{id}"),
            None,
        );
    }

    /// Sees to the incident shown (`take`), no longer does (`release`), or
    /// says what is typed of it (`note`).
    pub fn act_on_incident(&mut self, action: &'static str) {
        let Screen::Incident(id) = self.screen else {
            return;
        };
        if std::mem::replace(&mut self.incident.sending, true) {
            return;
        }
        self.said = None;
        let body = serde_json::json!({ "action": action, "text": self.incident.text.trim() });
        let path = format!("/v1/incidents/{id}");
        self.ask(Key::IncidentActed(id), "POST", path, Some(body.to_string()));
    }

    /// The answers of this page.
    pub(crate) fn incident_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Incident(id) if self.screen == Screen::Incident(*id) => {
                self.incident.whole = parse(answer);
            }
            Key::IncidentActed(id) => {
                self.incident.sending = false;
                match answer {
                    Err(failure) => self.said = Some((false, problem(failure))),
                    Ok(_) if self.screen == Screen::Incident(*id) => {
                        self.incident.text.clear();
                        self.incident.whole = parse(answer);
                    }
                    Ok(_) => {}
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui, id: i64) {
    if ui.button(format!("← {}", t("Alerts"))).clicked() {
        d.open(Screen::Alerts);
        return;
    }
    said(d, ui);
    if loading(ui, &d.incident.whole) {
        return;
    }
    let Load::Loaded(whole) = d.incident.whole.clone() else {
        return;
    };
    let one = &whole.incident;
    ui.label(RichText::new(&one.subject).size(20.0).strong());
    let open = one.ended_at.is_none();
    let color = if open {
        level_color(&one.level)
    } else {
        muted()
    };
    let lasted = match one.lasted_secs {
        Some(secs) => fill(t("lasted {}"), &[&crate::uptime(secs)]),
        None => t("going on").to_owned(),
    };
    let began = fill(t("Began {} (UTC)"), &[&day_time(&one.started_at)]);
    ui.label(RichText::new(format!("{lasted} · {began}")).color(color));
    ui.label(&one.message);
    if let Some(how) = &one.how {
        let ended = fill(t("Ended: {}"), &[tw(how)]);
        let outcome = one.outcome.as_ref().map(|text| format!(" · {text}"));
        ui.label(ended + &outcome.unwrap_or_default());
    }
    ui.add_space(8.0);
    seeing_to_it(d, ui, one, id);
    for note in &whole.notes {
        let who = note.by_name.as_deref().unwrap_or(t("someone who left"));
        let did = match note.kind.as_str() {
            "take" => t("{} sees to it"),
            "release" => t("{} no longer sees to it"),
            _ => "{}",
        };
        let did = fill(did, &[who]);
        let line = format!("{} · {did}", day_time(&note.at));
        ui.label(RichText::new(line).small().color(muted()));
        if !note.text.is_empty() {
            ui.label(&note.text);
        }
    }
    if !whole.repairs.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new(t("What HOSTRIX did")).strong());
        for repair in &whole.repairs {
            let what = crate::approvals::does(&repair.action);
            let line = format!("{} · {what}", day_time(&repair.created_at));
            ui.label(format!("{line} · {}", tw(&repair.state)));
            if let Some(outcome) = &repair.outcome {
                ui.label(RichText::new(outcome).color(muted()));
            }
        }
    }
    if !whole.timeline.is_empty() {
        ui.add_space(8.0);
        ui.collapsing(t("How it changed"), |ui| {
            for seen in &whole.timeline {
                let color = level_color(&seen.level);
                ui.label(RichText::new(day_time(&seen.at)).small().color(color));
                ui.label(&seen.message);
            }
        });
    }
    if !whole.logs.is_empty() {
        ui.collapsing(t("The last lines before it"), |ui| {
            for line in &whole.logs {
                ui.add(egui::Label::new(RichText::new(line).monospace().small()).wrap());
            }
        });
    }
}

fn seeing_to_it(d: &mut Dashboard, ui: &mut egui::Ui, one: &model::Incident, _id: i64) {
    let open = one.ended_at.is_none();
    if open {
        match &one.taken_by {
            Some(_) => {
                let who = one.taken_by_name.as_deref().unwrap_or("?");
                let text = fill(t("{} sees to it"), &[who]);
                ui.label(RichText::new(text).strong().color(accent()));
            }
            None => {
                let text = t("Nobody sees to it yet");
                ui.label(RichText::new(text).strong().color(amber()));
            }
        }
    }
    let width = ui.available_width();
    ui.add(
        egui::TextEdit::multiline(&mut d.incident.text)
            .hint_text(t("What you found, or are going to do"))
            .desired_rows(2)
            .desired_width(width),
    );
    let said = !d.incident.text.trim().is_empty();
    let ready = !d.incident.sending && d.incident.text.chars().count() <= 2000;
    ui.horizontal_wrapped(|ui| {
        let mut button = |action: &'static str, text: &'static str, enabled: bool| {
            let button = egui::Button::new(t(text)).min_size(egui::vec2(96.0, 40.0));
            if ui.add_enabled(ready && enabled, button).clicked() {
                d.act_on_incident(action);
            }
        };
        if open && one.taken_by.is_none() {
            button("take", n("I see to it"), true);
        } else if open {
            button("release", n("Free it"), true);
        }
        button("note", n("Add a note"), said);
    });
}
