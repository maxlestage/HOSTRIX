//! The private networks, under the machines: made, joined, left, and who may
//! talk to whom in them.

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, t};
use crate::ui::{accent, amber, loading, muted, red};
use crate::{Dashboard, Key, Load, model};

/// A private network.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Network {
    /// Its name.
    pub name: String,
    /// The version read, for a change.
    pub version: u64,
    /// Its addresses.
    pub range: String,
    /// Its parts, sent back as they are.
    pub subnets: serde_json::Value,
    /// Who may talk to whom.
    pub groups: Vec<Group>,
    /// Its routes, sent back as they are.
    pub routes: serde_json::Value,
    /// Where one comes in from outside.
    #[serde(default)]
    pub entrances: Vec<Entrance>,
    /// Its names, sent back as they are.
    #[serde(default)]
    pub names: serde_json::Value,
    /// Who is in it.
    pub members: Vec<Member>,
    /// Who comes in by WireGuard.
    #[serde(default)]
    pub peers: Vec<Peer>,
    /// How it is reached by WireGuard; none: it is not.
    #[serde(default)]
    pub vpn: Option<Vpn>,
}

/// A device or another network, which comes in by WireGuard.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Peer {
    /// Its name.
    pub name: String,
    /// Its address.
    pub address: String,
    /// How many seconds ago it was heard.
    pub heard_secs: Option<u64>,
}

/// How a network is reached by WireGuard.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Vpn {
    /// What the network says of itself to another one.
    pub link: String,
    /// Why nobody comes in by there.
    pub note: Option<String>,
}

/// A port of the server where one comes in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entrance {
    /// Its name.
    pub name: String,
    /// The address of the server and the port.
    pub listen: String,
    /// `tcp` or `udp`.
    pub protocol: String,
    /// Who answers.
    pub to: String,
    /// On which port.
    pub port: u16,
    /// Who may come in, by address.
    pub from: Vec<String>,
    /// Why it is not open.
    #[serde(default, skip_serializing)]
    pub note: Option<String>,
    /// The machines behind it.
    #[serde(default, skip_serializing)]
    pub machines: Vec<Behind>,
}

/// A machine behind an entrance.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Behind {
    /// Its name.
    pub machine: String,
    /// Whether it answers; none: nobody knows.
    pub answers: Option<bool>,
}

/// What its machines may receive and send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    /// Its name.
    pub name: String,
    /// What comes in.
    pub inbound: Vec<Rule>,
    /// What goes out.
    pub outbound: Vec<Rule>,
}

/// One thing that is let through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// `any`, `tcp`, `udp`, `icmp`.
    pub protocol: String,
    /// `443`, `8000-8100`; none: all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<String>,
    /// `any`, addresses, or `group:web`.
    pub with: String,
}

impl Rule {
    /// `tcp:443 group:web`: what is let through, then with whom.
    pub fn typed(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        let what = words.next()?;
        let with = words.next().unwrap_or("any").to_owned();
        if words.next().is_some() {
            return None;
        }
        let (protocol, ports) = match what.split_once(':') {
            Some((protocol, ports)) => (protocol, Some(ports.to_owned())),
            None => (what, None),
        };
        let known = ["any", "tcp", "udp", "icmp"].contains(&protocol);
        known.then(|| Self {
            protocol: protocol.to_owned(),
            ports,
            with,
        })
    }

    /// The same, as it is typed.
    pub fn told(&self) -> String {
        let what = match &self.ports {
            Some(ports) => format!("{}:{ports}", self.protocol),
            None => self.protocol.clone(),
        };
        match self.with.as_str() {
            "any" => what,
            with => format!("{what} {with}"),
        }
    }
}

/// A machine in a network.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Member {
    /// The machine.
    pub machine: String,
    /// Its address.
    pub address: String,
    /// Its groups.
    pub groups: Vec<String>,
    /// Its name for the others.
    pub name: String,
    /// Whether its card is plugged.
    pub plugged: bool,
    /// Why it is not.
    pub note: Option<String>,
}

