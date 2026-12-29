//! The backups of the whole server: where they go, what is kept there, and
//! sending them to a bucket without a terminal.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::manage::sure;
use crate::model::day_time;
use crate::supply::BACKUPS;
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem, supply};

const PATH: &str = "/v1/server/backups";
/// How long between two looks at a backup being made, in seconds.
const AGAIN: f64 = 3.0;

/// `GET /v1/server/backups`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Sent {
    /// Why where they go is not decided here.
    pub why_not: Option<String>,
    /// The bucket chosen from here.
    pub bucket: Option<Chosen>,
    /// Where they go.
    pub places: Vec<Place>,
    /// Hours between two.
    pub every_hours: u32,
    /// Whether the keys of the server go with them.
    pub sealed: bool,
    /// Whether one is being made.
    pub running: bool,
    /// Why the last one failed.
    pub last_error: Option<String>,
}

/// A bucket, without its secret key.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Chosen {
    /// Its address.
    pub endpoint: String,
    /// Its name.
    pub bucket: String,
    /// The folder in it.
    pub prefix: String,
    /// Its region.
    pub region: String,
    /// The id of the key.
    pub access_key_id: String,
}

/// A place they go to, and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Place {
    /// What it is.
    pub at: String,
    /// How many it holds.
    pub kept: u64,
    /// When the newest was made.
    pub newest_at: Option<String>,
    /// Why it does not answer.
    pub error: Option<String>,
}

/// A bucket, as it is typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form {
    /// Its address.
    pub endpoint: String,
    /// Its name.
    pub bucket: String,
    /// The folder in it.
    pub prefix: String,
    /// Its region.
    pub region: String,
    /// The id of the key.
    pub id: String,
    /// The key.
    pub key: String,
    /// The passphrase, when one is wanted.
    pub passphrase: String,
    /// Whether the backups found there are those of this server.
    pub mine: bool,
}

impl Form {
    /// Whether enough is typed. The bucket may be in the address.
    fn ready(&self) -> bool {
        [&self.endpoint, &self.id, &self.key]
            .iter()
            .all(|field| !field.trim().is_empty())
    }
}

/// What the page shows.
#[derive(Debug, Clone, Default)]
pub struct Destination {
    /// How they go.
    pub seen: Load<Sent>,
    /// The bucket being typed.
    pub form: Form,
    /// The passphrase made for it, until it is put away.
    pub passphrase: Option<String>,
    asked_at: f64,
}

/// What hostrixd answers to a choice.
#[derive(Deserialize)]
struct Kept {
    passphrase: Option<String>,
}

impl Dashboard {
    /// Asks how the backups of the server go.
    pub(crate) fn ask_destination(&mut self) {
        self.destination.seen = Load::Loading;
        self.ask(Key::Destination, "GET", PATH.into(), None);
    }

    /// Sends them to the bucket typed.
    pub fn send_backups(&mut self) {
        let form = &self.destination.form;
        let mut body = serde_json::json!({
            "endpoint": form.endpoint.trim(),
            "bucket": form.bucket.trim(),
            "prefix": form.prefix.trim(),
            "region": form.region.trim(),
            "access_key_id": form.id.trim(),
            "secret_access_key": form.key.trim(),
            "mine": form.mine,
        });
        if !form.passphrase.trim().is_empty() {
            body["passphrase"] = form.passphrase.trim().into();
        }
        self.supply_asked(BACKUPS, true, "PUT", PATH.into(), Some(body.to_string()));
    }

    /// No longer sends them there.
    pub fn stop_backups(&mut self) {
        self.supply_asked(BACKUPS, false, "DELETE", PATH.into(), None);
    }

    /// Makes one now.
    pub fn back_server_up(&mut self) {
        self.said = None;
        self.ask(Key::DestinationAsked, "POST", PATH.into(), None);
    }

    /// The choice was taken: what it answered, once.
    pub(crate) fn destination_kept(&mut self, body: &str) {
        self.destination.form = Form::default();
        if let Ok(Kept {
            passphrase: Some(made),
        }) = serde_json::from_str(body)
        {
            self.destination.passphrase = Some(made);
        }
    }

