//! # HOSTRIX configuration
//!
//! The settings of `hostrixd`, read from `hostrix.toml` and then from the
//! environment: `HOSTRIX_SECTION__KEY` overrides `key` in `[section]`
//! (`HOSTRIX_API__LISTEN=0.0.0.0:9000`). Every setting has a default, so an
//! empty file is a valid configuration; [`HostrixConfig::validate`] lists every
//! problem at once, in sentences.
//!
//! ```
//! use hostrix_config::HostrixConfig;
//!
//! let config = HostrixConfig::from_toml_str("[api]\nlisten = \"127.0.0.1:9000\"").unwrap();
//! assert_eq!(config.api.listen.port(), 9000);
//! assert_eq!(config.proxy.https_port, 443);
//! ```

mod added;
mod chosen;
mod provider;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use hostrix_contracts::prelude::*;
use hostrix_core::names::{is_dns_name, is_slug};
use hostrix_core::secret::MIN_MASKED;
use serde::{Deserialize, Serialize};

pub use added::{ADDED_CHANNELS, AddedChannel};
pub use chosen::{
    CHOSEN, CHOSEN_BACKUPS, Chosen, ChosenBackups, ChosenDatabases, ChosenService, fixed, variable,
};
pub use provider::CHOSEN_PROVIDER;

/// The prefix of the environment variables read.
pub const ENV_PREFIX: &str = "HOSTRIX_";

/// The variables of `hostrixd` that are not settings: the file to read
/// (`HOSTRIX_CONFIG`), the password given to `--create-owner`, the
/// passphrase given to `--move-out` and `--move-in`.
pub const NOT_SETTINGS: [&str; 6] = [
    "HOSTRIX_CONFIG",
    "HOSTRIX_OWNER_PASSWORD",
    "HOSTRIX_MOVE_PASSPHRASE",
    // Those of the command line `hostrix`, which may share a shell with it.
    "HOSTRIX_API_URL",
    "HOSTRIX_API_TOKEN",
    "HOSTRIX_PASSWORD",
];

/// The settings among `vars`: `HOSTRIX_*`, but [`NOT_SETTINGS`].
pub fn settings_vars(vars: impl IntoIterator<Item = (String, String)>) -> BTreeMap<String, String> {
    vars.into_iter()
        .filter(|(k, _)| k.starts_with(ENV_PREFIX) && !NOT_SETTINGS.contains(&k.as_str()))
        .collect()
}

/// Every setting of HOSTRIX.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostrixConfig {
    /// Where HOSTRIX keeps its data.
    pub paths: Paths,
    /// The API and the dashboard.
    pub api: Api,
    /// The reverse proxy in front of the applications.
    pub proxy: ProxySettings,
    /// The builds.
    pub builds: Builds,
    /// The deployments.
    pub deployments: Deployments,
    /// The runtimes HOSTRIX installs for the applications.
    pub runtimes: RuntimesSettings,
    /// The domains of the applications.
    pub domains: DomainSettings,
    /// The internal network of the applications.
    pub network: NetworkSettings,
    /// The firewall of the server (applied by `hostrix-agent`).
    pub firewall: FirewallSettings,
    /// The updates of HOSTRIX itself (by `hostrix-agent`).
    pub updates: UpdatesSettings,
    /// The persistent volumes of the applications.
    pub storage: StorageSettings,
    /// What is kept of what the applications use.
    pub metrics: MetricsSettings,
    /// How the requests are followed through the proxy.
    pub tracing: TracingSettings,
    /// The backups of the whole server (database and volumes).
    pub backups: BackupsSettings,
    /// Who is told what happens, and how.
    pub alerts: AlertsSettings,
    /// The external plugins: who may sign them, and what each is given.
    pub plugins: PluginsSettings,
    /// The cache of fetched repositories.
    pub repositories: RepositoryCacheSettings,
    /// The nodes of the cluster.
    pub cluster: ClusterSettings,
    /// The global Control Plane, when this server is in one of its regions.
    pub region: RegionSettings,
    /// The other servers this Control Plane goes on with, when it is lost.
    pub quorum: QuorumSettings,
    /// The virtual machines this server makes.
    pub compute: ComputeSettings,
    /// The databases of the applications, when this server runs some.
    pub databases: DatabasesSettings,
    /// The buckets, for the programs that speak S3.
    pub objects: ObjectsSettings,
    /// The copies of the disks and of the buckets, away from this server.
    pub copies: CopiesSettings,
    /// Automatic scaling, as each environment's policy says, within these
    /// limits for the whole server.
    pub autoscaling: AutoscalingSettings,
    /// What HOSTRIX repairs by itself, asks a person, or only alerts for.
    pub healing: HealingSettings,
    /// How long the keys of the server serve.
    pub keys: KeysSettings,
    /// What is looked up about what runs.
    pub security: SecuritySettings,
    /// Where the audit log goes besides this server.
    pub audit: AuditSettings,
    /// What the installation asks of itself.
    pub compliance: ComplianceSettings,
    /// The journal.
    pub log: Log,
    /// The database.
    pub database: DatabaseSettings,
    /// The GitHub App.
    pub github: GitHub,
    /// The provider people may sign in with, beside their password.
    pub oidc: OidcSettings,
}

/// The database (nuage, embedded and encrypted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseSettings {
    /// The key (64 hex digits) or passphrase (16 characters or more). Without it,
    /// a key is made at the first start in `paths.data_dir/secrets/database.key`.
    pub encryption_key: Option<Secret<String>>,
    /// Mebibytes of pages kept in memory.
    pub cache_mb: u32,
    /// Back the database up in `paths.data_dir/backups/database` (or `backup_dir`).
    pub backup: bool,
    /// Where the backup goes instead (another disk, a mounted volume).
    pub backup_dir: Option<PathBuf>,
    /// Minutes between two snapshots; the log is sent in between.
    pub snapshot_every_minutes: u32,
    /// Snapshots kept.
    pub keep_snapshots: u32,
    /// Refuse to start on an empty database when the backup holds nothing.
    pub restore_required: bool,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            encryption_key: None,
            cache_mb: 64,
            backup: true,
            backup_dir: None,
            snapshot_every_minutes: 60,
            keep_snapshots: 7,
            restore_required: false,
        }
    }
}

/// Where HOSTRIX keeps its data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Paths {
    /// The root of everything HOSTRIX writes.
    pub data_dir: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("/var/lib/hostrix"),
        }
    }
}

impl Paths {
    /// The nuage database.
    pub fn database(&self) -> PathBuf {
        self.data_dir.join("db")
    }

    /// The checked-out repositories.
    pub fn repositories(&self) -> PathBuf {
        self.data_dir.join("repos")
    }

    /// The build directories and caches.
    pub fn builds(&self) -> PathBuf {
        self.data_dir.join("builds")
    }

    /// The artifacts.
    pub fn artifacts(&self) -> PathBuf {
        self.data_dir.join("artifacts")
    }

    /// The files sent for the applications that have no repository.
    pub fn sent(&self) -> PathBuf {
        self.data_dir.join("sent")
    }

    /// The logs of the applications.
    pub fn logs(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// The local snapshots and backups.
    pub fn backups(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    /// The runtimes HOSTRIX installs.
    pub fn runtimes(&self) -> PathBuf {
        self.data_dir.join("runtimes")
    }

    /// The external plugins: those waiting, those installed, and what was
    /// approved.
    pub fn plugins(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    /// The keys made by HOSTRIX (readable by its user only).
    pub fn secrets(&self) -> PathBuf {
        self.data_dir.join("secrets")
    }

    /// The key of the database, when none is given.
    pub fn database_key(&self) -> PathBuf {
        self.secrets().join("database.key")
    }
}

/// The API and the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Api {
    /// The address the API listens on. Kept local by default: the proxy publishes it.
    pub listen: SocketAddr,
    /// The public address of the dashboard, when it has a domain
    /// ([`HostrixConfig::home`]: published there by HOSTRIX itself).
    pub public_url: Option<String>,
    /// Requests allowed per second from one address.
    pub rate_limit_per_second: u32,
    /// Requests allowed at once above that rate.
    pub rate_limit_burst: u32,
    /// Whether the client address comes from `X-Forwarded-For`: only when
    /// another proxy, that sets it, publishes the API instead of HOSTRIX.
    pub trust_proxy: bool,
    /// The folder of the dashboard (built by `scripts/build-dashboard.sh`),
    /// served at `/` when it holds an `index.html`.
    pub dashboard_dir: PathBuf,
}

impl Default for Api {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 7070)),
            public_url: None,
            rate_limit_per_second: 20,
            rate_limit_burst: 50,
            trust_proxy: false,
            dashboard_dir: PathBuf::from("/usr/share/hostrix/dashboard"),
        }
    }
}

/// The reverse proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxySettings {
    /// The HTTP port.
    pub http_port: u16,
    /// The HTTPS port.
    pub https_port: u16,
    /// The e-mail address given to Let's Encrypt.
    pub acme_email: Option<String>,
    /// Where the certificates come from: `acme` (Let's Encrypt, once
    /// `acme_email` is given) or `local` (an authority of the server, for
    /// internal or staging servers; its root in `data_dir/ssl`).
    pub certificates: String,
    /// The first port given to the applications; each instance gets the next free one.
    pub app_port_start: u16,
    /// The last port given to the applications.
    pub app_port_end: u16,
    /// The largest request body, in mebibytes.
    pub max_body_mib: u32,
    /// How many client connections at once.
    pub max_connections: u32,
    /// How long a client has to send the headers of a request, in seconds.
    pub header_timeout_secs: u32,
    /// How long an instance has to answer, in seconds.
    pub upstream_timeout_secs: u32,
    /// The memory for the answers kept, of the applications that ask for it
    /// (`[edge] cache = true`), in mebibytes; 0: none is kept.
    pub cache_mib: u32,
    /// The largest answer kept, in mebibytes.
    pub cache_object_mib: u32,
    /// How many connections an address may hold at once; 0: as many as it
    /// likes.
    pub connections_per_address: u32,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            http_port: 80,
            https_port: 443,
            acme_email: None,
            certificates: "acme".to_owned(),
            app_port_start: 41000,
            app_port_end: 41999,
            max_body_mib: 100,
            max_connections: 10_000,
            header_timeout_secs: 10,
            upstream_timeout_secs: 60,
            cache_mib: 128,
            cache_object_mib: 8,
            connections_per_address: 1000,
        }
    }
}

/// The builds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Builds {
    /// How many builds run at the same time.
    pub max_parallel: u16,
    /// How long a build may take, in seconds.
    pub timeout_secs: u32,
    /// The memory of a build, in mebibytes.
    pub memory_mib: u32,
    /// The processor time of a build, in thousandths of a CPU (`1500`: one
    /// and a half); none: all of them.
    pub cpu_millis: Option<u32>,
    /// What a build may write in its folder, in mebibytes; past it, it is
    /// stopped.
    pub disk_mib: u32,
    /// Whether the commands of builds run in a sandbox (bubblewrap):
    /// namespaces of their own, read-only system, HOSTRIX's data hidden, no
    /// capability, dangerous system calls refused.
    pub sandbox: bool,
    /// What builds may reach: `open` (the network of the server, to
    /// download dependencies) or `none` (cut).
    pub network: String,
}

impl Default for Builds {
    fn default() -> Self {
        Self {
            max_parallel: 2,
            timeout_secs: 1800,
            memory_mib: 4096,
            cpu_millis: None,
            disk_mib: 10240,
            sandbox: true,
            network: "open".to_owned(),
        }
    }
}

/// The deployments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Deployments {
    /// A release that crashes in a loop once live is replaced by the last
    /// release that went live.
    pub auto_rollback: bool,
    /// The free disk kept to build, in MiB: below it, a deployment is
    /// refused before anything is built, saying so.
    pub min_free_disk_mib: u64,
    /// How many of the newest artifacts of each application are kept.
    pub artifacts_kept: u32,
    /// Older than this many days, an artifact goes; 0: no limit.
    pub artifacts_max_age_days: u32,
    /// What the artifacts of one application may weigh, in MiB, the oldest
    /// going first; 0: no limit. The newest artifact and those of the
    /// releases in use are always kept.
    pub artifacts_max_mib: u64,
    /// Whether each pull request (never one from a fork) gets its preview:
    /// an environment of its own, deployed at each push to it.
    pub previews: bool,
    /// A preview nothing was pushed to for this many hours is deleted.
    pub preview_ttl_hours: u32,
    /// Each repository an application follows is looked at this often, for the
    /// commits nobody told of, in seconds; 0: never.
    pub look_every_secs: u32,
    /// With the blue-green strategy, the release before is kept running,
    /// ready to take the traffic back, for this many minutes.
    pub blue_green_keep_mins: u32,
    /// How native applications run: `process` (processes of hostrixd) or
    /// `systemd` (each a service of its own, a Linux user of its own, its
    /// files restricted, a `/tmp` of its own; made by hostrix-agent).
    pub native_isolation: String,
}

impl Default for Deployments {
    fn default() -> Self {
        Self {
            auto_rollback: true,
            min_free_disk_mib: 1024,
            artifacts_kept: 5,
            artifacts_max_age_days: 0,
            artifacts_max_mib: 0,
            previews: false,
            preview_ttl_hours: 72,
            look_every_secs: 120,
            blue_green_keep_mins: 30,
            native_isolation: "process".to_owned(),
        }
    }
}

/// Who is told what happens, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsSettings {
    /// The name of this server in the notifications.
    pub server_name: String,
    /// The same notification is not sent again within these minutes.
    pub cooldown_minutes: u32,
    /// Whether each person may be told on their own devices, from their
    /// account in the dashboard.
    pub push: bool,
    /// Push services of browsers beside those HOSTRIX knows
    /// (`push.example.com`, `*.example.com`).
    pub push_services: Vec<String>,
    /// The SMTP server of the e-mail channels.
    pub smtp: Option<SmtpSettings>,
    /// The channels.
    pub channels: Vec<ChannelSettings>,
    /// The rules; none: warnings and critical to every channel.
    pub rules: Vec<RuleSettings>,
    /// Alerts of your own: a measure that stays at a level for a while.
    pub thresholds: Vec<ThresholdSettings>,
}

impl Default for AlertsSettings {
    fn default() -> Self {
        Self {
            server_name: "hostrix".to_owned(),
            cooldown_minutes: 15,
            push: true,
            push_services: Vec::new(),
            smtp: None,
            channels: Vec::new(),
            rules: Vec::new(),
            thresholds: Vec::new(),
        }
    }
}

/// An SMTP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmtpSettings {
    /// Its host.
    pub host: String,
    /// Its port (587 by default).
    #[serde(default = "smtp_port")]
    pub port: u16,
    /// `starttls` (default), `tls` or `none` (a relay on this server only).
    #[serde(default = "starttls")]
    pub security: String,
    /// The account.
    #[serde(default)]
    pub username: Option<String>,
    /// Its password.
    #[serde(default)]
    pub password: Option<Secret<String>>,
    /// Who the e-mails come from (`HOSTRIX <hostrix@example.com>`).
    pub from: String,
}

fn smtp_port() -> u16 {
    587
}

fn starttls() -> String {
    "starttls".to_owned()
}

/// The kinds a channel may be of: those built in, then `plugin`, an external
/// program ([`PluginsSettings`]).
pub const CHANNEL_KINDS: [&str; 7] = [
    "email", "webhook", "slack", "discord", "ntfy", "telegram", "plugin",
];

/// A channel of notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelSettings {
    /// Its name, as rules call it.
    pub name: String,
    /// One of [`CHANNEL_KINDS`].
    pub kind: String,
    /// The addresses of an e-mail channel; the id of the chat, of Telegram.
    #[serde(default)]
    pub to: Vec<String>,
    /// The address of a webhook.
    #[serde(default)]
    pub url: Option<String>,
    /// The secret signing the JSON of a webhook; the token of ntfy, if the
    /// topic asks for one; that of the bot, of Telegram.
    #[serde(default)]
    pub secret: Option<Secret<String>>,
    /// The name of the plugin, of a channel of the kind `plugin`.
    #[serde(default)]
    pub plugin: Option<String>,
}

/// The external plugins: programs written by others, signed, approved one by
/// one, run in a sandbox without network. Only what is written here, by who
/// administers the server, says whose signature counts: nobody can add a
/// publisher through the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PluginsSettings {
    /// Whether any external plugin runs. `false` stops them all, and leaves
    /// the rest of the configuration as it is.
    pub enabled: bool,
    /// How long one run may take, in seconds: 5 to 60.
    pub timeout_secs: u64,
    /// The memory of one run, in mebibytes, the files of the plugin aside:
    /// 32 to 1024.
    pub memory_mib: u32,
    /// The names of hosts that may lead to a private address (a ntfy at
    /// home): everywhere else, HOSTRIX refuses to connect to one for a plugin.
    pub private_hosts: Vec<String>,
    /// Those whose plugins may be installed.
    pub publishers: Vec<PublisherSettings>,
    /// What each plugin is given, by its name.
    pub given: BTreeMap<String, GivenSettings>,
}

impl Default for PluginsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_secs: 20,
            memory_mib: 128,
            private_hosts: Vec::new(),
            publishers: Vec::new(),
            given: BTreeMap::new(),
        }
    }
}

