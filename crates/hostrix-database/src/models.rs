//! The tables of HOSTRIX, as Memoire models.
//!
//! The identifiers are the typed ones of the Core (stored as UUIDs), the times
//! are in UTC. Secrets are not here: they live encrypted in their own store.

use chrono::{DateTime, Utc};
use hostrix_contracts::execution::{ExecutionState, Source};
use hostrix_contracts::installation::InstallationState;
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;
use serde::{Deserialize, Serialize};

/// What a user may do (see `hostrix-permissions`).
///
/// The roles are not one above the other: each is a set of permissions.
#[derive(DbEnum, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[memoire(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Nothing by itself: only what roles given on applications allow.
    Guest,
    /// Reads only.
    Viewer,
    /// Sees the applications and what they use.
    Billing,
    /// Deploys and manages the applications.
    Developer,
    /// Runs the platform: deployments, nodes, alerts, repairs.
    Operator,
    /// Watches over it: the audit log, the users, the secrets.
    Security,
    /// Manages everything but the owner.
    Admin,
    /// Owns the installation.
    Owner,
}

/// What a role is given on: the `scope` of a [`GrantRecord`].
pub mod scope {
    /// An organisation, and everything in it.
    pub const ORGANIZATION: &str = "organization";
    /// A project, and its applications.
    pub const PROJECT: &str = "project";
    /// An application, and its environments.
    pub const APP: &str = "app";
    /// One environment of an application.
    pub const ENVIRONMENT: &str = "environment";
}

/// A role given to a user on one thing only, beside the role they have on
/// the whole installation.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "grants")]
pub struct GrantRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Who.
    #[memoire(index)]
    pub user: UserId,
    /// What they may do there.
    pub role: Role,
    /// On what kind of thing (see [`scope`]).
    pub scope: String,
    /// Its identifier.
    #[memoire(index)]
    pub target: String,
    /// The application it is, or belongs to.
    #[memoire(index)]
    pub app: Option<AppId>,
    /// When it was given.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
}

/// A group of people and of projects, with its own limits.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "organizations")]
pub struct Organization {
    /// The organisation.
    #[memoire(primary_key)]
    pub id: OrganizationId,
    /// Its name in addresses: lower case, digits and dashes, unique (`acme`).
    #[memoire(unique)]
    pub name: String,
    /// Its name for people (`Acme Corp`).
    pub title: String,
    /// The most applications it may have; none: as many as wanted.
    pub max_apps: Option<i64>,
    /// The most projects.
    pub max_projects: Option<i64>,
    /// The most people with a role in it.
    pub max_members: Option<i64>,
    /// The most instances one environment of its applications may run.
    pub max_instances: Option<i64>,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
}

/// A project of an organisation: some of its applications, together.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "projects", unique(organization, name))]
pub struct Project {
    /// The project.
    #[memoire(primary_key)]
    pub id: ProjectId,
    /// Its organisation.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// Its name: lower case, digits and dashes, unique in the organisation.
    pub name: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
}

/// The project an application is in. An application with none belongs to
/// the installation alone.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_projects")]
pub struct AppProject {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// Its project.
    #[memoire(index)]
    pub project: ProjectId,
    /// The organisation of the project.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// Someone asked to join an organisation. Whoever holds the token it was
/// made with, and the e-mail address, joins with the role.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "invitations")]
pub struct Invitation {
    /// The invitation.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The organisation.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// Who is invited.
    pub email: String,
    /// The role they will have in it.
    pub role: Role,
    /// The SHA-256 of its token; the token itself is shown once.
    #[memoire(unique)]
    pub token_hash: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
    /// Until when it may be accepted.
    pub expires_at: DateTime<Utc>,
    /// When it was accepted.
    pub accepted_at: Option<DateTime<Utc>>,
    /// By whom.
    pub accepted_by: Option<UserId>,
}

/// A person who signs in to HOSTRIX.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "users")]
pub struct User {
    /// The user.
    #[memoire(primary_key)]
    pub id: UserId,
    /// The e-mail address, unique, in lower case.
    #[memoire(unique)]
    pub email: String,
    /// The name shown.
    pub name: String,
    /// What the user may do.
    pub role: Role,
    /// The Argon2id hash of the password (PHC string).
    pub password_hash: String,
    /// The TOTP secret, encrypted, when two-factor authentication is on.
    pub totp_secret: Option<String>,
    /// A disabled user cannot sign in.
    pub disabled: bool,
    /// When the user was created.
    pub created_at: DateTime<Utc>,
    /// When the user was last changed.
    pub updated_at: DateTime<Utc>,
}

/// An account whose address nobody proved: it was made with an invitation,
/// that who invites passes on themselves.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "addresses_to_prove")]
pub struct AddressToProve {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The account.
    #[memoire(unique)]
    pub user: UserId,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// An application hosted by HOSTRIX.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "apps")]
pub struct App {
    /// The application.
    #[memoire(primary_key)]
    pub id: AppId,
    /// Its name: lower case, digits and dashes, unique (`shop`).
    #[memoire(unique)]
    pub name: String,
    /// The GitHub repository (`owner/name`).
    pub repository: Option<String>,
    /// The branch deployed to production.
    pub branch: String,
    /// The technology, once detected.
    pub stack: Option<Stack>,
    /// How it runs, once chosen.
    pub mode: Option<ExecutionMode>,
    /// Deploy on each push to the branch.
    pub auto_deploy: bool,
    /// Who created it.
    pub created_by: Option<UserId>,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
}

/// An environment of an application: production, staging, a preview.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "environments", unique(app, name))]
pub struct Environment {
    /// The environment.
    #[memoire(primary_key)]
    pub id: EnvironmentId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// Its name (`production`).
    pub name: String,
    /// The release running, if any.
    pub current_release: Option<ReleaseId>,
    /// When it was created.
    pub created_at: DateTime<Utc>,
}

/// Where a build or a deployment is.
#[derive(DbEnum, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[memoire(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Waiting for its turn.
    Queued,
    /// Running.
    Running,
    /// Finished well.
    Succeeded,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
}

impl RunStatus {
    /// Whether it will not change any more.
    pub const fn is_finished(self) -> bool {
        matches!(
            self,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
        )
    }
}

/// A build of a commit.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "builds")]
pub struct Build {
    /// The build.
    #[memoire(primary_key)]
    pub id: BuildId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The commit built (40 hex digits).
    pub commit: String,
    /// Where it is.
    pub status: RunStatus,
    /// The artifact made: a directory or an image reference.
    pub artifact: Option<String>,
    /// The SHA-256 of the artifact.
    pub artifact_sha256: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// When it was asked for.
    pub created_at: DateTime<Utc>,
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it finished.
    pub finished_at: Option<DateTime<Utc>>,
}

/// A build with its configuration, numbered per environment (v1, v2…).
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "releases", unique(environment, version))]
pub struct Release {
    /// The release.
    #[memoire(primary_key)]
    pub id: ReleaseId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// Its environment.
    pub environment: EnvironmentId,
    /// Its number in the environment.
    pub version: i64,
    /// The build it runs.
    pub build: BuildId,
    /// The configuration frozen with it (JSON: start command, port, health check, names of the secrets).
    pub config: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

/// What started a deployment.
#[derive(DbEnum, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[memoire(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// A push to the branch.
    Push,
    /// Someone, from the dashboard or the API.
    Manual,
    /// A return to an earlier release.
    Rollback,
    /// The recovery engine.
    Recovery,
    /// Another service, at the address given to it.
    Hook,
}

/// A deployment of a commit to an environment.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "deployments")]
pub struct Deployment {
    /// The deployment.
    #[memoire(primary_key)]
    pub id: DeploymentId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// Its environment.
    pub environment: EnvironmentId,
    /// The commit deployed.
    pub commit: String,
    /// What started it.
    pub trigger: Trigger,
    /// Where it is.
    pub status: RunStatus,
    /// The step reached (1 to 19).
    pub step: i32,
    /// The build used.
    pub build: Option<BuildId>,
    /// The release made.
    pub release: Option<ReleaseId>,
    /// Why it failed.
    pub error: Option<String>,
    /// Who started it, if someone did.
    pub started_by: Option<UserId>,
    /// When it was asked for.
    pub created_at: DateTime<Utc>,
    /// When it finished.
    pub finished_at: Option<DateTime<Utc>>,
}

/// The state of the certificate of a domain.
#[derive(DbEnum, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[memoire(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TlsStatus {
    /// No certificate yet.
    None,
    /// Being issued.
    Pending,
    /// Valid.
    Active,
    /// Issuing failed.
    Failed,
}