    pub(crate) fn destination_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Destination => {
                let running =
                    |seen: &Load<Sent>| matches!(seen, Load::Loaded(seen) if seen.running);
                let was = running(&self.destination.seen);
                self.destination.seen = parse(answer);
                // Its end is seen where it is kept, or by why it failed.
                if was && !running(&self.destination.seen) {
                    self.said = None;
                }
            }
            Key::DestinationAsked => match answer {
                Ok(_) => {
                    self.ask(Key::Destination, "GET", PATH.into(), None);
                }
                Err(failure) => self.said = Some((false, problem(failure))),
            },
            _ => {}
        }
    }
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Backups")) {
        d.open(Screen::Backups);
        return;
    }
    said(d, ui);
    passphrase(d, ui);
    if supply::coming(d, ui) || loading(ui, &d.destination.seen) {
        return;
    }
    let Load::Loaded(seen) = d.destination.seen.clone() else {
        return;
    };
    if seen.places.is_empty() {
        let text = t("This server is not backed up: lost, nothing of it would come back.");
        ui.label(RichText::new(text).color(amber()).strong());
    }
    for place in &seen.places {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(&place.at).strong());
            if let Some(error) = &place.error {
                ui.label(RichText::new(error).color(red()));
                return;
            }
            let (text, color) = match &place.newest_at {
                Some(at) => {
                    let (kept, at) = (place.kept.to_string(), day_time(at));
                    let text = fill(t("{} kept, the newest of {} (UTC)"), &[&kept, &at]);
                    (text, accent())
                }
                None => (t("No backup there yet.").to_owned(), amber()),
            };
            ui.label(RichText::new(text).color(color));
        });
    }
    if let Some(error) = &seen.last_error {
        let text = fill(t("The last one failed: {}"), &[error]);
        ui.label(RichText::new(text).color(red()));
    }
    if !seen.places.is_empty() {
        let text = fill(t("One every {} hours."), &[&seen.every_hours.to_string()]);
        ui.label(RichText::new(text).color(muted()));
        if !seen.sealed {
            let text = t(
                "The keys of the server do not go with them: without its folder of secrets, they restore nothing. A passphrase would seal them in: it is asked when a bucket is chosen here, or is that of [backups].",
            );
            ui.label(RichText::new(text).color(amber()));
        }
        if seen.running {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(t("A backup is being made."));
            });
            follow(d, ui);
        } else if ui.button(t("Back up now")).clicked() {
            d.back_server_up();
        }
    }
    ui.add_space(12.0);
    if let Some(why) = &seen.why_not {
        ui.label(RichText::new(why).color(muted()));
        return;
    }
    if let Some(chosen) = &seen.bucket {
        if sure(
            ui,
            &mut d.managing,
            "backups-off",
            t("No longer send them there"),
        ) {
            d.stop_backups();
        }
        ui.add_space(12.0);
        let chosen = chosen.clone();
        ui.collapsing(t("Another bucket, or another key"), |ui| {
            if d.destination.form.endpoint.is_empty() && ui.button(t("The same bucket")).clicked() {
                let form = &mut d.destination.form;
                form.endpoint = chosen.endpoint;
                form.bucket = chosen.bucket;
                form.prefix = chosen.prefix;
                form.region = chosen.region;
                form.id = chosen.access_key_id;
            }
            form(d, ui);
        });
    } else {
        ui.label(RichText::new(t("Send them to a bucket")).strong());
        form(d, ui);
    }
}

/// Looks again while one is being made, without hiding the page.
fn follow(d: &mut Dashboard, ui: &egui::Ui) {
    let now = ui.input(|i| i.time);
    if now - d.destination.asked_at > AGAIN {
        d.destination.asked_at = now;
        d.ask(Key::Destination, "GET", PATH.into(), None);
    }
    let after = std::time::Duration::from_secs(1);
    ui.ctx().request_repaint_after(after);
}

/// The passphrase made for the bucket, until it is put away.
fn passphrase(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Some(made) = d.destination.passphrase.clone() else {
        return;
    };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = t(
            "Keep this passphrase, away from this server: with the bucket, it brings everything back on another one. It is not shown again.",
        );
        ui.label(RichText::new(text).color(amber()));
        ui.add(egui::Label::new(RichText::new(&made).monospace().strong()).wrap());
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(made.clone());
            }
            if ui.button(t("I kept it")).clicked() {
                d.destination.passphrase = None;
            }
        });
    });
    ui.add_space(8.0);
}

fn form(d: &mut Dashboard, ui: &mut egui::Ui) {
    let text = t(
        "Any provider with S3 buckets: Cloudflare R2, OVHcloud, Scaleway, Backblaze, AWS… Everything is encrypted before it leaves.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let form = &mut d.destination.form;
    let line = |ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String, hidden| {
        ui.label(label);
        let edit = crate::ui::field(value)
            .id_salt(("destination", label))
            .hint_text(hint)
            .password(hidden)
            .desired_width(ui.available_width());
        ui.add(edit);
    };
    let endpoint = "https://s3.example.com";
    line(
        ui,
        t("Its address (S3)"),
        endpoint,
        &mut form.endpoint,
        false,
    );
    line(ui, t("The bucket"), "", &mut form.bucket, false);
    line(ui, t("The id of the key"), "", &mut form.id, false);
    line(ui, t("The secret key"), "", &mut form.key, true);
    ui.collapsing(t("More"), |ui| {
        let folder = t("A folder in it, one a server");
        line(ui, folder, "", &mut form.prefix, false);
        line(ui, t("Its region"), "auto", &mut form.region, false);
        let own = t("A passphrase of yours, 12 characters or more");
        line(ui, own, "", &mut form.passphrase, true);
        ui.checkbox(
            &mut form.mine,
            t("The backups already there are those of this server"),
        );
    });
    let text = t(
        "A small file is written and read there first. HOSTRIX then starts again, a few seconds; so do the native applications that are not services of systemd.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let ready = form.ready() && !d.supply.sending;
    let button = egui::Button::new(t("Send the backups there"))
        .min_size(egui::vec2(ui.available_width(), 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.send_backups();
    }
}
