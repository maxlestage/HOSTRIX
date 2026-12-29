//! The backups of an application: how they go, what would be lost, how
//! long it would take to be back, and making or checking one now. Bringing
//! its data back is in [`crate::restore`].

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t, tw};
use crate::model::{bytes, day_time};
use crate::ui::{accent, amber, loading, muted, red};
use crate::ui_pages::title;
use crate::{Answer, AppTab, Dashboard, Failure, Key, Load, Screen, parse, problem, uptime};

/// `GET /v1/apps/:id/backups`, what the page shows of it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Backups {
    /// How they go.
    pub health: String,
    /// Its policy.
    pub policy: Policy,
    /// The destinations of the server.
    pub destinations: Vec<String>,
    /// When the next one is due.
    pub next_at: Option<String>,
    /// Whether one is being made, or restored.
    pub running: bool,
    /// What went wrong.
    pub error: Option<String>,
    /// Those kept, the newest first.
    pub backups: Vec<Backup>,
    /// Those brought back, the newest first.
    #[serde(default)]
    pub restores: Vec<crate::restore::Restore>,
    /// The last control restores.
    #[serde(default)]
    pub checks: Vec<Check>,
}

/// How it is backed up.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Policy {
    /// Whether it is followed.
    pub enabled: bool,
    /// Hours between two.
    pub every_hours: i64,
    /// How many are kept.
    pub keep_last: i64,
    /// Of how many days, the last of each.
    pub keep_daily: i64,
    /// Of how many weeks.
    pub keep_weekly: i64,
    /// Of how many months.
    pub keep_monthly: i64,
    /// Where they go; none: everywhere.
    pub destinations: Vec<String>,
}

/// One that is kept.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Backup {
    /// Its name.
    pub name: String,
    /// When.
    pub taken_at: String,
    /// Its bytes.
    pub bytes: u64,
    /// Where it is.
    pub destinations: Vec<String>,
}

/// One restored aside.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Check {
    /// Where it was fetched from.
    pub destination: String,
    /// When.
    pub checked_at: String,
    /// `passed`, `failed` or `skipped`.
    pub outcome: String,
    /// Why not.
    pub error: Option<String>,
}

/// `GET /v1/apps/:id/recovery`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Recovery {
    /// What would be lost.
    pub rpo: Rpo,
    /// How long it would take.
    pub rto: Rto,
}

/// What would be lost.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rpo {
    /// The hours that may be.
    pub objective_hours: Option<i64>,
    /// Now, in seconds.
    pub now_secs: Option<i64>,
    /// At worst.
    pub worst_secs: Option<i64>,
    /// Whether it is within.
    pub met: Option<bool>,
}

/// How long a restore takes.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rto {
    /// The minutes it may take.
    pub objective_minutes: Option<i64>,
    /// The last one, in seconds.
    pub last_secs: Option<i64>,
    /// Whether it is within.
    pub met: Option<bool>,
}

/// What would be lost, in a line.
pub fn lost_line(rpo: &Rpo) -> String {
    let Some(now) = rpo.now_secs else {
        return t("No backup is known yet.").into();
    };
    let mut line = fill(
        t("Would be lost now: {} · at worst over 30 days: {}"),
        &[&uptime(now), &uptime(rpo.worst_secs.unwrap_or(now))],
    );
    if let Some(hours) = rpo.objective_hours {
        line.push_str(&fill(t(" · allowed: {} h"), &[&hours.to_string()]));
    }
    line
}

/// How long it would take to be back, in a line.
pub fn back_line(rto: &Rto) -> String {
    let mut line = match rto.last_secs {
        None => t("Time to be back: not measured yet").to_owned(),
        Some(secs) => fill(
            t("Time to be back: {}, at the last restore"),
            &[&uptime(secs)],
        ),
    };
    if let Some(minutes) = rto.objective_minutes {
        line.push_str(&fill(t(" · allowed: {} min"), &[&minutes.to_string()]));
    }
    line
}

/// The title of a state of the backups, and whether it is well.
fn health(state: &str) -> (&'static str, egui::Color32) {
    match state {
        "off" => (n("Held by the backups of the whole server only"), muted()),
        "empty" => (n("No volume: nothing to back up"), muted()),
        "waiting" => (n("The first one is to come"), muted()),
        "fine" => (n("Fine"), accent()),
        "partial" => (n("Not on every destination"), amber()),
        "late" => (n("Late"), red()),
        "broken" => (n("One that is kept does not restore"), red()),
        _ => (n("The last one failed"), red()),
    }
}

impl Dashboard {
    /// Asks the backups of `name`, and how far it is from its objectives.
    pub(crate) fn ask_backups(&mut self, name: &str) {
        self.backups_off = false;
        self.restoring = crate::restore::Form::default();
        self.backups = Load::Loading;
        self.ask(
            Key::Backups(name.to_owned()),
            "GET",
            format!("/v1/apps/{name}/backups"),
            None,
        );
        self.recovery = Load::Loading;
        self.ask(
            Key::Recovery(name.to_owned()),
            "GET",
            format!("/v1/apps/{name}/recovery"),
            None,
        );
    }

