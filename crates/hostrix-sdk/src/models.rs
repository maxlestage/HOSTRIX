//! What the API answers, as Rust values.
//!
//! Each of these reads the answer of one route. A field the API adds later
//! is ignored, so a client built today keeps working with a newer server.
//! What is a word among a few (`status`, `level`, `role`…) is kept as the
//! API writes it, for the same reason. What is a secret (a token, a private
//! key) never shows when the value is printed with `{:?}`.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `GET /health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// `ok` or `degraded`.
    pub status: String,
    /// How the database is.
    pub database: String,
}

/// The versions of the API a server speaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiVersions {
    /// The one it answers by default.
    pub version: String,
    /// All it answers.
    pub supported: Vec<String>,
}

/// `GET /v1/info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    /// The version of hostrixd.
    pub version: String,
    /// The versions of its API.
    pub api: ApiVersions,
    /// The public address of the dashboard, when it has one.
    pub public_url: Option<String>,
    /// The provider people may sign in with in a browser, by its name.
    #[serde(default)]
    pub sign_in_with: Option<String>,
    /// Since when it runs.
    pub started_at: DateTime<Utc>,
    /// For how long, in seconds.
    pub uptime_secs: u64,
}

/// A user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    /// Starts with `usr_`.
    pub id: String,
    /// Their e-mail address.
    pub email: String,
    /// Their name.
    pub name: String,
    /// `guest`, `viewer`, `billing`, `developer`, `operator`, `security`,
    /// `admin` or `owner`.
    pub role: String,
    /// Whether two-factor authentication is on.
    pub two_factor: bool,
    /// Whether they are locked out.
    pub disabled: bool,
    /// Whether it is a program: a service account.
    #[serde(default)]
    pub service: bool,
    /// When the account was made.
    pub created_at: DateTime<Utc>,
}

/// A session, opened by signing in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Its identifier.
    pub id: String,
    /// When it ends.
    pub expires_at: DateTime<Utc>,
}

/// `POST /v1/auth/sign-in`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedIn {
    /// The token of the session: the client keeps it.
    pub token: String,
    /// The session.
    pub session: Session,
    /// Who signed in.
    pub user: User,
    /// Whether it is the first time from this device.
    pub new_device: bool,
    /// What to send as `device` the next times, to be known again.
    #[serde(default)]
    pub device_token: Option<String>,
}

impl fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedIn")
            .field("token", &"***")
            .field("session", &self.session)
            .field("user", &self.user)
            .field("new_device", &self.new_device)
            .field("device_token", &self.device_token.as_ref().map(|_| "***"))
            .finish()
    }
}

/// A role given somewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Given {
    /// The role.
    pub role: String,
    /// The organisation it is given on, or of the project.
    pub organization: Option<String>,
    /// The project it is given on.
    pub project: Option<String>,
    /// The application it is given on, or of the environment.
    pub app: Option<String>,
    /// The name of that application.
    pub app_name: Option<String>,
    /// The environment it is given on alone.
    pub environment: Option<String>,
}

/// `GET /v1/me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    /// Who the caller is.
    pub user: User,
    /// `session` or `token`.
    pub via: String,
    /// What they may do on the whole installation.
    pub permissions: Vec<String>,
    /// The roles they were given on parts of it.
    pub access: Vec<Given>,
}

/// An API token, without its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    /// Its identifier.
    pub id: String,
    /// The name it was given.
    pub name: String,
    /// The first characters of its value, to tell it apart.
    pub prefix: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it ends, if it does.
    pub expires_at: Option<DateTime<Utc>>,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// What it is limited to.
    #[serde(flatten)]
    pub limits: TokenLimits,
}

/// `POST /v1/tokens`: a token just made. Its value is shown only now.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedToken {
    /// The token.
    #[serde(flatten)]
    pub about: Token,
    /// Its value.
    pub token: String,
}

impl fmt::Debug for CreatedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedToken")
            .field("about", &self.about)
            .field("token", &"***")
            .finish()
    }
}

/// An application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    /// Starts with `app_`.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The repository it is built from.
    pub repository: Option<String>,
    /// The branch it follows.
    pub branch: String,
    /// Whether a push deploys it.
    pub auto_deploy: bool,
    /// `native` or `container`, when it was chosen.
    pub mode: Option<String>,
    /// What it was detected to be.
    pub stack: Option<String>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it last changed.
    pub updated_at: DateTime<Utc>,
    /// Who made it.
    pub created_by: Option<String>,
}

/// An environment of an application, in short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    /// Starts with `env_`.
    pub id: String,
    /// `production`, `staging`, a preview…
    pub name: String,
    /// The release it runs.
    pub current_release: Option<String>,
    /// Closed for works, when it is.
    #[serde(default)]
    pub closed: Option<ClosedSite>,
    /// Since when it asks its visitors for a password, when it does.
    #[serde(default)]
    pub locked_since: Option<DateTime<Utc>>,
}

/// A site that asks its visitors for a password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedSite {
    /// Since when.
    pub locked_since: DateTime<Utc>,
}

/// A site closed for works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedSite {
    /// What its visitors read; empty: what HOSTRIX says by itself.
    pub message: String,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// `GET /v1/apps/:id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppDetail {
    /// The application.
    #[serde(flatten)]
    pub app: App,
    /// Its organisation, when it is in a project.
    pub organization: Option<String>,
    /// Its project.
    pub project: Option<String>,
    /// The image it is, when it has no repository.
    #[serde(default)]
    pub image: Option<AppImage>,
    /// The files it is, when they were sent.
    #[serde(default)]
    pub files: Option<AppFiles>,
    /// Its environments.
    pub environments: Vec<Environment>,
    /// Its domains.
    pub domains: Vec<Domain>,
}

/// The files an application is deployed from, when they were sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFiles {
    /// What was sent: `shop.zip`.
    pub name: String,
    /// What stands for their commit: a deployment takes it.
    pub commit: String,
    /// How many there are.
    pub files: u64,
    /// What they weigh, packed.
    pub bytes: u64,
    /// When they were sent.
    pub sent_at: DateTime<Utc>,
}

/// What came of the files sent for an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesReceived {
    /// The files.
    #[serde(flatten)]
    pub files: AppFiles,
    /// The names that were not kept: `node_modules`, `.env`.
    pub left_out: Vec<String>,
}

/// An image already built, that an application is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppImage {
    /// As in a Dockerfile: `ghost:5`.
    pub image: String,
    /// The port it listens on; none: that the image says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The folders kept across its deployments, beside those the image says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
}

/// An application to make.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NewApp {
    /// Its name: lower-case letters, digits and `-`.
    pub name: String,
    /// The repository it is built from (`owner/name`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// The branch it follows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Whether a push deploys it (yes when not said).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_deploy: Option<bool>,
    /// The organisation of the project it goes in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The project it goes in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// An image already built, instead of a repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<AppImage>,
}

impl NewApp {
    /// An application named `name`, the rest as the server decides.
    pub fn named(name: impl Into<String>) -> Self {
        NewApp {
            name: name.into(),
            ..NewApp::default()
        }
    }
}

/// What to change of an application; what is `None` stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AppChange {
    /// A new name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Another branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Whether a push deploys it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_deploy: Option<bool>,
    /// `native` or `container`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// The settings and bounds of an environment (`GET
/// /v1/apps/:id/environments`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentDetail {
    /// Starts with `env_`.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The release it runs.
    pub current_release: Option<String>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// The fewest and the most instances it may have.
    pub bounds: Value,
    /// Its own settings, over those of the application.
    pub settings: Value,
}

/// A deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    /// Its identifier.
    pub id: String,
    /// The commit deployed.
    pub commit: String,
    /// `queued`, `running`, `succeeded`, `failed` or `cancelled`.
    pub status: String,
    /// The step it is at.
    pub step: i64,
    /// `push`, `manual`, `rollback`, `recovery` or `hook`.
    pub trigger: String,
    /// The release it made.
    pub release: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// When it was asked.
    pub created_at: DateTime<Utc>,
    /// When it ended.
    pub finished_at: Option<DateTime<Utc>>,
}

impl Deployment {
    /// Whether it is over, well or not.
    pub fn is_over(&self) -> bool {
        matches!(self.status.as_str(), "succeeded" | "failed" | "cancelled")
    }
}

/// A release: a build with its configuration, ready to run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    /// Its identifier.
    pub id: String,
    /// Its number in the application.
    pub version: u32,
    /// The build it runs.
    pub build: String,
    /// Whether it is the one live.
    pub current: bool,
    /// Whether it can be gone back to.
    pub reversible: bool,
    /// Why it cannot, when it cannot.
    pub blocked: Option<String>,
    /// The digest of its artifact.
    pub digest: Option<String>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// Its frozen configuration.
    pub config: Option<Value>,
}

/// `POST …/deploy`: what was queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deploying {
    /// The environment.
    pub environment: String,
    /// The commit asked for; none: the head of the branch.
    pub commit: Option<String>,
    /// Built again, even when nothing changed.
    #[serde(default)]
    pub rebuild: bool,
}

/// The address another service calls to have an environment deployed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployHook {
    /// What follows `/v1/hooks/` in it: said once.
    pub token: String,
    /// The address, when the server knows its own.
    pub url: Option<String>,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// `POST /v1/apps/:id/rollback`: what it goes back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollingBack {
    /// The release.
    pub release: String,
    /// Its version.
    pub to_version: u32,
    /// Its commit.
    pub commit: String,
}

/// `POST /v1/apps/:id/restart`: what is started again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restarting {
    /// The release.
    pub release: String,
    /// Its version.
    pub version: u32,
}

/// How an application is backed up by itself, besides the backups of the
/// whole server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPolicy {
    /// Whether it is followed.
    pub enabled: bool,
    /// Hours between two backups.
    pub every_hours: u32,
    /// Short retention: the newest kept, whatever their age.
    pub keep_last: u32,
    /// Long retention: the last one of each of this many days.
    pub keep_daily: u32,
    /// The last one of each of this many weeks.
    pub keep_weekly: u32,
    /// The last one of each of this many months.
    pub keep_monthly: u32,
    /// The names of the destinations; none: every one.
    #[serde(default)]
    pub destinations: Vec<String>,
}

/// A backup of the volumes of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppBackup {
    /// Its name.
    pub name: String,
    /// When it was taken.
    pub taken_at: DateTime<Utc>,
    /// How long it took, in seconds.
    pub took_secs: u64,
    /// Its bytes, encrypted.
    pub bytes: u64,
    /// The destinations that hold it.
    pub destinations: Vec<String>,
}

/// Volumes brought back from a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restore {
    /// The backup.
    pub backup: String,
    /// The volumes.
    pub volumes: Vec<String>,
    /// The backup made just before, of what they replaced: restore it to
    /// go back.
    pub before: Option<String>,
    /// When it began.
    pub started_at: DateTime<Utc>,
    /// How long it took, in seconds.
    pub took_secs: u64,
    /// Why it failed.
    pub error: Option<String>,
}

/// A backup restored aside, to know that it can be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupCheck {
    /// The backup.
    pub backup: String,
    /// Where it was fetched from.
    pub destination: String,
    /// When.
    pub checked_at: DateTime<Utc>,
    /// How long it took, in seconds.
    pub took_secs: u64,
    /// The volumes in it.
    pub volumes: u64,
    /// The files in them.
    pub files: u64,
    /// `passed`, `failed`, or `skipped` (nothing is known).
    pub outcome: String,
    /// Why it did not pass.
    pub error: Option<String>,
    /// Whether the destination still holds it.
    pub held: bool,
}

/// A backup an application can be restored from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restorable {
    /// Its name.
    pub name: String,
    /// When it was taken.
    pub taken_at: DateTime<Utc>,
    /// Its bytes, encrypted.
    pub bytes: u64,
    /// Whether it is one of the whole server.
    pub server: bool,
    /// The destinations that hold it.
    pub destinations: Vec<String>,
}

/// What happens to a node while an update is prepared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStep {
    /// The node.
    pub node: String,
    /// The version it ran.
    pub from: Option<String>,
    /// `waiting`, `updating`, `updated`, `left` or `failed`.
    pub state: String,
    /// Why it is left, or failed.
    pub note: Option<String>,
}

