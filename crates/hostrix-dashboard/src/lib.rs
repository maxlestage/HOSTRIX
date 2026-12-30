//! # Hostrix hostrix-dashboard
//!
//! The dashboard of HOSTRIX: an Egui application, compiled to WebAssembly
//! and served by `hostrixd` at the root of its address (`/`), next to the
//! API (`/v1/…`) it talks to.
//!
//! - [`Dashboard`] is the whole interface, written once for egui: it is
//!   tested natively, without a browser;
//! - what it asks goes through the [`Platform`] port: in the page, the
//!   browser's `fetch`, its WebSocket and the storage of the tab (`web`,
//!   WebAssembly only); anything in the tests;
//! - answers arrive later: they are kept in an inbox and taken at the next
//!   frame, the interface never waits.
//!
//! Screens: sign-in (with the code of two-factor authentication when the
//! account has it), overview (the state of the server), applications, and
//! one application with its domains and its deployments, those running
//! followed live, step by step.
//!
//! Built by `scripts/build-dashboard.sh` into `dist/dashboard/`, which
//! `hostrixd` serves from `api.dashboard_dir`.

use std::sync::{Arc, Mutex, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub mod address;
pub mod advice;
pub mod approvals;
pub mod backups;
pub mod bills;
pub mod buckets;
pub mod channels;
pub mod closed;
pub mod cluster;
pub mod connect;
pub mod copies;
pub mod databases;
pub mod deploy;
pub mod destination;
pub mod disks;
pub mod edge;
pub mod executions;
pub mod extensions;
pub mod files;
pub mod github;
pub mod gone;
pub mod i18n;
pub mod identities;
pub mod images;
pub mod incident;
pub mod joining;
pub mod journal;
pub mod machines;
pub mod manage;
pub mod me;
pub mod model;
mod more;
pub mod networks;
pub mod notify;
pub mod offline;
pub mod organizations;
mod pages;
pub mod people;
pub mod places;
pub mod provider;
pub mod regions;
pub mod registries;
pub mod requests;
pub mod restore;
pub mod security;
pub mod sending;
pub mod services;
pub mod settings;
pub mod status_pages;
pub mod supply;
mod ui;
mod ui_more;
mod ui_pages;
pub mod variables;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod welcome;

pub use i18n::Lang;
pub use model::{Info, LiveDeployments};
pub use more::{Found, LOOKS};

/// The least height of what a finger touches, in points.
pub const TOUCH: f32 = 36.0;

/// The sizes of the dashboard: text of 16 points, targets of at least
/// [`TOUCH`] points high, room between them.
fn touch(style: &mut egui::Style) {
    use egui::{FontId, TextStyle};
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(13.0)),
        (TextStyle::Body, FontId::proportional(16.0)),
        (TextStyle::Button, FontId::proportional(16.0)),
        (TextStyle::Heading, FontId::proportional(22.0)),
        (TextStyle::Monospace, FontId::monospace(14.0)),
    ]
    .into();
    style.spacing.interact_size.y = TOUCH;
    style.spacing.button_padding = egui::vec2(12.0, 8.0);
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.icon_width = 20.0;
    style.spacing.scroll.bar_width = 8.0;
}

/// The color of HOSTRIX (emerald).
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(16, 185, 129);

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The HTTP status; 0 when the server was not reached.
    pub status: u16,
    /// What went wrong: the body of the answer, or why there was none.
    pub message: String,
}

impl Failure {
    /// The server was not reached.
    pub fn network(message: impl Into<String>) -> Self {
        Failure {
            status: 0,
            message: message.into(),
        }
    }
}

/// What a request answered: the body, or why it failed.
pub type Answer = Result<String, Failure>;

/// What is called with the answer.
pub type Done = Box<dyn FnOnce(Answer) + Send>;

/// A request to the API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// `GET`, `POST`…
    pub method: &'static str,
    /// The path (`/v1/apps`).
    pub path: String,
    /// The JSON sent.
    pub body: Option<String>,
    /// The session's token.
    pub token: Option<String>,
}

/// What the live stream says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Live {
    /// Connected.
    Opened,
    /// An event, in JSON.
    Message(String),
    /// Disconnected.
    Closed,
}

/// What is called with what the live stream says.
pub type OnLive = Box<dyn Fn(Live) + Send + Sync>;

/// What the dashboard needs from where it runs.
pub trait Platform: Send + Sync {
    /// Sends `call`, then calls `done` with the answer.
    fn call(&self, call: Call, done: Done);
    /// Opens the WebSocket at `path` (same origin), telling `on` what
    /// happens on it.
    fn live(&self, path: &str, on: OnLive);
    /// Keeps the session's token for the tab (`None`: forgets it).
    fn remember(&self, _token: Option<&str>) {}
    /// The token kept, if any.
    fn recall(&self) -> Option<String> {
        None
    }
    /// Keeps the token of this device, beyond the tab: it signs nobody in,
    /// it only says that the device is known.
    fn keep_device(&self, _token: &str) {}
    /// The token of this device, if it was given one.
    fn device(&self) -> Option<String> {
        None
    }
    /// The time, in seconds, for waiting before trying again.
    fn now(&self) -> f64 {
        0.0
    }
    /// The time of the day, in seconds since 1970: how old a copy is.
    fn clock(&self) -> i64 {
        0
    }
    /// The address the page is at, without what follows (`https://…`).
    fn address(&self) -> Option<String> {
        None
    }
    /// Keeps a preference of this browser beyond the tab: the language,
    /// the colors, the favorites (`None`: forgets it). Never a credential.
    fn keep(&self, _key: &str, _value: Option<&str>) {}
    /// A preference kept, if any.
    fn kept(&self, _key: &str) -> Option<String> {
        None
    }
    /// The language the browser asks for (`fr-FR`…), when it says.
    fn language(&self) -> Option<String> {
        None
    }
    /// Gives `text` as a file, `name`, to who looks.
    fn save(&self, _name: &str, _text: &str) {}
    /// How files are chosen here.
    fn choosing(&self) -> files::Choosing {
        files::Choosing::Not
    }
    /// Touching `place` chooses files, until the next time; `None`: nothing
    /// does. The place is said in words too, for who does not see it.
    fn choose_at(&self, _place: Option<(egui::Rect, &'static str)>) {}
    /// Those chosen.
    fn chosen(&self) -> Option<files::Chosen> {
        None
    }
    /// They were dropped on the window.
    fn dropped(&self, _files: Vec<egui::DroppedFileHandle>) {}
    /// None is chosen any more.
    fn forget_chosen(&self) {}
    /// Sends `call` with the files chosen as its body, then calls `done` with
    /// the answer.
    fn send_chosen(&self, _call: Call, done: Done) {
        done(Err(Failure::network("no file")));
    }
    /// Leaves for `url`, where one signs in with a provider; the tab keeps
    /// `ticket` for the way back.
    fn leave(&self, _url: &str, _ticket: &str) {}
    /// Leaves for `url`, sending it `value` as the field `name` of a form;
    /// the tab keeps `ticket` for the way back.
    fn post_away(&self, _url: &str, _name: &str, _value: &str, _ticket: &str) {}
    /// What the provider sent back with the browser, once: the address and
    /// the tab forget it.
    fn arrival(&self) -> Option<Arrival> {
        None
    }
    /// The application someone came from, to sign in: the tab keeps it
    /// until [`door_open`](Self::door_open), the address does not.
    fn door(&self) -> Option<Door> {
        None
    }
    /// The way back to it is known: it is forgotten, and the page left for
    /// `url`, when there is one.
    fn door_open(&self, _url: Option<&str>) {}
    /// The link the page was opened with, once: the address forgets it.
    fn link(&self) -> Option<welcome::Link> {
        None
    }
    /// Tells `on` how this browser stands with notifications.
    fn notices(&self, on: notify::OnHere) {
        on(notify::Here::Cannot);
    }
    /// Asks the person, then the browser, to show those signed with `key`;
    /// tells `on` how it stands then.
    fn show_notices(&self, _key: &str, on: notify::OnHere) {
        on(notify::Here::Cannot);
    }
    /// The browser shows none any more.
    fn hide_notices(&self) {}
    /// The page a notification that was touched asks for, once: the address
    /// forgets it.
    fn opened(&self) -> Option<String> {
        None
    }
    /// The page around the drawing follows: light or dark, in `lang`.
    fn page(&self, _light: bool, _lang: Lang) {}
}

/// The way back from the provider one signs in with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival {
    /// The ticket the tab kept.
    pub ticket: String,
    /// The `state` of the address.
    pub state: String,
    /// The `code` of the address; none when nobody signed in there.
    pub code: Option<String>,
}

/// An application that asks who comes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Door {
    /// The address asked for there.
    pub url: String,
    /// The number of the browser that asked.
    pub ask: String,
}