    /// Backs the application shown up now, or (`check`) restores its last
    /// backup aside.
    pub fn back_up(&mut self, check: bool) {
        let Screen::App(name) = self.screen.clone() else {
            return;
        };
        self.said = None;
        let (path, body) = if check {
            ("backups/check", Some("{}".to_owned()))
        } else {
            ("backups", None)
        };
        self.ask(
            Key::BackupAsked(name.clone(), check),
            "POST",
            format!("/v1/apps/{name}/{path}"),
            body,
        );
    }

    pub(crate) fn backups_data(&mut self, key: Key, answer: &Answer) {
        let here = |name: &str| self.screen == Screen::App(name.to_owned());
        match key {
            Key::Backups(name) if here(&name) => {
                self.backups_off = matches!(answer, Err(Failure { status: 503, .. }));
                self.backups = parse(answer);
            }
            Key::Recovery(name) if here(&name) => {
                self.recovery = match answer {
                    // Said by the backups already.
                    Err(Failure { status: 503, .. }) => Load::NotAsked,
                    _ => parse(answer),
                };
            }
            Key::BackupAsked(name, check) if here(&name) => {
                self.said = Some(match answer {
                    Err(failure) => (false, problem(failure)),
                    Ok(_) if !check => {
                        // How it goes is followed.
                        self.backups = parse(answer);
                        return;
                    }
                    Ok(_) => (
                        true,
                        t("The last one is being restored aside: refresh to see how it went.")
                            .into(),
                    ),
                });
            }
            _ => {}
        }
    }
}

/// The page of the backups.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Backups")) {
        d.open_tab(AppTab::Backups);
        return;
    }
    if d.backups_off {
        ui.label(RichText::new(t("The backups of this server go nowhere yet.")).color(amber()));
        if ui.button(t("Say where")).clicked() {
            d.open(Screen::Backups);
        }
        return;
    }
    if loading(ui, &d.backups) {
        return;
    }
    let Load::Loaded(known) = d.backups.clone() else {
        return;
    };
    crate::restore::follow(d, ui, &known);
    let (state, color) = health(&known.health);
    ui.label(RichText::new(t(state)).color(color).strong());
    if let Some(error) = &known.error {
        ui.label(RichText::new(error).color(color));
    }
    if known.policy.enabled {
        let to = if known.policy.destinations.is_empty() {
            &known.destinations
        } else {
            &known.policy.destinations
        };
        ui.label(fill(
            t("Every {} h, to {}"),
            &[&known.policy.every_hours.to_string(), &to.join(", ")],
        ));
    }
    if known.running {
        ui.label(RichText::new(t("One is being made, or restored.")).color(amber()));
    } else if let Some(next) = &known.next_at {
        ui.label(
            RichText::new(fill(t("The next one: {} (UTC)"), &[&day_time(next)])).color(muted()),
        );
    }
    crate::restore::last(ui, &known);
    if let Load::Loaded(recovery) = &d.recovery {
        ui.add_space(8.0);
        for (line, met) in [
            (lost_line(&recovery.rpo), recovery.rpo.met),
            (back_line(&recovery.rto), recovery.rto.met),
        ] {
            let text = RichText::new(line);
            ui.label(match met {
                Some(false) => text.color(red()),
                Some(true) => text.color(accent()),
                None => text,
            });
        }
    }
    ui.add_space(8.0);
    let mut asked = None;
    ui.horizontal_wrapped(|ui| {
        let ready = known.health != "empty" && !known.running;
        if ui
            .add_enabled(ready, egui::Button::new(t("Back up now")))
            .clicked()
        {
            asked = Some(false);
        }
        if ui
            .add_enabled(
                !known.backups.is_empty(),
                egui::Button::new(t("Check the last one")),
            )
            .clicked()
        {
            asked = Some(true);
        }
    });
    if let Some(check) = asked {
        d.back_up(check);
    }
    if let Some(check) = known.checks.first() {
        let line = fill(
            t("Checked {} (UTC), from {}: {}"),
            &[
                &day_time(&check.checked_at),
                &check.destination,
                tw(&check.outcome),
            ],
        );
        ui.label(RichText::new(line).color(match check.outcome.as_str() {
            "passed" => muted(),
            "failed" => red(),
            _ => amber(),
        }));
    }
    ui.add_space(8.0);
    for backup in &known.backups {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(day_time(&backup.taken_at)).strong());
                ui.label(bytes(backup.bytes));
                ui.label(RichText::new(backup.destinations.join(", ")).color(muted()));
            });
            ui.label(
                RichText::new(&backup.name)
                    .monospace()
                    .small()
                    .color(muted()),
            );
        });
    }
    crate::restore::part(d, ui, &known);
    ui.add_space(8.0);
    crate::restore::policy(d, ui, &known);
}
