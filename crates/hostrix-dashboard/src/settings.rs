//! What an application needs, follows and keeps: what it asks for, its
//! instances added by themselves, its canary, its previews, its volumes,
//! and its end.

use egui::RichText;
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, n, t, tw};
use crate::manage::{renew, sure};
use crate::model::{day_time, encode};
use crate::ui::{accent, amber, level_color, loading, muted, red};
use crate::{Answer, Dashboard, Key, Load};

/// When instances are added and removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Autoscale {
    /// Whether they are.
    pub enabled: bool,
    /// One more above this CPU.
    pub cpu_high_percent: u32,
    /// One less below this one.
    pub cpu_low_percent: u32,
    /// Above it for how long.
    pub out_after_secs: u32,
    /// Below it for how long.
    pub in_after_secs: u32,
    /// Nothing for how long after a change.
    pub cooldown_secs: u32,
    /// How many there may be: changed apart.
    #[serde(skip_serializing)]
    pub bounds: Bounds,
}

/// The fewest and the most instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct Bounds {
    /// The fewest.
    pub min_instances: u32,
    /// The most.
    pub max_instances: u32,
}

/// A release that takes a part of the traffic.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Canary {
    /// Its version.
    pub version: i64,
    /// Its part.
    pub percent: u32,
    /// The requests it had.
    pub requests: u64,
    /// Those that failed.
    pub errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CanaryState {
    canary: Option<Canary>,
}

/// What was decided of a need.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Decision {
    /// `accepted`, `modified` or `refused`.
    pub choice: String,
    /// What it was changed to.
    #[serde(default)]
    pub value: Option<String>,
}

/// Something the application asks for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Need {
    /// Its key (`env.NAME`).
    pub key: String,
    /// What it is about (`env`, `secret`, `worker`…).
    #[serde(default)]
    pub area: String,
    /// Why.
    pub reason: String,
    /// What is proposed.
    pub value: String,
    /// Whether it fails without it.
    pub required: bool,
    /// Whether only the application uses it: it can be made.
    #[serde(default)]
    pub own: bool,
    /// What is likely, when that is known.
    #[serde(default)]
    pub choices: Vec<String>,
    /// What was decided.
    pub decision: Option<Decision>,
    /// The database that answers it, when this server can run one.
    #[serde(default)]
    pub database: Option<NeedDatabase>,
}

/// Between two looks at a database being made, in seconds.
const AGAIN: f64 = 3.0;

/// The database that answers a service an application talks to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NeedDatabase {
    /// What it is (`postgresql`).
    pub engine: String,
    /// The one given to it; none yet: it can be made.
    pub name: Option<String>,
    /// Whether the application has its address.
    pub ready: bool,
    /// Whether the server runs no databases yet.
    #[serde(default)]
    pub off: bool,
    /// For an application of no organisation, those it may be put in.
    #[serde(default)]
    pub organizations: Vec<String>,
}

impl NeedDatabase {
    /// The name of its engine, as people write it.
    pub fn title(&self) -> &str {
        match self.engine.as_str() {
            "postgresql" => "PostgreSQL",
            "mariadb" => "MariaDB",
            "mysql" => "MySQL",
            "valkey" => "Valkey",
            "redis" => "Redis",
            other => other,
        }
    }
}

impl Need {
    /// What it is, for who has not read the documentation.
    pub fn title(&self) -> String {
        let name = self.key.split_once('.').map_or("", |(_, name)| name);
        let title = match self.area.as_str() {
            "env" => t("Variable {}"),
            "secret" => t("Secret {}"),
            "storage" => t("Volume {}"),
            "service" => t("Service {}"),
            "memory" => t("Memory of an instance, in MiB"),
            "cpu" => t("CPU of an instance, in thousandths"),
            "release" => t("Before each release"),
            "worker" => t("In the background: {}"),
            "folder" => t("Folder of the application in its repository"),
            "hour" => t("At fixed hours (UTC): {}"),
            _ => return self.key.clone(),
        };
        fill(title, &[name])
    }
}

