//! The databases of an organisation: made, given to the applications, their
//! address, what they take, removed.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::machines::{Organization, gib, mib};
use crate::model::{bytes, day_time};
use crate::ui::{accent, amber, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Failure, Key, Load, Screen, model, parse, problem};
use crate::{copies, supply};

/// Between two looks at what is on its way, in seconds.
const AGAIN: f64 = 3.0;

/// An engine there is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Engine {
    /// `postgresql`.
    pub engine: String,
    /// `PostgreSQL`.
    pub title: String,
    /// Its versions, the one advised first.
    pub series: Vec<Series>,
    /// The secret an application reads its address in.
    pub secret: String,
}

/// Versions of an engine.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Series {
    /// `18`.
    pub name: String,
}

/// What a database is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Size {
    /// Thousandths of a processor.
    pub cpu_millis: u64,
    /// Its memory.
    pub memory_mib: u64,
    /// The disk it takes at most.
    pub disk_mib: u64,
}

/// An application that has it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Given {
    /// Its identifier.
    pub app: String,
    /// Its name; none once deleted.
    pub name: Option<String>,
    /// The secret it reads the address in.
    pub secret: String,
}

/// A database.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Database {
    /// Its name.
    pub name: String,
    /// What keeps the data.
    pub engine: String,
    /// Its version.
    pub engine_version: String,
    /// `active`, `pending`…
    pub state: String,
    /// What it is given.
    pub capacity: Size,
    /// `on` or `off`.
    pub power: String,
    /// Whether it answers.
    pub ready: bool,
    /// What is wrong, or awaited.
    pub note: Option<String>,
    /// The applications that have it.
    pub apps: Vec<Given>,
    /// Why its last backup was not made.
    #[serde(default)]
    pub unsaved: Option<String>,
    /// The last time it was put back, or was to be.
    #[serde(default)]
    pub restored: Option<Restored>,
    /// Where the one is whose data is arriving.
    #[serde(default)]
    pub importing: Option<String>,
    /// The last time it took what another one holds, or was to.
    #[serde(default)]
    pub imported: Option<Imported>,
    /// The later versions there are, the nearest first.
    #[serde(default)]
    pub newer: Vec<String>,
    /// The last time it went to another version, or was to.
    #[serde(default)]
    pub updated: Option<Updated>,
    /// All it held, in one file to be taken away.
    #[serde(default)]
    pub exported: Option<Exported>,
    /// On how many other servers a copy is to follow it.
    #[serde(default)]
    pub standbys: u32,
    /// The copies that follow it.
    #[serde(default)]
    pub following: Vec<Following>,
    /// The last time one took its place, or was to.
    #[serde(default)]
    pub switched: Option<Switched>,
}

/// All it held, in one file to be taken away.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Exported {
    /// When it was asked.
    pub at: String,
    /// Its size, once it is there.
    pub bytes: Option<u64>,
    /// Why it is not.
    pub error: Option<String>,
}

/// The address of a file.
#[derive(Deserialize)]
struct Download {
    path: String,
    url: Option<String>,
}

/// A copy of a database that follows it on another server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Following {
    /// The server.
    pub server: String,
    /// Whether it could take its place.
    pub whole: bool,
    /// How far behind it is; none: it does not follow for now.
    pub behind_secs: Option<u64>,
}

/// How a copy taking the place of a database went.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Switched {
    /// The server it was on.
    pub from: String,
    /// The one it is on since; none: it stayed.
    pub to: Option<String>,
    /// Whether it was asked; else it was lost.
    pub asked: bool,
    /// Why it stayed.
    pub error: Option<String>,
}

/// How a database going to another version went.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Updated {
    /// The version it was to have.
    pub to: String,
    /// Why it was not.
    pub error: Option<String>,
}

/// How a database being put back went.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Restored {
    /// When.
    pub at: String,
    /// Why it was not.
    pub error: Option<String>,
}

/// How a database taking what another one holds went.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Imported {
    /// Where the other one is.
    pub from: String,
    /// How many tables arrived.
    pub tables: u64,
    /// The extensions this one does not know.
    pub left_out: Vec<String>,
    /// Why nothing arrived.
    pub error: Option<String>,
}

/// What a database can be put back from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Backups {
    /// When it can go back to.
    pub spans: Vec<Span>,
    /// What it takes on the disk.
    pub bytes: u64,
}

/// Any second of it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Span {
    /// From when.
    pub from: String,
    /// Until when; none: now.
    pub to: Option<String>,
}

