//! What the server gives beside the applications, decided from here: whether
//! it runs databases, whether it has buckets, and what they have.

use egui::RichText;
use serde::Deserialize;

use crate::destination::Sent;
use crate::i18n::{fill, t};
use crate::machines::{gib, mib};
use crate::manage::sure;
use crate::model::encode;
use crate::ui::{amber, muted};
use crate::{Answer, Dashboard, Key, Load, parse, problem};

const PATH: &str = "/v1/server/services";
/// The backups of the server, among what it starts again for.
pub(crate) const BACKUPS: &str = "backups";
/// The address of HOSTRIX, too.
pub(crate) const ADDRESS: &str = "address";
/// And the domain of the applications.
pub(crate) const DOMAIN: &str = "domain";
/// How long between two looks at a server that starts again, in seconds.
const AGAIN: f64 = 2.0;
/// How long it is waited for.
const PATIENCE: f64 = 120.0;

/// `GET /v1/server/services`, one of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Service {
    /// `databases`, `objects`, `cluster`, `vulnerabilities` or `previews`.
    pub name: String,
    /// Whether it is on.
    pub enabled: bool,
    /// Why it cannot be turned on, or decided here.
    pub why_not: Option<String>,
    /// What it has, or is proposed.
    pub room: Option<Room>,
}

/// What a service has, and what there is, in MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Room {
    /// Its memory.
    pub memory_mib: u64,
    /// Its disk.
    pub disk_mib: u64,
    /// The memory of the server.
    pub server_memory_mib: u64,
    /// What is free on its disk.
    pub free_disk_mib: u64,
}

/// What the pages show of them.
#[derive(Debug, Clone, Default)]
pub struct Supply {
    /// Each of them.
    pub all: Load<Vec<Service>>,
    /// The memory and the disk typed for the databases, in GiB.
    pub typed: Option<(String, String)>,
    /// What was asked, until the server says so: which, on or off.
    pub coming: Option<(String, bool)>,
    /// Whether it is being asked.
    pub sending: bool,
    since: Option<f64>,
    asked_at: f64,
}

/// What hostrixd answers to a choice.
#[derive(Deserialize)]
struct Kept {
    restarts: bool,
}

impl Dashboard {
    fn ask_supply(&mut self) {
        let path = match &self.supply.coming {
            Some((name, _)) if name == BACKUPS => "/v1/server/backups",
            Some((name, _)) if name == ADDRESS || name == DOMAIN => "/v1/server/address",
            _ => PATH,
        };
        self.ask(Key::Supply, "GET", path.into(), None);
    }

    /// Asks the server for `name`, on or off: it starts again with it.
    pub(crate) fn supply_asked(
        &mut self,
        name: &str,
        enabled: bool,
        method: &'static str,
        path: String,
        body: Option<String>,
    ) {
        if std::mem::replace(&mut self.supply.sending, true) {
            return;
        }
        self.said = None;
        self.managing.armed = None;
        self.supply.since = None;
        self.supply.coming = Some((name.to_owned(), enabled));
        self.ask(Key::SupplyChosen, method, path, body);
    }

    /// Turns the service `name` on or off, with what was typed for it.
    pub fn turn_service(&mut self, name: &str, enabled: bool) {
        let mut body = serde_json::json!({ "enabled": enabled });
        if let (true, Some((memory, disk))) = (enabled, &self.supply.typed) {
            body["memory_mib"] = mib(memory).into();
            body["disk_mib"] = mib(disk).into();
        }
        let path = format!("{PATH}/{}", encode(name));
        self.supply_asked(name, enabled, "PUT", path, Some(body.to_string()));
    }

    /// Whether the server said it has the service `name`.
    pub(crate) fn has(&self, name: &str) -> bool {
        matches!(&self.supply.all, Load::Loaded(all)
            if all.iter().any(|one| one.name == name && one.enabled))
    }

    /// Whether the server said it goes without the service `name`.
    pub(crate) fn goes_without(&self, name: &str) -> bool {
        matches!(&self.supply.all, Load::Loaded(all)
            if all.iter().any(|one| one.name == name && !one.enabled))
    }

