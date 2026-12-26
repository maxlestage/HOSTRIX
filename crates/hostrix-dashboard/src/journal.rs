//! The audit log: who did what, and whether nothing of it was changed.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::model::{day_time, encode};
use crate::ui::{accent, loading, muted, red};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, parse};

/// Something done.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Entry {
    /// Its number.
    pub seq: i64,
    /// When.
    pub at: String,
    /// Who: `{user}`, `{system}` or `{webhook}`.
    pub actor: serde_json::Value,
    /// What (`app.deploy`).
    pub action: String,
    /// To what.
    pub target: Option<String>,
    /// From where.
    pub ip: Option<String>,
}

/// Whether the log is whole.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Integrity {
    /// Whether nothing of it was changed.
    pub intact: bool,
    /// How many entries it has.
    pub entries: i64,
    /// What is wrong with it.
    pub problems: Vec<String>,
}

/// How many are read at once.
const PAGE: usize = 50;

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Journal {
    /// The entries read, the newest first.
    pub entries: Load<Vec<Entry>>,
    /// Whether there are more before them.
    pub more: bool,
    /// The action searched (`app.deploy`).
    pub action: String,
    /// Whether it is whole, once asked.
    pub integrity: Load<Integrity>,
}

impl Dashboard {
    /// Reads the log, from its last entry; or, `on`, what came before what
    /// is read.
    pub fn ask_journal(&mut self, on: bool) {
        let mut path = format!("/v1/audit?limit={PAGE}");
        let action = self.journal.action.trim();
        if !action.is_empty() {
            path += &format!("&action={}", encode(action));
        }
        match &self.journal.entries {
            Load::Loaded(read) if on => {
                let Some(last) = read.last() else { return };
                path += &format!("&before={}", last.seq);
            }
            _ => self.journal.entries = Load::Loading,
        }
        self.ask(Key::Journal(on), "GET", path, None);
    }

    /// The answers of this page.
    pub(crate) fn journal_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Journal(on) => {
                let read = parse::<Vec<Entry>>(answer);
                self.journal.more = matches!(&read, Load::Loaded(read) if read.len() == PAGE);
                match (read, &mut self.journal.entries) {
                    (Load::Loaded(read), Load::Loaded(entries)) if *on => entries.extend(read),
                    (read, entries) => *entries = read,
                }
            }
            Key::JournalChecked => self.journal.integrity = parse(answer),
            _ => {}
        }
    }

    /// Who `actor` is, by the address of the account when it is known.
    fn who(&self, actor: &serde_json::Value) -> String {
        if let Some(id) = actor["user"].as_str() {
            if let Load::Loaded(users) = &self.users
                && let Some(user) = users.iter().find(|user| user.id == id)
            {
                return user.email.clone();
            }
            if let Load::Loaded(me) = &self.me
                && me.id == id
            {
                return me.email.clone();
            }
            return id.to_owned();
        }
        let program = actor["system"].as_str().or(actor["webhook"].as_str());
        program.unwrap_or("?").to_owned()
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Journal")) {
        d.open(Screen::Journal);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let search = egui::TextEdit::singleline(&mut d.journal.action);
        let search = ui.add(search.hint_text("app.deploy").desired_width(180.0));
        let enter = search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.button(t("Search")).clicked() || enter {
            d.ask_journal(false);
        }
        let asked = matches!(d.journal.integrity, Load::Loading);
        let check = egui::Button::new(t("Check it is whole"));
        if ui.add_enabled(!asked, check).clicked() {
            d.journal.integrity = Load::Loading;
            let path = "/v1/audit/integrity".to_owned();
            d.ask(Key::JournalChecked, "GET", path, None);
        }
    });
    match &d.journal.integrity {
        Load::NotAsked => {}
        Load::Loaded(found) if found.intact => {
            let text = t("Whole: nothing of its {} entries was changed.");
            let text = fill(text, &[&found.entries.to_string()]);
            ui.label(RichText::new(text).color(accent()));
        }
        Load::Loaded(found) => {
            let text = t("It was changed, or damaged:");
            ui.label(RichText::new(text).strong().color(red()));
            for problem in found.problems.iter().take(20) {
                ui.label(problem);
            }
        }
        other => {
            loading(ui, other);
        }
    }
    if loading(ui, &d.journal.entries) {
        return;
    }
    let Load::Loaded(entries) = &d.journal.entries else {
        return;
    };
    if entries.is_empty() {
        ui.label(t("Nothing."));
    }
    for entry in entries {
        ui.add_space(4.0);
        ui.label(RichText::new(entry.action.as_str()).strong());
        if let Some(target) = &entry.target {
            ui.label(target);
        }
        let mut line = format!("{} · {}", day_time(&entry.at), d.who(&entry.actor));
        if let Some(ip) = &entry.ip {
            line += &format!(" · {ip}");
        }
        ui.label(RichText::new(line).small().color(muted()));
    }
    if d.journal.more && ui.button(t("Before that")).clicked() {
        d.ask_journal(true);
    }
}