/// A domain name pointing to an environment.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "domains")]
pub struct Domain {
    /// The domain.
    #[memoire(primary_key)]
    pub id: DomainId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// Its environment.
    pub environment: EnvironmentId,
    /// The host name, unique, in lower case (`shop.example.com`).
    #[memoire(unique)]
    pub hostname: String,
    /// Whether its DNS points to the VPS.
    pub verified: bool,
    /// Its certificate.
    pub tls: TlsStatus,
    /// When the certificate expires.
    pub tls_expires_at: Option<DateTime<Utc>>,
    /// When it was added.
    pub created_at: DateTime<Utc>,
}

/// A domain that its application may serve: its organisation proved that it is
/// its own, once. That it points here is another thing, that comes and goes.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "proved_domains")]
pub struct ProvedDomain {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The domain.
    #[memoire(unique)]
    pub domain: DomainId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// A domain that sends its visitors to another one of its application
/// (`www.shop.com` to `shop.com`).
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "forwarded_domains")]
pub struct ForwardedDomain {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The domain.
    #[memoire(unique)]
    pub domain: DomainId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The host name they are sent to.
    pub target: String,
}

/// A signed-in session of the dashboard. Only the SHA-256 of its token is
/// kept: a copy of the database signs nobody in.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "sessions")]
pub struct Session {
    /// The session.
    #[memoire(primary_key)]
    pub id: SessionId,
    /// Who is signed in.
    #[memoire(index)]
    pub user: UserId,
    /// The SHA-256 of the token, in hexadecimal.
    #[memoire(unique)]
    pub token_hash: String,
    /// When it began.
    pub created_at: DateTime<Utc>,
    /// When it was last used.
    pub last_seen_at: DateTime<Utc>,
    /// When it ends if it is not used before.
    pub expires_at: DateTime<Utc>,
    /// The address it began from.
    pub ip: Option<String>,
    /// The browser it began in.
    pub user_agent: Option<String>,
    /// When it was ended (sign-out, password change).
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A device someone signs in from: a browser that keeps the token it was
/// given, whose SHA-256 is here. It signs nobody in: it only says that a
/// sign-in comes from a device already known.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "devices")]
pub struct Device {
    /// The device.
    #[memoire(primary_key)]
    pub id: DeviceId,
    /// Whose it is.
    #[memoire(index)]
    pub user: UserId,
    /// The SHA-256 of its token, in hexadecimal.
    #[memoire(unique)]
    pub token_hash: String,
    /// What it looks like (`Safari on iPhone`).
    pub name: String,
    /// When someone first signed in from it.
    pub created_at: DateTime<Utc>,
    /// When someone last signed in from it.
    pub last_seen_at: DateTime<Utc>,
    /// From where, that time.
    pub last_ip: Option<String>,
    /// When it was revoked.
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A device that shows notifications to someone: their phone, or a browser.
#[derive(Model, Clone, PartialEq)]
#[memoire(table = "push_devices")]
pub struct PushDevice {
    /// The device.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Whose it is.
    #[memoire(index)]
    pub user: UserId,
    /// The session it was turned on in, or the last one there: once a person
    /// ends it, the device is told nothing more.
    #[memoire(index)]
    pub session: SessionId,
    /// The SHA-256 of its address, in hexadecimal.
    #[memoire(unique)]
    pub endpoint_hash: String,
    /// Where its messages are left.
    pub endpoint: String,
    /// Its public key.
    pub public_key: String,
    /// What it shares with this server.
    pub auth: String,
    /// What it looks like (`Safari on iPhone`).
    pub name: String,
    /// The language it reads (`fr`).
    pub lang: String,
    /// From which severity it is told (`info`, `warning`, `critical`).
    pub level: String,
    /// When it was turned on.
    pub created_at: DateTime<Utc>,
    /// When a message was taken for it last.
    pub sent_at: Option<DateTime<Utc>>,
    /// Why the last one was not, if it was not.
    pub trouble: Option<String>,
}

/// Never its address nor its keys.
impl std::fmt::Debug for PushDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushDevice")
            .field("id", &self.id)
            .field("user", &self.user)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Who a user is at the provider people sign in with: once linked, it is
/// this, not the e-mail address, that says whose account it is.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "user_identities")]
pub struct UserIdentity {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Whose it is: one each.
    #[memoire(unique)]
    pub user: UserId,
    /// The provider (its issuer).
    pub issuer: String,
    /// The person, there.
    #[memoire(index)]
    pub subject: String,
    /// When it was linked.
    pub created_at: DateTime<Utc>,
}

/// The device a session began on.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "session_devices")]
pub struct SessionDevice {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The session.
    #[memoire(unique)]
    pub session: SessionId,
    /// Its device.
    #[memoire(index)]
    pub device: DeviceId,
}

/// A token for the API, the CLI or a CI job. Only the SHA-256 of the token is
/// kept; it is shown once, when it is made.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "api_tokens")]
pub struct ApiToken {
    /// The token.
    #[memoire(primary_key)]
    pub id: ApiTokenId,
    /// Whose it is: it acts as this user.
    #[memoire(index)]
    pub user: UserId,
    /// What it is for (`deploy from CI`).
    pub name: String,
    /// The SHA-256 of the token, in hexadecimal.
    #[memoire(unique)]
    pub token_hash: String,
    /// Its first characters, to recognise it in a list (`hxt_3f9a1c`).
    pub prefix: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it was last used.
    pub last_used_at: Option<DateTime<Utc>>,
    /// When it stops working, if it does.
    pub expires_at: Option<DateTime<Utc>>,
    /// When it was revoked.
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A recovery code of two-factor authentication: used once, when the phone
/// is lost. Only its SHA-256 is kept.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "recovery_codes")]
pub struct RecoveryCode {
    /// The row.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Whose it is.
    #[memoire(index)]
    pub user: UserId,
    /// The SHA-256 of the code, in hexadecimal.
    #[memoire(unique)]
    pub code_hash: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it was used.
    pub used_at: Option<DateTime<Utc>>,
}

/// A webhook delivery already received: the same delivery is never handled
/// twice, even after a restart.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "webhook_deliveries")]
pub struct WebhookDelivery {
    /// Its identifier, given by the sender (`X-GitHub-Delivery`).
    #[memoire(primary_key)]
    pub id: String,
    /// Who sent it (`github`).
    pub source: String,
    /// What it is about (`push`).
    pub event: String,
    /// When it was received.
    #[memoire(index)]
    pub received_at: DateTime<Utc>,
}

/// One version of a secret of an application, sealed: its value encrypted
/// with its own data key, that key wrapped by a master key
/// (`hostrix-secrets`). Nothing here reads without the master key.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "secrets", unique(app, name, version))]
pub struct SecretRecord {
    /// The record.
    #[memoire(primary_key)]
    pub id: SecretId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// Its name, as a variable (`DATABASE_URL`).
    pub name: String,
    /// Its version, from 1: a new value is a new version.
    pub version: i64,
    /// The master key that wraps the data key.
    pub key_id: String,
    /// The data key, wrapped (base64 of nonce and ciphertext).
    pub wrapped_key: String,
    /// The value, encrypted (base64 of nonce and ciphertext).
    pub ciphertext: String,
    /// When it was set.
    pub created_at: DateTime<Utc>,
    /// Who set it.
    pub created_by: Option<UserId>,
}

impl SecretRecord {
    /// Whether this version was revoked: its value is erased, it stays in
    /// the history.
    pub fn revoked(&self) -> bool {
        self.ciphertext.is_empty()
    }
}

/// What happened to a secret: kept when its versions are forgotten. Never
/// a value.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "secret_events")]
pub struct SecretEvent {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The name of the secret.
    pub name: String,
    /// What happened: `set`, `restore`, `revoke`, `delete`, `use`.
    pub action: String,
    /// The version it happened to, when it is one.
    pub version: Option<i64>,
    /// What else there is to know (`from version 2`, `build, run`).
    pub note: String,
    /// When.
    pub at: DateTime<Utc>,
    /// By whom.
    pub by: Option<UserId>,
}

/// When a secret is given: to the builds, to the instances, or both. A
/// secret without one is given to the instances only.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "secret_uses", unique(app, name))]
pub struct SecretUse {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The name of the secret.
    pub name: String,
    /// Given to the builds.
    pub build: bool,
    /// Given to the instances.
    pub run: bool,
    /// When this was decided.
    pub updated_at: DateTime<Utc>,
    /// By whom.
    pub updated_by: Option<UserId>,
}

/// The version of a secret the instances of an environment were last
/// started with: what still holds a version when it is revoked.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "secrets_given", unique(app, environment, name))]
pub struct SecretGiven {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The name of the environment.
    pub environment: String,
    /// The name of the secret.
    pub name: String,
    /// The version its instances hold.
    pub version: i64,
    /// Since when.
    pub at: DateTime<Utc>,
}

/// A node of the cluster: a machine that runs instances for the Control
/// Plane, known by its name (that of its certificate).
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "nodes")]
pub struct NodeRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its name (`paris-1`), that of its certificate.
    #[memoire(unique)]
    pub name: String,
    /// `registered` (never seen), `online`, `lost` or `revoked`.
    pub state: String,
    /// What it said it has free, in JSON.
    pub capacity: String,
    /// How many instances it said it runs.
    pub instances: i64,
    /// The version of its software.
    pub software: Option<String>,
    /// The version of the protocol it speaks with the Control Plane.
    pub protocol: Option<i64>,
    /// When it was registered.
    pub registered_at: DateTime<Utc>,
    /// When it was last heard from.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Who registered it.
    pub registered_by: Option<UserId>,
}