/// An update of HOSTRIX being prepared, or the last one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePreparation {
    /// The version it goes to.
    pub version: String,
    /// `checking`, `backing_up`, `nodes`, `ready` or `failed`.
    pub phase: String,
    /// Whether its signature was checked.
    pub signed: bool,
    /// The backup made first.
    pub backup: Option<String>,
    /// The nodes of the cluster.
    pub nodes: Vec<UpdateStep>,
    /// Why it stopped.
    pub error: Option<String>,
    /// When it began.
    pub started_at: DateTime<Utc>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
}

/// `GET /v1/updates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Updates {
    /// The version that runs.
    pub version: String,
    /// Whether a release must be signed by a key known there.
    pub signed: bool,
    /// The last update prepared.
    pub preparation: Option<UpdatePreparation>,
}

/// The newest backup that holds the data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastPoint {
    /// Its name.
    pub backup: String,
    /// When it was taken: the data comes back as it was then.
    pub taken_at: DateTime<Utc>,
    /// Whether it is one of the whole server.
    pub server: bool,
}

/// What would be lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rpo {
    /// The hours that may be lost; `None`: no objective.
    pub objective_hours: Option<i64>,
    /// Whether the objective is its own, not the server's.
    pub own: bool,
    /// How often a backup holding the data is made.
    pub every_hours: i64,
    /// What would be lost now, in seconds.
    pub now_secs: Option<i64>,
    /// The most that could have been lost over the period.
    pub worst_secs: Option<i64>,
    /// Whether it is met now.
    pub met: Option<bool>,
}

/// How long it would take to be back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rto {
    /// The minutes it may take; `None`: no objective.
    pub objective_minutes: Option<i64>,
    /// Whether the objective is its own, not the server's.
    pub own: bool,
    /// How long the last restore took, in seconds.
    pub last_secs: Option<i64>,
    /// When.
    pub measured_at: Option<DateTime<Utc>>,
    /// `restore`, `check` or `server_check`.
    pub by: Option<String>,
    /// The longest of the period.
    pub worst_secs: Option<i64>,
    /// Whether it is met.
    pub met: Option<bool>,
}

/// What would be lost of an application or of the server, and how long it
/// would take to be back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    /// The application; `None`: the server.
    pub app: Option<String>,
    /// The days the worst measures are taken over.
    pub days: i64,
    /// The newest backup.
    pub last: Option<LastPoint>,
    /// What would be lost.
    pub rpo: Rpo,
    /// How long it would take.
    pub rto: Rto,
}

/// `GET /v1/recovery`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryOverview {
    /// The days the worst measures are taken over.
    pub days: i64,
    /// The server, for who sees the whole installation.
    pub server: Option<Recovery>,
    /// The applications.
    pub apps: Vec<Recovery>,
}

/// `GET /v1/apps/:id/backups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppBackups {
    /// `off`, `empty`, `waiting`, `fine`, `partial`, `late`, `broken` or
    /// `failed`.
    pub health: String,
    /// Its policy.
    pub policy: BackupPolicy,
    /// The destinations of the server, which a policy may name.
    pub destinations: Vec<String>,
    /// When the next one is due.
    pub next_at: Option<DateTime<Utc>>,
    /// Whether one is being made, or restored.
    pub running: bool,
    /// Why the last attempt failed, or what it did not reach.
    pub error: Option<String>,
    /// Its backups, the newest first.
    pub backups: Vec<AppBackup>,
    /// The last restores, the newest first.
    #[serde(default)]
    pub restores: Vec<Restore>,
    /// The last control restores, the newest first.
    #[serde(default)]
    pub checks: Vec<BackupCheck>,
}

/// The variables of an environment written in HOSTRIX.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variables {
    /// The environment.
    pub environment: String,
    /// By name.
    pub variables: Vec<Variable>,
    /// Something changed since the release that runs was made.
    pub pending: bool,
}

/// A variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    /// Its name.
    pub name: String,
    /// Its value; none for a secret, which never comes back.
    pub value: Option<String>,
    /// Whether it is a secret.
    pub secret: bool,
    /// A secret of the application, which this environment has not its own of.
    #[serde(default)]
    pub inherited: bool,
    /// Given by its project to all its applications.
    #[serde(default)]
    pub shared: bool,
    /// Its value was revoked: given to nothing until it is set again.
    #[serde(default)]
    pub revoked: bool,
}

/// Changes to the variables of an environment: those named, no other. A name
/// is a secret when `secret` says so, or when it is one already, or when it
/// or its value looks like one; not when `plain` says so.
#[derive(Clone, Default, Serialize)]
pub struct VariablesChange {
    /// Those to set.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub set: BTreeMap<String, String>,
    /// The text of a `.env` file: those it gives are set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dotenv: Option<String>,
    /// Of those set, the secrets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub secret: Vec<String>,
    /// Of those set, those that are not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plain: Vec<String>,
    /// Those to forget.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
    /// Deploys what runs again, with them.
    pub apply: bool,
}

/// Never a value.
impl fmt::Debug for VariablesChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VariablesChange")
            .field("set", &self.set.keys().collect::<Vec<_>>())
            .field("unset", &self.unset)
            .field("apply", &self.apply)
            .finish_non_exhaustive()
    }
}

/// What changed, and the variables now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariablesChanged {
    /// Those set.
    pub set: Vec<String>,
    /// Those forgotten.
    pub unset: Vec<String>,
    /// Of the `.env` file, left aside: set by HOSTRIX itself (`PORT`), or a
    /// secret without a value.
    pub ignored: Vec<String>,
    /// Whether a deployment was asked for.
    pub applied: bool,
    /// The variables now.
    #[serde(flatten)]
    pub now: Variables,
}

/// All a database held, in one file to be taken away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseExport {
    /// When it was asked.
    pub at: DateTime<Utc>,
    /// The size of the file, once it is there.
    pub bytes: Option<u64>,
    /// Why it is not there.
    pub error: Option<String>,
    /// Until when it is kept.
    pub until: DateTime<Utc>,
}

/// The volumes of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volumes {
    /// What they may hold together.
    pub quota: VolumesQuota,
    /// Each of them.
    pub volumes: Vec<Volume>,
}

/// What the volumes of an application may hold together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumesQuota {
    /// The bytes they hold.
    pub used: u64,
    /// The bytes they may hold.
    pub quota: u64,
    /// `fine`, `near` or `over`.
    pub level: String,
}

/// A volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    /// Its name.
    pub name: String,
    /// Where what runs has it, if it does.
    pub path: Option<String>,
    /// The bytes of its files.
    pub bytes: u64,
    /// How many files.
    pub files: u64,
}

/// The address of a file, for whoever has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Download {
    /// On the server.
    pub path: String,
    /// Whole, when the server knows its own address.
    pub url: Option<String>,
    /// The name of the file.
    pub name: String,
    /// Until when it works.
    pub until: DateTime<Utc>,
}

/// Where logs are sent as they are written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogDestination {
    /// Where they go; none: nowhere.
    pub to: Option<LogPlace>,
    /// The server that the logs of all the applications go to.
    pub all_to: Option<String>,
}

/// A service outside the server that receives logs, and how it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogPlace {
    /// Its address, without what follows `?`.
    pub address: String,
    /// The names of the headers that open it.
    pub headers: Vec<String>,
    /// Lines that went since the server started.
    pub sent: u64,
    /// Lines the place never took.
    pub lost: u64,
    /// When some went for the last time.
    pub last_at: Option<DateTime<Utc>>,
    /// Since when nothing goes.
    pub failing_since: Option<DateTime<Utc>>,
    /// Why the last ones did not go.
    pub error: Option<String>,
}

/// The variables that a project gives to all its applications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectVariables {
    /// The project.
    pub project: String,
    /// By name.
    pub variables: Vec<Variable>,
    /// The applications they are given to.
    pub apps: Vec<String>,
    /// Something changed since what runs in one of them was made.
    pub pending: bool,
}

/// What a change to the variables of a project did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectVariablesChanged {
    /// Those set.
    pub set: Vec<String>,
    /// Those forgotten.
    pub unset: Vec<String>,
    /// Of the `.env` file, left aside: set by HOSTRIX itself (`PORT`), or a
    /// secret without a value.
    pub ignored: Vec<String>,
    /// Whether deployments were asked for.
    pub applied: bool,
    /// The variables now.
    #[serde(flatten)]
    pub now: ProjectVariables,
}

/// How much an environment is given: what is `None` is left as it is when
/// asked, and as `hostrix.toml` says when answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scale {
    /// How many instances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances: Option<u32>,
    /// The memory of each, in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mib: Option<u64>,
    /// The CPU of each, in thousandths of one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_millis: Option<u64>,
}

/// A line an application wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Its number: give the last one as `after` to read on.
    pub seq: u64,
    /// When.
    pub at: DateTime<Utc>,
    /// The instance that wrote it.
    pub instance: Option<String>,
    /// The line.
    pub line: String,
}

/// Which lines to read; nothing set: the last ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogQuery {
    /// Text the lines contain, case ignored.
    pub contains: Option<String>,
    /// The lines of this instance only.
    pub instance: Option<String>,
    /// From this time.
    pub since: Option<DateTime<Utc>>,
    /// Before this time.
    pub until: Option<DateTime<Utc>>,
    /// The first lines after this number.
    pub after: Option<u64>,
    /// How many lines.
    pub limit: Option<u32>,
}

/// A domain of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Domain {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub hostname: String,
    /// The environment it leads to.
    pub environment: String,
    /// Whether it resolves to the server.
    pub verified: bool,
    /// Where its certificate is: `none`, `pending`, `active`, `failed`.
    pub tls: String,
    /// When its certificate ends.
    pub tls_expires_at: Option<DateTime<Utc>>,
    /// The domain its visitors are sent to; `None`: it shows the site.
    #[serde(default)]
    pub forwards_to: Option<String>,
}

/// What the DNS says of a domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainVerification {
    /// The domain.
    pub hostname: String,
    /// Whether every address it resolves to is the server's.
    pub verified: bool,
    /// The addresses of the server.
    pub expected: Vec<String>,
    /// The addresses it resolves to.
    pub found: Vec<String>,
    /// The record to set, when it is not verified.
    pub hint: Option<String>,
}

/// A domain added or checked again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainChecked {
    /// The domain.
    pub domain: Domain,
    /// What its DNS said, when it was asked.
    pub verification: Option<DomainVerification>,
}

/// One thing the monitor looks at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What: `app shop`, `disk`, `backup`, `node paris-1`…
    pub subject: String,
    /// The application it is about.
    pub app: Option<String>,
    /// The kind of trouble: `process`, `http`, `disk`, `backup`, `node`…
    pub fault: String,
    /// What exactly is wrong, when something is.
    pub symptom: Option<String>,
    /// `ok`, `warning` or `critical`.
    pub level: String,
    /// What was found.
    pub message: String,
    /// Since when it is at this level.
    pub since: DateTime<Utc>,
}

/// `GET /v1/status`: how the server and everything on it are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// When it was checked.
    pub at: DateTime<Utc>,
    /// The worst level: `ok`, `warning` or `critical`.
    pub level: String,
    /// Everything looked at, the worst first.
    pub checks: Vec<Check>,
}

impl Status {
    /// The checks of one kind of trouble: `status.of("backup")` says how
    /// the backups are, `status.of("node")` how the nodes are.
    pub fn of<'a>(&'a self, fault: &'a str) -> impl Iterator<Item = &'a Check> {
        self.checks.iter().filter(move |check| check.fault == fault)
    }

    /// What is not fine.
    pub fn troubles(&self) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(|check| check.level != "ok")
    }
}

/// Something that went wrong, from when it began to when it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    /// Its number.
    pub id: i64,
    /// What it was about.
    pub subject: String,
    /// The application, if any.
    pub app: Option<String>,
    /// The node it was on.
    pub node: String,
    /// The kind of trouble.
    pub fault: String,
    /// What exactly was wrong.
    pub symptom: String,
    /// As bad as it got: `warning` or `critical`.
    pub level: String,
    /// What was found.
    pub message: String,
    /// How sure the diagnosis was, out of 100.
    pub confidence: i64,
    /// How many times it came back.
    pub times: i64,
    /// When it began.
    pub started_at: DateTime<Utc>,
    /// When it ended; none: it goes on.
    pub ended_at: Option<DateTime<Utc>>,
    /// How long it took to end, in seconds.
    pub lasted_secs: Option<i64>,
    /// How it ended: `repair`, `deployment`, `by_itself` or `gone`.
    pub how: Option<String>,
    /// What the repair said.
    pub outcome: Option<String>,
    /// The account of who sees to it.
    #[serde(default)]
    pub taken_by: Option<String>,
    /// Their name.
    #[serde(default)]
    pub taken_by_name: Option<String>,
    /// Since when.
    #[serde(default)]
    pub taken_at: Option<DateTime<Utc>>,
}

