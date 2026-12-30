//! Where the code of an application comes from, and its other environments
//! (`staging`…): each follows a branch.

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, t};
use crate::manage::sure;
use crate::model::{day_time, encode};
use crate::settings::Part;
use crate::ui::{field, muted};
use crate::{Dashboard, Key, Load};

/// What an environment changes: kept whole, but for what is chosen here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct Changes {
    /// The branch it follows.
    pub branch: Option<String>,
    /// Whether each push there puts it online.
    #[serde(default)]
    pub auto_deploy: bool,
    /// The rest.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// `GET /v1/apps/:id/environments`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Place {
    /// Its name.
    pub name: String,
    /// What runs there.
    pub current_release: Option<String>,
    /// What it changes.
    pub settings: Changes,
    /// The address that deploys it.
    #[serde(default)]
    pub hook: Option<Hook>,
}

/// The address another service calls to deploy an environment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Hook {
    /// Since when.
    pub since: String,
    /// When it was called for the last time.
    pub used_at: Option<String>,
}

/// What is typed about a branch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Typed {
    /// The environment changed or, for a new one, its name; the repository.
    pub what: String,
    /// The branch.
    pub branch: String,
    /// Whether each push there puts it online.
    pub auto: bool,
    /// Whether a new one starts without the variables of production.
    pub bare: bool,
}

/// The part of the tab.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Its environments.
    pub all: Load<Vec<Place>>,
    /// Another repository or branch for its production.
    pub source: Option<Typed>,
    /// Another image.
    pub image: Option<crate::images::ImageForm>,
    /// One being changed.
    pub changed: Option<Typed>,
    /// A new one.
    pub new: Typed,
    /// The one to give an address that deploys it.
    pub hooked: String,
}

impl Dashboard {
    /// What the repository of `app` is, when it is about to change.
    fn source_now(&self) -> Option<Typed> {
        let Load::Loaded(detail) = &self.app else {
            return None;
        };
        Some(Typed {
            what: detail.app.repository.clone().unwrap_or_default(),
            branch: detail.app.branch.clone(),
            auto: detail.app.auto_deploy,
            bare: false,
        })
    }

    /// Follows the repository and the branch typed.
    pub fn follow_source(&mut self, app: &str) {
        let (Some(now), Some(next)) = (self.source_now(), self.settings.places.source.clone())
        else {
            return;
        };
        let (what, branch) = (next.what.trim(), next.branch.trim());
        let mut kept = serde_json::json!({ "auto_deploy": next.auto });
        if !branch.is_empty() {
            kept["branch"] = branch.into();
        }
        let path = format!("/v1/apps/{app}");
        if what == now.what {
            self.manage("PATCH", path, Some(kept));
        } else if what.is_empty() {
            self.manage("DELETE", format!("{path}/repository"), None);
        } else {
            // The branch it had says nothing of another repository.
            let mut to = serde_json::json!({ "repository": what });
            if !branch.is_empty() && branch != now.branch {
                to["branch"] = branch.into();
            }
            if next.auto != now.auto {
                let auto = serde_json::json!({ "auto_deploy": next.auto });
                let first = Key::Settings(app.to_owned(), Part::Before);
                self.ask(first, "PATCH", path.clone(), Some(auto.to_string()));
            }
            self.manage("PUT", format!("{path}/repository"), Some(to));
        }
    }

    /// Makes the environment typed.
    pub fn add_place(&mut self, app: &str) {
        let new = std::mem::take(&mut self.settings.places.new);
        let mut body = serde_json::json!({ "name": new.what.trim(), "auto_deploy": new.auto });
        if !new.branch.trim().is_empty() {
            body["branch"] = new.branch.trim().into();
        }
        if !new.bare {
            body["from"] = "production".into();
        }
        self.manage("POST", format!("/v1/apps/{app}/environments"), Some(body));
    }

    /// Changes what `place` follows, as typed.
    pub fn change_place(&mut self, app: &str, place: &Place) {
        let Some(typed) = self.settings.places.changed.take() else {
            return;
        };
        let branch = typed.branch.trim();
        let next = Changes {
            branch: (!branch.is_empty()).then(|| branch.to_owned()),
            auto_deploy: typed.auto && !branch.is_empty(),
            rest: place.settings.rest.clone(),
        };
        let path = format!("/v1/apps/{app}/environments/{}", encode(&place.name));
        self.manage("PUT", path, serde_json::to_value(next).ok());
    }
}

impl Dashboard {
    /// Makes the address that deploys `place`; the one before leads nowhere.
    pub fn hang(&mut self, app: &str, place: &str) {
        self.manage("PUT", hook(app, place), None);
    }

    /// Asks when the addresses that deploy `app` were called, if it has some.
    pub(crate) fn ask_called(&mut self, app: &str) {
        let Load::Loaded(all) = &self.settings.places.all else {
            return;
        };
        if all.iter().any(|place| place.hook.is_some()) {
            let key = Key::Settings(app.to_owned(), Part::Places);
            self.ask(key, "GET", format!("/v1/apps/{app}/environments"), None);
        }
    }

    /// Takes it back.
    pub fn unhang(&mut self, app: &str, place: &str) {
        self.manage("DELETE", hook(app, place), None);
    }
}

fn hook(app: &str, place: &str) -> String {
    format!("/v1/apps/{app}/environments/{}/hook", encode(place))
}

