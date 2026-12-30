//! What is installed in one click: the catalogue, a service read before it
//! is installed, those installed, their versions, their end.

use std::collections::BTreeMap;

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{Lang, fill, spoken, t, tw};
use crate::machines::Organization;
use crate::model::{bytes, day_time};
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, model, parse, problem};

/// Between two looks at what is on its way, in seconds.
const AGAIN: f64 = 3.0;

/// A few words, in each language.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Words {
    /// In English.
    pub en: String,
    /// In French.
    pub fr: String,
    /// In Spanish.
    pub es: String,
}

impl Words {
    fn said(&self) -> &str {
        match spoken() {
            Lang::En => &self.en,
            Lang::Fr => &self.fr,
            Lang::Es => &self.es,
        }
    }
}

/// A setting of a service.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Setting {
    /// The variable.
    pub name: String,
    /// What it is.
    pub about: Words,
    /// What it is when nobody says.
    pub default: Option<String>,
    /// What HOSTRIX fills it with.
    pub fill: Option<String>,
    /// HOSTRIX makes it.
    pub generate: Option<u8>,
    /// Whether it is a secret.
    #[serde(default)]
    pub secret: bool,
}

/// A service there is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Service {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// Its name, for people.
    pub title: String,
    /// What it does.
    pub about: Words,
    /// The site of its authors.
    pub site: String,
    /// Its licence.
    pub licence: String,
    /// What may be set.
    pub settings: Vec<Setting>,
    /// What to do first.
    pub first: Words,
    /// Who signed it; none: it comes with HOSTRIX.
    pub publisher: Option<String>,
}

/// Several things installed at once.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Infrastructure {
    /// Its name.
    pub name: String,
    /// Its name, for people.
    pub title: Words,
    /// What it is made of.
    pub about: Words,
}

/// `GET /v1/catalog`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Catalog {
    /// The services.
    pub services: Vec<Service>,
    /// The infrastructures.
    pub infrastructures: Vec<Infrastructure>,
    /// The publishers that could not be read, and why.
    pub troubles: BTreeMap<String, String>,
}

/// Something to know of a service.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Point {
    /// What the others are.
    pub kind: String,
    /// The image it starts from.
    pub image: Option<String>,
    /// What is run to make it.
    pub command: Option<String>,
    /// A volume.
    pub volume: Option<String>,
    /// A database.
    pub engine: Option<String>,
    /// Its memory.
    pub mib: Option<u64>,
}

/// What a service would do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Report {
    /// Why it is not installed.
    pub refused: Vec<String>,
    /// What to know of it.
    pub points: Vec<Point>,
}

/// `GET /v1/catalog/:service`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Edition {
    /// What it is.
    #[serde(flatten)]
    pub service: Service,
    /// What to give back to install this.
    pub digest: String,
    /// What it would do.
    pub report: Report,
}

/// What something may go back to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Before {
    /// The version.
    pub version: String,
    /// When its data was copied.
    pub at: String,
}

/// Something installed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Installation {
    /// Its name.
    pub name: String,
    /// The service it is.
    pub service: Option<String>,
    /// What it is, for people.
    pub title: String,
    /// Its version.
    pub version: String,
    /// A later version there is.
    pub newer: Option<String>,
    /// Where it is.
    pub state: String,
    /// Why the last thing asked was not done.
    pub error: Option<String>,
    /// What it may go back to.
    pub before: Option<Before>,
    /// Where it answers.
    pub url: Option<String>,
}

impl Installation {
    fn settled(&self) -> bool {
        matches!(self.state.as_str(), "running" | "failed")
    }
}

/// A volume that goes away.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Volume {
    /// Its name.
    pub name: String,
    /// What it holds.
    pub bytes: u64,
}

/// A database that goes away.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Database {
    /// Its name.
    pub name: String,
}

/// What goes away with something installed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Removal {
    /// Its addresses.
    pub domains: Vec<String>,
    /// Its volumes.
    pub volumes: Vec<Volume>,
    /// Its databases.
    pub databases: Vec<Database>,
    /// Those used elsewhere, that stay.
    pub shared: Vec<String>,
}

