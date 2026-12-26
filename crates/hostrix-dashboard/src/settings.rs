//! What an application needs, follows and keeps: what it asks for, its
//! instances added by themselves, its canary, its previews, its volumes,
//! and its end.

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, n, t, tw};
use crate::manage::{renew, sure};
use crate::model::{day_time, encode};
use crate::ui::{accent, amber, level_color, loading, muted, red};
use crate::{Answer, Dashboard, Key, Load};

/// When instances are added and removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Autoscale {
    /// Whether they are.
    pub enabled: bool,
    /// One more above this CPU.
    pub cpu_high_percent: u32,
    /// One less below this one.
    pub cpu_low_percent: u32,
    /// Above it for how long.
    pub out_after_secs: u32,
    /// Below it for how long.
    pub in_after_secs: u32,
    /// Nothing for how long after a change.
    pub cooldown_secs: u32,
}

/// A release that takes a part of the traffic.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Canary {
    /// Its version.
    pub version: i64,
    /// Its part.
    pub percent: u32,
    /// The requests it had.
    pub requests: u64,
    /// Those that failed.
    pub errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CanaryState {
    canary: Option<Canary>,
}

/// What was decided of a need.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Decision {
    /// `accepted`, `modified` or `refused`.
    pub choice: String,
}

/// Something the application asks for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Need {
    /// Its key (`env.NAME`).
    pub key: String,
    /// Why.
    pub reason: String,
    /// What is proposed.
    pub value: String,
    /// Whether it fails without it.
    pub required: bool,
    /// What was decided.
    pub decision: Option<Decision>,
}

/// `GET /v1/apps/:id/needs`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Needs {
    /// What it asks for.
    pub items: Vec<Need>,
}

/// The preview of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Preview {
    /// The pull request.
    pub number: i64,
    /// Its branch.
    pub head_branch: String,
    /// How it is.
    pub health: String,
    /// Where.
    pub url: Option<String>,
    /// Until when.
    pub expires_at: String,
}

/// A volume.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Volume {
    /// Its name.
    pub name: String,
    /// What it holds.
    pub bytes: u64,
}

/// What it may keep.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Quota {
    /// `fine`, `near` or `over`.
    pub level: String,
    /// At most.
    pub quota: u64,
    /// What it has.
    pub used: u64,
}

/// `GET /v1/apps/:id/volumes`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Volumes {
    /// What it may keep.
    pub quota: Quota,
    /// Its volumes.
    pub volumes: Vec<Volume>,
}

/// The tab.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// When instances are added, as the server has it.
    pub autoscale: Load<Autoscale>,
    /// The same, being changed.
    pub changed: Option<Autoscale>,
    /// Its canary.
    pub canary: Load<Option<Canary>>,
    /// What it asks for.
    pub needs: Load<Needs>,
    /// Its previews.
    pub previews: Load<Vec<Preview>>,
    /// Its volumes.
    pub volumes: Load<Volumes>,
    /// Its name typed, to delete it.
    pub name: String,
}

/// What is asked for this tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Autoscale,
    Canary,
    Needs,
    Previews,
    Volumes,
}

impl Dashboard {
    /// Asks for what the tab shows.
    pub(crate) fn ask_settings(&mut self, app: &str) {
        self.settings.changed = None;
        for (part, path) in [
            (Part::Autoscale, "autoscaling"),
            (Part::Canary, "canary"),
            (Part::Needs, "needs"),
            (Part::Previews, "previews"),
            (Part::Volumes, "volumes"),
        ] {
            let path = format!("/v1/apps/{app}/{path}");
            self.ask(Key::Settings(app.to_owned(), part), "GET", path, None);
        }
    }

    /// The answers of this tab.
    pub(crate) fn settings_data(&mut self, app: &str, part: Part, answer: &Answer) {
        if self.shown_app().as_deref() != Some(app) {
            return;
        }
        let tab = &mut self.settings;
        match part {
            Part::Autoscale => renew(&mut tab.autoscale, answer),
            Part::Canary => {
                tab.canary = match crate::parse::<CanaryState>(answer) {
                    Load::Loaded(state) => Load::Loaded(state.canary),
                    Load::Failed(why) => Load::Failed(why),
                    _ => Load::NotAsked,
                };
            }
            Part::Needs => renew(&mut tab.needs, answer),
            Part::Previews => renew(&mut tab.previews, answer),
            Part::Volumes => renew(&mut tab.volumes, answer),
        }
    }

    /// Deletes the application shown, once its name is typed.
    pub fn delete_app(&mut self) {
        let Some(app) = self.shown_app() else { return };
        if self.settings.name.trim() != app || self.managing.sending {
            return;
        }
        self.managing.sending = true;
        let path = format!("/v1/apps/{app}?confirm={app}");
        self.ask(Key::AppDeleted, "DELETE", path, None);
    }