/// What the server reads of a date typed `2026-12-24 03:15`, or longer.
fn instant(typed: &str) -> Option<String> {
    let typed = typed.trim().trim_end_matches('Z').replace('T', " ");
    let (day, time) = typed.split_once(' ')?;
    let digits = |text: &str, sizes: &[usize], between: char| {
        let parts: Vec<&str> = text.split(between).collect();
        let fits = |(part, size): (&&str, &usize)| {
            part.len() == *size && part.bytes().all(|b| b.is_ascii_digit())
        };
        parts.len() == sizes.len() && parts.iter().zip(sizes).all(fits)
    };
    let seconds = digits(time, &[2, 2, 2], ':');
    let fine = digits(day, &[4, 2, 2], '-') && (seconds || digits(time, &[2, 2], ':'));
    let end = if seconds { "" } else { ":00" };
    fine.then(|| format!("{day}T{time}{end}Z"))
}

impl Database {
    /// Whether what it holds is being written in a file.
    fn exporting(&self) -> bool {
        let one = self.exported.as_ref();
        one.is_some_and(|it| it.bytes.is_none() && it.error.is_none())
    }

    /// Whether nothing is on its way.
    fn settled(&self) -> bool {
        if self.exporting() {
            return false;
        }
        match self.state.as_str() {
            "active" => self.ready == (self.power == "on") && self.importing.is_none(),
            state => state == "failed",
        }
    }
}

/// What one takes now.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Used {
    /// Of one processor.
    pub cpu_percent: f64,
    /// Its memory.
    pub memory_bytes: u64,
    /// Its data.
    pub disk_bytes: u64,
    /// The programs connected.
    pub connections: Option<u64>,
}

#[derive(Deserialize)]
struct Usage {
    now: Used,
}

#[derive(Deserialize)]
struct Address {
    address: String,
}

/// What is typed on the page.
#[derive(Debug, Clone)]
pub struct DatabaseForm {
    /// The name of a new one.
    pub name: String,
    /// Its engine, among those there are.
    pub engine: usize,
    /// Its version, among those of the engine.
    pub series: usize,
    /// Its memory, in GiB.
    pub memory: String,
    /// The most of disk, in GiB.
    pub disk: String,
    /// The one about to be removed.
    pub removing: Option<String>,
    /// The one about to go to another version, and which.
    pub updating: Option<(String, String)>,
    /// The one about to go to another server, and which.
    pub switching: Option<(String, String)>,
    /// The one about to be put back, and the date typed.
    pub restoring: Option<(String, String)>,
    /// The one about to take what another holds, and the address typed.
    pub importing: Option<(String, String)>,
    /// The one about to be copied, and the name typed for the copy.
    pub copying: Option<(String, String)>,
    /// The one being given, and the application typed.
    pub giving: Option<(String, String)>,
    /// The only environment that is to have it; none typed: all of them.
    pub environment: String,
    /// Something was sent, and is not answered.
    pub sending: bool,
    /// When it was last read again.
    pub asked_at: f64,
}

impl Default for DatabaseForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            engine: 0,
            series: 0,
            memory: "0.75".into(),
            disk: "5".into(),
            removing: None,
            updating: None,
            switching: None,
            restoring: None,
            importing: None,
            copying: None,
            giving: None,
            environment: String::new(),
            sending: false,
            asked_at: 0.0,
        }
    }
}

/// What the page shows.
#[derive(Clone, Default)]
pub struct Databases {
    /// The organisations.
    pub organizations: Load<Vec<Organization>>,
    /// The one shown.
    pub organization: String,
    /// Its databases.
    pub all: Load<Vec<Database>>,
    /// Whether this server runs none.
    pub off: bool,
    /// What there is to make one from.
    pub engines: Vec<Engine>,
    /// What one takes.
    pub used: Option<(String, Load<Used>)>,
    /// What one can be put back from.
    pub backups: Option<(String, Load<Backups>)>,
    /// The address of one, until it is closed.
    pub address: Option<(String, String)>,
    /// What is typed.
    pub form: DatabaseForm,
}

impl std::fmt::Debug for Databases {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Databases")
            .field("organization", &self.organization)
            .field("all", &self.all)
            .finish_non_exhaustive()
    }
}

impl Databases {
    pub(crate) fn waiting(&self) -> bool {
        self.form.sending
            || matches!(self.organizations, Load::Loading)
            || matches!(self.all, Load::Loading)
            || matches!(&self.used, Some((_, Load::Loading)))
            || matches!(&self.backups, Some((_, Load::Loading)))
    }
}

impl Dashboard {
    /// Asks for the organisations, then for the databases of one.
    pub(crate) fn ask_databases(&mut self) {
        self.databases.off = false;
        self.databases.address = None;
        self.databases.organizations = Load::Loading;
        let organizations = "/v1/organizations".to_owned();
        self.ask(Key::DatabaseOrganizations, "GET", organizations, None);
        let engines = "/v1/database-engines".to_owned();
        self.ask(Key::DatabaseEngines, "GET", engines, None);
    }