/// What people decided about a node: its labels (`region = eu`, matched by
/// the constraints of placement), and whether it is held out of placement
/// (drained, or back after an incident) and why.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "node_settings")]
pub struct NodeSettings {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The node.
    #[memoire(unique)]
    pub node: String,
    /// Its labels, a JSON object.
    pub labels: String,
    /// Whether it takes no new instance.
    pub held: bool,
    /// Why (`drained`, `back after an incident`).
    pub reason: Option<String>,
    /// When they were last changed.
    pub updated_at: DateTime<Utc>,
}

/// The fewest and the most instances of an environment: scaling, by hand
/// or automatic, stays within.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "scale_bounds")]
pub struct ScaleBounds {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// The fewest instances.
    pub min_instances: i64,
    /// The most instances.
    pub max_instances: i64,
    /// When they were last changed.
    pub updated_at: DateTime<Utc>,
}

/// How an environment scales by itself, within its bounds: out when its
/// instances stay busy, in when they stay idle.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "autoscale_policies")]
pub struct AutoscalePolicy {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// Whether it is followed.
    pub enabled: bool,
    /// Out above this CPU, in percent of what each instance may use.
    pub cpu_high_percent: i64,
    /// In below this CPU.
    pub cpu_low_percent: i64,
    /// Out once above for this long, in seconds.
    pub out_after_secs: i64,
    /// In once below for this long, in seconds.
    pub in_after_secs: i64,
    /// Nothing more for this long after a change, in seconds.
    pub cooldown_secs: i64,
    /// When it last scaled.
    pub last_change_at: Option<DateTime<Utc>>,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
}

/// How an application's releases replace the one before, as people chose
/// over its `hostrix.toml`.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "strategy_choices")]
pub struct StrategyChoice {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// The strategy (`standard`, `zero_downtime`, `blue_green`, `canary`).
    pub strategy: String,
    /// When it was chosen.
    pub updated_at: DateTime<Utc>,
}

/// Whether an application goes on the nodes, chosen over its
/// `hostrix.toml`.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "node_choices")]
pub struct NodeChoice {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// Whether it does.
    pub nodes: bool,
    /// When it was chosen.
    pub updated_at: DateTime<Utc>,
}

/// An environment closed for works: its visitors read `message` until it is
/// opened again.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "closed_sites")]
pub struct ClosedSite {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// What they read; empty: what HOSTRIX says by itself.
    pub message: String,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// An environment whose visitors are asked for a password: whoever knows it
/// comes in, without an account.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "site_passwords")]
pub struct SitePassword {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// Its hash (Argon2id).
    pub hash: String,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// The address another service calls to have an environment built and
/// deployed again: what is published elsewhere shows in the site.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "deploy_hooks")]
pub struct DeployHook {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// The SHA-256 of what is secret in it.
    #[memoire(unique)]
    pub hash: String,
    /// Since when.
    pub since: DateTime<Utc>,
    /// Called for the last time.
    pub used_at: Option<DateTime<Utc>>,
}

/// The plain variables that a project gives to all its applications; its
/// secrets are in the vault, under [`ProjectId::vault`].
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "project_variables")]
pub struct ProjectVariables {
    /// The project.
    #[memoire(primary_key)]
    pub project: ProjectId,
    /// Their values by name, as JSON.
    pub env: String,
    /// When they changed.
    pub updated_at: DateTime<Utc>,
}

/// The repository an application may be fetched from with the rights of the
/// GitHub App, by who could decide it. Another one is fetched as anybody
/// does: the App reaches repositories not everybody here may read.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_repositories")]
pub struct AppRepository {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// The repository (`owner/name`).
    #[memoire(index)]
    pub repository: String,
    /// Since when.
    pub given_at: DateTime<Utc>,
}

/// Something that went wrong, from when it was seen to when it ended.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "incidents")]
pub struct IncidentRecord {
    /// The incident.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// What was wrong (`app shop`).
    #[memoire(index)]
    pub subject: String,
    /// The application, if any.
    #[memoire(index)]
    pub app: Option<AppId>,
    /// The node it was seen on.
    pub node: String,
    /// The kind of fault (`process`).
    pub fault: String,
    /// What was seen first (`crash_loop`).
    pub symptom: String,
    /// As bad as it got: `warning`, `critical`.
    pub level: String,
    /// What was seen first, in words.
    pub message: String,
    /// How sure the diagnosis was, in percent.
    pub confidence: i64,
    /// What could repair it, a JSON list of actions.
    pub suggested: String,
    /// How it changed, a JSON list.
    pub timeline: String,
    /// What was measured before, in JSON.
    pub metrics: String,
    /// The last lines of the application, a JSON list.
    pub logs: String,
    /// How many times it came back before it was over.
    pub times: i64,
    /// Since when it was wrong.
    pub started_at: DateTime<Utc>,
    /// When it was fine again.
    pub ended_at: Option<DateTime<Utc>>,
    /// How it ended: `repair`, `deployment`, `by_itself`, `gone`.
    pub how: Option<String>,
    /// What ended it, in words.
    pub outcome: Option<String>,
}

/// What a person did, or said, of an incident.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "incident_notes")]
pub struct IncidentNote {
    /// The note.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The incident.
    #[memoire(index)]
    pub incident: i64,
    /// Who.
    pub by: UserId,
    /// `take`: they see to it; `release`: nobody does any more; `note`.
    pub kind: String,
    /// What they said.
    pub text: String,
    /// When.
    pub at: DateTime<Utc>,
}