    /// The answers about them.
    pub(crate) fn supply_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Supply => {
                let Some((name, wanted)) = self.supply.coming.clone() else {
                    self.supply.all = parse(answer);
                    return;
                };
                // While it starts again, nothing answers.
                let (come, all) = if name == BACKUPS {
                    let Load::Loaded(sent) = parse::<Sent>(answer) else {
                        return;
                    };
                    (sent.places.is_empty() != wanted, Load::NotAsked)
                } else if name == ADDRESS {
                    let Some(arrived) = self.arrived(answer) else {
                        return;
                    };
                    (arrived, Load::NotAsked)
                } else if name == DOMAIN {
                    let Some(named) = self.named(answer) else {
                        return;
                    };
                    (named, Load::NotAsked)
                } else {
                    let Load::Loaded(all) = parse::<Vec<Service>>(answer) else {
                        return;
                    };
                    let come = all.iter().any(|o| o.name == name && o.enabled == wanted);
                    (come, Load::Loaded(all))
                };
                if come && self.supply.since.is_some() {
                    self.supply = Supply {
                        all,
                        ..Supply::default()
                    };
                    self.open(self.screen.clone());
                    self.said = Some((true, t("Done.").to_owned()));
                }
            }
            Key::SupplyChosen => {
                self.supply.sending = false;
                match answer {
                    Ok(body) => {
                        if matches!(&self.supply.coming, Some((name, _)) if name == BACKUPS) {
                            self.destination_kept(body);
                        }
                        let kept = serde_json::from_str::<Kept>(body);
                        if kept.is_ok_and(|kept| kept.restarts) {
                            return;
                        }
                        self.supply.coming = None;
                        let text = t("Kept: it counts once hostrixd is started again.");
                        self.said = Some((true, text.to_owned()));
                    }
                    Err(failure) => {
                        self.supply.coming = None;
                        self.said = Some((false, problem(failure)));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Follows the server while it starts again. `true`: it does.
pub(crate) fn coming(d: &mut Dashboard, ui: &mut egui::Ui) -> bool {
    if d.supply.coming.is_none() || d.supply.sending {
        return d.supply.sending;
    }
    let now = ui.input(|i| i.time);
    let since = *d.supply.since.get_or_insert_with(|| {
        // The one that answers at once is the one that stops.
        d.supply.asked_at = now;
        now
    });
    if now - since > PATIENCE {
        let moved = matches!(&d.supply.coming, Some((name, _)) if name == ADDRESS);
        d.supply = Supply::default();
        let text = if moved {
            t("HOSTRIX no longer answers here: open its other address.")
        } else {
            t("HOSTRIX did not come back with it: it goes on as it was.")
        };
        d.said = Some((false, text.to_owned()));
        return false;
    }
    if now - d.supply.asked_at > AGAIN {
        d.supply.asked_at = now;
        d.ask_supply();
    }
    ui.horizontal_wrapped(|ui| {
        ui.spinner();
        ui.label(t("HOSTRIX starts again with it: a few seconds."));
    });
    let after = std::time::Duration::from_millis(500);
    ui.ctx().request_repaint_after(after);
    true
}

/// A memory and a disk, as they are typed: by halves of a GiB.
fn shown(memory: u64, disk: u64) -> (String, String) {
    let half = |mib: u64| gib(mib.max(512) / 512 * 512);
    (half(memory), half(disk))
}

/// The memory and the disk of the databases, to type.
fn sizes(d: &mut Dashboard, ui: &mut egui::Ui, room: &Room) -> bool {
    let typed = &mut d.supply.typed;
    let typed = typed.get_or_insert_with(|| shown(room.memory_mib, room.disk_mib));
    ui.label(t("What they have, all together:"));
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Memory, in GiB"));
        ui.add(crate::ui::field(&mut typed.0).desired_width(64.0));
        ui.label(t("Disk, in GiB"));
        ui.add(crate::ui::field(&mut typed.1).desired_width(64.0));
    });
    let there = fill(
        t("The server has {} GiB of memory, and {} GiB free on its disk."),
        &[&gib(room.server_memory_mib), &gib(room.free_disk_mib)],
    );
    ui.label(RichText::new(there).small().color(muted()));
    mib(&typed.0).is_some() && mib(&typed.1).is_some()
}

/// The part of the page of the service `name` that turns it on, or off.
/// `how`: what to do on the server, for who may not decide of it here.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui, name: &str, how: &str) {
    if matches!(d.supply.all, Load::NotAsked) {
        d.supply.all = Load::Loading;
        d.ask_supply();
    }
    if coming(d, ui) {
        return;
    }
    let one = match &d.supply.all {
        Load::Loaded(all) => all.iter().find(|one| one.name == name).cloned(),
        _ => None,
    };
    let Some(one) = one else {
        if !matches!(d.supply.all, Load::Loading) && !how.is_empty() {
            ui.label(RichText::new(how).color(muted()));
        }
        return;
    };
    if let Some(why) = &one.why_not {
        ui.label(RichText::new(why).color(amber()));
        return;
    }
    let ready = one.room.as_ref().is_none_or(|room| sizes(d, ui, room)) && !d.supply.sending;
    let (on, off) = match name {
        "databases" => (t("Run databases here"), t("No longer run databases here")),
        "cluster" => (t("Have nodes"), t("No longer have nodes")),
        "vulnerabilities" => (t("Look them up"), t("No longer look them up")),
        "previews" => (t("Make them"), t("No longer make them")),
        _ => (t("Have buckets here"), t("No longer have buckets here")),
    };
    let restarts = t(
        "HOSTRIX starts again for it, a few seconds; so do the native applications that are not services of systemd.",
    );
    ui.label(RichText::new(restarts).small().color(muted()));
    ui.horizontal_wrapped(|ui| {
        let asked = d.supply.typed.as_ref();
        let asked = asked.map(|typed| (mib(&typed.0), mib(&typed.1)));
        let now = one
            .room
            .as_ref()
            .map(|room| shown(room.memory_mib, room.disk_mib));
        let changes = now.is_some_and(|(memory, disk)| asked != Some((mib(&memory), mib(&disk))));
        let turn = if one.enabled { t("Save") } else { on };
        if (!one.enabled || changes) && ui.add_enabled(ready, egui::Button::new(turn)).clicked() {
            d.turn_service(name, true);
        }
        if one.enabled && sure(ui, &mut d.managing, "supply-off", off) {
            d.turn_service(name, false);
        }
    });
}
