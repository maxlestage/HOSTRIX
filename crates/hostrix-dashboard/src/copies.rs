//! What is copied away from the server, under the machines and under the
//! buckets: how the copies go, one more now, and one put back.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::model::{bytes, day_time};
use crate::ui::{accent, amber, loading, muted, red};
use crate::{Answer, Dashboard, Failure, Key, Load, Screen, model, parse, problem};

/// How long between two readings while something is being done, in seconds.
const AGAIN: f64 = 3.0;

/// What is known of the copies of a machine, of a disk or of a bucket.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CopiesOf {
    /// Its identifier.
    pub id: String,
    /// `machine`, `disk`, `bucket` or `database`.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// What it held at its last copy.
    pub bytes: u64,
    /// The newest first.
    pub copies: Vec<CopyAt>,
    /// When it was last as its newest copy says.
    pub same_at: Option<String>,
    /// What is being done to it.
    pub doing: Option<String>,
    /// Why the last copy failed.
    pub error: Option<String>,
    /// When its newest copy was last read again, whole.
    pub proved_at: Option<String>,
    /// What was wrong then.
    pub proof_error: Option<String>,
    /// When one was last put back.
    pub restored_at: Option<String>,
    /// Why the last one asked for was not.
    pub restore_error: Option<String>,
}

/// A copy there is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CopyAt {
    /// Of when.
    pub at: String,
    /// Where.
    pub places: Vec<String>,
}

/// What the pages show of them.
#[derive(Debug, Clone, Default)]
pub struct Copies {
    /// The organisation they are read for.
    pub organization: String,
    /// All of them.
    pub all: Load<Vec<CopiesOf>>,
    /// Whether nothing is copied elsewhere.
    pub off: bool,
    /// The one about to be put back, and the date of the copy chosen.
    pub restoring: Option<(String, Option<String>)>,
    /// Whether something is being asked.
    pub sending: bool,
    asked_at: f64,
}

impl Dashboard {
    /// Asks for the copies of `organization`.
    pub(crate) fn ask_copies(&mut self, organization: &str) {
        if self.copies.organization != organization {
            self.copies = Copies {
                organization: organization.to_owned(),
                all: Load::Loading,
                ..Copies::default()
            };
        }
        let path = self.of_copies("");
        let key = Key::Copies(organization.to_owned());
        self.ask(key, "GET", path, None);
    }

    fn of_copies(&self, what: &str) -> String {
        let organization = model::encode(&self.copies.organization);
        format!("/v1/organizations/{organization}/copies{what}")
    }

    fn change_copy(&mut self, path: String, body: Option<String>) {
        if !std::mem::replace(&mut self.copies.sending, true) {
            self.said = None;
            self.ask(Key::CopyAsked, "POST", path, body);
        }
    }

    /// Copies `id` now.
    pub fn copy_now(&mut self, id: &str) {
        let path = self.of_copies(&format!("/{}", model::encode(id)));
        self.change_copy(path, None);
    }

    /// Puts the copy chosen back where it comes from.
    pub fn restore_copy(&mut self) {
        if let Some((id, at)) = self.copies.restoring.clone() {
            let path = self.of_copies(&format!("/{}/restore", model::encode(&id)));
            let body = serde_json::json!({ "at": at }).to_string();
            self.change_copy(path, Some(body));
        }
    }