/// Something just installed, with what is said this once.
#[derive(Deserialize)]
struct Installed {
    name: String,
    #[serde(default)]
    told: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Whole {
    removal: Removal,
}

/// What a service is read for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// To install it.
    Install,
    /// To give it to the one of this name.
    Update(String),
}

/// What is typed on this page.
#[derive(Clone, Default)]
pub struct ServiceForm {
    /// The service being read, and why.
    pub reading: Option<(Purpose, Load<Edition>)>,
    /// The infrastructure to install.
    pub infrastructure: Option<Infrastructure>,
    /// The name it gets.
    pub name: String,
    /// The project it goes in.
    pub project: String,
    /// The settings typed.
    pub settings: BTreeMap<String, String>,
    /// The one going back, and whether its data does too.
    pub back: Option<(String, bool)>,
    /// The one going away, what goes with it, and whether its data stays.
    pub removing: Option<(String, Load<Removal>, bool)>,
    /// Whether an answer is awaited.
    pub sending: bool,
    asked_at: f64,
}

/// The page.
#[derive(Clone, Default)]
pub struct Services {
    /// The organisations.
    pub organizations: Load<Vec<Organization>>,
    /// The one shown.
    pub organization: String,
    /// Its projects.
    pub projects: Vec<Organization>,
    /// What there is.
    pub catalog: Load<Catalog>,
    /// What it has installed.
    pub all: Load<Vec<Installation>>,
    /// What was made to sign in with, said once: whose, what, its value.
    pub told: Vec<[String; 3]>,
    /// What is typed.
    pub form: ServiceForm,
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A setting may be a password.
        f.debug_struct("Services")
            .field("organization", &self.organization)
            .field("all", &self.all)
            .finish_non_exhaustive()
    }
}

impl Services {
    pub(crate) fn waiting(&self) -> bool {
        self.form.sending
            || matches!(self.organizations, Load::Loading)
            || matches!(self.catalog, Load::Loading)
            || matches!(self.all, Load::Loading)
            || matches!(&self.form.reading, Some((_, Load::Loading)))
            || matches!(&self.form.removing, Some((_, Load::Loading, _)))
    }
}

impl Dashboard {
    /// Asks for the catalogue and the organisations, then for what one has
    /// installed.
    pub(crate) fn ask_services(&mut self) {
        self.services.organizations = Load::Loading;
        let organizations = "/v1/organizations".to_owned();
        self.ask(Key::ServiceOrganizations, "GET", organizations, None);
        self.services.catalog = Load::Loading;
        self.ask(Key::Catalog, "GET", "/v1/catalog".into(), None);
    }

    fn of_installations(&self, what: &str) -> String {
        let organization = model::encode(&self.services.organization);
        format!("/v1/organizations/{organization}/installations{what}")
    }

    /// Shows what `organization` has installed.
    pub fn show_services(&mut self, organization: &str) {
        organization.clone_into(&mut self.services.organization);
        self.services.form = ServiceForm::default();
        self.services.told.clear();
        self.services.all = Load::Loading;
        self.services.projects.clear();
        let projects = format!("/v1/organizations/{}/projects", model::encode(organization));
        let key = Key::ServiceProjects(organization.to_owned());
        self.ask(key, "GET", projects, None);
        self.read_installations();
    }

    fn read_installations(&mut self) {
        let key = Key::Installations(self.services.organization.clone());
        self.ask(key, "GET", self.of_installations(""), None);
    }

    /// Reads the service `name`, before it is installed or given to one.
    pub fn read_service(&mut self, name: &str, why: Purpose) {
        self.said = None;
        let form = &mut self.services.form;
        form.infrastructure = None;
        form.settings.clear();
        name.clone_into(&mut form.name);
        form.reading = Some((why, Load::Loading));
        let path = format!("/v1/catalog/{}", model::encode(name));
        self.ask(Key::ServiceRead(name.to_owned()), "GET", path, None);
    }