/// What a person did, or said, of an incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentNote {
    /// When.
    pub at: DateTime<Utc>,
    /// Their account.
    pub by: String,
    /// Their name; none: the account is gone.
    pub by_name: Option<String>,
    /// `take`, `release` or `note`.
    pub kind: String,
    /// What they said.
    pub text: String,
}

/// An incident with what was seen, said and done of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncidentDetail {
    /// The incident.
    #[serde(flatten)]
    pub incident: Incident,
    /// How it changed.
    pub timeline: serde_json::Value,
    /// The last lines of the application when it began.
    pub logs: serde_json::Value,
    /// What was done and said of it, the oldest first.
    #[serde(default)]
    pub notes: Vec<IncidentNote>,
}

/// Something that waits for the answer of who asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// `repair`, `recommendation` or `measure`.
    pub kind: String,
    /// Its number, among those of its kind.
    pub id: i64,
    /// What approving does.
    pub action: String,
    /// What it is about.
    pub subject: String,
    /// The application, if any.
    pub app: Option<String>,
    /// Why it is asked.
    pub why: String,
    /// What was measured.
    pub evidence: Vec<String>,
    /// How sure it is, in percent.
    pub confidence: Option<i64>,
    /// `safe`, `interrupts`, `discards` or `destroys`.
    pub risk: String,
    /// What it changes to what is paid a month, in millionths, at most.
    pub monthly_cost: Option<i64>,
    /// The currency.
    pub currency: Option<String>,
    /// How to go back.
    pub rollback: Option<String>,
    /// When it was asked.
    pub asked_at: DateTime<Utc>,
    /// Until when it can be answered.
    pub expires_at: DateTime<Utc>,
    /// Where to answer.
    pub answer: String,
    /// What it holds for: sent back to approve it.
    pub conditions: Option<String>,
}

/// Which incidents to read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncidentQuery {
    /// Those of this application (its id or its name).
    pub app: Option<String>,
    /// Only those going on.
    pub open: bool,
    /// How many (50 when not said).
    pub limit: Option<u32>,
}

/// A node of the cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Its name.
    pub name: String,
    /// `registered`, `online`, `lost` or `revoked`.
    pub state: String,
    /// What it said it has free.
    pub capacity: Value,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Why nothing new is placed on it, when held out.
    pub held: Option<String>,
    /// How many instances it runs.
    pub instances: i64,
    /// The version of its software.
    pub software: Option<String>,
    /// The version of the protocol it speaks.
    pub protocol: Option<i64>,
    /// When it was registered.
    pub registered_at: DateTime<Utc>,
    /// When it was last heard from.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// What machines have free.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    /// Thousandths of a core.
    pub cpu_millis: u64,
    /// MiB of memory.
    pub memory_mib: u64,
    /// MiB of disk.
    pub disk_mib: u64,
    /// Ports for instances.
    pub ports: u64,
}

/// What a machine is made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hardware {
    /// Its processor.
    pub cpu: String,
    /// Its cores.
    pub cores: u32,
    /// Its memory, in MiB.
    pub memory_mib: u64,
    /// The disk of its data, in MiB.
    pub disk_mib: u64,
    /// Its system.
    pub system: String,
    /// Its kernel.
    pub kernel: String,
}

/// A machine of a region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    /// Its name.
    pub name: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
    /// Why nothing new is placed on it, when held out.
    pub held: Option<String>,
    /// How many instances it runs.
    pub instances: i64,
    /// What it has free.
    pub capacity: Room,
    /// What it is made of; none until it says so.
    pub machine: Option<Hardware>,
}

/// An availability zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Zone {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it is called.
    pub title: String,
    /// `active`, `degraded`, `unreachable`, `draining`…
    pub state: String,
    /// One more at each change.
    pub version: u64,
    /// Whether the server of HOSTRIX is in it.
    pub server: bool,
    /// What its nodes have free, all together.
    pub free: Room,
    /// Its nodes.
    pub nodes: Vec<Machine>,
}

/// `GET /v1/regions`: a region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it is called.
    pub title: String,
    /// Its country, as `FR`.
    pub country: Option<String>,
    /// `active`, `degraded`, `unreachable`, `draining`…
    pub state: String,
    /// One more at each change.
    pub version: u64,
    /// What its nodes have free, all together.
    pub free: Room,
    /// Its zones.
    pub zones: Vec<Zone>,
    /// Its nodes in none of its zones.
    pub elsewhere: Vec<Machine>,
}

/// A node of a cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterNode {
    /// Its name.
    pub name: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
}

/// `GET /v1/clusters`: the cluster of a region, a server of HOSTRIX of its
/// own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cluster {
    /// Its name.
    pub name: String,
    /// Its region.
    pub region: String,
    /// `registered`, `online` or `lost`.
    pub state: String,
    /// Whether it is connected at this moment.
    pub connected: bool,
    /// The version of its HOSTRIX.
    pub software: Option<String>,
    /// The version of the protocol agreed.
    pub protocol: Option<i64>,
    /// Whether it takes orders.
    pub orders: bool,
    /// What its server has free.
    pub capacity: Room,
    /// How many applications it has, in all their environments.
    pub apps: usize,
    /// Its nodes.
    pub nodes: Vec<ClusterNode>,
    /// When it was registered.
    pub registered_at: DateTime<Utc>,
    /// When it was last heard from.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// When it last said what it runs.
    pub reported_at: Option<DateTime<Utc>>,
}

/// An application of a cluster, in one of its environments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterApp {
    /// Its id there.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The environment.
    pub environment: String,
    /// The commit that serves there.
    pub commit: Option<String>,
    /// The number of its release.
    pub version: Option<i64>,
}

/// Something that happened in a cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterEvent {
    /// Its number there.
    pub seq: i64,
    /// When.
    pub at: DateTime<Utc>,
    /// What it is, like `deployment_failed`.
    pub kind: String,
    /// Its application, when the cluster still has it.
    pub app: Option<String>,
    /// All of it.
    pub event: serde_json::Value,
}

/// What may be asked of a cluster, about an application it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum ClusterWork {
    /// Deploys it.
    Deploy {
        /// The application.
        app: String,
        /// Its environment.
        environment: String,
        /// The commit; none: the last of its branch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
    },
    /// Starts its instances again.
    Restart {
        /// The application.
        app: String,
    },
    /// Changes how many instances it has.
    Scale {
        /// The application.
        app: String,
        /// Its environment.
        environment: String,
        /// How many.
        instances: u16,
    },
}

/// `POST /v1/clusters/:cluster/orders`: something asked of a cluster.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterOrder {
    /// Its id.
    pub id: String,
    /// What was asked, as a [`ClusterWork`] when this version knows it.
    pub work: serde_json::Value,
    /// `waiting`, `done`, `conflict`, `expired`, `failed` or `cancelled`.
    pub state: String,
    /// What the cluster said of it.
    pub said: Option<String>,
    /// The commit that had to serve there still.
    pub expect: Option<String>,
    /// Who asked.
    pub asked_by: Option<String>,
    /// When.
    pub asked_at: DateTime<Utc>,
    /// Not done past this.
    pub until: DateTime<Utc>,
    /// When it was last given to the cluster.
    pub sent_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
}

/// `GET /v1/clusters/:cluster`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterDetail {
    /// The cluster.
    pub cluster: Cluster,
    /// What it runs, as it said it last.
    pub apps: Vec<ClusterApp>,
    /// What happened there, the newest first.
    pub events: Vec<ClusterEvent>,
    /// What was asked of it, the newest first.
    pub orders: Vec<ClusterOrder>,
}

/// `POST /v1/clusters`: what a new cluster needs to join. Given once: it
/// holds its private key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterEnrollment {
    /// Its name.
    pub cluster: String,
    /// Its region.
    pub region: String,
    /// The authority of the global Control Plane.
    pub ca_pem: String,
    /// Its certificate.
    pub cert_pem: String,
    /// Its private key.
    pub key_pem: String,
    /// The key its messages are signed with.
    pub protocol_key: String,
}

impl std::fmt::Debug for ClusterEnrollment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterEnrollment")
            .field("cluster", &self.cluster)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// `GET /v1/uplink`: how this server is joined to a global one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uplink {
    /// The link; none: this server is not in a region of another.
    pub link: Option<Link>,
}

/// The link of a server with the global Control Plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// The name of this server there.
    pub cluster: String,
    /// Its region.
    pub region: String,
    /// Where the global Control Plane is.
    pub control: String,
    /// `connected`, `alone` or `refused`.
    pub state: String,
    /// Since when.
    pub since: DateTime<Utc>,
    /// Why it is not connected.
    pub why: Option<String>,
    /// How many events wait to be said.
    pub waiting: usize,
    /// Whether this server takes orders.
    pub orders: bool,
}

/// `GET /v1/organizations`: an organisation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Organization {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its name for people.
    pub title: String,
}

/// What a virtual machine, or a host, has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSize {
    /// Processor, in thousandths of one.
    pub cpu_millis: u64,
    /// Memory.
    pub memory_mib: u64,
    /// Disk.
    pub disk_mib: u64,
    /// Graphics cards.
    pub gpus: u64,
}

/// The size asked of a virtual machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSize {
    /// Its processors.
    pub cpus: u32,
    /// Its memory.
    pub memory_mib: u64,
    /// Its disk: it only grows.
    pub disk_mib: u64,
}

/// `POST /v1/organizations/:org/machines`: a virtual machine to make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMachine {
    /// Its name, and its host name.
    pub name: String,
    /// The image it is made from.
    pub image: String,
    /// What it is given.
    pub size: MachineSize,
    /// The public SSH keys that open it.
    pub keys: Vec<String>,
    /// What it runs at its first start; empty: nothing.
    pub setup: String,
    /// The host it is to be on; none: HOSTRIX chooses one that costs nothing
    /// more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// `GET /v1/database-engines`: an engine of databases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseEngine {
    /// `postgresql`, `mariadb`, `mysql`, `valkey` or `redis`.
    pub engine: String,
    /// Its name, for people.
    pub title: String,
    /// Its versions, the one advised first.
    pub series: Vec<DatabaseSeries>,
    /// The secret an application reads its address in, unless said
    /// otherwise.
    pub secret: String,
    /// The least memory one takes.
    pub min_memory_mib: u64,
    /// The least disk.
    pub min_disk_mib: u64,
}

/// Versions of an engine that read the same files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSeries {
    /// `18`.
    pub name: String,
    /// `18.7`.
    pub newest: String,
}

/// What a database is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSize {
    /// Processor, in thousandths of one.
    pub cpu_millis: u64,
    /// Memory.
    pub memory_mib: u64,
    /// The disk it is to take at most.
    pub disk_mib: u64,
}

/// `POST /v1/organizations/:org/databases`: a database to make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDatabase {
    /// Its name.
    pub name: String,
    /// What keeps the data.
    pub engine: String,
    /// Its version or its series; none: the one advised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
    /// What it is given.
    pub size: DatabaseSize,
}

/// A database of the applications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedDatabase {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What keeps the data.
    pub engine: String,
    /// The version asked for.
    pub engine_version: String,
    /// The one that runs.
    pub running_version: Option<String>,
    /// `active`, `pending`, `degraded`, `unreachable`, `failed`,
    /// `deleting`.
    pub state: String,
    /// The version of what is written of it.
    pub version: u64,
    /// What it is given.
    pub capacity: CloudSize,
    /// Whether it is to run: `on` or `off`.
    pub power: String,
    /// Whether it answers.
    pub ready: bool,
    /// Where it is.
    pub host: Option<String>,
    /// Where it answers, on the server.
    pub port: Option<u16>,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
    /// The applications it is given to.
    pub apps: Vec<DatabaseGiven>,
    /// Why its last backup was not made.
    #[serde(default)]
    pub unsaved: Option<String>,
    /// The last time it was put back, or was to be.
    #[serde(default)]
    pub restored: Option<DatabaseRestored>,
    /// Where the one is whose data is arriving.
    #[serde(default)]
    pub importing: Option<String>,
    /// The last time it took what another one holds, or was to.
    #[serde(default)]
    pub imported: Option<DatabaseImported>,
    /// All it held, in one file to be taken away.
    #[serde(default)]
    pub exported: Option<DatabaseExport>,
    /// The later versions the server knows, the nearest first.
    #[serde(default)]
    pub newer: Vec<String>,
    /// The last time it went to another version, or was to.
    #[serde(default)]
    pub updated: Option<DatabaseUpdated>,
    /// On how many other servers a copy is to follow it.
    #[serde(default)]
    pub standbys: u32,
    /// The copies that follow it.
    #[serde(default)]
    pub following: Vec<DatabaseFollowing>,
    /// The last time one took its place, or was to.
    #[serde(default)]
    pub switched: Option<DatabaseSwitched>,
}

