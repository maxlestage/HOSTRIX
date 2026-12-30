//! The private images that Dockerfiles start from: the account that reads
//! those of each registry.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::ui::{field, muted};
use crate::{Answer, Dashboard, Key, Load, parse};

/// `GET /v1/registries`: a registry an account is kept for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Registry {
    /// Like `ghcr.io`.
    pub registry: String,
    /// Who the account is.
    pub user: String,
}

/// What is typed, and what is kept.
#[derive(Debug, Clone, Default)]
pub struct RegistryForm {
    /// The registries an account is kept for.
    pub known: Load<Vec<Registry>>,
    /// The private image it is tried on.
    pub image: String,
    /// Who it is.
    pub user: String,
    /// Its token.
    pub token: String,
    /// Sent, and not answered.
    pub sending: bool,
}

impl Dashboard {
    pub(crate) fn ask_registries(&mut self) {
        self.ask(Key::Registries, "GET", "/v1/registries".into(), None);
    }

    /// Gives the account typed; its token leaves the form at once.
    pub fn give_registry_account(&mut self) {
        let form = &mut self.registry_form;
        let token = std::mem::take(&mut form.token);
        form.sending = true;
        let body = serde_json::json!({
            "image": form.image.trim(), "user": form.user.trim(), "token": token.trim(),
        });
        self.said = None;
        let path = "/v1/registries".to_owned();
        self.ask(Key::RegistryKept, "PUT", path, Some(body.to_string()));
    }

    pub(crate) fn registry_kept(&mut self, answer: &Answer) {
        self.registry_form.sending = false;
        if self.refused(answer) {
            return;
        }
        self.registry_form = RegistryForm {
            known: parse(answer),
            ..RegistryForm::default()
        };
        self.said = Some((true, t("Done.").to_owned()));
    }
}

pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    // Without a container engine there are none; nor for who may not.
    let Load::Loaded(known) = d.registry_form.known.clone() else {
        return;
    };
    ui.add_space(12.0);
    ui.label(RichText::new(t("Private images")).strong());
    let text = t(
        "A Dockerfile that starts from an image not everybody reads (ghcr.io, registry.gitlab.com, Docker Hub…): give its name, and an account of its registry with a token that only reads. It is tried first.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    for one in &known {
        ui.label(fill(
            t("Those of {} are read as {}."),
            &[&one.registry, &one.user],
        ));
        let id = format!("registry {}", one.registry);
        if crate::manage::sure(ui, &mut d.managing, &id, t("Forget its token")) {
            let path = format!("/v1/registries/{}", crate::model::encode(&one.registry));
            d.manage("DELETE", path, None);
        }
        ui.add_space(6.0);
    }
    let width = ui.available_width();
    let form = &mut d.registry_form;
    ui.add(
        field(&mut form.image)
            .hint_text("ghcr.io/acme/base:1")
            .desired_width(width),
    );
    ui.add(
        field(&mut form.user)
            .hint_text(t("user name"))
            .desired_width(width),
    );
    ui.add(
        field(&mut form.token)
            .password(true)
            .hint_text(t("token"))
            .desired_width(width),
    );
    let typed = [&form.image, &form.user, &form.token];
    let ready = !form.sending && typed.iter().all(|text| !text.trim().is_empty());
    let give = egui::Button::new(t("Give this account"));
    if ui.add_enabled(ready, give).clicked() {
        d.give_registry_account();
    }
}