/// What is typed about the networks.
#[derive(Debug, Clone)]
pub struct NetworkForm {
    /// The name of a new network.
    pub name: String,
    /// Its addresses.
    pub range: String,
    /// The network a machine is being chosen for.
    pub joining: Option<String>,
    /// The network and the group a rule is typed for.
    pub ruling: Option<(String, String)>,
    /// That rule, for what comes in.
    pub rule: String,
    /// The network about to be removed.
    pub removing: Option<String>,
    /// The network an entrance is typed for, and the entrance.
    pub opening: Option<(String, Entrance)>,
    /// The port of its machines.
    pub port: String,
    /// The network someone is let in by WireGuard, and whether it is another
    /// network.
    pub welcoming: Option<(String, bool)>,
    /// Its name.
    pub peer: String,
    /// What the other network says of itself.
    pub link: String,
    /// The name of a device just let in, and what it gives WireGuard: told
    /// this once.
    pub given: Option<(String, String)>,
}

impl NetworkForm {
    /// Something was done, which answered `body`: nothing is typed any more.
    pub(crate) fn done(&mut self, body: &str) {
        #[derive(Deserialize)]
        struct Welcomed {
            file: Option<String>,
        }
        let read = serde_json::from_str::<Welcomed>(body).ok();
        let file = read.and_then(|welcomed| welcomed.file);
        let before = std::mem::take(self);
        self.given = match file {
            Some(file) => Some((before.peer.trim().to_owned(), file)),
            None => before.given,
        };
    }
}

impl Default for NetworkForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            range: "10.0.0.0/16".into(),
            joining: None,
            ruling: None,
            rule: String::new(),
            removing: None,
            opening: None,
            port: "80".into(),
            welcoming: None,
            peer: String::new(),
            link: String::new(),
            given: None,
        }
    }
}

impl Dashboard {
    fn networks_path(&self) -> String {
        let organization = model::encode(&self.machines.organization);
        format!("/v1/organizations/{organization}/networks")
    }

    fn of_network(&self, network: &str) -> String {
        format!("{}/{}", self.networks_path(), model::encode(network))
    }

    pub(crate) fn read_networks(&mut self) {
        let organization = self.machines.organization.clone();
        let path = self.networks_path();
        self.ask(Key::Networks(organization), "GET", path, None);
    }

    /// Makes the network typed.
    pub fn create_network(&mut self) {
        let form = &self.machines.network;
        let body = serde_json::json!({ "name": form.name.trim(), "range": form.range.trim() });
        self.change_machine("POST", self.networks_path(), Some(body.to_string()));
    }

    /// Puts `machine` in a network, or takes it out.
    pub fn member(&mut self, network: &str, machine: &str, is_in: bool) {
        let path = format!(
            "{}/members/{}",
            self.of_network(network),
            model::encode(machine)
        );
        let method = if is_in { "PUT" } else { "DELETE" };
        self.change_machine(method, path, None);
    }

    /// Changes who may talk to whom, and where one comes in, against what
    /// was read.
    pub fn change_network(&mut self, network: &Network) {
        let mut body = serde_json::json!({
            "subnets": network.subnets, "groups": network.groups, "routes": network.routes,
            "entrances": network.entrances, "version": network.version,
        });
        if !network.names.is_null() {
            body["names"] = network.names.clone();
        }
        let path = self.of_network(&network.name);
        self.change_machine("PUT", path, Some(body.to_string()));
    }

    /// Lets who is typed in, by WireGuard.
    pub fn welcome(&mut self) {
        let form = &self.machines.network;
        let Some((network, other)) = &form.welcoming else {
            return;
        };
        let mut body = serde_json::json!({ "name": form.peer.trim() });
        if *other {
            body["link"] = form.link.trim().into();
        }
        let path = format!("{}/peers", self.of_network(network));
        self.change_machine("POST", path, Some(body.to_string()));
    }

    /// Lets a device or another network in no more.
    pub fn dismiss(&mut self, network: &str, peer: &str) {
        let path = format!("{}/peers/{}", self.of_network(network), model::encode(peer));
        self.change_machine("DELETE", path, None);
    }

    /// Removes the network chosen.
    pub fn remove_network(&mut self) {
        let Some(network) = &self.machines.network.removing else {
            return;
        };
        let path = self.of_network(network);
        self.change_machine("DELETE", path, None);
    }
}

