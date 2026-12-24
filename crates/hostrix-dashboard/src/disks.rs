//! The disks apart, under the machines: made, given to one, taken back,
//! made larger, removed.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::machines::{gib, mib, snapshots};
use crate::ui::{accent, amber, loading, muted, red};
use crate::{Dashboard, Key, Load, model};

/// A disk apart.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Disk {
    /// Its name.
    pub name: String,
    /// How it is.
    pub state: String,
    /// The version read, for a change.
    pub version: u64,
    /// Its size.
    pub size_mib: u64,
    /// The machine that is to have it.
    pub machine: Option<String>,
    /// Whether that machine has it.
    pub attached: bool,
    /// Where its machine finds it.
    pub device: String,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

impl Disk {
    /// Whether it is as it should be, and no longer changes.
    pub fn settled(&self) -> bool {
        match self.state.as_str() {
            "active" => self.attached == self.machine.is_some(),
            "failed" => true,
            _ => false,
        }
    }
}

/// What is typed about the disks.
#[derive(Debug, Clone, Default)]
pub struct DiskForm {
    /// The name of a new disk.
    pub name: String,
    /// Its size, in GiB.
    pub size: String,
    /// The machine it is for; none: it is on its own.
    pub machine: Option<String>,
    /// The disk a machine is being chosen for.
    pub attaching: Option<String>,
    /// The disk being made larger, and its new size, in GiB.
    pub growing: Option<(String, String)>,
    /// The disk about to be removed.
    pub removing: Option<String>,
}

impl Dashboard {
    fn disks_path(&self) -> String {
        let organization = model::encode(&self.machines.organization);
        format!("/v1/organizations/{organization}/disks")
    }

    pub(crate) fn of_disk(&self, disk: &str, what: &str) -> String {
        format!("{}/{}{what}", self.disks_path(), model::encode(disk))
    }

    pub(crate) fn read_disks(&mut self) {
        let organization = self.machines.organization.clone();
        let path = self.disks_path();
        self.ask(Key::Disks(organization), "GET", path, None);
    }

    /// Makes the disk typed.
    pub fn create_disk(&mut self) {
        let form = &self.machines.disk;
        let Some(size) = mib(&form.size) else { return };
        let body = serde_json::json!({
            "name": form.name.trim(), "size_mib": size, "machine": form.machine,
        });
        self.change_machine("POST", self.disks_path(), Some(body.to_string()));
    }

    /// Gives the disk chosen to `machine`.
    pub fn attach_disk(&mut self, machine: &str) {
        let Some(disk) = &self.machines.disk.attaching else {
            return;
        };
        let body = serde_json::json!({ "machine": machine }).to_string();
        let path = self.of_disk(disk, "/attach");
        self.change_machine("POST", path, Some(body));
    }

    /// Asks `disk` to `detach`, or to `retry`.
    pub fn ask_disk(&mut self, disk: &str, action: &str) {
        let path = self.of_disk(disk, &format!("/{action}"));
        self.change_machine("POST", path, None);
    }

    /// Makes a disk as large as typed.
    pub fn grow_disk(&mut self, disk: &Disk) {
        let Some((_, size)) = &self.machines.disk.growing else {
            return;
        };
        let Some(size) = mib(size) else { return };
        let body = serde_json::json!({ "size_mib": size, "version": disk.version });
        let path = self.of_disk(&disk.name, "");
        self.change_machine("PUT", path, Some(body.to_string()));
    }

    /// Removes the disk chosen, with what it holds.
    pub fn remove_disk(&mut self) {
        let Some(disk) = &self.machines.disk.removing else {
            return;
        };
        let path = self.of_disk(disk, "");
        self.change_machine("DELETE", path, None);
    }
}