/// An application left stopped, not started again until a person looks at
/// it.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "quarantines")]
pub struct Quarantine {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// Why.
    pub reason: String,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// A repair HOSTRIX made, or asked to make.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "repairs")]
pub struct RepairRecord {
    /// The repair.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// What was wrong (`app shop`).
    #[memoire(index)]
    pub subject: String,
    /// The application, if any.
    pub app: Option<AppId>,
    /// The kind of fault (`process`).
    pub fault: String,
    /// What was seen (`crash_loop`).
    pub symptom: String,
    /// Since when it was wrong.
    pub since: DateTime<Utc>,
    /// How sure the diagnosis was, in percent.
    pub confidence: i64,
    /// What made HOSTRIX think so, a JSON list.
    pub evidence: String,
    /// What repairs it (`roll_back`).
    pub action: String,
    /// `asked`, `running`, `done`, `failed`, `refused`, `expired` or
    /// `obsolete`.
    #[memoire(index)]
    pub state: String,
    /// When it was decided, or asked.
    pub created_at: DateTime<Utc>,
    /// Who allowed or refused it; `None`: HOSTRIX by itself, or nobody yet.
    pub decided_by: Option<UserId>,
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
    /// What it did, or why it could not.
    pub outcome: Option<String>,
}

/// Something HOSTRIX recommends, what a person answered, and what it gave.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "recommendations")]
pub struct RecommendationRecord {
    /// The recommendation.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// What it is about, the same each time it is found (`size:<environment>`).
    #[memoire(index)]
    pub key: String,
    /// `oversized`, `tight`, `growth`, `placement`, `cost`, `recurring`,
    /// `unused` or `capacity`.
    pub kind: String,
    /// What it is about, for people (`shop, production`).
    pub subject: String,
    /// The application, if any.
    #[memoire(index)]
    pub app: Option<AppId>,
    /// Its environment.
    pub environment: Option<EnvironmentId>,
    /// The organisation, if any.
    #[memoire(index)]
    pub organization: Option<OrganizationId>,
    /// The project, if any.
    pub project: Option<ProjectId>,
    /// Why it is recommended.
    pub cause: String,
    /// What was measured, a JSON list.
    pub evidence: String,
    /// How sure it is, in percent.
    pub confidence: i64,
    /// What is done once it is approved, in JSON.
    pub action: String,
    /// What it holds for: it is not applied once this is something else.
    pub conditions: String,
    /// `safe`, `interrupts`.
    pub risk: String,
    /// What it changes to what is paid a month, in millionths, at most;
    /// `None`: there is no price.
    pub cost: Option<i64>,
    /// The currency.
    pub currency: Option<String>,
    /// How to go back.
    pub rollback: String,
    /// `open`, `applying`, `done`, `failed`, `refused`, `expired` or
    /// `obsolete`.
    #[memoire(index)]
    pub state: String,
    /// When it was found.
    pub created_at: DateTime<Utc>,
    /// When it was last put right.
    pub updated_at: DateTime<Utc>,
    /// Until when it can be approved.
    pub expires_at: DateTime<Utc>,
    /// Who answered.
    pub decided_by: Option<UserId>,
    /// When.
    pub decided_at: Option<DateTime<Utc>>,
    /// What they said of it.
    pub note: Option<String>,
    /// When it was over: in place, refused…
    pub ended_at: Option<DateTime<Utc>>,
    /// How it ended, in words.
    pub outcome: Option<String>,
    /// What it gave, once looked at again: `held`, `not_held`, `unknown`.
    pub result: Option<String>,
    /// The same, in words.
    pub result_note: Option<String>,
    /// When that was looked at.
    pub judged_at: Option<DateTime<Utc>>,
}

/// The node that keeps a volume of an application: its instances go there.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "volume_homes", unique(app, volume))]
pub struct VolumeHome {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// The volume.
    pub volume: String,
    /// The node that keeps it.
    pub node: String,
    /// Since when.
    pub created_at: DateTime<Utc>,
}

/// The preview of a pull request: an environment of its own
/// (`preview-<number>`), deployed at each push to it, deleted once closed
/// or expired.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "previews")]
pub struct Preview {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The number of the pull request.
    pub number: i64,
    /// The branch proposed.
    pub head_branch: String,
    /// The commit deployed last.
    pub head_commit: String,
    /// Where it answers, when the server has a base domain.
    pub url: Option<String>,
    /// When it goes, unless pushed to again.
    #[memoire(index)]
    pub expires_at: DateTime<Utc>,
    /// When it was last pushed to.
    pub updated_at: DateTime<Utc>,
}

/// What an environment changes for its deployments: the branch it follows,
/// whether a push deploys it, its resources and its plain variables (over
/// those of `hostrix.toml`). Missing: as the application says.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "environment_settings")]
pub struct EnvironmentSettings {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The environment.
    #[memoire(unique)]
    pub environment: EnvironmentId,
    /// The branch it follows; none: the branch of the application.
    pub branch: Option<String>,
    /// Whether a push to its branch deploys it.
    pub auto_deploy: bool,
    /// How many instances run.
    pub instances: Option<i64>,
    /// The memory of an instance, in MiB.
    pub memory_mib: Option<i64>,
    /// Thousandths of a CPU for an instance.
    pub cpu_millis: Option<i64>,
    /// Plain variables, a JSON object (`{"LOG_LEVEL": "debug"}`).
    pub env: String,
    /// When they were last changed.
    pub updated_at: DateTime<Utc>,
}

/// The fingerprint of what a build was made from (the tree of its commit
/// and every setting that shapes it): a later build with the same one
/// reuses its artifact.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "build_fingerprints")]
pub struct BuildFingerprint {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The build.
    #[memoire(unique)]
    pub build: BuildId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The fingerprint (SHA-256, hex).
    #[memoire(index)]
    pub fingerprint: String,
    /// When it was recorded.
    pub created_at: DateTime<Utc>,
}

/// What was last proposed for an application (`hostrix-manifest`'s
/// proposal, in JSON): the variables, storage, services and resources its
/// project seems to need. Only the latest is kept.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "proposals")]
pub struct ProposalRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its application.
    #[memoire(unique)]
    pub app: AppId,
    /// The commit it was read from.
    pub commit: String,
    /// The proposal, in JSON.
    pub body: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

/// What people decided about one item of a proposal: accepted, modified (with
/// its new value) or refused. It applies to every later deployment.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "need_decisions", unique(app, key))]
pub struct NeedDecision {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The item (`env.DATABASE_URL`, `resources.memory_mib`).
    pub key: String,
    /// `accepted`, `modified` or `refused`.
    pub choice: String,
    /// The value chosen instead, when modified.
    pub value: Option<String>,
    /// Who decided.
    pub decided_by: Option<UserId>,
    /// When.
    pub decided_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, DatabaseOptions};

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    async fn open() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        crate::migrations::migrate(&db).await.unwrap();
        (dir, db)
    }

    fn app(name: &str) -> App {
        App {
            id: AppId::new(),
            name: name.into(),
            repository: Some(format!("acme/{name}")),
            branch: "main".into(),
            stack: Some(Stack::Rust),
            mode: None,
            auto_deploy: true,
            created_by: None,
            created_at: now(),
            updated_at: now(),
        }
    }

    #[tokio::test]
    async fn rows_keep_typed_ids_enums_and_uniqueness() {
        let (_dir, db) = open().await;
        let db = db.db();
        let shop = app("shop");
        shop.clone().insert(db).await.unwrap();
        let dup = app("shop").insert(db).await.unwrap_err();
        assert_eq!(crate::db_error(dup).kind(), ErrorKind::Conflict);

        let found = App::query()
            .filter(App::NAME.eq("shop"))
            .first(db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.id, shop.id);
        assert_eq!(found.stack, Some(Stack::Rust));

        let env = Environment {
            id: EnvironmentId::new(),
            app: shop.id,
            name: "production".into(),
            current_release: None,
            created_at: now(),
        };
        env.clone().insert(db).await.unwrap();
        let deployment = Deployment {
            id: DeploymentId::new(),
            app: shop.id,
            environment: env.id,
            commit: "a".repeat(40),
            trigger: Trigger::Push,
            status: RunStatus::Queued,
            step: 1,
            build: None,
            release: None,
            error: None,
            started_by: None,
            created_at: now(),
            finished_at: None,
        };
        deployment.clone().insert(db).await.unwrap();
        let of_shop = Deployment::query()
            .filter(Deployment::APP.eq(shop.id))
            .filter(Deployment::STATUS.eq(RunStatus::Queued))
            .all(db)
            .await
            .unwrap();
        assert_eq!(of_shop, [deployment]);

        let user = User {
            id: UserId::new(),
            email: "max@example.com".into(),
            name: "Max".into(),
            role: Role::Owner,
            password_hash: "$argon2id$…".into(),
            totp_secret: None,
            disabled: false,
            created_at: now(),
            updated_at: now(),
        };
        user.clone().insert(db).await.unwrap();
        let owner = User::find(db, user.id).await.unwrap().unwrap();
        assert_eq!(owner.role, Role::Owner);
    }
}

/// One application allowed to reach another on the internal network.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_links", unique(from_app, to_app))]
pub struct AppLink {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application that connects.
    #[memoire(index)]
    pub from_app: AppId,
    /// The application it may reach.
    #[memoire(index)]
    pub to_app: AppId,
    /// Since when.
    pub created_at: DateTime<Utc>,
    /// Who allowed it.
    pub created_by: Option<UserId>,
}

/// What an application used during one hour: what its instances took of
/// the machine, and the requests the proxy counted for it. Sums and
/// highest values, so that what is gathered later of the same hour adds
/// to it.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_usage", unique(app, hour))]
pub struct AppUsage {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// When the hour starts.
    #[memoire(index)]
    pub hour: DateTime<Utc>,
    /// How many times its instances were measured in the hour.
    pub samples: i64,
    /// Its live instances, added at each measure.
    pub instances_sum: i64,
    /// The most at once.
    pub instances_max: i64,
    /// Its CPU, in thousandths of a percent of one CPU, added at each
    /// measure.
    pub cpu_milli_sum: i64,
    /// The highest measured.
    pub cpu_milli_max: i64,
    /// Its memory, in bytes, added at each measure.
    pub memory_sum: i64,
    /// The highest measured.
    pub memory_max: i64,
    /// Its volumes, in bytes, at the last measure.
    pub disk_bytes: i64,
    /// The bytes its containers received.
    pub net_rx_bytes: i64,
    /// The bytes its containers sent.
    pub net_tx_bytes: i64,
    /// The requests the proxy counted for it.
    pub requests: i64,
    /// Those answered 5xx, or not answered.
    pub errors: i64,
    /// Among them, those no instance answered.
    pub unanswered: i64,
    /// How many requests took up to each bound of latency the proxy counts
    /// by, then more: numbers separated by commas; empty without requests.
    pub latency: String,
}