/// The part of the page about the networks.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui, machines: &[String]) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("Private networks")).strong());
    let text = t("Machines of a network reach each other by name, away from the internet.");
    ui.label(RichText::new(text).color(muted()));
    if loading(ui, &d.machines.networks) {
        return;
    }
    let Load::Loaded(networks) = d.machines.networks.clone() else {
        return;
    };
    given(d, ui);
    for network in &networks {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, network, machines);
        });
    }
    new_network(d, ui);
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, network: &Network, machines: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&network.name).strong());
        ui.label(RichText::new(&network.range).monospace().color(muted()));
    });
    let sending = d.machines.form.sending;
    for member in &network.members {
        ui.horizontal_wrapped(|ui| {
            let color = if member.plugged { accent() } else { amber() };
            ui.label(RichText::new("●").color(color));
            ui.label(&member.name);
            ui.label(RichText::new(&member.address).monospace().color(muted()));
            let leave = egui::Button::new(t("Take out")).small();
            if ui.add_enabled(!sending, leave).clicked() {
                d.member(&network.name, &member.machine, false);
            }
        });
        if let Some(note) = &member.note {
            ui.label(RichText::new(note).color(amber()));
        }
    }
    for group in &network.groups {
        rules(d, ui, network, group);
    }
    entrances(d, ui, network);
    peers(d, ui, network);
    let form = &mut d.machines.network;
    if form.removing.as_ref() == Some(&network.name) {
        ui.horizontal_wrapped(|ui| {
            let confirm = egui::Button::new(RichText::new(t("Confirm")).color(red()));
            if ui.add_enabled(!sending, confirm).clicked() {
                d.remove_network();
            }
            if ui.button(t("Cancel")).clicked() {
                d.machines.network.removing = None;
            }
        });
        return;
    }
    let is_in = |machine: &String| network.members.iter().any(|m| m.machine == *machine);
    if form.joining.as_ref() == Some(&network.name) {
        ui.label(t("Which machine?"));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!sending, |ui| {
                for machine in machines.iter().filter(|machine| !is_in(machine)) {
                    if ui.button(machine).clicked() {
                        d.member(&network.name, machine, true);
                    }
                }
            });
            if ui.button(t("Cancel")).clicked() {
                d.machines.network.joining = None;
            }
        });
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let others = machines.iter().any(|machine| !is_in(machine));
        let join = egui::Button::new(t("Put a machine in it"));
        if ui.add_enabled(!sending && others, join).clicked() {
            form.joining = Some(network.name.clone());
        }
        let delete = egui::Button::new(t("Delete"));
        let may = !sending && network.members.is_empty() && network.peers.is_empty();
        if ui.add_enabled(may, delete).clicked() {
            form.removing = Some(network.name.clone());
        }
    });
}

/// What comes in a group, and a rule more.
fn rules(d: &mut Dashboard, ui: &mut egui::Ui, network: &Network, group: &Group) {
    let sending = d.machines.form.sending;
    let with = |change: &dyn Fn(&mut Group)| {
        let mut changed = network.clone();
        let groups = changed.groups.iter_mut();
        groups.filter(|g| g.name == group.name).for_each(change);
        changed
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(t("Comes in:")).color(muted()));
        ui.label(&group.name);
        for rule in &group.inbound {
            let less = egui::Button::new(format!("{} ×", rule.told())).small();
            if ui.add_enabled(!sending, less).clicked() {
                let changed = with(&|group| group.inbound.retain(|other| other != rule));
                d.change_network(&changed);
            }
        }
        if ui.small_button("+").clicked() {
            let of = (network.name.clone(), group.name.clone());
            d.machines.network.ruling = Some(of);
        }
    });
    let form = &mut d.machines.network;
    let of = form.ruling.as_ref();
    if of.is_none_or(|(name, of)| *name != network.name || *of != group.name) {
        return;
    }
    let text = t("What, then with whom: tcp:443, udp:53 group:web, icmp 10.0.1.0/24");
    ui.label(RichText::new(text).color(muted()).size(12.0));
    let width = ui.available_width();
    ui.add(egui::TextEdit::singleline(&mut form.rule).desired_width(width));
    let typed = Rule::typed(&form.rule);
    ui.horizontal_wrapped(|ui| {
        let save = egui::Button::new(t("Save"));
        if ui.add_enabled(!sending && typed.is_some(), save).clicked()
            && let Some(rule) = &typed
        {
            let changed = with(&|group| group.inbound.push(rule.clone()));
            d.change_network(&changed);
        }
        if ui.button(t("Cancel")).clicked() {
            d.machines.network.ruling = None;
        }
    });
}