    pub(crate) fn app_deleted(&mut self, answer: &Answer) {
        self.managing.sending = false;
        match answer {
            Ok(_) => {
                self.open(crate::Screen::Apps);
                self.said = Some((true, t("Done.").to_owned()));
            }
            Err(failure) => self.said = Some((false, crate::problem(failure))),
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Some(app) = d.shown_app() else { return };
    canary(d, ui, &app);
    needs(d, ui, &app);
    autoscale(d, ui, &app);
    previews(d, ui);
    volumes(d, ui);
    ui.add_space(16.0);
    ui.collapsing(t("Delete this application"), |ui| {
        let text = t("Its environments, domains, secrets and volumes go with it. Type its name:");
        ui.label(RichText::new(text).color(red()));
        let name = egui::TextEdit::singleline(&mut d.settings.name);
        ui.add(name.hint_text(&app).desired_width(200.0));
        let ready = d.settings.name.trim() == app && !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Delete")))
            .clicked()
        {
            d.delete_app();
        }
    });
}

fn canary(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(Some(canary)) = d.settings.canary.clone() else {
        return;
    };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = t("v{} takes {} % of the traffic");
        let text = fill(
            text,
            &[&canary.version.to_string(), &canary.percent.to_string()],
        );
        ui.label(RichText::new(text).strong());
        let seen = fill(
            t("{} request(s), {} failed"),
            &[&canary.requests.to_string(), &canary.errors.to_string()],
        );
        ui.label(RichText::new(seen).color(muted()));
        ui.horizontal_wrapped(|ui| {
            for (decision, text) in [("promote", n("Give it everything")), ("back", n("Go back"))] {
                if sure(ui, &mut d.managing, decision, t(text)) {
                    let body = serde_json::json!({ "decision": decision });
                    d.manage("POST", format!("/v1/apps/{app}/canary"), Some(body));
                }
            }
        });
    });
    ui.add_space(8.0);
}

fn needs(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    ui.label(RichText::new(t("What it asks for")).strong());
    if loading(ui, &d.settings.needs) {
        return;
    }
    let Load::Loaded(needs) = d.settings.needs.clone() else {
        return;
    };
    if needs.items.is_empty() {
        ui.label(RichText::new(t("Nothing.")).color(muted()));
    }
    for need in &needs.items {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&need.key).monospace());
            match &need.decision {
                Some(decision) => {
                    ui.label(RichText::new(tw(&decision.choice)).color(accent()));
                }
                None if need.required => {
                    ui.label(RichText::new(t("it fails without it")).color(red()));
                }
                None => {
                    ui.label(RichText::new(t("to decide")).color(amber()));
                }
            }
        });
        ui.label(RichText::new(&need.reason).small().color(muted()));
        if need.decision.is_some() {
            continue;
        }
        let path = format!("/v1/apps/{app}/needs/{}", encode(&need.key));
        ui.horizontal_wrapped(|ui| {
            let ready = !d.managing.sending;
            if !need.value.is_empty() {
                ui.label(RichText::new(&need.value).monospace());
                if ui
                    .add_enabled(ready, egui::Button::new(t("Accept")))
                    .clicked()
                {
                    let body = serde_json::json!({ "choice": "accepted" });
                    d.manage("PUT", path.clone(), Some(body));
                }
            }
            if ui
                .add_enabled(ready, egui::Button::new(t("Refuse")))
                .clicked()
            {
                let body = serde_json::json!({ "choice": "refused" });
                d.manage("PUT", path.clone(), Some(body));
            }
        });
    }
    ui.add_space(8.0);
}

fn autoscale(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    ui.label(RichText::new(t("Instances added by themselves")).strong());
    if loading(ui, &d.settings.autoscale) {
        return;
    }
    let Load::Loaded(now) = d.settings.autoscale.clone() else {
        return;
    };
    let mut next = d.settings.changed.clone().unwrap_or_else(|| now.clone());
    ui.checkbox(&mut next.enabled, t("Add and remove them as needed"));
    if next.enabled {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("One more above"));
            ui.add(
                egui::DragValue::new(&mut next.cpu_high_percent)
                    .range(10..=100)
                    .suffix(" %"),
            );
            ui.label(t("one less below"));
            let most = next.cpu_high_percent.saturating_sub(1);
            ui.add(
                egui::DragValue::new(&mut next.cpu_low_percent)
                    .range(0..=most)
                    .suffix(" %"),
            );
        });
    }
    let changed = next != now;
    if changed {
        ui.horizontal_wrapped(|ui| {
            let ready = !d.managing.sending;
            if ui
                .add_enabled(ready, egui::Button::new(t("Save")))
                .clicked()
            {
                let body = serde_json::to_value(&next).ok();
                d.manage("PUT", format!("/v1/apps/{app}/autoscaling"), body);
            }
        });
    }
    d.settings.changed = changed.then_some(next);
    ui.add_space(8.0);
}

fn previews(d: &Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(previews) = &d.settings.previews else {
        return;
    };
    if previews.is_empty() {
        return;
    }
    ui.label(RichText::new(t("Previews")).strong());
    for preview in previews {
        ui.horizontal_wrapped(|ui| {
            let name = format!("#{} {}", preview.number, preview.head_branch);
            match &preview.url {
                Some(url) if url.starts_with("https://") || url.starts_with("http://") => {
                    ui.hyperlink_to(name, url);
                }
                _ => {
                    ui.label(name);
                }
            }
            ui.label(RichText::new(tw(&preview.health)).color(level_color(&preview.health)));
            let until = fill(t("Until {}"), &[&day_time(&preview.expires_at)]);
            ui.label(RichText::new(until).small().color(muted()));
        });
    }
    ui.add_space(8.0);
}

#[allow(clippy::cast_precision_loss)]
fn mib(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_048_576.0)
}

fn volumes(d: &Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(kept) = &d.settings.volumes else {
        return;
    };
    ui.label(RichText::new(t("Volumes")).strong());
    let quota = &kept.quota;
    let text = fill(
        t("{} MiB of {} MiB"),
        &[&mib(quota.used), &mib(quota.quota)],
    );
    let color = match quota.level.as_str() {
        "over" => red(),
        "near" => amber(),
        _ => muted(),
    };
    ui.label(RichText::new(text).color(color));
    for volume in &kept.volumes {
        let size = fill(t("{} MiB"), &[&mib(volume.bytes)]);
        ui.label(format!("{} · {size}", volume.name));
    }
}