impl AppUsage {
    /// Nothing used by `app` in the hour starting at `hour`.
    pub fn nothing(app: AppId, hour: DateTime<Utc>) -> Self {
        AppUsage {
            id: 0,
            app,
            hour,
            samples: 0,
            instances_sum: 0,
            instances_max: 0,
            cpu_milli_sum: 0,
            cpu_milli_max: 0,
            memory_sum: 0,
            memory_max: 0,
            disk_bytes: 0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            requests: 0,
            errors: 0,
            unanswered: 0,
            latency: String::new(),
        }
    }

    /// The counts of [`AppUsage::latency`].
    pub fn latency_counts(&self) -> Vec<u64> {
        self.latency
            .split(',')
            .filter_map(|n| n.trim().parse().ok())
            .collect()
    }

    /// Adds what `more` gathered (of the same application; later, when the
    /// hours are the same): sums added, highest values kept, the volumes
    /// of `more` when it measured them.
    pub fn add(&mut self, more: &AppUsage) {
        self.samples += more.samples;
        self.instances_sum += more.instances_sum;
        self.instances_max = self.instances_max.max(more.instances_max);
        self.cpu_milli_sum += more.cpu_milli_sum;
        self.cpu_milli_max = self.cpu_milli_max.max(more.cpu_milli_max);
        self.memory_sum += more.memory_sum;
        self.memory_max = self.memory_max.max(more.memory_max);
        if more.samples > 0 {
            self.disk_bytes = more.disk_bytes;
        }
        self.net_rx_bytes += more.net_rx_bytes;
        self.net_tx_bytes += more.net_tx_bytes;
        self.requests += more.requests;
        self.errors += more.errors;
        self.unanswered += more.unanswered;
        let (mine, theirs) = (self.latency_counts(), more.latency_counts());
        let counts: Vec<String> = (0..mine.len().max(theirs.len()))
            .map(|i| {
                (mine.get(i).copied().unwrap_or(0) + theirs.get(i).copied().unwrap_or(0))
                    .to_string()
            })
            .collect();
        self.latency = counts.join(",");
    }
}

/// What the instances of an environment took, one by one, during one hour:
/// the highest of a single instance, which is what its limits are measured
/// against, and the sums that give the average of one.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "instance_peaks", unique(environment, hour))]
pub struct InstancePeak {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// The environment.
    #[memoire(index)]
    pub environment: EnvironmentId,
    /// When the hour starts.
    #[memoire(index)]
    pub hour: DateTime<Utc>,
    /// How many times its instances were measured in the hour.
    pub samples: i64,
    /// The measures of one instance in the hour: one an instance each
    /// time.
    pub instance_samples: i64,
    /// The most instances at once.
    pub instances_max: i64,
    /// The CPU of an instance, in thousandths of a CPU, added over
    /// [`InstancePeak::instance_samples`].
    pub cpu_milli_sum: i64,
    /// The highest of one instance.
    pub cpu_milli_peak: i64,
    /// The memory of an instance, in bytes, added the same way.
    pub memory_sum: i64,
    /// The highest of one instance.
    pub memory_peak: i64,
}

impl InstancePeak {
    /// Nothing measured of `environment` (of `app`) in the hour starting
    /// at `hour`.
    pub fn nothing(app: AppId, environment: EnvironmentId, hour: DateTime<Utc>) -> Self {
        InstancePeak {
            id: 0,
            app,
            environment,
            hour,
            samples: 0,
            instance_samples: 0,
            instances_max: 0,
            cpu_milli_sum: 0,
            cpu_milli_peak: 0,
            memory_sum: 0,
            memory_peak: 0,
        }
    }

    /// Adds what `more` measured: sums added, highest values kept.
    pub fn add(&mut self, more: &InstancePeak) {
        self.samples += more.samples;
        self.instance_samples += more.instance_samples;
        self.instances_max = self.instances_max.max(more.instances_max);
        self.cpu_milli_sum += more.cpu_milli_sum;
        self.cpu_milli_peak = self.cpu_milli_peak.max(more.cpu_milli_peak);
        self.memory_sum += more.memory_sum;
        self.memory_peak = self.memory_peak.max(more.memory_peak);
    }
}

/// How the volumes of an application are backed up by themselves, besides
/// the backups of the whole server.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "backup_policies")]
pub struct BackupPolicy {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// Whether it is followed.
    pub enabled: bool,
    /// Hours between two backups.
    pub every_hours: i64,
    /// Short retention: the newest kept, whatever their age.
    pub keep_last: i64,
    /// Long retention: the last one of each of this many days.
    pub keep_daily: i64,
    /// The last one of each of this many weeks.
    pub keep_weekly: i64,
    /// The last one of each of this many months.
    pub keep_monthly: i64,
    /// The names of the destinations, separated by commas; empty: all.
    pub destinations: String,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
}

/// A backup of the volumes of an application, or the last attempt that
/// failed.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_backups")]
pub struct AppBackup {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// Its name on the destinations; empty when it was not made.
    #[memoire(index)]
    pub name: String,
    /// When it was taken.
    pub taken_at: DateTime<Utc>,
    /// How long it took, in seconds.
    pub took_secs: i64,
    /// Its bytes, encrypted.
    pub bytes: i64,
    /// The names of the destinations that hold it, separated by commas.
    pub kept_on: String,
    /// The destinations it did not reach and why, or why it was not made.
    pub error: Option<String>,
}

/// Volumes brought back from a backup.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "volume_restores")]
pub struct VolumeRestore {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// The backup they come from.
    pub backup: String,
    /// The volumes, separated by commas; those asked for when it failed
    /// (empty: all).
    pub volumes: String,
    /// The backup made just before, of what they replaced.
    pub before: Option<String>,
    /// When it began.
    pub started_at: DateTime<Utc>,
    /// How long it took, in seconds, the application started again.
    pub took_secs: i64,
    /// Why it failed.
    pub error: Option<String>,
}

/// A backup restored aside, to know whether it can be.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "backup_checks")]
pub struct BackupCheck {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application; `None`: a backup of the whole server.
    #[memoire(index)]
    pub app: Option<AppId>,
    /// The backup.
    pub backup: String,
    /// The destination it was fetched from.
    #[memoire(index)]
    pub destination: String,
    /// When.
    pub checked_at: DateTime<Utc>,
    /// How long it took, in seconds: fetched, opened, unpacked.
    pub took_secs: i64,
    /// The volumes in it.
    pub volumes: i64,
    /// The files in them.
    pub files: i64,
    /// `passed`, `failed`, or `skipped` (nothing is known).
    pub outcome: String,
    /// Why it did not pass.
    pub error: Option<String>,
    /// Whether the destination still holds it, when last listed.
    pub held: bool,
}

/// A backup that was made, remembered once it is no longer kept: how much
/// could have been lost at any moment is measured from these.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "recovery_points")]
pub struct RecoveryPoint {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application; `None`: the whole server.
    #[memoire(index)]
    pub app: Option<AppId>,
    /// The backup.
    #[memoire(unique)]
    pub backup: String,
    /// When it was taken.
    #[memoire(index)]
    pub taken_at: DateTime<Utc>,
    /// How long it took, in seconds; 0 when it is not known.
    pub took_secs: i64,
}

/// What may be lost of an application, and how long it may take to be
/// back. What is `None` is as the server says; 0 is no objective.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "recovery_objectives")]
pub struct RecoveryObjective {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(unique)]
    pub app: AppId,
    /// The hours of data that may be lost.
    pub rpo_hours: Option<i64>,
    /// The minutes a restore may take.
    pub rto_minutes: Option<i64>,
    /// When it was said.
    pub updated_at: DateTime<Utc>,
}

