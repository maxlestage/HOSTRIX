//! What waits for the answer of the person: repairs, recommendations and
//! measures of security, in one page, each answered in two taps.

use egui::RichText;
use serde::Deserialize;

use crate::advice::Order;
use crate::bills::money;
use crate::i18n::{fill, n, t, tw};
use crate::model::day_time;
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// Something that waits for an answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Approval {
    /// `repair`, `recommendation` or `measure`.
    pub kind: String,
    /// What would be done.
    pub action: String,
    /// What a scale would give.
    pub order: Option<Order>,
    /// What it is about.
    pub subject: String,
    /// Why it is asked.
    pub why: String,
    /// What was measured.
    pub evidence: Vec<String>,
    /// How sure it is, in percent.
    pub confidence: Option<i64>,
    /// `safe`, `interrupts`, `discards` or `destroys`.
    pub risk: String,
    /// What it changes to what is paid a month, in millionths.
    pub monthly_cost: Option<i64>,
    /// The currency.
    pub currency: Option<String>,
    /// How to go back.
    pub rollback: Option<String>,
    /// Until when it can be answered.
    pub expires_at: String,
    /// Where to answer.
    pub answer: String,
    /// What it holds for: sent back to approve it.
    pub conditions: Option<String>,
}

impl Approval {
    /// What approving does, in the language spoken.
    fn does(&self) -> String {
        if self.kind == "recommendation" {
            return crate::advice::does(self.order.as_ref());
        }
        does(&self.action)
    }
    fn risks(&self) -> (&'static str, bool) {
        match self.risk.as_str() {
            "safe" => (t("Nothing is cut"), false),
            "interrupts" => (t("It may cut what is being answered"), true),
            "discards" => (t("What it deletes does not come back"), true),
            _ => (t("What was written since may be lost"), true),
        }
    }
}

/// What a repair or a measure does, in the language spoken.
pub(crate) fn does(action: &str) -> String {
    let what = match action {
        "restore_routes" => n("Routes its domains again"),
        "renew" => n("Asks for the certificate again"),
        "back_up" => n("Backs the server up now"),
        "restart" => n("Starts it again"),
        "roll_back" => n("Goes back to the release before"),
        "rebuild" => n("Builds it again"),
        "quarantine" => n("Leaves it stopped until someone looks at it"),
        "clean_up" => n("Deletes old builds, images and caches"),
        "restore_database" => n("Puts back the last sound copy of the database"),
        "close_sessions" => n("Sign the account out everywhere"),
        "revoke_tokens" => n("Revoke its tokens"),
        "lock_account" => n("Lock the account"),
        other => return other.replace('_', " "),
    };
    t(what).to_owned()
}

/// Something HOSTRIX repaired, or tried to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Mended {
    /// What was wrong.
    pub subject: String,
    /// What it does.
    pub action: String,
    /// Where it is.
    pub state: String,
    /// When.
    pub created_at: String,
    /// Who allowed it; none: nobody had to.
    pub decided_by: Option<String>,
    /// What it did, or why it could not.
    pub outcome: Option<String>,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Approvals {
    /// What was repaired lately, the newest first.
    pub mended: Load<Vec<Mended>>,
    /// Those that wait.
    pub waiting: Load<Vec<Approval>>,
    /// The one being answered, by where to answer, and whether it is a yes.
    pub answering: Option<(String, bool)>,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Approvals {
    /// How many wait.
    pub(crate) fn count(&self) -> usize {
        match &self.waiting {
            Load::Loaded(all) => all.len(),
            _ => 0,
        }
    }
}

impl Dashboard {
    /// Asks for what waits; what is shown stays meanwhile.
    pub(crate) fn ask_approvals(&mut self) {
        if !matches!(self.approvals.waiting, Load::Loaded(_)) {
            self.approvals.waiting = Load::Loading;
        }
        self.ask(Key::Approvals, "GET", "/v1/approvals".into(), None);
    }

    /// Asks for what was repaired lately.
    pub(crate) fn ask_mended(&mut self) {
        self.ask(Key::Mended, "GET", "/v1/repairs?limit=20".into(), None);
    }

    /// Sends the answer given to `one`, as it was read.
    pub fn answer_approval(&mut self, one: &Approval) {
        let Some((path, yes)) = self.approvals.answering.clone() else {
            return;
        };
        // An address of this server, never another.
        if path != one.answer
            || !path.starts_with("/v1/")
            || std::mem::replace(&mut self.approvals.sending, true)
        {
            return;
        }
        self.said = None;
        let mut body = serde_json::json!({ "decision": if yes { "approve" } else { "refuse" } });
        if let (true, Some(conditions)) = (yes, &one.conditions) {
            body["conditions"] = conditions.clone().into();
        }
        self.ask(Key::ApprovalAnswered, "POST", path, Some(body.to_string()));
    }

    /// The answers of this page.
    pub(crate) fn approvals_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Approvals => self.approvals.waiting = parse(answer),
            Key::Mended => self.approvals.mended = parse(answer),
            Key::ApprovalAnswered => {
                self.approvals.sending = false;
                self.approvals.answering = None;
                self.said = Some(match answer {
                    Ok(_) => (true, t("Your answer was taken").to_owned()),
                    Err(failure) => (false, problem(failure)),
                });
                self.ask_approvals();
                self.ask_mended();
            }
            _ => {}
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("To approve")) {
        d.open(Screen::Approvals);
        return;
    }
    ui.label(RichText::new(t("Nothing is done until someone approves it.")).color(muted()));
    said(d, ui);
    if loading(ui, &d.approvals.waiting) {
        return;
    }
    let Load::Loaded(all) = d.approvals.waiting.clone() else {
        return;
    };
    if all.is_empty() {
        ui.label(t("Nothing waits for your answer."));
    }
    for one in &all {
        ui.add_space(6.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            card(d, ui, one);
        });
    }
    mended(d, ui);
}

