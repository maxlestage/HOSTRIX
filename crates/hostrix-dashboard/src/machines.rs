//! The virtual machines of an organisation: made, opened by SSH, stopped,
//! made larger, removed.

use egui::RichText;
use serde::Deserialize;

use crate::copies;
use crate::disks::{self, Disk, DiskForm};
use crate::i18n::{fill, t, tw};
use crate::networks::{self, Network, NetworkForm};
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Failure, Key, Load, Screen, model, parse, problem};

/// How often a page where something is on its way is read again, in seconds.
const AGAIN: f64 = 3.0;

/// An organisation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Organization {
    /// Its name.
    pub name: String,
}

/// What a machine is given.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Size {
    /// Thousandths of a processor.
    pub cpu_millis: u64,
    /// MiB of memory.
    pub memory_mib: u64,
    /// MiB of disk.
    pub disk_mib: u64,
}

/// A virtual machine.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Virtual {
    /// Its name.
    pub name: String,
    /// The image it was made from.
    pub image: String,
    /// The user its keys open.
    pub user: Option<String>,
    /// How it is.
    pub state: String,
    /// The version read, for a change.
    pub version: u64,
    /// What it is given.
    pub capacity: Size,
    /// Whether it is to run: `on` or `off`.
    pub power: String,
    /// Whether it runs.
    pub running: bool,
    /// Where its SSH answers.
    pub ssh: Option<String>,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

impl Virtual {
    /// Whether it is as it should be, and no longer changes.
    pub fn settled(&self) -> bool {
        match self.state.as_str() {
            "active" => self.running == (self.power == "on"),
            "failed" => true,
            _ => false,
        }
    }

    /// The command that opens it.
    pub fn command(&self) -> Option<String> {
        let (host, port) = self.ssh.as_ref()?.rsplit_once(':')?;
        // ssh takes an address of IPv6 without brackets.
        let host = host.trim_matches(['[', ']']);
        let user = self.user.as_deref().unwrap_or("root");
        Some(format!("ssh -p {port} {user}@{host}"))
    }
}

/// An image machines are made from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MachineImage {
    /// Its name.
    pub name: String,
    /// Its name for people.
    pub title: String,
}

/// What runs machines.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Host {
    /// Its name.
    pub name: String,
    /// What it is.
    pub about: String,
    /// Whether its machines are paid for.
    pub paid: bool,
}

/// A size, as typed: processors, GiB of memory, GiB of disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed {
    /// Processors.
    pub cpus: String,
    /// GiB of memory.
    pub memory: String,
    /// GiB of disk.
    pub disk: String,
}

impl Default for Typed {
    fn default() -> Self {
        Self {
            cpus: "1".into(),
            memory: "1".into(),
            disk: "10".into(),
        }
    }
}

/// `1.5` GiB, in MiB.
pub(crate) fn mib(typed: &str) -> Option<u64> {
    let gib: f64 = typed.trim().replace(',', ".").parse().ok()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    ((0.1..100_000.0).contains(&gib)).then(|| (gib * 1024.0).round() as u64)
}

#[allow(clippy::cast_precision_loss)]
pub(crate) fn gib(mib: u64) -> String {
    let text = format!("{:.2}", mib as f64 / 1024.0);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Typed {
    fn of(size: &Size) -> Self {
        Self {
            cpus: (size.cpu_millis / 1000).to_string(),
            memory: gib(size.memory_mib),
            disk: gib(size.disk_mib),
        }
    }

    /// As the API takes it; none when it is not a size.
    fn sent(&self) -> Option<serde_json::Value> {
        let cpus: u32 = self.cpus.trim().parse().ok().filter(|c| *c > 0)?;
        Some(serde_json::json!({
            "cpus": cpus, "memory_mib": mib(&self.memory)?, "disk_mib": mib(&self.disk)?,
        }))
    }
}

/// The disk of a machine as it was.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Snapshot {
    /// Its name.
    pub name: String,
    /// When it was taken.
    pub taken_at: String,
}

/// The snapshots of a machine, or of a disk apart, open on the page.
#[derive(Debug, Clone)]
pub struct Snapshots {
    /// The machine, or the disk.
    pub of: String,
    /// Whether it is a disk apart.
    pub disk: bool,
    /// Those it has.
    pub all: Load<Vec<Snapshot>>,
    /// The name of the next one, as typed.
    pub name: String,
    /// The one the disk is about to go back to.
    pub restoring: Option<String>,
}