    fn of_databases(&self, what: &str) -> String {
        let organization = model::encode(&self.databases.organization);
        format!("/v1/organizations/{organization}/databases{what}")
    }

    /// Shows the databases of `organization`.
    pub fn show_databases(&mut self, organization: &str) {
        organization.clone_into(&mut self.databases.organization);
        self.databases.all = Load::Loading;
        self.databases.used = None;
        self.databases.address = None;
        self.databases.backups = None;
        self.read_databases();
        self.ask_copies(organization);
    }

    fn read_databases(&mut self) {
        let key = Key::Databases(self.databases.organization.clone());
        self.ask(key, "GET", self.of_databases(""), None);
    }

    fn change_database(&mut self, method: &'static str, what: &str, body: Option<String>) {
        if std::mem::replace(&mut self.databases.form.sending, true) {
            return;
        }
        self.said = None;
        let path = self.of_databases(what);
        self.ask(Key::DatabaseChanged, method, path, body);
    }

    /// Makes the database typed.
    pub fn create_database(&mut self) {
        let form = &self.databases.form;
        let (Some(memory), Some(disk)) = (mib(&form.memory), mib(&form.disk)) else {
            return;
        };
        let Some(engine) = self.databases.engines.get(form.engine) else {
            return;
        };
        let series = engine.series.get(form.series).map(|series| &series.name);
        let body = serde_json::json!({
            "name": form.name.trim(), "engine": engine.engine, "engine_version": series,
            "size": { "cpu_millis": 1000, "memory_mib": memory, "disk_mib": disk },
        });
        self.change_database("POST", "", Some(body.to_string()));
    }

    /// Asks one to `start`, `stop`, `restart`, `retry`, or to have another
    /// `password`.
    pub fn ask_of_database(&mut self, name: &str, what: &str) {
        self.databases.address = None;
        let what = format!("/{}/{what}", model::encode(name));
        self.change_database("POST", &what, None);
    }

    /// Gives the one chosen to the application typed.
    pub fn give_database(&mut self) {
        if let Some((name, app)) = &self.databases.form.giving {
            let app = model::encode(app.trim());
            let what = format!("/{}/apps/{app}", model::encode(name));
            let of = self.databases.form.environment.trim();
            let body = match of.is_empty() {
                true => serde_json::json!({}),
                false => serde_json::json!({ "environment": of }),
            };
            self.change_database("PUT", &what, Some(body.to_string()));
        }
    }

    /// Takes one back from an application.
    pub fn take_database_back(&mut self, name: &str, app: &str) {
        let what = format!("/{}/apps/{}", model::encode(name), model::encode(app));
        self.change_database("DELETE", &what, None);
    }

    /// Removes the one chosen.
    pub fn remove_database(&mut self) {
        if let Some(name) = &self.databases.form.removing {
            let what = format!("/{}", model::encode(name));
            self.change_database("DELETE", &what, None);
        }
    }

    /// Asks what one takes.
    pub fn measure_database(&mut self, name: &str) {
        self.databases.used = Some((name.to_owned(), Load::Loading));
        let path = self.of_databases(&format!("/{}/usage", model::encode(name)));
        self.ask(Key::DatabaseUsage(name.to_owned()), "GET", path, None);
    }

    /// Gives the one chosen its later version.
    pub fn update_database(&mut self) {
        if let Some((name, to)) = &self.databases.form.updating {
            let body = serde_json::json!({ "engine_version": to }).to_string();
            let what = format!("/{}/update", model::encode(name));
            self.change_database("POST", &what, Some(body));
        }
    }

    /// Has a copy of one follow it on `count` other servers.
    pub fn follow_database(&mut self, name: &str, count: u32) {
        let body = serde_json::json!({ "count": count }).to_string();
        let what = format!("/{}/standbys", model::encode(name));
        self.change_database("PUT", &what, Some(body));
    }

    /// Has the copy chosen take the place of its database.
    pub fn switch_database(&mut self) {
        if let Some((name, to)) = &self.databases.form.switching {
            let body = serde_json::json!({ "to": to }).to_string();
            let what = format!("/{}/switch", model::encode(name));
            self.change_database("POST", &what, Some(body));
        }
    }

    /// Asks when one can go back to, to choose.
    pub fn choose_database_backup(&mut self, name: &str) {
        self.databases.address = None;
        self.databases.form.restoring = Some((name.to_owned(), String::new()));
        self.databases.backups = Some((name.to_owned(), Load::Loading));
        let path = self.of_databases(&format!("/{}/backups", model::encode(name)));
        self.ask(Key::DatabaseBackups(name.to_owned()), "GET", path, None);
    }

