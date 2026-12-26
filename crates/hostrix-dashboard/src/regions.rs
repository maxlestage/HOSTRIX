//! The regions: where the machines are, what they are made of, what they
//! have free, and which region takes instances.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::model::day_time;
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Failure, Key, Load, Screen, model, parse, problem};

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

/// A machine of the cluster of a region.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct There {
    /// Its name.
    pub name: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
}

/// The cluster of a region: a server of HOSTRIX of its own.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Cluster {
    /// Its name.
    pub name: String,
    /// Its region.
    pub region: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
    /// The version of its HOSTRIX.
    pub software: Option<String>,
    /// Whether it takes orders.
    pub orders: bool,
    /// How many applications it has, in all their environments.
    pub apps: usize,
    /// What is left on it.
    pub capacity: Room,
    /// Its machines.
    pub nodes: Vec<There>,
    /// When it was last heard from.
    pub last_seen_at: Option<String>,
    /// When it last said what it runs.
    pub reported_at: Option<String>,
}

/// How this server is joined to a global one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Link {
    /// Where the global one is.
    pub control: String,
    /// `connected`, `alone` or `refused`.
    pub state: String,
    /// Since when.
    pub since: String,
    /// Why it is not connected.
    pub why: Option<String>,
    /// How many events wait to be said.
    pub waiting: usize,
}

/// `GET /v1/uplink`.
#[derive(Debug, Deserialize)]
struct Uplink {
    link: Option<Link>,
}

/// `GET /v1/quorum`.
#[derive(Debug, Deserialize)]
struct QuorumState {
    quorum: Option<Quorum>,
}

/// The servers of this Control Plane, of which one leads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Quorum {
    /// The number of the one that leads.
    pub leader: Option<u64>,
    /// How many more may be lost without stopping.
    pub spare: usize,
    /// The servers.
    pub members: Vec<QuorumServer>,
}

/// One of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QuorumServer {
    /// Its number.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// Whether it votes.
    pub votes: bool,
    /// How many entries it lacks.
    pub behind: Option<u64>,
    /// Whether it answers.
    pub reached: Option<bool>,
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
    /// The server about to be given the lead.
    pub leading: Option<String>,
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
        self.ask(Key::Clusters, "GET", "/v1/clusters".into(), None);
        self.ask(Key::Uplink, "GET", "/v1/uplink".into(), None);
        self.ask(Key::Quorum, "GET", "/v1/quorum".into(), None);
        self.ask(Key::Edges, "GET", "/v1/edges".into(), None);
        self.ask(Key::Incidents, "GET", "/v1/incidents?limit=50".into(), None);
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

    /// Gives the lead to the server chosen.
    pub fn give_the_lead(&mut self) {
        let Some(server) = self.region_form.leading.clone() else {
            return;
        };
        let path = format!("/v1/quorum/servers/{}/lead", model::encode(&server));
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
        if matches!(key, Key::Clusters | Key::Uplink | Key::Quorum) {
            self.clusters_data(key, answer);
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

impl Dashboard {
    fn clusters_data(&mut self, key: &Key, answer: &Answer) {
        // No cluster, or a server that does not know them: nothing to show.
        if let Err(Failure {
            status: 403 | 404 | 503,
            ..
        }) = answer
        {
            return;
        }
        let failed = if *key == Key::Clusters {
            match parse::<Vec<Cluster>>(answer) {
                Load::Loaded(clusters) => {
                    self.clusters = clusters;
                    None
                }
                Load::Failed(why) => Some(why),
                _ => None,
            }
        } else if *key == Key::Quorum {
            match parse::<QuorumState>(answer) {
                Load::Loaded(state) => {
                    self.quorum = state.quorum;
                    None
                }
                Load::Failed(why) => Some(why),
                _ => None,
            }
        } else {
            match parse::<Uplink>(answer) {
                Load::Loaded(uplink) => {
                    self.link = uplink.link;
                    None
                }
                Load::Failed(why) => Some(why),
                _ => None,
            }
        };
        if let Some(why) = failed {
            self.said = Some((false, why));
        }
    }
}

/// A state, in its color.
pub(crate) fn state(ui: &mut egui::Ui, state: &str) {
    let color = match state {
        "active" | "online" | "connected" => accent(),
        "unreachable" | "lost" | "failed" | "refused" => red(),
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
    if let Some(link) = d.link.clone() {
        joined(ui, &link);
        ui.add_space(12.0);
    }
    if let Some(state) = d.quorum.clone() {
        quorum(d, ui, &state);
        ui.add_space(12.0);
    }
    everywhere(d, ui, &regions);
    ui.add_space(12.0);
    for region in &regions {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, region);
        });
    }
    ui.add_space(12.0);
    new_region(d, ui);
}