/// Who signs plugins, and services to install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublisherSettings {
    /// Its name: lowercase letters, digits and dashes.
    pub name: String,
    /// Its public keys (Ed25519, 64 hexadecimal digits); two while the key
    /// changes.
    pub keys: Vec<String>,
    /// The names of the plugins it may sign, and no other: a publisher cannot
    /// pass its program off as the one of another.
    #[serde(default)]
    pub plugins: Vec<String>,
    /// The names of the services it may sign, and no other.
    #[serde(default)]
    pub services: Vec<String>,
    /// Where it puts what it signs: an address in https, or a folder of the
    /// server. Without it, its plugins are put on the server by hand.
    #[serde(default)]
    pub url: Option<String>,
}

impl PublisherSettings {
    /// Whether `key` is one of its keys, in upper or lower case.
    pub fn holds(&self, key: &str) -> bool {
        self.keys.iter().any(|k| k.eq_ignore_ascii_case(key))
    }
}

/// What a plugin is given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GivenSettings {
    /// Its settings, which it receives: never a secret.
    pub settings: BTreeMap<String, String>,
    /// Its secrets, which it never receives: HOSTRIX puts them itself in the
    /// requests it makes for the plugin.
    pub secrets: BTreeMap<String, Secret<String>>,
    /// The hosts its manifest leaves to choose: `server` is its `$server`.
    pub hosts: BTreeMap<String, String>,
}

impl PluginsSettings {
    /// Who may sign the plugin `name`; nobody else can.
    pub fn publisher_of(&self, name: &str) -> Option<&PublisherSettings> {
        self.publishers
            .iter()
            .find(|p| p.plugins.iter().any(|plugin| plugin == name))
    }

    /// What is wrong with them. The value of a secret is never said.
    fn problems(&self, out: &mut Vec<String>) {
        const NAME: &str = "a name is 1 to 32 lowercase letters, digits and dashes";
        if !(5..=60).contains(&self.timeout_secs) {
            out.push(format!(
                "plugins.timeout_secs must be from 5 to 60 (it is {})",
                self.timeout_secs
            ));
        }
        if !(32..=1024).contains(&self.memory_mib) {
            out.push(format!(
                "plugins.memory_mib must be from 32 to 1024 (it is {})",
                self.memory_mib
            ));
        }
        for host in &self.private_hosts {
            if !is_dns_name(host) {
                out.push(format!(
                    "plugins.private_hosts: `{host}` is not the full name of a host, like `ntfy.example.org`"
                ));
            }
        }
        for (at, publisher) in self.publishers.iter().enumerate() {
            let named = format!("plugins.publishers `{}`", publisher.name);
            let before = &self.publishers[..at];
            if !is_slug(&publisher.name) {
                out.push(format!("{named}: {NAME}"));
            }
            if before.iter().any(|other| other.name == publisher.name) {
                out.push(format!("{named}: another publisher has this name"));
            }
            if publisher.keys.is_empty() {
                out.push(format!("{named}: no key in `keys`"));
            }
            for (nth, key) in publisher.keys.iter().enumerate() {
                // Not repeated: it may be the private one, badly copied.
                if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    out.push(format!(
                        "{named}: key {} is not a public key (64 hexadecimal digits)",
                        nth + 1
                    ));
                } else if let Some(other) = before.iter().find(|other| other.holds(key)) {
                    out.push(format!(
                        "{named}: key {} is also of `{}`: a key belongs to one publisher",
                        nth + 1,
                        other.name
                    ));
                }
            }
            if publisher.plugins.is_empty() && publisher.services.is_empty() {
                out.push(format!("{named}: nothing in `plugins` nor in `services`"));
            }
            match &publisher.url {
                Some(url) => {
                    let host = url.strip_prefix("https://");
                    let whole = host.is_some_and(|rest| !rest.is_empty()) || url.starts_with('/');
                    if !whole || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
                        out.push(format!(
                            "{named}: `url` is an address in https, or the path of a folder"
                        ));
                    }
                }
                None if !publisher.services.is_empty() => {
                    out.push(format!("{named}: no `url` to read its services from"));
                }
                None => {}
            }
            for service in &publisher.services {
                if !is_slug(service) {
                    out.push(format!("{named}: the service `{service}`: {NAME}"));
                }
                if let Some(other) = before.iter().find(|p| p.services.contains(service)) {
                    out.push(format!(
                        "{named}: the service `{service}` is also of `{}`: a service has one publisher",
                        other.name
                    ));
                }
            }
            for plugin in &publisher.plugins {
                if !is_slug(plugin) {
                    out.push(format!("{named}: the plugin `{plugin}`: {NAME}"));
                }
                if let Some(other) = before.iter().find(|other| other.plugins.contains(plugin)) {
                    out.push(format!(
                        "{named}: the plugin `{plugin}` is also of `{}`: a plugin has one publisher",
                        other.name
                    ));
                }
            }
        }
        for (plugin, given) in &self.given {
            let named = format!("plugins.given.{plugin}");
            if !is_slug(plugin) {
                out.push(format!("{named}: {NAME}"));
            }
            for (part, name) in (given.settings.keys().map(|name| ("settings", name)))
                .chain(given.secrets.keys().map(|name| ("secrets", name)))
                .chain(given.hosts.keys().map(|name| ("hosts", name)))
            {
                if !is_slug(name) {
                    out.push(format!("{named}.{part}: `{name}`: {NAME}"));
                }
            }
            for (name, secret) in &given.secrets {
                // Shorter, it could not be hidden in what a host answers.
                if secret.expose().chars().count() < MIN_MASKED {
                    out.push(format!(
                        "{named}.secrets.{name} must have {MIN_MASKED} characters or more"
                    ));
                }
                if secret.expose().chars().any(char::is_control) {
                    out.push(format!(
                        "{named}.secrets.{name} holds a control character (the end of a line?)"
                    ));
                }
            }
            for (name, host) in &given.hosts {
                if !is_dns_name(host) {
                    out.push(format!(
                        "{named}.hosts.{name}: `{host}` is not the full name of a host, like `ntfy.example.org`"
                    ));
                }
            }
        }
    }
}

/// Who is told what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSettings {
    /// `info`, `warning` or `critical`.
    pub min_severity: String,
    /// For these applications; none: all.
    #[serde(default)]
    pub apps: Vec<String>,
    /// To these channels; none: all.
    #[serde(default)]
    pub channels: Vec<String>,
}

/// An alert of your own: a measure that stays at a level for a while.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThresholdSettings {
    /// Its name, said in the alert: letters, digits and `-`.
    pub name: String,
    /// `server` (the default), `apps` (each application) or the name of
    /// one application.
    #[serde(default = "on_server")]
    pub on: String,
    /// What is measured. Of the server: `cpu_percent`, `memory_percent`,
    /// `disk_percent`. Of an application: `cpu_percent` (of one CPU),
    /// `memory_mib`, `error_percent`, `p95_ms`.
    pub metric: String,
    /// The level: the alert holds at this or above.
    pub above: u64,
    /// For how many minutes it must last: 1 to 1440.
    pub for_minutes: u32,
    /// `warning` (the default) or `critical`.
    #[serde(default = "warning")]
    pub severity: String,
}

fn on_server() -> String {
    "server".to_owned()
}

fn warning() -> String {
    "warning".to_owned()
}

/// The metrics a threshold may be about, of the server and of an
/// application.
pub const THRESHOLD_METRICS: ([&str; 3], [&str; 4]) = (
    ["cpu_percent", "memory_percent", "disk_percent"],
    ["cpu_percent", "memory_mib", "error_percent", "p95_ms"],
);

/// The backups of the server: snapshots packed, encrypted with the key in
/// `paths.data_dir/secrets/backup.key`, sent to a folder and/or a bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackupsSettings {
    /// Hours between two backups.
    pub every_hours: u32,
    /// How many backups each destination keeps: the newest.
    pub keep: u32,
    /// Besides them, the last one of each of this many days.
    pub keep_daily: u32,
    /// The last one of each of this many weeks.
    pub keep_weekly: u32,
    /// The last one of each of this many months.
    pub keep_monthly: u32,
    /// Hours between two control restores of what each destination holds,
    /// aside; 0: never.
    pub check_every_hours: u32,
    /// The objective of data loss (RPO): the hours that may be lost at
    /// most, of the server and of the applications that say nothing else;
    /// 0: none.
    pub rpo_hours: u32,
    /// The objective of recovery time (RTO): the minutes a restore may take
    /// at most; 0: none.
    pub rto_minutes: u32,
    /// A folder they are sent to (another disk, a mounted share): the
    /// destination named `folder`.
    pub dir: Option<PathBuf>,
    /// An S3-compatible bucket they are sent to (Cloudflare R2): the
    /// destination named `bucket`.
    pub s3: Option<S3Settings>,
    /// The country `dir` and `s3` are in (`FR`).
    pub country: Option<String>,
    /// More destinations, each with its name.
    pub destinations: Vec<DestinationSettings>,
    /// The passphrase sealing the keys of the server beside each backup
    /// (`<backup>.keys`): with it, the backups alone bring a new server
    /// back. Better given as `HOSTRIX_BACKUPS__PASSPHRASE`.
    pub passphrase: Option<Secret<String>>,
}

impl Default for BackupsSettings {
    fn default() -> Self {
        Self {
            every_hours: 24,
            keep: 7,
            keep_daily: 0,
            keep_weekly: 0,
            keep_monthly: 0,
            check_every_hours: 168,
            rpo_hours: 0,
            rto_minutes: 0,
            dir: None,
            s3: None,
            country: None,
            destinations: Vec::new(),
            passphrase: None,
        }
    }
}

impl BackupsSettings {
    /// Whether any destination is configured.
    pub fn is_configured(&self) -> bool {
        self.dir.is_some() || self.s3.is_some() || !self.destinations.is_empty()
    }

    /// Every destination: `folder` (`dir`), `bucket` (`s3`), then those of
    /// `destinations`.
    pub fn every_destination(&self) -> Vec<DestinationSettings> {
        let mut all = Vec::new();
        if let Some(dir) = &self.dir {
            all.push(DestinationSettings {
                name: "folder".into(),
                dir: Some(dir.clone()),
                s3: None,
                country: self.country.clone(),
            });
        }
        if let Some(s3) = &self.s3 {
            all.push(DestinationSettings {
                name: "bucket".into(),
                dir: None,
                s3: Some(s3.clone()),
                country: self.country.clone(),
            });
        }
        all.extend(self.destinations.iter().cloned());
        all
    }

    /// What is wrong with them.
    fn problems(&self, out: &mut Vec<String>) {
        if self.every_hours == 0 {
            out.push("backups.every_hours must be at least 1".into());
        }
        if self.rpo_hours > 0 && self.rpo_hours <= self.every_hours {
            out.push(format!(
                "backups.rpo_hours ({}) cannot be met with a backup every {} hours \
                 (backups.every_hours): make them more often than what may be lost",
                self.rpo_hours, self.every_hours
            ));
        }
        if self.keep == 0 {
            out.push("backups.keep must be at least 1".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for (at, destination) in self.every_destination().iter().enumerate() {
            // The first ones are `dir` and `s3`.
            let own = at < self.dir.iter().count() + self.s3.iter().count();
            let named = if own {
                "backups".to_owned()
            } else {
                format!("backups.destinations `{}`", destination.name)
            };
            if let Some(country) = &destination.country
                && (country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()))
            {
                out.push(format!(
                    "{named}: `{country}` is not a country: two capital letters, as FR"
                ));
            }
            let name = &destination.name;
            if name.is_empty()
                || name.len() > 32
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                out.push(format!(
                    "{named}: a name is made of lowercase letters, digits and dashes"
                ));
            }
            if !names.insert(name.clone()) {
                out.push(format!("{named}: another destination has this name"));
            }
            if destination.dir.is_some() == destination.s3.is_some() {
                out.push(format!("{named}: give either dir or s3"));
            }
            if let Some(dir) = &destination.dir
                && !dir.is_absolute()
            {
                out.push(format!(
                    "{named}: dir must be an absolute path (it is `{}`)",
                    dir.display()
                ));
            }
            if let Some(s3) = &destination.s3
                && !(s3.endpoint.starts_with("https://") || s3.endpoint.starts_with("http://"))
            {
                out.push(format!(
                    "{named}: s3.endpoint must be an http(s) address (it is `{}`)",
                    s3.endpoint
                ));
            }
        }
    }
}

/// A place the backups are sent to: a folder or a bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationSettings {
    /// Its name, for the policies of the applications (`offsite`).
    pub name: String,
    /// A folder.
    #[serde(default)]
    pub dir: Option<PathBuf>,
    /// Or an S3-compatible bucket.
    #[serde(default)]
    pub s3: Option<S3Settings>,
    /// The country it is in (`FR`): what an application whose data stays in
    /// some countries asks for.
    #[serde(default)]
    pub country: Option<String>,
}

impl DestinationSettings {
    /// What it is: `folder` or `s3`.
    pub fn kind(&self) -> &'static str {
        if self.s3.is_some() { "s3" } else { "folder" }
    }
}

/// An S3-compatible bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3Settings {
    /// Its address (`https://<account>.r2.cloudflarestorage.com` for R2).
    pub endpoint: String,
    /// The bucket.
    pub bucket: String,
    /// A folder in it.
    #[serde(default)]
    pub prefix: String,
    /// Its region (`auto` for R2).
    #[serde(default = "auto_region")]
    pub region: String,
    /// The id of the access key.
    pub access_key_id: String,
    /// The secret of the access key.
    pub secret_access_key: Secret<String>,
}

fn auto_region() -> String {
    "auto".to_owned()
}

/// The persistent volumes, in `paths.data_dir/volumes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageSettings {
    /// What all the volumes of one application may hold, in mebibytes.
    pub volume_quota_mib: u64,
    /// Days the volumes of a deleted application are kept, set aside: they
    /// can be given to another. 0: deleted with it.
    pub keep_deleted_days: u32,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            volume_quota_mib: 10_240,
            keep_deleted_days: 30,
        }
    }
}

/// What is kept of what the applications use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsSettings {
    /// Days the hours of use of each application are kept in the database
    /// (CPU, memory, volumes, network, requests): 1 to 730.
    pub keep_days: u32,
}

impl Default for MetricsSettings {
    fn default() -> Self {
        Self { keep_days: 90 }
    }
}

/// How the requests are followed through the proxy: the trace each one is
/// in, what is recorded of it, and where it is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TracingSettings {
    /// Of a hundred traces the proxy starts, how many are recorded: 0 to
    /// 100. A request that comes with a trace says itself whether it is.
    pub sample_percent: u8,
    /// Whether a request that comes with a trace (`traceparent`) stays in
    /// it. Off, every request starts a trace of its own: for a server whose
    /// visitors should not decide what is recorded.
    pub continue_incoming: bool,
    /// The spans kept in memory, the newest: 100 to 1000000.
    pub keep: usize,
    /// The OpenTelemetry collector the spans are sent to (OTLP over HTTP,
    /// `http://127.0.0.1:4318`); empty: they are not sent.
    pub otlp_endpoint: String,
    /// Seconds between two sends: 1 to 300.
    pub export_every_secs: u64,
}

impl Default for TracingSettings {
    fn default() -> Self {
        Self {
            sample_percent: 100,
            continue_incoming: true,
            keep: 10_000,
            otlp_endpoint: String::new(),
            export_every_secs: 5,
        }
    }
}

/// The internal network: a service port per application, forwarded to
/// its live instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkSettings {
    /// The first service port.
    pub service_port_start: u16,
    /// The last service port.
    pub service_port_end: u16,
    /// Where the service ports listen: the loopback, and the address of the
    /// container bridge (`172.17.0.1`) for containers to reach them.
    pub listen: Vec<String>,
    /// What applications reach of each other: `open` (every application
    /// learns where every other is, and may connect to it) or `restricted`
    /// (an application learns and reaches only the applications it was
    /// given; with `[deployments] native_isolation = "systemd"` and the
    /// firewall, `hostrix-agent` makes the kernel refuse the rest).
    pub between_apps: String,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            service_port_start: 40000,
            service_port_end: 40999,
            listen: vec!["127.0.0.1".to_owned()],
            between_apps: "open".to_owned(),
        }
    }
}

/// The firewall of the server, applied by `hostrix-agent` (as root): SSH,
/// the ports of the proxy and `open_tcp` / `open_udp` let in, everything
/// else dropped; the addresses failing to come in by SSH banned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FirewallSettings {
    /// Whether `hostrix-agent` applies it.
    pub enabled: bool,
    /// The SSH ports.
    pub ssh_ports: Vec<u16>,
    /// The other TCP ports open to all (the proxy's are open anyway).
    pub open_tcp: Vec<u16>,
    /// The UDP ports open to all.
    pub open_udp: Vec<u16>,
    /// Networks let in everywhere and never banned (`203.0.113.7`,
    /// `198.51.100.0/24`): the administrator's.
    pub trusted: Vec<String>,
    /// Interfaces let in everywhere: the containers' bridge.
    pub trusted_interfaces: Vec<String>,
    /// Whether the applications and the builds may ask the provider about this
    /// server (`169.254.169.254`).
    pub cloud_metadata: bool,
    /// Whether the server answers ping.
    pub ping: bool,
    /// New SSH connections an address may open in a minute.
    pub ssh_connections_per_minute: u32,
    /// The failures to come in by SSH that ban an address…
    pub ban_after_failures: u32,
    /// …within this while, in seconds.
    pub failure_window_secs: u64,
    /// How long a first ban lasts, in seconds (each next one twice longer)…
    pub ban_secs: u64,
    /// …up to this.
    pub max_ban_secs: u64,
    /// The `nft` program.
    pub nft: String,
    /// After `systemctl reload hostrix-agent` changed what comes in, how
    /// many seconds the new rules wait for `hostrix-agent
    /// --confirm-firewall` before the ones before are put back (who locked
    /// themselves out gets the server back by waiting). 0: never waits.
    pub confirm_secs: u64,
}