    /// Puts the one chosen back as it was at the date typed.
    pub fn restore_database(&mut self) {
        let Some((name, typed)) = &self.databases.form.restoring else {
            return;
        };
        let at = instant(typed);
        if at.is_none() && !typed.trim().is_empty() {
            return;
        }
        let body = serde_json::json!({ "at": at, "confirm": name }).to_string();
        let what = format!("/{}/restore", model::encode(name));
        self.change_database("POST", &what, Some(body));
    }

    /// Asks for the file of all that a volume of `app` holds.
    pub fn take_volume(&mut self, app: &str, name: &str) {
        self.said = None;
        let path = format!("/v1/apps/{app}/volumes/{}/link", model::encode(name));
        self.ask(Key::FileToTake, "POST", path, None);
    }

    /// Asks for the file of what one holds.
    pub fn take_database_file(&mut self, name: &str) {
        self.said = None;
        let path = self.of_databases(&format!("/{}/export/link", model::encode(name)));
        self.ask(Key::FileToTake, "POST", path, None);
    }

    /// Has the one chosen take what the database at the address typed holds.
    pub fn import_database(&mut self) {
        let Some((name, from)) = &self.databases.form.importing else {
            return;
        };
        let body = serde_json::json!({ "from": from.trim() }).to_string();
        let what = format!("/{}/import", model::encode(name));
        self.change_database("POST", &what, Some(body));
    }

    /// Makes the copy whose name was typed.
    pub fn copy_database(&mut self) {
        let Some((name, copy)) = &self.databases.form.copying else {
            return;
        };
        let body = serde_json::json!({ "name": copy.trim() }).to_string();
        let what = format!("/{}/copy", model::encode(name));
        self.change_database("POST", &what, Some(body));
    }

    /// Asks for the address of one.
    pub fn show_database_address(&mut self, name: &str) {
        if std::mem::replace(&mut self.databases.form.sending, true) {
            return;
        }
        self.said = None;
        let path = self.of_databases(&format!("/{}/address", model::encode(name)));
        self.ask(Key::DatabaseAddress(name.to_owned()), "POST", path, None);
    }

    /// The answers of this page.
    pub(crate) fn databases_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::DatabaseOrganizations => {
                self.databases.organizations = parse(answer);
                let Load::Loaded(all) = &self.databases.organizations else {
                    return;
                };
                let shown = &self.databases.organization;
                let shown = all.iter().find(|o| o.name == *shown).or(all.first());
                if let Some(name) = shown.map(|o| o.name.clone()) {
                    self.show_databases(&name);
                }
            }
            Key::DatabaseEngines => {
                self.databases.off = matches!(answer, Err(Failure { status: 503, .. }));
                if let Load::Loaded(engines) = parse(answer) {
                    self.databases.engines = engines;
                }
            }
            Key::Databases(of) if *of == self.databases.organization => {
                self.databases.all = parse(answer);
            }
            Key::DatabaseUsage(of) => {
                if let Some((name, used)) = &mut self.databases.used
                    && name == of
                {
                    *used = match parse::<Usage>(answer) {
                        Load::Loaded(usage) => Load::Loaded(usage.now),
                        Load::Failed(why) => Load::Failed(why),
                        _ => Load::NotAsked,
                    };
                }
            }
            Key::DatabaseBackups(of) => {
                if let Some((name, kept)) = &mut self.databases.backups
                    && name == of
                {
                    *kept = parse(answer);
                }
            }
            Key::DatabaseAddress(of) => {
                self.databases.form.sending = false;
                match parse::<Address>(answer) {
                    Load::Loaded(it) => self.databases.address = Some((of.clone(), it.address)),
                    Load::Failed(why) => self.said = Some((false, why)),
                    _ => {}
                }
            }
            Key::FileToTake => match parse::<Download>(answer) {
                Load::Loaded(file) => {
                    let base = self.platform.address().unwrap_or_default();
                    let whole = format!("{}{}", base.trim_end_matches('/'), file.path);
                    self.to_open = Some(if base.is_empty() {
                        file.url.unwrap_or(whole)
                    } else {
                        whole
                    });
                }
                Load::Failed(why) => self.said = Some((false, why)),
                _ => {}
            },
            Key::DatabaseChanged => {
                self.databases.form.sending = false;
                match answer {
                    Ok(_) => {
                        let form = &mut self.databases.form;
                        form.name.clear();
                        form.removing = None;
                        form.updating = None;
                        form.switching = None;
                        form.restoring = None;
                        form.importing = None;
                        form.copying = None;
                        form.giving = None;
                        self.read_databases();
                    }
                    Err(failure) => self.said = Some((false, problem(failure))),
                }
            }
            _ => {}
        }
    }
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Databases")) {
        d.open(Screen::Databases);
        return;
    }
    said(d, ui);
    if d.databases.off || d.goes_without("databases") {
        ui.label(t("This server runs no databases."));
        let how = t("Who may change the settings of this server can turn it on here.");
        supply::part(d, ui, "databases", how);
        return;
    }
    if loading(ui, &d.databases.organizations) {
        return;
    }
    let Load::Loaded(organizations) = d.databases.organizations.clone() else {
        return;
    };
    if organizations.is_empty() {
        let why = t(
            "Databases belong to an organisation. An application that asks for one makes both from its settings; or make the first one.",
        );
        crate::organizations::first(d, ui, why);
        return;
    }
    if organizations.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for one in &organizations {
                let shown = one.name == d.databases.organization;
                if ui.selectable_label(shown, &one.name).clicked() && !shown {
                    d.show_databases(&one.name);
                }
            }
        });
    }
    if loading(ui, &d.databases.all) {
        return;
    }
    let Load::Loaded(databases) = d.databases.all.clone() else {
        return;
    };
    if databases.is_empty() {
        ui.label(RichText::new(t("No database yet.")).color(muted()));
    }
    for database in &databases {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            one(d, ui, database);
        });
    }
    if databases.iter().any(|one| !one.settled()) {
        let now = ui.input(|i| i.time);
        if now - d.databases.form.asked_at > AGAIN {
            d.databases.form.asked_at = now;
            d.read_databases();
        }
        let after = std::time::Duration::from_millis(500);
        ui.ctx().request_repaint_after(after);
    }
    ui.add_space(12.0);
    new_database(d, ui);
    copies::part(d, ui, &["database"]);
    ui.add_space(12.0);
    ui.collapsing(t("What this server gives them"), |ui| {
        supply::part(d, ui, "databases", "");
    });
}

