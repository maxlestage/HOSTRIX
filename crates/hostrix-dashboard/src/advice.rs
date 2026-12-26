//! What HOSTRIX recommends: why, how sure it is, what it costs and risks,
//! until when; a person approves it or not, and sees what it gave.

use egui::RichText;
use serde::Deserialize;

use crate::bills::money;
use crate::i18n::{fill, n, t, tw};
use crate::model::day_time;
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// What approving does.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Order {
    /// Runs it with these; those not said are left as they are.
    Scale {
        /// How many instances.
        instances: Option<u32>,
        /// The memory of one.
        memory_mib: Option<u64>,
        /// The CPU of one, in thousandths.
        cpu_millis: Option<u64>,
    },
    /// Places its instances again.
    Restart,
    /// Nothing: a person takes it up.
    #[serde(other)]
    Look,
}

/// Something recommended.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Recommendation {
    /// Its number.
    pub id: i64,
    /// What it is about: `oversized`, `growth`, `cost`…
    pub kind: String,
    /// Of what.
    pub subject: String,
    /// Why.
    pub cause: String,
    /// What was measured.
    pub evidence: Vec<String>,
    /// How sure it is, in percent.
    pub confidence: i64,
    /// What approving does.
    pub action: Option<Order>,
    /// What it holds for: sent back to approve it.
    pub conditions: String,
    /// `safe` or `interrupts`.
    pub risk: String,
    /// What it changes to what is paid a month, in millionths.
    pub monthly_cost: Option<i64>,
    /// The currency.
    pub currency: Option<String>,
    /// How to go back.
    pub rollback: String,
    /// Whether the person may answer it.
    pub answerable: bool,
    /// Where it is.
    pub state: String,
    /// Until when it can be approved.
    pub expires_at: String,
    /// When it was answered.
    pub decided_at: Option<String>,
    /// What was said then.
    pub note: Option<String>,
    /// How it ended.
    pub outcome: Option<String>,
    /// What it gave.
    pub result: Option<String>,
    /// How that is known.
    pub result_note: Option<String>,
}

impl Recommendation {
    /// What approving does, in the language spoken.
    pub(crate) fn does(&self) -> String {
        does(self.action.as_ref())
    }
}

/// What `order` does, in the language spoken.
pub(crate) fn does(order: Option<&Order>) -> String {
    match order {
        Some(Order::Scale {
            instances,
            memory_mib,
            cpu_millis,
        }) => {
            let given = [
                instances.map(|v| fill(t("{} instance(s)"), &[&v.to_string()])),
                memory_mib.map(|v| fill(t("{} MiB of memory each"), &[&v.to_string()])),
                cpu_millis.map(|v| fill(t("{} thousandths of a CPU each"), &[&v.to_string()])),
            ];
            let given: Vec<String> = given.into_iter().flatten().collect();
            fill(t("Runs it with {}"), &[&given.join(", ")])
        }
        Some(Order::Restart) => t("Places its instances again").to_owned(),
        _ => t("Does nothing by itself: you take it up").to_owned(),
    }
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Advice {
    /// Those found.
    pub found: Load<Vec<Recommendation>>,
    /// Whether those of before are shown too.
    pub all: bool,
    /// The one being answered, and whether it is a yes.
    pub answering: Option<(i64, bool)>,
    /// Why, as it is typed.
    pub note: String,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Advice {
    pub(crate) fn waiting(&self) -> bool {
        self.sending || matches!(self.found, Load::Loading)
    }
}

impl Dashboard {
    /// Asks for what is recommended.
    pub(crate) fn ask_advice(&mut self) {
        self.advice.found = Load::Loading;
        let state = if self.advice.all { "all" } else { "open" };
        let path = format!("/v1/recommendations?state={state}");
        self.ask(Key::Recommendations, "GET", path, None);
    }

    /// Sends the answer given to `one`, as it was read.
    pub fn answer_advice(&mut self, one: &Recommendation) {
        let Some((id, yes)) = self.advice.answering else {
            return;
        };
        if id != one.id || std::mem::replace(&mut self.advice.sending, true) {
            return;
        }
        self.said = None;
        let mut body = serde_json::json!({ "decision": if yes { "approve" } else { "refuse" } });
        if yes {
            body["conditions"] = one.conditions.clone().into();
        }
        let note = self.advice.note.trim();
        if !note.is_empty() {
            body["note"] = note.into();
        }
        let path = format!("/v1/recommendations/{id}");
        self.ask(
            Key::RecommendationAnswered,
            "POST",
            path,
            Some(body.to_string()),
        );
    }

    /// The answers of this page.
    pub(crate) fn advice_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Recommendations => self.advice.found = parse(answer),
            Key::RecommendationAnswered => {
                self.advice.sending = false;
                self.advice.answering = None;
                self.advice.note.clear();
                self.said = Some(match answer {
                    Ok(_) => (true, t("Your answer was taken").to_owned()),
                    Err(failure) => (false, problem(failure)),
                });
                // Refused because it changed: here is what it is now.
                self.ask_advice();
            }
            _ => {}
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Recommendations")) {
        d.open(Screen::Advice);
        return;
    }
    ui.label(RichText::new(t("Nothing is done until someone approves it.")).color(muted()));
    ui.horizontal_wrapped(|ui| {
        for (all, text) in [(false, n("To answer")), (true, n("With those of before"))] {
            let shown = d.advice.all == all;
            if ui.selectable_label(shown, t(text)).clicked() && !shown {
                d.advice.all = all;
                d.ask_advice();
            }
        }
    });
    said(d, ui);
    if loading(ui, &d.advice.found) {
        return;
    }
    let Load::Loaded(found) = d.advice.found.clone() else {
        return;
    };
    if found.is_empty() {
        ui.label(t("Nothing is recommended."));
    }
    for one in &found {
        ui.add_space(6.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            card(d, ui, one);
        });
    }
}

