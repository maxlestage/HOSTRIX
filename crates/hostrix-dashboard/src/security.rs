//! The vulnerabilities known in what an application runs, and those it lives
//! with.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t, tw};
use crate::model::encode;
use crate::ui::{amber, muted, red};
use crate::{Answer, Dashboard, Key, Load, parse, problem};

/// How long an application lives with one, unless it is said again.
const DAYS: i64 = 90;

/// A library.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Part {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
}

/// What is known of a vulnerability.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Advisory {
    /// Its identifier.
    pub id: String,
    /// What it is.
    pub summary: String,
    /// How bad it is.
    pub rating: String,
    /// Where to read more.
    pub url: String,
}

/// Why an application lives with one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Waiver {
    /// The vulnerability.
    pub advisory: String,
    /// Why.
    pub reason: String,
    /// Until when.
    pub until: String,
}

/// A vulnerability of what runs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Vulnerability {
    /// The library.
    pub part: Part,
    /// What is known.
    pub advisory: Advisory,
    /// The first version without it.
    pub fixed: Option<String>,
    /// Why the application lives with it.
    pub waived: Option<Waiver>,
}

/// What an environment runs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Environment {
    /// Its name.
    pub environment: String,
    /// How many libraries; `None`: they were not read.
    pub parts: Option<usize>,
    /// When they were last looked up.
    pub looked_at: Option<String>,
    /// The worst first.
    pub vulnerabilities: Vec<Vulnerability>,
}

/// `GET /v1/apps/:id/vulnerabilities`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Vulnerabilities {
    /// Who is asked; `None`: nobody.
    pub source: Option<String>,
    /// The environments that run something.
    pub environments: Vec<Environment>,
}

impl Dashboard {
    pub(crate) fn ask_vulnerabilities(&mut self, name: &str) {
        self.vulnerabilities = Load::Loading;
        self.waiving = None;
        let path = format!("/v1/apps/{name}/vulnerabilities");
        self.ask(Key::Vulnerabilities(name.to_owned()), "GET", path, None);
    }

    /// Looks up what the application shown runs, now.
    pub fn look_vulnerabilities_up(&mut self) {
        let Some(name) = self.shown_app() else { return };
        self.said = None;
        let path = format!("/v1/apps/{name}/vulnerabilities/look");
        self.ask(Key::LookedUp(name), "POST", path, None);
    }

    /// The application shown lives with `advisory` for `reason`; no longer,
    /// without one.
    pub fn waive_vulnerability(&mut self, advisory: &str, reason: Option<&str>) {
        let Some(name) = self.shown_app() else { return };
        self.said = None;
        let advisory = encode(advisory);
        let path = format!("/v1/apps/{name}/vulnerabilities/waivers/{advisory}");
        let (method, body) = match reason {
            Some(reason) => {
                let body = serde_json::json!({ "reason": reason, "days": DAYS });
                ("PUT", Some(body.to_string()))
            }
            None => ("DELETE", None),
        };
        self.ask(Key::Waived(name), method, path, body);
    }