/// What a machine takes of its server.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Used {
    /// Of one processor, in percent.
    pub cpu_percent: f64,
    /// Bytes of memory.
    pub memory_bytes: u64,
    /// Bytes of disk.
    pub disk_bytes: u64,
}

/// How much of a console the page keeps.
const CONSOLE: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize)]
struct Said {
    text: String,
    next: u64,
}

/// The console of a machine, open on the page.
#[derive(Debug, Clone, Default)]
pub struct Console {
    /// The machine.
    pub machine: String,
    /// What it said.
    pub text: String,
    /// The line to type there.
    pub line: String,
    /// Why it is no longer read.
    pub ended: Option<String>,
    next: u64,
}

/// What is typed on the page.
#[derive(Debug, Clone, Default)]
pub struct MachineForm {
    /// The name of a new machine.
    pub name: String,
    /// Its image.
    pub image: String,
    /// The host it is to be on; none: HOSTRIX chooses.
    pub host: Option<String>,
    /// Its size.
    pub size: Typed,
    /// The public SSH keys that open it, one on each line.
    pub keys: String,
    /// The machine being given another size.
    pub resizing: Option<(String, Typed)>,
    /// The machine about to be removed.
    pub removing: Option<String>,
    /// The name of a first organisation.
    pub organization: String,
    /// Something was sent, and is not answered.
    pub sending: bool,
    /// When the machines were last asked for, on the clock of the page.
    pub(crate) asked_at: f64,
}

/// What the page shows.
#[derive(Debug, Clone)]
pub struct Machines {
    /// The organisations.
    pub organizations: Load<Vec<Organization>>,
    /// The one shown.
    pub organization: String,
    /// Its machines.
    pub all: Load<Vec<Virtual>>,
    /// Its disks apart.
    pub disks: Load<Vec<Disk>>,
    /// Its private networks.
    pub networks: Load<Vec<Network>>,
    /// What is typed about them.
    pub network: NetworkForm,
    /// What is typed about them.
    pub disk: DiskForm,
    /// The images.
    pub images: Vec<MachineImage>,
    /// What runs them, for who may choose it.
    pub hosts: Vec<Host>,
    /// Whether this server makes machines.
    pub off: bool,
    /// What is typed.
    pub form: MachineForm,
    /// What a machine takes, once asked: its name, and the answer.
    pub used: Option<(String, Load<Used>)>,
    /// The snapshots open.
    pub snapshots: Option<Snapshots>,
    /// The console open.
    pub console: Option<Console>,
    /// How many consoles were opened: only the last one is read.
    opened: u64,
}

impl Default for Machines {
    fn default() -> Self {
        Self {
            organizations: Load::NotAsked,
            organization: String::new(),
            all: Load::NotAsked,
            disks: Load::NotAsked,
            networks: Load::NotAsked,
            network: NetworkForm::default(),
            disk: DiskForm::default(),
            images: Vec::new(),
            hosts: Vec::new(),
            off: false,
            form: MachineForm::default(),
            used: None,
            snapshots: None,
            console: None,
            opened: 0,
        }
    }
}

impl Machines {
    pub(crate) fn waiting(&self) -> bool {
        self.form.sending
            || matches!(self.organizations, Load::Loading)
            || matches!(self.all, Load::Loading)
            || matches!(self.disks, Load::Loading)
            || matches!(self.networks, Load::Loading)
    }
}

impl Dashboard {
    /// Asks for the organisations, then for the machines of one.
    pub(crate) fn ask_machines(&mut self) {
        self.machines.off = false;
        self.machines.organizations = Load::Loading;
        let organizations = "/v1/organizations".to_owned();
        self.ask(Key::Organizations, "GET", organizations, None);
        self.ask(Key::MachineImages, "GET", "/v1/machine-images".into(), None);
        self.ask(Key::MachineHosts, "GET", "/v1/machine-hosts".into(), None);
    }

    fn machines_path(&self) -> String {
        let organization = model::encode(&self.machines.organization);
        format!("/v1/organizations/{organization}/machines")
    }

    /// Shows the machines of `organization`.
    pub fn show_machines(&mut self, organization: &str) {
        organization.clone_into(&mut self.machines.organization);
        self.machines.all = Load::Loading;
        self.machines.disks = Load::Loading;
        self.machines.networks = Load::Loading;
        self.read_machines();
    }