    fn change_installation(&mut self, method: &'static str, what: &str, body: Option<String>) {
        if std::mem::replace(&mut self.services.form.sending, true) {
            return;
        }
        self.said = None;
        let path = self.of_installations(what);
        self.ask(Key::InstallationChanged, method, path, body);
    }

    /// Installs, or gives, what was read; or installs the infrastructure
    /// chosen.
    pub fn accept_service(&mut self) {
        let form = &self.services.form;
        let (name, project) = (form.name.trim(), &form.project);
        if let Some(what) = &form.infrastructure {
            let body = serde_json::json!({
                "infrastructure": what.name, "name": name, "project": project,
            });
            self.change_installation("POST", "", Some(body.to_string()));
            return;
        }
        let Some((why, Load::Loaded(read))) = &form.reading else {
            return;
        };
        match why {
            Purpose::Install => {
                let settings = form.settings.iter().filter(|(_, value)| !value.is_empty());
                let settings: BTreeMap<_, _> = settings.collect();
                let body = serde_json::json!({
                    "service": read.service.name, "version": read.service.version,
                    "digest": read.digest, "name": name, "project": project,
                    "settings": settings,
                });
                self.change_installation("POST", "", Some(body.to_string()));
            }
            Purpose::Update(of) => {
                let body = serde_json::json!({
                    "version": read.service.version, "digest": read.digest,
                });
                let what = format!("/{}/update", model::encode(of));
                self.change_installation("POST", &what, Some(body.to_string()));
            }
        }
    }

    /// Has the one chosen go back to the version it had.
    pub fn go_back_service(&mut self) {
        if let Some((name, data)) = &self.services.form.back {
            let body = serde_json::json!({ "data": data }).to_string();
            let what = format!("/{}/rollback", model::encode(name));
            self.change_installation("POST", &what, Some(body));
        }
    }

    /// Tries one that never ran again.
    pub fn retry_service(&mut self, name: &str) {
        let what = format!("/{}/retry", model::encode(name));
        self.change_installation("POST", &what, None);
    }

    /// Asks what goes away with one, before it does.
    pub fn leave_service(&mut self, name: &str) {
        self.services.form.removing = Some((name.to_owned(), Load::Loading, false));
        let path = self.of_installations(&format!("/{}", model::encode(name)));
        self.ask(Key::InstallationRead(name.to_owned()), "GET", path, None);
    }

    /// Takes the one chosen away.
    pub fn remove_service(&mut self) {
        if let Some((name, _, keep)) = &self.services.form.removing {
            let name = model::encode(name);
            let what = format!("/{name}?confirm={name}&keep_data={keep}");
            self.change_installation("DELETE", &what, None);
        }
    }