/// The part of the page about the disks.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui, machines: &[String]) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("Disks apart")).strong());
    let text =
        t("A machine has one, then another, without being stopped. A disk outlives its machine.");
    ui.label(RichText::new(text).color(muted()));
    if loading(ui, &d.machines.disks) {
        return;
    }
    let Load::Loaded(disks) = d.machines.disks.clone() else {
        return;
    };
    for disk in &disks {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, disk, machines);
        });
    }
    new_disk(d, ui, machines);
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, disk: &Disk, machines: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&disk.name).strong());
        let (how, color) = match disk.state.as_str() {
            "active" if !disk.settled() => (t("on its way"), amber()),
            "active" if disk.attached => (t("attached"), accent()),
            "active" => (t("on its own"), muted()),
            "pending" => (t("on its way"), amber()),
            "deleting" => (t("goes away"), amber()),
            other @ ("failed" | "unreachable") => (tw(other), red()),
            other => (tw(other), amber()),
        };
        ui.label(RichText::new("●").color(color));
        ui.label(RichText::new(how).color(color));
    });
    let size = fill(t("{} GiB"), &[&gib(disk.size_mib)]);
    let machine = disk.machine.as_ref();
    let of = machine.map_or(String::new(), |machine| format!(" · {machine}"));
    ui.label(RichText::new(size + &of).color(muted()));
    if disk.attached {
        ui.label(RichText::new(&disk.device).monospace().size(12.0));
    }
    if let Some(note) = &disk.note {
        ui.label(RichText::new(note).color(amber()));
    }
    if disk.state == "deleting" {
        return;
    }
    let sending = d.machines.form.sending;
    let form = &mut d.machines.disk;
    if form.removing.as_ref() == Some(&disk.name) {
        let text = t("What it holds goes with it: only a copy elsewhere stays, for a while.");
        ui.label(RichText::new(text).color(red()));
        ui.horizontal_wrapped(|ui| {
            let confirm = egui::Button::new(t("Confirm"));
            if ui.add_enabled(!sending, confirm).clicked() {
                d.remove_disk();
            }
            if ui.button(t("Cancel")).clicked() {
                d.machines.disk.removing = None;
            }
        });
        return;
    }
    if form.attaching.as_ref() == Some(&disk.name) {
        ui.label(t("To which machine?"));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!sending, |ui| {
                for machine in machines {
                    if ui.button(machine).clicked() {
                        d.attach_disk(machine);
                    }
                }
            });
            if ui.button(t("Cancel")).clicked() {
                d.machines.disk.attaching = None;
            }
        });
        return;
    }
    if let Some((_, size)) = form
        .growing
        .as_mut()
        .filter(|growing| growing.0 == disk.name)
    {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("GiB of disk"));
            ui.add(egui::TextEdit::singleline(size).desired_width(48.0));
        });
        let text = t("It only grows, and the file system on it is yours to grow after.");
        ui.label(RichText::new(text).color(muted()));
        let ready = !sending && mib(size).is_some_and(|size| size > disk.size_mib);
        ui.horizontal_wrapped(|ui| {
            let save = egui::Button::new(t("Save"));
            if ui.add_enabled(ready, save).clicked() {
                d.grow_disk(disk);
            }
            if ui.button(t("Cancel")).clicked() {
                d.machines.disk.growing = None;
            }
        });
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!sending, |ui| {
            if disk.state == "failed" && ui.button(t("Try again")).clicked() {
                d.ask_disk(&disk.name, "retry");
            }
            if disk.machine.is_some() {
                if ui.button(t("Detach")).clicked() {
                    d.ask_disk(&disk.name, "detach");
                }
            } else {
                let attach = egui::Button::new(t("Attach"));
                let may = !machines.is_empty() && disk.state != "failed";
                if ui.add_enabled(may, attach).clicked() {
                    d.machines.disk.attaching = Some(disk.name.clone());
                }
            }
            if disk.state != "failed" && ui.button(t("Size")).clicked() {
                let now = (disk.name.clone(), gib(disk.size_mib));
                d.machines.disk.growing = Some(now);
            }
            if ui.button(t("Snapshots")).clicked() {
                d.open_disk_snapshots(&disk.name);
            }
            let delete = egui::Button::new(t("Delete"));
            if ui.add_enabled(disk.machine.is_none(), delete).clicked() {
                d.machines.disk.removing = Some(disk.name.clone());
            }
        });
    });
    if disk.machine.is_some() {
        let text = t("Unmount it in its machine before you detach it.");
        ui.label(RichText::new(text).color(muted()).size(12.0));
    }
    snapshots(d, ui, &disk.name, true);
}

fn new_disk(d: &mut Dashboard, ui: &mut egui::Ui, machines: &[String]) {
    let width = ui.available_width();
    ui.add_space(6.0);
    ui.label(RichText::new(t("New disk")).strong());
    let sending = d.machines.form.sending;
    let form = &mut d.machines.disk;
    ui.label(t("Name, in lowercase letters"));
    ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(width));
    ui.horizontal_wrapped(|ui| {
        ui.label(t("GiB of disk"));
        ui.add(egui::TextEdit::singleline(&mut form.size).desired_width(48.0));
    });
    if !machines.is_empty() {
        ui.label(t("To which machine?"));
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut form.machine, None, t("None for now"));
            for machine in machines {
                ui.selectable_value(&mut form.machine, Some(machine.clone()), machine);
            }
        });
    }
    ui.add_space(6.0);
    let ready = !sending && !form.name.trim().is_empty() && mib(&form.size).is_some();
    let button = egui::Button::new(t("Create the disk")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_disk();
    }
}