impl Default for FirewallSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            ssh_ports: vec![22],
            open_tcp: Vec::new(),
            open_udp: Vec::new(),
            trusted: Vec::new(),
            trusted_interfaces: vec!["docker0".to_owned()],
            cloud_metadata: false,
            ping: true,
            ssh_connections_per_minute: 6,
            ban_after_failures: 5,
            failure_window_secs: 600,
            ban_secs: 3600,
            max_ban_secs: 7 * 24 * 3600,
            nft: "nft".to_owned(),
            confirm_secs: 0,
        }
    }
}

/// The updates of HOSTRIX itself, by `hostrix-agent`: the latest release
/// downloaded, checked, tried, installed; `hostrixd` restarted without a
/// client refused, and put back if it does not answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesSettings {
    /// Whether the agent updates by itself (`hostrix-agent --update` does it by hand).
    pub auto: bool,
    /// Where the latest release is: its `VERSION`, its archive and its
    /// `SHA256SUMS` (on the web, or a folder: `file:///srv/releases`).
    pub url: String,
    /// How often the agent looks, in hours.
    pub check_every_hours: u32,
    /// How long the new `hostrixd` has to answer, in seconds, before it is
    /// put back.
    pub health_timeout_secs: u64,
    /// The public keys the releases are signed with (Ed25519, 64
    /// hexadecimal digits; two while the key changes). With none, nothing
    /// is installed unless asked by hand with `--allow-unsigned`, and the
    /// nodes of the cluster are not updated.
    pub public_keys: Vec<String>,
    /// How long each node of the cluster has to come back on its new
    /// program with its instances, in seconds, before the update stops.
    pub node_timeout_secs: u64,
}

impl Default for UpdatesSettings {
    fn default() -> Self {
        Self {
            auto: false,
            url: "https://github.com/maxlestage/HOSTRIX/releases/latest/download".to_owned(),
            check_every_hours: 24,
            health_timeout_secs: 60,
            public_keys: Vec::new(),
            node_timeout_secs: 300,
        }
    }
}

/// The runtimes HOSTRIX installs when the server lacks the version an
/// application asks for (Node.js, Python, Go, Java, Bun, Rythme, Facile),
/// checksums verified, under `paths.data_dir/runtimes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimesSettings {
    /// Whether HOSTRIX installs them (`false`: only those of the server).
    pub install: bool,
    /// Where Rythme and Facile are published (`https://`).
    pub rythme_facile_url: String,
}

impl Default for RuntimesSettings {
    fn default() -> Self {
        Self {
            install: true,
            rythme_facile_url: "https://pub-557c67d3ac8344c8a14acaf22f106562.r2.dev".to_owned(),
        }
    }
}

/// Whether `text` is an address or a network (`198.51.100.0/24`).
fn is_network(text: &str) -> bool {
    match text.split_once('/') {
        None => text.parse::<std::net::IpAddr>().is_ok(),
        Some((address, prefix)) => {
            match (address.parse::<std::net::IpAddr>(), prefix.parse::<u8>()) {
                (Ok(address), Ok(prefix)) => prefix <= if address.is_ipv4() { 32 } else { 128 },
                _ => false,
            }
        }
    }
}

/// The domains of the applications.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DomainSettings {
    /// The base of the automatic sub-domains (`apps.example.com`: each
    /// application gets `<name>.apps.example.com`); its wildcard
    /// `*.apps.example.com` must point to the server.
    pub base: Option<String>,
    /// The public addresses of the server, that a custom domain must
    /// resolve to; without them, those of the base domain's wildcard.
    pub server_addresses: Vec<String>,
}

/// The nodes of the cluster, which connect to the Control Plane with mutual
/// TLS; none unless it is `enabled` or has a `listen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClusterSettings {
    /// Whether nodes may join, on the port of HTTPS: no other port is needed.
    pub enabled: bool,
    /// Where they connect too (`0.0.0.0:7443`).
    pub listen: Option<std::net::SocketAddr>,
    /// A node not heard from for this many seconds is lost.
    pub heartbeat_timeout_secs: u32,
}

impl Default for ClusterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: None,
            heartbeat_timeout_secs: 30,
        }
    }
}

impl ClusterSettings {
    /// Whether this server has nodes, or may.
    pub fn is_on(&self) -> bool {
        self.enabled || self.listen.is_some()
    }
}

/// Whether `text` is a name and a port.
fn is_address(text: &str) -> bool {
    text.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty() && port.parse::<u16>().is_ok_and(|port| port > 0)
    })
}

/// The link of this server with a global Control Plane, when it is the
/// cluster of one of its regions. Cut off, this server goes on alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RegionSettings {
    /// The file given by the global Control Plane when this server was
    /// registered there; none: this server is its own.
    pub enrollment: Option<PathBuf>,
    /// Where it is (`cloud.example.com:7443`); several, separated by commas,
    /// when it is on several servers.
    pub control: Option<String>,
    /// Whether it may deploy, start again and scale the applications of this
    /// server; without, it only sees them.
    pub orders: bool,
    /// Whether its audit log is given to it: who did what here, from where.
    pub audit: bool,
}

impl Default for RegionSettings {
    fn default() -> Self {
        Self {
            enrollment: None,
            control: None,
            orders: true,
            audit: false,
        }
    }
}

/// The Control Plane on several servers, of which one leads: another goes on
/// from the same state when it is lost.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuorumSettings {
    /// Where this server listens to the others (`0.0.0.0:7444`); none: it is
    /// alone.
    pub listen: Option<std::net::SocketAddr>,
    /// Its name among them.
    pub name: String,
    /// Where the others reach it (`cloud-1.example.com:7444`).
    pub address: String,
    /// The file it was given to join them; none for the first one.
    pub ticket: Option<PathBuf>,
}

/// The virtual machines this server makes, when it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComputeSettings {
    /// Whether it makes any.
    pub enabled: bool,
    /// The processors its machines have, all together; 0: they are all
    /// elsewhere.
    pub cpus: u32,
    /// The memory they have, all together, in MiB.
    pub memory_mib: u64,
    /// The disk they have, all together, in MiB.
    pub disk_mib: u64,
    /// Where their SSH answers. `127.0.0.1`: from the server only;
    /// `0.0.0.0`: from everywhere (the ports are to be opened in the
    /// firewall).
    pub listen: std::net::IpAddr,
    /// The first port of their SSH, one for each machine.
    pub ssh_port_start: u16,
    /// The last one.
    pub ssh_port_end: u16,
    /// Where their private networks may have entrances: addresses of this
    /// server, with ports or not (`203.0.113.5`, `0.0.0.0:20000-29999`);
    /// none: no network has any.
    pub entrances: Vec<String>,
    /// Where phones, computers and other networks find this server to come
    /// in a private network by WireGuard: its name or its address, and a
    /// port in UDP (`cloud.example.com:51820`); none: nobody does.
    pub vpn: Option<String>,
    /// Run them without KVM too: many times slower, for a try.
    pub emulate: bool,
    /// Whether they are microVMs: less of QEMU for a machine to attack, and
    /// a faster start; x86_64 only, and not with every image.
    pub microvm: bool,
    /// More images than those HOSTRIX knows.
    pub images: Vec<ImageSettings>,
    /// The providers of servers machines may be asked from, by the name
    /// they are given here.
    pub providers: BTreeMap<String, ProviderSettings>,
}

/// The databases of the applications: PostgreSQL, MariaDB, MySQL, Valkey and
/// Redis, each in a container. That of HOSTRIX itself is `[database]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabasesSettings {
    /// Whether this server runs any.
    pub enabled: bool,
    /// The processors they have, all together.
    pub cpus: u32,
    /// The memory they have, all together, in MiB.
    pub memory_mib: u64,
    /// The disk they have, all together, in MiB.
    pub disk_mib: u64,
    /// For how many days each can be put back as it was at any second.
    pub keep_days: u32,
    /// The first port of the loopback they listen on, one for each.
    pub port_start: u16,
    /// The last one.
    pub port_end: u16,
}

impl Default for DatabasesSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            cpus: 2,
            memory_mib: 2048,
            disk_mib: 20_480,
            keep_days: 7,
            port_start: 43_000,
            port_end: 43_099,
        }
    }
}

/// The buckets, for the programs that speak S3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObjectsSettings {
    /// Whether this server has any.
    pub enabled: bool,
    /// Where they answer, on this server.
    pub listen: std::net::SocketAddr,
    /// The name they are published at, in HTTPS, by the proxy
    /// (`s3.example.com`); none: they answer on this server only.
    pub domain: Option<String>,
    /// After how many days an object is read again, to find what was
    /// altered on the disk.
    pub check_days: u32,
}

impl Default for ObjectsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: (std::net::Ipv4Addr::LOCALHOST, 9000).into(),
            domain: None,
            check_days: 30,
        }
    }
}

impl ObjectsSettings {
    /// Where programs find them: `https://s3.example.com`.
    pub fn url(&self) -> String {
        match &self.domain {
            Some(domain) => format!("https://{domain}"),
            None => format!("http://{}", self.listen),
        }
    }
}

/// The copies of the disks and of the buckets, on destinations of the backups
/// (`[backups]`): what is too large to go in each backup of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CopiesSettings {
    /// The names of the destinations they go to; none: nothing is copied.
    pub to: Vec<String>,
    /// Minutes between two copies of a bucket: what is lost of it, at most,
    /// with the server.
    pub buckets_every_minutes: u32,
    /// Hours between two copies of a disk.
    pub disks_every_hours: u32,
    /// How many copies are kept of each: the newest.
    pub keep: u32,
    /// Besides them, the last one of each of this many days.
    pub keep_daily: u32,
    /// The last one of each of this many weeks.
    pub keep_weekly: u32,
    /// For how many days those of what was removed are kept.
    pub keep_removed_days: u32,
}

impl Default for CopiesSettings {
    fn default() -> Self {
        Self {
            to: Vec::new(),
            buckets_every_minutes: 15,
            disks_every_hours: 24,
            keep: 3,
            keep_daily: 7,
            keep_weekly: 4,
            keep_removed_days: 30,
        }
    }
}

/// A provider of servers: each of its machines is paid for, to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderSettings {
    /// Which one it is.
    pub kind: ProviderKind,
    /// Its token, that may write. Better given as
    /// `HOSTRIX_COMPUTE__PROVIDERS__<NAME>__TOKEN`.
    pub token: Secret<String>,
    /// Where its servers are, as it says it.
    pub location: String,
    /// Their processor (`x86_64`, `aarch64`).
    #[serde(default = "x86_64")]
    pub arch: String,
    /// The processors asked of it, all together, at most.
    pub cpus: u32,
    /// The memory, all together, in MiB.
    pub memory_mib: u64,
    /// The disk, all together, in MiB.
    pub disk_mib: u64,
}

/// The providers of servers HOSTRIX knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// Hetzner Cloud.
    Hetzner,
}

impl Default for ComputeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            cpus: 2,
            memory_mib: 4096,
            disk_mib: 40_960,
            listen: std::net::Ipv4Addr::LOCALHOST.into(),
            entrances: Vec::new(),
            vpn: None,
            ssh_port_start: 42_000,
            ssh_port_end: 42_099,
            emulate: false,
            microvm: false,
            images: Vec::new(),
            providers: BTreeMap::new(),
        }
    }
}

impl ComputeSettings {
    /// The port of `vpn`; none: it is not one that may be written there.
    pub fn vpn_port(&self) -> Option<u16> {
        let (host, port) = self.vpn.as_deref()?.rsplit_once(':')?;
        let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
        let fine = match bare {
            Some(address) => address.parse::<std::net::Ipv6Addr>().is_ok(),
            None => {
                let name = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
                !host.is_empty() && host.bytes().all(name)
            }
        };
        port.parse().ok().filter(|port| fine && *port > 0)
    }
}

/// An image of one's own: a disk (qcow2 or raw) with cloud-init.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageSettings {
    /// Its name; that of an image HOSTRIX knows takes its place.
    pub name: String,
    /// Where it is, over HTTPS.
    pub url: String,
    /// Its SHA-256, or its SHA-512.
    pub checksum: String,
    /// The user the keys open.
    pub user: String,
    /// The processor it is for (`x86_64`, `aarch64`).
    #[serde(default = "x86_64")]
    pub arch: String,
}

fn x86_64() -> String {
    "x86_64".into()
}

/// Automatic scaling: what no policy may go past. On one server, more
/// instances share its CPU and memory: more throughput when the
/// application uses several cores, never high availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutoscalingSettings {
    /// Whether the policies are followed at all.
    pub enabled: bool,
    /// How often the load is looked at, in seconds.
    pub every_secs: u32,
    /// The most instances of all the applications together.
    pub max_instances: u32,
    /// Never scale out when the server would keep less free memory, in MiB.
    pub memory_reserve_mib: u64,
}

impl Default for AutoscalingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            every_secs: 30,
            max_instances: 32,
            memory_reserve_mib: 512,
        }
    }
}

/// How long the keys of the server serve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeysSettings {
    /// The master key of the secrets is replaced once it is so many days
    /// old; 0: only when it is asked.
    pub rotate_secrets_days: u32,
    /// How many days a master key replaced is kept, for the backups made
    /// with it.
    pub keep_retired_days: u32,
}

impl Default for KeysSettings {
    fn default() -> Self {
        Self {
            rotate_secrets_days: 0,
            keep_retired_days: 400,
        }
    }
}

/// Where the audit log goes besides this server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuditSettings {
    /// The address that takes it, as lines of JSON, as it is written; none:
    /// it stays here.
    pub forward_url: Option<String>,
    /// The file that holds what is sent there as `Authorization`.
    pub authorization_file: Option<PathBuf>,
    /// What this server is called there; its host unless said.
    pub source: Option<String>,
}

/// What the installation asks of itself, checked each day: nothing unless
/// said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComplianceSettings {
    /// The roles whose people need a second factor (`["owner", "admin"]`).
    pub second_factor: Vec<String>,
    /// How old a token or a key of a program may be, in days.
    pub token_days: Option<u32>,
    /// How old the last backup of what runs may be, in hours.
    pub backup_hours: Option<u32>,
    /// The least rating of the vulnerabilities to fix or accept: `low`,
    /// `medium`, `high` or `critical`.
    pub vulnerabilities: Option<String>,
    /// Within how many days.
    pub fix_days: u32,
    /// Whether a build that would bring one, or keep one past its time, is
    /// refused.
    pub block: bool,
    /// Whether the audit log is to be sent outside (`[audit]`).
    pub audit_forwarded: bool,
}

impl Default for ComplianceSettings {
    fn default() -> Self {
        Self {
            second_factor: Vec::new(),
            token_days: None,
            backup_hours: None,
            vulnerabilities: None,
            fix_days: 30,
            block: false,
            audit_forwarded: false,
        }
    }
}

/// The roles `compliance.second_factor` may name.
pub const ROLES: [&str; 8] = [
    "guest",
    "viewer",
    "billing",
    "developer",
    "operator",
    "security",
    "admin",
    "owner",
];

/// What is looked up about what runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecuritySettings {
    /// Who knows the vulnerabilities of the libraries: `off` (nobody is
    /// asked) or `osv` (osv.dev: the names and the versions of the libraries
    /// leave the server, nothing else).
    pub vulnerabilities: String,
    /// The address of OSV, or of a mirror of it.
    pub osv_url: String,
    /// The least that is told: `low`, `medium`, `high` or `critical`.
    pub alert_from: String,
    /// Whether what people and programs never do is looked for in the audit
    /// log: nothing leaves the server, nothing is stopped.
    pub anomalies: bool,
}

/// What `security.alert_from` may be.
pub const ALERT_FROM: [&str; 4] = ["low", "medium", "high", "critical"];

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            vulnerabilities: "off".to_owned(),
            osv_url: "https://api.osv.dev".to_owned(),
            alert_from: "high".to_owned(),
            anomalies: true,
        }
    }
}

/// What HOSTRIX does about what goes wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealingSettings {
    /// Whether anything is repaired, or asked; otherwise, only alerts.
    pub enabled: bool,
    /// The most repairs started without a person in an hour, for the whole
    /// server.
    pub max_per_hour: u32,
    /// How long a question waits for an answer, in hours.
    pub answer_hours: u32,
    /// Whether it is looked, every hour, for what to recommend.
    pub advice: bool,
    /// How long a recommendation can be approved, in days.
    pub advice_days: u32,
    /// What changes for a kind of fault ([`HEALING_FAULTS`]).
    pub policy: BTreeMap<String, HealingPolicy>,
}