/// Something loaded from the API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Load<T> {
    /// Not asked yet.
    #[default]
    NotAsked,
    /// Asked, no answer yet.
    Loading,
    /// Answered.
    Loaded(T),
    /// Failed, and why.
    Failed(String),
}

/// `3 d 4 h`, `5 h 2 min`, `42 s`.
pub fn uptime(secs: i64) -> String {
    let secs = secs.max(0);
    let (days, hours, minutes) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    let fill = |template: &'static str, values: &[i64]| {
        let values: Vec<String> = values.iter().map(ToString::to_string).collect();
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        i18n::fill(i18n::t(template), &values)
    };
    if days > 0 {
        fill(i18n::n("{} d {} h"), &[days, hours])
    } else if hours > 0 {
        fill(i18n::n("{} h {} min"), &[hours, minutes])
    } else if minutes > 0 {
        fill(i18n::n("{} min"), &[minutes])
    } else {
        fill(i18n::n("{} s"), &[secs])
    }
}

/// The screens.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Screen {
    /// The state of the server.
    #[default]
    Overview,
    /// The applications.
    Apps,
    /// One application, by name.
    App(String),
    /// The server: what it uses, its backups, its certificates.
    Server,
    /// The users.
    Users,
    /// The nodes of the cluster.
    Nodes,
    /// What went wrong, and who was told.
    Alerts,
    /// The language runtimes of the server.
    Runtimes,
    /// The embedded database (NUAGE).
    Database,
    /// The GitHub App and its repositories.
    Github,
    /// The regions and their machines.
    Regions,
    /// The virtual machines.
    Machines,
    /// The databases of the applications.
    Databases,
    /// What is installed from the catalogue.
    Services,
    /// What the organisations use and pay.
    Bills,
    /// What is recommended.
    Advice,
    /// The buckets.
    Buckets,
    /// The backups of the whole server.
    Backups,
    /// What waits for the answer of the person.
    Approvals,
    /// One incident, by number.
    Incident(i64),
    /// One's own account.
    Me,
    /// The organisations.
    Organizations,
    /// Who did what.
    Journal,
    /// The plugins and the updates.
    Extensions,
    /// The server of a region, by name.
    Cluster(String),
}

/// The tabs of an application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppTab {
    /// Its domains and deployments.
    #[default]
    Overview,
    /// Its logs.
    Logs,
    /// The last requests for it.
    Requests,
    /// What it uses.
    Metrics,
    /// Its domains and certificates.
    Domains,
    /// Its variables.
    Variables,
    /// Its secrets.
    Secrets,
    /// Its backups.
    Backups,
    /// What HOSTRIX calls of it.
    Executions,
    /// The vulnerabilities known in what it runs.
    Security,
    /// What it needs, follows and keeps.
    Settings,
}

/// What an answer is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Key {
    Logs(String),
    Requests(String),
    Request(String),
    Follow(String),
    AppMetrics(String),
    AppTraffic(String),
    AppUsage(String),
    HostMetrics,
    Domains(String),
    DomainChanged(String),
    /// Of an application, or of its project.
    Secrets(String, bool),
    SecretChanged(String),
    /// Those of an application, in an environment.
    Variables(String, String),
    VariablesChanged(String, String),
    Backups(String),
    Recovery(String),
    /// What answers before the instances of an application.
    AppEdge(String),
    Vulnerabilities(String),
    LookedUp(String),
    Waived(String),
    Purged(String),
    Edges,
    Triggers(String),
    Executions(String),
    Execution(String),
    RunOnce(String),
    ExecutionChanged(String),
    /// A backup asked for, or (`true`) a control restore.
    BackupAsked(String, bool),
    Users,
    UserCreated,
    /// The programs that act by themselves.
    Programs,
    /// A key of one of them.
    ProgramGiven,
    /// The rules of access.
    Rules,
    IdentityChanged,
    /// The keys of the server.
    ServerKeys,
    Compliance,
    Anomalies,
    SecurityIncidents,
    Nodes,
    NodeChanged,
    Regions,
    RegionChanged,
    Clusters,
    Uplink,
    Quorum,
    Organizations,
    MachineImages,
    /// What runs virtual machines.
    MachineHosts,
    /// Those of an organisation.
    Machines(String),
    /// Of an organisation, apart from its machines.
    Disks(String),
    /// The private networks of an organisation.
    Networks(String),
    MachineChanged,
    /// The console opened that many times ago, counted.
    MachineConsole(u64),
    MachineTyped,
    /// Of that machine, or of that disk apart.
    MachineSnapshots(String, bool),
    /// Of that machine.
    MachineUsage(String),
    /// Of the disks and buckets of an organisation, elsewhere.
    Copies(String),
    CopyAsked,
    /// What the server gives beside the applications.
    Supply,
    SupplyChosen,
    /// The line that makes a machine a node.
    Invited,
    /// The provider people sign in with.
    Provider,
    /// Whether another one was taken.
    ProviderChosen,
    /// Where the logs go, and another place chosen.
    Sending,
    SendingChosen,
    /// The backups of the server, and one asked now.
    Destination,
    DestinationAsked,
    DatabaseOrganizations,
    DatabaseEngines,
    /// Those of an organisation.
    Databases(String),
    Recommendations,
    RecommendationAnswered,
    BillOrganizations,
    /// The months of an organisation.
    Months(String),
    /// How an organisation is billed.
    Terms(String),
    /// Of that organisation, that month.
    Bill(String, String),
    /// What it used, that month.
    Used(String, String),
    BudgetSet(String),
    /// Saved under that name.
    InvoiceFile(String),
    ServiceOrganizations,
    ServiceProjects(String),
    Catalog,
    ServiceRead(String),
    Installations(String),
    InstallationRead(String),
    InstallationChanged,
    /// Of that database.
    DatabaseUsage(String),
    /// What a database can be put back from.
    DatabaseBackups(String),
    /// Of that database.
    DatabaseAddress(String),
    DatabaseChanged,
    FileToTake,
    BucketOrganizations,
    /// Those of an organisation.
    Buckets(String),
    /// Of an organisation.
    BucketKeys(String),
    /// Of that bucket, in that folder.
    BucketObjects(String, String),
    /// To that object.
    BucketLink(String),
    BucketKeyMade,
    BucketChanged,
    Incidents,
    /// That one, whole.
    Incident(i64),
    IncidentActed(i64),
    Approvals,
    Mended,
    ApprovalAnswered,
    /// Of that application.
    Releases(String),
    Estimate(String),
    Acted(String),
    Sessions,
    SessionEnded,
    FactorBegun,
    FactorEnabled,
    FactorOff,
    CodesMade,
    PasswordChanged,
    Tokens,
    /// The devices that show notifications.
    PushDevices,
    PushOn,
    PushChanged,
    PushTested,
    /// Something changed from that page.
    Managed(Screen),
    OrganizationList,
    /// Of that organisation.
    Organization(String, organizations::Part),
    /// The log; `true`: what came before what is read.
    Journal(bool),
    JournalChecked,
    Plugins,
    Offers,
    Updates,
    Cluster(String),
    /// Of that application.
    Settings(String, settings::Part),
    AppDeleted,
    Alerts,
    AlertsTested,
    /// What an application can be brought back from.
    Restorable(String),
    /// An application is asked to be brought back.
    RestoreAsked(String),
    /// How an application is backed up was decided.
    PolicyAsked(String),
    /// Where HOSTRIX itself is.
    Address,
    /// A channel added, or removed.
    ChannelAdded,
    ChannelRemoved,
    Runtimes,
    Database,
    Github,
    Repositories,
    /// What is at the address of a repository.
    RepositoryFound,
    /// The servers whose private repositories are read.
    RepositoryServers,
    /// The registries whose private images are read.
    Registries,
    /// The account of one was given.
    RegistryKept,
    Gone,
    /// The token of one was given.
    RepositoryToken,
    GithubBegun,
    GithubFinished,
    GithubForgotten,
    AppCreated(String),
    /// The files of an application, sent.
    FilesSent(String),
    FirstDeployment(String),
    /// One application of an action on several: the action, the name.
    Grouped(&'static str, String),
}