    /// The answers of this page.
    pub(crate) fn services_data(&mut self, key: &Key, answer: &Answer) {
        let services = &mut self.services;
        match key {
            Key::ServiceOrganizations => {
                services.organizations = parse(answer);
                let Load::Loaded(all) = &services.organizations else {
                    return;
                };
                let shown = all.iter().find(|o| o.name == services.organization);
                let shown = shown.or(all.first());
                if let Some(name) = shown.map(|o| o.name.clone()) {
                    self.show_services(&name);
                }
            }
            Key::ServiceProjects(of) if *of == services.organization => {
                if let Load::Loaded(all) = parse::<Vec<Organization>>(answer) {
                    if let Some(first) = all.first() {
                        services.form.project.clone_from(&first.name);
                    }
                    services.projects = all;
                }
            }
            Key::Catalog => services.catalog = parse(answer),
            Key::Installations(of) if *of == services.organization => {
                services.all = parse(answer);
            }
            Key::ServiceRead(_) => {
                if let Some((_, read)) = &mut services.form.reading {
                    *read = parse(answer);
                }
            }
            Key::InstallationRead(of) => {
                if let Some((name, goes, _)) = &mut services.form.removing
                    && name == of
                {
                    *goes = match parse::<Whole>(answer) {
                        Load::Loaded(whole) => Load::Loaded(whole.removal),
                        Load::Failed(why) => Load::Failed(why),
                        _ => Load::NotAsked,
                    };
                }
            }
            Key::InstallationChanged => {
                services.form.sending = false;
                match answer {
                    Ok(_) => {
                        // An installation answers a list; the rest, one.
                        if let Load::Loaded(made) = parse::<Vec<Installed>>(answer) {
                            services.told = made
                                .into_iter()
                                .flat_map(|one| {
                                    let name = one.name;
                                    let told = one.told.into_iter();
                                    told.map(move |(what, value)| [name.clone(), what, value])
                                })
                                .collect();
                        }
                        let project = std::mem::take(&mut services.form.project);
                        services.form = ServiceForm {
                            project,
                            ..ServiceForm::default()
                        };
                        self.read_installations();
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Services")) {
        d.open(Screen::Services);
        return;
    }
    said(d, ui);
    if loading(ui, &d.services.organizations) {
        return;
    }
    let Load::Loaded(organizations) = d.services.organizations.clone() else {
        return;
    };
    if organizations.is_empty() {
        let why = t("Services belong to an organisation. Make the first one.");
        crate::organizations::first(d, ui, why);
        return;
    }
    if organizations.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for one in &organizations {
                let shown = one.name == d.services.organization;
                if ui.selectable_label(shown, &one.name).clicked() && !shown {
                    d.show_services(&one.name);
                }
            }
        });
    }
    if d.services.form.reading.is_some() || d.services.form.infrastructure.is_some() {
        reading(d, ui);
        return;
    }
    if !d.services.told.is_empty() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for [name, what, value] in &mut d.services.told.clone() {
                ui.label(format!("{name}: {what}"));
                // Selected and copied, not changed.
                ui.add(
                    crate::ui::field(value)
                        .id_salt(("told", name.as_str()))
                        .desired_width(ui.available_width()),
                );
            }
            let once = t("Write it down: it is never shown again.");
            ui.label(RichText::new(once).color(amber()));
            if ui.button(t("Close")).clicked() {
                d.services.told.clear();
            }
        });
    }
    if loading(ui, &d.services.all) {
        return;
    }
    let Load::Loaded(all) = d.services.all.clone() else {
        return;
    };
    if all.is_empty() {
        ui.label(RichText::new(t("Nothing is installed yet.")).color(muted()));
    }
    for one in &all {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            installed(d, ui, one);
        });
    }
    if all.iter().any(|one| !one.settled()) {
        let now = ui.input(|i| i.time);
        if now - d.services.form.asked_at > AGAIN {
            d.services.form.asked_at = now;
            d.read_installations();
        }
        let after = std::time::Duration::from_millis(500);
        ui.ctx().request_repaint_after(after);
    }
    ui.add_space(12.0);
    catalog(d, ui);
}

fn installed(d: &mut Dashboard, ui: &mut egui::Ui, one: &Installation) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&one.name).strong());
        ui.label(format!("{} {}", one.title, one.version));
        let color = match one.state.as_str() {
            "running" => accent(),
            "failed" => red(),
            _ => amber(),
        };
        ui.label(RichText::new(tw(&one.state)).color(color));
    });
    if let Some(error) = &one.error {
        ui.label(RichText::new(error).color(red()));
    }
    if one.service.is_none() {
        let how = t("A project to replace by yours: give its application a repository.");
        ui.label(RichText::new(how).color(muted()));
    }
    let form = &d.services.form;
    let sending = form.sending;
    if form.removing.as_ref().is_some_and(|it| it.0 == one.name) {
        leaving(d, ui);
        return;
    }
    if form.back.as_ref().is_some_and(|it| it.0 == one.name) {
        going_back(d, ui, one);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(url) = &one.url {
            ui.hyperlink_to(t("Open"), url);
        }
        if ui.button(t("Its application")).clicked() {
            d.open(Screen::App(one.name.clone()));
        }
        if one.settled() {
            if let (Some(newer), Some(service)) = (&one.newer, &one.service)
                && ui.button(fill(t("Update to {}"), &[newer])).clicked()
            {
                d.read_service(service, Purpose::Update(one.name.clone()));
            }
            if one.before.is_some() && ui.button(t("Go back to…")).clicked() {
                d.services.form.back = Some((one.name.clone(), false));
            }
            let again = egui::Button::new(t("Try again"));
            if one.state == "failed" && ui.add_enabled(!sending, again).clicked() {
                d.retry_service(&one.name);
            }
        }
        if one.state != "removing" && ui.button(t("Remove")).clicked() {
            d.leave_service(&one.name);
        }
    });
}