/// `GET /v1/apps/:id/needs`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Needs {
    /// What it asks for.
    pub items: Vec<Need>,
}

/// The preview of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Preview {
    /// The pull request.
    pub number: i64,
    /// Its branch.
    pub head_branch: String,
    /// How it is.
    pub health: String,
    /// Where.
    pub url: Option<String>,
    /// Until when.
    pub expires_at: String,
}

/// A volume.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Volume {
    /// Its name.
    pub name: String,
    /// What it holds.
    pub bytes: u64,
    /// Where what runs has it; none: nothing that runs does.
    #[serde(default)]
    pub path: Option<String>,
}

/// What it may keep.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Quota {
    /// `fine`, `near` or `over`.
    pub level: String,
    /// At most.
    pub quota: u64,
    /// What it has.
    pub used: u64,
}

/// `GET /v1/apps/:id/volumes`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Volumes {
    /// What it may keep.
    pub quota: Quota,
    /// Its volumes.
    pub volumes: Vec<Volume>,
}

/// Whether it goes on the nodes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OnNodes {
    /// What was chosen here; none: as its `hostrix.toml` says.
    #[serde(rename = "override")]
    pub chosen: Option<bool>,
    /// Whether what runs may go there.
    pub running: Option<bool>,
    /// How it runs.
    pub mode: Option<String>,
    /// The nodes there are now.
    pub online: usize,
}

/// `GET /v1/apps/:id/mode`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Mode {
    /// What was chosen here; none: HOSTRIX chooses.
    #[serde(rename = "override")]
    pub chosen: Option<String>,
    /// That of what runs.
    pub current: Option<CurrentMode>,
}

/// How what runs does.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CurrentMode {
    /// `native` or `container`.
    pub mode: Option<String>,
    /// Why.
    pub reasons: Vec<String>,
}

/// `GET /v1/apps/:id/strategy`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Strategy {
    /// What was chosen here; none: as its `hostrix.toml` says.
    #[serde(rename = "override")]
    pub chosen: Option<String>,
    /// What the release that runs was deployed with.
    pub running: Option<String>,
}

/// The tab.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// When instances are added, as the server has it.
    pub autoscale: Load<Autoscale>,
    /// The same, being changed.
    pub changed: Option<Autoscale>,
    /// Its canary.
    pub canary: Load<Option<Canary>>,
    /// What it asks for.
    pub needs: Load<Needs>,
    /// The need being changed, and what is typed for it.
    pub typed: Option<(String, String)>,
    /// Whether a decision is awaited, then whether one was taken since the
    /// page was opened.
    pub deciding: bool,
    /// See `deciding`.
    pub decided: bool,
    /// When a database being made was last looked at, by the clock of the
    /// page.
    pub asked_at: f64,
    /// Whether it goes on the nodes.
    pub on_nodes: Load<OnNodes>,
    /// Where its code comes from, and its environments.
    pub places: crate::places::Places,
    /// The site being closed.
    pub closing: crate::closed::Closing,
    /// The site being given a password.
    pub locking: crate::closed::Locking,
    /// Who has a role on it.
    pub access: Load<Vec<crate::people::Access>>,
    /// Who is about to have one.
    pub person: crate::people::Typed,
    /// The others it calls.
    pub network: Load<crate::people::Network>,
    /// How it runs.
    pub mode: Load<Mode>,
    /// The mode touched, before it is confirmed.
    pub mode_wanted: Option<Option<String>>,
    /// How a version replaces the one before.
    pub strategy: Load<Strategy>,
    /// Its previews.
    pub previews: Load<Vec<Preview>>,
    /// Its volumes.
    pub volumes: Load<Volumes>,
    /// Its name typed, to delete it.
    pub name: String,
}

/// What is asked for this tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Access,
    App,
    Autoscale,
    Before,
    Canary,
    Mode,
    Network,
    Needs,
    OnNodes,
    Places,
    Previews,
    Strategy,
    Volumes,
}

