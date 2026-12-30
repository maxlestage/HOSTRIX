//! An application whose files are sent from here, without a repository: an
//! archive of the project, or a page alone.

use egui::RichText;
use serde::Deserialize;

use crate::buckets::weight;
use crate::i18n::{fill, t};
use crate::model::day_time;
use crate::ui::{field, muted};
use crate::{Answer, Dashboard, Key, Load, Screen};

/// What was chosen on this device, that the browser holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chosen {
    /// Their names.
    pub names: Vec<String>,
    /// What they weigh.
    pub bytes: u64,
}

/// How files are chosen where the dashboard runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Choosing {
    /// They are not.
    #[default]
    Not,
    /// By touching a button.
    Touch,
    /// By dropping them on the window.
    Drop,
}

/// The files an application is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AppFiles {
    /// What was sent.
    pub name: String,
    /// How many there are.
    pub files: u64,
    /// What they weigh, packed.
    pub bytes: u64,
    /// When.
    pub sent_at: String,
}

#[derive(Debug, Deserialize)]
struct Received {
    left_out: Vec<String>,
}

/// What is being done with files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilesForm {
    /// The name of the application, for a new one.
    pub name: String,
    /// Whether they are being sent.
    pub sending: bool,
    /// The new application they are for, while it is made.
    pub to: Option<String>,
    /// Whether they stay chosen on the next page.
    keep: bool,
}

/// The name of an application from that of a file: `shop` from
/// `shop-main.zip`.
fn name_of(file: &str) -> String {
    let lower = file.to_lowercase();
    let mut name = lower.as_str();
    for ending in [".zip", ".tar.gz", ".tgz", ".tar", ".gz", ".html", ".htm"] {
        name = name.strip_suffix(ending).unwrap_or(name);
    }
    for branch in ["-main", "-master"] {
        name = name.strip_suffix(branch).unwrap_or(name);
    }
    match name {
        "index" => String::new(),
        name => crate::github::app_name(name),
    }
}

impl Dashboard {
    /// Makes an application, then sends it the files chosen.
    pub fn create_app_of_files(&mut self) {
        let Some(chosen) = self.platform.chosen() else {
            return;
        };
        let name = match self.files_form.name.trim() {
            "" => name_of(chosen.names.first().map_or("", String::as_str)),
            typed => typed.to_owned(),
        };
        self.said = None;
        self.files_form.sending = true;
        self.files_form.to = Some(name.clone());
        let body = serde_json::json!({ "name": name });
        let key = Key::AppCreated(name);
        self.ask(key, "POST", "/v1/apps".into(), Some(body.to_string()));
    }

    /// Sends the files chosen to `app`, that they are deployed on after.
    pub fn send_files(&mut self, app: &str) {
        self.said = None;
        self.files_form.sending = true;
        let path = format!("/v1/files/{app}");
        self.ask_with_files(Key::FilesSent(app.to_owned()), path);
    }

    /// Those chosen for one page are not for the next.
    pub(crate) fn leave_files(&mut self) {
        if !self.files_form.sending && !std::mem::take(&mut self.files_form.keep) {
            self.files_form = FilesForm::default();
            self.platform.forget_chosen();
        }
    }

    /// The files arrived, or not.
    pub(crate) fn files_sent(&mut self, app: String, answer: &Answer) {
        self.files_form.sending = false;
        if self.refused(answer) {
            // Nothing is lost: they are still chosen, and it is there.
            if self.screen == Screen::Github {
                self.files_form.keep = true;
                self.open(Screen::App(app));
                self.open_tab(crate::AppTab::Settings);
                self.refused(answer);
            }
            return;
        }
        self.platform.forget_chosen();
        self.files_form = FilesForm::default();
        self.ask(
            Key::FirstDeployment(app.clone()),
            "POST",
            format!("/v1/apps/{app}/environments/production/deploy"),
            Some("{}".into()),
        );
        // Who went elsewhere meanwhile stays there.
        if self.screen != Screen::Github && self.shown_app().as_ref() != Some(&app) {
            return;
        }
        self.open(Screen::App(app));
        if let Ok(text) = answer
            && let Ok(received) = serde_json::from_str::<Received>(text)
            && !received.left_out.is_empty()
        {
            let left = received.left_out.join(", ");
            let said = t("Sent, but for {}: a secret goes in the secrets, the rest is made again.");
            self.said = Some((true, fill(said, &[&left])));
        }
    }
}