/// Where one says when a database goes back to.
fn back(d: &mut Dashboard, ui: &mut egui::Ui, database: &Database) {
    let kept = d.databases.backups.clone();
    let Some((_, kept)) = kept.filter(|kept| kept.0 == database.name) else {
        return;
    };
    let mut some = false;
    if !loading(ui, &kept)
        && let Load::Loaded(kept) = &kept
    {
        some = !kept.spans.is_empty();
        if some {
            ui.label(t("It can go back to any second (UTC):"));
        } else {
            ui.label(t("No copy yet: the first one is to come."));
        }
        for span in &kept.spans {
            let to = span.to.as_deref().map(day_time);
            let to = to.unwrap_or_else(|| t("now").to_owned());
            ui.label(fill(t("from {} to {}"), &[&day_time(&span.from), &to]));
        }
        ui.label(RichText::new(bytes(kept.bytes)).color(muted()));
    }
    let sending = d.databases.form.sending;
    let Some((_, typed)) = &mut d.databases.form.restoring else {
        return;
    };
    ui.label(t(
        "When, like 2026-12-24 03:15; nothing: as it was last kept",
    ));
    ui.add(crate::ui::field(typed).desired_width(ui.available_width()));
    let fine = typed.trim().is_empty() || instant(typed).is_some();
    let text = t("It is as it was then. What it holds now can be gone back to as well.");
    ui.label(RichText::new(text).color(muted()));
    ui.horizontal_wrapped(|ui| {
        let button = egui::Button::new(t("Confirm"));
        if ui.add_enabled(some && fine && !sending, button).clicked() {
            d.restore_database();
        }
        if ui.button(t("Cancel")).clicked() {
            d.databases.form.restoring = None;
        }
    });
}