impl Dashboard {
    /// Asks for what the tab shows.
    pub(crate) fn ask_settings(&mut self, app: &str) {
        self.settings.changed = None;
        self.settings.mode_wanted = None;
        self.ask_gone();
        self.settings.places.source = None;
        if !matches!(self.apps, Load::Loaded(_)) {
            self.send("GET", "/v1/apps".into(), None, crate::Message::Apps);
        }
        for (part, path) in [
            (Part::Places, "environments"),
            (Part::Access, "access"),
            (Part::Network, "network"),
            (Part::Autoscale, "autoscaling"),
            (Part::Canary, "canary"),
            (Part::Mode, "mode"),
            (Part::Strategy, "strategy"),
            (Part::Needs, "needs"),
            (Part::OnNodes, "nodes"),
            (Part::Previews, "previews"),
            (Part::Volumes, "volumes"),
        ] {
            let path = format!("/v1/apps/{app}/{path}");
            self.ask(Key::Settings(app.to_owned(), part), "GET", path, None);
        }
    }

    /// Asks again for the application itself, that what was sent changed.
    pub(crate) fn ask_app(&mut self, app: &str) {
        let part = Key::Settings(app.to_owned(), Part::App);
        self.ask(part, "GET", format!("/v1/apps/{app}"), None);
    }

    fn ask_needs(&mut self, app: &str) {
        let path = format!("/v1/apps/{app}/needs");
        self.ask(
            Key::Settings(app.to_owned(), Part::Needs),
            "GET",
            path,
            None,
        );
    }

    /// The answers of this tab.
    pub(crate) fn settings_data(&mut self, app: &str, part: Part, answer: &Answer) {
        if self.shown_app().as_deref() != Some(app) {
            return;
        }
        let tab = &mut self.settings;
        match part {
            Part::App => {
                if let detail @ Load::Loaded(_) = crate::parse(answer) {
                    self.app = detail;
                }
            }
            Part::Places => renew(&mut tab.places.all, answer),
            Part::Access => renew(&mut tab.access, answer),
            Part::Network => renew(&mut tab.network, answer),
            // Refused: said, in place of what comes after it.
            Part::Before => {
                if let Err(failure) = answer {
                    self.said = Some((false, crate::problem(failure)));
                }
            }
            Part::Autoscale => renew(&mut tab.autoscale, answer),
            Part::Canary => {
                tab.canary = match crate::parse::<CanaryState>(answer) {
                    Load::Loaded(state) => Load::Loaded(state.canary),
                    Load::Failed(why) => Load::Failed(why),
                    _ => Load::NotAsked,
                };
            }
            Part::Needs => renew(&mut tab.needs, answer),
            Part::Mode => renew(&mut tab.mode, answer),
            Part::Strategy => renew(&mut tab.strategy, answer),
            Part::OnNodes => renew(&mut tab.on_nodes, answer),
            Part::Previews => renew(&mut tab.previews, answer),
            Part::Volumes => renew(&mut tab.volumes, answer),
        }
    }

    /// Deletes the application shown, once its name is typed.
    pub fn delete_app(&mut self) {
        let Some(app) = self.shown_app() else { return };
        if self.settings.name.trim() != app || self.managing.sending {
            return;
        }
        self.managing.sending = true;
        let path = format!("/v1/apps/{app}?confirm={app}");
        self.ask(Key::AppDeleted, "DELETE", path, None);
    }

    /// Whether `app` goes on the nodes; `None`: as its `hostrix.toml` says.
    pub fn choose_nodes(&mut self, app: &str, nodes: Option<bool>) {
        let body = serde_json::json!({ "nodes": nodes });
        self.manage("PUT", format!("/v1/apps/{app}/nodes"), Some(body));
    }

    /// How `app` runs, deployed again at once so; `None`: HOSTRIX chooses.
    pub fn choose_mode(&mut self, app: &str, mode: Option<&str>) {
        let body = serde_json::json!({ "mode": mode });
        self.manage("POST", format!("/v1/apps/{app}/mode"), Some(body));
    }