/// Every region at a glance: what is well, what runs, what is left, and
/// what goes wrong, before each one.
fn everywhere(d: &mut Dashboard, ui: &mut egui::Ui, regions: &[Region]) {
    let well = regions.iter().filter(|r| r.state == "active").count();
    let mut states: Vec<&str> = Vec::new();
    let mut free = Room::default();
    let mut add = |room: &Room| {
        free.cpu_millis += room.cpu_millis;
        free.memory_mib += room.memory_mib;
        free.disk_mib += room.disk_mib;
    };
    for region in regions {
        add(&region.free);
        let nodes = region.zones.iter().flat_map(|zone| &zone.nodes);
        states.extend(
            nodes
                .chain(&region.elsewhere)
                .map(|node| node.state.as_str()),
        );
    }
    for cluster in &d.clusters {
        add(&cluster.capacity);
        states.extend(cluster.nodes.iter().map(|node| node.state.as_str()));
    }
    let online = states.iter().filter(|state| **state == "online").count();
    let lost = d.clusters.iter().filter(|c| c.state == "lost").count();
    let there: usize = d.clusters.iter().map(|cluster| cluster.apps).sum();
    let open = match &d.incidents {
        Load::Loaded(all) => all.iter().filter(|one| one.ended_at.is_none()).count(),
        _ => 0,
    };
    let of = |some: usize, all: usize| format!("{some} / {all}");
    ui.label(RichText::new(t("Everywhere")).strong());
    let mut line = |text: String, fine: bool| {
        let color = if fine { accent() } else { amber() };
        ui.label(RichText::new(text).color(color));
    };
    let regions_well = of(well, regions.len());
    line(
        fill(t("Regions that are well: {}"), &[&regions_well]),
        well == regions.len(),
    );
    if !states.is_empty() {
        line(
            fill(t("Machines online: {}"), &[&of(online, states.len())]),
            online == states.len(),
        );
        let room = fill(
            t("Free on its nodes: {} cores, {} GiB of memory, {} GiB of disk"),
            &[
                &(free.cpu_millis / 1000).to_string(),
                &gib(free.memory_mib),
                &gib(free.disk_mib),
            ],
        );
        line(room, true);
    }
    if !d.clusters.is_empty() {
        line(
            fill(
                t("Applications on the other servers: {}"),
                &[&there.to_string()],
            ),
            true,
        );
    }
    if lost > 0 {
        line(
            fill(t("Servers that say nothing: {}"), &[&lost.to_string()]),
            false,
        );
    }
    if open > 0 {
        let text = fill(t("Incidents that go on: {}"), &[&open.to_string()]);
        if ui.button(RichText::new(text).color(red())).clicked() {
            d.open(Screen::Alerts);
        }
    }
}

/// How this server is joined to a global one.
fn joined(ui: &mut egui::Ui, link: &Link) {
    ui.horizontal_wrapped(|ui| {
        ui.label(fill(t("In a region of {}"), &[&link.control]));
        state(ui, &link.state);
        let since = fill(t("since {} (UTC)"), &[&day_time(&link.since)]);
        ui.label(RichText::new(since).color(muted()));
    });
    if link.state != "connected" {
        ui.label(t("This server goes on alone."));
        if let Some(why) = &link.why {
            ui.label(RichText::new(why).color(muted()));
        }
    }
    if link.waiting > 0 {
        let waiting = fill(
            t("{} event(s) wait to be said"),
            &[&link.waiting.to_string()],
        );
        ui.label(RichText::new(waiting).color(amber()));
    }
}

/// The servers this Control Plane goes on with.
fn quorum(d: &mut Dashboard, ui: &mut egui::Ui, quorum: &Quorum) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(t("Servers of the Control Plane")).strong());
        for server in &quorum.members {
            let leads = Some(server.id) == quorum.leader;
            ui.horizontal_wrapped(|ui| {
                ui.label(&server.name);
                let (how, color) = match server {
                    _ if leads => (t("leads"), accent()),
                    s if s.reached == Some(false) => (t("does not answer"), red()),
                    s if s.votes => (t("ready to take over"), accent()),
                    _ => (t("joining"), amber()),
                };
                ui.label(RichText::new("●").color(color));
                ui.label(RichText::new(how).color(color));
                if leads || !server.votes || server.reached != Some(true) {
                    return;
                }
                if d.region_form.leading.as_ref() != Some(&server.name) {
                    if ui.button(t("Give it the lead")).clicked() {
                        d.region_form.leading = Some(server.name.clone());
                    }
                    return;
                }
                ui.label(t("HOSTRIX is away for some seconds."));
                if ui.button(t("Confirm")).clicked() {
                    d.give_the_lead();
                }
                if ui.button(t("Cancel")).clicked() {
                    d.region_form.leading = None;
                }
            });
        }
        let spare = match quorum.spare {
            0 => RichText::new(t("The loss of one more server would stop HOSTRIX.")).color(amber()),
            spare => {
                let spare = fill(t("{} more server(s) may be lost"), &[&spare.to_string()]);
                RichText::new(spare).color(muted())
            }
        };
        ui.label(spare);
    });
}

/// The server of a region.
fn cluster(d: &mut Dashboard, ui: &mut egui::Ui, cluster: &Cluster) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if ui.button(fill(t("Server {}"), &[&cluster.name])).clicked() {
            d.open(Screen::Cluster(cluster.name.clone()));
        }
        state(ui, &cluster.state);
        if cluster.reported_at.is_some() {
            ui.label(fill(t("{} application(s)"), &[&cluster.apps.to_string()]));
        }
    });
    let mut said = Vec::new();
    if let Some(version) = &cluster.software {
        said.push(format!("HOSTRIX {version}"));
    }
    if let Some(at) = &cluster.last_seen_at {
        said.push(fill(t("last seen {} (UTC)"), &[&day_time(at)]));
    }
    if cluster.reported_at.is_some() && !cluster.orders {
        said.push(t("takes no orders").to_owned());
    }
    if !said.is_empty() {
        ui.label(RichText::new(said.join(" · ")).color(muted()));
    }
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
    for server in d.clusters.clone() {
        if server.region == region.name {
            cluster(d, ui, &server);
        }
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
    crate::edge::of_machine(d, ui, &node.name);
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