/// How a database is, in its color.
fn state(ui: &mut egui::Ui, database: &Database) {
    let (how, color) = match database.state.as_str() {
        "active" if database.ready => (t("it answers"), accent()),
        "active" if database.power == "off" => (t("stopped"), muted()),
        "active" | "pending" => (t("on its way"), amber()),
        "deleting" => (t("goes away"), amber()),
        other @ ("failed" | "unreachable") => (tw(other), red()),
        other => (tw(other), amber()),
    };
    ui.label(RichText::new("●").color(color));
    ui.label(RichText::new(how).color(color));
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui, database: &Database) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&database.name).strong());
        state(ui, database);
    });
    let engines = d.databases.engines.iter();
    let mut engine = engines.filter(|engine| engine.engine == database.engine);
    let engine = engine
        .next()
        .map_or(&database.engine, |engine| &engine.title);
    let size = &database.capacity;
    let size = fill(
        t("{} GiB of memory, {} GiB of disk"),
        &[&gib(size.memory_mib), &gib(size.disk_mib)],
    );
    let about = format!("{engine} {} · {size}", database.engine_version);
    ui.label(RichText::new(about).color(muted()));
    if let Some(note) = &database.note {
        ui.label(RichText::new(note).color(amber()));
    }
    if let Some(why) = &database.unsaved {
        let text = fill(t("It is not backed up: {}"), &[why]);
        ui.label(RichText::new(text).color(red()));
    }
    if let Some(back) = &database.restored {
        let (text, color) = match &back.error {
            None => (t("Put back: {} (UTC)"), muted()),
            Some(_) => (t("It could not be put back: {} (UTC)"), red()),
        };
        ui.label(RichText::new(fill(text, &[&day_time(&back.at)])).color(color));
        if let Some(why) = &back.error {
            ui.label(RichText::new(why).color(red()));
        }
    }
    if let Some((to, why)) = database
        .updated
        .as_ref()
        .and_then(|new| Some((&new.to, new.error.as_ref()?)))
    {
        let text = fill(t("It did not go to the version {}: {}"), &[to, why]);
        ui.label(RichText::new(text).color(red()));
    }
    arriving(ui, database);
    leaving(d, ui, database);
    if following(d, ui, database) || database.state == "deleting" {
        return;
    }
    let sending = d.databases.form.sending;
    for given in &database.apps {
        ui.horizontal_wrapped(|ui| {
            let app = given.name.as_ref().unwrap_or(&given.app);
            ui.label(fill(t("{} has it, in {}"), &[app, &given.secret]));
            let button = egui::Button::new(t("Take it back"));
            if ui.add_enabled(!sending, button).clicked() {
                d.take_database_back(&database.name, &given.app);
            }
        });
    }
    if d.databases.form.removing.as_ref() == Some(&database.name) {
        ui.label(RichText::new(t("Its data goes with it.")).color(red()));
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Confirm")).clicked() {
                d.remove_database();
            }
            if ui.button(t("Cancel")).clicked() {
                d.databases.form.removing = None;
            }
        });
        return;
    }
    let updating = d.databases.form.updating.clone();
    if let Some((_, to)) = updating.filter(|it| it.0 == database.name) {
        ui.label(fill(t("To the version {}"), &[&to]));
        let text = t(
            "It is copied whole first, then stops until it is done. If the new version does not start, the one before comes back.",
        );
        ui.label(RichText::new(text).color(amber()));
        ui.horizontal_wrapped(|ui| {
            let button = egui::Button::new(t("Confirm"));
            if ui.add_enabled(!sending, button).clicked() {
                d.update_database();
            }
            if ui.button(t("Cancel")).clicked() {
                d.databases.form.updating = None;
            }
        });
        return;
    }
    let restoring = d.databases.form.restoring.as_ref();
    if restoring.is_some_and(|it| it.0 == database.name) {
        back(d, ui, database);
        return;
    }
    let importing = &mut d.databases.form.importing;
    if let Some((_, from)) = importing.as_mut().filter(|it| it.0 == database.name) {
        ui.label(t("The address of the other database"));
        let example = match database.engine.as_str() {
            "postgresql" => "postgresql://user:password@host/name",
            _ => "mysql://user:password@host/name",
        };
        let field = crate::ui::field(from).hint_text(example);
        ui.add(field.desired_width(ui.available_width()));
        let text = t(
            "All it holds is copied here, and it is only read. What is written there meanwhile does not follow: close your site for works first.",
        );
        ui.label(RichText::new(text).color(muted()));
        let typed = !from.trim().is_empty();
        ui.horizontal_wrapped(|ui| {
            let button = egui::Button::new(t("Confirm"));
            if ui.add_enabled(typed && !sending, button).clicked() {
                d.import_database();
            }
            if ui.button(t("Cancel")).clicked() {
                d.databases.form.importing = None;
            }
        });
        return;
    }
    let copying = &mut d.databases.form.copying;
    if let Some((_, copy)) = copying.as_mut().filter(|it| it.0 == database.name) {
        ui.label(t("The name of the copy"));
        ui.add(crate::ui::field(copy).desired_width(ui.available_width()));
        let text = t(
            "Another database, that holds what this one holds now. What is written in one after is not in the other: give the copy to a trial application or environment.",
        );
        ui.label(RichText::new(text).color(muted()));
        let typed = !copy.trim().is_empty();
        ui.horizontal_wrapped(|ui| {
            let button = egui::Button::new(t("Confirm"));
            if ui.add_enabled(typed && !sending, button).clicked() {
                d.copy_database();
            }
            if ui.button(t("Cancel")).clicked() {
                d.databases.form.copying = None;
            }
        });
        return;
    }
    let giving = &mut d.databases.form.giving;
    if let Some((_, app)) = giving.as_mut().filter(|g| g.0 == database.name) {
        ui.label(t("The application, of the same organisation"));
        ui.add(crate::ui::field(app).desired_width(ui.available_width()));
        let typed = !app.trim().is_empty();
        ui.label(t(
            "Only one of its environments has it (or nothing: all of them)",
        ));
        let of = crate::ui::field(&mut d.databases.form.environment).hint_text("staging");
        ui.add(of.desired_width(ui.available_width()));
        ui.horizontal_wrapped(|ui| {
            let button = egui::Button::new(t("Confirm"));
            if ui.add_enabled(typed && !sending, button).clicked() {
                d.give_database();
            }
            if ui.button(t("Cancel")).clicked() {
                d.databases.form.giving = None;
            }
        });
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!sending, |ui| buttons(d, ui, database));
    });
    if let Some((_, used)) = d.databases.used.as_ref().filter(|u| u.0 == database.name)
        && !loading(ui, used)
        && let Load::Loaded(used) = used
    {
        let cpu = format!("{:.0}", used.cpu_percent);
        let (memory, disk) = (gib(used.memory_bytes >> 20), gib(used.disk_bytes >> 20));
        let text = t("It takes {} % of a processor, {} GiB of memory, {} GiB of disk.");
        ui.label(fill(text, &[&cpu, &memory, &disk]));
        if let Some(count) = used.connections {
            ui.label(fill(t("{} program(s) connected"), &[&count.to_string()]));
        }
    }
    let address = d.databases.address.clone();
    if let Some((_, address)) = address.filter(|a| a.0 == database.name) {
        let text = t("It opens everything in it, from the server itself.");
        ui.label(RichText::new(text).color(amber()));
        ui.label(RichText::new(&address).monospace());
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(address.clone());
            }
            if ui.button(t("Close")).clicked() {
                d.databases.address = None;
            }
        });
    }
}