impl Default for HealingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_per_hour: 10,
            answer_hours: 24,
            advice: true,
            advice_days: 7,
            policy: BTreeMap::new(),
        }
    }
}

/// The kinds of fault a policy can be about.
pub const HEALING_FAULTS: [&str; 11] = [
    "process",
    "http",
    "tcp",
    "memory",
    "cpu",
    "disk",
    "proxy",
    "certificate",
    "backup",
    "corruption",
    "node",
];

/// What changes for a kind of fault; what is not said stays as it is by
/// default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealingPolicy {
    /// Who decides.
    pub mode: Option<HealingMode>,
    /// Below this confidence, in percent, a person is asked.
    pub min_confidence: Option<u8>,
    /// How long the fault must last first, in seconds.
    pub after_secs: Option<u32>,
    /// How many times each action is tried…
    pub attempts: Option<u32>,
    /// …within this many seconds.
    pub within_secs: Option<u32>,
    /// How long between two tries, in seconds; doubled each time.
    pub wait_secs: Option<u32>,
}

/// Who decides of a repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealingMode {
    /// Nobody: HOSTRIX only alerts.
    Off,
    /// A person, each time.
    Ask,
    /// HOSTRIX by itself; what may lose data is asked all the same.
    Auto,
}

/// The cache of fetched repositories (`paths.data_dir/repos`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RepositoryCacheSettings {
    /// A repository no build has used for this many days is removed.
    pub keep_unused_days: u32,
    /// Past this size, in mebibytes, the least recently used go first.
    pub max_cache_mib: u64,
}

impl Default for RepositoryCacheSettings {
    fn default() -> Self {
        Self {
            keep_unused_days: 14,
            max_cache_mib: 10 * 1024,
        }
    }
}

/// How the journal is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Lines for people.
    #[default]
    Text,
    /// One JSON object per line.
    Json,
}

/// The journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    /// A filter such as `info` or `hostrix_deploy=debug,info`.
    pub level: String,
    /// Text or JSON.
    pub format: LogFormat,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            level: "info".into(),
            format: LogFormat::Text,
        }
    }
}

/// The GitHub App HOSTRIX acts as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GitHub {
    /// Where repositories are fetched from: `https://github.com`, a GitHub
    /// Enterprise Server, or a mirror (`file:///srv/git`):
    /// `<url>/<owner>/<name>.git`.
    pub url: String,
    /// Its API: `https://api.github.com`, or `https://<server>/api/v3`.
    pub api_url: String,
    /// The identifier of the App.
    pub app_id: Option<u64>,
    /// The file of its private key (PEM).
    pub private_key_path: Option<PathBuf>,
    /// The secret that signs its webhooks.
    pub webhook_secret: Option<Secret<String>>,
}

impl Default for GitHub {
    fn default() -> Self {
        Self {
            url: "https://github.com".to_owned(),
            api_url: "https://api.github.com".to_owned(),
            app_id: None,
            private_key_path: None,
            webhook_secret: None,
        }
    }
}

/// The provider people may sign in with, beside their password (OpenID
/// Connect: Google, GitLab, Keycloak, Microsoft Entra…). None without
/// `issuer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OidcSettings {
    /// Its issuer: `https://accounts.google.com`.
    pub issuer: Option<String>,
    /// What the button of the dashboard calls it.
    pub name: String,
    /// The identifier of HOSTRIX there.
    pub client_id: String,
    /// Its secret there. Better given as `HOSTRIX_OIDC__CLIENT_SECRET`.
    pub client_secret: Option<Secret<String>>,
    /// Whether an e-mail address counts when the provider does not say it
    /// verified it. Only for one that knows nobody but your people.
    pub trust_unverified_email: bool,
}

impl Default for OidcSettings {
    fn default() -> Self {
        Self {
            issuer: None,
            name: "SSO".to_owned(),
            client_id: String::new(),
            client_secret: None,
            trust_unverified_email: false,
        }
    }
}

/// Whether `url` is HTTPS, or plain HTTP to this server only (a test, a
/// local relay).
fn safe_url(url: &str) -> bool {
    url.starts_with("https://")
        || ["http://127.0.0.1", "http://localhost", "http://[::1]"]
            .iter()
            .any(|local| {
                url.strip_prefix(local)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            })
}

impl GitHub {
    /// Where git fetches `repository` from: `owner/name` on this GitHub, or
    /// the address of one that is elsewhere.
    pub fn clone_url(&self, repository: &str) -> String {
        let address = hostrix_core::repository::address(repository, &self.url);
        format!("{address}.git")
    }

    /// Whether the App is configured.
    pub fn is_configured(&self) -> bool {
        self.app_id.is_some() && self.private_key_path.is_some() && self.webhook_secret.is_some()
    }
}

