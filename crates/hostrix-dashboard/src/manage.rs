//! What the pages that manage the cloud have in common: a change is sent
//! once, confirmed when it matters, and what it gives once is shown.

use egui::RichText;
use serde::de::DeserializeOwned;

use crate::i18n::t;
use crate::ui::amber;
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// A change being made.
#[derive(Debug, Clone, Default)]
pub struct Manage {
    /// Whether an answer is awaited.
    pub sending: bool,
    /// What was tapped once, and waits to be confirmed.
    pub armed: Option<String>,
    /// What the server gives once, and the page it is shown on.
    pub given: Option<(Screen, String)>,
}

impl Dashboard {
    /// Sends a change from the page shown.
    pub(crate) fn manage(
        &mut self,
        method: &'static str,
        path: String,
        body: Option<serde_json::Value>,
    ) {
        if std::mem::replace(&mut self.managing.sending, true) {
            return;
        }
        self.said = None;
        self.managing.armed = None;
        let key = Key::Managed(self.screen.clone());
        self.ask(key, method, path, body.map(|body| body.to_string()));
    }

    pub(crate) fn managed(&mut self, screen: Screen, answer: &Answer) {
        self.managing.sending = false;
        if std::mem::take(&mut self.settings.deciding) && answer.is_ok() {
            self.settings.decided = true;
            self.settings.typed = None;
        }
        // The status page sent is closed once it is written, not before.
        let page = &mut self.organizations.writing;
        if page
            .as_mut()
            .is_some_and(|page| std::mem::take(&mut page.sent))
            && answer.is_ok()
        {
            *page = None;
        }
        let shown = self.screen == screen;
        match answer {
            Err(failure) if shown => self.said = Some((false, problem(failure))),
            Err(_) => {}
            Ok(body) => {
                let given = serde_json::from_str::<serde_json::Value>(body).ok();
                let token = given.as_ref().and_then(|given| given["token"].as_str());
                if let Some(token) = token {
                    self.managing.given = Some((screen.clone(), token.to_owned()));
                }
                if shown {
                    // What does not follow the change, when the server says it.
                    let warned = given
                        .as_ref()
                        .and_then(|given| given["warnings"].as_array());
                    let warned = warned.into_iter().flatten().filter_map(|one| one.as_str());
                    let words: Vec<&str> = std::iter::once(t("Done.")).chain(warned).collect();
                    self.said = Some((true, words.join(" ")));
                }
            }
        }
        if !shown {
            return;
        }
        // Refused because it changed, or done: here is what it is now.
        match screen {
            Screen::Organizations => self.ask_organizations(),
            Screen::Extensions => self.ask_extensions(),
            Screen::Users => self.ask(Key::Users, "GET", "/v1/users".into(), None),
            Screen::Cluster(name) => self.ask_cluster(&name),
            Screen::Me => self.ask_tokens(),
            Screen::Github => self.ask_github(),
            Screen::Backups => self.ask_gone(),
            Screen::Machines => self.ask_machines(),
            Screen::Services => self.ask_services(),
            Screen::Bills => self.ask_bills(),
            Screen::Databases => self.ask_databases(),
            Screen::Buckets => self.ask_buckets(),
            Screen::App(name) => {
                self.ask_app(&name);
                self.ask_settings(&name);
            }
            _ => {}
        }
    }
}

/// What was read, or what was there when it could not be: a page that is
/// asked again does not blink.
pub(crate) fn renew<T: DeserializeOwned>(old: &mut Load<T>, answer: &Answer) {
    *old = parse(answer);
}

/// A button that is confirmed: whether it was tapped twice.
pub(crate) fn sure(ui: &mut egui::Ui, managing: &mut Manage, id: &str, label: &str) -> bool {
    let ready = !managing.sending;
    if managing.armed.as_deref() != Some(id) {
        if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
            managing.armed = Some(id.to_owned());
        }
        return false;
    }
    ui.label(RichText::new(format!("{label}: {}", t("Sure?"))).color(amber()));
    let yes = egui::Button::new(t("Yes")).min_size(egui::vec2(64.0, 40.0));
    let yes = ui.add_enabled(ready, yes).clicked();
    if ui.button(t("Cancel")).clicked() {
        managing.armed = None;
    }
    yes
}

/// What the server gave once for this page, as `shown` makes it, until it is
/// put away.
pub(crate) fn given(
    d: &mut Dashboard,
    ui: &mut egui::Ui,
    what: &str,
    shown: impl Fn(&str) -> String,
) {
    let Some((screen, token)) = &d.managing.given else {
        return;
    };
    if *screen != d.screen {
        return;
    }
    let text = shown(token);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(what).color(amber()));
        ui.add(egui::Label::new(RichText::new(&text).monospace()).wrap());
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(text.clone());
            }
            if ui.button(t("I kept them")).clicked() {
                d.managing.given = None;
            }
        });
    });
}

/// Which role one gives, among those of an organisation.
pub(crate) fn roles(ui: &mut egui::Ui, roles: &[&'static str], chosen: &mut String) {
    ui.horizontal_wrapped(|ui| {
        for role in roles {
            let on = chosen == role;
            if ui.selectable_label(on, crate::i18n::tw(role)).clicked() {
                (*role).clone_into(chosen);
            }
        }
    });
}
