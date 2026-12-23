//! The regions: where the machines are, what they are made of, what they
//! have free, and which region takes instances.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, model, parse, problem};

/// The region of this server: it takes instances as long as it answers.
const LOCAL: &str = "local";

/// What is free.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Room {
    /// Thousandths of a core.
    pub cpu_millis: u64,
    /// MiB of memory.
    pub memory_mib: u64,
    /// MiB of disk.
    pub disk_mib: u64,
}

/// What a machine is made of.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Made {
    /// Its processor.
    pub cpu: String,
    /// Its cores.
    pub cores: u32,
    /// Its memory, in MiB.
    pub memory_mib: u64,
    /// Its system.
    pub system: String,
}

/// A machine.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Machine {
    /// Its name.
    pub name: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
    /// Why it takes no new instance, when held.
    pub held: Option<String>,
    /// The instances it runs.
    pub instances: i64,
    /// What it is made of, once it said it.
    pub machine: Option<Made>,
}

/// An availability zone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Zone {
    /// Its name.
    pub name: String,
    /// How it is.
    pub state: String,
    /// Whether this server is in it.
    pub server: bool,
    /// Its machines.
    pub nodes: Vec<Machine>,
}

/// `GET /v1/regions`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Region {
    /// Its name.
    pub name: String,
    /// What it is called.
    pub title: String,
    /// Its country, as `FR`.
    pub country: Option<String>,
    /// How it is.
    pub state: String,
    /// The version read, for a change.
    pub version: u64,
    /// What is free on its machines.
    pub free: Room,
    /// Its zones.
    pub zones: Vec<Zone>,
    /// Its machines in none of its zones.
    pub elsewhere: Vec<Machine>,
}

/// What is typed on the page.
#[derive(Debug, Clone, Default)]
pub struct RegionForm {
    /// The name of a new region.
    pub name: String,
    /// Its country.
    pub country: String,
    /// The region being changed, its country, and the name of a new zone.
    pub editing: Option<(String, String, String)>,
    /// The machine whose zone is being chosen.
    pub moving: Option<String>,
    /// Something was sent, and is not answered.
    pub sending: bool,
}

/// A country as it is sent: `fr ` is `FR`; nothing is none.
fn country(typed: &str) -> Option<String> {
    let typed = typed.trim().to_uppercase();
    (!typed.is_empty()).then_some(typed)
}

impl Dashboard {
    /// Asks where the machines are.
    pub(crate) fn ask_regions(&mut self) {
        self.regions = Load::Loading;
        self.ask(Key::Regions, "GET", "/v1/regions".into(), None);
    }

    fn change_region(&mut self, method: &'static str, path: &str, body: Option<serde_json::Value>) {
        if std::mem::replace(&mut self.region_form.sending, true) {
            return;
        }
        self.said = None;
        self.ask(
            Key::RegionChanged,
            method,
            path.to_owned(),
            body.map(|b| b.to_string()),
        );
    }

    /// Makes the region typed.
    pub fn create_region(&mut self) {
        let name = self.region_form.name.trim().to_owned();
        let country = country(&self.region_form.country);
        let body = serde_json::json!({ "name": name, "country": country });
        self.change_region("POST", "/v1/regions", Some(body));
    }

    /// Says in which country `region` is, as typed.
    pub fn say_country(&mut self, region: &Region) {
        let Some((_, typed, _)) = &self.region_form.editing else {
            return;
        };
        let body = serde_json::json!({
            "title": region.title, "country": country(typed), "version": region.version,
        });
        let path = format!("/v1/regions/{}", model::encode(&region.name));
        self.change_region("PUT", &path, Some(body));
    }

    /// Makes the zone typed in the region being changed.
    pub fn create_zone(&mut self) {
        let Some((region, _, zone)) = &self.region_form.editing else {
            return;
        };
        let body = serde_json::json!({ "name": zone.trim() });
        let path = format!("/v1/regions/{}/zones", model::encode(region));
        self.change_region("POST", &path, Some(body));
    }

    /// Takes a region out of placement, or puts it back.
    pub fn drain_region(&mut self, region: &str, drain: bool) {
        let action = if drain { "drain" } else { "reintegrate" };
        let path = format!("/v1/regions/{}/{action}", model::encode(region));
        self.change_region("POST", &path, None);
    }

    /// Says that the machine being moved is in this zone.
    pub fn move_node(&mut self, region: &str, zone: &str) {
        let Some(node) = &self.region_form.moving else {
            return;
        };
        let body = serde_json::json!({ "region": region, "zone": zone });
        let path = format!("/v1/nodes/{}/zone", model::encode(node));
        self.change_region("PUT", &path, Some(body));
    }

    /// The answers of this page.
    pub(crate) fn regions_data(&mut self, key: &Key, answer: &Answer) {
        if *key == Key::Regions {
            self.regions = parse(answer);
            return;
        }
        self.region_form.sending = false;
        match answer {
            Ok(_) => {
                self.region_form = RegionForm::default();
                self.said = Some((true, t("Saved.").to_owned()));
                self.ask_regions();
            }
            Err(failure) => self.said = Some((false, problem(failure))),
        }
    }
}

/// A state, in its color.
fn state(ui: &mut egui::Ui, state: &str) {
    let color = match state {
        "active" | "online" => accent(),
        "unreachable" | "lost" | "failed" => red(),
        _ => amber(),
    };
    ui.label(RichText::new("●").color(color));
    ui.label(RichText::new(tw(state)).color(color));
}