/// What was taken out of one, for its owner.
fn leaving(d: &mut Dashboard, ui: &mut egui::Ui, database: &Database) {
    let Some(it) = &database.exported else { return };
    match (it.bytes, &it.error) {
        (Some(bytes), _) => {
            let (at, size) = (day_time(&it.at), model::bytes(bytes));
            let text = fill(t("All it held on {} (UTC): {}, kept a day"), &[&at, &size]);
            ui.label(RichText::new(text).color(muted()));
            if ui.button(t("Download")).clicked() {
                d.take_database_file(&database.name);
            }
        }
        (None, Some(why)) => {
            let text = fill(t("Its data was not taken out: {}"), &[why]);
            ui.label(RichText::new(text).color(red()));
        }
        (None, None) => {
            let text = t("All it holds is being written in a file.");
            ui.label(RichText::new(text).color(amber()));
        }
    }
}

/// What one takes from another, hosted elsewhere.
fn arriving(ui: &mut egui::Ui, database: &Database) {
    if let Some(from) = &database.importing {
        let text = fill(t("What {} holds is arriving"), &[from]);
        ui.label(RichText::new(text).color(amber()));
        return;
    }
    let Some(done) = &database.imported else {
        return;
    };
    if let Some(why) = &done.error {
        let text = fill(t("Nothing arrived from {}: {}"), &[&done.from, why]);
        ui.label(RichText::new(text).color(red()));
        return;
    }
    let text = t("It has what {} held: {} table(s)");
    let text = fill(text, &[&done.from, &done.tables.to_string()]);
    ui.label(RichText::new(text).color(muted()));
    if !done.left_out.is_empty() {
        let text = fill(t("Extensions not here: {}"), &[&done.left_out.join(", ")]);
        ui.label(RichText::new(text).color(amber()));
    }
}

/// The copies that follow one, on other servers. True: one of them is about
/// to take its place, there is nothing else to choose.
fn following(d: &mut Dashboard, ui: &mut egui::Ui, database: &Database) -> bool {
    for copy in &database.following {
        let (text, color) = match (copy.whole, copy.behind_secs) {
            (true, Some(secs)) => {
                let behind = secs.to_string();
                let text = t("Followed on {}, {} s behind");
                (fill(text, &[&copy.server, &behind]), muted())
            }
            (true, None) => (fill(t("Followed no more on {}"), &[&copy.server]), red()),
            (false, _) => (fill(t("Being copied to {}"), &[&copy.server]), amber()),
        };
        ui.label(RichText::new(text).color(color));
    }
    if let Some(it) = &database.switched {
        match (&it.to, &it.error) {
            (None, Some(why)) => {
                let text = fill(t("It stayed on {}: {}"), &[&it.from, why]);
                ui.label(RichText::new(text).color(red()));
            }
            (Some(to), _) if !it.asked => {
                let text = t("Lost on {}: its standby on {} took its place");
                ui.label(RichText::new(fill(text, &[&it.from, to])).color(amber()));
            }
            _ => {}
        }
    }
    let switching = d.databases.form.switching.clone();
    let Some((_, to)) = switching.filter(|it| it.0 == database.name) else {
        return false;
    };
    ui.label(fill(t("To the server {}"), &[&to]));
    let text = t(
        "It stops for a few seconds, loses nothing, and keeps its address. If it is already lost, what was written last may be missing.",
    );
    ui.label(RichText::new(text).color(amber()));
    let sending = d.databases.form.sending;
    ui.horizontal_wrapped(|ui| {
        let button = egui::Button::new(t("Confirm"));
        if ui.add_enabled(!sending, button).clicked() {
            d.switch_database();
        }
        if ui.button(t("Cancel")).clicked() {
            d.databases.form.switching = None;
        }
    });
    true
}