    /// How the versions of `app` replace each other; `None`: as its
    /// `hostrix.toml` says.
    pub fn choose_strategy(&mut self, app: &str, strategy: Option<&str>) {
        let body = serde_json::json!({ "strategy": strategy });
        self.manage("PUT", format!("/v1/apps/{app}/strategy"), Some(body));
    }

    /// Keeps `next` instead of `now`: how many there may be, then when they
    /// come and go.
    pub(crate) fn keep_autoscale(&mut self, app: &str, now: &Autoscale, next: &Autoscale) {
        let ways = Autoscale {
            bounds: now.bounds,
            ..next.clone()
        };
        if next.bounds != now.bounds {
            let path = format!("/v1/apps/{app}/environments/production/bounds");
            let body = serde_json::to_value(next.bounds).ok();
            if ways == *now {
                self.manage("PUT", path, body);
                return;
            }
            let part = Key::Settings(app.to_owned(), Part::Before);
            self.ask(part, "PUT", path, body.map(|body| body.to_string()));
        }
        let body = serde_json::to_value(next).ok();
        self.manage("PUT", format!("/v1/apps/{app}/autoscaling"), body);
    }

    /// Decides `decision` of what `app` asks for as `key`; `None` forgets what
    /// was decided.
    pub fn decide_need(&mut self, app: &str, key: &str, decision: Option<serde_json::Value>) {
        let path = format!("/v1/apps/{app}/needs/{}", encode(key));
        let method = if decision.is_some() { "PUT" } else { "DELETE" };
        self.settings.deciding = true;
        self.manage(method, path, decision);
    }

    /// Makes the keys that only `app` uses, and accepts them.
    pub fn make_keys(&mut self, app: &str) {
        self.settings.deciding = true;
        self.manage("POST", format!("/v1/apps/{app}/needs/keys"), None);
    }

    /// Makes the database that `key` asks for, and gives it to `app`, put in
    /// `organization` when it is of none.
    pub fn make_database(&mut self, app: &str, key: &str, organization: Option<&str>) {
        let mut body = serde_json::json!({ "key": key });
        if let Some(organization) = organization {
            body["organization"] = organization.into();
        }
        self.manage("POST", format!("/v1/apps/{app}/needs/database"), Some(body));
    }

    pub(crate) fn app_deleted(&mut self, answer: &Answer) {
        self.managing.sending = false;
        match answer {
            Ok(_) => {
                self.open(crate::Screen::Apps);
                self.said = Some((true, t("Done.").to_owned()));
            }
            Err(failure) => self.said = Some((false, crate::problem(failure))),
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Some(app) = d.shown_app() else { return };
    canary(d, ui, &app);
    needs(d, ui, &app);
    crate::files::source(d, ui, &app);
    crate::images::source(d, ui, &app);
    crate::places::source(d, ui, &app);
    crate::places::others(d, ui, &app);
    crate::places::hooks(d, ui, &app);
    crate::closed::password(d, ui, &app);
    crate::closed::section(d, ui, &app);
    autoscale(d, ui, &app);
    how_it_runs(d, ui, &app);
    where_it_runs(d, ui, &app);
    how_it_is_replaced(d, ui, &app);
    crate::people::links(d, ui, &app);
    crate::people::who(d, ui, &app);
    previews(d, ui);
    volumes(d, ui, &app);
    crate::gone::of_the_same_name(d, ui, &app);
    ui.add_space(16.0);
    ui.collapsing(t("Delete this application"), |ui| {
        let text = t(
            "Its environments, domains and secrets go with it. Its volumes are kept for a while, on the page Backups. Type its name:",
        );
        ui.label(RichText::new(text).color(red()));
        let name = crate::ui::field(&mut d.settings.name);
        ui.add(name.hint_text(&app).desired_width(200.0));
        let ready = d.settings.name.trim() == app && !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Delete")))
            .clicked()
        {
            d.delete_app();
        }
    });
}

fn canary(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(Some(canary)) = d.settings.canary.clone() else {
        return;
    };
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let text = t("v{} takes {} % of the traffic");
        let text = fill(
            text,
            &[&canary.version.to_string(), &canary.percent.to_string()],
        );
        ui.label(RichText::new(text).strong());
        let seen = fill(
            t("{} request(s), {} failed"),
            &[&canary.requests.to_string(), &canary.errors.to_string()],
        );
        ui.label(RichText::new(seen).color(muted()));
        ui.horizontal_wrapped(|ui| {
            for (decision, text) in [("promote", n("Give it everything")), ("back", n("Go back"))] {
                if sure(ui, &mut d.managing, decision, t(text)) {
                    let body = serde_json::json!({ "decision": decision });
                    d.manage("POST", format!("/v1/apps/{app}/canary"), Some(body));
                }
            }
        });
    });
    ui.add_space(8.0);
}