/// A copy of a database that follows it on another server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseFollowing {
    /// The server.
    pub server: String,
    /// Whether it has all of it, and could take its place.
    pub whole: bool,
    /// How far behind it is; none: it does not follow for now.
    pub behind_secs: Option<u64>,
    /// When that was seen.
    pub at: Option<DateTime<Utc>>,
    /// Why it is not as it should be.
    pub note: Option<String>,
}

/// How a copy taking the place of a database went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSwitched {
    /// The server it was on.
    pub from: String,
    /// The one it is on since; none: it stayed.
    pub to: Option<String>,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// Whether it was asked; else it was lost with its server.
    pub asked: bool,
    /// Why it stayed.
    pub error: Option<String>,
}

/// How a database going to another version went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseUpdated {
    /// The version it had.
    pub from: String,
    /// The one it was to have.
    pub to: String,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// Why it was not: it is as it was before.
    pub error: Option<String>,
}

/// How a database being put back went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseRestored {
    /// As it was then; none: as it was last kept.
    pub to: Option<DateTime<Utc>>,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// Why it was not: it is as it was before.
    pub error: Option<String>,
}

/// How a database taking what another one holds went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseImported {
    /// Where the other one is.
    pub from: String,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// How many tables arrived.
    pub tables: u64,
    /// The extensions the other one has, that this one does not know.
    pub left_out: Vec<String>,
    /// Why nothing arrived.
    pub error: Option<String>,
}

/// `GET /v1/organizations/:org/databases/:database/backups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseBackups {
    /// When it can go back to, the oldest first: any second of each.
    pub spans: Vec<DatabaseSpan>,
    /// Its whole copies, the oldest first.
    pub bases: Vec<DatabaseBase>,
    /// What all of it takes on the disk.
    pub bytes: u64,
}

/// A time a database is kept as it was in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSpan {
    /// From when.
    pub from: DateTime<Utc>,
    /// Until when; none: until now.
    pub to: Option<DateTime<Utc>>,
}

/// A whole copy of a database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseBase {
    /// When it was made.
    pub at: DateTime<Utc>,
    /// The version that made it.
    pub version: String,
    /// What it takes on the disk.
    pub bytes: u64,
}

/// An application a database is given to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseGiven {
    /// Its identifier.
    pub app: String,
    /// Its name; none once it is deleted.
    pub name: Option<String>,
    /// The secret it reads the address in.
    pub secret: String,
    /// Whether the secret is there.
    pub given: bool,
}

/// What a database takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabaseUse {
    /// Processor, in percent of one.
    pub cpu_percent: f64,
    /// Memory.
    pub memory_bytes: u64,
    /// Its data.
    pub disk_bytes: u64,
    /// The programs that are connected.
    pub connections: Option<u64>,
    /// The most that may be.
    pub max_connections: Option<u64>,
    /// What was asked of it since it started.
    pub queries: Option<u64>,
    /// For how long it runs.
    pub up_secs: Option<u64>,
    /// When.
    pub at: DateTime<Utc>,
}

/// `GET /v1/organizations/:org/databases/:database/usage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabaseUsage {
    /// Now.
    pub now: DatabaseUse,
    /// Each minute of the last day, the oldest first.
    pub history: Vec<DatabaseUse>,
}

/// The address of a database: it opens everything in it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseAddress {
    /// With its password.
    pub address: String,
}

impl std::fmt::Debug for DatabaseAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseAddress").finish_non_exhaustive()
    }
}

/// What a bucket does with what it is given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketSettings {
    /// Whether anyone may read its objects, without a key.
    pub public: bool,
    /// Whether what is replaced or deleted is kept, as an older version.
    pub versions: bool,
    /// For how many days a version cannot be removed, by anyone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_days: Option<u32>,
    /// After how many days an object is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_days: Option<u32>,
    /// For how many days a version is kept once another took its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_days: Option<u32>,
}

/// What a bucket holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketHeld {
    /// Its objects, every version counted.
    pub objects: u64,
    /// Their bytes.
    pub bytes: u64,
    /// The bytes of what is being sent.
    pub arriving: u64,
}

/// An object found altered on the disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenObject {
    /// Its key.
    pub key: String,
    /// Its version.
    pub version: String,
    /// What is wrong with it.
    pub why: String,
}

/// A bucket: files kept by name, for the programs that speak S3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    /// Its identifier.
    pub id: String,
    /// Its name, unique on the installation.
    pub name: String,
    /// Its version, one more at each change.
    pub version: u64,
    /// The address programs speak S3 to, then its name.
    pub url: String,
    /// The most it holds.
    pub limit_mib: u64,
    /// What it does with what it is given.
    pub settings: BucketSettings,
    /// What it holds.
    pub held: BucketHeld,
    /// The objects found altered on the disk.
    pub broken: Vec<BrokenObject>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

/// An object of a bucket, or an older version of one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketObject {
    /// Its key.
    pub key: String,
    /// Its version.
    pub version: String,
    /// Whether it is the one there is now.
    pub latest: bool,
    /// Whether this version says that the object was deleted.
    pub deleted: bool,
    /// Its size, in bytes.
    pub size: u64,
    /// What S3 calls its ETag.
    pub etag: String,
    /// What it is.
    pub content_type: Option<String>,
    /// When it was written.
    pub written_at: DateTime<Utc>,
}

/// What is in a bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketListing {
    /// The objects.
    pub objects: Vec<BucketObject>,
    /// The folders.
    pub folders: Vec<String>,
    /// To give as `after` the next time; none at the end.
    pub next: Option<String>,
    /// To give as `after_version` too.
    pub next_version: Option<String>,
}

/// What is looked for in a bucket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObjectQuery {
    /// The keys that begin so.
    pub prefix: Option<String>,
    /// What is in the folders too.
    pub all: bool,
    /// The older versions, and what was deleted, too.
    pub versions: bool,
    /// The `next` of the last answer.
    pub after: Option<String>,
    /// Its `next_version`.
    pub after_version: Option<String>,
    /// How many at most, up to 1000.
    pub limit: Option<u32>,
}

/// An address that reads or writes one object, for a while.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectLink {
    /// `GET` it, or `PUT` the file there.
    pub url: String,
    /// Until when.
    pub expires_at: DateTime<Utc>,
}

/// A key a program reaches buckets with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectKey {
    /// What S3 calls the access key ID.
    pub id: String,
    /// What it is for.
    pub name: String,
    /// The one bucket it reaches; none: all those of the organisation.
    pub bucket: Option<String>,
    /// Whether it may write and delete.
    pub write: bool,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

/// A key that was just made.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewObjectKey {
    /// The key.
    #[serde(flatten)]
    pub key: ObjectKey,
    /// What S3 calls the secret access key: answered this once.
    pub secret: String,
    /// The address programs speak S3 to.
    pub endpoint: String,
}

impl std::fmt::Debug for NewObjectKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewObjectKey")
            .field("key", &self.key)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

/// A virtual machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualMachine {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The image it was made from.
    pub image: String,
    /// The user its keys open.
    pub user: Option<String>,
    /// `pending`, `active`, `degraded`, `unreachable`, `failed`, `deleting`.
    pub state: String,
    /// Its version, one more at each change.
    pub version: u64,
    /// What it is given.
    pub capacity: CloudSize,
    /// Whether it is to run: `on` or `off`.
    pub power: String,
    /// Whether it runs.
    pub running: bool,
    /// Where its SSH answers, `host:port`.
    pub ssh: Option<String>,
    /// What runs it.
    pub host: Option<String>,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

/// A disk apart from the virtual machines: one has it, then another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
    /// `pending`, `active`, `degraded`, `unreachable`, `failed`, `deleting`.
    pub state: String,
    /// Its version, one more at each change.
    pub version: u64,
    /// Its size.
    pub size_mib: u64,
    /// The machine that is to have it.
    pub machine: Option<String>,
    /// Whether that machine has it.
    pub attached: bool,
    /// Where its machine finds it.
    pub device: String,
    /// What keeps it.
    pub host: Option<String>,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

/// A disk to make.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDisk {
    /// Its name, 20 characters at most.
    pub name: String,
    /// Its size, 1024 at least.
    pub size_mib: u64,
    /// The machine it is for; none: it is on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// A private network of the virtual machines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateNetwork {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its version, one more at each change.
    pub version: u64,
    /// All of its addresses (`10.1.0.0/16`).
    pub range: String,
    /// Its parts.
    pub subnets: Vec<Subnet>,
    /// Who may talk to whom.
    pub groups: Vec<SecurityGroup>,
    /// What is reached through one of its machines.
    pub routes: Vec<NetworkRoute>,
    /// Where one comes in from outside.
    #[serde(default)]
    pub entrances: Vec<Entrance>,
    /// More names than those of its machines.
    #[serde(default)]
    pub names: Vec<NetworkName>,
    /// Who is in it.
    #[serde(default)]
    pub members: Vec<NetworkMember>,
    /// The devices and the other networks that come in by WireGuard.
    #[serde(default)]
    pub peers: Vec<NetworkPeer>,
    /// How it is reached by WireGuard; none: the server does not say where.
    #[serde(default)]
    pub vpn: Option<NetworkVpn>,
}

/// A part of a private network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subnet {
    /// Its name.
    pub name: String,
    /// Its addresses.
    pub range: String,
    /// The address of the router in it; not given for a change.
    #[serde(default, skip_serializing)]
    pub router: String,
}

/// What the machines that are in it may receive and send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityGroup {
    /// Its name.
    pub name: String,
    /// What comes in; nothing else does, but the answers.
    #[serde(default)]
    pub inbound: Vec<SecurityRule>,
    /// What goes out; nothing else does, but the answers.
    #[serde(default)]
    pub outbound: Vec<SecurityRule>,
}

/// One thing that is let through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityRule {
    /// `any`, `tcp`, `udp` or `icmp`.
    pub protocol: String,
    /// `443`, or `8000-8100`; none: all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<String>,
    /// `any`, addresses (`10.1.2.0/24`) or a group (`group:web`).
    pub with: String,
}

/// Addresses out of a private network, and the machine that leads there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRoute {
    /// Which addresses.
    pub to: String,
    /// The machine.
    pub via: String,
}

/// A port of the server where one comes in a private network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entrance {
    /// Its name.
    pub name: String,
    /// The address of the server and the port (`203.0.113.5:80`).
    pub listen: String,
    /// `tcp` or `udp`.
    pub protocol: String,
    /// Who answers: a machine, or a group (`group:web`), each its turn.
    pub to: String,
    /// On which port.
    pub port: u16,
    /// Who may come in, by address; none: everyone.
    #[serde(default)]
    pub from: Vec<String>,
    /// Whether it is open; not given for a change, as what follows.
    #[serde(default, skip_serializing)]
    pub open: bool,
    /// Why it is not.
    #[serde(default, skip_serializing)]
    pub note: Option<String>,
    /// The machines behind it.
    #[serde(default, skip_serializing)]
    pub machines: Vec<EntranceMachine>,
}

/// A machine behind an entrance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntranceMachine {
    /// Its name.
    pub machine: String,
    /// Whether it answers; none: nobody knows, in UDP.
    pub answers: Option<bool>,
}

/// A name of a private network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkName {
    /// `api`, for `api.internal`; or a whole one (`api.example.com`).
    pub name: String,
    /// A machine, a group (`group:web`) or an address.
    pub to: String,
}

/// A device or another network, which comes in by WireGuard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPeer {
    /// Its name.
    pub name: String,
    /// Its address.
    pub address: String,
    /// Its groups.
    pub groups: Vec<String>,
    /// What it is known by.
    pub key: String,
    /// Where it is, when it is another network.
    pub endpoint: Option<String>,
    /// How many seconds ago it was heard; at most about two minutes while
    /// it speaks.
    pub heard_secs: Option<u64>,
    /// From where.
    pub from: Option<String>,
}