/// The names in a list separated by commas, as kept in a column.
pub fn names_in(list: &str) -> Vec<String> {
    list.split(',')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A resource of the cloud (`hostrix_contracts::cloud`): one table for every
/// kind made since the regions. The applications, their deployments and the
/// organisations keep their own tables.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "resources")]
pub struct ResourceRecord {
    /// Its identifier, with its prefix.
    #[memoire(primary_key)]
    pub id: String,
    /// What it is.
    #[memoire(index)]
    pub kind: String,
    /// Its name.
    pub name: String,
    /// Its owner; none: the installation.
    #[memoire(index)]
    pub organization: Option<OrganizationId>,
    /// What it is inside of.
    #[memoire(index)]
    pub parent: Option<String>,
    /// Its kind, its owner, what it is inside of and its name: once each.
    #[memoire(unique)]
    pub place: String,
    /// Where it is in its life.
    pub state: String,
    /// One more at each change.
    pub version: i64,
    /// What it takes, in JSON.
    pub capacity: String,
    /// What is particular to its kind, in JSON.
    pub spec: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
    /// By whom.
    pub updated_by: Option<UserId>,
}

/// An operation on a resource, done: the same key again is answered the
/// same, and does nothing.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "resource_operations")]
pub struct OperationRecord {
    /// Its key.
    #[memoire(primary_key)]
    pub key: String,
    /// What it did, in JSON: what is compared when the key comes again.
    pub fingerprint: String,
    /// What was answered, in JSON.
    pub answer: String,
    /// When.
    #[memoire(index)]
    pub at: DateTime<Utc>,
}

/// What a node is made of, as it said when it last connected.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "node_machines")]
pub struct NodeMachine {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The node.
    #[memoire(unique)]
    pub node: String,
    /// Its processor, its memory, its disk, its system, in JSON.
    pub machine: String,
    /// When it said so.
    pub said_at: DateTime<Utc>,
}

/// The cluster of a region: a server of HOSTRIX of its own, which this one
/// follows and gives orders to.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "clusters")]
pub struct ClusterRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its name, that of its certificate.
    #[memoire(unique)]
    pub name: String,
    /// The name of its region.
    pub region: String,
    /// Its resource (`clu_…`).
    pub resource: String,
    /// `registered` (never seen), `online` or `lost`.
    pub state: String,
    /// The version of its software.
    pub software: Option<String>,
    /// The version of the protocol it speaks with this server.
    pub protocol: Option<i64>,
    /// Whether it takes orders, as it said last.
    pub orders: bool,
    /// What its server has free, in JSON.
    pub capacity: String,
    /// What it runs, in JSON.
    pub report: String,
    /// When it said so.
    pub reported_at: Option<DateTime<Utc>>,
    /// Its events are known up to this number.
    pub events_upto: i64,
    /// When it was registered.
    pub registered_at: DateTime<Utc>,
    /// Who registered it.
    pub registered_by: Option<UserId>,
    /// When it was last heard from.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// Something that happened in the cluster of a region.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "cluster_events")]
pub struct ClusterEvent {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The cluster.
    #[memoire(index)]
    pub cluster: String,
    /// Its number there.
    pub seq: i64,
    /// When it happened there.
    pub at: DateTime<Utc>,
    /// Its kind (`deployment_failed`).
    pub kind: String,
    /// All of it, in JSON.
    pub event: String,
}

/// Something asked of the cluster of a region, done there once.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "cluster_orders")]
pub struct ClusterOrder {
    /// Its identifier.
    #[memoire(primary_key)]
    pub id: String,
    /// The cluster.
    #[memoire(index)]
    pub cluster: String,
    /// The key it was asked with: once each.
    #[memoire(unique)]
    pub key: String,
    /// What to do, in JSON.
    pub work: String,
    /// The commit that served there when it was decided.
    pub expect: Option<String>,
    /// `waiting`, `done`, `conflict`, `expired`, `failed` or `cancelled`.
    pub state: String,
    /// What the cluster said of it.
    pub said: Option<String>,
    /// Who asked.
    pub asked_by: Option<UserId>,
    /// When.
    pub asked_at: DateTime<Utc>,
    /// Not done past this.
    pub until: DateTime<Utc>,
    /// When it was last given to the cluster.
    pub sent_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
}

/// A key that encrypts data kept outside the database (the objects of a
/// bucket), wrapped by the master key of the secrets.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "data_keys")]
pub struct DataKey {
    /// What it encrypts.
    #[memoire(primary_key)]
    pub name: String,
    /// The master key that wraps it.
    pub key_id: String,
    /// The key, wrapped.
    pub wrapped_key: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
}

/// An object of a bucket: one version of what is at a key.
#[derive(Model, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[memoire(table = "stored_objects", unique(bucket, key, version))]
pub struct StoredObject {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The bucket, by its identifier.
    #[memoire(index)]
    pub bucket: String,
    /// Its key.
    pub key: String,
    /// Its version; `null`: written while the bucket kept none.
    pub version: String,
    /// Whether it is the one there now.
    pub latest: bool,
    /// Whether it says that the object was deleted, and holds nothing.
    pub deleted: bool,
    /// Its bytes.
    pub size: i64,
    /// What S3 calls its ETag.
    pub etag: String,
    /// Its type.
    pub content_type: Option<String>,
    /// The other headers it is given back with, in JSON.
    pub headers: String,
    /// The files that hold it, with their size, in JSON.
    pub parts: String,
    /// When it was written.
    #[memoire(index)]
    pub written_at: DateTime<Utc>,
    /// When another version took its place.
    #[memoire(index)]
    pub replaced_at: Option<DateTime<Utc>>,
    /// When its files were last read.
    #[memoire(index)]
    pub checked_at: Option<DateTime<Utc>>,
    /// Why its files are not right.
    pub broken: Option<String>,
}

/// An execution: a call HOSTRIX makes to an application, or a workflow, the
/// parent of its steps.
#[derive(Model, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[memoire(table = "executions", unique(app, dedup))]
pub struct Execution {
    /// The execution.
    #[memoire(primary_key)]
    pub id: ExecutionId,
    /// The application called.
    #[memoire(index)]
    pub app: AppId,
    /// What started it.
    pub source: Source,
    /// The queue, the event, the schedule or the workflow; of one asked for,
    /// its path.
    pub name: String,
    /// The workflow it is a step of.
    #[memoire(index)]
    pub parent: Option<ExecutionId>,
    /// Which step.
    pub step: Option<String>,
    /// The path called; of a workflow, nothing.
    pub path: String,
    /// The type of `payload`.
    pub content_type: String,
    /// What is sent.
    pub payload: String,
    /// Of a workflow, what it was made of when it started, in JSON.
    pub definition: Option<String>,
    /// Where it is.
    #[memoire(index)]
    pub state: ExecutionState,
    /// How many times it was tried.
    pub attempts: i32,
    /// How many times it may be, in all.
    pub max_attempts: i32,
    /// The time each attempt has.
    pub timeout_secs: i32,
    /// The wait before the second attempt.
    pub backoff_secs: i32,
    /// What is made a few at a time: the queue of its application.
    #[memoire(index)]
    pub lane: String,
    /// How many at a time.
    pub lane_width: i32,
    /// Never made twice with the same one, for an application.
    pub dedup: Option<String>,
    /// When its next attempt is.
    #[memoire(index)]
    pub due_at: DateTime<Utc>,
    /// The status of the last answer.
    pub status: Option<i32>,
    /// The last answer, or what the steps answered.
    pub answer: Option<String>,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// When it was asked.
    #[memoire(index)]
    pub created_at: DateTime<Utc>,
    /// When it last started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended.
    #[memoire(index)]
    pub finished_at: Option<DateTime<Utc>>,
}

/// A key programs reach the objects of an organisation with. Its secret is
/// not kept: it is made again from its identifier.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "object_keys")]
pub struct ObjectKey {
    /// Its identifier, as S3 clients want it.
    #[memoire(primary_key)]
    pub id: String,
    /// The organisation.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// What it is for.
    pub name: String,
    /// The one bucket it reaches; none: all those of the organisation.
    pub bucket: Option<String>,
    /// Whether it may write and delete.
    pub write: bool,
    /// Who made it.
    pub created_by: Option<UserId>,
    /// When.
    pub created_at: DateTime<Utc>,
}

/// Something installed from the catalogue: an application, deployed from an
/// edition rather than from a repository.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "installations")]
pub struct Installation {
    /// The installation.
    #[memoire(primary_key)]
    pub id: InstallationId,
    /// The organisation it is in.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// Its application.
    #[memoire(unique)]
    pub app: AppId,
    /// The name of that application.
    pub name: String,
    /// The service it is; none: a project to replace by a repository.
    #[memoire(index)]
    pub service: Option<String>,
    /// Its name, for people.
    pub title: String,
    /// The infrastructure it was installed with, and the name given to it.
    pub infrastructure: Option<String>,
    /// Who signed it; none: it comes with HOSTRIX.
    pub publisher: Option<String>,
    /// The edition it runs, or is to.
    pub digest: String,
    /// Its version.
    pub version: String,
    /// The edition it goes to, while its data is copied.
    pub next: Option<String>,
    /// Its databases, in JSON
    /// ([`InstalledDatabase`](hostrix_contracts::installation::InstalledDatabase)).
    pub databases: String,
    /// What it was before its last update, in JSON
    /// ([`BeforeUpdate`](hostrix_contracts::installation::BeforeUpdate)).
    pub before: Option<String>,
    /// Where it is.
    #[memoire(index)]
    pub state: InstallationState,
    /// Since when.
    pub since: DateTime<Utc>,
    /// Whether its data stays once it is gone.
    pub keeps_data: bool,
    /// Why what was asked last was not done.
    pub error: Option<String>,
    /// Who asked for it.
    pub created_by: Option<UserId>,
    /// When.
    pub created_at: DateTime<Utc>,
}

/// The files an application is deployed from when it has no repository, kept
/// as long as it is: its releases are built again from them.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_editions", unique(app, digest))]
pub struct AppEdition {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// The SHA-256 of the files.
    pub digest: String,
    /// What stands for a commit: the first 40 digits of it.
    #[memoire(index)]
    pub commit: String,
    /// The files, in JSON.
    pub content: String,
    /// When they were first used.
    pub created_at: DateTime<Utc>,
}

/// A page that says to everybody how some applications of an organisation go.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "status_pages")]
pub struct StatusPage {
    /// Its name, in its address.
    #[memoire(primary_key)]
    pub name: String,
    /// The organisation.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// What it is called.
    pub title: String,
    /// The applications shown and how each is called there, as JSON.
    pub apps: String,
    /// What is said to everybody now.
    pub notice: Option<String>,
    /// Since when it is.
    pub noticed_at: Option<DateTime<Utc>>,
    /// When it changed.
    pub updated_at: DateTime<Utc>,
}

/// The image an application is, when it is deployed from one that is already
/// built instead of a repository.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_images")]
pub struct AppImage {
    /// The application.
    #[memoire(primary_key)]
    pub app: AppId,
    /// The image (`ghost:5`): what it is now is looked for at each deployment.
    pub image: String,
    /// The port it listens on; without one, that it says.
    pub port: Option<i64>,
    /// The folders kept across its deployments beside those it says, as JSON.
    pub folders: String,
    /// Whether it is read with the account of its registry: chosen by who
    /// manages the installation.
    pub given: bool,
    /// When it was chosen.
    pub updated_at: DateTime<Utc>,
}

/// The files an application is deployed from, when they were sent instead of
/// being in a repository.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "app_files")]
pub struct AppFiles {
    /// The application.
    #[memoire(primary_key)]
    pub app: AppId,
    /// The digest of the files sent last.
    pub sha256: String,
    /// What stands for the commit they are.
    pub commit: String,
    /// The name of what was sent (`shop.zip`).
    pub name: String,
    /// How many files there are.
    pub files: i64,
    /// What they weigh.
    pub bytes: i64,
    /// Who sent them.
    pub sent_by: Option<UserId>,
    /// When they were sent.
    pub updated_at: DateTime<Utc>,
}

/// What an API token may not go beyond. Without one, it does what its user
/// may.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "token_limits")]
pub struct TokenLimit {
    /// The token.
    #[memoire(primary_key)]
    pub token: ApiTokenId,
    /// The role it does not go beyond.
    pub role: Option<Role>,
    /// The kind of the one thing it works on (see [`scope`]).
    pub scope: Option<String>,
    /// The identifier of that thing. Once it is gone, the token does
    /// nothing.
    pub target: Option<String>,
    /// The application it is, or belongs to.
    pub app: Option<AppId>,
}

/// What a user that is a program is: it has no password, and signs in
/// nowhere.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "service_accounts")]
pub struct ServiceAccount {
    /// The user it acts as.
    #[memoire(primary_key)]
    pub user: UserId,
    /// Its name (`ci`).
    #[memoire(unique)]
    pub name: String,
    /// What it is for.
    pub description: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
}

/// Whom a service account trusts to act as it, without a key: whoever holds
/// a token `issuer` signed for `audience`, about a `subject`.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "service_trusts")]
pub struct ServiceTrust {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The service account.
    #[memoire(index)]
    pub user: UserId,
    /// Who signs (`https://token.actions.githubusercontent.com`).
    pub issuer: String,
    /// About whom; `*` stands for anything.
    pub subject: String,
    /// For whom the token was made.
    pub audience: String,
    /// When it was given.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
}

/// A rule of access: what more is asked than a role (`hostrix-auth` reads
/// it).
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "access_rules")]
pub struct AccessRuleRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its name.
    #[memoire(unique)]
    pub name: String,
    /// Whether it counts.
    pub enabled: bool,
    /// What it says, in JSON.
    pub content: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
    /// When it was last changed.
    pub updated_at: DateTime<Utc>,
}