/// The ways to run, with the name of each.
const MODES: [(Option<&str>, &str); 3] = [
    (None, n("HOSTRIX chooses")),
    (Some("native"), n("As a program of the server")),
    (Some("container"), n("In a container")),
];

/// As a program of the server or in a container; changing deploys it again.
fn how_it_runs(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(mode) = d.settings.mode.clone() else {
        return;
    };
    ui.add_space(12.0);
    ui.label(RichText::new(t("How it runs")).strong());
    if let Some(current) = &mode.current {
        let name = MODES
            .iter()
            .find(|(mode, _)| mode.is_some() && *mode == current.mode.as_deref());
        if let Some((_, name)) = name {
            ui.label(t(name));
        }
        for reason in &current.reasons {
            ui.label(RichText::new(reason).small().color(muted()));
        }
    }
    let wanted = d.settings.mode_wanted.clone();
    let on = wanted.as_ref().unwrap_or(&mode.chosen).clone();
    for (choice, name) in MODES {
        let one = ui.radio(on.as_deref() == choice, t(name));
        if one.clicked() && !d.managing.sending {
            let choice = choice.map(str::to_owned);
            d.settings.mode_wanted = (choice != mode.chosen).then_some(choice);
        }
    }
    let Some(wanted) = d.settings.mode_wanted.clone() else {
        return;
    };
    if mode.current.is_some() {
        let text = t(
            "It is deployed again so, at once, and stays as it is if that fails. What it keeps is saved first.",
        );
        ui.label(RichText::new(text).small().color(muted()));
    }
    if ui
        .add_enabled(
            !d.managing.sending,
            egui::Button::new(t("Change how it runs")),
        )
        .clicked()
    {
        d.choose_mode(app, wanted.as_deref());
    }
}

/// How a version takes the place of the one before.
fn how_it_is_replaced(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(strategy) = d.settings.strategy.clone() else {
        return;
    };
    ui.add_space(12.0);
    ui.label(RichText::new(t("How a new version takes its place")).strong());
    let mut asked = None;
    for (choice, name, about) in [
        (
            Some("zero_downtime"),
            n("Without interruption"),
            n("The new one starts beside the old one, then receives the visitors."),
        ),
        (
            Some("standard"),
            n("One after the other"),
            n("The old one stops first: a few seconds away, for what cannot run twice at once."),
        ),
        (
            Some("blue_green"),
            n("Whole, then at once"),
            n("All of the new one is ready first; the old one is kept a while, to go back."),
        ),
        (
            Some("canary"),
            n("Little by little"),
            n("A few visitors first, watched, then more; back by itself if they get errors."),
        ),
        (None, n("As its hostrix.toml says"), ""),
    ] {
        let one = ui.radio(strategy.chosen.as_deref() == choice, t(name));
        if !about.is_empty() {
            ui.label(RichText::new(t(about)).small().color(muted()));
        }
        if one.clicked() && strategy.chosen.as_deref() != choice && !d.managing.sending {
            asked = Some(choice);
        }
    }
    if let Some(choice) = asked {
        d.choose_strategy(app, choice);
    }
    // Chosen, and not what runs.
    if strategy.chosen.is_some()
        && strategy.running.is_some()
        && strategy.chosen != strategy.running
    {
        ui.label(RichText::new(t("It counts from its next deployment.")).color(amber()));
    }
}