/// How a private network is reached by WireGuard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkVpn {
    /// What the network says of itself to another one, to be linked.
    pub link: String,
    /// Whether the port is open.
    pub open: bool,
    /// Why it is not.
    pub note: Option<String>,
}

/// Who is to come in a private network by WireGuard.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NewNetworkPeer {
    /// Its name.
    pub name: String,
    /// Its public key, when it made its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What another network says of itself ([`NetworkVpn::link`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// More addresses that are beyond it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<String>,
    /// How it is in the network.
    #[serde(flatten)]
    pub how: JoinNetwork,
}

/// What a device that is let in is given.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkWelcome {
    /// The network, as it is now.
    pub network: PrivateNetwork,
    /// What to give WireGuard on the device, its key in it: told this once.
    pub file: Option<String>,
}

impl std::fmt::Debug for NetworkWelcome {
    /// Without the file, which holds a key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut told = f.debug_struct("NetworkWelcome");
        told.field("network", &self.network).finish_non_exhaustive()
    }
}

/// A machine in a private network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkMember {
    /// The machine.
    pub machine: String,
    /// Its address.
    pub address: String,
    /// The subnet it is in.
    pub subnet: Option<String>,
    /// Its groups.
    pub groups: Vec<String>,
    /// Its name for the others (`web.internal`).
    pub name: String,
    /// Whether its card is plugged.
    pub plugged: bool,
    /// Why it is not.
    pub note: Option<String>,
}

/// All that is wanted of a private network: what is not in it goes away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkChange {
    /// Its parts.
    pub subnets: Vec<Subnet>,
    /// Who may talk to whom; `default` stays.
    pub groups: Vec<SecurityGroup>,
    /// What is reached through one of its machines.
    pub routes: Vec<NetworkRoute>,
    /// Where one comes in from outside.
    pub entrances: Vec<Entrance>,
    /// More names than those of its machines.
    pub names: Vec<NetworkName>,
    /// The version it was decided on.
    pub version: Option<u64>,
}

impl From<PrivateNetwork> for NetworkChange {
    /// What it is now, to be changed.
    fn from(now: PrivateNetwork) -> Self {
        Self {
            subnets: now.subnets,
            groups: now.groups,
            routes: now.routes,
            entrances: now.entrances,
            names: now.names,
            version: Some(now.version),
        }
    }
}

/// How a machine is to be in a private network; what is not said is chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct JoinNetwork {
    /// The subnet its address is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subnet: Option<String>,
    /// Its address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Its groups.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
}

/// What the rules of a private network say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkChecked {
    /// Whether it passes.
    pub allowed: bool,
    /// What refuses it.
    pub why: Option<String>,
}

/// What is known of the copies of a machine, of a disk or of a bucket, away
/// from the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiesOf {
    /// Its identifier.
    pub id: String,
    /// `machine`, `disk` or `bucket`.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// What it held at its last copy.
    pub bytes: u64,
    /// Its copies, the newest first.
    pub copies: Vec<CopyAt>,
    /// When it was last as its newest copy says.
    pub same_at: Option<String>,
    /// `waiting`, `copying`, `checking`, `restoring`; none: nothing.
    pub doing: Option<String>,
    /// Why the last copy failed, or did not reach every destination.
    pub error: Option<String>,
    /// When its newest copy was last read again, whole.
    pub proved_at: Option<String>,
    /// What was wrong then.
    pub proof_error: Option<String>,
    /// When one was last put back.
    pub restored_at: Option<String>,
    /// Why the last one asked for was not.
    pub restore_error: Option<String>,
}

/// A copy there is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyAt {
    /// Of when.
    pub at: String,
    /// The destinations that have it.
    pub places: Vec<String>,
}

/// An image virtual machines are made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineImage {
    /// Its name.
    pub name: String,
    /// Its name for people.
    pub title: String,
    /// The processor it is for.
    pub arch: String,
    /// The user the keys open.
    pub user: String,
    /// The least memory it runs with.
    pub min_memory_mib: u64,
    /// The least disk it takes.
    pub min_disk_mib: u64,
}

/// What a virtual machine takes of its server at a moment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MachineUsage {
    /// Of one processor, in percent: 200 for two that are busy.
    pub cpu_percent: f64,
    /// The seconds of processor since it started.
    pub cpu_secs: f64,
    /// The memory it touched, in bytes.
    pub memory_bytes: u64,
    /// What its disk, beside the image it was made from, and its snapshots
    /// take, in bytes.
    pub disk_bytes: u64,
}

/// What the console of a virtual machine said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineConsole {
    /// Its text.
    pub text: String,
    /// To give as `after` the next time.
    pub next: u64,
}

/// The disk of a virtual machine as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSnapshot {
    /// Its name.
    pub name: String,
    /// When it was taken.
    pub taken_at: DateTime<Utc>,
}

/// What runs virtual machines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineHost {
    /// Its name.
    pub name: String,
    /// What it is.
    pub about: String,
    /// Whether its machines are paid for, to someone else.
    pub paid: bool,
    /// What it gives, all together; none: it does not say.
    pub offers: Option<CloudSize>,
    /// Why it does not.
    pub trouble: Option<String>,
    /// What is taken of it.
    pub used: CloudSize,
    /// How many machines it has.
    pub machines: u64,
}

/// `GET /v1/quorum`: the servers this Control Plane goes on with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuorumState {
    /// The quorum; none: the server is alone.
    pub quorum: Option<Quorum>,
}

/// The servers of a Control Plane, of which one leads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quorum {
    /// The number of the server that answers.
    pub id: u64,
    /// What it is: `leader`, `standby`, `candidate` or `learner`.
    pub role: String,
    /// The number of the last election.
    pub term: u64,
    /// The number of the one that leads.
    pub leader: Option<u64>,
    /// The last entry it holds.
    pub applied: u64,
    /// The number its orders carry.
    pub fence: u64,
    /// How many more servers may be lost without stopping.
    pub spare: usize,
    /// The servers.
    pub members: Vec<QuorumServer>,
}

/// A server of a quorum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuorumServer {
    /// Its number.
    pub id: u64,
    /// Its name.
    pub name: String,
    /// Where the others reach it.
    pub address: String,
    /// Whether it votes.
    pub votes: bool,
    /// How many entries it lacks; none: it never answered.
    pub behind: Option<u64>,
    /// Whether it answers; none: not known.
    pub reached: Option<bool>,
}

/// `POST /v1/quorum/servers`: what a new server needs to join. Given once:
/// it holds its private key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuorumTicket(pub serde_json::Value);

impl std::fmt::Debug for QuorumTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QuorumTicket(…)")
    }
}

/// `POST /v1/nodes`: what a new node needs to connect. Given once: it
/// holds the private key of the node.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enrollment {
    /// The name of the node.
    pub node: String,
    /// The name the Control Plane answers to.
    pub control_name: String,
    /// The authority of the cluster.
    pub ca_pem: String,
    /// The certificate of the node.
    pub cert_pem: String,
    /// Its private key.
    pub key_pem: String,
    /// The key its messages are signed with.
    pub protocol_key: String,
}

impl fmt::Debug for Enrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Enrollment")
            .field("node", &self.node)
            .field("control_name", &self.control_name)
            .field("key_pem", &"***")
            .field("protocol_key", &"***")
            .finish_non_exhaustive()
    }
}

/// What is built in HOSTRIX, as a plugin of its kind would be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAdapter {
    /// Its kind (`channel`…).
    pub kind: String,
    /// Its name.
    pub name: String,
    /// What it is.
    pub about: String,
}

/// An external plugin installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it does (`channel`).
    pub kind: String,
    /// What it is.
    pub summary: String,
    /// Who signed it.
    pub publisher: String,
    /// With which public key.
    pub key: String,
    /// What identifies its package.
    pub digest: String,
    /// What was approved.
    pub permissions: Vec<String>,
    /// `enabled` (the only one that runs), `disabled`, `incomplete`,
    /// `changed`, `damaged` or `revoked`.
    pub status: String,
    /// Why it does not run, when it does not.
    pub problem: Option<String>,
    /// Who approved it.
    pub approved_by: String,
    /// When.
    pub approved_at: DateTime<Utc>,
    /// Its last run since hostrixd started.
    pub last_run_at: Option<DateTime<Utc>>,
    /// Why that run failed, when it did.
    pub last_error: Option<String>,
}

/// A package waiting on the server. One that no known key signed says
/// nothing but its file and its problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPackage {
    /// Its file.
    pub file: String,
    /// The name of the plugin.
    pub name: Option<String>,
    /// Its version.
    pub version: Option<String>,
    /// What identifies it, to approve it.
    pub digest: Option<String>,
    /// What it is.
    pub summary: Option<String>,
    /// The public key it is signed with.
    pub key: Option<String>,
    /// Whose key that is.
    pub publisher: Option<String>,
    /// All it asks for.
    pub permissions: Vec<String>,
    /// Those the version installed does not have.
    pub new_permissions: Vec<String>,
    /// Whether it is the one installed.
    pub installed: bool,
    /// Why it cannot be installed as it is.
    pub problem: Option<String>,
}

/// What never runs again on a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRevocation {
    /// `key:…`, `plugin:<name>` or `version:<name>@<version>`.
    pub what: String,
    /// Why.
    pub reason: String,
    /// Who decided.
    pub by: String,
    /// When.
    pub at: DateTime<Utc>,
}

/// `GET /v1/plugins`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugins {
    /// Whether the configuration lets external plugins run.
    pub enabled: bool,
    /// Whether they can.
    pub ready: bool,
    /// Why not, and what to do.
    pub why_not: Option<String>,
    /// What is built in.
    pub adapters: Vec<PluginAdapter>,
    /// The plugins installed.
    pub plugins: Vec<Plugin>,
    /// The packages waiting.
    pub packages: Vec<PluginPackage>,
    /// What is revoked.
    pub revocations: Vec<PluginRevocation>,
}

/// A call HOSTRIX makes to an application, or a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Execution {
    /// Its id.
    pub id: String,
    /// What started it: `asked`, `queue`, `event`, `schedule`, `workflow`
    /// or `step`.
    pub source: String,
    /// The queue, the event, the schedule or the workflow; the path of one
    /// asked for.
    pub name: String,
    /// Which step of its workflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// What is called.
    pub path: String,
    /// `waiting`, `running`, `succeeded`, `failed` or `cancelled`.
    pub state: String,
    /// How many times it was tried.
    pub attempts: u32,
    /// How many times it may be.
    pub max_attempts: u32,
    /// The time each attempt has, in seconds.
    pub timeout_secs: u32,
    /// When it was asked.
    pub created_at: DateTime<Utc>,
    /// When it is tried next, while it waits.
    pub due_at: Option<DateTime<Utc>>,
    /// When it last started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub finished_at: Option<DateTime<Utc>>,
    /// The status of the last answer.
    pub status: Option<u16>,
    /// Why the last attempt failed.
    pub error: Option<String>,
}

/// An execution, with what was said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WholeExecution {
    /// The execution.
    #[serde(flatten)]
    pub execution: Execution,
    /// The type of what was sent.
    pub content_type: String,
    /// What was sent.
    pub payload: String,
    /// The last answer.
    pub answer: Option<String>,
    /// The steps of a workflow.
    #[serde(default)]
    pub steps: Vec<WholeExecution>,
}

/// Which executions of an application.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionQuery {
    /// In this state.
    pub state: Option<String>,
    /// Started by this.
    pub source: Option<String>,
    /// Of this queue, event, schedule or workflow.
    pub name: Option<String>,
    /// Older than this one.
    pub before: Option<String>,
    /// How many: 50 when not said.
    pub limit: Option<u32>,
}

/// What HOSTRIX is asked to call: one of `path`, `queue`, `workflow` and
/// `event`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StartExecution {
    /// The path called.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The command run once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The queue a message goes to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    /// The workflow started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// The event that happened, as `order.paid`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// What is sent; a text goes as it is with a `content_type`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    /// Its type; JSON when not said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// How long it waits first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_secs: Option<u32>,
    /// Asked twice with the same one, it is made once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// How many times it is tried, with `path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// The time each attempt has, with `path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    /// The wait before the second attempt, with `path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backoff_secs: Option<u32>,
}