    fn read_machines(&mut self) {
        let organization = self.machines.organization.clone();
        let path = self.machines_path();
        self.ask_copies(&organization);
        self.ask(Key::Machines(organization), "GET", path, None);
        self.read_disks();
        self.read_networks();
    }

    pub(crate) fn change_machine(
        &mut self,
        method: &'static str,
        path: String,
        body: Option<String>,
    ) {
        if std::mem::replace(&mut self.machines.form.sending, true) {
            return;
        }
        self.said = None;
        self.ask(Key::MachineChanged, method, path, body);
    }

    /// Makes the machine typed.
    pub fn create_machine(&mut self) {
        let form = &self.machines.form;
        let Some(size) = form.size.sent() else {
            return;
        };
        let keys = form.keys.lines().map(str::trim);
        let keys: Vec<&str> = keys.filter(|key| !key.is_empty()).collect();
        let mut body = serde_json::json!({
            "name": form.name.trim(), "image": form.image, "size": size, "keys": keys,
        });
        if let Some(host) = &form.host {
            body["host"] = host.as_str().into();
        }
        self.change_machine("POST", self.machines_path(), Some(body.to_string()));
    }

    /// Asks `machine` to `start`, `stop`, `restart` or `retry`.
    pub fn ask_machine(&mut self, machine: &str, action: &str) {
        let machine = model::encode(machine);
        let path = format!("{}/{machine}/{action}", self.machines_path());
        self.change_machine("POST", path, None);
    }

    /// Gives `machine` the size typed.
    pub fn resize_machine(&mut self, machine: &Virtual) {
        let Some((_, size)) = &self.machines.form.resizing else {
            return;
        };
        let Some(size) = size.sent() else { return };
        let body = serde_json::json!({ "size": size, "version": machine.version });
        let path = format!("{}/{}", self.machines_path(), model::encode(&machine.name));
        self.change_machine("PUT", path, Some(body.to_string()));
    }

    /// Removes the machine chosen, with its disk.
    pub fn remove_machine(&mut self) {
        let Some(machine) = &self.machines.form.removing else {
            return;
        };
        let path = format!("{}/{}", self.machines_path(), model::encode(machine));
        self.change_machine("DELETE", path, None);
    }

    fn of_machine(&self, machine: &str, what: &str) -> String {
        format!("{}/{}/{what}", self.machines_path(), model::encode(machine))
    }

    /// Asks what `machine` takes now.
    pub fn measure_machine(&mut self, machine: &str) {
        self.machines.used = Some((machine.to_owned(), Load::Loading));
        let path = self.of_machine(machine, "usage");
        self.ask(Key::MachineUsage(machine.to_owned()), "GET", path, None);
    }

    /// Opens the console of `machine`.
    pub fn open_console(&mut self, machine: &str) {
        self.machines.opened += 1;
        self.machines.console = Some(Console {
            machine: machine.to_owned(),
            ..Console::default()
        });
        self.read_console();
    }

    fn read_console(&mut self) {
        let Some(console) = &self.machines.console else {
            return;
        };
        let what = format!("console?after={}", console.next);
        let path = self.of_machine(&console.machine, &what);
        let key = Key::MachineConsole(self.machines.opened);
        self.ask(key, "GET", path, None);
    }

    /// Types the line on the console.
    pub fn type_line(&mut self) {
        let Some(console) = &mut self.machines.console else {
            return;
        };
        let line = std::mem::take(&mut console.line) + "\n";
        let machine = console.machine.clone();
        let body = serde_json::json!({ "text": line }).to_string();
        let path = self.of_machine(&machine, "console");
        self.ask(Key::MachineTyped, "POST", path, Some(body));
    }

    /// Opens the snapshots of `machine`.
    pub fn open_snapshots(&mut self, machine: &str) {
        self.open_snapshots_of(machine, false);
    }

    /// Opens the snapshots of a disk apart.
    pub fn open_disk_snapshots(&mut self, disk: &str) {
        self.open_snapshots_of(disk, true);
    }

    fn open_snapshots_of(&mut self, of: &str, disk: bool) {
        self.machines.snapshots = Some(Snapshots {
            of: of.to_owned(),
            disk,
            all: Load::Loading,
            name: String::new(),
            restoring: None,
        });
        self.read_snapshots();
    }

