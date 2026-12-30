//! The variables of an application, written here: one by one, or a whole
//! `.env` pasted; for production, another environment, or every application
//! of its project.

use std::collections::BTreeMap;

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::model::encode;
use crate::ui::{amber, loading, muted, red};
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// `GET /v1/apps/:id/environments/:env/variables`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Variables {
    /// The environment; none for those of a project.
    #[serde(default)]
    pub environment: String,
    /// The applications that a project gives them to.
    #[serde(default)]
    pub apps: Vec<String>,
    /// By name.
    pub variables: Vec<Variable>,
    /// Something changed since the release that runs was made.
    pub pending: bool,
}

/// A variable.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Variable {
    /// Its name.
    pub name: String,
    /// Its value; none for a secret.
    pub value: Option<String>,
    /// A secret of the application, not of this environment.
    #[serde(default)]
    pub inherited: bool,
    /// Given by the project to all its applications.
    #[serde(default)]
    pub shared: bool,
    /// Its value was revoked.
    #[serde(default)]
    pub revoked: bool,
}

/// What a change answers, beside the variables.
#[derive(Debug, Deserialize)]
struct Changed {
    #[serde(default)]
    ignored: Vec<String>,
    applied: bool,
    #[serde(flatten)]
    now: Variables,
}

/// What is being written.
#[derive(Clone, Default)]
pub struct VariableForm {
    /// Its name.
    pub name: String,
    /// Its value.
    pub value: String,
    /// It is a secret, whatever its name.
    pub secret: bool,
    /// Whether a file is pasted instead.
    pub pasting: bool,
    /// The file.
    pub dotenv: String,
    /// Just filled from a variable of the list: brought into view.
    pub filled: bool,
    /// Whether the change was sent, and is not answered.
    pub sending: bool,
}

/// How long a value is shown.
const SHOWN: usize = 200;

/// Shown in the place of an environment: what the project of the application
/// gives to all of them. No environment has this name.
pub const OF_PROJECT: &str = "*";

impl Dashboard {
    /// Where the project of the application shown is.
    pub(crate) fn project_path(&self) -> Option<String> {
        let Load::Loaded(detail) = &self.app else {
            return None;
        };
        let (organization, project) = (detail.organization.as_ref()?, detail.project.as_ref()?);
        Some(format!(
            "/v1/organizations/{}/projects/{}",
            encode(organization),
            encode(project)
        ))
    }

    fn variables_path(&self, app: &str) -> String {
        if self.variables_env == OF_PROJECT
            && let Some(project) = self.project_path()
        {
            return format!("{project}/variables");
        }
        format!(
            "/v1/apps/{app}/environments/{}/variables",
            self.variables_env
        )
    }

    /// Asks the variables of the environment shown.
    pub(crate) fn ask_variables(&mut self, app: &str) {
        self.variables = Load::Loading;
        self.ask(
            Key::Variables(app.to_owned(), self.variables_env.clone()),
            "GET",
            self.variables_path(app),
            None,
        );
    }

    /// Shows those of `environment` ([`OF_PROJECT`] for its project).
    pub fn show_variables_of(&mut self, environment: &str) {
        let Screen::App(app) = self.screen.clone() else {
            return;
        };
        environment.clone_into(&mut self.variables_env);
        self.variable_form = VariableForm::default();
        self.said = None;
        self.ask_variables(&app);
    }

    fn change_variables(&mut self, change: &serde_json::Value) {
        let Screen::App(app) = self.screen.clone() else {
            return;
        };
        self.variable_form.sending = true;
        self.said = None;
        self.ask(
            Key::VariablesChanged(app.clone(), self.variables_env.clone()),
            "PATCH",
            self.variables_path(&app),
            Some(change.to_string()),
        );
    }

    /// Saves what is typed or pasted; with `apply`, what runs is deployed
    /// again with it.
    pub fn save_variables(&mut self, apply: bool) {
        let form = &self.variable_form;
        let mut change = if form.pasting {
            serde_json::json!({ "dotenv": form.dotenv })
        } else {
            let name = form.name.trim();
            let mut change = serde_json::json!({ "set": BTreeMap::from([(name, &form.value)]) });
            if form.secret {
                change["secret"] = [name].into();
            }
            change
        };
        change["apply"] = apply.into();
        self.change_variables(&change);
    }

    /// Forgets `name`.
    pub fn unset_variable(&mut self, name: &str) {
        self.change_variables(&serde_json::json!({ "unset": [name] }));
    }

    /// Deploys what runs again, with the variables as they are.
    pub fn apply_variables(&mut self) {
        self.change_variables(&serde_json::json!({ "apply": true }));
    }

    pub(crate) fn variables_changed(&mut self, here: bool, answer: &Answer) {
        self.variable_form.sending = false;
        if let Err(failure) = answer {
            // What was typed stays, to be put right.
            self.said = Some((false, problem(failure)));
            return;
        }
        if !here {
            return;
        }
        let Load::Loaded(changed) = parse::<Changed>(answer) else {
            return;
        };
        let mut text = if changed.applied {
            t("Being deployed again with these variables.").to_owned()
        } else {
            t("Saved: used from the next deployment.").to_owned()
        };
        if !changed.ignored.is_empty() {
            text.push(' ');
            text.push_str(&fill(
                t("Left aside (HOSTRIX sets it, or a secret without a value): {}."),
                &[&changed.ignored.join(", ")],
            ));
        }
        self.said = Some((true, text));
        self.variables = Load::Loaded(changed.now);
        self.variable_form = VariableForm {
            pasting: false,
            ..VariableForm::default()
        };
    }
}