fn going_back(d: &mut Dashboard, ui: &mut egui::Ui, one: &Installation) {
    let Some(before) = &one.before else {
        d.services.form.back = None;
        return;
    };
    ui.label(fill(t("To the version {}"), &[&before.version]));
    let sending = d.services.form.sending;
    if let Some((_, data)) = &mut d.services.form.back {
        let with = fill(t("With its data as on {}"), &[&day_time(&before.at)]);
        ui.checkbox(data, with);
        if *data {
            let lost = t("What was written since is lost.");
            ui.label(RichText::new(lost).color(red()));
        }
    }
    ui.horizontal_wrapped(|ui| {
        let button = egui::Button::new(t("Confirm"));
        if ui.add_enabled(!sending, button).clicked() {
            d.go_back_service();
        }
        if ui.button(t("Cancel")).clicked() {
            d.services.form.back = None;
        }
    });
}

fn leaving(d: &mut Dashboard, ui: &mut egui::Ui) {
    let sending = d.services.form.sending;
    let Some((_, goes, keep)) = &mut d.services.form.removing else {
        return;
    };
    if let Load::Loaded(goes) = &*goes {
        ui.label(t("These go away with it:"));
        for domain in &goes.domains {
            ui.label(domain);
        }
        if !*keep {
            for volume in &goes.volumes {
                let held = bytes(volume.bytes);
                ui.label(fill(t("the volume {}, {}"), &[&volume.name, &held]));
            }
            for database in &goes.databases {
                if !goes.shared.contains(&database.name) {
                    ui.label(fill(t("the database {}"), &[&database.name]));
                }
            }
        }
        ui.checkbox(keep, t("Leave its volumes and its databases"));
    } else {
        loading(ui, goes);
    }
    let ready = matches!(goes, Load::Loaded(_)) && !sending;
    ui.horizontal_wrapped(|ui| {
        let button = egui::Button::new(t("Confirm"));
        if ui.add_enabled(ready, button).clicked() {
            d.remove_service();
        }
        if ui.button(t("Cancel")).clicked() {
            d.services.form.removing = None;
        }
    });
}

fn by(service: &Service) -> String {
    let publisher = service.publisher.as_deref();
    fill(t("from {}"), &[publisher.unwrap_or("HOSTRIX")])
}

fn catalog(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("To install")).strong());
    if loading(ui, &d.services.catalog) {
        return;
    }
    let Load::Loaded(catalog) = d.services.catalog.clone() else {
        return;
    };
    for service in &catalog.services {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&service.title).strong());
                ui.label(RichText::new(&service.version).color(muted()));
                ui.label(RichText::new(by(service)).color(muted()));
            });
            ui.label(service.about.said());
            if ui.button(t("Install…")).clicked() {
                d.read_service(&service.name, Purpose::Install);
            }
        });
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("Several at once")).strong());
    for one in &catalog.infrastructures {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(one.title.said()).strong());
            ui.label(one.about.said());
            if ui.button(t("Install…")).clicked() {
                d.said = None;
                d.services.form.name.clone_from(&one.name);
                d.services.form.infrastructure = Some(one.clone());
            }
        });
    }
    for (publisher, why) in &catalog.troubles {
        let text = fill(t("{} could not be read: {}"), &[publisher, why]);
        ui.label(RichText::new(text).color(amber()));
    }
}