/// Where one comes in from outside, and one more.
fn entrances(d: &mut Dashboard, ui: &mut egui::Ui, network: &Network) {
    let sending = d.machines.form.sending;
    for entrance in &network.entrances {
        ui.horizontal_wrapped(|ui| {
            let down = entrance.machines.iter().any(|m| m.answers == Some(false));
            let color = match (&entrance.note, down) {
                (Some(_), _) => red(),
                (None, true) => amber(),
                (None, false) => accent(),
            };
            ui.label(RichText::new("●").color(color));
            ui.label(RichText::new(&entrance.listen).monospace());
            ui.label(format!("→ {} :{}", entrance.to, entrance.port));
            let close = egui::Button::new(t("Close")).small();
            if ui.add_enabled(!sending, close).clicked() {
                let mut changed = network.clone();
                changed.entrances.retain(|other| other != entrance);
                d.change_network(&changed);
            }
        });
        let silent = entrance.machines.iter();
        let silent = silent.filter(|m| m.answers == Some(false));
        for one in silent {
            let text = fill(t("{} does not answer."), &[&one.machine]);
            ui.label(RichText::new(text).color(amber()));
        }
        if let Some(note) = &entrance.note {
            ui.label(RichText::new(note).color(red()));
        }
    }
    let form = &mut d.machines.network;
    let Some((_, typed)) = form.opening.as_mut().filter(|(of, _)| *of == network.name) else {
        if ui.button(t("Open an entrance")).clicked() {
            let new = Entrance {
                listen: "0.0.0.0:20080".into(),
                protocol: "tcp".into(),
                to: "group:default".into(),
                ..Entrance::default()
            };
            form.opening = Some((network.name.clone(), new));
        }
        return;
    };
    let width = ui.available_width();
    ui.label(t("Name, in lowercase letters"));
    ui.add(egui::TextEdit::singleline(&mut typed.name).desired_width(width));
    ui.label(t("Address of the server, and port"));
    ui.add(egui::TextEdit::singleline(&mut typed.listen).desired_width(width));
    ui.label(t("Who answers: a machine, or a group (group:web)"));
    ui.add(egui::TextEdit::singleline(&mut typed.to).desired_width(width));
    ui.horizontal_wrapped(|ui| {
        ui.label(t("On port"));
        ui.add(egui::TextEdit::singleline(&mut form.port).desired_width(64.0));
        for protocol in ["tcp", "udp"] {
            ui.selectable_value(&mut typed.protocol, protocol.to_owned(), protocol);
        }
    });
    let port = form.port.trim().parse().ok().filter(|port| *port > 0);
    let entrance = port.map(|port| Entrance {
        name: typed.name.trim().to_owned(),
        port,
        ..typed.clone()
    });
    let entrance = entrance.filter(|entrance| !entrance.name.is_empty());
    ui.horizontal_wrapped(|ui| {
        let save = egui::Button::new(t("Save"));
        if ui
            .add_enabled(!sending && entrance.is_some(), save)
            .clicked()
            && let Some(entrance) = entrance
        {
            let mut changed = network.clone();
            changed.entrances.push(entrance);
            d.change_network(&changed);
        }
        if ui.button(t("Cancel")).clicked() {
            d.machines.network.opening = None;
        }
    });
}

/// What a device just let in is to be given.
fn given(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Some((name, file)) = d.machines.network.given.clone() else {
        return;
    };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(&name).strong());
        let text = t("Shown this once: scan it with WireGuard on the device, or save the file and open it with WireGuard there.");
        ui.label(RichText::new(text).color(amber()));
        code(ui, &file);
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Save the file")).clicked() {
                d.platform.save(&format!("{name}.conf"), &file);
            }
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(file.clone());
            }
            if ui.button(t("Close")).clicked() {
                d.machines.network.given = None;
            }
        });
    });
}