/// The settings of the file in `.env` beside `path`, when there is one.
fn beside(path: Option<&Path>) -> HostrixResult<Option<(PathBuf, BTreeMap<String, String>)>> {
    let Some(file) = path.map(|p| p.with_extension("env")) else {
        return Ok(None);
    };
    let reading = || format!("reading {}", file.display());
    match std::fs::read_to_string(&file) {
        Ok(text) => {
            let given = parse_env(&text).with_context(reading)?;
            Ok(Some((file, given)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(reading),
    }
}

/// The settings given as variables to a server configured by `path`: those of
/// the file in `.env` beside it, and those of the process.
pub fn variables(path: Option<&Path>) -> HostrixResult<BTreeMap<String, String>> {
    let mut all = beside(path)?.map(|(_, given)| given).unwrap_or_default();
    all.extend(settings_vars(std::env::vars()));
    Ok(all)
}

impl HostrixConfig {
    /// Reads `path`, then the file of the same name in `.env` beside it when
    /// there is one, then the `HOSTRIX_*` variables of the process, then
    /// validates.
    pub fn load(path: Option<&Path>) -> HostrixResult<Self> {
        Self::load_with(path, &settings_vars(std::env::vars()))
    }

    /// Like [`HostrixConfig::load`], with the variables given.
    pub fn load_with(path: Option<&Path>, vars: &BTreeMap<String, String>) -> HostrixResult<Self> {
        let mut table = match path {
            Some(p) if p.exists() => {
                let text = std::fs::read_to_string(p)
                    .with_context(|| format!("reading {}", p.display()))?;
                parse_table(&text).with_context(|| format!("reading {}", p.display()))?
            }
            Some(p) => {
                return Err(HostrixError::Config(format!(
                    "the configuration file {} does not exist",
                    p.display()
                )));
            }
            None => toml::Table::new(),
        };
        if let Some((beside, given)) = beside(path)? {
            apply_env(&mut table, &given)
                .with_context(|| format!("reading {}", beside.display()))?;
        }
        apply_env(&mut table, vars)?;
        let config = from_table(table)?;
        config.validate()?;
        Ok(config)
    }

    /// Whether the applications need hostrix-agent: each run as a user of its
    /// own by systemd, or kept apart from each other.
    pub fn apps_need_agent(&self) -> bool {
        self.deployments.native_isolation == "systemd"
            || (self.firewall.enabled && self.network.between_apps == "restricted")
    }

    /// The name HOSTRIX publishes its own dashboard and API at, through its
    /// proxy: that of `api.public_url`, in `https://`, once there are
    /// certificates (`proxy.acme_email`, or the local authority); or its
    /// public IPv4 address, for a server without a name. None when
    /// another proxy does it (`api.trust_proxy`).
    pub fn home(&self) -> Option<String> {
        let url = self.api.public_url.as_deref()?;
        if !self.publishes() {
            return None;
        }
        let rest = url.strip_prefix("https://")?;
        let authority = rest.split(['/', '?', '#']).next()?;
        let host = authority
            .split_once(':')
            .map_or(authority, |(host, _)| host)
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if let Ok(address) = host.parse::<std::net::Ipv4Addr>() {
            // Its own authority certifies any; Let's Encrypt, those it reaches.
            let local = self.proxy.certificates == "local";
            return (local || hostrix_core::net::public(address.into())).then_some(host);
        }
        let name = host.contains('.')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
        name.then_some(host)
    }

    /// The address of [`HostrixConfig::home`] when it has no name.
    pub fn home_address(&self) -> Option<std::net::Ipv4Addr> {
        self.home()?.parse().ok()
    }

    /// Whether its proxy has certificates, and nothing else is in front.
    fn publishes(&self) -> bool {
        let certified = self.proxy.certificates == "local" || self.proxy.acme_email.is_some();
        certified && !self.api.trust_proxy
    }

    /// The name its proxy publishes the objects of the buckets at, as
    /// [`HostrixConfig::home`].
    pub fn objects_home(&self) -> Option<String> {
        let objects = &self.objects;
        let domain = objects.domain.clone().filter(|_| objects.enabled);
        domain.filter(|_| self.publishes())
    }

    /// Where the database is backed up, `None` when it is not.
    pub fn database_backup_dir(&self) -> Option<PathBuf> {
        self.database.backup.then(|| {
            self.database
                .backup_dir
                .clone()
                .unwrap_or_else(|| self.paths.backups().join("database"))
        })
    }

    /// Reads a configuration from TOML text, without the environment, then validates.
    pub fn from_toml_str(text: &str) -> HostrixResult<Self> {
        let config = from_table(parse_table(text)?)?;
        config.validate()?;
        Ok(config)
    }

    /// Every problem of the configuration, at once.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.paths.data_dir.is_absolute() {
            out.push(format!(
                "paths.data_dir must be an absolute path (it is `{}`)",
                self.paths.data_dir.display()
            ));
        }
        let p = &self.proxy;
        if p.http_port == p.https_port {
            out.push(format!(
                "proxy.http_port and proxy.https_port are both {}",
                p.http_port
            ));
        }
        if p.app_port_start == 0 || p.app_port_start > p.app_port_end {
            out.push(format!(
                "the ports of the applications go from proxy.app_port_start ({}) to proxy.app_port_end ({}): the start must be above 0 and not after the end",
                p.app_port_start, p.app_port_end
            ));
        }
        let app_ports = p.app_port_start..=p.app_port_end;
        for (name, port) in [
            ("proxy.http_port", p.http_port),
            ("proxy.https_port", p.https_port),
            ("api.listen", self.api.listen.port()),
        ] {
            if app_ports.contains(&port) {
                out.push(format!(
                    "{name} ({port}) is among the ports of the applications"
                ));
            }
        }
        if let Some(email) = &p.acme_email
            && !email.contains('@')
        {
            out.push(format!(
                "proxy.acme_email is not an e-mail address (`{email}`)"
            ));
        }
        let p = &self.proxy;
        for (name, value) in [
            ("proxy.max_body_mib", p.max_body_mib),
            ("proxy.max_connections", p.max_connections),
            ("proxy.header_timeout_secs", p.header_timeout_secs),
            ("proxy.upstream_timeout_secs", p.upstream_timeout_secs),
        ] {
            if value == 0 {
                out.push(format!("{name} must be at least 1"));
            }
        }
        let a = &self.alerts;
        for service in &a.push_services {
            let host = service.strip_prefix("*.").unwrap_or(service);
            let named = host.contains('.')
                && host.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                && host.bytes().any(|b| b.is_ascii_alphabetic());
            if !named || *service != service.to_lowercase() {
                out.push(format!(
                    "alerts.push_services: `{service}` is not the name of a push service \
                     (push.example.com, *.example.com)"
                ));
            }
        }
        for channel in &a.channels {
            match channel.kind.as_str() {
                "email" => {
                    if a.smtp.is_none() {
                        out.push(format!(
                            "alerts channel {}: e-mails need [alerts.smtp]",
                            channel.name
                        ));
                    }
                    if channel.to.is_empty() {
                        out.push(format!("alerts channel {}: nobody in `to`", channel.name));
                    }
                }
                "telegram" => {
                    let chat = channel.to.len() == 1 && !channel.to[0].trim().is_empty();
                    if !chat || channel.secret.is_none() {
                        out.push(format!(
                            "alerts channel {}: `secret` must be the token of the bot, and `to` \
                             the id of one chat",
                            channel.name
                        ));
                    }
                }
                "webhook" | "slack" | "discord" | "ntfy" => {
                    if !channel
                        .url
                        .as_deref()
                        .is_some_and(|u| u.starts_with("https://") || u.starts_with("http://"))
                    {
                        out.push(format!(
                            "alerts channel {}: `url` must be an http(s) address",
                            channel.name
                        ));
                    }
                }
                "plugin" => match &channel.plugin {
                    None => out.push(format!(
                        "alerts channel {}: `plugin` must say which plugin",
                        channel.name
                    )),
                    // Asked even when the plugins are off: turned on again,
                    // the channel must work.
                    Some(plugin) if self.plugins.publisher_of(plugin).is_none() => {
                        out.push(format!(
                            "alerts channel {}: no [[plugins.publishers]] has the plugin `{plugin}`",
                            channel.name
                        ));
                    }
                    Some(_) => {}
                },
                other => out.push(format!(
                    "alerts channel {}: `{other}` is not a kind of channel ({})",
                    channel.name,
                    CHANNEL_KINDS.join(", ")
                )),
            }
            if channel.plugin.is_some() && channel.kind != "plugin" {
                out.push(format!(
                    "alerts channel {}: `plugin` goes with kind = \"plugin\"",
                    channel.name
                ));
            }
        }
        self.plugins.problems(&mut out);
        if let Some(smtp) = &a.smtp
            && !matches!(smtp.security.as_str(), "starttls" | "tls" | "none")
        {
            out.push(format!(
                "alerts.smtp.security: `{}` is not starttls, tls or none",
                smtp.security
            ));
        }
        for rule in &a.rules {
            if !matches!(rule.min_severity.as_str(), "info" | "warning" | "critical") {
                out.push(format!(
                    "alerts rule: `{}` is not info, warning or critical",
                    rule.min_severity
                ));
            }
            for name in &rule.channels {
                if !a.channels.iter().any(|c| c.name == *name) {
                    out.push(format!("alerts rule: no channel is named `{name}`"));
                }
            }
        }
        for (i, t) in a.thresholds.iter().enumerate() {
            let named = format!("alerts threshold `{}`", t.name);
            if t.name.is_empty()
                || t.name.len() > 40
                || !t
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
            {
                out.push(format!(
                    "{named}: a name is 1 to 40 letters, digits and `-`"
                ));
            }
            if a.thresholds[..i].iter().any(|other| other.name == t.name) {
                out.push(format!("{named}: this name is used twice"));
            }
            let metrics: &[&str] = if t.on == "server" {
                &THRESHOLD_METRICS.0
            } else {
                &THRESHOLD_METRICS.1
            };
            if t.on.is_empty() {
                out.push(format!(
                    "{named}: `on` is server, apps or the name of an application"
                ));
            } else if !metrics.contains(&t.metric.as_str()) {
                out.push(format!(
                    "{named}: `{}` is not measured on `{}` (one of {})",
                    t.metric,
                    t.on,
                    metrics.join(", ")
                ));
            }
            let percent =
                t.metric.ends_with("_percent") && !(t.on != "server" && t.metric == "cpu_percent");
            if t.above == 0 || (percent && t.above > 100) {
                out.push(format!(
                    "{named}: `above` must be at least 1{} (it is {})",
                    if percent { " and at most 100" } else { "" },
                    t.above
                ));
            }
            if !(1..=1440).contains(&t.for_minutes) {
                out.push(format!(
                    "{named}: `for_minutes` must be from 1 to 1440 (it is {})",
                    t.for_minutes
                ));
            }
            if !matches!(t.severity.as_str(), "warning" | "critical") {
                out.push(format!(
                    "{named}: `{}` is not warning or critical",
                    t.severity
                ));
            }
        }
        self.backups.problems(&mut out);
        if self.storage.volume_quota_mib == 0 {
            out.push("storage.volume_quota_mib must be at least 1".into());
        }
        if self.storage.keep_deleted_days > 3650 {
            out.push("storage.keep_deleted_days must be at most 3650".into());
        }
        if !(1..=730).contains(&self.metrics.keep_days) {
            out.push(format!(
                "metrics.keep_days must be from 1 to 730 (it is {})",
                self.metrics.keep_days
            ));
        }
        let t = &self.tracing;
        if t.sample_percent > 100 {
            out.push(format!(
                "tracing.sample_percent must be from 0 to 100 (it is {})",
                t.sample_percent
            ));
        }
        if !(100..=1_000_000).contains(&t.keep) {
            out.push(format!(
                "tracing.keep must be from 100 to 1000000 (it is {})",
                t.keep
            ));
        }
        if !(1..=300).contains(&t.export_every_secs) {
            out.push(format!(
                "tracing.export_every_secs must be from 1 to 300 (it is {})",
                t.export_every_secs
            ));
        }
        let endpoint = t.otlp_endpoint.trim();
        let address = endpoint
            .strip_prefix("http://")
            .or_else(|| endpoint.strip_prefix("https://"));
        if !endpoint.is_empty()
            && address.is_none_or(|rest| rest.is_empty() || rest.contains(char::is_whitespace))
        {
            out.push(format!(
                "tracing.otlp_endpoint must be an http(s) address, as http://127.0.0.1:4318 (it is `{endpoint}`)"
            ));
        }
        let n = &self.network;
        if n.service_port_start > n.service_port_end {
            out.push(format!(
                "network.service_port_start ({}) is after network.service_port_end ({})",
                n.service_port_start, n.service_port_end
            ));
        }
        let services = n.service_port_start..=n.service_port_end;
        if services.contains(&self.proxy.app_port_start)
            || services.contains(&self.proxy.app_port_end)
        {
            out.push(
                "the service ports overlap the ports of the instances (proxy.app_port_*)".into(),
            );
        }
        for address in &n.listen {
            if address.parse::<std::net::IpAddr>().is_err() {
                out.push(format!("network.listen: `{address}` is not an IP address"));
            }
        }
        if !["open", "restricted"].contains(&n.between_apps.as_str()) {
            out.push(format!(
                "network.between_apps ({:?}) is open or restricted",
                n.between_apps
            ));
        }
        let copies = &self.copies;
        let named = self.backups.every_destination();
        for to in &copies.to {
            if !named.iter().any(|destination| destination.name == *to) {
                out.push(format!(
                    "copies.to: `{to}` is not a destination of the backups (folder, bucket, or the name of one of backups.destinations)"
                ));
            }
        }
        if copies.buckets_every_minutes == 0 || copies.disks_every_hours == 0 || copies.keep == 0 {
            out.push(
                "copies: buckets_every_minutes, disks_every_hours and keep are at least 1".into(),
            );
        }
        let o = &self.objects;
        if o.enabled {
            if !(1..=3650).contains(&o.check_days) {
                out.push("objects.check_days is between 1 and 3650".into());
            }
            if self.quorum.listen.is_some() {
                out.push(
                    "objects.enabled and [quorum] do not go together yet: the files of the buckets are on one server only"
                        .into(),
                );
            }
            if o.listen == self.api.listen {
                out.push("objects.listen is the address of the API: take another port".into());
            }
            if let Some(domain) = &o.domain {
                let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
                let name = domain.split('.').count() > 1
                    && domain
                        .split('.')
                        .all(|part| !part.is_empty() && part.chars().all(word));
                if !name {
                    out.push(format!(
                        "objects.domain ({domain}) is a name alone, in lower case: s3.example.com"
                    ));
                }
                if self.home().as_ref() == Some(domain) {
                    out.push("objects.domain is that of api.public_url: take another name".into());
                }
                if !self.publishes() && !self.api.trust_proxy {
                    out.push(
                        "objects.domain is published in HTTPS: it needs proxy.acme_email (or proxy.certificates = \"local\")"
                            .into(),
                    );
                }
            }
        }
        let c = &self.compute;
        if c.enabled {
            let here = c.cpus > 0 || c.providers.is_empty();
            if here && (c.cpus == 0 || c.memory_mib < 256 || c.disk_mib < 1024) {
                out.push(
                    "[compute] gives too little for a machine: cpus = 1, memory_mib = 256 and disk_mib = 1024 at least"
                        .into(),
                );
            }
            let (from, to) = (c.ssh_port_start, c.ssh_port_end);
            if from < 1024 || from > to {
                out.push(format!(
                    "the SSH of the machines goes from compute.ssh_port_start ({from}) to compute.ssh_port_end ({to}): the start must be 1024 at least and not after the end"
                ));
            }
            for (name, start, end) in [
                ("proxy.app_port_*", p.app_port_start, p.app_port_end),
                (
                    "network.service_port_*",
                    n.service_port_start,
                    n.service_port_end,
                ),
            ] {
                if from <= end && start <= to {
                    out.push(format!("compute.ssh_port_* overlaps {name}"));
                }
            }
            for entrance in &c.entrances {
                if let Err(error) = entrance.parse::<hostrix_contracts::cloud::Opening>() {
                    out.push(format!("compute.entrances: {error}"));
                }
            }
            if c.vpn.is_some() && c.vpn_port().is_none() {
                out.push(
                    "compute.vpn is a name or an address, and a port (`cloud.example.com:51820`)"
                        .into(),
                );
            }
            for (name, provider) in &c.providers {
                let at = format!("compute.providers.{name}");
                let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
                if name.is_empty() || name.len() > 32 || !name.bytes().all(word) {
                    out.push(format!(
                        "{at}: its name has lower-case letters, digits and dashes, 32 at most"
                    ));
                }
                let token = provider.token.expose();
                if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                    out.push(format!("{at}.token is not a token"));
                }
                if provider.location.is_empty() {
                    out.push(format!("{at}.location says where its servers are"));
                }
                if !["x86_64", "aarch64"].contains(&provider.arch.as_str()) {
                    out.push(format!("{at}.arch is x86_64 or aarch64"));
                }
                if provider.cpus == 0 || provider.memory_mib < 256 || provider.disk_mib < 1024 {
                    out.push(format!(
                        "{at} allows too little for a machine: cpus = 1, memory_mib = 256 and disk_mib = 1024 at least"
                    ));
                }
            }
        }
        let d = &self.databases;
        if d.enabled {
            if d.cpus == 0 || d.memory_mib < 64 || d.disk_mib < 256 {
                out.push(
                    "[databases] gives too little for a database: cpus = 1, memory_mib = 64 and disk_mib = 256 at least"
                        .into(),
                );
            }
            if !(1..=365).contains(&d.keep_days) {
                out.push("databases.keep_days is from 1 to 365".into());
            }
            let (from, to) = (d.port_start, d.port_end);
            if from < 1024 || from > to {
                out.push(format!(
                    "the databases listen from databases.port_start ({from}) to databases.port_end ({to}): the start must be 1024 at least and not after the end"
                ));
            }
            for (name, start, end) in [
                ("proxy.app_port_*", p.app_port_start, p.app_port_end),
                (
                    "network.service_port_*",
                    n.service_port_start,
                    n.service_port_end,
                ),
                ("compute.ssh_port_*", c.ssh_port_start, c.ssh_port_end),
            ] {
                if from <= end && start <= to {
                    out.push(format!("databases.port_* overlaps {name}"));
                }
            }
        }
        let f = &self.firewall;
        if f.confirm_secs > 3600 {
            out.push(format!(
                "firewall.confirm_secs ({}) is at most 3600: rules nobody confirms must not stay an hour",
                f.confirm_secs
            ));
        }
        if f.ssh_ports.is_empty() {
            out.push("firewall.ssh_ports is empty: SSH would be closed".into());
        }
        if f.ssh_ports
            .iter()
            .chain(&f.open_tcp)
            .chain(&f.open_udp)
            .any(|p| *p == 0)
        {
            out.push("firewall: port 0 cannot be opened".into());
        }
        for network in &f.trusted {
            if !is_network(network) {
                out.push(format!(
                    "firewall.trusted: `{network}` is not an address or a network"
                ));
            }
        }
        if f.ssh_connections_per_minute == 0 || f.ban_after_failures == 0 {
            out.push(
                "firewall.ssh_connections_per_minute and firewall.ban_after_failures must be at least 1"
                    .into(),
            );
        }
        if f.ban_secs == 0 || f.ban_secs > f.max_ban_secs || f.failure_window_secs == 0 {
            out.push(
                "firewall: ban_secs and failure_window_secs must be at least 1, ban_secs at most max_ban_secs"
                    .into(),
            );
        }
        if self.builds.disk_mib < 100
            || self.builds.memory_mib < 64
            || self.builds.cpu_millis == Some(0)
        {
            out.push(
                "builds: disk_mib at least 100, memory_mib at least 64, cpu_millis at least 1"
                    .into(),
            );
        }
        if !matches!(self.builds.network.as_str(), "open" | "none") {
            out.push(format!(
                "builds.network is `{}`: `open` or `none`",
                self.builds.network
            ));
        }
        if !matches!(self.proxy.certificates.as_str(), "acme" | "local") {
            out.push(format!(
                "proxy.certificates is `{}`: `acme` or `local`",
                self.proxy.certificates
            ));
        }
        if !safe_url(&self.github.url) && !self.github.url.starts_with("file:///") {
            out.push(format!(
                "github.url `{}`: https://, or file:/// for a mirror on this server",
                self.github.url
            ));
        }
        if !safe_url(&self.github.api_url) {
            out.push(format!(
                "github.api_url `{}`: https://",
                self.github.api_url
            ));
        }
        if self
            .backups
            .passphrase
            .as_ref()
            .is_some_and(|p| p.expose().chars().count() < 12)
        {
            out.push("backups.passphrase must have 12 characters or more".into());
        }
        if !self.runtimes.rythme_facile_url.starts_with("https://") {
            out.push("runtimes.rythme_facile_url must start with https://".into());
        }
        let u = &self.updates;
        if u.url.trim().is_empty() || u.check_every_hours == 0 || u.health_timeout_secs < 5 {
            out.push(
                "updates: url must be given, check_every_hours at least 1, health_timeout_secs at least 5"
                    .into(),
            );
        }
        if u.node_timeout_secs < 30 {
            out.push("updates.node_timeout_secs must be at least 30".into());
        }
        for key in &u.public_keys {
            if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                out.push(format!(
                    "updates.public_keys: `{key}` is not a public key (64 hexadecimal digits)"
                ));
            }
        }
        if u.auto && u.public_keys.is_empty() {
            out.push(
                "updates.auto needs updates.public_keys: nothing is installed alone without its signature checked"
                    .into(),
            );
        }
        for address in &self.domains.server_addresses {
            if address.parse::<std::net::IpAddr>().is_err() {
                out.push(format!(
                    "domains.server_addresses: `{address}` is not an IP address"
                ));
            }
        }
        if let Some(base) = &self.domains.base {
            let labels: Vec<&str> = base.split('.').collect();
            if labels.len() < 2
                || labels.iter().any(|l| {
                    l.is_empty() || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                })
            {
                out.push(format!(
                    "domains.base is not a domain name (`{base}`), like `apps.example.com`"
                ));
            }
        }
        if self.repositories.keep_unused_days == 0 {
            out.push("repositories.keep_unused_days must be at least 1".into());
        }
        if self.repositories.max_cache_mib == 0 {
            out.push("repositories.max_cache_mib must be at least 1".into());
        }
        if self.database.cache_mb < 8 {
            out.push("database.cache_mb must be at least 8".into());
        }
        if let Some(key) = &self.database.encryption_key
            && key.expose().trim().chars().count() < 16
        {
            out.push(
                "database.encryption_key is too short: 64 hex digits (openssl rand -hex 32) or a passphrase of 16 characters or more"
                    .into(),
            );
        }
        if self.database.snapshot_every_minutes == 0 {
            out.push("database.snapshot_every_minutes must be at least 1".into());
        }
        if self.database.keep_snapshots == 0 {
            out.push("database.keep_snapshots must be at least 1".into());
        }
        if let Some(dir) = &self.database.backup_dir
            && !dir.is_absolute()
        {
            out.push(format!(
                "database.backup_dir must be an absolute path (it is `{}`)",
                dir.display()
            ));
        }
        if self.database.restore_required && !self.database.backup {
            out.push("database.restore_required needs database.backup".into());
        }
        if !["process", "systemd"].contains(&self.deployments.native_isolation.as_str()) {
            out.push(format!(
                "deployments.native_isolation ({:?}) is process or systemd",
                self.deployments.native_isolation
            ));
        }
        if self.keys.keep_retired_days == 0 {
            out.push("keys.keep_retired_days must be at least 1".into());
        }
        if !["off", "osv"].contains(&self.security.vulnerabilities.as_str()) {
            out.push(format!(
                "security.vulnerabilities ({:?}) is off or osv",
                self.security.vulnerabilities
            ));
        }
        if !self.security.osv_url.starts_with("https://") {
            out.push("security.osv_url must start with https://".into());
        }
        for role in &self.compliance.second_factor {
            if !ROLES.contains(&role.as_str()) {
                out.push(format!(
                    "compliance.second_factor: {role:?} is not a role ({})",
                    ROLES.join(", ")
                ));
            }
        }
        if self.compliance.token_days == Some(0) || self.compliance.backup_hours == Some(0) {
            out.push("compliance.token_days and backup_hours must be at least 1".into());
        }
        if let Some(rating) = &self.compliance.vulnerabilities
            && !ALERT_FROM.contains(&rating.as_str())
        {
            out.push(format!(
                "compliance.vulnerabilities ({rating:?}) is one of: {}",
                ALERT_FROM.join(", ")
            ));
        }
        if self.compliance.block && self.compliance.vulnerabilities.is_none() {
            out.push("compliance.block needs compliance.vulnerabilities".into());
        }
        if let Some(url) = &self.audit.forward_url
            && !url.starts_with("https://")
        {
            out.push("audit.forward_url must start with https://".into());
        }
        if self.audit.forward_url.is_none() && self.audit.authorization_file.is_some() {
            out.push("audit.authorization_file needs audit.forward_url".into());
        }
        if !ALERT_FROM.contains(&self.security.alert_from.as_str()) {
            out.push(format!(
                "security.alert_from ({:?}) is one of: {}",
                self.security.alert_from,
                ALERT_FROM.join(", ")
            ));
        }
        if self.healing.answer_hours == 0 {
            out.push("healing.answer_hours must be at least 1".into());
        }
        if !(1..=90).contains(&self.healing.advice_days) {
            out.push("healing.advice_days: from 1 to 90".into());
        }
        for (fault, policy) in &self.healing.policy {
            if !HEALING_FAULTS.contains(&fault.as_str()) {
                out.push(format!(
                    "healing.policy.{fault}: not a kind of fault ({})",
                    HEALING_FAULTS.join(", ")
                ));
            }
            if policy.min_confidence.is_some_and(|c| c > 100) {
                out.push(format!(
                    "healing.policy.{fault}.min_confidence: at most 100"
                ));
            }
            if policy.attempts == Some(0) {
                out.push(format!(
                    "healing.policy.{fault}.attempts must be at least 1 (mode = \"off\" for none)"
                ));
            }
        }
        if self.autoscaling.every_secs < 5 {
            out.push("autoscaling.every_secs must be at least 5".into());
        }
        if self.autoscaling.max_instances == 0 {
            out.push("autoscaling.max_instances must be at least 1".into());
        }
        if self.cluster.enabled && self.cluster.listen.is_none() && self.home().is_none() {
            out.push(
                "cluster.enabled: the nodes join at the https:// address of HOSTRIX \
                 (api.public_url, with certificates), and it has none: set it, or cluster.listen"
                    .into(),
            );
        }
        if self.cluster.heartbeat_timeout_secs < 5 {
            out.push("cluster.heartbeat_timeout_secs must be at least 5".into());
        }
        if self.region.enrollment.is_some() != self.region.control.is_some() {
            out.push("region.enrollment and region.control go together".into());
        }
        if let Some(control) = &self.region.control
            && !control.split(',').all(|one| is_address(one.trim()))
        {
            out.push(
                "region.control is a name and a port, as cloud.example.com:7443 (or several, \
                 separated by commas)"
                    .into(),
            );
        }
        if self.quorum.listen.is_some() {
            if self.quorum.name.is_empty() {
                out.push("quorum.name is needed with quorum.listen, as cloud-1".into());
            }
            if !is_address(&self.quorum.address) {
                out.push(
                    "quorum.address is a name and a port the other servers reach, as \
                     cloud-1.example.com:7444"
                        .into(),
                );
            }
        } else if self.quorum != QuorumSettings::default() {
            out.push("quorum.listen is needed with the rest of [quorum]".into());
        }
        if self.deployments.blue_green_keep_mins == 0 {
            out.push("deployments.blue_green_keep_mins must be at least 1".into());
        }
        if (1..30).contains(&self.deployments.look_every_secs) {
            out.push("deployments.look_every_secs must be 0 (never) or at least 30".into());
        }
        if self.deployments.preview_ttl_hours == 0 {
            out.push("deployments.preview_ttl_hours must be at least 1".into());
        }
        if self.deployments.artifacts_kept == 0 {
            out.push("deployments.artifacts_kept must be at least 1".into());
        }
        if self.builds.max_parallel == 0 {
            out.push("builds.max_parallel must be at least 1".into());
        }
        if self.builds.timeout_secs < 10 {
            out.push("builds.timeout_secs must be at least 10 seconds".into());
        }
        if self.builds.memory_mib < 256 {
            out.push("builds.memory_mib must be at least 256".into());
        }
        if self.log.level.trim().is_empty() {
            out.push("log.level is empty (for example `info`)".into());
        }
        let gh = &self.github;
        let set = [
            gh.app_id.is_some(),
            gh.private_key_path.is_some(),
            gh.webhook_secret.is_some(),
        ];
        if set.iter().any(|s| *s) && !set.iter().all(|s| *s) {
            out.push(
                "the GitHub App needs github.app_id, github.private_key_path and github.webhook_secret together"
                    .into(),
            );
        }
        if let Some(issuer) = &self.oidc.issuer {
            if !safe_url(issuer) {
                out.push(format!("oidc.issuer `{issuer}`: https://"));
            }
            if self.oidc.client_id.trim().is_empty() {
                out.push("oidc.client_id is missing: the provider gives it".into());
            }
            if !self.api.public_url.as_deref().is_some_and(safe_url) {
                out.push(
                    "oidc needs api.public_url, in https://: the provider sends people back there"
                        .into(),
                );
            }
            if !(1..=40).contains(&self.oidc.name.trim().chars().count()) {
                out.push("oidc.name: 1 to 40 characters".into());
            }
        }
        if let Some(url) = &self.api.public_url
            && !url.starts_with("https://")
            && !url.starts_with("http://")
        {
            out.push(format!(
                "api.public_url must start with https:// (it is `{url}`)"
            ));
        }
        if self.api.rate_limit_per_second == 0 {
            out.push("api.rate_limit_per_second must be at least 1".into());
        }
        if self.api.rate_limit_burst < self.api.rate_limit_per_second {
            out.push(format!(
                "api.rate_limit_burst must be at least api.rate_limit_per_second ({})",
                self.api.rate_limit_per_second
            ));
        }
        out
    }

    /// Fails with every problem of the configuration, one per line.
    pub fn validate(&self) -> HostrixResult<()> {
        let problems = self.problems();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(HostrixError::Config(format!(
                "{} problem(s) in the configuration:\n- {}",
                problems.len(),
                problems.join("\n- ")
            )))
        }
    }

    /// The configuration as TOML (secrets written `[redacted]`).
    pub fn to_toml(&self) -> HostrixResult<String> {
        toml::to_string_pretty(self).map_err(|e| HostrixError::other(e.to_string()))
    }
}

