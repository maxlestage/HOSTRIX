//! How an application is backed up, and bringing its data back: both
//! decided from its page of the backups.

use egui::RichText;
use serde::Deserialize;

use crate::backups::Backups;
use crate::i18n::{fill, t};
use crate::model::{bytes, day_time};
use crate::ui::{accent, amber, loading, muted, red};
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem, uptime};

/// The hours proposed between two.
const EVERY: [i64; 5] = [1, 6, 12, 24, 168];

/// One its volumes can be brought back from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Restorable {
    /// Its name.
    pub name: String,
    /// When it was taken.
    pub taken_at: String,
    /// Its bytes.
    pub bytes: u64,
    /// Whether it is one of the whole server.
    pub server: bool,
}

/// One that was brought back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Restore {
    /// The backup.
    pub backup: String,
    /// The one made just before, of what it replaced.
    pub before: Option<String>,
    /// When.
    pub started_at: String,
    /// How long it took.
    pub took_secs: i64,
    /// Why it did not.
    pub error: Option<String>,
}

/// What is typed and chosen on the page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Form {
    /// Those it can be brought back from, once asked.
    pub from: Load<Vec<Restorable>>,
    /// The one chosen.
    pub chosen: Option<Restorable>,
    /// The name of the application, again.
    pub name: String,
    /// The policy being decided.
    pub policy: Option<Policy>,
    /// Whether an answer is awaited.
    pub sending: bool,
    /// When how it goes was asked.
    asked_at: f64,
}

/// A policy, as it is typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// Whether it has one of its own.
    pub enabled: bool,
    /// Hours between two.
    pub every_hours: i64,
    /// How many are kept: the last, of the days, weeks and months.
    pub keep: [String; 4],
    /// Where they go; none: everywhere.
    pub destinations: Vec<String>,
}

impl Policy {
    fn of(policy: &crate::backups::Policy) -> Policy {
        let keep = [
            policy.keep_last,
            policy.keep_daily,
            policy.keep_weekly,
            policy.keep_monthly,
        ];
        Policy {
            enabled: policy.enabled,
            every_hours: policy.every_hours,
            keep: keep.map(|kept| kept.to_string()),
            destinations: policy.destinations.clone(),
        }
    }

    /// As the server takes it; `None` while it is not one.
    fn body(&self) -> Option<serde_json::Value> {
        let mut kept = [0_i64; 4];
        let most = [500, 366, 260, 120];
        for (at, typed) in self.keep.iter().enumerate() {
            let one = typed.trim().parse().ok()?;
            let least = i64::from(at == 0);
            if !(least..=most[at]).contains(&one) {
                return None;
            }
            kept[at] = one;
        }
        Some(serde_json::json!({
            "enabled": self.enabled,
            "every_hours": self.every_hours,
            "keep_last": kept[0],
            "keep_daily": kept[1],
            "keep_weekly": kept[2],
            "keep_monthly": kept[3],
            "destinations": self.destinations,
        }))
    }
}

impl Dashboard {
    /// Asks what the data of the application shown can be brought back from.
    pub fn ask_restorable(&mut self) {
        let Screen::App(name) = self.screen.clone() else {
            return;
        };
        self.restoring.from = Load::Loading;
        let path = format!("/v1/apps/{name}/backups/restorable");
        self.ask(Key::Restorable(name), "GET", path, None);
    }

    /// Brings back the one chosen.
    pub fn restore_app(&mut self) {
        let (Screen::App(name), Some(chosen)) = (self.screen.clone(), &self.restoring.chosen)
        else {
            return;
        };
        let body = serde_json::json!({ "backup": chosen.name, "confirm": name }).to_string();
        self.said = None;
        self.restoring.sending = true;
        let path = format!("/v1/apps/{name}/backups/restore");
        self.ask(Key::RestoreAsked(name), "POST", path, Some(body));
    }

    /// Follows the policy typed from now on.
    pub fn decide_backups(&mut self) {
        let Screen::App(name) = self.screen.clone() else {
            return;
        };
        let policy = self.restoring.policy.as_ref();
        let Some(body) = policy.and_then(Policy::body) else {
            return;
        };
        self.said = None;
        self.restoring.sending = true;
        let path = format!("/v1/apps/{name}/backups");
        self.ask(Key::PolicyAsked(name), "PUT", path, Some(body.to_string()));
    }