/// The address another service calls to have it deployed.
pub(crate) fn hooks(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(all) = d.settings.places.all.clone() else {
        return;
    };
    ui.label(RichText::new(t("An address that deploys it")).strong());
    let text = t(
        "For a site whose texts are written elsewhere (Contentful, Strapi, Sanity…): that service calls it, and the site is built again and put online.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let address = d.platform.address().unwrap_or_default();
    let what = t("Give this address to the other service: it is shown only now.");
    crate::manage::given(d, ui, what, |token| format!("{address}/v1/hooks/{token}"));
    for place in &all {
        let Some(hook) = &place.hook else { continue };
        ui.horizontal_wrapped(|ui| {
            let since = day_time(&hook.since);
            let text = match &hook.used_at {
                Some(at) => fill(t("{}: called on {}"), &[&place.name, &day_time(at)]),
                None => fill(t("{}: made on {}, never called"), &[&place.name, &since]),
            };
            ui.label(text);
            let id = format!("unhang {}", place.name);
            if sure(ui, &mut d.managing, &id, t("Take it back")) {
                d.unhang(app, &place.name);
            }
        });
    }
    let names: Vec<String> = all.iter().map(|place| place.name.clone()).collect();
    let hooked = &mut d.settings.places.hooked;
    crate::closed::which(ui, &names, hooked);
    let name = hooked.clone();
    let has = all
        .iter()
        .any(|place| place.name == name && place.hook.is_some());
    let made = match has {
        true => sure(ui, &mut d.managing, "hang", t("Another address")),
        false => ui
            .add_enabled(
                !d.managing.sending && !name.is_empty(),
                egui::Button::new(t("Make the address")),
            )
            .clicked(),
    };
    if made {
        d.hang(app, &name);
    }
    ui.add_space(8.0);
}

/// Where the code comes from.
pub(crate) fn source(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Some(now) = d.source_now() else { return };
    ui.label(RichText::new(t("Where its code comes from")).strong());
    let mut next = d
        .settings
        .places
        .source
        .clone()
        .unwrap_or_else(|| now.clone());
    let width = ui.available_width().min(320.0);
    ui.add(
        field(&mut next.what)
            .hint_text(t("its address, or owner/name on GitHub"))
            .desired_width(width),
    );
    if !next.what.trim().is_empty() {
        ui.add(
            field(&mut next.branch)
                .hint_text(t("branch"))
                .desired_width(width),
        );
        ui.checkbox(&mut next.auto, t("Put online at each push"));
    }
    let changed = next != now;
    d.settings.places.source = changed.then_some(next);
    if changed {
        ui.horizontal_wrapped(|ui| {
            let save = egui::Button::new(t("Save"));
            if ui.add_enabled(!d.managing.sending, save).clicked() {
                d.follow_source(app);
            }
            if ui.button(t("Cancel")).clicked() {
                d.settings.places.source = None;
            }
        });
    }
    ui.add_space(8.0);
}

/// The other environments.
pub(crate) fn others(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(all) = d.settings.places.all.clone() else {
        return;
    };
    ui.label(RichText::new(t("Its other environments")).strong());
    let text = t(
        "The same application a second time, to try a branch: with its own address, variables, secrets and volumes.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    for place in &all {
        // Production is above; the previews have their own list.
        if place.name != "production" && !place.name.starts_with("preview-") {
            one(d, ui, app, place);
        }
    }
    ui.collapsing(t("A new environment"), |ui| {
        let new = &mut d.settings.places.new;
        ui.add(
            field(&mut new.what)
                .hint_text("staging")
                .desired_width(200.0),
        );
        ui.add(
            field(&mut new.branch)
                .hint_text(t("branch"))
                .desired_width(200.0),
        );
        if !new.branch.trim().is_empty() {
            ui.checkbox(&mut new.auto, t("Put online at each push"));
        }
        let mut like = !new.bare;
        ui.checkbox(
            &mut like,
            t("With the variables and the size of production"),
        );
        new.bare = !like;
        let ready = !new.what.trim().is_empty() && !d.managing.sending;
        let create = egui::Button::new(t("Create"));
        if ui.add_enabled(ready, create).clicked() {
            d.add_place(app);
        }
    });
    ui.add_space(8.0);
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, app: &str, place: &Place) {
    let changing = d.settings.places.changed.as_ref();
    let changing = changing.is_some_and(|typed| typed.what == place.name);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&place.name).strong());
        if let Some(branch) = &place.settings.branch {
            let text = fill(t("follows {}"), &[branch]);
            ui.label(RichText::new(text).color(muted()));
            if place.settings.auto_deploy {
                ui.label(RichText::new(t("at each push")).color(muted()));
            }
        }
        if place.current_release.is_none() {
            ui.label(
                RichText::new(t("nothing there yet: deploy it from the first tab")).color(muted()),
            );
        }
        if !changing && ui.button(t("Change")).clicked() {
            d.settings.places.changed = Some(Typed {
                what: place.name.clone(),
                branch: place.settings.branch.clone().unwrap_or_default(),
                auto: place.settings.auto_deploy,
                bare: false,
            });
        }
        let id = format!("environment {}", place.name);
        if sure(ui, &mut d.managing, &id, t("Delete")) {
            let path = format!("/v1/apps/{app}/environments/{}", encode(&place.name));
            d.manage("DELETE", path, None);
        }
    });
    if !changing {
        return;
    }
    if let Some(typed) = &mut d.settings.places.changed {
        ui.add(
            field(&mut typed.branch)
                .hint_text(t("branch"))
                .desired_width(200.0),
        );
        if !typed.branch.trim().is_empty() {
            ui.checkbox(&mut typed.auto, t("Put online at each push"));
        }
    }
    ui.horizontal_wrapped(|ui| {
        let save = egui::Button::new(t("Save"));
        if ui.add_enabled(!d.managing.sending, save).clicked() {
            d.change_place(app, place);
        }
        if ui.button(t("Cancel")).clicked() {
            d.settings.places.changed = None;
        }
    });
}