fn parse_table(text: &str) -> HostrixResult<toml::Table> {
    text.parse::<toml::Table>()
        .map_err(|e| HostrixError::Config(e.to_string()))
}

fn from_table(table: toml::Table) -> HostrixResult<HostrixConfig> {
    toml::Value::Table(table)
        .try_into()
        .map_err(|e: toml::de::Error| HostrixError::Config(e.to_string()))
}

/// The settings of a `.env` file: `HOSTRIX_SECTION__KEY=value` on each line,
/// but the empty ones and those that start with `#`. An error says the line,
/// never what it holds: it may be a secret.
fn parse_env(text: &str) -> HostrixResult<BTreeMap<String, String>> {
    let mut vars = BTreeMap::new();
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let wrong = |why: &str| HostrixError::Config(format!("line {}: {why}", at + 1));
        let (name, value) = line
            .split_once('=')
            .map(|(name, value)| (name.trim(), value.trim()))
            .filter(|(name, _)| name.starts_with(ENV_PREFIX) && name.contains("__"))
            .ok_or_else(|| wrong("write HOSTRIX_SECTION__KEY=value"))?;
        if vars.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err(wrong("this setting is given twice"));
        }
    }
    Ok(vars)
}

/// `HOSTRIX_SECTION__KEY=value` sets `key` in `[section]`; the value is read as
/// TOML when it can be (`8080`, `true`, `["a"]`), as text otherwise. What a
/// plugin is given is always text: a secret made of digits stays as it is.
fn apply_env(table: &mut toml::Table, vars: &BTreeMap<String, String>) -> HostrixResult<()> {
    for (name, raw) in vars {
        let Some(path) = name.strip_prefix(ENV_PREFIX) else {
            continue;
        };
        let keys: Vec<String> = path.split("__").map(str::to_ascii_lowercase).collect();
        if keys.iter().any(String::is_empty) {
            return Err(HostrixError::Config(format!(
                "{name}: write HOSTRIX_SECTION__KEY, with two underscores between section and key"
            )));
        }
        let text_only = matches!(keys.as_slice(), [plugins, given, _, _, _] if plugins == "plugins" && given == "given");
        let value = format!("v = {raw}")
            .parse::<toml::Table>()
            .ok()
            .and_then(|mut t| t.remove("v"))
            .filter(|v| v.is_str() || !text_only)
            .unwrap_or_else(|| toml::Value::String(raw.clone()));
        let (last, sections) = keys
            .split_last()
            .ok_or_else(|| HostrixError::Config(format!("{name}: no key")))?;
        let mut current = &mut *table;
        for section in sections {
            let entry = current
                .entry(section.clone())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            current = entry.as_table_mut().ok_or_else(|| {
                HostrixError::Config(format!("{name}: `{section}` is not a section"))
            })?;
        }
        current.insert(last.clone(), value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_buckets_have_a_name_of_their_own_in_https() {
        let with = |more: &str| {
            HostrixConfig::from_toml_str(&format!("[objects]\nenabled = true\n{more}"))
        };
        let config = with("").unwrap();
        assert_eq!(config.objects.url(), "http://127.0.0.1:9000");
        assert_eq!(config.objects_home(), None);
        let mail = "[proxy]\nacme_email = \"me@example.com\"\n";
        let named = format!("domain = \"s3.example.com\"\n{mail}");
        let config = with(&named).unwrap();
        assert_eq!(config.objects.url(), "https://s3.example.com");
        assert_eq!(config.objects_home().as_deref(), Some("s3.example.com"));
        // Another proxy publishes them.
        let config = with(&format!("{named}[api]\ntrust_proxy = true\n")).unwrap();
        assert_eq!(config.objects_home(), None);
        assert_eq!(config.objects.url(), "https://s3.example.com");
        let same = "[api]\npublic_url = \"https://s3.example.com\"\n";
        for (bad, why) in [
            (named.replace(mail, ""), "needs proxy.acme_email"),
            (
                named.replace("s3.example", "https://s3.example"),
                "a name alone",
            ),
            (format!("{named}{same}"), "take another name"),
            ("listen = \"127.0.0.1:7070\"".into(), "take another port"),
            ("check_days = 0".into(), "check_days"),
            (
                "[quorum]\nlisten = \"0.0.0.0:7444\"\nname = \"a\"\naddress = \"a.example:7444\""
                    .into(),
                "do not go together",
            ),
        ] {
            let error = with(&bad).unwrap_err().to_string();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn machines_are_here_or_at_a_provider() {
        let read = |text: &str, token: &str| {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("hostrix.toml");
            std::fs::write(&file, text).unwrap();
            let given = vars(&[("HOSTRIX_COMPUTE__PROVIDERS__CLOUD__TOKEN", token)]);
            let config = HostrixConfig::load_with(Some(&file), &given)?;
            config.validate().map(|()| config)
        };
        let provider = "[compute]\nenabled = true\ncpus = 0\n[compute.providers.cloud]\n\
            kind = \"hetzner\"\nlocation = \"fsn1\"\ncpus = 8\nmemory_mib = 16384\ndisk_mib = 163840\n";
        let config = read(provider, "a-token-of-the-tests").unwrap();
        let cloud = &config.compute.providers["cloud"];
        assert_eq!(cloud.kind, ProviderKind::Hetzner);
        assert_eq!(cloud.arch, "x86_64");
        assert_eq!(cloud.token.expose(), "a-token-of-the-tests");
        assert!(!format!("{config:?}").contains("a-token-of-the-tests"));
        let refused = |text: &str, token: &str, why: &str| {
            let error = read(text, token).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        };
        refused(provider, " ", "token is not a token");
        let nothing = provider.replace("cpus = 8", "cpus = 0");
        refused(&nothing, "token", "allows too little");
        refused(&provider.replace("fsn1", ""), "token", "location");
        refused(&provider.replace("hetzner", "moon"), "token", "moon");
        let alone = "[compute]\nenabled = true\ncpus = 0\n";
        let config = toml::from_str::<HostrixConfig>(alone).unwrap();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("too little"), "{error}");
        let ports = "[compute]\nenabled = true\nssh_port_start = 80\n";
        let config = toml::from_str::<HostrixConfig>(ports).unwrap();
        assert!(config.validate().unwrap_err().to_string().contains("1024"));
    }

    #[test]
    fn databases_have_room_and_ports_of_their_own() {
        let said = |text: &str| {
            let text = format!("[databases]\nenabled = true\n{text}");
            let config = toml::from_str::<HostrixConfig>(&text).unwrap();
            config.validate().err().map(|error| error.to_string())
        };
        assert_eq!(said(""), None);
        for (wrong, why) in [
            ("memory_mib = 1", "too little"),
            ("keep_days = 0", "365"),
            ("port_start = 80", "1024"),
            ("port_start = 40500", "overlaps"),
        ] {
            assert!(said(wrong).unwrap().contains(why), "{wrong}");
        }
    }

    #[test]
    fn secrets_are_read_in_the_file_beside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hostrix.toml");
        let beside = dir.path().join("hostrix.env");
        std::fs::write(&file, "[builds]\nmax_parallel = 2\n").unwrap();
        let load = |vars: &[(&str, &str)]| HostrixConfig::load_with(Some(&file), &self::vars(vars));
        assert_eq!(load(&[]).unwrap().builds.max_parallel, 2);
        std::fs::write(
            &beside,
            "# The secrets\n\nHOSTRIX_BUILDS__MAX_PARALLEL=3\n\
             HOSTRIX_PLUGINS__GIVEN__MY-PAGER__SECRETS__TOKEN = a=b=1234 \n",
        )
        .unwrap();
        let config = load(&[]).unwrap();
        assert_eq!(config.builds.max_parallel, 3);
        let token = &config.plugins.given["my-pager"].secrets["token"];
        assert_eq!(token.expose(), "a=b=1234");
        // The variables of the process come after.
        let config = load(&[("HOSTRIX_BUILDS__MAX_PARALLEL", "4")]).unwrap();
        assert_eq!(config.builds.max_parallel, 4);
        for (text, line) in [
            ("\nTOKEN=s3cret-value", "line 2"),
            ("s3cret-value", "line 1"),
            (
                "HOSTRIX_API__LISTEN=a\nHOSTRIX_API__LISTEN=s3cret-value",
                "line 2",
            ),
        ] {
            std::fs::write(&beside, text).unwrap();
            let error = load(&[]).unwrap_err().to_string();
            assert!(error.contains("hostrix.env"), "{error}");
            assert!(error.contains(line), "{error}");
            assert!(!error.contains("s3cret"), "{error}");
        }
    }

    #[test]
    fn empty_is_valid_and_complete() {
        let config = HostrixConfig::from_toml_str("").unwrap();
        assert_eq!(config, HostrixConfig::default());
        assert_eq!(config.api.listen.to_string(), "127.0.0.1:7070");
        assert_eq!(
            config.paths.database(),
            PathBuf::from("/var/lib/hostrix/db")
        );
    }

    #[test]
    fn the_environment_wins_over_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hostrix.toml");
        std::fs::write(
            &file,
            "[builds]\nmax_parallel = 4\n[log]\nlevel = \"debug\"\n",
        )
        .unwrap();
        let config = HostrixConfig::load_with(
            Some(&file),
            &vars(&[
                ("HOSTRIX_BUILDS__MAX_PARALLEL", "8"),
                ("HOSTRIX_DEPLOYMENTS__AUTO_ROLLBACK", "false"),
                ("HOSTRIX_LOG__FORMAT", "json"),
                ("HOSTRIX_API__LISTEN", "0.0.0.0:9000"),
            ]),
        )
        .unwrap();
        assert_eq!(config.builds.max_parallel, 8);
        assert!(!config.deployments.auto_rollback);
        assert_eq!(config.log.level, "debug");
        assert_eq!(config.log.format, LogFormat::Json);
        assert_eq!(config.api.listen.port(), 9000);
    }

    #[test]
    fn every_problem_is_listed() {
        let err = HostrixConfig::from_toml_str(
            "[paths]\ndata_dir = \"relative\"\n[proxy]\nhttp_port = 41000\nacme_email = \"nobody\"\n[builds]\nmax_parallel = 0\n[deployments]\nartifacts_kept = 0\n[github]\napp_id = 12\n",
        )
        .unwrap_err();
        let text = err.to_string();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(text.contains("6 problem(s)"), "{text}");
        assert!(text.contains("deployments.artifacts_kept"), "{text}");
        assert!(text.contains("paths.data_dir"));
        assert!(text.contains("proxy.http_port (41000)"));
        assert!(text.contains("acme_email"));
        assert!(text.contains("max_parallel"));
        assert!(text.contains("github.webhook_secret together"));
    }

    #[test]
    fn unknown_settings_and_bad_values_are_refused() {
        assert!(HostrixConfig::from_toml_str("[api]\nlisen = \"x\"").is_err());
        assert!(HostrixConfig::from_toml_str("[proxy]\nhttp_port = \"eighty\"").is_err());
        let err =
            HostrixConfig::load_with(None, &vars(&[("HOSTRIX_API_LISTEN", "x")])).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
        assert!(HostrixConfig::load_with(Some(Path::new("/nope.toml")), &vars(&[])).is_err());
    }

    #[test]
    fn the_backup_goes_to_the_data_dir_or_elsewhere() {
        let config = HostrixConfig::default();
        assert_eq!(
            config.database_backup_dir(),
            Some(config.paths.data_dir.join("backups/database"))
        );
        let config =
            HostrixConfig::from_toml_str("[database]\nbackup_dir = \"/mnt/backup/hostrix\"")
                .unwrap();
        assert_eq!(
            config.database_backup_dir(),
            Some(PathBuf::from("/mnt/backup/hostrix"))
        );
        let config = HostrixConfig::from_toml_str("[database]\nbackup = false").unwrap();
        assert_eq!(config.database_backup_dir(), None);
        let err = HostrixConfig::from_toml_str(
            "[database]\nbackup = false\nrestore_required = true\nkeep_snapshots = 0\nsnapshot_every_minutes = 0\nbackup_dir = \"rel\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("4 problem(s)"), "{err}");
        for part in [
            "restore_required needs",
            "keep_snapshots",
            "snapshot_every_minutes",
            "backup_dir must be",
        ] {
            assert!(err.contains(part), "{part}: {err}");
        }
    }

    #[test]
    fn the_domains_are_checked() {
        let config = HostrixConfig::from_toml_str(
            "[domains]\nbase = \"apps.example.com\"\nserver_addresses = [\"203.0.113.7\", \"2001:db8::7\"]",
        )
        .unwrap();
        assert_eq!(config.domains.base.as_deref(), Some("apps.example.com"));
        assert_eq!(config.domains.server_addresses.len(), 2);
        let err = HostrixConfig::from_toml_str(
            "[domains]\nbase = \"nodot\"\nserver_addresses = [\"203.0.113.300\"]",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("2 problem(s)"), "{err}");
        assert!(
            err.contains("`203.0.113.300` is not an IP address"),
            "{err}"
        );
        assert!(err.contains("domains.base is not a domain name"), "{err}");
    }

    #[test]
    fn the_backups_are_checked() {
        let config = HostrixConfig::default();
        assert!(!config.backups.is_configured());
        let config = HostrixConfig::from_toml_str(
            "[backups]\ndir = \"/mnt/disk2/hostrix\"\n[backups.s3]\nendpoint = \"https://acc.r2.cloudflarestorage.com\"\nbucket = \"backups\"\naccess_key_id = \"id\"\nsecret_access_key = \"secret\"",
        )
        .unwrap();
        assert!(config.backups.is_configured());
        assert_eq!(config.backups.s3.as_ref().unwrap().region, "auto");
        assert!(!format!("{config:?}").contains("\"secret\""));
        let err = HostrixConfig::from_toml_str(
            "[backups]\nevery_hours = 0\nkeep = 0\ndir = \"rel\"\n[backups.s3]\nendpoint = \"r2\"\nbucket = \"b\"\naccess_key_id = \"i\"\nsecret_access_key = \"s\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("4 problem(s)"), "{err}");
    }

    #[test]
    fn the_copies_go_where_the_backups_do() {
        let read = |more: &str| {
            HostrixConfig::from_toml_str(&format!("[backups]\ndir = \"/mnt/b\"\n[copies]\n{more}"))
        };
        let config = read("to = [\"folder\"]").unwrap();
        assert_eq!(config.copies.buckets_every_minutes, 15);
        for (more, why) in [
            ("to = [\"offsite\"]", "not a destination"),
            ("keep = 0", "at least 1"),
            ("disks_every_hours = 0", "at least 1"),
        ] {
            let error = read(more).unwrap_err().to_string();
            assert!(error.contains(why), "{more}: {error}");
        }
    }

    #[test]
    fn the_backups_go_to_several_named_destinations() {
        let config = HostrixConfig::from_toml_str(
            "[backups]\ndir = \"/mnt/disk2\"\nkeep_weekly = 4\n[[backups.destinations]]\nname = \"offsite\"\ndir = \"/mnt/nas\"",
        )
        .unwrap();
        let names: Vec<String> = config
            .backups
            .every_destination()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["folder", "offsite"]);
        // One of them alone is a destination.
        let config = HostrixConfig::from_toml_str(
            "[[backups.destinations]]\nname = \"nas\"\ndir = \"/mnt/nas\"",
        )
        .unwrap();
        assert!(config.backups.is_configured());
        // Each says its country, the first ones together.
        let config = HostrixConfig::from_toml_str(
            "[backups]\ndir = \"/mnt/disk2\"\ncountry = \"FR\"\n[[backups.destinations]]\nname = \"offsite\"\ndir = \"/mnt/nas\"\ncountry = \"DE\"",
        )
        .unwrap();
        let said = config.backups.every_destination();
        let said: Vec<_> = said.iter().map(|d| d.country.as_deref()).collect();
        assert_eq!(said, [Some("FR"), Some("DE")]);
        let err = HostrixConfig::from_toml_str("[backups]\ndir = \"/mnt/a\"\ncountry = \"fr\"")
            .unwrap_err();
        assert!(err.to_string().contains("two capital letters"), "{err}");
        // A name taken, a bad one, neither a folder nor a bucket.
        let err = HostrixConfig::from_toml_str(
            "[backups]\ndir = \"/mnt/a\"\n[[backups.destinations]]\nname = \"folder\"\ndir = \"/mnt/b\"\n[[backups.destinations]]\nname = \"My NAS\"\ndir = \"/mnt/c\"\n[[backups.destinations]]\nname = \"empty\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("3 problem(s)"), "{err}");
    }

    #[test]
    fn the_push_services_are_names() {
        assert!(HostrixConfig::default().alerts.push);
        let read = |services: &str| {
            HostrixConfig::from_toml_str(&format!("[alerts]\npush_services = [{services}]"))
        };
        assert!(read("\"push.example.com\", \"*.example.com\"").is_ok());
        for bad in [
            "*",
            "*.",
            "10.0.0.1",
            "localhost",
            "https://push.example.com",
            "Push.example.com",
            "a..b",
        ] {
            assert!(read(&format!("\"{bad}\"")).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_alerts_are_checked() {
        let config = HostrixConfig::from_toml_str(
            "[alerts]\nserver_name = \"vps-1\"\n[alerts.smtp]\nhost = \"smtp.example.com\"\nfrom = \"hostrix@example.com\"\npassword = \"pw\"\n[[alerts.channels]]\nname = \"ops\"\nkind = \"email\"\nto = [\"ops@example.com\"]\n[[alerts.channels]]\nname = \"chat\"\nkind = \"slack\"\nurl = \"https://hooks.slack.com/x\"\n[[alerts.rules]]\nmin_severity = \"critical\"\nchannels = [\"ops\"]",
        )
        .unwrap();
        assert_eq!(config.alerts.smtp.as_ref().unwrap().port, 587);
        assert_eq!(config.alerts.channels.len(), 2);
        let err = HostrixConfig::from_toml_str(
            "[[alerts.channels]]\nname = \"a\"\nkind = \"email\"\n[[alerts.channels]]\nname = \"b\"\nkind = \"sms\"\n[[alerts.rules]]\nmin_severity = \"loud\"\nchannels = [\"c\"]",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("5 problem(s)"), "{err}");
    }

    /// A configuration whose publisher `acme` signs `pushover`, then `more`.
    fn with_publisher(more: &str) -> String {
        format!(
            "[[plugins.publishers]]\nname = \"acme\"\nkeys = [\"{}\"]\nplugins = [\"pushover\"]\n{more}",
            "0a".repeat(32)
        )
    }

    #[test]
    fn a_quorum_says_who_this_server_is() {
        let good = "[quorum]\nlisten = \"0.0.0.0:7444\"\nname = \"cloud-1\"\naddress = \"cloud-1.example.com:7444\"";
        assert!(problems_of(good).is_empty(), "{:?}", problems_of(good));
        for (bad, says) in [
            ("name = \"cloud-1\"", "quorum.listen is needed"),
            (
                "listen = \"0.0.0.0:7444\"\naddress = \"a:7444\"",
                "quorum.name",
            ),
            ("listen = \"0.0.0.0:7444\"\nname = \"a\"", "quorum.address"),
        ] {
            let said = problems_of(&format!("[quorum]\n{bad}")).join("; ");
            assert!(said.contains(says), "{bad}: {said}");
        }
    }

    #[test]
    fn a_region_says_who_it_is_and_where_the_global_one_is() {
        let good = "[region]\nenrollment = \"/etc/r.json\"\ncontrol = \"cloud.example.com:7443\"";
        assert!(problems_of(good).is_empty(), "{:?}", problems_of(good));
        for (bad, says) in [
            ("enrollment = \"/etc/r.json\"", "go together"),
            ("control = \"cloud.example.com:7443\"", "go together"),
            (
                "enrollment = \"/r\"\ncontrol = \"cloud\"",
                "a name and a port",
            ),
            (
                "enrollment = \"/r\"\ncontrol = \"cloud:0\"",
                "a name and a port",
            ),
            (
                "enrollment = \"/r\"\ncontrol = \":7443\"",
                "a name and a port",
            ),
        ] {
            let said = problems_of(&format!("[region]\n{bad}")).join("; ");
            assert!(said.contains(says), "{bad}: {said}");
        }
    }

    fn problems_of(text: &str) -> Vec<String> {
        from_table(parse_table(text).unwrap()).unwrap().problems()
    }

    #[test]
    fn no_plugin_runs_until_asked() {
        let config = HostrixConfig::default();
        assert_eq!(
            config.plugins,
            PluginsSettings {
                enabled: false,
                timeout_secs: 20,
                memory_mib: 128,
                private_hosts: Vec::new(),
                publishers: Vec::new(),
                given: BTreeMap::new(),
            }
        );
        assert_eq!(
            config.paths.plugins(),
            PathBuf::from("/var/lib/hostrix/plugins")
        );
    }

    #[test]
    fn a_plugin_is_a_channel_when_somebody_signs_it() {
        let channel = "[[alerts.channels]]\nname = \"phone\"\nkind = \"plugin\"\n";
        let text = with_publisher(&format!(
            "[plugins]\nenabled = true\ntimeout_secs = 60\nmemory_mib = 32\nprivate_hosts = [\"ntfy.example.org\"]\n[plugins.given.pushover]\nsettings = {{ priority = \"1\" }}\nsecrets = {{ token = \"tok-0001\" }}\nhosts = {{ server = \"ntfy.example.org\" }}\n{channel}plugin = \"pushover\""
        ));
        let config = HostrixConfig::from_toml_str(&text).unwrap();
        let acme = config.plugins.publisher_of("pushover").unwrap();
        assert_eq!(acme.name, "acme");
        assert!(acme.holds(&"0A".repeat(32)));
        assert!(!acme.holds(&"0b".repeat(32)));
        assert_eq!(config.plugins.publisher_of("telegram"), None);
        let given = &config.plugins.given["pushover"];
        assert_eq!(given.settings["priority"], "1");
        assert_eq!(given.secrets["token"].expose(), "tok-0001");
        assert_eq!(given.hosts["server"], "ntfy.example.org");
        assert_eq!(
            config.alerts.channels[0].plugin.as_deref(),
            Some("pushover")
        );
        assert!(!format!("{config:?}").contains("tok-0001"));
        assert!(!config.to_toml().unwrap().contains("tok-0001"));

        // Every plugin stopped at once, without touching the channels.
        let off = text.replace("enabled = true", "enabled = false");
        assert!(!HostrixConfig::from_toml_str(&off).unwrap().plugins.enabled);

        for (text, said) in [
            (
                with_publisher(channel),
                "alerts channel phone: `plugin` must say which plugin",
            ),
            (
                with_publisher(&format!("{channel}plugin = \"telegram\"")),
                "alerts channel phone: no [[plugins.publishers]] has the plugin `telegram`",
            ),
            (
                with_publisher(
                    "[[alerts.channels]]\nname = \"chat\"\nkind = \"slack\"\nurl = \"https://example.com/x\"\nplugin = \"pushover\"",
                ),
                "alerts channel chat: `plugin` goes with kind = \"plugin\"",
            ),
        ] {
            assert_eq!(problems_of(&text), [said], "{text}");
        }
    }

    #[test]
    fn the_kinds_of_channel_are_those_accepted() {
        let said = |kind: &str| {
            problems_of(&format!(
                "[[alerts.channels]]\nname = \"a\"\nkind = \"{kind}\""
            ))
            .iter()
            .any(|p| p.contains("is not a kind of channel"))
        };
        for kind in CHANNEL_KINDS {
            assert!(!said(kind), "{kind}");
        }
        assert!(said("sms"));
        assert!(said("Plugin"));
    }

    #[test]
    fn the_plugins_are_checked() {
        let (key, other) = ("0a".repeat(32), "0b".repeat(32));
        let publisher = |name: &str, key: &str, plugin: &str| {
            format!(
                "[[plugins.publishers]]\nname = \"{name}\"\nkeys = [\"{key}\"]\nplugins = [\"{plugin}\"]\n"
            )
        };
        let given = |line: &str| format!("[plugins.given.pushover]\n{line}");
        for (text, said) in [
            (
                "[plugins]\ntimeout_secs = 4".to_owned(),
                "plugins.timeout_secs must be from 5 to 60 (it is 4)",
            ),
            (
                "[plugins]\ntimeout_secs = 61".to_owned(),
                "plugins.timeout_secs must be from 5 to 60 (it is 61)",
            ),
            (
                "[plugins]\nmemory_mib = 31".to_owned(),
                "plugins.memory_mib must be from 32 to 1024 (it is 31)",
            ),
            (
                "[plugins]\nmemory_mib = 1025".to_owned(),
                "plugins.memory_mib must be from 32 to 1024 (it is 1025)",
            ),
            (
                "[plugins]\nprivate_hosts = [\"192.168.1.4\"]".to_owned(),
                "plugins.private_hosts: `192.168.1.4` is not the full name of a host",
            ),
            (
                publisher("Acme", &key, "pushover"),
                "plugins.publishers `Acme`: a name is",
            ),
            (
                publisher("acme", &key, "../pushover"),
                "the plugin `../pushover`: a name is",
            ),
            (
                publisher("acme", &key[1..], "pushover"),
                "plugins.publishers `acme`: key 1 is not a public key",
            ),
            (
                publisher("acme", &"g".repeat(64), "pushover"),
                "plugins.publishers `acme`: key 1 is not a public key",
            ),
            (
                "[[plugins.publishers]]\nname = \"acme\"\nkeys = []\nplugins = [\"pushover\"]"
                    .to_owned(),
                "plugins.publishers `acme`: no key",
            ),
            (
                publisher("acme", &key, "pushover") + &publisher("acme", &other, "ntfy"),
                "another publisher has this name",
            ),
            (
                publisher("acme", &key, "pushover") + &publisher("evil", &other, "pushover"),
                "plugins.publishers `evil`: the plugin `pushover` is also of `acme`",
            ),
            (
                publisher("acme", &key, "pushover")
                    + &publisher("evil", &key.to_uppercase(), "ntfy"),
                "plugins.publishers `evil`: key 1 is also of `acme`",
            ),
            (
                "[plugins.given.\"Push Over\"]".to_owned(),
                "plugins.given.Push Over: a name is",
            ),
            (
                given("settings = { Priority = \"1\" }"),
                "plugins.given.pushover.settings: `Priority`: a name is",
            ),
            (
                given("secrets = { a_b = \"tok-0001\" }"),
                "plugins.given.pushover.secrets: `a_b`: a name is",
            ),
            (
                given("hosts = { \"$server\" = \"ntfy.example.org\" }"),
                "plugins.given.pushover.hosts: `$server`: a name is",
            ),
            (
                given("hosts = { server = \"localhost\" }"),
                "plugins.given.pushover.hosts.server: `localhost` is not the full name of a host",
            ),
            (
                given("secrets = { token = \"xyz\" }"),
                "plugins.given.pushover.secrets.token must have 4 characters or more",
            ),
            (
                given("secrets = { token = \"tok-0001\\n\" }"),
                "plugins.given.pushover.secrets.token holds a control character",
            ),
        ] {
            let problems = problems_of(&text);
            assert_eq!(problems.len(), 1, "{text}: {problems:?}");
            assert!(problems[0].contains(said), "{text}: {problems:?}");
            // Neither a secret nor a key, which may be the wrong one.
            for hidden in ["xyz", "tok-0001", &key[1..], &"g".repeat(64)] {
                assert!(!problems[0].contains(hidden), "{problems:?}");
            }
        }
        // One who has services to install, and where they are read.
        let shelf = |name: &str, key: &str, more: &str| {
            format!("[[plugins.publishers]]\nname = \"{name}\"\nkeys = [\"{key}\"]\n{more}\n")
        };
        let notes = "services = [\"notes\"]\nurl = \"https://acme.example.org/hostrix\"";
        assert!(problems_of(&shelf("acme", &key, notes)).is_empty());
        let folder = "services = [\"notes\"]\nurl = \"/srv/acme\"";
        assert!(problems_of(&shelf("acme", &key, folder)).is_empty());
        for (text, said) in [
            (
                shelf("acme", &key, ""),
                "nothing in `plugins` nor in `services`",
            ),
            (
                shelf("acme", &key, "services = [\"notes\"]"),
                "no `url` to read its services from",
            ),
            (
                shelf("acme", &key, &notes.replace("https", "http")),
                "`url` is an address in https, or the path of a folder",
            ),
            (
                shelf("acme", &key, &notes.replace("notes", "../notes")),
                "the service `../notes`: a name is",
            ),
            (
                shelf("acme", &key, notes) + &shelf("evil", &other, notes),
                "the service `notes` is also of `acme`",
            ),
        ] {
            let problems = problems_of(&text);
            assert_eq!(problems.len(), 1, "{text}: {problems:?}");
            assert!(problems[0].contains(said), "{text}: {problems:?}");
        }
        // Two keys while one replaces the other.
        assert!(
            HostrixConfig::from_toml_str(&format!(
                "[[plugins.publishers]]\nname = \"acme\"\nkeys = [\"{key}\", \"{other}\"]\nplugins = [\"pushover\", \"ntfy\"]"
            ))
            .is_ok()
        );
    }

    #[test]
    fn what_a_plugin_is_given_may_come_from_the_environment_as_it_is_written() {
        let config = HostrixConfig::load_with(
            None,
            &vars(&[
                ("HOSTRIX_PLUGINS__MEMORY_MIB", "256"),
                ("HOSTRIX_PLUGINS__GIVEN__PUSHOVER__SETTINGS__PRIORITY", "1"),
                ("HOSTRIX_PLUGINS__GIVEN__PUSHOVER__SECRETS__TOKEN", "1_000"),
                ("HOSTRIX_PLUGINS__GIVEN__PUSHOVER__SECRETS__USER", "u-0001"),
                (
                    "HOSTRIX_PLUGINS__GIVEN__PUSHOVER__HOSTS__SERVER",
                    "\"ntfy.example.org\"",
                ),
            ]),
        )
        .unwrap();
        assert_eq!(config.plugins.memory_mib, 256);
        let given = &config.plugins.given["pushover"];
        assert_eq!(given.settings["priority"], "1");
        assert_eq!(given.secrets["token"].expose(), "1_000");
        assert_eq!(given.secrets["user"].expose(), "u-0001");
        assert_eq!(given.hosts["server"], "ntfy.example.org");
    }

    #[test]
    fn a_destination_says_what_it_is() {
        let config = HostrixConfig::from_toml_str(
            "[backups]\ndir = \"/mnt/disk2\"\n[backups.s3]\nendpoint = \"https://s3.example.com\"\nbucket = \"b\"\naccess_key_id = \"id\"\nsecret_access_key = \"secret\"",
        )
        .unwrap();
        let kinds: Vec<&str> = config
            .backups
            .every_destination()
            .iter()
            .map(DestinationSettings::kind)
            .collect();
        assert_eq!(kinds, ["folder", "s3"]);
    }

    #[test]
    fn hostrix_publishes_itself_at_a_name_it_can_have_a_certificate_for() {
        let home = |api: &str, proxy: &str| {
            HostrixConfig::from_toml_str(&format!("[api]\n{api}\n[proxy]\n{proxy}\n"))
                .unwrap()
                .home()
        };
        let mail = "acme_email = \"admin@example.com\"";
        for url in [
            "https://Hostrix.example.com",
            "https://hostrix.example.com/",
            "https://hostrix.example.com.:443/x?y",
        ] {
            assert_eq!(
                home(&format!("public_url = \"{url}\""), mail).as_deref(),
                Some("hostrix.example.com"),
                "{url}"
            );
        }
        // Without a name: its address, when everybody reaches it.
        let at = |address: &str| format!("public_url = \"https://{address}\"");
        assert_eq!(home(&at("51.38.1.7/"), mail).as_deref(), Some("51.38.1.7"));
        let local = "certificates = \"local\"";
        assert_eq!(
            home(&at("192.168.1.10"), local).as_deref(),
            Some("192.168.1.10")
        );
        let url = "public_url = \"https://hostrix.example.com\"";
        assert!(home(url, local).is_some());
        // No certificate, another proxy, no name, in the clear.
        assert_eq!(home(url, ""), None);
        assert_eq!(home(&format!("{url}\ntrust_proxy = true"), mail), None);
        assert_eq!(home("", mail), None);
        for url in [
            "http://hostrix.example.com",
            "https://192.168.1.10",
            "https://100.64.0.1",
            "https://127.0.0.1",
            "https://[2001:db8::1]",
            "https://localhost",
        ] {
            assert_eq!(
                home(&format!("public_url = \"{url}\""), mail),
                None,
                "{url}"
            );
        }
    }

    #[test]
    fn a_provider_to_sign_in_with_needs_all_of_it() {
        let toml = "[api]\npublic_url = \"https://hostrix.example.com\"\n[oidc]\n\
                    issuer = \"https://accounts.google.com\"\nclient_id = \"id\"\nname = \"Google\"\n";
        let secret = vars(&[("HOSTRIX_OIDC__CLIENT_SECRET", "s3cr3t-value")]);
        let config = HostrixConfig::from_toml_str(toml).unwrap();
        assert_eq!(config.oidc.name, "Google");
        assert!(!config.oidc.trust_unverified_email);
        let mut given = config;
        given.oidc.client_secret = HostrixConfig::load_with(None, &secret)
            .unwrap()
            .oidc
            .client_secret;
        assert!(given.oidc.client_secret.is_some());
        assert!(!format!("{given:?}").contains("s3cr3t"));

        let error = HostrixConfig::from_toml_str(
            "[oidc]\nissuer = \"http://sso.example.com\"\nname = \"\"\n",
        )
        .unwrap_err()
        .to_string();
        for part in [
            "oidc.issuer",
            "oidc.client_id",
            "api.public_url",
            "oidc.name",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
    }

    #[test]
    fn the_file_and_the_owner_password_are_not_settings() {
        let vars = settings_vars([
            (
                "HOSTRIX_CONFIG".to_owned(),
                "/etc/hostrix/hostrix.toml".to_owned(),
            ),
            ("HOSTRIX_OWNER_PASSWORD".to_owned(), "secret".to_owned()),
            ("HOSTRIX_MOVE_PASSPHRASE".to_owned(), "secret".to_owned()),
            // Those of the command line, in the same shell.
            (
                "HOSTRIX_API_URL".to_owned(),
                "https://hostrix.example.com".to_owned(),
            ),
            ("HOSTRIX_API_TOKEN".to_owned(), "a token".to_owned()),
            ("HOSTRIX_PASSWORD".to_owned(), "secret".to_owned()),
            (
                "HOSTRIX_API__LISTEN".to_owned(),
                "127.0.0.1:9000".to_owned(),
            ),
            ("PATH".to_owned(), "/usr/bin".to_owned()),
        ]);
        assert_eq!(vars.keys().collect::<Vec<_>>(), ["HOSTRIX_API__LISTEN"]);
        let config = HostrixConfig::load_with(None, &vars).unwrap();
        assert_eq!(config.api.listen.port(), 9000);
    }

    #[test]
    fn github_enterprise_mirrors_and_local_certificates() {
        let config = HostrixConfig::default();
        assert_eq!(
            config.github.clone_url("acme/shop"),
            "https://github.com/acme/shop.git"
        );
        assert_eq!(config.proxy.certificates, "acme");
        let config = HostrixConfig::from_toml_str(
            "[github]\nurl = \"https://ghe.example.com/\"\napi_url = \"https://ghe.example.com/api/v3\"\n[proxy]\ncertificates = \"local\"",
        )
        .unwrap();
        assert_eq!(
            config.github.clone_url("acme/shop"),
            "https://ghe.example.com/acme/shop.git"
        );
        assert!(
            HostrixConfig::from_toml_str(
                "[github]\nurl = \"file:///srv/git\"\napi_url = \"http://127.0.0.1:9999\""
            )
            .is_ok()
        );
        let err = HostrixConfig::from_toml_str(
            "[github]\nurl = \"http://github.example.com\"\napi_url = \"http://localhost.evil.com\"\n[proxy]\ncertificates = \"self\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("github.url"), "{err}");
        assert!(err.contains("github.api_url"), "{err}");
        assert!(err.contains("proxy.certificates is `self`"), "{err}");
    }

    #[test]
    fn builds_are_sandboxed_and_their_network_is_checked() {
        let config = HostrixConfig::default();
        assert!(config.builds.sandbox);
        assert_eq!(config.builds.network, "open");
        assert!(HostrixConfig::from_toml_str("[builds]\nnetwork = \"none\"").is_ok());
        let err = HostrixConfig::from_toml_str("[builds]\nnetwork = \"lan\"")
            .unwrap_err()
            .to_string();
        assert!(err.contains("builds.network is `lan`"), "{err}");
    }

    #[test]
    fn runtimes_are_installed_unless_said_otherwise() {
        let config = HostrixConfig::default();
        assert!(config.runtimes.install);
        assert!(config.runtimes.rythme_facile_url.starts_with("https://"));
        assert_eq!(
            config.paths.runtimes(),
            PathBuf::from("/var/lib/hostrix/runtimes")
        );
        let err = HostrixConfig::from_toml_str("[runtimes]\nrythme_facile_url = \"http://x\"")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("rythme_facile_url must start with https://"),
            "{err}"
        );
        let off = HostrixConfig::from_toml_str("[runtimes]\ninstall = false").unwrap();
        assert!(!off.runtimes.install);
    }

    #[test]
    fn updates_are_by_hand_until_asked_and_checked() {
        let config = HostrixConfig::default();
        assert!(!config.updates.auto);
        assert!(config.updates.url.ends_with("/releases/latest/download"));
        let err = HostrixConfig::from_toml_str("[updates]\nurl = \"\"\ncheck_every_hours = 0")
            .unwrap_err()
            .to_string();
        assert!(err.contains("updates: url must be given"), "{err}");
        let err = HostrixConfig::from_toml_str(
            "[updates]\nauto = true\nnode_timeout_secs = 1\npublic_keys = []",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("auto needs updates.public_keys"), "{err}");
        assert!(err.contains("node_timeout_secs must be"), "{err}");
        let err = HostrixConfig::from_toml_str("[updates]\npublic_keys = [\"abc\"]")
            .unwrap_err()
            .to_string();
        assert!(err.contains("`abc` is not a public key"), "{err}");
        let key = "0a".repeat(32);
        let signed = HostrixConfig::from_toml_str(&format!(
            "[updates]\nauto = true\npublic_keys = [\"{key}\"]"
        ))
        .unwrap();
        assert_eq!(signed.updates.public_keys, [key]);
    }

    #[test]
    fn the_firewall_is_off_until_asked_and_checked() {
        let config = HostrixConfig::default();
        assert!(!config.firewall.enabled);
        assert_eq!(config.firewall.ssh_ports, [22]);
        let config = HostrixConfig::from_toml_str(
            "[firewall]\nenabled = true\nssh_ports = [2222]\ntrusted = [\"198.51.100.0/24\", \"2001:db8::1\"]",
        )
        .unwrap();
        assert!(config.firewall.enabled);
        assert_eq!(config.firewall.trusted.len(), 2);
        let err = HostrixConfig::from_toml_str(
            "[firewall]\nssh_ports = []\nopen_tcp = [0]\ntrusted = [\"home\", \"10.0.0.0/33\"]\nban_secs = 0",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("SSH would be closed"), "{err}");
        assert!(err.contains("port 0"), "{err}");
        assert!(err.contains("`home` is not an address"), "{err}");
        assert!(err.contains("`10.0.0.0/33` is not an address"), "{err}");
        assert!(err.contains("ban_secs"), "{err}");
    }

    #[test]
    fn the_network_is_checked() {
        let config = HostrixConfig::default();
        assert_eq!(config.network.service_port_start, 40000);
        assert_eq!(config.network.listen, ["127.0.0.1"]);
        let err = HostrixConfig::from_toml_str(
            "[network]\nservice_port_start = 41500\nservice_port_end = 41400\nlisten = [\"local\"]",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("is after network.service_port_end"), "{err}");
        assert!(err.contains("`local` is not an IP address"), "{err}");
        let err = HostrixConfig::from_toml_str(
            "[network]\nservice_port_start = 41000\nservice_port_end = 41100",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("overlap"), "{err}");
        // Applications reach each other until asked otherwise.
        assert_eq!(config.network.between_apps, "open");
        let kept_apart =
            HostrixConfig::from_toml_str("[network]\nbetween_apps = \"restricted\"").unwrap();
        assert_eq!(kept_apart.network.between_apps, "restricted");
        let err = HostrixConfig::from_toml_str("[network]\nbetween_apps = \"closed\"")
            .unwrap_err()
            .to_string();
        assert!(err.contains("is open or restricted"), "{err}");
    }

    #[test]
    fn a_change_of_firewall_waits_an_hour_at_most_to_be_confirmed() {
        assert_eq!(HostrixConfig::default().firewall.confirm_secs, 0);
        let config = HostrixConfig::from_toml_str("[firewall]\nconfirm_secs = 120").unwrap();
        assert_eq!(config.firewall.confirm_secs, 120);
        let err = HostrixConfig::from_toml_str("[firewall]\nconfirm_secs = 7200")
            .unwrap_err()
            .to_string();
        assert!(err.contains("is at most 3600"), "{err}");
    }

    #[test]
    fn alerts_of_your_own_are_checked() {
        assert!(HostrixConfig::default().alerts.thresholds.is_empty());
        let config = HostrixConfig::from_toml_str(
            "[[alerts.thresholds]]\nname = \"cpu-high\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 5\n[[alerts.thresholds]]\nname = \"shop-slow\"\non = \"shop\"\nmetric = \"p95_ms\"\nabove = 2000\nfor_minutes = 10\nseverity = \"critical\"\n[[alerts.thresholds]]\nname = \"hot\"\non = \"apps\"\nmetric = \"cpu_percent\"\nabove = 350\nfor_minutes = 15",
        )
        .unwrap();
        assert_eq!(
            config.alerts.thresholds[0],
            ThresholdSettings {
                name: "cpu-high".into(),
                on: "server".into(),
                metric: "cpu_percent".into(),
                above: 90,
                for_minutes: 5,
                severity: "warning".into(),
            }
        );
        assert_eq!(config.alerts.thresholds[1].on, "shop");
        assert_eq!(config.alerts.thresholds[1].severity, "critical");
        assert_eq!(config.alerts.thresholds[2].above, 350, "several CPUs busy");
        let one = |lines: &str| {
            HostrixConfig::from_toml_str(&format!("[[alerts.thresholds]]\n{lines}"))
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        for (wrong, said) in [
            (
                "name = \"a b\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 5",
                "a name is 1 to 40 letters, digits and `-`",
            ),
            (
                "name = \"a\"\nmetric = \"p95_ms\"\nabove = 90\nfor_minutes = 5",
                "`p95_ms` is not measured on `server`",
            ),
            (
                "name = \"a\"\non = \"apps\"\nmetric = \"disk_percent\"\nabove = 90\nfor_minutes = 5",
                "`disk_percent` is not measured on `apps`",
            ),
            (
                "name = \"a\"\non = \"\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 5",
                "`on` is server, apps or the name of an application",
            ),
            (
                "name = \"a\"\nmetric = \"cpu_percent\"\nabove = 0\nfor_minutes = 5",
                "`above` must be at least 1 and at most 100",
            ),
            (
                "name = \"a\"\nmetric = \"memory_percent\"\nabove = 101\nfor_minutes = 5",
                "`above` must be at least 1 and at most 100",
            ),
            (
                "name = \"a\"\non = \"apps\"\nmetric = \"error_percent\"\nabove = 101\nfor_minutes = 5",
                "`above` must be at least 1 and at most 100",
            ),
            (
                "name = \"a\"\non = \"apps\"\nmetric = \"memory_mib\"\nabove = 0\nfor_minutes = 5",
                "`above` must be at least 1 (it is 0)",
            ),
            (
                "name = \"a\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 0",
                "`for_minutes` must be from 1 to 1440",
            ),
            (
                "name = \"a\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 1441",
                "`for_minutes` must be from 1 to 1440",
            ),
            (
                "name = \"a\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 5\nseverity = \"info\"",
                "`info` is not warning or critical",
            ),
            (
                "name = \"a\"\nmetric = \"cpu_percent\"\nabove = 90\nfor_minutes = 5\n[[alerts.thresholds]]\nname = \"a\"\nmetric = \"disk_percent\"\nabove = 80\nfor_minutes = 1",
                "this name is used twice",
            ),
        ] {
            let err = one(wrong).unwrap_err();
            assert!(
                err.contains("alerts threshold `") && err.contains(said),
                "{wrong}: {err}"
            );
        }
    }

    #[test]
    fn how_requests_are_traced_is_checked() {
        let tracing = HostrixConfig::default().tracing;
        assert_eq!(
            (
                tracing.sample_percent,
                tracing.continue_incoming,
                tracing.keep
            ),
            (100, true, 10_000)
        );
        assert_eq!(
            (tracing.otlp_endpoint.as_str(), tracing.export_every_secs),
            ("", 5)
        );
        let config = HostrixConfig::from_toml_str(
            "[tracing]\nsample_percent = 10\ncontinue_incoming = false\nkeep = 500\notlp_endpoint = \"http://127.0.0.1:4318\"\nexport_every_secs = 30",
        )
        .unwrap();
        assert_eq!(
            config.tracing,
            TracingSettings {
                sample_percent: 10,
                continue_incoming: false,
                keep: 500,
                otlp_endpoint: "http://127.0.0.1:4318".into(),
                export_every_secs: 30,
            }
        );
        for (wrong, said) in [
            (
                "sample_percent = 101",
                "tracing.sample_percent must be from 0 to 100",
            ),
            ("keep = 99", "tracing.keep must be from 100 to 1000000"),
            ("keep = 1000001", "tracing.keep must be from 100 to 1000000"),
            (
                "export_every_secs = 0",
                "tracing.export_every_secs must be from 1 to 300",
            ),
            (
                "export_every_secs = 301",
                "tracing.export_every_secs must be from 1 to 300",
            ),
            (
                "otlp_endpoint = \"otel:4317\"",
                "tracing.otlp_endpoint must be an http(s) address",
            ),
            (
                "otlp_endpoint = \"http://\"",
                "tracing.otlp_endpoint must be an http(s) address",
            ),
        ] {
            let err = HostrixConfig::from_toml_str(&format!("[tracing]\n{wrong}"))
                .unwrap_err()
                .to_string();
            assert!(err.contains(said), "{wrong}: {err}");
        }
        assert!(HostrixConfig::from_toml_str("[tracing]\nsample_percent = 0").is_ok());
    }

    #[test]
    fn the_hours_of_use_are_kept_a_while() {
        assert_eq!(HostrixConfig::default().metrics.keep_days, 90);
        let config = HostrixConfig::from_toml_str("[metrics]\nkeep_days = 365").unwrap();
        assert_eq!(config.metrics.keep_days, 365);
        for wrong in [0, 731] {
            let err = HostrixConfig::from_toml_str(&format!("[metrics]\nkeep_days = {wrong}"))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("metrics.keep_days must be from 1 to 730"),
                "{err}"
            );
        }
    }

    #[test]
    fn secrets_stay_hidden() {
        let config = HostrixConfig::from_toml_str(
            "[github]\napp_id = 1\nprivate_key_path = \"/etc/hostrix/github.pem\"\nwebhook_secret = \"s3cr3t\"\n",
        )
        .unwrap();
        assert!(config.github.is_configured());
        assert_eq!(
            config
                .github
                .webhook_secret
                .as_ref()
                .map(|s| s.expose().as_str()),
            Some("s3cr3t")
        );
        assert!(!format!("{config:?}").contains("s3cr3t"));
        assert!(!config.to_toml().unwrap().contains("s3cr3t"));
    }

    #[test]
    fn the_database_key_comes_from_the_environment() {
        let key = "ab".repeat(32);
        let config =
            HostrixConfig::load_with(None, &vars(&[("HOSTRIX_DATABASE__ENCRYPTION_KEY", &key)]))
                .unwrap();
        assert_eq!(
            config
                .database
                .encryption_key
                .as_ref()
                .map(|k| k.expose().as_str()),
            Some(key.as_str())
        );
        let short =
            HostrixConfig::load_with(None, &vars(&[("HOSTRIX_DATABASE__ENCRYPTION_KEY", "abc")]));
        assert!(short.unwrap_err().to_string().contains("too short"));
        assert_eq!(
            HostrixConfig::default().paths.database_key(),
            PathBuf::from("/var/lib/hostrix/secrets/database.key")
        );
    }

    #[test]
    fn the_example_file_is_valid() {
        let text = include_str!("../../../config/hostrix.example.toml");
        HostrixConfig::from_toml_str(text).unwrap();
    }

    #[test]
    fn the_rate_limit_is_checked() {
        let config = HostrixConfig::from_toml_str("[api]\ntrust_proxy = true").unwrap();
        assert!(config.api.trust_proxy);
        let err = HostrixConfig::from_toml_str("[api]\nrate_limit_per_second = 0")
            .unwrap_err()
            .to_string();
        assert!(err.contains("api.rate_limit_per_second"), "{err}");
        let err = HostrixConfig::from_toml_str(
            "[api]\nrate_limit_per_second = 30\nrate_limit_burst = 10",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("api.rate_limit_burst"), "{err}");
    }

    #[test]
    fn the_repository_cache_is_checked() {
        let config = HostrixConfig::default();
        assert_eq!(config.repositories.keep_unused_days, 14);
        assert_eq!(config.repositories.max_cache_mib, 10240);
        let config = HostrixConfig::from_toml_str(
            "[repositories]
keep_unused_days = 3
max_cache_mib = 512",
        )
        .unwrap();
        assert_eq!(config.repositories.keep_unused_days, 3);
        assert_eq!(config.repositories.max_cache_mib, 512);
        for (text, name) in [
            (
                "[repositories]\nkeep_unused_days = 0",
                "repositories.keep_unused_days",
            ),
            (
                "[repositories]\nmax_cache_mib = 0",
                "repositories.max_cache_mib",
            ),
        ] {
            let err = HostrixConfig::from_toml_str(text).unwrap_err().to_string();
            assert!(err.contains(name), "{err}");
        }
    }
}