    fn of_open(&self, open: &Snapshots, what: &str) -> String {
        match open.disk {
            true => self.of_disk(&open.of, &format!("/{what}")),
            false => self.of_machine(&open.of, what),
        }
    }

    fn read_snapshots(&mut self) {
        if let Some(open) = &self.machines.snapshots {
            let path = self.of_open(open, "snapshots");
            let key = Key::MachineSnapshots(open.of.clone(), open.disk);
            self.ask(key, "GET", path, None);
        }
    }

    /// Takes the snapshot typed.
    pub fn take_snapshot(&mut self) {
        if let Some(open) = &self.machines.snapshots {
            let body = serde_json::json!({ "name": open.name.trim() }).to_string();
            let path = self.of_open(open, "snapshots");
            self.change_machine("POST", path, Some(body));
        }
    }

    /// Puts the disk back to the snapshot chosen.
    pub fn restore_snapshot(&mut self) {
        if let Some(open) = &self.machines.snapshots
            && let Some(name) = &open.restoring
        {
            let what = format!("snapshots/{}/restore", model::encode(name));
            let path = self.of_open(open, &what);
            self.change_machine("POST", path, None);
        }
    }

    /// Lets the snapshot `name` go.
    pub fn forget_snapshot(&mut self, name: &str) {
        if let Some(open) = &self.machines.snapshots {
            let what = format!("snapshots/{}", model::encode(name));
            let path = self.of_open(open, &what);
            self.change_machine("DELETE", path, None);
        }
    }

    /// Makes the first organisation.
    pub fn create_organization(&mut self) {
        let body = serde_json::json!({ "name": self.machines.form.organization.trim() });
        self.change_machine("POST", "/v1/organizations".into(), Some(body.to_string()));
    }

    /// The answers of this page.
    pub(crate) fn machines_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Organizations => {
                self.machines.organizations = parse(answer);
                let Load::Loaded(all) = &self.machines.organizations else {
                    return;
                };
                let shown = &self.machines.organization;
                let shown = all.iter().find(|o| o.name == *shown).or(all.first());
                if let Some(name) = shown.map(|o| o.name.clone()) {
                    self.show_machines(&name);
                }
            }
            Key::MachineImages => {
                self.machines.off = matches!(answer, Err(Failure { status: 503, .. }));
                if let Load::Loaded(images) = parse::<Vec<MachineImage>>(answer) {
                    let form = &mut self.machines.form;
                    if form.image.is_empty()
                        && let Some(first) = images.first()
                    {
                        form.image.clone_from(&first.name);
                    }
                    self.machines.images = images;
                }
            }
            // Not everyone may choose: then HOSTRIX does.
            Key::MachineHosts => {
                self.machines.hosts = match parse(answer) {
                    Load::Loaded(hosts) => hosts,
                    _ => Vec::new(),
                };
            }
            Key::Machines(of) if *of == self.machines.organization => {
                self.machines.all = parse(answer);
            }
            Key::Disks(of) if *of == self.machines.organization => {
                self.machines.disks = parse(answer);
            }
            Key::Networks(of) if *of == self.machines.organization => {
                self.machines.networks = parse(answer);
            }
            Key::MachineChanged => {
                self.machines.form.sending = false;
                match answer {
                    Ok(body) => {
                        let form = &mut self.machines.form;
                        form.name.clear();
                        // What costs money is chosen each time.
                        form.host = None;
                        form.organization.clear();
                        form.resizing = None;
                        form.removing = None;
                        self.machines.disk = DiskForm::default();
                        self.machines.network.done(body);
                        if let Some(open) = &mut self.machines.snapshots {
                            open.name.clear();
                            open.restoring = None;
                        }
                        self.read_snapshots();
                        if self.machines.organization.is_empty() {
                            self.ask_machines();
                        } else {
                            self.read_machines();
                        }
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            Key::MachineSnapshots(of, disk) => {
                if let Some(open) = &mut self.machines.snapshots
                    && (&open.of, &open.disk) == (of, disk)
                {
                    open.all = parse(answer);
                }
            }
            Key::MachineUsage(of) => {
                if let Some((machine, used)) = &mut self.machines.used
                    && machine == of
                {
                    *used = parse(answer);
                }
            }
            Key::MachineTyped => {
                if let Err(failure) = answer {
                    self.said = Some((false, problem(failure)));
                }
            }
            Key::MachineConsole(opened) if *opened == self.machines.opened => {
                let Some(console) = &mut self.machines.console else {
                    return;
                };
                match parse::<Said>(answer) {
                    Load::Loaded(said) => {
                        console.next = said.next;
                        console.text.push_str(&said.text);
                        let over = console.text.len().saturating_sub(CONSOLE);
                        let over = console.text.ceil_char_boundary(over);
                        console.text.drain(..over);
                        // Nobody looks at it on another page.
                        if self.screen == Screen::Machines {
                            self.read_console();
                        } else {
                            self.machines.console = None;
                        }
                    }
                    Load::Failed(why) => console.ended = Some(why),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Machines")) {
        d.open(Screen::Machines);
        return;
    }
    said(d, ui);
    if d.machines.off {
        ui.label(t("This server makes no virtual machines."));
        ui.label(
            RichText::new(t(
                "Set enabled = true in [compute] of hostrix.toml, then restart hostrixd and hostrix-machines.",
            ))
            .color(muted()),
        );
        return;
    }
    if loading(ui, &d.machines.organizations) {
        return;
    }
    let Load::Loaded(organizations) = d.machines.organizations.clone() else {
        return;
    };
    if organizations.is_empty() {
        first_organization(d, ui);
        return;
    }
    if organizations.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for one in &organizations {
                let shown = one.name == d.machines.organization;
                if ui.selectable_label(shown, &one.name).clicked() && !shown {
                    d.show_machines(&one.name);
                }
            }
        });
    }
    if loading(ui, &d.machines.all) {
        return;
    }
    let Load::Loaded(machines) = d.machines.all.clone() else {
        return;
    };
    if machines.is_empty() {
        ui.label(RichText::new(t("No machine yet.")).color(muted()));
    }
    for machine in &machines {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, machine);
        });
    }
    if d.machines.console.is_some() {
        let after = std::time::Duration::from_millis(200);
        ui.ctx().request_repaint_after(after);
    }
    let disks = match &d.machines.disks {
        Load::Loaded(disks) => disks.iter().any(|disk| !disk.settled()),
        _ => false,
    };
    if disks || machines.iter().any(|m| !m.settled()) {
        let now = ui.input(|i| i.time);
        if now - d.machines.form.asked_at > AGAIN {
            d.machines.form.asked_at = now;
            d.read_machines();
        }
        let after = std::time::Duration::from_millis(500);
        ui.ctx().request_repaint_after(after);
    }
    ui.add_space(12.0);
    new_machine(d, ui);
    let names: Vec<String> = machines.into_iter().map(|machine| machine.name).collect();
    disks::part(d, ui, &names);
    networks::part(d, ui, &names);
    copies::part(d, ui, &["machine", "disk"]);
}