/// The form of a new user.
#[derive(Debug, Clone, Default)]
pub struct UserForm {
    /// E-mail.
    pub email: String,
    /// Name.
    pub name: String,
    /// Role.
    pub role: String,
    /// First password.
    pub password: String,
}

/// The sign-in form.
#[derive(Debug, Clone, Default)]
pub struct SignInForm {
    /// The e-mail address.
    pub email: String,
    /// The password (kept only while typed).
    pub password: String,
    /// The code of two-factor authentication.
    pub code: String,
    /// The sign-in with the provider that waits for the code.
    pub ticket: Option<String>,
    /// Whether the account asked for the code.
    pub needs_code: bool,
    /// Sent, waiting for the answer.
    pub sending: bool,
    /// Why the last try failed.
    pub error: Option<String>,
}

/// How the live stream is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LiveState {
    /// Not opened.
    #[default]
    Off,
    /// Asking a ticket, or opening.
    Connecting,
    /// Connected.
    On,
    /// Closed at this time: opened again a little later.
    Closed(f64),
}

/// How long after a drop the live stream is opened again, in seconds.
pub const RECONNECT_AFTER: f64 = 3.0;

enum Message {
    Ignored,
    Data(Key, Answer),
    Info(Answer),
    SignedIn(Answer),
    Provider(Answer),
    Me(Answer),
    Status(Answer),
    Apps(Answer),
    App(String, Answer),
    Deployments(String, Answer),
    Ticket(Answer),
    /// The way back to an application.
    Door(Answer),
    /// What a link is worth.
    Welcomed(Answer),
    /// The account of a link is made, or the organisation joined.
    AccountMade(Answer),
    Live(Live),
}

/// What arrived since the last frame.
enum Arrived {
    /// The answer to that request, and what it is for.
    Answer(
        &'static str,
        String,
        Answer,
        Box<dyn FnOnce(Answer) -> Message + Send>,
    ),
    Live(Live),
    /// How the browser stands with notifications.
    Here(notify::Why, notify::Here),
}

/// The field being typed in, at the end of a frame and of the one before.
#[derive(Default)]
struct Typing {
    frame: u64,
    before: Option<egui::Id>,
    now: Option<egui::Id>,
    /// Whether the browser was still to forget, before this frame and after.
    asked: bool,
    asks: bool,
}