/// The button that chooses, and what was chosen; whether there is something to
/// send.
fn choose(d: &mut Dashboard, ui: &mut egui::Ui) -> bool {
    let width = ui.available_width();
    match d.platform.choosing() {
        Choosing::Not => {
            ui.label(RichText::new(t("In a terminal: hostrix send")).color(muted()));
            return false;
        }
        Choosing::Drop => {
            ui.label(t("Drop the archive on this window."));
        }
        Choosing::Touch => {
            let button = egui::Button::new(t("Choose the files")).min_size(egui::vec2(width, 40.0));
            let button = ui.add_enabled(!d.files_form.sending, button);
            // The browser opens its own window only for its own button: it is
            // put there, unseen, where all of it shows.
            let place = button.rect.intersect(ui.clip_rect());
            if button.enabled() && place.height() > 20.0 {
                d.choose_at = Some((place, t("Choose the files")));
            }
        }
    }
    let Some(chosen) = d.platform.chosen() else {
        return false;
    };
    let first = chosen.names.first().map_or("", String::as_str);
    let name = match chosen.names.len() {
        0 | 1 => first.to_owned(),
        many => format!("{first} +{}", many - 1),
    };
    let weighs = weight(chosen.bytes);
    ui.label(RichText::new(format!("{name} · {weighs}")).strong());
    true
}

fn send(d: &Dashboard, ui: &mut egui::Ui, ready: bool) -> bool {
    if d.files_form.sending {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(t("Sending the files…"));
        });
        return false;
    }
    let button = egui::Button::new(t("Send and deploy"));
    ui.add_enabled(ready, button).clicked()
}

/// A new application, from files.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("The files of this device")).strong());
    let text = t(
        "Without a repository: a .zip or .tar.gz of the project, as GitHub or your computer makes it, or a page alone (.html). 100 MiB at most.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let ready = choose(d, ui);
    if !ready && !d.files_form.sending {
        return;
    }
    let names = d.platform.chosen().unwrap_or_default().names;
    let name = name_of(names.first().map_or("", String::as_str));
    let width = ui.available_width();
    let typed = field(&mut d.files_form.name).desired_width(width);
    let none = name.is_empty();
    ui.add(typed.hint_text(match none {
        true => t("Name of the application").to_owned(),
        false => name,
    }));
    let ready = ready && (!none || !d.files_form.name.trim().is_empty());
    if send(d, ui, ready) {
        d.create_app_of_files();
    }
}

/// The files `app` is, to send others.
pub(crate) fn source(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(detail) = &d.app else { return };
    if detail.app.repository.is_some() || detail.image.is_some() {
        return;
    }
    let now = detail.files.clone();
    ui.label(RichText::new(t("The files it is")).strong());
    let text = match &now {
        Some(_) => t("Others replace them; going back, those of before are put online again."),
        None => t("Nothing to deploy yet: send its files, or give its repository below."),
    };
    ui.label(RichText::new(text).small().color(muted()));
    if let Some(its) = now {
        let bytes = weight(its.bytes);
        let count = its.files.to_string();
        let text = fill(
            t("{} · {} file(s) · {} · sent on {}"),
            &[&its.name, &count, &bytes, &day_time(&its.sent_at)],
        );
        ui.label(text);
    }
    let ready = choose(d, ui);
    if (ready || d.files_form.sending) && send(d, ui, ready) {
        d.send_files(app);
    }
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::name_of;

    #[test]
    fn a_file_gives_a_name() {
        for (file, name) in [
            ("shop-main.zip", "shop"),
            ("My Shop.tar.gz", "my-shop"),
            ("site.HTML", "site"),
            ("index.html", ""),
            ("", ""),
        ] {
            assert_eq!(name_of(file), name, "{file}");
        }
    }
}