/// On this server, or on the nodes too: said once there are some, or once it
/// was chosen.
fn where_it_runs(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(at) = d.settings.on_nodes.clone() else {
        return;
    };
    if at.online == 0 && at.chosen.is_none() && at.running != Some(true) {
        return;
    }
    ui.add_space(12.0);
    ui.label(RichText::new(t("Where it runs")).strong());
    let now = match at.running {
        _ if at.mode.as_deref() == Some("container") => {
            t("In a container: those stay on this server.")
        }
        Some(true) => t("On the nodes, and on this server when none can take it."),
        Some(false) => t("On this server."),
        None => t("Nothing runs yet."),
    };
    ui.label(RichText::new(now).color(muted()));
    let mut asked = None;
    for (choice, text) in [
        (Some(true), n("On the nodes too")),
        (Some(false), n("On this server only")),
        (None, n("As its hostrix.toml says")),
    ] {
        let one = ui.radio(at.chosen == choice, t(text));
        if one.clicked() && at.chosen != choice && !d.managing.sending {
            asked = Some(choice);
        }
    }
    if let Some(nodes) = asked {
        d.choose_nodes(app, nodes);
    }
    // Chosen, and not what runs.
    if at.chosen.is_some() && at.running.is_some() && at.chosen != at.running {
        ui.label(RichText::new(t("It counts from its next deployment.")).color(amber()));
    }
}

/// The database a service asks for: made here, then followed.
fn need_database(d: &mut Dashboard, ui: &mut egui::Ui, app: &str, need: &Need) {
    let Some(own) = &need.database else { return };
    match &own.name {
        Some(name) if own.ready => {
            ui.label(fill(t("Its database {} is ready."), &[name]));
        }
        Some(name) => {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(fill(
                    t("Its database {} is being made: a minute or two."),
                    &[name],
                ));
            });
        }
        None if need
            .decision
            .as_ref()
            .is_some_and(|d| d.choice == "refused") => {}
        None if own.off => {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("This server runs no databases yet."));
                if ui.button(t("Run databases here")).clicked() {
                    d.open(crate::Screen::Databases);
                }
            });
        }
        None => {
            let engine = own.title();
            let ready = !d.managing.sending;
            ui.horizontal_wrapped(|ui| {
                if own.organizations.is_empty() {
                    let make = egui::Button::new(fill(t("Make its {} database"), &[engine]));
                    if ui.add_enabled(ready, make).clicked() {
                        d.make_database(app, &need.key, None);
                    }
                }
                for organization in &own.organizations {
                    let text = t("Make its {} database, in the organisation {}");
                    let make = egui::Button::new(fill(text, &[engine, organization]));
                    if ui.add_enabled(ready, make).clicked() {
                        d.make_database(app, &need.key, Some(organization));
                    }
                }
            });
        }
    }
}