/// The dashboard.
pub struct Dashboard {
    platform: Arc<dyn Platform>,
    inbox: Arc<Mutex<Vec<Arrived>>>,
    token: Option<String>,
    /// The application someone came from, and goes back to.
    door: Option<Door>,
    /// What `/v1/info` says.
    pub info: Load<Info>,
    /// Who is signed in.
    pub me: Load<model::User>,
    /// The sign-in form.
    pub form: SignInForm,
    /// What a person is told once (a session that ended…).
    pub notice: Option<String>,
    /// The screen shown.
    pub screen: Screen,
    /// The state of the server.
    pub status: Load<model::Status>,
    /// The applications.
    pub apps: Load<Vec<model::App>>,
    /// The application shown.
    pub app: Load<model::AppDetail>,
    /// Its last deployments.
    pub deployments: Load<Vec<model::Deployment>>,
    /// The deployments followed live.
    pub live: LiveDeployments,
    /// The live stream.
    pub live_state: LiveState,
    /// The tab of the application shown.
    pub app_tab: AppTab,
    /// The lines of its log shown.
    pub logs: Load<Vec<model::LogLine>>,
    /// The text searched in them.
    pub log_query: String,
    /// Whether new lines are followed.
    pub following: bool,
    following_pending: bool,
    /// What the application uses.
    pub app_metrics: Load<model::History<model::AppSample>>,
    /// The requests the proxy counted for the application.
    pub app_traffic: Load<model::Traffic>,
    /// What the application used over the last days.
    pub app_usage: Load<model::Usage>,
    /// The backups of the application shown.
    pub backups: Load<backups::Backups>,
    /// Whether those of the server go nowhere.
    pub backups_off: bool,
    /// What would be lost of it, and how long it would take to be back.
    pub recovery: Load<backups::Recovery>,
    /// What answers before the instances of the application shown.
    pub app_edge: Load<edge::AppEdge>,
    /// The vulnerabilities of the application shown.
    pub vulnerabilities: Load<security::Vulnerabilities>,
    /// The one being accepted, and why.
    pub waiving: Option<(String, String)>,
    /// The programs that act by themselves, and the rules of access.
    pub identities: identities::Identities,
    /// The machines that answer the visitors near them.
    pub edges: Vec<edge::Edge>,
    /// What calls the application shown by itself.
    pub triggers: Load<executions::Triggers>,
    /// What was called of it.
    pub executions: Load<Vec<executions::Execution>>,
    /// The one shown whole.
    pub execution: Load<executions::Whole>,
    /// What the server uses.
    pub host_metrics: Load<model::History<model::HostSample>>,
    /// Its domains.
    pub domains: Load<Vec<model::Domain>>,
    /// A domain being added.
    pub new_domain: String,
    /// The environment it is for.
    pub domain_env: String,
    /// A secret being set: its name, its value (gone once sent).
    pub secret_form: (String, String),
    /// The image of a new application.
    pub image_form: images::ImageForm,
    /// What is being done with the files of this device.
    pub files_form: files::FilesForm,
    /// Where touching the screen chooses files, as drawn last.
    pub(crate) choose_at: Option<(egui::Rect, &'static str)>,
    /// The accounts of the registries.
    pub registry_form: registries::RegistryForm,
    /// Those of the whole project of the application are shown.
    pub secrets_of_project: bool,
    /// Its variables, in the environment shown.
    pub variables: Load<variables::Variables>,
    /// The environment they are of.
    pub variables_env: String,
    /// A variable being written.
    pub variable_form: variables::VariableForm,
    /// Its secrets.
    pub secrets: Load<Vec<model::SecretInfo>>,
    /// The users.
    pub users: Load<Vec<model::User>>,
    /// A user being created.
    pub user_form: UserForm,
    /// The user being changed, and the role chosen.
    pub user_changed: Option<(String, String)>,
    /// What the last action said (an error, or what to do next).
    pub said: Option<(bool, String)>,
    /// The language of the interface.
    pub lang: Lang,
    /// Light colors instead of dark ones.
    pub light: bool,
    painted: Option<(bool, Lang)>,
    typing: Typing,
    /// Whether the menu is unfolded, on a phone.
    pub menu_open: bool,
    /// What is searched everywhere.
    pub search: String,
    /// The applications kept first.
    pub favorites: std::collections::BTreeSet<String>,
    /// The applications ticked, for an action on several at once.
    pub selected: std::collections::BTreeSet<String>,
    /// The action on several under way.
    pub(crate) grouped: Option<more::Grouped>,
    /// The nodes of the cluster.
    pub nodes: Load<Vec<model::Node>>,
    /// The regions.
    pub regions: Load<Vec<regions::Region>>,
    /// The servers of the regions.
    pub clusters: Vec<regions::Cluster>,
    /// The link of this server with a global one.
    pub link: Option<regions::Link>,
    /// The servers this Control Plane goes on with.
    pub quorum: Option<regions::Quorum>,
    /// What is typed on their page.
    pub region_form: regions::RegionForm,
    /// The virtual machines.
    pub machines: machines::Machines,
    /// The databases of the applications.
    pub databases: databases::Databases,
    /// What is installed from the catalogue.
    pub services: services::Services,
    /// What the organisations pay.
    pub bills: bills::Bills,
    /// What is recommended.
    pub advice: advice::Advice,
    /// The buckets.
    pub buckets: buckets::Buckets,
    /// What is copied elsewhere.
    pub copies: copies::Copies,
    /// An application being brought back, and how it is backed up.
    pub restoring: restore::Form,
    /// Where HOSTRIX itself is.
    pub address: address::Place,
    /// A channel of the alerts being typed.
    pub channel: channels::Form,
    /// What the server gives beside the applications.
    pub supply: supply::Supply,
    /// What the last action said that was drawn last, and since when, by the
    /// clock of the page.
    said_since: Option<(String, f64)>,
    /// The provider people sign in with.
    pub provider: provider::SignIn,
    /// Where the logs are sent.
    pub sending: sending::Sending,
    /// An address to open at the next frame: a file to be taken.
    pub to_open: Option<String>,
    /// The machine being added to the nodes.
    pub joining: joining::Form,
    /// The backups of the server.
    pub destination: destination::Destination,
    /// A command run by hand.
    pub once: executions::Once,
    /// The last requests of the application shown.
    pub requests: requests::Requests,
    /// What the applications deleted had.
    pub gone: gone::Aside,
    /// The incidents, the newest first.
    pub incidents: Load<Vec<model::Incident>>,
    /// The one shown whole.
    pub incident: incident::Shown,
    /// What waits for the answer of the person.
    pub approvals: approvals::Approvals,
    /// What is about to be done to the application shown.
    pub acting: deploy::Acting,
    /// One's own account.
    pub mine: me::Me,
    /// The notifications of this device.
    pub notify: notify::Notify,
    /// A change made from one of the pages below.
    pub managing: manage::Manage,
    /// The organisations.
    pub organizations: organizations::Organizations,
    /// Who did what.
    pub journal: journal::Journal,
    /// The plugins and the updates.
    pub extensions: extensions::Extensions,
    /// The server of a region.
    pub cluster: cluster::Shown,
    /// What the application shown needs, follows and keeps.
    pub settings: settings::Settings,
    /// What is kept on this device.
    pub offline: offline::Offline,
    /// The link the page was opened with.
    pub welcome: Option<welcome::Welcome>,
    /// The channels of the alerts and their last deliveries.
    pub alerts: Load<model::Alerts>,
    /// The language runtimes.
    pub runtimes: Load<Vec<model::RuntimeInfo>>,
    /// The embedded database.
    pub database: Load<model::DatabaseInfo>,
    /// The GitHub App.
    pub github: Load<github::Github>,
    /// The repositories it reaches.
    pub repositories: Load<Vec<github::Repository>>,
    /// What is typed on the page of GitHub.
    pub github_form: github::GithubForm,
    /// The screen to show first, back from elsewhere.
    landing: Option<Screen>,
}

impl std::fmt::Debug for Dashboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dashboard")
            .field("screen", &self.screen)
            .field("signed_in", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

fn parse<T: DeserializeOwned>(answer: &Answer) -> Load<T> {
    match answer {
        Ok(body) => serde_json::from_str(body).map_or_else(
            |e| {
                Load::Failed(i18n::fill(
                    i18n::t("the server answered oddly: {}"),
                    &[&e.to_string()],
                ))
            },
            Load::Loaded,
        ),
        Err(failure) => Load::Failed(problem(failure)),
    }
}

/// The message of a problem the API answered (`{"detail": …}`), or the
/// failure as it is.
pub fn problem(failure: &Failure) -> String {
    let said = serde_json::from_str::<serde_json::Value>(&failure.message)
        .ok()
        .and_then(|v| {
            let said = v.get("detail").or_else(|| v.get("title"))?;
            said.as_str().map(str::to_owned)
        })
        .unwrap_or_else(|| failure.message.clone());
    // For a person, what is wrong is enough: not the kind of the error.
    match said.strip_prefix("invalid input: ") {
        Some(why) => why.to_owned(),
        None => said,
    }
}

impl Dashboard {
    /// The dashboard, on `platform`; signed in already when the tab kept a
    /// session.
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        let token = platform.recall();
        let (lang, light, favorites) = more::preferences(platform.as_ref());
        let mut dashboard = Dashboard {
            lang,
            light,
            painted: None,
            typing: Typing::default(),
            menu_open: false,
            search: String::new(),
            favorites,
            selected: std::collections::BTreeSet::new(),
            grouped: None,
            nodes: Load::NotAsked,
            regions: Load::NotAsked,
            clusters: Vec::new(),
            link: None,
            quorum: None,
            region_form: regions::RegionForm::default(),
            machines: machines::Machines::default(),
            databases: databases::Databases::default(),
            services: services::Services::default(),
            bills: bills::Bills::default(),
            advice: advice::Advice::default(),
            buckets: buckets::Buckets::default(),
            copies: copies::Copies::default(),
            restoring: restore::Form::default(),
            address: address::Place::default(),
            channel: channels::Form::default(),
            supply: supply::Supply::default(),
            joining: joining::Form::default(),
            said_since: None,
            provider: provider::SignIn::default(),
            sending: sending::Sending::default(),
            to_open: None,
            destination: destination::Destination::default(),
            gone: gone::Aside::default(),
            requests: requests::Requests::default(),
            once: executions::Once::default(),
            incidents: Load::NotAsked,
            incident: incident::Shown::default(),
            approvals: approvals::Approvals::default(),
            acting: deploy::Acting::default(),
            mine: me::Me::default(),
            managing: manage::Manage::default(),
            organizations: organizations::Organizations::default(),
            journal: journal::Journal::default(),
            extensions: extensions::Extensions::default(),
            cluster: cluster::Shown::default(),
            settings: settings::Settings::default(),
            offline: offline::Offline::kept(platform.as_ref()),
            notify: notify::Notify::default(),
            welcome: None,
            alerts: Load::NotAsked,
            runtimes: Load::NotAsked,
            database: Load::NotAsked,
            github: Load::NotAsked,
            repositories: Load::NotAsked,
            github_form: github::GithubForm::default(),
            landing: None,
            platform,
            inbox: Arc::default(),
            me: if token.is_some() {
                Load::Loading
            } else {
                Load::NotAsked
            },
            token,
            door: None,
            info: Load::NotAsked,
            form: SignInForm::default(),
            notice: None,
            screen: Screen::Overview,
            status: Load::NotAsked,
            apps: Load::NotAsked,
            app: Load::NotAsked,
            deployments: Load::NotAsked,
            live: LiveDeployments::new(),
            live_state: LiveState::Off,
            app_tab: AppTab::Overview,
            logs: Load::NotAsked,
            log_query: String::new(),
            following: false,
            following_pending: false,
            app_metrics: Load::NotAsked,
            app_traffic: Load::NotAsked,
            app_usage: Load::NotAsked,
            backups: Load::NotAsked,
            backups_off: false,
            recovery: Load::NotAsked,
            app_edge: Load::NotAsked,
            vulnerabilities: Load::NotAsked,
            waiving: None,
            identities: identities::Identities::default(),
            edges: Vec::new(),
            triggers: Load::NotAsked,
            executions: Load::NotAsked,
            execution: Load::NotAsked,
            host_metrics: Load::NotAsked,
            domains: Load::NotAsked,
            new_domain: String::new(),
            domain_env: "production".to_owned(),
            secret_form: (String::new(), String::new()),
            image_form: images::ImageForm::default(),
            files_form: files::FilesForm::default(),
            choose_at: None,
            registry_form: registries::RegistryForm::default(),
            secrets_of_project: false,
            variables: Load::NotAsked,
            variables_env: "production".to_owned(),
            variable_form: variables::VariableForm::default(),
            secrets: Load::NotAsked,
            users: Load::NotAsked,
            user_changed: None,
            user_form: UserForm {
                role: "developer".into(),
                ..UserForm::default()
            },
            said: None,
        };
        dashboard.door = dashboard.platform.door();
        dashboard.knock();
        dashboard.arrive();
        if let Some(link) = dashboard.platform.link() {
            dashboard.welcome_with(link);
        }
        dashboard
    }

    /// Whether a session is open.
    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    /// Where the browser says how it stands with notifications.
    fn on_here(&self, why: notify::Why) -> notify::OnHere {
        let inbox = Arc::clone(&self.inbox);
        Box::new(move |here| {
            inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Arrived::Here(why, here));
        })
    }

