//! Who else works on an application, and which others it calls: decided in its
//! settings.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::manage::{roles, sure};
use crate::model::encode;
use crate::ui::{accent, muted};
use crate::{Dashboard, Load};

/// What may be given on one application.
const ROLES: [&str; 5] = ["viewer", "developer", "operator", "security", "admin"];

/// Someone who has a role on it (`GET /v1/apps/:id/access`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Access {
    /// Who.
    pub user: String,
    /// Their e-mail address.
    pub email: String,
    /// Their name.
    pub name: String,
    /// Their role there.
    pub role: String,
    /// On this environment only.
    pub environment: Option<String>,
}

/// Another application, linked to it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Linked {
    /// Its name.
    pub name: String,
}

/// `GET /v1/apps/:id/network`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Network {
    /// `open`: they all reach each other; `restricted`.
    pub between_apps: String,
    /// Those it calls.
    pub reaches: Vec<Linked>,
    /// Those that call it.
    pub reached_by: Vec<Linked>,
    /// Why the server does not follow yet.
    pub pending: Option<String>,
}

/// Who is about to have a role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed {
    /// Their e-mail address.
    pub email: String,
    /// The role.
    pub role: String,
}

impl Default for Typed {
    fn default() -> Self {
        Self {
            email: String::new(),
            role: "developer".to_owned(),
        }
    }
}

impl Dashboard {
    /// Gives the role typed on `app` to who is typed.
    pub fn give_access(&mut self, app: &str) {
        let typed = self.settings.person.clone();
        let path = format!("/v1/apps/{app}/access/{}", encode(typed.email.trim()));
        let body = serde_json::json!({ "role": typed.role });
        self.manage("PUT", path, Some(body));
        self.settings.person.email.clear();
    }

    /// Takes back what `one` may do on `app`.
    pub fn take_access(&mut self, app: &str, one: &Access) {
        let mut path = format!("/v1/apps/{app}/access/{}", encode(&one.user));
        if let Some(environment) = &one.environment {
            path = format!("{path}?environment={}", encode(environment));
        }
        self.manage("DELETE", path, None);
    }

    /// Whether `app` calls `other`.
    pub fn link_apps(&mut self, app: &str, other: &str, linked: bool) {
        let method = if linked { "PUT" } else { "DELETE" };
        let path = format!("/v1/apps/{app}/network/reaches/{}", encode(other));
        self.manage(method, path, None);
    }

    /// `other` does not call `app` any more.
    pub fn unlink_from(&mut self, app: &str, other: &str) {
        let path = format!("/v1/apps/{app}/network/reached-by/{}", encode(other));
        self.manage("DELETE", path, None);
    }
}

/// Who has a role on it, for who gives them.
pub(crate) fn who(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(all) = d.settings.access.clone() else {
        return;
    };
    ui.add_space(12.0);
    ui.label(RichText::new(t("Who else works on it")).strong());
    for one in &all {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&one.name).strong());
            ui.label(RichText::new(&one.email).color(muted()));
            ui.label(RichText::new(tw(&one.role)).color(accent()));
            if let Some(environment) = &one.environment {
                ui.label(fill(t("on {} only"), &[environment]));
            }
            let id = format!(
                "access {} {}",
                one.user,
                one.environment.as_deref().unwrap_or_default()
            );
            if sure(ui, &mut d.managing, &id, t("Remove")) {
                d.take_access(app, one);
            }
        });
    }
    let text = t(
        "They see this application, and not the others: give a guest account in the page Users first, then a role here.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let typed = &mut d.settings.person;
    let email = crate::ui::field(&mut typed.email).hint_text(t("their e-mail"));
    ui.add(email.desired_width(ui.available_width().min(320.0)));
    if typed.email.trim().is_empty() {
        return;
    }
    roles(ui, &ROLES, &mut typed.role);
    let ready = typed.email.contains('@') && !d.managing.sending;
    if ui
        .add_enabled(ready, egui::Button::new(t("Give this role")))
        .clicked()
    {
        d.give_access(app);
    }
}

/// Which others it calls, once there are some.
pub(crate) fn links(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(now) = d.settings.network.clone() else {
        return;
    };
    let others: Vec<String> = match &d.apps {
        Load::Loaded(all) => all.iter().map(|one| one.name.clone()).collect(),
        _ => Vec::new(),
    };
    let free: Vec<String> = others
        .into_iter()
        .filter(|name| name != app && !now.reaches.iter().any(|one| one.name == *name))
        .collect();
    if free.is_empty() && now.reaches.is_empty() && now.reached_by.is_empty() {
        return;
    }
    ui.add_space(12.0);
    ui.label(RichText::new(t("The applications it calls")).strong());
    let text = if now.between_apps == "restricted" {
        t("It reaches those only, by the inside of the server.")
    } else {
        t("By the inside of the server, without going through the Internet.")
    };
    ui.label(RichText::new(text).small().color(muted()));
    for one in &now.reaches {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&one.name).strong());
            let variable = one.name.to_uppercase().replace('-', "_");
            ui.label(RichText::new(format!("HOSTRIX_SERVICE_{variable}")).monospace());
            if sure(
                ui,
                &mut d.managing,
                &format!("link {}", one.name),
                t("Remove"),
            ) {
                d.link_apps(app, &one.name, false);
            }
        });
    }
    if !now.reaches.is_empty() {
        let text = t("It finds the address of each in this variable, from its next start.");
        ui.label(RichText::new(text).small().color(muted()));
    }
    if let Some(why) = &now.pending {
        ui.label(RichText::new(why).color(crate::ui::amber()));
    }
    for one in &now.reached_by {
        ui.horizontal_wrapped(|ui| {
            ui.label(fill(t("Called by {}"), &[&one.name]));
            let id = format!("called by {}", one.name);
            if sure(ui, &mut d.managing, &id, t("Remove")) {
                d.unlink_from(app, &one.name);
            }
        });
    }
    let mut asked = None;
    ui.horizontal_wrapped(|ui| {
        for name in &free {
            let add = egui::Button::new(format!("+ {name}"));
            if ui.add_enabled(!d.managing.sending, add).clicked() {
                asked = Some(name.clone());
            }
        }
    });
    if let Some(other) = asked {
        d.link_apps(app, &other, true);
    }
}