fn needs(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    ui.label(RichText::new(t("What it asks for")).strong());
    if loading(ui, &d.settings.needs) {
        return;
    }
    let Load::Loaded(needs) = d.settings.needs.clone() else {
        return;
    };
    if needs.items.is_empty() {
        ui.label(RichText::new(t("Nothing.")).color(muted()));
    }
    let own = needs.items.iter();
    let own = own.filter(|need| need.own && need.decision.is_none());
    let count = own.count();
    if count > 0 {
        ui.label(t(
            "Some are keys that only the application uses: no one gives them to you.",
        ));
        let make = fill(t("Make its keys ({})"), &[&count.to_string()]);
        let make = egui::Button::new(make);
        if ui.add_enabled(!d.managing.sending, make).clicked() {
            d.make_keys(app);
        }
    }
    for need in &needs.items {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(need.title()).strong());
            match &need.decision {
                Some(decision) => {
                    ui.label(RichText::new(tw(&decision.choice)).color(accent()));
                }
                None if need.required => {
                    ui.label(RichText::new(t("it fails without it")).color(red()));
                }
                // It is found where it usually is.
                None if need.area == "folder" => {}
                None => {
                    ui.label(RichText::new(t("to decide")).color(amber()));
                }
            }
        });
        ui.label(RichText::new(&need.reason).small().color(muted()));
        need_database(d, ui, app, need);
        let made = needs.items.iter().any(|other| {
            let own = other.database.as_ref();
            own.is_some_and(|own| !own.off) && need.key == format!("env.{}", other.value)
        });
        need_choices(d, ui, app, need, made);
    }
    let made = needs.items.iter().filter_map(|need| need.database.as_ref());
    if made.clone().any(|own| own.name.is_some() && !own.ready) {
        let now = ui.input(|i| i.time);
        if now - d.settings.asked_at > AGAIN {
            d.settings.asked_at = now;
            // It may be deployed as soon as it is ready.
            d.settings.decided = true;
            d.ask_needs(app);
        }
        let after = std::time::Duration::from_millis(500);
        ui.ctx().request_repaint_after(after);
        return;
    }
    if d.settings.decided {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("Saved: used from the next deployment."));
            if ui.button(t("Deploy")).clicked() {
                // Where it is asked, and followed.
                d.settings.decided = false;
                d.open_tab(crate::AppTab::Overview);
                d.about_to(crate::deploy::Act::Deploy);
            }
        });
    }
    ui.add_space(8.0);
}

/// What can be decided of `need`: as it is, otherwise, not at all, or again.
/// `given`: its database gives it, once it is made.
fn need_choices(d: &mut Dashboard, ui: &mut egui::Ui, app: &str, need: &Need, given: bool) {
    let ready = !d.managing.sending;
    if let Some(decision) = &need.decision {
        ui.horizontal_wrapped(|ui| {
            let value = decision.value.as_deref().unwrap_or(&need.value);
            if decision.choice != "refused" && !value.is_empty() {
                ui.label(RichText::new(value).monospace());
            }
            let again = egui::Button::new(t("Decide again"));
            if ui.add_enabled(ready, again).clicked() {
                d.decide_need(app, &need.key, None);
            }
        });
        return;
    }
    let mut typed = d.settings.typed.take_if(|(key, _)| *key == need.key);
    if let Some((_, value)) = &mut typed {
        let width = ui.available_width().min(420.0);
        ui.add(crate::ui::field(value).desired_width(width));
        let (mut save, mut cancel) = (false, false);
        ui.horizontal_wrapped(|ui| {
            let full = ready && !value.trim().is_empty();
            save = ui.add_enabled(full, egui::Button::new(t("Save"))).clicked();
            cancel = ui.button(t("Cancel")).clicked();
        });
        if save {
            let body = serde_json::json!({ "choice": "modified", "value": value.trim() });
            d.decide_need(app, &need.key, Some(body));
        }
        // Until it is saved: a value may be refused.
        if !cancel {
            d.settings.typed = typed;
        }
        return;
    }
    if need.area == "folder" {
        ui.horizontal_wrapped(|ui| {
            for folder in &need.choices {
                let usual = *folder == need.value;
                let button = egui::Button::new(RichText::new(folder).monospace()).selected(usual);
                if ui.add_enabled(ready, button).clicked() {
                    let body = serde_json::json!({ "choice": "modified", "value": folder });
                    d.decide_need(app, &need.key, Some(body));
                }
            }
            let another = egui::Button::new(t("Change"));
            if ui.add_enabled(ready, another).clicked() {
                d.settings.typed = Some((need.key.clone(), need.value.clone()));
            }
        });
        return;
    }
    let secret = need.area == "secret";
    if secret {
        let text = t("Set its value in the secrets, then accept it.");
        let made = t("Its database, made just below, gives it.");
        let text = if given { made } else { text };
        ui.label(RichText::new(text).small());
    }
    ui.horizontal_wrapped(|ui| {
        if !need.value.is_empty() {
            ui.label(RichText::new(&need.value).monospace());
        }
        let button = |ui: &mut egui::Ui, text| ui.add_enabled(ready, egui::Button::new(text));
        if (secret || !need.value.is_empty()) && button(ui, t("Accept")).clicked() {
            let body = serde_json::json!({ "choice": "accepted" });
            d.decide_need(app, &need.key, Some(body));
        }
        if !secret && button(ui, t("Change")).clicked() {
            d.settings.typed = Some((need.key.clone(), need.value.clone()));
        }
        if button(ui, t("Refuse")).clicked() {
            let body = serde_json::json!({ "choice": "refused" });
            d.decide_need(app, &need.key, Some(body));
        }
    });
}