/// A queue of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppQueue {
    /// Where its messages go.
    pub path: String,
    /// How many wait, those to be tried again too.
    pub waiting: u64,
    /// How many are being given.
    pub running: u64,
}

/// What calls a path of an application by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    /// The event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// The hour, a cron expression in UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// What is called; empty when a command is run instead.
    pub path: String,
    /// The command run in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// A step of a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStep {
    /// Its name.
    pub name: String,
    /// What is called.
    pub path: String,
    /// The steps before it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

/// A workflow of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWorkflow {
    /// Its steps.
    pub steps: Vec<WorkflowStep>,
}

/// What starts the executions of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triggers {
    /// Its queues, by name.
    pub queues: std::collections::BTreeMap<String, AppQueue>,
    /// What events and hours call.
    pub triggers: Vec<Trigger>,
    /// Its workflows, by name.
    pub workflows: std::collections::BTreeMap<String, AppWorkflow>,
}

/// A few words, in the languages of HOSTRIX.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Words {
    /// In English.
    pub en: String,
    /// In French.
    pub fr: String,
    /// In Spanish.
    pub es: String,
}

/// A database something needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeededDatabase {
    /// `postgresql`, `mariadb`, `mysql`, `valkey` or `redis`.
    pub engine: String,
    /// The secret its address is given in.
    pub secret: String,
}

/// A setting of a service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSetting {
    /// The variable.
    pub name: String,
    /// What it is.
    pub about: Words,
    /// What it is when nobody says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// What HOSTRIX fills it with: `url`, the address it answers at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    /// HOSTRIX makes it, of so many characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate: Option<u8>,
    /// Whether it is kept as a secret.
    #[serde(default)]
    pub secret: bool,
    /// What HOSTRIX makes is said once, when it is installed.
    #[serde(default)]
    pub told: bool,
}

/// A service that may be installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogService {
    /// Its name.
    pub name: String,
    /// Its version, the newest there is.
    pub version: String,
    /// Its name, for people.
    pub title: String,
    /// What it is for.
    pub category: String,
    /// What it does.
    pub about: Words,
    /// The site of its authors.
    pub site: String,
    /// Its licence.
    pub licence: String,
    /// The databases it needs.
    pub databases: Vec<NeededDatabase>,
    /// What may be set.
    pub settings: Vec<ServiceSetting>,
    /// What to do first, once it runs.
    pub first: Words,
    /// Who signed it; none: it comes with HOSTRIX.
    pub publisher: Option<String>,
    /// The versions there are, the newest first.
    pub versions: Vec<String>,
}

/// A part of an infrastructure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfrastructurePart {
    /// What its name ends with.
    pub name: String,
    /// The service it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Or the project it starts from, to be replaced by a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The databases of that project.
    #[serde(default)]
    pub databases: Vec<NeededDatabase>,
}

/// Several things installed at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Infrastructure {
    /// Its name.
    pub name: String,
    /// Its name, for people.
    pub title: Words,
    /// What it is made of.
    pub about: Words,
    /// Each part.
    pub parts: Vec<InfrastructurePart>,
}

/// What may be installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    /// The services.
    pub services: Vec<CatalogService>,
    /// The infrastructures.
    pub infrastructures: Vec<Infrastructure>,
    /// The publishers whose offers could not be read, and why.
    #[serde(default)]
    pub troubles: BTreeMap<String, String>,
}

/// Something to know of a service: `kind` says which of the others are
/// there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicePoint {
    /// `image`, `runs`, `keeps`, `database`, `memory` or `called`.
    pub kind: String,
    /// The image it starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// What is run to make its image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A volume it keeps data in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,
    /// Where it sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The engine of a database it is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// The memory it is given at most, in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mib: Option<u32>,
}

/// What a service would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceReport {
    /// Why it is not installed; empty: it may be.
    pub refused: Vec<String>,
    /// What to know of it.
    pub points: Vec<ServicePoint>,
}

/// One version of a service, read before it is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEdition {
    /// What it is.
    #[serde(flatten)]
    pub service: CatalogService,
    /// What to give back to install this and nothing else.
    pub digest: String,
    /// What it would do.
    pub report: ServiceReport,
    /// Its files, by path.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

/// What to install.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NewInstallation {
    /// A service…
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// … or an infrastructure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub infrastructure: Option<String>,
    /// The name it gets.
    pub name: String,
    /// The project it goes in.
    pub project: String,
    /// Its version; none: the newest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The digest of what was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Its settings, by variable.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
}

/// A database made for something installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledDatabase {
    /// Its engine.
    pub engine: String,
    /// The secret its address is given in.
    pub secret: String,
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// What something installed may go back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionBefore {
    /// The version.
    pub version: String,
    /// When its data was copied.
    pub at: DateTime<Utc>,
}

/// Something installed from the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installation {
    /// Its identifier.
    pub id: String,
    /// Its name, that of its application.
    pub name: String,
    /// Its application.
    pub app: String,
    /// The service it is; none for a project to replace by a repository.
    pub service: Option<String>,
    /// What it is, for people.
    pub title: String,
    /// What it came with, and its name: `team/office`.
    pub infrastructure: Option<String>,
    /// Who signed it; none: it comes with HOSTRIX.
    pub publisher: Option<String>,
    /// Its version.
    pub version: String,
    /// A later version there is.
    pub newer: Option<String>,
    /// `preparing`, `deploying`, `running`, `failed`, `saving`, `updating`,
    /// `restoring`, `going_back` or `removing`.
    pub state: String,
    /// Why the last thing asked was not done.
    pub error: Option<String>,
    /// Its databases.
    pub databases: Vec<InstalledDatabase>,
    /// What it may go back to.
    pub before: Option<VersionBefore>,
    /// Where it answers.
    pub url: Option<String>,
    /// When it was installed.
    pub created_at: DateTime<Utc>,
}

/// Something that was just installed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// It.
    #[serde(flatten)]
    pub installation: Installation,
    /// What HOSTRIX made to sign in with, by setting: said this once.
    #[serde(default)]
    pub told: BTreeMap<String, String>,
}

impl std::fmt::Debug for Installed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Installed")
            .field("installation", &self.installation)
            .field("told", &self.told.keys())
            .finish()
    }
}

/// A volume that goes away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeavingVolume {
    /// Its name.
    pub name: String,
    /// What it holds.
    pub bytes: u64,
}

/// What goes away with something installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removal {
    /// Its addresses.
    pub domains: Vec<String>,
    /// Its volumes.
    pub volumes: Vec<LeavingVolume>,
    /// Its databases.
    pub databases: Vec<InstalledDatabase>,
    /// Those of them another application uses too: they stay.
    pub shared: Vec<String>,
}

/// Something installed, and what goes away with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WholeInstallation {
    /// What it is.
    #[serde(flatten)]
    pub installation: Installation,
    /// What goes away with it.
    pub removal: Removal,
}

/// A plugin a publisher offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginOffer {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it does.
    pub about: String,
    /// Who signed it.
    pub publisher: String,
}

/// A plugin brought to the server, that waits to be approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroughtPlugin {
    /// Which it is.
    #[serde(flatten)]
    pub offer: PluginOffer,
    /// What to approve it with.
    pub digest: String,
}

/// What a cache and the limits did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCounts {
    /// Answers given from the cache, within their time.
    pub hits: u64,
    /// Those given past their time.
    pub stale: u64,
    /// Those asked of the application.
    pub misses: u64,
    /// Requests the cache has nothing to do with.
    pub passed: u64,
    /// Requests refused.
    pub refused: u64,
    /// The bytes given from the cache.
    pub bytes: u64,
}

impl CacheCounts {
    /// The share of the answers that came from the cache, in percent.
    pub fn from_cache(&self) -> Option<u64> {
        let given = self.hits + self.stale;
        (given * 100).checked_div(given + self.misses)
    }
}

/// What was answered in the last hour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeHour {
    /// The requests.
    pub requests: u64,
    /// Those answered 5xx.
    pub errors: u64,
    /// Half of them were answered within this, in milliseconds.
    pub p50_ms: Option<u64>,
    /// 95% of them were.
    pub p95_ms: Option<u64>,
    /// The cache and the limits.
    pub cache: CacheCounts,
}

/// A node that answers the visitors near it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    /// Its node.
    pub node: String,
    /// Its region.
    pub region: String,
    /// The country of its region.
    pub country: Option<String>,
    /// Whether it is connected.
    pub connected: bool,
    /// Whether what it answers for is what it should.
    pub synchronized: bool,
    /// When it took what it answers for.
    pub synchronized_at: Option<DateTime<Utc>>,
    /// What is wrong.
    pub problems: Vec<String>,
    /// What it answered in the last hour.
    pub hour: EdgeHour,
}

/// What a region answered for an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRegion {
    /// Its name.
    pub region: String,
    /// Its edges that answer for the application.
    pub edges: Vec<String>,
    /// What they answered in the last hour.
    pub hour: EdgeHour,
}

/// An entry of the audit log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Its number.
    pub seq: i64,
    /// When.
    pub at: DateTime<Utc>,
    /// Who: `{"user": id}`, `{"system": name}` or `{"webhook": name}`.
    pub actor: Value,
    /// What was done.
    pub action: String,
    /// To what.
    pub target: Option<String>,
    /// The application concerned.
    pub app: Option<String>,
    /// The details.
    pub details: Value,
    /// From where.
    pub ip: Option<String>,
    /// Its hash, that holds all those before.
    pub hash: String,
}

/// An entry of the audit log of a region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectedEntry {
    /// Its number here.
    pub id: i64,
    /// The server of the region.
    pub cluster: String,
    /// Which log of it.
    pub series: i64,
    /// The entry.
    pub entry: AuditEntry,
}

/// Where the audit logs are sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditForward {
    /// Where.
    pub to: String,
    /// The last entry of the server that is there.
    pub upto: i64,
    /// How many of its entries are not yet.
    pub waiting: i64,
    /// When something last went.
    pub sent_at: Option<DateTime<Utc>>,
    /// Since when it does not go, and why.
    pub failing: Option<(DateTime<Utc>, String)>,
}

/// How far the audit log of a region was collected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectedLog {
    /// The server of the region.
    pub cluster: String,
    /// Which log of it.
    pub series: i64,
    /// The last entry collected.
    pub upto: i64,
    /// When.
    pub at: DateTime<Utc>,
}

/// How far the audit logs were collected and sent on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditCollection {
    /// Where they are sent; `None`: they stay on the server.
    pub forward: Option<AuditForward>,
    /// The key that signs what is sent.
    pub key: Option<ProvenanceKey>,
    /// Those of the regions.
    pub regions: Vec<CollectedLog>,
}

/// Something unusual in the audit log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anomaly {
    /// Its number.
    pub id: i64,
    /// What it is (`new_place`, `guessed`…).
    pub kind: String,
    /// `info`, `warning` or `critical`.
    pub level: String,
    /// What was seen, and what is usual.
    pub message: String,
    /// Who did it, when known.
    pub user: Option<String>,
    /// From where.
    pub ip: Option<String>,
    /// The entries of the audit log it was read from.
    pub entries: Vec<i64>,
    /// When.
    pub at: DateTime<Utc>,
    /// `open`, `expected` once someone said so, or `incident`.
    pub state: String,
    /// The security incident it is part of.
    pub incident: Option<i64>,
    /// Who said so.
    pub decided_by: Option<String>,
    /// When.
    pub decided_at: Option<DateTime<Utc>>,
}

/// Something that happened in a security incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityMoment {
    /// When.
    pub at: DateTime<Utc>,
    /// Who; `None`: HOSTRIX.
    pub by: Option<String>,
    /// What.
    pub what: String,
}

/// What could contain a security incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityMeasure {
    /// Its number.
    pub id: i64,
    /// `close_sessions`, `revoke_tokens` or `lock_account`.
    pub measure: String,
    /// What it is proposed for.
    pub why: String,
    /// What it interrupts.
    pub costs: String,
    /// How to come back from it.
    pub undone: String,
    /// `asked`, `done`, `refused`, `expired`, `obsolete` or `undone`.
    pub state: String,
    /// When it was proposed.
    pub asked_at: DateTime<Utc>,
    /// Until when an answer counts.
    pub expires_at: DateTime<Utc>,
    /// Who answered.
    pub decided_by: Option<String>,
    /// When.
    pub decided_at: Option<DateTime<Utc>>,
    /// What it did.
    pub outcome: Option<String>,
}