/// `value` on a line, not too long.
fn shown(value: &str) -> String {
    let mut line: String = value.chars().take(SHOWN).collect();
    if line.len() < value.len() {
        line.push('…');
    }
    line.replace('\n', "↵")
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(
        RichText::new(t(
            "What the application finds in its environment. They replace those of hostrix.toml.",
        ))
        .color(muted()),
    );
    environments(d, ui);
    let of_project = d.variables_env == OF_PROJECT;
    if of_project {
        ui.label(
            RichText::new(t(
                "Written once for all the applications of the project. What one of them has of its own is given in their place. Applied, all those that run are deployed again.",
            ))
            .color(muted()),
        );
    }
    if loading(ui, &d.variables) {
        return;
    }
    let Load::Loaded(view) = d.variables.clone() else {
        return;
    };
    if of_project {
        ui.label(fill(t("Given to: {}"), &[&view.apps.join(", ")]));
    }
    if view.pending {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(amber(), t("Changed since what runs was deployed."));
            let button = egui::Button::new(t("Apply now"));
            if ui.add_enabled(!d.variable_form.sending, button).clicked() {
                d.apply_variables();
            }
        });
    }
    form(d, ui);
    ui.separator();
    if view.variables.is_empty() {
        ui.label(RichText::new(t("No variable yet.")).color(muted()));
    }
    for variable in &view.variables {
        // Seen from an application, it is changed there, or in the project.
        let shared = variable.shared && !of_project;
        ui.horizontal_wrapped(|ui| line(d, ui, variable, shared));
    }
}

fn environments(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(app) = &d.app else { return };
    if app.environments.len() < 2 && app.project.is_none() {
        return;
    }
    let names = app.environments.iter().map(|e| e.name.clone());
    let mut choices: Vec<(String, String)> = names.map(|name| (name.clone(), name)).collect();
    if let Some(project) = &app.project {
        let all = fill(t("the whole project {}"), &[project]);
        choices.push((OF_PROJECT.to_owned(), all));
    }
    ui.horizontal_wrapped(|ui| {
        for (name, label) in choices {
            let here = d.variables_env == name;
            if ui.selectable_label(here, &label).clicked() && !here {
                d.show_variables_of(&name);
            }
        }
    });
}

fn line(d: &mut Dashboard, ui: &mut egui::Ui, variable: &Variable, shared: bool) {
    ui.label(RichText::new(&variable.name).monospace().strong());
    match &variable.value {
        Some(value) => {
            ui.label(RichText::new(shown(value)).monospace().color(muted()));
        }
        None if variable.revoked => {
            ui.colored_label(red(), t("revoked: set it again"));
        }
        None => {
            let what = if variable.inherited {
                t("secret, of the application")
            } else {
                t("secret")
            };
            ui.label(RichText::new(what).color(muted()));
        }
    }
    if shared {
        ui.label(RichText::new(t("from the project")).color(muted()));
    }
    if ui.button(t("Change")).clicked() {
        d.variable_form = VariableForm {
            name: variable.name.clone(),
            value: variable.value.clone().unwrap_or_default(),
            secret: variable.value.is_none(),
            filled: true,
            ..VariableForm::default()
        };
    }
    let gone = egui::Button::new(t("Delete"));
    if !variable.inherited && !shared && ui.add_enabled(!d.variable_form.sending, gone).clicked() {
        d.unset_variable(&variable.name);
    }
}

fn form(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    let form = &mut d.variable_form;
    ui.checkbox(&mut form.pasting, t("Paste a whole .env"));
    if form.pasting {
        ui.add(
            crate::ui::text(&mut form.dotenv)
                .code_editor()
                .hint_text("LOG_LEVEL=info\nAPI_TOKEN=…")
                .desired_rows(6)
                .desired_width(width),
        );
    } else {
        ui.add(
            crate::ui::field(&mut form.name)
                .hint_text(t("NAME (like LOG_LEVEL)"))
                .desired_width(width),
        );
        let value = ui.add(
            crate::ui::field(&mut form.value)
                .password(form.secret)
                .hint_text(t("value"))
                .desired_width(width),
        );
        if std::mem::take(&mut form.filled) {
            value.scroll_to_me(Some(egui::Align::Center));
            value.request_focus();
        }
        ui.checkbox(&mut form.secret, t("Secret: its value never comes back"));
    }
    ui.label(
        RichText::new(t(
            "What is named or looks like a secret (API_TOKEN, a private key) is kept as one.",
        ))
        .color(muted()),
    );
    let filled = if form.pasting {
        !form.dotenv.trim().is_empty()
    } else {
        !form.name.trim().is_empty() && !(form.secret && form.value.is_empty())
    };
    let ready = filled && !form.sending;
    let mut save = None;
    ui.horizontal_wrapped(|ui| {
        for (label, apply) in [(t("Save"), false), (t("Save and apply"), true)] {
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                save = Some(apply);
            }
        }
    });
    if let Some(apply) = save {
        d.save_variables(apply);
    }
}