fn autoscale(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    ui.label(RichText::new(t("Instances added by themselves")).strong());
    if loading(ui, &d.settings.autoscale) {
        return;
    }
    let Load::Loaded(now) = d.settings.autoscale.clone() else {
        return;
    };
    let mut next = d.settings.changed.clone().unwrap_or_else(|| now.clone());
    ui.checkbox(&mut next.enabled, t("Add and remove them as needed"));
    if next.enabled {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("One more above"));
            ui.add(
                egui::DragValue::new(&mut next.cpu_high_percent)
                    .range(10..=100)
                    .suffix(" %"),
            );
            ui.label(t("one less below"));
            let most = next.cpu_high_percent.saturating_sub(1);
            ui.add(
                egui::DragValue::new(&mut next.cpu_low_percent)
                    .range(0..=most)
                    .suffix(" %"),
            );
        });
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Instances, from"));
        let most = next.bounds.max_instances;
        ui.add(egui::DragValue::new(&mut next.bounds.min_instances).range(1..=most));
        ui.label(t("to"));
        let least = next.bounds.min_instances;
        ui.add(egui::DragValue::new(&mut next.bounds.max_instances).range(least..=64));
    });
    let changed = next != now;
    if changed {
        ui.horizontal_wrapped(|ui| {
            let ready = !d.managing.sending;
            if ui
                .add_enabled(ready, egui::Button::new(t("Save")))
                .clicked()
            {
                d.keep_autoscale(app, &now, &next);
            }
        });
    }
    d.settings.changed = changed.then_some(next);
    ui.add_space(8.0);
}

fn previews(d: &Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(previews) = &d.settings.previews else {
        return;
    };
    if previews.is_empty() {
        return;
    }
    ui.label(RichText::new(t("Previews")).strong());
    for preview in previews {
        ui.horizontal_wrapped(|ui| {
            let name = format!("#{} {}", preview.number, preview.head_branch);
            match &preview.url {
                Some(url) if url.starts_with("https://") || url.starts_with("http://") => {
                    ui.hyperlink_to(name, url);
                }
                _ => {
                    ui.label(name);
                }
            }
            ui.label(RichText::new(tw(&preview.health)).color(level_color(&preview.health)));
            let until = fill(t("Until {}"), &[&day_time(&preview.expires_at)]);
            ui.label(RichText::new(until).small().color(muted()));
        });
    }
    ui.add_space(8.0);
}

#[allow(clippy::cast_precision_loss)]
fn mib(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_048_576.0)
}

fn volumes(d: &mut Dashboard, ui: &mut egui::Ui, app: &str) {
    let Load::Loaded(kept) = d.settings.volumes.clone() else {
        return;
    };
    ui.label(RichText::new(t("Volumes")).strong());
    let quota = &kept.quota;
    let text = fill(
        t("{} MiB of {} MiB"),
        &[&mib(quota.used), &mib(quota.quota)],
    );
    let color = match quota.level.as_str() {
        "over" => red(),
        "near" => amber(),
        _ => muted(),
    };
    ui.label(RichText::new(text).color(color));
    for volume in &kept.volumes {
        let size = fill(t("{} MiB"), &[&mib(volume.bytes)]);
        ui.label(format!("{} · {size}", volume.name));
        let take = egui::Button::new(t("Download"));
        if volume.bytes > 0 && ui.add(take).clicked() {
            d.take_volume(app, &volume.name);
        }
        if volume.path.is_none() {
            crate::gone::unused(d, ui, app, volume);
        }
    }
}