fn buttons(d: &mut Dashboard, ui: &mut egui::Ui, database: &Database) {
    let name = &database.name;
    let actions = match (database.state.as_str(), database.power.as_str()) {
        ("failed", _) => vec![("retry", t("Try again"))],
        (_, "off") => vec![("start", t("Start"))],
        _ => vec![("restart", t("Restart")), ("stop", t("Stop"))],
    };
    for (action, label) in actions {
        if ui.button(label).clicked() {
            d.ask_of_database(name, action);
        }
    }
    if database.state != "failed" {
        if ui.button(t("Give it to an application")).clicked() {
            d.databases.form.giving = Some((name.clone(), String::new()));
            d.databases.form.environment.clear();
        }
        let sql = ["postgresql", "mariadb", "mysql"].contains(&database.engine.as_str());
        let empty = database.importing.is_none()
            && database
                .imported
                .as_ref()
                .is_none_or(|it| it.error.is_some());
        if sql && empty && database.ready && ui.button(t("Bring data from elsewhere")).clicked() {
            d.databases.form.importing = Some((name.clone(), String::new()));
        }
        if sql && database.ready && ui.button(t("Make a copy")).clicked() {
            d.databases.form.copying = Some((name.clone(), format!("{name}-copy")));
        }
        if ui.button(t("Usage")).clicked() {
            d.measure_database(name);
        }
        if ui.button(t("Address")).clicked() {
            d.show_database_address(name);
        }
        if ui.button(t("New password")).clicked() {
            d.ask_of_database(name, "password");
        }
        if database.ready && ui.button(t("Back it up now")).clicked() {
            d.ask_of_database(name, "backups");
        }
        let export = egui::Button::new(t("Take its data away"));
        if database.ready && ui.add_enabled(!database.exporting(), export).clicked() {
            d.ask_of_database(name, "export");
        }
        for version in &database.newer {
            let label = fill(t("Update to {}"), &[version]);
            if database.ready && ui.button(label).clicked() {
                d.databases.form.updating = Some((name.clone(), version.clone()));
            }
        }
        let count = database.standbys;
        if count < 2 && ui.button(t("One more standby")).clicked() {
            d.follow_database(name, count + 1);
        }
        if count > 0 && ui.button(t("One standby less")).clicked() {
            d.follow_database(name, count - 1);
        }
        for copy in database.following.iter().filter(|copy| copy.whole) {
            let label = fill(t("Go to {}"), &[&copy.server]);
            if ui.button(label).clicked() {
                d.databases.form.switching = Some((name.clone(), copy.server.clone()));
            }
        }
        if ui.button(t("Go back to…")).clicked() {
            d.choose_database_backup(name);
        }
    }
    if ui.button(t("Delete")).clicked() {
        d.databases.form.removing = Some(name.clone());
    }
}

fn new_database(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    ui.label(RichText::new(t("New database")).strong());
    let engines = d.databases.engines.clone();
    let form = &mut d.databases.form;
    ui.label(t("Name, in lowercase letters"));
    ui.add(crate::ui::field(&mut form.name).desired_width(width));
    ui.horizontal_wrapped(|ui| {
        for (at, engine) in engines.iter().enumerate() {
            let chosen = ui.selectable_label(form.engine == at, &engine.title);
            if chosen.clicked() {
                (form.engine, form.series) = (at, 0);
            }
        }
    });
    let engine = engines.get(form.engine);
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Version"));
        let series = engine.map(|engine| engine.series.as_slice());
        for (at, series) in series.unwrap_or_default().iter().enumerate() {
            ui.selectable_value(&mut form.series, at, &series.name);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Memory, in GiB"));
        ui.add(crate::ui::field(&mut form.memory).desired_width(64.0));
        ui.label(t("Disk, in GiB"));
        ui.add(crate::ui::field(&mut form.disk).desired_width(64.0));
    });
    ui.add_space(6.0);
    let sized = mib(&form.memory).is_some() && mib(&form.disk).is_some();
    let ready = !form.sending && !form.name.trim().is_empty() && sized && engine.is_some();
    let button = egui::Button::new(t("Create the database")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.create_database();
    }
}