/// Something that threatens an account or the installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityIncident {
    /// Its number.
    pub id: i64,
    /// What was seen first.
    pub title: String,
    /// The account it is about.
    pub user: Option<String>,
    /// Its e-mail address.
    pub account: Option<String>,
    /// `open` or `closed`.
    pub state: String,
    /// How sure one is that it is an attack, in percent.
    pub confidence: Option<i64>,
    /// How it went.
    pub timeline: Vec<SecurityMoment>,
    /// What could contain it.
    pub measures: Vec<SecurityMeasure>,
    /// When it was opened.
    pub opened_at: DateTime<Utc>,
    /// By whom; `None`: HOSTRIX.
    pub opened_by: Option<String>,
    /// When it was over.
    pub closed_at: Option<DateTime<Utc>>,
    /// Who said so.
    pub closed_by: Option<String>,
    /// What it was.
    pub cause: Option<String>,
}

/// Who or what does not follow a rule, or of which it is not known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceFinding {
    /// Who or what.
    pub subject: String,
    /// Why.
    pub why: String,
    /// Whether it is known.
    pub sure: bool,
}

/// A rule the installation asks of itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceRule {
    /// Its name.
    pub rule: String,
    /// What is asked.
    pub wanted: String,
    /// `ok`, `unknown` or `failing`.
    pub state: String,
    /// Since when, as last written.
    pub since: Option<DateTime<Utc>>,
    /// Who does not follow it.
    pub findings: Vec<ComplianceFinding>,
}

/// A library of a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    /// Where it comes from: `npm`, `cargo`, `golang` or `pypi`.
    pub from: String,
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
}

/// What is known of a vulnerability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advisory {
    /// Its identifier, like `GHSA-…`.
    pub id: String,
    /// Its other names, like `CVE-…`.
    pub aliases: Vec<String>,
    /// What it is.
    pub summary: String,
    /// `unknown`, `low`, `medium`, `high` or `critical`.
    pub rating: String,
    /// Where to read more.
    pub url: String,
}

/// A vulnerability of what an application runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vulnerability {
    /// The library that has it.
    pub part: Library,
    /// What is known of it.
    pub advisory: Advisory,
    /// The first version after this one without it.
    pub fixed: Option<String>,
    /// When it was first seen here.
    pub since: DateTime<Utc>,
    /// Why the application lives with it.
    pub waived: Option<VulnerabilityWaiver>,
}

/// A vulnerability an application lives with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VulnerabilityWaiver {
    /// The vulnerability.
    pub advisory: String,
    /// Why.
    pub reason: String,
    /// Until when.
    pub until: DateTime<Utc>,
    /// Who accepted it.
    pub created_by: Option<String>,
}

/// What an environment runs, and the vulnerabilities known in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentVulnerabilities {
    /// The environment.
    pub environment: String,
    /// The build it runs.
    pub build: String,
    /// How many libraries; `None`: built before they were read.
    pub parts: Option<u64>,
    /// The lock files they were read in.
    pub files: Vec<String>,
    /// When they were last looked up.
    pub looked_at: Option<DateTime<Utc>>,
    /// The worst first.
    pub vulnerabilities: Vec<Vulnerability>,
}

/// The vulnerabilities of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppVulnerabilities {
    /// Who is asked; `None`: nobody.
    pub source: Option<String>,
    /// The environments that run something.
    pub environments: Vec<EnvironmentVulnerabilities>,
    /// What it lives with, those over included.
    pub waivers: Vec<VulnerabilityWaiver>,
}

/// How many vulnerabilities an application has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VulnerabilityCount {
    /// The application.
    pub app: String,
    /// Its name.
    pub name: String,
    /// When they were last looked up.
    pub looked_at: Option<DateTime<Utc>>,
    /// How many of each rating, those it lives with left out.
    pub counts: std::collections::BTreeMap<String, u64>,
    /// How many it lives with.
    pub waived: u64,
}

/// The public key that checks the provenance of the builds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceKey {
    /// What the envelopes call it.
    pub id: String,
    /// The key, in PEM.
    pub pem: String,
}

/// What answers before the instances of an application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppEdge {
    /// What `[edge]` of its release in production asked for.
    pub policy: Value,
    /// What the cache of the server did since it started.
    pub here: CacheCounts,
    /// What each region with edges answered.
    pub regions: Vec<EdgeRegion>,
}

/// What to ask of an application again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purge {
    /// All of it.
    pub everything: bool,
    /// These paths, as asked.
    pub paths: Vec<String>,
    /// What starts so.
    pub prefixes: Vec<String>,
    /// What it answered with one of these tags (`Cache-Tag`).
    pub tags: Vec<String>,
}

/// What a purge did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purged {
    /// How many answers the server no longer gives.
    pub removed: u64,
    /// The edges that have not done it yet.
    pub waiting: Vec<String>,
}

/// One thing, by its names: an organisation; a project with its
/// organisation; an application; an environment with its application.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thing {
    /// The organisation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The application.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// Answered: it is not there any more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// What a token is limited to: what a role may do, one thing, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenLimits {
    /// The role it does not go beyond.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The one thing it works on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<Thing>,
}

/// A program that acts by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceAccount {
    /// Starts with `usr_`.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What roles are given to, as to a person.
    pub email: String,
    /// What it is for.
    pub description: String,
    /// Its role on the whole installation.
    pub role: String,
    /// Whether its keys are stopped.
    pub disabled: bool,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// Who made it.
    pub created_by: Option<String>,
    /// When one of its keys was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Its keys still valid.
    pub keys: Vec<Token>,
    /// The programs that act as it without a key.
    pub trusts: Vec<Trust>,
}

/// A program that acts as a service account by proving who it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trust {
    /// Its identifier.
    pub id: i64,
    /// Who signs its tokens.
    pub issuer: String,
    /// The program, there; `*` stands for anything.
    pub subject: String,
    /// For whom its token is made.
    pub audience: String,
    /// Since when.
    pub created_at: DateTime<Utc>,
}

/// A key of an hour, given in exchange of a proof. Shown only now.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchanged {
    /// The key.
    pub token: String,
    /// When it ends.
    pub expires_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for Exchanged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exchanged")
            .field("token", &"***")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Hours of the week.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hours {
    /// `mon` to `sun`; none: every day.
    #[serde(default)]
    pub days: Vec<String>,
    /// From, as `08:00`.
    pub from: String,
    /// To, as `19:00`; before `from`, it is of the next day.
    pub to: String,
    /// The time zone, as `Europe/Paris`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zone: String,
}

/// What a rule of access is about, and what it asks. What is left out takes
/// everything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessAsked {
    /// What it is for.
    pub description: String,
    /// Whether it counts.
    pub enabled: bool,
    /// About those who have one of these roles.
    pub roles: Vec<String>,
    /// About these users, by their address.
    pub users: Vec<String>,
    /// About requests of a `session`, a `token`, a `service`.
    pub kinds: Vec<String>,
    /// About these permissions.
    pub permissions: Vec<String>,
    /// About one thing, and what is in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<Thing>,
    /// Refuses, whatever the request brings.
    pub never: bool,
    /// From one of these networks.
    pub networks: Vec<String>,
    /// At these hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours: Option<Hours>,
    /// By an account whose two-factor authentication is on.
    pub two_factor: bool,
    /// From a session opened less than so many minutes ago.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_minutes: Option<u32>,
}

impl Default for AccessAsked {
    fn default() -> Self {
        AccessAsked {
            description: String::new(),
            enabled: true,
            roles: Vec::new(),
            users: Vec::new(),
            kinds: Vec::new(),
            permissions: Vec::new(),
            on: None,
            never: false,
            networks: Vec::new(),
            hours: None,
            two_factor: false,
            session_minutes: None,
        }
    }
}

/// A key of the server, without its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerKey {
    /// What it protects: `secrets`, `identities`, `nodes`, `database`,
    /// `backups`.
    pub key: String,
    /// The start of its SHA-256.
    pub id: String,
    /// `active`, `next` while it takes the place of the one in use, or
    /// `retired` once it was replaced.
    pub state: String,
    /// Since when it is in use, or was replaced.
    pub since: Option<DateTime<Utc>>,
    /// How many keys it protects, for the master keys.
    pub wraps: Option<usize>,
    /// Whether it can be replaced.
    pub rotates: bool,
    /// When it ends, for the authority of the nodes.
    #[serde(default)]
    pub ends: Option<DateTime<Utc>>,
    /// The nodes and the regions that do not have a certificate of the next
    /// authority yet.
    #[serde(default)]
    pub awaited: Vec<String>,
}

/// A key replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotatedKey {
    /// What it protects.
    pub key: String,
    /// The new one.
    pub id: String,
    /// The one before.
    pub before: String,
    /// How many keys were wrapped again.
    pub wrapped: usize,
    /// The nodes and the regions still awaited, or left.
    #[serde(default)]
    pub awaited: Vec<String>,
}

/// A rule of access: what is asked of a request beside a role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRule {
    /// Its name.
    pub name: String,
    /// What it asks.
    #[serde(flatten)]
    pub asked: AccessAsked,
    /// When it was first written.
    pub created_at: DateTime<Utc>,
    /// Who wrote it first.
    pub created_by: Option<String>,
    /// When it was last written.
    pub updated_at: DateTime<Utc>,
}

/// How much was used.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Quantities {
    /// Thousandths of a core, times seconds.
    pub cpu_milli_secs: i64,
    /// MiB of memory, times seconds.
    pub memory_mib_secs: i64,
    /// MiB of disk, times seconds.
    pub disk_mib_secs: i64,
    /// Hours of a core.
    pub cpu_hours: f64,
    /// Hours of a GiB of memory.
    pub memory_gib_hours: f64,
    /// Hours of a GiB of disk.
    pub disk_gib_hours: f64,
    /// The bytes received.
    pub rx_bytes: i64,
    /// The bytes sent.
    pub tx_bytes: i64,
    /// The requests answered.
    pub requests: i64,
}

/// What one thing used over a period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsedResource {
    /// Its identifier.
    pub resource: String,
    /// `application`, `machine`, `database`, `volume` or `bucket`.
    pub kind: String,
    /// Its last name.
    pub name: String,
    /// Whose it was; none: the installation.
    pub organization: Option<String>,
    /// In which project.
    pub project: Option<String>,
    /// The seconds it was seen for.
    pub counted_secs: i64,
    /// How much.
    #[serde(flatten)]
    pub quantities: Quantities,
}

/// What was used in one day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsedDay {
    /// When it starts (UTC).
    pub day: DateTime<Utc>,
    /// How much.
    #[serde(flatten)]
    pub quantities: Quantities,
}

/// What was used over a period; what is gone since is there too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Consumption {
    /// From when, included.
    pub from: DateTime<Utc>,
    /// Until when, excluded.
    pub to: DateTime<Utc>,
    /// All together.
    pub total: Quantities,
    /// Thing by thing.
    pub resources: Vec<UsedResource>,
    /// Day by day, those without anything left out.
    pub days: Vec<UsedDay>,
}

/// Which days: a month (`2026-11`), or from a day to another, both included;
/// the month under way when nothing is said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Period {
    /// The month.
    pub month: Option<String>,
    /// The first day (`2026-11-01`).
    pub from: Option<String>,
    /// The last day.
    pub to: Option<String>,
}

impl Period {
    pub(crate) fn query(&self) -> Vec<(&'static str, String)> {
        let all = [
            ("month", &self.month),
            ("from", &self.from),
            ("to", &self.to),
        ];
        all.into_iter()
            .filter_map(|(name, value)| Some((name, value.clone()?)))
            .collect()
    }
}

/// Who bills, in what, and with which taxes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingSettings {
    /// The currency (`EUR`).
    pub currency: String,
    /// Who bills.
    pub seller: String,
    /// Its address, on several lines.
    pub address: String,
    /// Its number for the taxes.
    pub tax_number: String,
    /// The taxes, in hundredths of a percent (2000: 20 %).
    pub tax_bps: i64,
    /// What is written at the end of the invoices.
    pub terms: String,
    /// Whether a month is closed by itself, a day after its end.
    pub automatic: bool,
    /// Since when they are so; not sent.
    #[serde(skip_serializing)]
    pub updated_at: Option<DateTime<Utc>>,
}

