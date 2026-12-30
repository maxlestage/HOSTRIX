//! What is done to one application from its page: deploying, starting it
//! again, going back, giving it more or less; each confirmed.

use egui::RichText;
use serde::Deserialize;

use crate::bills::money;
use crate::i18n::{fill, n, t};
use crate::model::{day_time, encode};
use crate::ui::{amber, loading, muted, red};
use crate::{Answer, Dashboard, Key, Load, parse, problem};

/// A release one may go back to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    /// Its version.
    pub version: i64,
    /// When it was made.
    pub created_at: String,
    /// Whether it is the one running.
    pub current: bool,
    /// Why it can no longer be gone back to.
    pub blocked: Option<String>,
}

/// So many instances of so much each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct Given {
    /// How many.
    pub instances: u32,
    /// The memory of one.
    pub memory_mib: Option<u32>,
    /// The CPU of one, in thousandths.
    pub cpu_millis: Option<u32>,
}

/// What something costs a month, in millionths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Monthly {
    /// If it goes on so.
    pub usual: Option<i64>,
    /// At most.
    pub most: Option<i64>,
}

/// Whether there is room.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Fits {
    /// Whether there is.
    pub fits: bool,
    /// Why not.
    pub refused: Vec<String>,
}

/// What an environment would cost.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Estimate {
    /// What it is given.
    pub given: Option<Given>,
    /// What it would be given.
    pub wanted: Given,
    /// The currency.
    pub currency: Option<String>,
    /// What it would cost.
    pub then: Monthly,
    /// Whether there is room for it.
    pub room: Option<Fits>,
}

/// What is about to be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// The tip of its branch.
    Deploy,
    /// The same, started again.
    Restart,
    /// An earlier version.
    Back,
    /// More or less of it.
    Scale,
}

/// What is typed, and awaited.
#[derive(Debug, Clone, Default)]
pub struct Acting {
    /// The environment.
    pub environment: String,
    /// What is about to be done.
    pub act: Option<Act>,
    /// Built again from the start.
    pub rebuild: bool,
    /// The releases.
    pub releases: Load<Vec<Release>>,
    /// The version to go back to.
    pub version: Option<i64>,
    /// How many instances, how much memory and CPU, as typed.
    pub scale: [String; 3],
    /// What that would cost.
    pub estimate: Load<Estimate>,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Dashboard {
    /// About to do `act` to the application shown.
    pub fn about_to(&mut self, act: Act) {
        let Some(app) = self.shown_app() else { return };
        self.said = None;
        self.acting.act = Some(act);
        match act {
            Act::Back => {
                self.acting.version = None;
                self.acting.releases = Load::Loading;
                let of = self.of_place('&');
                let path = format!("/v1/apps/{app}/releases?limit=10{of}");
                self.ask(Key::Releases(app), "GET", path, None);
            }
            Act::Scale => {
                self.acting.scale = Default::default();
                self.estimate();
            }
            Act::Deploy => self.acting.rebuild = false,
            Act::Restart => {}
        }
    }

    /// What says the environment, after `mark`; nothing for production.
    fn of_place(&self, mark: char) -> String {
        match self.acting.environment.as_str() {
            "production" => String::new(),
            name => format!("{mark}environment={}", encode(name)),
        }
    }

    /// The numbers typed, if they are: how many, how much memory, of CPU.
    fn scale_typed(&self) -> Option<Vec<(&'static str, u32)>> {
        let names = ["instances", "memory_mib", "cpu_millis"];
        let mut out = Vec::new();
        for (name, text) in names.into_iter().zip(&self.acting.scale) {
            if !text.trim().is_empty() {
                out.push((name, text.trim().parse().ok()?));
            }
        }
        Some(out)
    }

    /// Asks what the numbers typed would cost.
    pub fn estimate(&mut self) {
        let (Some(app), Some(typed)) = (self.shown_app(), self.scale_typed()) else {
            return;
        };
        self.acting.estimate = Load::Loading;
        let query: Vec<String> = typed.iter().map(|(n, v)| format!("{n}={v}")).collect();
        let environment = encode(&self.acting.environment);
        let path = format!(
            "/v1/apps/{app}/environments/{environment}/estimate?{}",
            query.join("&")
        );
        self.ask(Key::Estimate(app), "GET", path, None);
    }

    /// Does it.
    pub fn act(&mut self) {
        let (Some(app), Some(act)) = (self.shown_app(), self.acting.act) else {
            return;
        };
        let environment = encode(&self.acting.environment);
        let (path, body) = match act {
            Act::Deploy => (
                format!("/v1/apps/{app}/environments/{environment}/deploy"),
                Some(serde_json::json!({ "rebuild": self.acting.rebuild })),
            ),
            Act::Restart => (
                format!("/v1/apps/{app}/restart{}", self.of_place('?')),
                None,
            ),
            Act::Back => {
                let Some(version) = self.acting.version else {
                    return;
                };
                (
                    format!("/v1/apps/{app}/rollback{}", self.of_place('?')),
                    Some(serde_json::json!({ "version": version })),
                )
            }
            Act::Scale => {
                let Some(typed) = self.scale_typed().filter(|typed| !typed.is_empty()) else {
                    return;
                };
                let body: serde_json::Map<_, _> = typed
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value.into()))
                    .collect();
                (
                    format!("/v1/apps/{app}/environments/{environment}/scale"),
                    Some(body.into()),
                )
            }
        };
        if !std::mem::replace(&mut self.acting.sending, true) {
            let body = body.map(|body| body.to_string());
            self.ask(Key::Acted(app), "POST", path, body);
        }
    }

    /// The answers of what is done to one application.
    pub(crate) fn acting_data(&mut self, key: &Key, answer: &Answer) {
        let shown = self.shown_app();
        match key {
            Key::Releases(app) if shown.as_ref() == Some(app) => {
                self.acting.releases = parse(answer);
            }
            Key::Estimate(app) if shown.as_ref() == Some(app) => {
                self.acting.estimate = parse(answer);
            }
            Key::Acted(app) => {
                self.acting.sending = false;
                if shown.as_ref() != Some(app) {
                    return;
                }
                self.said = Some(match answer {
                    Ok(_) => {
                        self.acting.act = None;
                        let asked = t("Asked: it is followed below");
                        (true, asked.to_owned())
                    }
                    Err(failure) => (false, problem(failure)),
                });
                self.ask_deployments(app);
            }
            _ => {}
        }
    }
}

