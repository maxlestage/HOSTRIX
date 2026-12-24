//! The private networks, under the machines: made, joined, left, and who may
//! talk to whom in them.

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::t;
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
    /// Who is in it.
    pub members: Vec<Member>,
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

    /// Changes who may talk to whom, against what was read.
    pub fn rule_network(&mut self, network: &Network, groups: &[Group]) {
        let body = serde_json::json!({
            "subnets": network.subnets, "groups": groups, "routes": network.routes,
            "version": network.version,
        });
        let path = self.of_network(&network.name);
        self.change_machine("PUT", path, Some(body.to_string()));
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
        let may = !sending && network.members.is_empty();
        if ui.add_enabled(may, delete).clicked() {
            form.removing = Some(network.name.clone());
        }
    });
}

/// What comes in a group, and a rule more.
fn rules(d: &mut Dashboard, ui: &mut egui::Ui, network: &Network, group: &Group) {
    let sending = d.machines.form.sending;
    let with = |change: &dyn Fn(&mut Group)| {
        let mut groups = network.groups.clone();
        let mut same = groups.iter_mut().filter(|other| other.name == group.name);
        same.by_ref().for_each(change);
        groups
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(t("Comes in:")).color(muted()));
        ui.label(&group.name);
        for rule in &group.inbound {
            let less = egui::Button::new(format!("{} ×", rule.told())).small();
            if ui.add_enabled(!sending, less).clicked() {
                let groups = with(&|group| group.inbound.retain(|other| other != rule));
                d.rule_network(network, &groups);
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
            let groups = with(&|group| group.inbound.push(rule.clone()));
            d.rule_network(network, &groups);
        }
        if ui.button(t("Cancel")).clicked() {
            d.machines.network.ruling = None;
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