    fn send(
        &self,
        method: &'static str,
        path: String,
        body: Option<String>,
        wrap: impl FnOnce(Answer) -> Message + Send + 'static,
    ) {
        self.send_with(method, path, body, false, wrap);
    }

    /// The same; with the files chosen here when `files`.
    fn send_with(
        &self,
        method: &'static str,
        path: String,
        body: Option<String>,
        files: bool,
        wrap: impl FnOnce(Answer) -> Message + Send + 'static,
    ) {
        let inbox = Arc::clone(&self.inbox);
        let (asked, wrap) = (path.clone(), Box::new(wrap));
        let done = move |answer| {
            inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Arrived::Answer(method, asked, answer, wrap));
        };
        if let Some(held) = self.held_back(method, &path) {
            return done(Err(held));
        }
        let call = Call {
            method,
            path,
            body,
            token: self.token.clone(),
        };
        match files {
            true => self.platform.send_chosen(call, Box::new(done)),
            false => self.platform.call(call, Box::new(done)),
        }
    }

    /// Asks `/v1/info` (again).
    pub fn ask_info(&mut self) {
        self.info = Load::Loading;
        self.send("GET", "/v1/info".into(), None, Message::Info);
    }

    /// Sends the sign-in form.
    pub fn sign_in(&mut self) {
        let mut body = serde_json::json!({
            "email": self.form.email.trim(),
            "password": self.form.password,
        });
        if self.form.needs_code && !self.form.code.trim().is_empty() {
            body["code"] = serde_json::Value::String(self.form.code.trim().to_owned());
        }
        if let Some(device) = self.platform.device() {
            body["device"] = serde_json::Value::String(device);
        }
        self.form.sending = true;
        self.form.error = None;
        self.send(
            "POST",
            "/v1/auth/sign-in".into(),
            Some(body.to_string()),
            Message::SignedIn,
        );
    }

    /// Asks where to sign in with the provider, then goes there.
    pub fn sign_in_with_provider(&mut self) {
        self.form.sending = true;
        self.form.error = None;
        self.send(
            "POST",
            "/v1/auth/oidc/start".into(),
            Some("{}".into()),
            Message::Provider,
        );
    }

    fn leave_with(&mut self, answer: &Answer) {
        match parse::<model::Started>(answer) {
            // Still sending: the page is about to be left.
            Load::Loaded(started) => self.platform.leave(&started.url, &started.ticket),
            Load::Failed(why) => {
                self.form.sending = false;
                self.form.error = Some(why);
            }
            _ => self.form.sending = false,
        }
    }

    /// Back from the provider, if one is: the sign-in is finished.
    fn arrive(&mut self) {
        // Read in any case: the address must not keep it.
        let Some(arrival) = self.platform.arrival() else {
            return;
        };
        if arrival.ticket == github::TICKET {
            self.back_from_github(&arrival.state, arrival.code.as_deref());
            return;
        }
        if self.token.is_some() {
            return;
        }
        let Some(code) = arrival.code else {
            self.form.error = Some(i18n::t("The provider signed nobody in.").to_owned());
            return;
        };
        self.form.ticket = Some(arrival.ticket);
        self.finish(serde_json::json!({
            "state": arrival.state,
            "authorization_code": code,
        }));
    }

    /// Sends the code the account asked for, after the provider.
    pub fn finish_with_code(&mut self) {
        self.finish(serde_json::json!({ "code": self.form.code.trim() }));
    }

    fn finish(&mut self, mut body: serde_json::Value) {
        body["ticket"] = self.form.ticket.clone().into();
        if let Some(device) = self.platform.device() {
            body["device"] = device.into();
        }
        self.form.sending = true;
        self.form.error = None;
        self.send(
            "POST",
            "/v1/auth/oidc/finish".into(),
            Some(body.to_string()),
            Message::SignedIn,
        );
    }

    /// Asks the way back to the application someone came from, once they
    /// are signed in.
    fn knock(&mut self) {
        let Some(door) = &self.door else { return };
        if self.token.is_some() {
            let body = serde_json::to_string(door).ok();
            self.send("POST", "/v1/doors".into(), body, Message::Door);
        }
    }

    /// Why one is asked to sign in, when an application asks it.
    pub(crate) fn sent_by(&self) -> Option<String> {
        let (_, rest) = self.door.as_ref()?.url.split_once("://")?;
        let host = rest.split(['/', '?']).next().unwrap_or_default();
        Some(i18n::fill(i18n::t("Sign in to open {}."), &[host]))
    }

    fn go_back(&mut self, answer: &Answer) {
        #[derive(Deserialize)]
        struct Way {
            url: String,
        }
        // Signed in again, it is asked again.
        if self.expired(answer) {
            return self.knock();
        }
        self.door = None;
        match parse::<Way>(answer) {
            Load::Loaded(way) => self.platform.door_open(Some(&way.url)),
            Load::Failed(why) => {
                self.platform.door_open(None);
                self.said = Some((false, why));
            }
            _ => {}
        }
    }

    /// Closes the session, here and on the server.
    pub fn sign_out(&mut self) {
        if self.token.is_some() {
            self.send("POST", "/v1/auth/sign-out".into(), None, |_| {
                Message::Ignored
            });
        }
        self.forget_session(None);
    }

    fn forget_session(&mut self, notice: Option<String>) {
        self.erase_copies();
        self.token = None;
        self.platform.remember(None);
        self.me = Load::NotAsked;
        self.status = Load::NotAsked;
        self.apps = Load::NotAsked;
        self.app = Load::NotAsked;
        self.deployments = Load::NotAsked;
        self.live.clear();
        self.live_state = LiveState::Off;
        self.screen = Screen::Overview;
        self.notice = notice;
        self.logs = Load::NotAsked;
        self.following = false;
        self.app_metrics = Load::NotAsked;
        self.app_traffic = Load::NotAsked;
        self.app_usage = Load::NotAsked;
        self.backups = Load::NotAsked;
        self.recovery = Load::NotAsked;
        self.app_edge = Load::NotAsked;
        self.vulnerabilities = Load::NotAsked;
        self.waiving = None;
        self.edges.clear();
        self.triggers = Load::NotAsked;
        self.executions = Load::NotAsked;
        self.execution = Load::NotAsked;
        self.host_metrics = Load::NotAsked;
        self.domains = Load::NotAsked;
        self.variables = Load::NotAsked;
        self.variable_form = variables::VariableForm::default();
        self.secrets = Load::NotAsked;
        self.image_form = images::ImageForm::default();
        self.files_form = files::FilesForm::default();
        self.platform.forget_chosen();
        self.registry_form = registries::RegistryForm::default();
        self.secret_form = (String::new(), String::new());
        self.users = Load::NotAsked;
        self.user_changed = None;
        self.said = None;
        self.search.clear();
        self.selected.clear();
        self.grouped = None;
        self.nodes = Load::NotAsked;
        self.regions = Load::NotAsked;
        self.clusters.clear();
        self.link = None;
        self.region_form = regions::RegionForm::default();
        self.machines = machines::Machines::default();
        self.databases = databases::Databases::default();
        self.services = services::Services::default();
        self.bills = bills::Bills::default();
        self.advice = advice::Advice::default();
        self.buckets = buckets::Buckets::default();
        self.copies = copies::Copies::default();
        self.address = address::Place::default();
        self.channel = channels::Form::default();
        self.supply = supply::Supply::default();
        self.joining = joining::Form::default();
        self.provider = provider::SignIn::default();
        self.sending = sending::Sending::default();
        self.destination = destination::Destination::default();
        self.gone = gone::Aside::default();
        self.requests = requests::Requests::default();
        self.once = executions::Once::default();
        self.incidents = Load::NotAsked;
        self.incident = incident::Shown::default();
        self.approvals = approvals::Approvals::default();
        self.acting = deploy::Acting::default();
        self.mine = me::Me::default();
        self.notify = notify::Notify::default();
        self.managing = manage::Manage::default();
        self.organizations = organizations::Organizations::default();
        self.journal = journal::Journal::default();
        self.extensions = extensions::Extensions::default();
        self.cluster = cluster::Shown::default();
        self.settings = settings::Settings::default();
        self.alerts = Load::NotAsked;
        self.runtimes = Load::NotAsked;
        self.database = Load::NotAsked;
        self.github = Load::NotAsked;
        self.repositories = Load::NotAsked;
        self.github_form = github::GithubForm::default();
    }

    /// Shows `screen`, asking what it needs.
    pub fn open(&mut self, screen: Screen) {
        self.another_screen();
        self.managing.armed = None;
        if self.screen != screen {
            // Shown once: not again from another page.
            self.managing.given = None;
            self.leave_files();
        }
        match &screen {
            Screen::Overview => {
                self.status = Load::Loading;
                self.send("GET", "/v1/status".into(), None, Message::Status);
            }
            Screen::Apps => {
                self.apps = Load::Loading;
                self.send("GET", "/v1/apps".into(), None, Message::Apps);
            }
            Screen::Server => {
                self.status = Load::Loading;
                self.send("GET", "/v1/status".into(), None, Message::Status);
                self.ask(
                    Key::HostMetrics,
                    "GET",
                    "/v1/metrics?window=1h".into(),
                    None,
                );
                self.address.seen = Load::Loading;
                self.ask_address();
                self.ask_sending(None);
            }
            Screen::Users => {
                self.users = Load::Loading;
                self.said = None;
                self.ask(Key::Users, "GET", "/v1/users".into(), None);
                self.ask_identities();
                self.ask_provider();
            }
            Screen::Nodes => {
                self.said = None;
                self.nodes = Load::Loading;
                self.ask(Key::Nodes, "GET", "/v1/nodes".into(), None);
            }
            Screen::Regions => {
                self.said = None;
                self.region_form = regions::RegionForm::default();
                self.ask_regions();
            }
            Screen::Machines => {
                self.said = None;
                self.ask_machines();
            }
            Screen::Services => {
                self.said = None;
                self.ask_services();
            }
            Screen::Bills => {
                self.said = None;
                self.ask_bills();
            }
            Screen::Advice => {
                self.said = None;
                self.advice.answering = None;
                self.ask_advice();
            }
            Screen::Databases => {
                self.said = None;
                self.ask_databases();
            }
            Screen::Approvals => {
                self.said = None;
                self.approvals.answering = None;
                self.ask_approvals();
                self.ask_mended();
            }
            Screen::Incident(id) => {
                self.said = None;
                self.ask_incident(*id);
            }
            Screen::Me => {
                self.said = None;
                self.mine.form = me::MeForm::default();
                self.mine.factor = None;
                self.ask_sessions();
                self.ask_tokens();
                self.ask_notify();
            }
            Screen::Organizations => {
                self.said = None;
                self.ask_organizations();
            }
            Screen::Journal => {
                self.said = None;
                self.journal = journal::Journal::default();
                self.ask_journal(false);
                if self.users == Load::NotAsked {
                    // Who the numbers of the log are.
                    self.ask(Key::Users, "GET", "/v1/users".into(), None);
                }
            }
            Screen::Extensions => {
                self.said = None;
                self.ask_extensions();
            }
            Screen::Cluster(name) => {
                self.said = None;
                self.ask_cluster(name);
            }
            Screen::Backups => {
                self.said = None;
                self.ask_destination();
                self.gone = gone::Aside::default();
                self.ask_gone();
            }
            Screen::Buckets => {
                self.said = None;
                self.ask_buckets();
            }
            Screen::Alerts => {
                self.said = None;
                self.incidents = Load::Loading;
                self.ask(Key::Incidents, "GET", "/v1/incidents?limit=50".into(), None);
                self.alerts = Load::Loading;
                self.ask(Key::Alerts, "GET", "/v1/alerts".into(), None);
            }
            Screen::Runtimes => {
                self.runtimes = Load::Loading;
                self.ask(Key::Runtimes, "GET", "/v1/runtimes".into(), None);
            }
            Screen::Database => {
                self.database = Load::Loading;
                self.ask(Key::Database, "GET", "/v1/database".into(), None);
            }
            Screen::Github => {
                self.said = None;
                self.github_form.new_app = None;
                self.github_form.forgetting = false;
                self.ask_github();
            }
            Screen::App(name) => {
                self.app_tab = AppTab::Overview;
                "production".clone_into(&mut self.variables_env);
                self.secrets_of_project = false;
                "production".clone_into(&mut self.domain_env);
                self.variable_form = variables::VariableForm::default();
                self.following = false;
                self.said = None;
                self.acting = deploy::Acting::default();
                self.settings = settings::Settings::default();
                self.requests = requests::Requests::default();
                self.once = executions::Once::default();
                self.app = Load::Loading;
                self.deployments = Load::Loading;
                let shown = name.clone();
                self.send("GET", format!("/v1/apps/{name}"), None, move |a| {
                    Message::App(shown, a)
                });
                self.ask_deployments(name);
            }
        }
        self.search.clear();
        self.menu_open = false;
        self.screen = screen;
    }

    fn ask_deployments(&self, name: &str) {
        let shown = name.to_owned();
        self.send(
            "GET",
            format!("/v1/apps/{name}/deployments?limit=10"),
            None,
            move |a| Message::Deployments(shown, a),
        );
    }

    fn open_live(&mut self) {
        self.live_state = LiveState::Connecting;
        self.send("POST", "/v1/events/ticket".into(), None, Message::Ticket);
    }

    /// A failure that means the session is over.
    fn expired(&mut self, answer: &Answer) -> bool {
        if matches!(answer, Err(Failure { status: 401, .. })) && self.token.is_some() {
            self.forget_session(Some(i18n::t("Your session ended: sign in again.").into()));
            return true;
        }
        false
    }

    /// Takes the answers arrived since the last frame.
    pub fn receive(&mut self) {
        let arrived: Vec<Arrived> =
            std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        for one in arrived {
            match one {
                Arrived::Answer(method, path, answer, wrap) => {
                    let answer = self.through(method, &path, answer);
                    self.take(wrap(answer));
                }
                Arrived::Live(live) => self.take(Message::Live(live)),
                Arrived::Here(why, here) => self.stands(why, here),
            }
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Ignored => {}
            Message::Data(key, answer) => {
                if !self.expired(&answer) {
                    self.data(key, answer);
                }
            }
            Message::Info(answer) => self.info = parse(&answer),
            Message::SignedIn(answer) => self.signed_in_with(answer),
            Message::Provider(answer) => self.leave_with(&answer),
            Message::Me(answer) => {
                if !self.expired(&answer) {
                    self.me = match parse::<model::Me>(&answer) {
                        Load::Loaded(me) => Load::Loaded(me.user),
                        Load::Failed(why) => Load::Failed(why),
                        _ => Load::NotAsked,
                    };
                }
            }
            Message::Status(answer) => {
                if !self.expired(&answer) {
                    self.status = parse(&answer);
                }
            }
            Message::Apps(answer) => {
                if !self.expired(&answer) {
                    self.apps = parse(&answer);
                }
            }
            Message::App(name, answer) => {
                if !self.expired(&answer) && self.screen == Screen::App(name) {
                    self.app = parse(&answer);
                }
            }
            Message::Deployments(name, answer) => {
                if !self.expired(&answer) && self.screen == Screen::App(name) {
                    self.deployments = parse(&answer);
                }
            }
            Message::Ticket(answer) => {
                if !self.expired(&answer) {
                    self.live_with(&answer);
                }
            }
            Message::Door(answer) => self.go_back(&answer),
            Message::Welcomed(answer) => self.welcomed(&answer),
            Message::AccountMade(answer) => self.account_made(answer),
            Message::Live(Live::Opened) => self.live_state = LiveState::On,
            Message::Live(Live::Closed) => {
                self.live_state = LiveState::Closed(self.platform.now());
            }
            Message::Live(Live::Message(text)) => self.event(&text),
        }
    }

    fn signed_in_with(&mut self, answer: Answer) {
        self.form.sending = false;
        match answer {
            Ok(body) => match serde_json::from_str::<model::SignedIn>(&body) {
                Ok(signed) => {
                    self.platform.remember(Some(&signed.token));
                    if let Some(device) = &signed.device_token {
                        self.platform.keep_device(device);
                    }
                    self.token = Some(signed.token);
                    self.copies_of(&signed.user.id);
                    let who = signed.user.id.clone();
                    self.me = Load::Loaded(signed.user);
                    self.form = SignInForm {
                        email: self.form.email.clone(),
                        ..SignInForm::default()
                    };
                    self.notice = None;
                    self.notices_of(&who);
                    self.open(Screen::Overview);
                    if let Some(screen) = self.landing.take() {
                        self.open(screen);
                    }
                    self.ask_approvals();
                    self.open_live();
                    self.knock();
                }
                Err(e) => {
                    self.form.error = Some(i18n::fill(
                        i18n::t("the server answered oddly: {}"),
                        &[&e.to_string()],
                    ));
                }
            },
            Err(failure) => {
                let message = problem(&failure);
                if message.to_lowercase().contains("code") {
                    self.form.needs_code = true;
                } else if self.form.ticket.take().is_some() {
                    // Over: the next one begins anew.
                    self.form.needs_code = false;
                }
                self.form.code.clear();
                self.form.password.clear();
                self.form.error = Some(message);
            }
        }
    }

    fn live_with(&mut self, answer: &Answer) {
        let Load::Loaded(ticket) = parse::<model::Ticket>(answer) else {
            self.live_state = LiveState::Closed(self.platform.now());
            return;
        };
        let inbox = Arc::clone(&self.inbox);
        self.platform.live(
            &format!(
                "/v1/events?ticket={}&replay=true&kinds=deployment_queued,deployment_step,deployment_succeeded,deployment_failed,repair_changed,recommendation_changed",
                ticket.ticket
            ),
            Box::new(move |live| {
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Arrived::Live(live));
            }),
        );
    }

    fn event(&mut self, text: &str) {
        let Ok(event) = serde_json::from_str::<model::LiveEvent>(text) else {
            return;
        };
        if matches!(
            event.kind.as_str(),
            "repair_changed" | "recommendation_changed"
        ) {
            // Something may wait, or wait no more.
            self.ask_approvals();
            if self.screen == Screen::Approvals {
                self.ask_mended();
            }
            return;
        }
        let finished = matches!(
            event.kind.as_str(),
            "deployment_succeeded" | "deployment_failed"
        );
        if model::follow(&mut self.live, &event)
            && finished
            && let Screen::App(name) = self.screen.clone()
        {
            // The list says how it ended.
            self.ask_deployments(&name);
            self.ask_called(&name);
        }
    }

    /// What happens on its own: the first questions, the live stream
    /// opened again after a drop.
    pub fn tick(&mut self) {
        self.receive();
        if self.info == Load::NotAsked {
            self.ask_info();
        }
        self.try_again();
        self.follow_notice();
        self.follow_once();
        if self.token.is_some() {
            if self.me == Load::Loading && self.status == Load::NotAsked {
                // A session kept by the tab: who is it, is it still valid?
                self.send("GET", "/v1/me".into(), None, Message::Me);
                self.open(Screen::Overview);
                if let Some(screen) = self.landing.take() {
                    self.open(screen);
                }
                self.ask_approvals();
                self.open_live();
            }
            if let LiveState::Closed(at) = self.live_state
                && self.platform.now() - at >= RECONNECT_AFTER
            {
                self.open_live();
            }
        }
    }

    /// The colors of HOSTRIX on `ctx`, dark, and its sizes.
    pub fn style(ctx: &egui::Context) {
        Self::paint(ctx, false);
    }

    /// The colors of HOSTRIX on `ctx`: dark, or light when asked. What the
    /// system prefers is not followed: the choice is the person's.
    pub fn paint(ctx: &egui::Context, light: bool) {
        let mut dark = egui::Visuals::dark();
        dark.selection.bg_fill = ACCENT;
        dark.hyperlink_color = ACCENT;
        dark.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT);
        ctx.set_visuals_of(egui::Theme::Dark, dark);
        // On white, the emerald is darker: it stays readable.
        let deep = egui::Color32::from_rgb(4, 120, 87);
        let mut bright = egui::Visuals::light();
        bright.selection.bg_fill = egui::Color32::from_rgb(167, 243, 208);
        bright.selection.stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(6, 78, 59));
        bright.hyperlink_color = deep;
        bright.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, deep);
        ctx.set_visuals_of(egui::Theme::Light, bright);
        ctx.set_theme(if light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        });
        // Made for fingers: larger text, buttons and fields than egui's.
        ctx.all_styles_mut(touch);
    }

    /// Draws one frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        // What is drawn and said in this frame is in its language and colors.
        i18n::speak(self.lang);
        ui::paint_light(self.light);
        if self.painted != Some((self.light, self.lang)) {
            Self::paint(ui.ctx(), self.light);
            self.platform.page(self.light, self.lang);
            self.painted = Some((self.light, self.lang));
        }
        // The whole screen: nothing else clears it in the colors chosen.
        let screen = ui.ctx().content_rect();
        ui.ctx()
            .layer_painter(egui::LayerId::background())
            .rect_filled(screen, 0.0, ui::background());
        self.tick();
        self.choose_at = None;
        let dropped = ui.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        if !dropped.is_empty() {
            self.platform.dropped(dropped);
        }
        ui::draw(self, ui);
        self.platform.choose_at(self.choose_at);
        self.leave_field(ui.ctx());
        if self.waiting() {
            // Answers come outside of a frame.
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    /// Has the browser forget what was typed in the field left: it would
    /// come before the first letter of the next one, a password included.
    /// egui asks for it itself, in the frame that changes of field; it is
    /// lost when that frame is drawn twice, or says that nothing is typed in.
    fn leave_field(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        if self.typing.frame != frame {
            self.typing.frame = frame;
            self.typing.before = self.typing.now;
            self.typing.asked = self.typing.asks;
        }
        self.typing.now = ctx.memory(egui::Memory::focused);
        let asks = self.typing.asked || self.typing.before != self.typing.now;
        if asks {
            ctx.memory_mut(egui::Memory::interrupt_ime);
        }
        // Heard once a field says it is typed in.
        self.typing.asks = asks && ctx.output(|output| output.ime.is_none());
    }

    fn waiting(&self) -> bool {
        self.form.sending
            || self.files_form.sending
            || matches!(self.info, Load::Loading)
            || matches!(self.status, Load::Loading)
            || matches!(self.apps, Load::Loading)
            || matches!(self.app, Load::Loading)
            || self.grouped.is_some()
            || matches!(self.nodes, Load::Loading)
            || matches!(self.regions, Load::Loading)
            || self.region_form.sending
            || self.machines.waiting()
            || self.databases.waiting()
            || self.services.waiting()
            || self.bills.waiting()
            || self.advice.waiting()
            || self.buckets.waiting()
            || self.copies.sending
            || self.channel.sending
            || self.supply.sending
            || matches!(self.destination.seen, Load::Loading)
            || self.approvals.sending
            || matches!(self.approvals.waiting, Load::Loading)
            || self.acting.sending
            || matches!(self.acting.releases, Load::Loading)
            || matches!(self.acting.estimate, Load::Loading)
            || self.mine.waiting()
            || self.notify.sending
            || matches!(self.notify.list, Load::Loading)
            || self.managing.sending
            || self.organizations.waiting()
            || matches!(self.journal.entries, Load::Loading)
            || matches!(self.journal.integrity, Load::Loading)
            || matches!(self.extensions.plugins, Load::Loading)
            || matches!(self.extensions.offers, Load::Loading)
            || matches!(self.cluster.whole, Load::Loading)
            || self.offline.reading()
            || self.incident.sending
            || matches!(self.incident.whole, Load::Loading)
            || self.welcome.as_ref().is_some_and(welcome::Welcome::waiting)
            || matches!(self.incidents, Load::Loading)
            || matches!(self.runtimes, Load::Loading)
            || matches!(self.database, Load::Loading)
            || matches!(self.github, Load::Loading)
            || matches!(self.repositories, Load::Loading)
            || self.github_form.sending
            || self.github_form.new_app.as_ref().is_some_and(|n| n.sending)
            || !matches!(self.live_state, LiveState::On | LiveState::Off)
            || self.live.values().any(|d| d.done.is_none())
    }
}

#[cfg(test)]
mod tests;