fn first_organization(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    ui.label(t("Machines belong to an organisation. Make the first one."));
    ui.label(t("Name, in lowercase letters"));
    let name = &mut d.machines.form.organization;
    ui.add(crate::ui::field(name).desired_width(width));
    ui.add_space(6.0);
    let ready = !name.trim().is_empty() && !d.machines.form.sending;
    let button = egui::Button::new(t("Create the organisation")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_organization();
    }
}

/// How a machine is, in its color.
fn state(ui: &mut egui::Ui, machine: &Virtual) {
    let (how, color) = match machine.state.as_str() {
        "active" if machine.running && machine.power == "on" => (t("runs"), accent()),
        "active" if !machine.running && machine.power == "off" => (t("stopped"), muted()),
        "active" | "pending" => (t("on its way"), amber()),
        "deleting" => (t("goes away"), amber()),
        other @ ("failed" | "unreachable") => (tw(other), red()),
        other => (tw(other), amber()),
    };
    ui.label(RichText::new("●").color(color));
    ui.label(RichText::new(how).color(color));
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, machine: &Virtual) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&machine.name).strong());
        state(ui, machine);
    });
    let size = Typed::of(&machine.capacity);
    let size = fill(
        t("{} processor(s), {} GiB of memory, {} GiB of disk"),
        &[&size.cpus, &size.memory, &size.disk],
    );
    ui.label(RichText::new(format!("{} · {size}", machine.image)).color(muted()));
    if let Some(command) = machine.command().filter(|_| machine.running) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&command).monospace());
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(command.clone());
            }
        });
    }
    if let Some(note) = &machine.note {
        ui.label(RichText::new(note).color(amber()));
    }
    if machine.state == "deleting" {
        return;
    }
    ui.add_space(4.0);
    if d.machines.form.removing.as_ref() == Some(&machine.name) {
        ui.label(
            RichText::new(t(
                "Its disk goes with it: only a copy elsewhere stays, for a while.",
            ))
            .color(red()),
        );
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Confirm")).clicked() {
                d.remove_machine();
            }
            if ui.button(t("Cancel")).clicked() {
                d.machines.form.removing = None;
            }
        });
        return;
    }
    let resizing = matches!(&d.machines.form.resizing, Some((name, _)) if *name == machine.name);
    if resizing {
        resize(d, ui, machine);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!d.machines.form.sending, |ui| {
            for (action, label) in actions(machine) {
                if ui.button(label).clicked() {
                    d.ask_machine(&machine.name, action);
                }
            }
            if machine.state != "failed" && ui.button(t("Size")).clicked() {
                let size = Typed::of(&machine.capacity);
                d.machines.form.resizing = Some((machine.name.clone(), size));
            }
            if ui.button(t("Usage")).clicked() {
                d.measure_machine(&machine.name);
            }
            if ui.button(t("Console")).clicked() {
                d.open_console(&machine.name);
            }
            if ui.button(t("Snapshots")).clicked() {
                d.open_snapshots(&machine.name);
            }
            if ui.button(t("Delete")).clicked() {
                d.machines.form.removing = Some(machine.name.clone());
            }
        });
    });
    if let Some((_, used)) = d.machines.used.as_ref().filter(|u| u.0 == machine.name)
        && !loading(ui, used)
        && let Load::Loaded(used) = used
    {
        let cpu = format!("{:.0}", used.cpu_percent);
        let (memory, disk) = (gib(used.memory_bytes >> 20), gib(used.disk_bytes >> 20));
        let text = t("It takes {} % of a processor, {} GiB of memory, {} GiB of disk.");
        ui.label(fill(text, &[&cpu, &memory, &disk]));
    }
    if let Some(mut open) = d.machines.console.take_if(|c| c.machine == machine.name) {
        let (kept, typed) = console(ui, &mut open);
        d.machines.console = kept.then_some(open);
        if typed {
            d.type_line();
        }
    }
    snapshots(d, ui, &machine.name, false);
}