fn point(point: &Point) -> String {
    let said = |text: &Option<String>| text.clone().unwrap_or_default();
    match point.kind.as_str() {
        "image" => fill(t("Starts from {}"), &[&said(&point.image)]),
        "runs" => fill(t("Runs, to be made: {}"), &[&said(&point.command)]),
        "keeps" => fill(
            t("Keeps its data in the volume {}"),
            &[&said(&point.volume)],
        ),
        "database" => fill(t("Has a database of its own: {}"), &[&said(&point.engine)]),
        "memory" => {
            let mib = point.mib.unwrap_or_default().to_string();
            fill(t("Has {} MiB of memory"), &[&mib])
        }
        _ => t("Is called by HOSTRIX by itself").into(),
    }
}

/// What is about to be installed: what it is, what it does, what to say.
fn reading(d: &mut Dashboard, ui: &mut egui::Ui) {
    let mut ready = !d.services.form.sending;
    let mut install = true;
    if let Some(what) = &d.services.form.infrastructure {
        ui.label(RichText::new(what.title.said()).strong());
        ui.label(what.about.said());
        let each = t("The name of each part begins with this one.");
        ui.label(RichText::new(each).color(muted()));
    } else if let Some((why, read)) = d.services.form.reading.clone() {
        install = why == Purpose::Install;
        if loading(ui, &read) {
            ready = false;
        }
        if let Load::Loaded(read) = &read {
            let service = &read.service;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&service.title).strong());
                ui.label(&service.version);
                ui.label(RichText::new(by(service)).color(muted()));
                ui.label(RichText::new(&service.licence).color(muted()));
                ui.hyperlink_to(t("Its site"), &service.site);
            });
            ui.label(service.about.said());
            for known in &read.report.points {
                ui.label(RichText::new(point(known)).color(muted()));
            }
            for why in &read.report.refused {
                ready = false;
                ui.label(RichText::new(why).color(red()));
            }
            ui.label(fill(t("First: {}"), &[service.first.said()]));
            if install {
                settings(d, ui, &service.settings);
            } else {
                let copied = t(
                    "Its data is copied first. If the new version does not start, the one before stays.",
                );
                ui.label(RichText::new(copied).color(amber()));
            }
        }
    }
    let form = &mut d.services.form;
    if install {
        ui.label(t("Name, in lowercase letters"));
        let width = ui.available_width();
        ui.add(crate::ui::field(&mut form.name).desired_width(width));
        if d.services.projects.is_empty() {
            let none = t("This organisation has no project yet: make one first.");
            ui.label(RichText::new(none).color(amber()));
            ready = false;
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("Project"));
                for project in &d.services.projects {
                    let name = &project.name;
                    if ui.selectable_label(form.project == *name, name).clicked() {
                        form.project.clone_from(name);
                    }
                }
            });
        }
    }
    ui.horizontal_wrapped(|ui| {
        let text = if install { t("Install") } else { t("Update") };
        if ui.add_enabled(ready, egui::Button::new(text)).clicked() {
            d.accept_service();
        }
        if ui.button(t("Cancel")).clicked() {
            d.services.form.reading = None;
            d.services.form.infrastructure = None;
        }
    });
}

fn settings(d: &mut Dashboard, ui: &mut egui::Ui, all: &[Setting]) {
    for setting in all {
        ui.label(format!("{}: {}", setting.name, setting.about.said()));
        let own = match (&setting.default, &setting.fill, setting.generate) {
            (Some(default), _, _) => default.clone(),
            (_, Some(_), _) => t("its address").into(),
            (_, _, Some(_)) => t("made by HOSTRIX").into(),
            _ => t("to be said").into(),
        };
        let typed = d.services.form.settings.entry(setting.name.clone());
        let hidden = setting.secret || setting.generate.is_some();
        ui.add(
            crate::ui::field(typed.or_default())
                .id_salt(("setting", &setting.name))
                .password(hidden)
                .hint_text(own)
                .desired_width(ui.available_width()),
        );
    }
}