    pub(crate) fn security_data(&mut self, key: Key, answer: &Answer) {
        let shown = self.shown_app();
        let here = |name: &String| shown.as_ref() == Some(name);
        match key {
            Key::Vulnerabilities(name) if here(&name) => self.vulnerabilities = parse(answer),
            Key::LookedUp(name) if here(&name) => match answer {
                Err(failure) => self.said = Some((false, problem(failure))),
                Ok(_) => self.vulnerabilities = parse(answer),
            },
            Key::Waived(name) if here(&name) => match answer {
                Err(failure) => self.said = Some((false, problem(failure))),
                Ok(_) => self.ask_vulnerabilities(&name),
            },
            _ => {}
        }
    }
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if crate::ui_pages::title(ui, t("Vulnerabilities")) {
        d.open_tab(crate::AppTab::Security);
        return;
    }
    if let Some((ok, said)) = &d.said {
        let color = if *ok { muted() } else { red() };
        ui.label(RichText::new(said).color(color));
    }
    let all = match &d.vulnerabilities {
        Load::Loaded(all) => all.clone(),
        Load::Failed(why) => {
            ui.label(RichText::new(why).color(red()));
            return;
        }
        Load::NotAsked | Load::Loading => {
            ui.spinner();
            return;
        }
    };
    if all.source.is_none() {
        let off = t(
            "This server looks no vulnerability up. Turned on, it asks osv.dev about the names and versions of the libraries, nothing else.",
        );
        ui.label(RichText::new(off).color(muted()));
        crate::supply::part(d, ui, "vulnerabilities", "");
    } else if ui.button(t("Look up now")).clicked() {
        d.look_vulnerabilities_up();
    }
    if all.environments.is_empty() {
        ui.label(RichText::new(t("Nothing runs yet.")).color(muted()));
    }
    for environment in &all.environments {
        ui.add_space(8.0);
        ui.label(RichText::new(&environment.environment).strong());
        let state = match (environment.parts, &environment.looked_at) {
            (None, _) => t("Its libraries are read at its next deployment.").to_owned(),
            (Some(0), _) => t("No lock file names its libraries.").to_owned(),
            (Some(parts), None) => {
                fill(t("{} libraries, not looked up yet"), &[&parts.to_string()])
            }
            (Some(parts), Some(at)) => fill(
                t("{} libraries, looked up on {}"),
                &[&parts.to_string(), at.get(..10).unwrap_or(at)],
            ),
        };
        ui.label(RichText::new(state).color(muted()));
        if environment.looked_at.is_some() && environment.vulnerabilities.is_empty() {
            ui.label(t("No vulnerability is known in them."));
        }
        for (i, one) in environment.vulnerabilities.iter().enumerate() {
            ui.push_id((&environment.environment, i), |ui| line(d, ui, one));
        }
    }
}

fn line(d: &mut Dashboard, ui: &mut egui::Ui, one: &Vulnerability) {
    let advisory = &one.advisory;
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        let color = match (&one.waived, advisory.rating.as_str()) {
            (None, "critical" | "high") => red(),
            (None, "medium") => amber(),
            _ => muted(),
        };
        ui.label(RichText::new(tw(&advisory.rating)).color(color).strong());
        ui.label(RichText::new(format!("{} {}", one.part.name, one.part.version)).strong());
        ui.hyperlink_to(&advisory.id, &advisory.url);
    });
    ui.label(&advisory.summary);
    ui.label(match &one.fixed {
        Some(version) => fill(t("Fixed in {}"), &[version]),
        None => t("No version fixes it yet").to_owned(),
    });
    if let Some(waiver) = &one.waived {
        let until = waiver.until.get(..10).unwrap_or(&waiver.until);
        let said = fill(t("Accepted until {}: {}"), &[until, &waiver.reason]);
        ui.label(RichText::new(said).color(muted()));
        if ui.button(t("No longer accept it")).clicked() {
            d.waive_vulnerability(&waiver.advisory, None);
        }
        return;
    }
    let writing = d.waiving.as_ref().is_some_and(|(id, _)| *id == advisory.id);
    if !writing {
        if ui.button(t("Accept it for 90 days")).clicked() {
            d.waiving = Some((advisory.id.clone(), String::new()));
        }
        return;
    }
    let Some((_, reason)) = &mut d.waiving else {
        return;
    };
    ui.add(
        egui::TextEdit::singleline(reason)
            .hint_text(t("Why it is accepted"))
            .desired_width(f32::INFINITY),
    );
    let reason = reason.trim().to_owned();
    let ready = egui::Button::new(t("Accept"));
    if ui.add_enabled(!reason.is_empty(), ready).clicked() {
        d.waive_vulnerability(&advisory.id, Some(&reason));
    }
}

/// The name of the tab.
pub(crate) const TAB: &str = n("Security");