/// The console: whether it stays open, and whether its line is to be typed.
fn console(ui: &mut egui::Ui, open: &mut Console) -> (bool, bool) {
    ui.separator();
    let text = t("For when SSH does not open it. Sign in with a password the machine knows.");
    ui.label(RichText::new(text).color(muted()));
    egui::ScrollArea::both()
        .id_salt("machine-console")
        .max_height(260.0)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let text = RichText::new(&open.text).monospace().size(11.0);
            ui.add(egui::Label::new(text).extend());
        });
    if let Some(why) = &open.ended {
        ui.label(RichText::new(why).color(red()));
    }
    let line = crate::ui::field(&mut open.line).desired_width(ui.available_width());
    let line = ui.add(line.hint_text(t("A line to type there")));
    let enter = line.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if enter {
        line.request_focus();
    }
    ui.horizontal_wrapped(|ui| {
        let send = ui.button(t("Send the line")).clicked();
        (!ui.button(t("Close")).clicked(), send || enter)
    })
    .inner
}

/// The snapshots of a machine, or of a disk apart, when they are open.
pub(crate) fn snapshots(d: &mut Dashboard, ui: &mut egui::Ui, of: &str, disk: bool) {
    let open = d.machines.snapshots.clone();
    let Some(open) = open.filter(|open| open.of == of && open.disk == disk) else {
        return;
    };
    ui.separator();
    let text = t("The disk as it was, kept beside it: to go back, never a backup.");
    ui.label(RichText::new(text).color(muted()));
    if loading(ui, &open.all) {
        return;
    }
    let sending = d.machines.form.sending;
    let Load::Loaded(all) = &open.all else { return };
    if let Some(name) = &open.restoring {
        let text = fill(t("Back to {}: what its disk holds since is lost."), &[name]);
        ui.label(RichText::new(text).color(red()));
        ui.horizontal_wrapped(|ui| {
            let confirm = egui::Button::new(t("Confirm"));
            if ui.add_enabled(!sending, confirm).clicked() {
                d.restore_snapshot();
            }
            if ui.button(t("Cancel")).clicked()
                && let Some(open) = &mut d.machines.snapshots
            {
                open.restoring = None;
            }
        });
        return;
    }
    for one in all {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&one.name).strong());
            let at = one.taken_at.get(..16).unwrap_or(&one.taken_at);
            ui.label(RichText::new(at.replace('T', " ") + " UTC").color(muted()));
            ui.add_enabled_ui(!sending, |ui| {
                if ui.button(t("Go back to it")).clicked()
                    && let Some(open) = &mut d.machines.snapshots
                {
                    open.restoring = Some(one.name.clone());
                }
                if ui.button(t("Let it go")).clicked() {
                    d.forget_snapshot(&one.name);
                }
            });
        });
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(open) = &mut d.machines.snapshots {
            let name = crate::ui::field(&mut open.name).desired_width(140.0);
            ui.add(name.hint_text(t("Its name")));
        }
        let ready = !sending && !open.name.trim().is_empty();
        let take = egui::Button::new(t("Take a snapshot"));
        if ui.add_enabled(ready, take).clicked() {
            d.take_snapshot();
        }
        if ui.button(t("Close")).clicked() {
            d.machines.snapshots = None;
        }
    });
}