#[allow(clippy::cast_precision_loss)]
fn gib(mib: u64) -> String {
    format!("{:.1}", mib as f64 / 1024.0)
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Regions")) {
        d.open(Screen::Regions);
        return;
    }
    said(d, ui);
    if loading(ui, &d.regions) {
        return;
    }
    let Load::Loaded(regions) = d.regions.clone() else {
        return;
    };
    if let Some(node) = d.region_form.moving.clone() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(fill(t("Where is {}? Choose its zone."), &[&node])).strong());
            if ui.button(t("Cancel")).clicked() {
                d.region_form.moving = None;
            }
        });
    }
    for region in &regions {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, region);
        });
    }
    ui.add_space(12.0);
    new_region(d, ui);
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, region: &Region) {
    ui.horizontal_wrapped(|ui| {
        let title = [&region.title, &region.name][usize::from(region.title.is_empty())];
        ui.label(RichText::new(title).strong());
        if let Some(country) = &region.country {
            ui.label(RichText::new(country).color(muted()));
        }
        state(ui, &region.state);
    });
    let machines = region.zones.iter().map(|z| z.nodes.len()).sum::<usize>();
    if machines + region.elsewhere.len() > 0 {
        let free = fill(
            t("Free on its nodes: {} cores, {} GiB of memory, {} GiB of disk"),
            &[
                &(region.free.cpu_millis / 1000).to_string(),
                &gib(region.free.memory_mib),
                &gib(region.free.disk_mib),
            ],
        );
        ui.label(RichText::new(free).color(muted()));
    }
    for zone in &region.zones {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(fill(t("Zone {}"), &[&zone.name]));
            state(ui, &zone.state);
            if zone.server {
                ui.label(RichText::new(t("this server")).color(muted()));
            }
            if d.region_form.moving.is_some() && ui.button(t("Here")).clicked() {
                d.move_node(&region.name, &zone.name);
            }
        });
        for node in &zone.nodes {
            machine(d, ui, node);
        }
    }
    if !region.elsewhere.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new(t("In no zone")).color(amber()));
        for node in &region.elsewhere {
            machine(d, ui, node);
        }
    }
    ui.add_space(4.0);
    let editing = matches!(&d.region_form.editing, Some((name, ..)) if *name == region.name);
    if editing {
        edit(d, ui, region);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(t("Change")).clicked() {
            let country = region.country.clone().unwrap_or_default();
            d.region_form.editing = Some((region.name.clone(), country, String::new()));
        }
        if region.name == LOCAL {
            return;
        }
        if region.state == "draining" {
            if ui.button(t("Reintegrate")).clicked() {
                d.drain_region(&region.name, false);
            }
        } else if ui.button(t("Drain")).clicked() {
            d.drain_region(&region.name, true);
        }
    });
}

fn machine(d: &mut Dashboard, ui: &mut egui::Ui, node: &Machine) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&node.name).strong());
        state(ui, &node.state);
        ui.label(fill(t("{} instance(s)"), &[&node.instances.to_string()]));
        if d.region_form.moving.is_none() && ui.button(t("Move")).clicked() {
            d.region_form.moving = Some(node.name.clone());
        }
    });
    if let Some(made) = &node.machine {
        let (cores, memory) = (made.cores.to_string(), gib(made.memory_mib));
        let mut line = fill(t("{} cores, {} GiB of memory"), &[&cores, &memory]);
        for said in [&made.cpu, &made.system] {
            if !said.is_empty() {
                line.push_str(" · ");
                line.push_str(said);
            }
        }
        ui.label(RichText::new(line).color(muted()));
    }
    if let Some(why) = &node.held {
        let held = fill(t("Takes no new instance: {}"), &[tw(why)]);
        ui.label(RichText::new(held).color(amber()));
    }
}

fn edit(d: &mut Dashboard, ui: &mut egui::Ui, region: &Region) {
    let ready = !d.region_form.sending;
    let Some((_, country, zone)) = &mut d.region_form.editing else {
        return;
    };
    let (mut say, mut make, mut back) = (false, false, false);
    ui.label(t("Country, in two letters (FR)"));
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(country).desired_width(60.0));
        say = ui
            .add_enabled(ready, egui::Button::new(t("Save")))
            .clicked();
    });
    ui.label(t("New zone"));
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(zone).desired_width(120.0));
        let ready = ready && !zone.trim().is_empty();
        make = ui.add_enabled(ready, egui::Button::new(t("Add"))).clicked();
        back = ui.button(t("Back")).clicked();
    });
    if say {
        d.say_country(region);
    } else if make {
        d.create_zone();
    } else if back {
        d.region_form.editing = None;
    }
}

fn new_region(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    ui.label(RichText::new(t("New region")).strong());
    ui.label(t("Name, in lowercase letters (paris)"));
    ui.add(egui::TextEdit::singleline(&mut d.region_form.name).desired_width(width));
    ui.label(t("Country, in two letters (FR)"));
    ui.add(egui::TextEdit::singleline(&mut d.region_form.country).desired_width(width));
    ui.add_space(6.0);
    let ready = !d.region_form.sending && !d.region_form.name.trim().is_empty();
    let button = egui::Button::new(t("Create the region")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_region();
    }
}