/// The buttons of an application, and what they ask before doing it.
pub(crate) fn section(d: &mut Dashboard, ui: &mut egui::Ui, environments: &[String]) {
    if !environments.contains(&d.acting.environment) {
        d.acting.environment = environments
            .iter()
            .find(|name| *name == "production")
            .or(environments.first())
            .cloned()
            .unwrap_or_else(|| "production".into());
    }
    if environments.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for name in environments {
                let on = d.acting.environment == *name;
                if ui.selectable_label(on, name).clicked() && !on {
                    d.acting.environment.clone_from(name);
                    d.acting.act = None;
                }
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        for (act, text) in [
            (Act::Deploy, n("Deploy")),
            (Act::Restart, n("Start again")),
            (Act::Back, n("Go back")),
            (Act::Scale, n("Scale")),
        ] {
            let on = d.acting.act == Some(act);
            let button = egui::Button::new(t(text)).selected(on);
            if ui.add(button.min_size(egui::vec2(72.0, 36.0))).clicked() {
                if on {
                    d.acting.act = None;
                } else {
                    d.about_to(act);
                }
            }
        }
    });
    let Some(act) = d.acting.act else { return };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let ready = match act {
            Act::Deploy => {
                let text = t("The last commit of its branch is built, then put in service in {}. What runs goes on until it is healthy.");
                ui.label(fill(text, &[&d.acting.environment]));
                let again = t("Build everything again, even if nothing changed");
                ui.checkbox(&mut d.acting.rebuild, again);
                true
            }
            Act::Restart => {
                ui.label(t("New instances take the traffic once healthy, then the old ones stop."));
                true
            }
            Act::Back => releases(d, ui),
            Act::Scale => scale(d, ui),
        };
        ui.horizontal_wrapped(|ui| {
            let size = egui::vec2(96.0, 40.0);
            let sure = egui::Button::new(t("Do it")).min_size(size);
            if ui.add_enabled(ready && !d.acting.sending, sure).clicked() {
                d.act();
            }
            if ui
                .add(egui::Button::new(t("Cancel")).min_size(size))
                .clicked()
            {
                d.acting.act = None;
            }
        });
    });
}

/// Which version to go back to; whether one is chosen.
fn releases(d: &mut Dashboard, ui: &mut egui::Ui) -> bool {
    if loading(ui, &d.acting.releases) {
        return false;
    }
    let Load::Loaded(all) = d.acting.releases.clone() else {
        return false;
    };
    let before: Vec<&Release> = all.iter().filter(|one| !one.current).collect();
    if before.is_empty() {
        ui.label(t("There is no other version."));
        return false;
    }
    ui.label(t("It starts exactly as it was then, without a build:"));
    for one in before {
        let text = format!("v{} · {}", one.version, day_time(&one.created_at));
        let on = d.acting.version == Some(one.version);
        if let Some(why) = &one.blocked {
            ui.add_enabled(false, egui::Button::selectable(false, text));
            ui.label(RichText::new(why).small().color(amber()));
        } else if ui.selectable_label(on, text).clicked() {
            d.acting.version = Some(one.version);
        }
    }
    d.acting.version.is_some()
}

/// How many, and how much of each; whether it can be asked.
fn scale(d: &mut Dashboard, ui: &mut egui::Ui) -> bool {
    let now = match &d.acting.estimate {
        Load::Loaded(made) => made.given,
        _ => None,
    };
    let hints = [
        now.map(|now| now.instances),
        now.and_then(|now| now.memory_mib),
        now.and_then(|now| now.cpu_millis),
    ];
    let mut changed = false;
    for (index, label) in [
        n("Instances"),
        n("Memory of each, in MiB"),
        n("CPU of each, in thousandths"),
    ]
    .into_iter()
    .enumerate()
    {
        ui.label(t(label));
        let hint = hints[index].map(|hint| hint.to_string());
        let edit = crate::ui::field(&mut d.acting.scale[index])
            .id_salt(("scale", index))
            .hint_text(hint.unwrap_or_default())
            .desired_width(120.0);
        changed |= ui.add(edit).lost_focus();
    }
    let typed = d.scale_typed();
    if typed.is_none() {
        ui.label(RichText::new(t("Whole numbers only")).color(red()));
    }
    if changed && typed.is_some() {
        d.estimate();
    }
    if let Load::Loaded(made) = &d.acting.estimate {
        if let Some(currency) = &made.currency {
            let say = |amount: Option<i64>| {
                amount.map_or_else(|| "?".to_owned(), |amount| money(amount, currency))
            };
            let text = t("About {} a month if it goes on so, {} at most");
            let text = fill(text, &[&say(made.then.usual), &say(made.then.most)]);
            ui.label(RichText::new(text).color(muted()));
        }
        if let Some(room) = made.room.as_ref().filter(|room| !room.fits) {
            let text = fill(t("No room for it: {}"), &[&room.refused.join("; ")]);
            ui.label(RichText::new(text).color(red()));
        }
    }
    typed.is_some_and(|typed| !typed.is_empty())
}