/// The libraries of one or several builds: those of the same lock files
/// share it. `hostrix-security` reads and writes what it says.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "part_lists")]
pub struct PartList {
    /// The SHA-256 of `content`.
    #[memoire(primary_key)]
    pub digest: String,
    /// The libraries, in JSON.
    pub content: String,
    /// When their vulnerabilities were last asked for.
    pub looked_at: Option<DateTime<Utc>>,
    /// Those known then, in JSON.
    pub found: Option<String>,
}

/// The list of the libraries of a build.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "build_parts")]
pub struct BuildParts {
    /// The build.
    #[memoire(primary_key)]
    pub build: BuildId,
    /// Its application.
    #[memoire(index)]
    pub app: AppId,
    /// The list ([`PartList`]).
    #[memoire(index)]
    pub parts: String,
}

/// The vulnerabilities of an application that were told, so that each is told
/// once.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "vulnerabilities_told")]
pub struct VulnerabilitiesTold {
    /// The application.
    #[memoire(primary_key)]
    pub app: AppId,
    /// Which ones, in JSON.
    pub told: String,
}

/// A vulnerability an application lives with, and why.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "vulnerability_waivers", unique(app, advisory))]
pub struct VulnerabilityWaiver {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The application.
    #[memoire(index)]
    pub app: AppId,
    /// The vulnerability (`GHSA-…`, `CVE-…`).
    pub advisory: String,
    /// Why it is accepted.
    pub reason: String,
    /// Until when.
    pub until: DateTime<Utc>,
    /// When it was accepted.
    pub created_at: DateTime<Utc>,
    /// By whom.
    pub created_by: Option<UserId>,
}

/// How far the audit log of a region was collected.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "collected_audits")]
pub struct CollectedAudit {
    /// The server of the region.
    #[memoire(primary_key)]
    pub cluster: String,
    /// Which log of it: another one starts when it no longer goes on from
    /// what was collected.
    pub series: i64,
    /// The last entry collected.
    pub seq: i64,
    /// Its hash.
    pub hash: String,
    /// When.
    pub at: DateTime<Utc>,
}

/// An entry of the audit log of a region.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "collected_entries", unique(cluster, series, seq))]
pub struct CollectedEntry {
    /// Its number here.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The server of the region.
    #[memoire(index)]
    pub cluster: String,
    /// Which log of it.
    pub series: i64,
    /// Its number there.
    pub seq: i64,
    /// What was done.
    pub action: String,
    /// The entry, in JSON.
    pub entry: String,
}

/// How far something has gone through the audit log.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "audit_cursors")]
pub struct AuditCursor {
    /// What goes through it.
    #[memoire(primary_key)]
    pub name: String,
    /// The last entry it has.
    pub seq: i64,
    /// Its hash.
    pub hash: String,
    /// When it last moved.
    pub at: Option<DateTime<Utc>>,
}

/// How a rule of `[compliance]` stood when it was last looked at.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "compliance_states")]
pub struct ComplianceRecord {
    /// The rule.
    #[memoire(primary_key)]
    pub rule: String,
    /// `ok`, `unknown` or `failing`.
    pub state: String,
    /// Since when.
    pub since: DateTime<Utc>,
}

/// Something unusual that was read in the audit log.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "anomalies")]
pub struct AnomalyRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// What it is (`new_place`, `guessed`…).
    pub kind: String,
    /// What it is about: the same is not kept twice in a day.
    #[memoire(index)]
    pub about: String,
    /// `info`, `warning` or `critical`.
    pub level: String,
    /// What was seen, and what is usual.
    pub message: String,
    /// Who did it, when known.
    #[memoire(index)]
    pub user: Option<UserId>,
    /// From where.
    pub ip: Option<String>,
    /// The entries of the audit log it was read from, a JSON list.
    pub entries: String,
    /// When it happened.
    pub at: DateTime<Utc>,
    /// `open`, `expected` once someone said so, or `incident`.
    #[memoire(index)]
    pub state: String,
    /// The security incident it is part of.
    #[memoire(index)]
    pub incident: Option<i64>,
    /// Who said so.
    pub decided_by: Option<UserId>,
    /// When.
    pub decided_at: Option<DateTime<Utc>>,
}

/// Something that threatens an account or the installation, until someone
/// says what it was.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "security_incidents")]
pub struct SecurityIncident {
    /// The incident.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// What was seen first.
    pub title: String,
    /// The account it is about.
    #[memoire(index)]
    pub user: Option<UserId>,
    /// `open` or `closed`.
    #[memoire(index)]
    pub state: String,
    /// How sure one is that it is an attack, in percent; `None`: someone
    /// opened it.
    pub confidence: Option<i64>,
    /// How it went, a JSON list.
    pub timeline: String,
    /// When it was opened.
    pub opened_at: DateTime<Utc>,
    /// By whom; `None`: HOSTRIX.
    pub opened_by: Option<UserId>,
    /// When it was over.
    pub closed_at: Option<DateTime<Utc>>,
    /// Who said so.
    pub closed_by: Option<UserId>,
    /// What it was.
    pub cause: Option<String>,
}

