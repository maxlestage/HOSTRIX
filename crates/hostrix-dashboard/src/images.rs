//! An application that is an image already built (`ghost:5`), without a
//! repository.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::t;
use crate::settings::Part;
use crate::ui::{field, muted};
use crate::{Dashboard, Key, Load};

/// The image an application is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct AppImage {
    /// As in a Dockerfile.
    pub image: String,
    /// The port it listens on; none: that the image says.
    pub port: Option<u16>,
    /// The folders kept, beside those the image says.
    pub folders: Vec<String>,
}

/// What is typed of one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageForm {
    /// The image.
    pub image: String,
    /// The port.
    pub port: String,
    /// The folders, separated by spaces.
    pub folders: String,
    /// The name of the application, for a new one.
    pub name: String,
    /// Whether a new one is put online by itself.
    pub auto: bool,
}

impl ImageForm {
    fn of(its: &AppImage, auto: bool) -> Self {
        Self {
            auto,
            image: its.image.clone(),
            port: its.port.map(|port| port.to_string()).unwrap_or_default(),
            folders: its.folders.join(" "),
            name: String::new(),
        }
    }

    fn body(&self) -> serde_json::Value {
        let folders: Vec<&str> = self.folders.split_whitespace().collect();
        let mut body = serde_json::json!({ "image": self.image.trim(), "folders": folders });
        if let Ok(port) = self.port.trim().parse::<u16>() {
            body["port"] = port.into();
        }
        body
    }

    fn ready(&self) -> bool {
        let port = self.port.trim();
        !self.image.trim().is_empty() && (port.is_empty() || port.parse::<u16>().is_ok())
    }

    fn fields(&mut self, ui: &mut egui::Ui, width: f32) {
        ui.add(
            field(&mut self.image)
                .hint_text("ghost:5")
                .desired_width(width),
        );
        ui.add(
            field(&mut self.port)
                .hint_text(t("port, when the image does not say it"))
                .desired_width(width),
        );
        ui.add(
            field(&mut self.folders)
                .hint_text(t("folders to keep: /data"))
                .desired_width(width),
        );
        ui.checkbox(
            &mut self.auto,
            t("Put online when a new one is published (looked for every hour)"),
        );
    }
}

/// The name of an application from that of `image`: `ghost` from `ghost:5`.
fn name_of(image: &str) -> String {
    let name = image.split('@').next().unwrap_or_default();
    let last = name.rsplit('/').next().unwrap_or_default();
    crate::github::app_name(last.split(':').next().unwrap_or_default())
}

impl Dashboard {
    /// Makes an application of the image typed, then deploys it.
    pub fn create_app_of_image(&mut self) {
        let form = &self.image_form;
        let name = match form.name.trim() {
            "" => name_of(&form.image),
            typed => typed.to_owned(),
        };
        let body =
            serde_json::json!({ "name": name, "image": form.body(), "auto_deploy": form.auto });
        self.said = None;
        self.github_form.sending = true;
        let key = Key::AppCreated(name);
        self.ask(key, "POST", "/v1/apps".into(), Some(body.to_string()));
    }

    /// Deploys `app` from the image typed from now on.
    pub fn follow_image(&mut self, app: &str) {
        let (Some(typed), Some(now)) = (self.settings.places.image.clone(), self.image_now())
        else {
            return;
        };
        let path = format!("/v1/apps/{app}");
        let auto = serde_json::json!({ "auto_deploy": typed.auto });
        if typed.body() == now.body() {
            self.manage("PATCH", path, Some(auto));
            return;
        }
        if typed.auto != now.auto {
            let first = Key::Settings(app.to_owned(), Part::Before);
            self.ask(first, "PATCH", path.clone(), Some(auto.to_string()));
        }
        self.manage("PUT", format!("{path}/image"), Some(typed.body()));
    }

    /// What the image of the application shown is, when it is one.
    fn image_now(&self) -> Option<ImageForm> {
        let Load::Loaded(detail) = &self.app else {
            return None;
        };
        let its = detail.image.as_ref()?;
        Some(ImageForm::of(its, detail.app.auto_deploy))
    }
}

/// A new application, from an image.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("An image already built")).strong());
    let text = t(
        "From Docker Hub, ghcr.io or another registry, without a repository: its name is enough. The folders the image says it keeps are kept.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let width = ui.available_width();
    let sending = d.github_form.sending;
    let form = &mut d.image_form;
    form.fields(ui, width);
    let name = name_of(&form.image);
    ui.add(
        field(&mut form.name)
            .hint_text(match name.is_empty() {
                true => t("Name of the application").to_owned(),
                false => name,
            })
            .desired_width(width),
    );
    let ready = form.ready() && !sending;
    let deploy = egui::Button::new(t("Deploy this image"));
    if ui.add_enabled(ready, deploy).clicked() {
        d.create_app_of_image();
    }
}

/// The image `app` is, to change it.
pub(crate) fn source(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Some(now) = d.image_now() else { return };
    ui.label(RichText::new(t("The image it is")).strong());
    let text = t("Each deployment takes what it is then in its registry; going back, what it was.");
    ui.label(RichText::new(text).small().color(muted()));
    let mut next = d
        .settings
        .places
        .image
        .clone()
        .unwrap_or_else(|| now.clone());
    next.fields(ui, ui.available_width().min(320.0));
    let changed = next != now;
    let ready = next.ready() && !d.managing.sending;
    d.settings.places.image = changed.then_some(next);
    if changed {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new(t("Save")))
                .clicked()
            {
                d.follow_image(app);
            }
            if ui.button(t("Cancel")).clicked() {
                d.settings.places.image = None;
            }
        });
    }
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::name_of;

    #[test]
    fn an_image_gives_a_name() {
        for (image, name) in [
            ("ghost:5", "ghost"),
            ("ghcr.io/acme/My_Shop:1@sha256:ab", "my-shop"),
            ("localhost:5000/a", "a"),
            ("", ""),
        ] {
            assert_eq!(name_of(image), name);
        }
    }
}