/// What a phone reads with its camera.
pub(crate) fn code(ui: &mut egui::Ui, text: &str) {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::L);
    let Ok(code) = code else { return };
    let across = code.width();
    // With what is left white around it.
    let modules = across + 8;
    #[expect(clippy::cast_precision_loss)]
    let one = (ui.available_width().min(320.0) / modules as f32).max(1.0);
    #[expect(clippy::cast_precision_loss)]
    let at = |x: usize| x as f32 * one;
    let whole = egui::Vec2::splat(at(modules));
    let (place, _) = ui.allocate_exact_size(whole, egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(place, 0.0, egui::Color32::WHITE);
    for (i, module) in code.into_colors().into_iter().enumerate() {
        if module == qrcode::Color::Dark {
            let corner = egui::vec2(at(i % across + 4), at(i / across + 4));
            let square = egui::Rect::from_min_size(place.min + corner, egui::Vec2::splat(one));
            painter.rect_filled(square, 0.0, egui::Color32::BLACK);
        }
    }
}

/// Who comes in by WireGuard, and one more.
fn peers(d: &mut Dashboard, ui: &mut egui::Ui, network: &Network) {
    let sending = d.machines.form.sending;
    for peer in &network.peers {
        ui.horizontal_wrapped(|ui| {
            // One that speaks says who it is every two minutes.
            let there = peer.heard_secs.is_some_and(|secs| secs <= 180);
            let color = if there { accent() } else { muted() };
            ui.label(RichText::new("●").color(color));
            ui.label(format!("{} (WireGuard)", peer.name));
            ui.label(RichText::new(&peer.address).monospace().color(muted()));
            let out = egui::Button::new(t("Take out")).small();
            if ui.add_enabled(!sending, out).clicked() {
                d.dismiss(&network.name, &peer.name);
            }
        });
    }
    let Some(vpn) = &network.vpn else { return };
    if let Some(note) = &vpn.note {
        ui.label(RichText::new(format!("WireGuard: {note}")).color(red()));
    }
    let form = &mut d.machines.network;
    let welcoming = form.welcoming.clone();
    let Some((_, other)) = welcoming.filter(|(of, _)| *of == network.name) else {
        ui.horizontal_wrapped(|ui| {
            for (text, other) in [
                (t("Let a device in"), false),
                (t("Link another network"), true),
            ] {
                if ui.button(text).clicked() {
                    form.welcoming = Some((network.name.clone(), other));
                }
            }
        });
        return;
    };
    let width = ui.available_width();
    ui.label(t("Name, in lowercase letters"));
    ui.add(egui::TextEdit::singleline(&mut form.peer).desired_width(width));
    if other {
        ui.label(t("What the other network says of itself"));
        ui.add(egui::TextEdit::singleline(&mut form.link).desired_width(width));
        ui.label(t("What this one says of itself, to be given over there:"));
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&vpn.link).monospace());
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(vpn.link.clone());
            }
        });
    }
    let ready = !form.peer.trim().is_empty() && (!other || form.link.contains('@'));
    ui.horizontal_wrapped(|ui| {
        let save = egui::Button::new(t("Save"));
        if ui.add_enabled(!sending && ready, save).clicked() {
            d.welcome();
        }
        if ui.button(t("Cancel")).clicked() {
            d.machines.network.welcoming = None;
        }
    });
}

fn new_network(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    ui.add_space(6.0);
    ui.label(RichText::new(t("New private network")).strong());
    let sending = d.machines.form.sending;
    let form = &mut d.machines.network;
    ui.label(t("Name, in lowercase letters"));
    ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(width));
    ui.label(t("Its addresses"));
    ui.add(egui::TextEdit::singleline(&mut form.range).desired_width(width));
    ui.add_space(6.0);
    let ready = !sending && !form.name.trim().is_empty() && form.range.contains('/');
    let button = egui::Button::new(t("Create the network")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_network();
    }
}