    pub(crate) fn restoring_data(&mut self, key: &Key, answer: &Answer) {
        let here = |name: &String| self.screen == Screen::App(name.clone());
        match key {
            Key::Restorable(name) if here(name) => self.restoring.from = parse(answer),
            Key::RestoreAsked(name) | Key::PolicyAsked(name) if here(name) => {
                self.restoring.sending = false;
                match answer {
                    Ok(_) => {
                        self.restoring = Form::default();
                        self.backups = parse(answer);
                        if matches!(key, Key::PolicyAsked(_)) {
                            self.said = Some((true, t("Done.").to_owned()));
                        }
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            _ => {}
        }
    }
}

/// Asks how it goes, again and again, while one is made or restored.
pub(crate) fn follow(d: &mut Dashboard, ui: &egui::Ui, known: &Backups) {
    if !known.running {
        return;
    }
    let now = ui.input(|i| i.time);
    if now - d.restoring.asked_at > 2.0
        && let Screen::App(name) = d.screen.clone()
    {
        d.restoring.asked_at = now;
        let path = format!("/v1/apps/{name}/backups");
        d.ask(Key::Backups(name), "GET", path, None);
    }
    let after = std::time::Duration::from_secs(1);
    ui.ctx().request_repaint_after(after);
}

/// How the last restore went.
pub(crate) fn last(ui: &mut egui::Ui, known: &Backups) {
    let Some(last) = known.restores.first().filter(|_| !known.running) else {
        return;
    };
    let when = day_time(&last.started_at);
    if let Some(error) = &last.error {
        let text = fill(
            t("Not brought back, {} (UTC): {}. Its data is as it was."),
            &[&when, error],
        );
        ui.label(RichText::new(text).color(red()));
        return;
    }
    let text = fill(
        t("Brought back {} (UTC), in {}."),
        &[&when, &uptime(last.took_secs)],
    );
    ui.label(RichText::new(text).color(accent()));
    if last.before.is_some() {
        let text = t("What it had just before is kept too, among those below.");
        ui.label(RichText::new(text).small().color(muted()));
    }
}

/// Bringing its data back.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui, known: &Backups) {
    ui.add_space(8.0);
    ui.label(RichText::new(t("Bring its data back")).strong());
    if known.running {
        ui.label(RichText::new(t("Once this one is over.")).color(muted()));
        return;
    }
    if let Some(chosen) = d.restoring.chosen.clone() {
        confirm(d, ui, &chosen);
        return;
    }
    if matches!(d.restoring.from, Load::NotAsked) {
        if ui.button(t("Choose from when")).clicked() {
            d.ask_restorable();
        }
        return;
    }
    if loading(ui, &d.restoring.from) {
        return;
    }
    let Load::Loaded(from) = d.restoring.from.clone() else {
        return;
    };
    if from.is_empty() {
        ui.label(RichText::new(t("No backup holds its data yet.")).color(amber()));
    }
    for one in from {
        ui.horizontal_wrapped(|ui| {
            if ui.button(day_time(&one.taken_at)).clicked() {
                d.restoring.chosen = Some(one.clone());
            }
            ui.label(RichText::new(bytes(one.bytes)).color(muted()));
            if one.server {
                ui.label(RichText::new(t("of the whole server")).color(muted()));
            }
        });
    }
}

/// The last question before its data is replaced.
fn confirm(d: &mut Dashboard, ui: &mut egui::Ui, chosen: &Restorable) {
    let Screen::App(name) = d.screen.clone() else {
        return;
    };
    let text = fill(
        t(
            "Its data goes back to what it was on {} (UTC), and it starts again. What it has now is backed up first: without that, nothing changes. Type its name:",
        ),
        &[&day_time(&chosen.taken_at)],
    );
    ui.label(RichText::new(text).color(amber()));
    let typed = crate::ui::field(&mut d.restoring.name);
    ui.add(typed.hint_text(&name).desired_width(200.0));
    ui.horizontal_wrapped(|ui| {
        let ready = d.restoring.name.trim() == name && !d.restoring.sending;
        let go = egui::Button::new(t("Bring it back"));
        if ui.add_enabled(ready, go).clicked() {
            d.restore_app();
        }
        if ui.button(t("Cancel")).clicked() {
            d.restoring.chosen = None;
            d.restoring.name.clear();
        }
    });
}

/// How often it is backed up, and what is kept.
pub(crate) fn policy(d: &mut Dashboard, ui: &mut egui::Ui, known: &Backups) {
    ui.collapsing(t("How often, how long"), |ui| {
        let form = &mut d.restoring;
        let now = Policy::of(&known.policy);
        let mut typed = form.policy.clone().unwrap_or_else(|| now.clone());
        let own = t("Backups of its own");
        ui.checkbox(&mut typed.enabled, own);
        if !typed.enabled {
            let text = t("Those of the whole server hold its data already, at their own pace.");
            ui.label(RichText::new(text).small().color(muted()));
        }
        if typed.enabled {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("Every"));
                let mut every = EVERY.to_vec();
                if !every.contains(&now.every_hours) {
                    every.push(now.every_hours);
                }
                for hours in every {
                    let text = match hours {
                        168 => t("week").to_owned(),
                        24 => t("day").to_owned(),
                        _ => format!("{hours} h"),
                    };
                    ui.selectable_value(&mut typed.every_hours, hours, text);
                }
            });
            ui.label(t(
                "Kept: the last ones, then the last of each day, week and month",
            ));
            ui.horizontal_wrapped(|ui| {
                let what = [t("Last ones"), t("Days"), t("Weeks"), t("Months")];
                for (what, kept) in what.into_iter().zip(&mut typed.keep) {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(what).small().color(muted()));
                        ui.add(
                            crate::ui::field(kept)
                                .id_salt(("kept", what))
                                .desired_width(48.0),
                        );
                    });
                }
            });
            if known.destinations.len() > 1 {
                ui.label(t("Where: everywhere when none is chosen"));
                for place in &known.destinations {
                    let mut there = typed.destinations.contains(place);
                    if ui.checkbox(&mut there, place).changed() {
                        typed.destinations.retain(|one| one != place);
                        if there {
                            typed.destinations.push(place.clone());
                        }
                    }
                }
            }
        }
        let ready = typed != now && typed.body().is_some() && !form.sending;
        form.policy = Some(typed);
        if ui
            .add_enabled(ready, egui::Button::new(t("Keep this")))
            .clicked()
        {
            d.decide_backups();
        }
    });
}