/// What each measure costs, in millionths of the currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rates {
    /// A core for an hour.
    pub cpu_hour: i64,
    /// A GiB of memory for an hour.
    pub memory_gib_hour: i64,
    /// A GiB of disk for a month of 730 hours.
    pub disk_gib_month: i64,
    /// A GiB sent.
    pub traffic_gib: i64,
    /// A million requests.
    pub million_requests: i64,
}

/// What things cost, from a day on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tariff {
    /// Which one.
    pub id: i64,
    /// The first day it applies.
    pub since: DateTime<Utc>,
    /// For everything.
    pub rates: Rates,
    /// For what has its own prices, by kind.
    pub kinds: BTreeMap<String, Rates>,
}

/// What an organisation may subscribe to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Its name.
    pub name: String,
    /// What it is.
    pub description: String,
    /// What it costs a month, in millionths of the currency.
    pub monthly: i64,
    /// The consumption it comes with, in millionths of the currency.
    pub included: i64,
}

/// What there is to pay, and how it comes to that: in millionths of the
/// currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amounts {
    /// What was used.
    pub usage: i64,
    /// Of it, what the plan comes with.
    pub included: i64,
    /// What the plan costs.
    pub subscription: i64,
    /// What the discount takes off.
    pub discount: i64,
    /// What the credits pay.
    pub credit: i64,
    /// What is left, before the taxes.
    pub net: i64,
    /// The taxes.
    pub tax: i64,
    /// What there is to pay.
    pub total: i64,
}

/// What one thing cost over a month, in millionths of the currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillLine {
    /// Its identifier.
    pub resource: String,
    /// What it is.
    pub kind: String,
    /// Its last name.
    pub name: String,
    /// In which project.
    pub project: Option<String>,
    /// Its processor.
    pub cpu: i64,
    /// Its memory.
    pub memory: i64,
    /// Its disk.
    pub disk: i64,
    /// What it sent.
    pub traffic: i64,
    /// Its requests.
    pub requests: i64,
    /// All together.
    pub amount: i64,
}

/// The plan of a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillPlan {
    /// Its name.
    pub name: String,
    /// What it costs a month.
    pub monthly: i64,
    /// The consumption it comes with.
    pub included: i64,
}

/// Where a month is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillForecast {
    /// The whole days it is worked out from.
    pub days: u32,
    /// What there would be to pay.
    pub total: i64,
    /// The same, before the taxes.
    pub net: i64,
    /// If each day left cost what the cheapest did.
    pub low: i64,
    /// If each day left cost what the dearest did.
    pub high: i64,
}

/// Who bills, as it was said then.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seller {
    /// Its name.
    pub name: String,
    /// Its address, on several lines.
    pub address: String,
    /// Its number for the taxes.
    pub tax_number: String,
    /// What is written at the end.
    pub terms: String,
}

/// What a month costs an organisation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bill {
    /// Who bills.
    pub seller: Seller,
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// The organisation.
    pub organization: String,
    /// The currency.
    pub currency: String,
    /// Whether there were prices.
    pub priced: bool,
    /// The plan.
    pub plan: Option<BillPlan>,
    /// The discount, of a hundred.
    pub discount_percent: i64,
    /// The taxes, in hundredths of a percent.
    pub tax_bps: i64,
    /// What it comes to.
    #[serde(flatten)]
    pub amounts: Amounts,
    /// Thing by thing, the dearest first.
    pub lines: Vec<BillLine>,
    /// The number of its invoice; none: the month is not closed.
    pub number: Option<String>,
    /// When it was closed.
    pub issued_at: Option<DateTime<Utc>>,
    /// Where it is going, while it is under way.
    pub forecast: Option<BillForecast>,
}

/// One month of an organisation, among others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillMonth {
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// The currency.
    pub currency: String,
    /// What it comes to.
    #[serde(flatten)]
    pub amounts: Amounts,
    /// The number of its invoice; none: it is not closed.
    pub number: Option<String>,
}

/// An invoice, among others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invoice {
    /// Its number.
    pub number: String,
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// The organisation, by its name then.
    pub organization: String,
    /// Which one it is, renamed or gone since.
    pub organization_id: String,
    /// The currency.
    pub currency: String,
    /// What there is to pay, in millionths of the currency.
    pub total: i64,
    /// When it was made.
    pub issued_at: DateTime<Utc>,
}

/// A plan an organisation had, has or will have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    /// The name of the plan.
    pub plan: String,
    /// What it costs a month.
    pub monthly: i64,
    /// The consumption it comes with.
    pub included: i64,
    /// The first month.
    pub since: DateTime<Utc>,
    /// The first month without it; none: it goes on.
    pub until: Option<DateTime<Utc>>,
}

/// What is taken off what an organisation pays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discount {
    /// How much, of a hundred.
    pub percent: i64,
    /// Why.
    pub reason: String,
    /// The first month.
    pub since: DateTime<Utc>,
    /// The first month without it; none: it goes on.
    pub until: Option<DateTime<Utc>>,
}

/// What an organisation does not have to pay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credit {
    /// Which one.
    pub id: i64,
    /// How much was given.
    pub amount: i64,
    /// What is left of it.
    pub left: i64,
    /// Why.
    pub reason: String,
    /// When it is worth nothing any more; none: never.
    pub expires: Option<DateTime<Utc>>,
    /// When it was given.
    pub created_at: DateTime<Utc>,
}

/// How an organisation is billed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Billing {
    /// The currency.
    pub currency: String,
    /// The plans it had, has and will have, the oldest first.
    pub subscriptions: Vec<Subscription>,
    /// What is taken off, the oldest first.
    pub discounts: Vec<Discount>,
    /// Its credits, the oldest first.
    pub credits: Vec<Credit>,
    /// What it means to spend a month at most.
    pub budget: Option<i64>,
    /// How much of it was told to be spent this month, of a hundred: 80 or
    /// 100.
    #[serde(default)]
    pub reached: Option<i64>,
    /// Whether it was told that this month would pass it.
    #[serde(default)]
    pub foretold: bool,
}

/// Something that does not add up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// What was compared: `invoice`, `measure`, `twice` or `unseen`.
    pub what: String,
    /// Of which thing; for an invoice, its number.
    pub of: String,
    /// Its name.
    pub name: String,
    /// What it should be.
    pub expected: i64,
    /// What it is.
    pub found: i64,
}

/// What came out of comparing the counts of a month with one another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconciliation {
    /// The month (`2026-11`, UTC).
    pub month: String,
    /// How many comparisons were made.
    pub compared: u64,
    /// Those that do not add up.
    pub gaps: Vec<Gap>,
}

/// Something HOSTRIX recommends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recommendation {
    /// Its number.
    pub id: i64,
    /// `oversized`, `tight`, `growth`, `placement`, `cost`, `recurring`,
    /// `unused` or `capacity`.
    pub kind: String,
    /// What it is about.
    pub subject: String,
    /// The application.
    pub app: Option<String>,
    /// The environment.
    pub environment: Option<String>,
    /// The organisation.
    pub organization: Option<String>,
    /// Why.
    pub cause: String,
    /// What was measured.
    pub evidence: Vec<String>,
    /// How sure it is, in percent.
    pub confidence: i64,
    /// What approving does.
    pub action: Option<Order>,
    /// What it holds for: sent back to approve it.
    pub conditions: String,
    /// `safe` or `interrupts`.
    pub risk: String,
    /// What it changes to what is paid a month, in millionths, at most.
    pub monthly_cost: Option<i64>,
    /// The currency.
    pub currency: Option<String>,
    /// How to go back.
    pub rollback: String,
    /// The permission it takes to answer.
    pub needs: String,
    /// Whether the caller may answer it now.
    pub answerable: bool,
    /// `open`, `applying`, `done`, `failed`, `refused`, `expired` or
    /// `obsolete`.
    pub state: String,
    /// When it was found.
    pub created_at: DateTime<Utc>,
    /// When it was looked at last.
    pub updated_at: DateTime<Utc>,
    /// Until when it can be approved.
    pub expires_at: DateTime<Utc>,
    /// Who answered.
    pub decided_by: Option<String>,
    /// When.
    pub decided_at: Option<DateTime<Utc>>,
    /// What they said.
    pub note: Option<String>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
    /// How.
    pub outcome: Option<String>,
    /// What it gave: `held`, `not_held`, `unknown`; none: not known yet.
    pub result: Option<String>,
    /// How that is known.
    pub result_note: Option<String>,
    /// When that was looked at.
    pub judged_at: Option<DateTime<Utc>>,
}

/// What approving a recommendation does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Order {
    /// Runs it with these; those not said are left as they are.
    Scale {
        /// How many instances.
        instances: Option<u32>,
        /// The memory of one.
        memory_mib: Option<u64>,
        /// The CPU of one, in thousandths.
        cpu_millis: Option<u64>,
    },
    /// Places its instances again.
    Restart,
    /// Nothing: a person takes it up.
    #[serde(other)]
    Look,
}

/// Where what an environment takes is going: its memory, or its CPU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outlook {
    /// `memory_mib` or `cpu_millis`, of one instance.
    pub setting: String,
    /// What it may take.
    pub limit: Option<u32>,
    /// The highest of each day, the oldest first.
    pub days: Vec<DayPeak>,
    /// Whether it really goes up.
    pub grows: bool,
    /// What it will be in 30 days, if it goes on.
    pub in_30_days: Option<i64>,
    /// When it reaches the limit, if it goes on.
    pub reaches_limit_on: Option<DateTime<Utc>>,
}

/// The highest of a day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayPeak {
    /// The day.
    pub day: DateTime<Utc>,
    /// The highest measured.
    pub peak: i64,
}

/// What an environment would cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Estimate {
    /// What it is given; none: nothing runs.
    pub given: Option<Scale>,
    /// What it would be given.
    pub wanted: Scale,
    /// The currency; none: there is no price.
    pub currency: Option<String>,
    /// Whether what it takes was measured for a day or more.
    pub measured: bool,
    /// What it costs a month, as it is.
    pub now: Option<Monthly>,
    /// What it would cost.
    pub then: Monthly,
    /// Whether there is room for it.
    pub room: Option<Fits>,
}

/// What something costs a month, in millionths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monthly {
    /// If it goes on taking what it takes; none: not measured.
    pub usual: Option<i64>,
    /// If it takes all it may, all month; none: no limit.
    pub most: Option<i64>,
}

/// Whether something has room, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fits {
    /// Whether it has.
    pub fits: bool,
    /// How many instances each node takes.
    pub nodes: BTreeMap<String, u16>,
    /// Why not.
    pub refused: Vec<String>,
    /// How many more like these would go in after.
    pub more: u32,
}

/// What is tried on the nodes, without touching them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scenario {
    /// Nodes lost, by name, or a whole region: `region:eu`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lose: Vec<String>,
    /// Nodes added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<AddedNodes>,
    /// What is placed besides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Besides>,
}

/// Nodes added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedNodes {
    /// How many.
    pub count: u16,
    /// The memory of one.
    pub memory_mib: u64,
    /// The CPU of one, in thousandths.
    pub cpu_millis: u64,
    /// Its labels: `region`, `zone`…
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

/// What is placed besides what runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Besides {
    /// How many instances.
    pub instances: u16,
    /// The memory of one.
    pub memory_mib: u64,
    /// The CPU of one, in thousandths.
    #[serde(default)]
    pub cpu_millis: u64,
    /// The labels a node must carry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constraints: BTreeMap<String, String>,
    /// The regions it may run in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<String>,
}

/// What would happen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Simulated {
    /// What ran on what is lost, the ones with no place first.
    pub moved: Vec<MovedApp>,
    /// Where what is placed besides would go.
    pub placed: Option<Fits>,
    /// What is left then, by node.
    pub left: Vec<LeftOn>,
}

/// What becomes of something that ran on what is lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedApp {
    /// What it is.
    pub name: String,
    /// How many instances were there.
    pub instances: u16,
    /// How many go on running elsewhere.
    pub kept: u16,
    /// Where the others would go.
    pub to: BTreeMap<String, u16>,
    /// Why they could not.
    pub refused: Vec<String>,
}

/// What is left on a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOn {
    /// The node.
    pub name: String,
    /// Whether it takes anything new.
    pub takes: bool,
    /// The memory left.
    pub memory_mib: u64,
    /// The CPU left, in thousandths.
    pub cpu_millis: u64,
}