    /// The answers about them.
    pub(crate) fn copies_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Copies(of) if *of == self.copies.organization => {
                self.copies.off = matches!(answer, Err(Failure { status: 503, .. }));
                self.copies.all = parse(answer);
            }
            Key::CopyAsked => {
                self.copies.sending = false;
                match answer {
                    Ok(_) => {
                        self.copies.restoring = None;
                        let of = self.copies.organization.clone();
                        self.ask_copies(&of);
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            _ => {}
        }
    }
}

/// The part of a page about the copies of what is of these `kinds`.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui, kinds: &[&str]) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("Copies elsewhere")).strong());
    if d.copies.off {
        let text = t(
            "Nothing is copied away from this server: a bucket chosen for its backups takes that too; or to, in [copies], says where.",
        );
        ui.label(RichText::new(text).color(amber()));
        if ui.button(t("The backups of this server")).clicked() {
            d.open(Screen::Backups);
        }
        return;
    }
    if loading(ui, &d.copies.all) {
        return;
    }
    let Load::Loaded(all) = d.copies.all.clone() else {
        return;
    };
    if all.iter().any(|of| of.doing.is_some()) {
        let now = ui.input(|i| i.time);
        if now - d.copies.asked_at > AGAIN {
            d.copies.asked_at = now;
            let of = d.copies.organization.clone();
            d.ask_copies(&of);
        }
        let after = std::time::Duration::from_millis(500);
        ui.ctx().request_repaint_after(after);
    }
    let shown: Vec<&CopiesOf> = all
        .iter()
        .filter(|of| kinds.contains(&of.kind.as_str()))
        .collect();
    if shown.is_empty() {
        ui.label(RichText::new(t("No copy yet: the first one is to come.")).color(muted()));
    }
    for of in shown {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, of);
        });
    }
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, of: &CopiesOf) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&of.name).strong());
        let (how, color) = match (&of.doing, &of.error, &of.proof_error) {
            (Some(doing), ..) => (tw(doing), amber()),
            (_, Some(_), _) | (.., Some(_)) => (tw("failed"), red()),
            _ if of.copies.is_empty() => (t("The first one is to come"), muted()),
            _ => (t("copied"), accent()),
        };
        ui.label(RichText::new("●").color(color));
        ui.label(RichText::new(how).color(color));
        ui.label(RichText::new(bytes(of.bytes)).color(muted()));
    });
    let dated = |ui: &mut egui::Ui, text: &str, at: &Option<String>| {
        if let Some(at) = at {
            let line = fill(text, &[&day_time(at)]);
            ui.label(RichText::new(line).color(muted()));
        }
    };
    dated(ui, t("As it was: {} (UTC)"), &of.same_at);
    dated(ui, t("Read again, whole: {} (UTC)"), &of.proved_at);
    dated(ui, t("Put back: {} (UTC)"), &of.restored_at);
    let wrong = [&of.error, &of.proof_error, &of.restore_error];
    for wrong in wrong.into_iter().flatten() {
        ui.label(RichText::new(wrong).color(red()));
    }
    let sending = d.copies.sending;
    let chosen = match &d.copies.restoring {
        Some((id, at)) if *id == of.id => at.clone(),
        _ => {
            ui.add_enabled_ui(!sending && of.doing.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t("Copy now")).clicked() {
                        d.copy_now(&of.id);
                    }
                    let newest = of.copies.first().map(|copy| copy.at.clone());
                    let back = egui::Button::new(t("Put back"));
                    if ui.add_enabled(newest.is_some(), back).clicked() {
                        d.copies.restoring = Some((of.id.clone(), newest));
                    }
                });
            });
            return;
        }
    };
    ui.label(t("Which copy?"));
    for copy in &of.copies {
        let text = format!("{} · {}", day_time(&copy.at), copy.places.join(", "));
        let this = chosen.as_ref() == Some(&copy.at);
        if ui.selectable_label(this, text).clicked() {
            d.copies.restoring = Some((of.id.clone(), Some(copy.at.clone())));
        }
    }
    let (text, color) = if of.kind == "bucket" {
        let text = t("What is missing comes back; what is there stays as it is.");
        (text, muted())
    } else if of.kind == "database" {
        let text = t("It is as it was then. What it holds now can be gone back to as well.");
        (text, muted())
    } else {
        let text = t(
            "What it holds since, and its snapshots, are lost. A machine that runs is stopped for it, then started again.",
        );
        (text, red())
    };
    ui.label(RichText::new(text).color(color));
    ui.horizontal_wrapped(|ui| {
        let confirm = egui::Button::new(t("Confirm"));
        if ui.add_enabled(!sending, confirm).clicked() {
            d.restore_copy();
        }
        if ui.button(t("Cancel")).clicked() {
            d.copies.restoring = None;
        }
    });
}