/// What can be asked of a machine as it is.
fn actions(machine: &Virtual) -> Vec<(&'static str, &'static str)> {
    match (machine.state.as_str(), machine.power.as_str()) {
        ("failed", _) => vec![("retry", t("Try again"))],
        (_, "off") => vec![("start", t("Start"))],
        _ => vec![("stop", t("Stop")), ("restart", t("Restart"))],
    }
}

/// The three fields of a size.
#[track_caller]
fn sizes(ui: &mut egui::Ui, size: &mut Typed) {
    let whose = std::panic::Location::caller().line();
    ui.horizontal_wrapped(|ui| {
        for (label, typed) in [
            (t("Processors"), &mut size.cpus),
            (t("GiB of memory"), &mut size.memory),
            (t("GiB of disk"), &mut size.disk),
        ] {
            ui.label(label);
            ui.add(
                crate::ui::field(typed)
                    .id_salt(("size", whose, label))
                    .desired_width(48.0),
            );
        }
    });
}

fn resize(d: &mut Dashboard, ui: &mut egui::Ui, machine: &Virtual) {
    let sending = d.machines.form.sending;
    let Some((_, size)) = &mut d.machines.form.resizing else {
        return;
    };
    sizes(ui, size);
    ui.label(RichText::new(t("It starts again with it. A disk only grows.")).color(muted()));
    let ready = !sending && size.sent().is_some();
    ui.horizontal_wrapped(|ui| {
        let save = egui::Button::new(t("Save"));
        if ui.add_enabled(ready, save).clicked() {
            d.resize_machine(machine);
        }
        if ui.button(t("Cancel")).clicked() {
            d.machines.form.resizing = None;
        }
    });
}

fn new_machine(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    ui.label(RichText::new(t("New machine")).strong());
    let form = &mut d.machines.form;
    ui.label(t("Name, in lowercase letters"));
    ui.add(crate::ui::field(&mut form.name).desired_width(width));
    ui.label(t("System"));
    ui.horizontal_wrapped(|ui| {
        for image in &d.machines.images {
            ui.selectable_value(&mut form.image, image.name.clone(), &image.title);
        }
    });
    sizes(ui, &mut form.size);
    if d.machines.hosts.len() > 1 {
        ui.label(t("Where"));
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut form.host, None, t("HOSTRIX chooses"));
            for host in &d.machines.hosts {
                let name = format!("{} ({})", host.name, host.about);
                ui.selectable_value(&mut form.host, Some(host.name.clone()), name);
            }
        });
        let mut paid = d.machines.hosts.iter().filter(|h| h.paid);
        if paid.any(|h| Some(&h.name) == form.host.as_ref()) {
            let text = t("Paid for, to this provider, until it is deleted, even stopped.");
            ui.label(RichText::new(text).color(amber()));
        }
    }
    ui.label(t("Your public SSH key (the content of id_ed25519.pub)"));
    ui.add(
        crate::ui::text(&mut form.keys)
            .desired_rows(2)
            .desired_width(width),
    );
    ui.add_space(6.0);
    let ready = !form.sending
        && !form.name.trim().is_empty()
        && !form.keys.trim().is_empty()
        && form.size.sent().is_some();
    let button = egui::Button::new(t("Create the machine")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_machine();
    }
}