/// What could contain a security incident: proposed, and answered by someone.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "security_containments")]
pub struct ContainmentRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The incident.
    #[memoire(index)]
    pub incident: i64,
    /// `close_sessions`, `revoke_tokens` or `lock_account`.
    pub measure: String,
    /// The account.
    pub user: UserId,
    /// What it is proposed for.
    pub why: String,
    /// `asked`, `done`, `refused`, `expired`, `obsolete` or `undone`.
    pub state: String,
    /// When it was proposed.
    pub asked_at: DateTime<Utc>,
    /// Until when an answer counts.
    pub expires_at: DateTime<Utc>,
    /// Who answered.
    pub decided_by: Option<UserId>,
    /// When.
    pub decided_at: Option<DateTime<Utc>>,
    /// What it did.
    pub outcome: Option<String>,
}

/// What one thing took in one day (UTC). It stays once the thing is gone:
/// this is what is billed.
#[derive(Model, Debug, Clone, PartialEq)]
#[memoire(table = "usage_days")]
pub struct UsageDay {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Which one, by its identifier.
    #[memoire(index)]
    pub resource: String,
    /// What it is: `application`, `machine`, `database`, `volume`, `bucket`.
    pub kind: String,
    /// Its name that day.
    pub name: String,
    /// Whose it was; `None`: the installation.
    #[memoire(index)]
    pub organization: Option<OrganizationId>,
    /// In which project.
    pub project: Option<ProjectId>,
    /// When the day starts.
    #[memoire(index)]
    pub day: DateTime<Utc>,
    /// Until when it was counted.
    pub until: DateTime<Utc>,
    /// The seconds it was seen for.
    pub counted_secs: i64,
    /// Thousandths of a core, times seconds.
    pub cpu_milli_secs: i64,
    /// MiB of memory, times seconds.
    pub memory_mib_secs: i64,
    /// MiB of disk, times seconds.
    pub disk_mib_secs: i64,
    /// The bytes received.
    pub rx_bytes: i64,
    /// The bytes sent.
    pub tx_bytes: i64,
    /// The requests answered.
    pub requests: i64,
}

impl UsageDay {
    /// Nothing yet of `resource` on `day`, counted until `until`.
    pub fn nothing(
        resource: &str,
        kind: &str,
        name: &str,
        day: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Self {
        Self {
            id: 0,
            resource: resource.to_owned(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            organization: None,
            project: None,
            day,
            until,
            counted_secs: 0,
            cpu_milli_secs: 0,
            memory_mib_secs: 0,
            disk_mib_secs: 0,
            rx_bytes: 0,
            tx_bytes: 0,
            requests: 0,
        }
    }

    /// Adds what was counted since, and takes its name.
    pub fn add(&mut self, more: &UsageDay) {
        self.name.clone_from(&more.name);
        // What went through says nothing of the time.
        if more.counted_secs > 0 {
            self.until = more.until;
        }
        self.counted_secs = self.counted_secs.saturating_add(more.counted_secs);
        self.cpu_milli_secs = self.cpu_milli_secs.saturating_add(more.cpu_milli_secs);
        self.memory_mib_secs = self.memory_mib_secs.saturating_add(more.memory_mib_secs);
        self.disk_mib_secs = self.disk_mib_secs.saturating_add(more.disk_mib_secs);
        self.rx_bytes = self.rx_bytes.saturating_add(more.rx_bytes);
        self.tx_bytes = self.tx_bytes.saturating_add(more.tx_bytes);
        self.requests = self.requests.saturating_add(more.requests);
    }
}

/// In what is billed, and who bills: one for the whole installation.
#[derive(Model, Debug, Clone, PartialEq, Eq, Serialize)]
#[memoire(table = "billing_settings")]
pub struct BillingSettings {
    /// Always 1.
    #[memoire(primary_key)]
    #[serde(skip)]
    pub id: i64,
    /// The currency (`EUR`).
    pub currency: String,
    /// Who bills, as it is on the invoices.
    pub seller: String,
    /// Its address, on several lines.
    pub address: String,
    /// Its number for the taxes.
    pub tax_number: String,
    /// What is added for the taxes, in hundredths of a percent (2000: 20 %).
    pub tax_bps: i64,
    /// What is written at the end of the invoices.
    pub terms: String,
    /// Whether a month is closed by itself, a day after its end.
    pub automatic: bool,
    /// Since when they are so.
    pub updated_at: DateTime<Utc>,
}

/// What things cost, from a day on: never changed once it applies.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "tariffs")]
pub struct TariffRecord {
    /// Which one.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// The first day (UTC) it applies.
    #[memoire(index)]
    pub since: DateTime<Utc>,
    /// The prices, as JSON.
    pub prices: String,
    /// Who set it.
    pub set_by: Option<UserId>,
    /// When.
    pub created_at: DateTime<Utc>,
}

/// What an organisation may subscribe to.
#[derive(Model, Debug, Clone, PartialEq, Eq, Serialize)]
#[memoire(table = "billing_plans")]
pub struct PlanRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    #[serde(skip)]
    pub id: i64,
    /// Its name.
    #[memoire(unique)]
    pub name: String,
    /// What it is, for people.
    pub description: String,
    /// What it costs a month, in millionths of the currency.
    pub monthly: i64,
    /// The consumption it comes with, in millionths of the currency.
    pub included: i64,
}

/// What an organisation subscribed to: the plan as it was then.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "billing_subscriptions")]
pub struct SubscriptionRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Whose.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// The name of the plan.
    pub plan: String,
    /// What it costs a month, in millionths of the currency.
    pub monthly: i64,
    /// The consumption it comes with, in millionths of the currency.
    pub included: i64,
    /// The first month (its start, UTC).
    pub since: DateTime<Utc>,
    /// The first month without it; `None`: it goes on.
    pub until: Option<DateTime<Utc>>,
}

/// What an organisation does not have to pay.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "billing_credits")]
pub struct CreditRecord {
    /// Which one.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Whose.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// How much was given, in millionths of the currency.
    pub amount: i64,
    /// What is left of it.
    pub left: i64,
    /// Why.
    pub reason: String,
    /// The first day it is worth nothing; `None`: never.
    pub expires: Option<DateTime<Utc>>,
    /// Who gave it.
    pub given_by: Option<UserId>,
    /// When.
    pub created_at: DateTime<Utc>,
}

/// What is taken off what an organisation pays.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "billing_discounts")]
pub struct DiscountRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Whose.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// How much, of a hundred.
    pub percent: i64,
    /// Why.
    pub reason: String,
    /// The first month.
    pub since: DateTime<Utc>,
    /// The first month without it; `None`: it goes on.
    pub until: Option<DateTime<Utc>>,
}

/// A month that is closed: never changed.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "invoices")]
pub struct InvoiceRecord {
    /// The record.
    #[memoire(primary_key, auto_increment)]
    pub id: i64,
    /// Its number: one after the other in a year.
    #[memoire(unique)]
    pub number: String,
    /// The year it was made in.
    #[memoire(index)]
    pub year: i64,
    /// Its rank in it.
    pub rank: i64,
    /// Whose.
    #[memoire(index)]
    pub organization: OrganizationId,
    /// Its month (its start, UTC).
    #[memoire(index)]
    pub month: DateTime<Utc>,
    /// The bill, as JSON.
    pub bill: String,
    /// When it was made.
    pub issued_at: DateTime<Utc>,
}

/// What an organisation means to spend a month at most: told, not enforced.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "budgets")]
pub struct BudgetRecord {
    /// Whose.
    #[memoire(primary_key)]
    pub organization: OrganizationId,
    /// How much, in millionths of the currency.
    pub amount: i64,
    /// The month something was last told of.
    pub month: Option<DateTime<Utc>>,
    /// How far it was told to be, of a hundred.
    pub told: i64,
    /// Whether it was told that it would be passed.
    pub foretold: bool,
}

/// An organisation that is deleted, and that may still have a month to pay.
#[derive(Model, Debug, Clone, PartialEq, Eq)]
#[memoire(table = "gone_organizations")]
pub struct GoneOrganization {
    /// Which one.
    #[memoire(primary_key)]
    pub id: OrganizationId,
    /// Its last name.
    pub name: String,
    /// Since when it was there.
    pub created_at: DateTime<Utc>,
    /// When it was deleted.
    pub gone_at: DateTime<Utc>,
}