fn card(d: &mut Dashboard, ui: &mut egui::Ui, one: &Recommendation) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tw(&one.kind)).strong());
        ui.label(&one.subject);
        let color = match one.state.as_str() {
            "failed" => red(),
            "open" | "applying" => amber(),
            "done" => accent(),
            _ => muted(),
        };
        ui.label(RichText::new(tw(&one.state)).color(color));
    });
    ui.label(&one.cause);
    for seen in &one.evidence {
        ui.label(RichText::new(format!("· {seen}")).color(muted()));
    }
    let sure = fill(t("{} % sure"), &[&one.confidence.to_string()]);
    ui.label(RichText::new(sure).color(muted()));
    ui.label(RichText::new(one.does()).strong());
    let cut = one.risk != "safe";
    let risk = if cut {
        t("It may cut what is being answered")
    } else {
        t("Nothing is cut")
    };
    ui.label(RichText::new(risk).color(if cut { amber() } else { muted() }));
    if let (Some(cost), Some(currency)) = (one.monthly_cost, &one.currency) {
        let sign = if cost > 0 { "+" } else { "" };
        let cost = format!("{sign}{}", money(cost, currency));
        ui.label(fill(t("{} a month, at most"), &[&cost]));
    }
    let back = fill(t("To go back: {}"), &[&one.rollback]);
    ui.label(RichText::new(back).color(muted()));
    if one.state == "open" {
        let until = fill(t("Until {}"), &[&day_time(&one.expires_at)]);
        ui.label(RichText::new(until).color(muted()));
        answering(d, ui, one);
        return;
    }
    if let Some(at) = &one.decided_at {
        let at = fill(t("Answered on {} (UTC)"), &[&day_time(at)]);
        let note = one.note.as_ref().map(|note| format!(": {note}"));
        ui.label(at + &note.unwrap_or_default());
    }
    if let Some(outcome) = &one.outcome {
        ui.label(outcome);
    }
    if let Some(result) = &one.result {
        let color = match result.as_str() {
            "held" => accent(),
            "not_held" => red(),
            _ => muted(),
        };
        ui.label(RichText::new(tw(result)).strong().color(color));
        if let Some(note) = &one.result_note {
            ui.label(note);
        }
    }
}

/// Two taps: which answer, then sure, with why.
fn answering(d: &mut Dashboard, ui: &mut egui::Ui, one: &Recommendation) {
    if !one.answerable {
        let text = t("Your role does not let you answer it.");
        ui.label(RichText::new(text).color(muted()));
        return;
    }
    let Some((_, yes)) = d.advice.answering.filter(|(id, _)| *id == one.id) else {
        ui.horizontal_wrapped(|ui| {
            for (yes, text) in [(true, n("Approve")), (false, n("Refuse"))] {
                if ui.button(t(text)).clicked() {
                    d.advice.answering = Some((one.id, yes));
                    d.advice.note.clear();
                }
            }
        });
        return;
    };
    ui.label(t("Why (if you want to say it)"));
    ui.text_edit_singleline(&mut d.advice.note);
    ui.horizontal_wrapped(|ui| {
        let sure = egui::Button::new(if yes {
            t("Yes, approve")
        } else {
            t("Yes, refuse")
        });
        let ready = !d.advice.sending && d.advice.note.chars().count() <= 500;
        if ui.add_enabled(ready, sure).clicked() {
            d.answer_advice(one);
        }
        if ui.button(t("Cancel")).clicked() {
            d.advice.answering = None;
        }
    });
}