/// What HOSTRIX did, nobody looking.
fn mended(d: &Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(all) = &d.approvals.mended else {
        return;
    };
    // What still waits is above.
    let all: Vec<&Mended> = all.iter().filter(|one| one.state != "asked").collect();
    if all.is_empty() {
        return;
    }
    ui.add_space(16.0);
    ui.label(RichText::new(t("What HOSTRIX repaired lately")).strong());
    for one in all {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(day_time(&one.created_at)).color(muted()));
            ui.label(&one.subject);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(does(&one.action)).strong());
            let color = match one.state.as_str() {
                "failed" | "impossible" => red(),
                "running" => amber(),
                "done" => accent(),
                _ => muted(),
            };
            ui.label(RichText::new(tw(&one.state)).color(color));
            if one.state == "done" && one.decided_by.is_none() {
                ui.label(RichText::new(t("by itself")).color(muted()));
            }
        });
        if let Some(outcome) = &one.outcome {
            ui.label(RichText::new(outcome).small().color(muted()));
        }
    }
}

fn card(d: &mut Dashboard, ui: &mut egui::Ui, one: &Approval) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&one.subject).strong());
        ui.label(RichText::new(tw(&one.kind)).small().color(muted()));
    });
    ui.label(RichText::new(one.does()).size(16.0).strong());
    ui.label(one.why.replace('_', " "));
    for seen in &one.evidence {
        ui.label(RichText::new(format!("· {seen}")).color(muted()));
    }
    if let Some(sure) = one.confidence {
        let sure = fill(t("{} % sure"), &[&sure.to_string()]);
        ui.label(RichText::new(sure).color(muted()));
    }
    let (risk, matters) = one.risks();
    let color = match one.risk.as_str() {
        "safe" => muted(),
        "interrupts" => amber(),
        _ => red(),
    };
    ui.label(RichText::new(risk).color(color));
    if let (Some(cost), Some(currency)) = (one.monthly_cost, &one.currency) {
        let sign = if cost > 0 { "+" } else { "" };
        let cost = format!("{sign}{}", money(cost, currency));
        ui.label(fill(t("{} a month, at most"), &[&cost]));
    }
    if let Some(back) = &one.rollback {
        ui.label(RichText::new(fill(t("To go back: {}"), &[back])).color(muted()));
    }
    let until = fill(t("Until {}"), &[&day_time(&one.expires_at)]);
    ui.label(RichText::new(until).color(muted()));
    let size = egui::vec2(120.0, 40.0);
    let chosen = d.approvals.answering.as_ref();
    let Some((_, yes)) = chosen.filter(|(path, _)| *path == one.answer) else {
        ui.horizontal_wrapped(|ui| {
            for (yes, text) in [(true, n("Approve")), (false, n("Refuse"))] {
                if ui.add(egui::Button::new(t(text)).min_size(size)).clicked() {
                    d.approvals.answering = Some((one.answer.clone(), yes));
                }
            }
        });
        return;
    };
    let yes = *yes;
    if yes && matters {
        ui.label(RichText::new(t("Sure?")).strong().color(color));
    }
    ui.horizontal_wrapped(|ui| {
        let text = if yes {
            t("Yes, approve")
        } else {
            t("Yes, refuse")
        };
        let sure = egui::Button::new(text).min_size(size);
        if ui.add_enabled(!d.approvals.sending, sure).clicked() {
            d.answer_approval(one);
        }
        if ui
            .add(egui::Button::new(t("Cancel")).min_size(size))
            .clicked()
        {
            d.approvals.answering = None;
        }
    });
}
