//! `hostrixd --doctor`: the server examined, one finding at a time.
//!
//! It answers "why does it not work?" before anyone reads a journal: the
//! configuration, who may read what, the ports, systemd, Docker, the disk,
//! the database, the certificates, the backups, the plugins, the agent and
//! the nodes, and the versions. It works with hostrixd stopped as well as running, and
//! changes nothing.
//!
//! - [`examine`] makes the [`Report`] from the configuration, what the
//!   database says ([`Base`]) and what the machine answers ([`Host`]);
//! - [`Machine`] is the real machine; the tests examine a made-up one;
//! - the report holds **no secret**: it says where things are and how they
//!   are, never what they contain, and every value of the configuration
//!   that is a secret is struck out of it before it leaves ([`secrets_of`]).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_config::HostrixConfig;
use hostrix_database::models::TlsStatus;
use serde::Serialize;

/// How one thing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// As it should be.
    Ok,
    /// It works, but someone should look.
    Warning,
    /// It does not work, or will not for long.
    Problem,
}

impl Verdict {
    fn word(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Warning => "warning",
            Verdict::Problem => "problem",
        }
    }
}

/// One thing looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// What part of the server: `configuration`, `permissions`, `ports`,
    /// `systemd`, `docker`, `storage`, `database`, `certificates`,
    /// `backups`, `plugins`, `agents`, `versions`.
    pub area: &'static str,
    /// What exactly.
    pub what: String,
    /// How it is.
    pub verdict: Verdict,
    /// What was found.
    pub message: String,
    /// What to do about it.
    pub advice: Option<String>,
}

/// The whole examination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The version of hostrixd that examined.
    pub version: String,
    /// When.
    pub at: DateTime<Utc>,
    /// The worst of the findings.
    pub verdict: Verdict,
    /// Everything looked at, by area.
    pub findings: Vec<Finding>,
}

impl Report {
    /// How many findings are `verdict`.
    pub fn count(&self, verdict: Verdict) -> usize {
        self.findings
            .iter()
            .filter(|f| f.verdict == verdict)
            .count()
    }

    /// The report, to read in a terminal.
    pub fn text(&self) -> String {
        let mut out = format!(
            "HOSTRIX doctor · hostrixd {} · {} UTC\n",
            self.version,
            self.at.format("%Y-%m-%d %H:%M")
        );
        let mut area = "";
        for finding in &self.findings {
            if finding.area != area {
                area = finding.area;
                let _ = write!(out, "\n{area}\n");
            }
            let _ = writeln!(
                out,
                "  {:<8} {}: {}",
                finding.verdict.word(),
                finding.what,
                finding.message
            );
            if let Some(advice) = &finding.advice {
                let _ = writeln!(out, "           → {advice}");
            }
        }
        let _ = write!(
            out,
            "\n{} problem(s), {} warning(s), {} fine.\n",
            self.count(Verdict::Problem),
            self.count(Verdict::Warning),
            self.count(Verdict::Ok)
        );
        out
    }
}

/// What a file or a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Whether it is a folder.
    pub dir: bool,
    /// Its permission bits (`0o750`…).
    pub mode: u32,
    /// The user it belongs to.
    pub uid: u32,
}

/// What the doctor asks of the machine. Nothing here changes it, except
/// [`Host::writable`], which leaves nothing behind.
pub trait Host {
    /// Runs `program args…`: whether it succeeded and the first line it
    /// said; `None` when the program is not installed.
    fn run(&self, program: &str, args: &[&str]) -> Option<(bool, String)>;
    /// Whether something accepts connections on this port of the server.
    fn listens(&self, port: u16) -> bool;
    /// What is at `path`; `None`: nothing.
    fn entry(&self, path: &Path) -> Option<Entry>;
    /// The user the doctor runs as.
    fn uid(&self) -> u32;
    /// The bytes free and in all of the disk holding `path`.
    fn disk(&self, path: &Path) -> Option<(u64, u64)>;
    /// Whether a file can be made in `dir`.
    fn writable(&self, dir: &Path) -> bool;
    /// Whether something answers on the Unix socket at `path`.
    fn answers(&self, socket: &Path) -> bool;
    /// When the most recent thing in `dir` was written; `None`: empty.
    fn newest(&self, dir: &Path) -> Option<DateTime<Utc>>;
}

/// A domain, as the database knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainFact {
    /// Its name.
    pub hostname: String,
    /// Where its certificate is.
    pub tls: TlsStatus,
    /// When its certificate ends.
    pub ends: Option<DateTime<Utc>>,
}

/// A node, as the database knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFact {
    /// Its name.
    pub name: String,
    /// `active`, `lost`, `revoked`…
    pub state: String,
    /// When it was last heard from.
    pub seen: Option<DateTime<Utc>>,
}

/// What the database says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// How many applications.
    pub apps: usize,
    /// Among them, those that run in a container.
    pub containers: usize,
    /// The domains.
    pub domains: Vec<DomainFact>,
    /// The nodes of the cluster.
    pub nodes: Vec<NodeFact>,
}

/// The database, as it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Base {
    /// There is none yet.
    Missing,
    /// hostrixd runs and holds it: it is not opened a second time.
    InUse,
    /// It could not be opened.
    Unreadable(String),
    /// It opens, and its pages are damaged.
    Damaged(String),
    /// It is sound.
    Sound(Facts),
}

/// The values of `config` that must never leave the server: every key,
/// password and passphrase, and the addresses of the channels (a webhook
/// address is its own password).
pub fn secrets_of(config: &HostrixConfig) -> Vec<String> {
    let mut secrets = Vec::new();
    let mut keep = |value: &str| {
        if !value.is_empty() {
            secrets.push(value.to_owned());
        }
    };
    if let Some(key) = &config.database.encryption_key {
        keep(key.expose());
    }
    if let Some(passphrase) = &config.backups.passphrase {
        keep(passphrase.expose());
    }
    for s3 in config
        .backups
        .every_destination()
        .iter()
        .filter_map(|d| d.s3.as_ref())
    {
        keep(s3.secret_access_key.expose());
        keep(&s3.access_key_id);
    }
    if let Some(password) = config
        .alerts
        .smtp
        .as_ref()
        .and_then(|s| s.password.as_ref())
    {
        keep(password.expose());
    }
    if let Some(secret) = &config.github.webhook_secret {
        keep(secret.expose());
    }
    for channel in &config.alerts.channels {
        if let Some(url) = &channel.url {
            keep(url);
        }
        if let Some(secret) = &channel.secret {
            keep(secret.expose());
        }
    }
    for given in config.plugins.given.values() {
        for secret in given.secrets.values() {
            keep(secret.expose());
        }
    }
    secrets
}

/// `text` without any of `secrets`.
fn struck(text: &str, secrets: &[String]) -> String {
    secrets
        .iter()
        .fold(text.to_owned(), |text, secret| text.replace(secret, "***"))
}

/// The service of hostrixd, and of its agent.
const SERVICE: &str = "hostrixd.service";
const AGENT_SERVICE: &str = "hostrix-agent.service";

/// A certificate is a warning this long before its end, then a problem: as
/// the monitor says them.
const CERTIFICATE_SOON_DAYS: i64 = 21;
const CERTIFICATE_LATE_DAYS: i64 = 7;

/// The disk is a warning from this share used, then a problem.
const DISK_WARNING_PERCENT: u64 = 90;
const DISK_PROBLEM_PERCENT: u64 = 95;

const GIB: u64 = 1 << 30;

/// Everything found, as it is found.
struct Notes {
    findings: Vec<Finding>,
}

impl Notes {
    fn say(&mut self, area: &'static str, what: &str, verdict: Verdict, message: String) {
        self.findings.push(Finding {
            area,
            what: what.to_owned(),
            verdict,
            message,
            advice: None,
        });
    }

    /// The same, with what to do about it.
    fn advise(
        &mut self,
        area: &'static str,
        what: &str,
        verdict: Verdict,
        message: String,
        advice: &str,
    ) {
        self.say(area, what, verdict, message);
        if let Some(last) = self.findings.last_mut() {
            last.advice = Some(advice.to_owned());
        }
    }
}

/// What is examined, beside the machine.
pub struct Subject<'a> {
    /// The configuration, already read and valid.
    pub config: &'a HostrixConfig,
    /// The file it was read from, if any.
    pub file: Option<&'a Path>,
    /// Whether the key of the GitHub App could be read; what was wrong.
    pub github_key: Result<(), String>,
    /// The database.
    pub base: &'a Base,
    /// The plugins installed ([`installed_plugins`]); why they do not read.
    pub plugins: Result<BTreeSet<String>, String>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// Examines the server.
pub fn examine(subject: &Subject<'_>, host: &dyn Host) -> Report {
    let mut notes = Notes {
        findings: Vec::new(),
    };
    let config = subject.config;
    configuration(&mut notes, subject, host);
    permissions(&mut notes, config, host);
    // Whether systemd says hostrixd runs; `None`: it cannot say.
    let running = systemd(&mut notes, host);
    ports(&mut notes, config, host, running);
    docker(&mut notes, subject.config, subject.base, host);
    storage(&mut notes, config, host);
    database(&mut notes, subject.base);
    certificates(&mut notes, subject.base, subject.now);
    backups(&mut notes, config, host, subject.now);
    copies(&mut notes, config);
    plugins(&mut notes, subject, host);
    agents(&mut notes, config, subject.base, host, subject.now);
    versions(&mut notes, host);

    let secrets = secrets_of(config);
    for finding in &mut notes.findings {
        finding.what = struck(&finding.what, &secrets);
        finding.message = struck(&finding.message, &secrets);
    }
    Report {
        version: hostrix_core::version().to_owned(),
        at: subject.now,
        verdict: notes
            .findings
            .iter()
            .map(|f| f.verdict)
            .max()
            .unwrap_or(Verdict::Ok),
        findings: notes.findings,
    }
}

fn configuration(notes: &mut Notes, subject: &Subject<'_>, host: &dyn Host) {
    const AREA: &str = "configuration";
    let config = subject.config;
    match subject.file {
        Some(file) => {
            notes.say(
                AREA,
                "file",
                Verdict::Ok,
                format!("{} is valid", file.display()),
            );
            // It may hold keys: not for everyone on the server.
            if !secrets_of(config).is_empty()
                && host.entry(file).is_some_and(|e| e.mode & 0o004 != 0)
            {
                notes.advise(
                    AREA,
                    "file",
                    Verdict::Warning,
                    format!(
                        "{} holds secrets and every user of the server may read it",
                        file.display()
                    ),
                    "chmod 640 it, owned by root and the group of hostrixd; or give the secrets \
                     in the environment (HOSTRIX_…)",
                );
            }
        }
        None => notes.say(
            AREA,
            "file",
            Verdict::Ok,
            "no file: the defaults and the environment".into(),
        ),
    }
    if let Err(wrong) = &subject.github_key {
        notes.advise(
            AREA,
            "github",
            Verdict::Problem,
            wrong.clone(),
            "hostrixd does not start without it: check [github] private_key_path",
        );
    }
    if config.api.public_url.is_none() {
        notes.advise(
            AREA,
            "public address",
            Verdict::Warning,
            "the dashboard has no public address".into(),
            "set [api] public_url to a name that points to this server (https://hostrix.example.com): \
             HOSTRIX publishes its dashboard there, for a phone and for the webhooks of GitHub; without \
             a name, to its address (https://203.0.113.5), with [proxy] acme_email",
        );
    } else if let Some(host) = config.home() {
        notes.say(
            AREA,
            "public address",
            Verdict::Ok,
            format!("the dashboard is published at https://{host}"),
        );
    } else if !config.api.trust_proxy {
        notes.advise(
            AREA,
            "public address",
            Verdict::Warning,
            "HOSTRIX does not publish its dashboard itself at [api] public_url".into(),
            "give an https:// name there and [proxy] acme_email, for its certificate; or set \
             [api] trust_proxy = true when another proxy publishes it",
        );
    }
    let added = hostrix_config::AddedChannel::read_all(&config.paths.data_dir);
    let channels = config.alerts.channels.len() + added.map_or(0, |all| all.len());
    if channels == 0 {
        notes.advise(
            AREA,
            "alerts",
            Verdict::Warning,
            "no channel: nobody is told when something breaks".into(),
            "add one on the page Alerts of the dashboard, or under [[alerts.channels]] (e-mail, \
             Slack, Discord, ntfy, Telegram, a webhook)",
        );
    } else {
        notes.say(
            AREA,
            "alerts",
            Verdict::Ok,
            format!("{channels} channel(s)"),
        );
    }
}

fn permissions(notes: &mut Notes, config: &HostrixConfig, host: &dyn Host) {
    const AREA: &str = "permissions";
    let me = host.uid();
    if me == 0 {
        notes.say(
            AREA,
            "user",
            Verdict::Ok,
            "examined as root: what the user of hostrixd may write is not checked".into(),
        );
    } else {
        notes.say(AREA, "user", Verdict::Ok, format!("examined as user {me}"));
    }
    let data = &config.paths.data_dir;
    match host.entry(data) {
        None => notes.say(
            AREA,
            "data",
            Verdict::Warning,
            format!(
                "{} does not exist yet: hostrixd makes it when it starts",
                data.display()
            ),
        ),
        Some(entry) if !entry.dir => notes.say(
            AREA,
            "data",
            Verdict::Problem,
            format!("{} is not a folder", data.display()),
        ),
        Some(entry) => {
            if entry.mode & 0o002 != 0 {
                notes.advise(
                    AREA,
                    "data",
                    Verdict::Problem,
                    format!("every user of the server may write in {}", data.display()),
                    "chmod 750 it",
                );
            } else if me != 0 && entry.uid != me {
                notes.advise(
                    AREA,
                    "data",
                    Verdict::Problem,
                    format!(
                        "{} belongs to user {}, not to this one ({me})",
                        data.display(),
                        entry.uid
                    ),
                    "run the doctor as the user of hostrixd, or give the folder to that user",
                );
            } else {
                notes.say(
                    AREA,
                    "data",
                    Verdict::Ok,
                    format!(
                        "{} belongs to user {}, mode {:o}",
                        data.display(),
                        entry.uid,
                        entry.mode & 0o777
                    ),
                );
            }
        }
    }
    // The keys: the database, the backups, the secrets of the applications.
    let secrets = config.paths.secrets();
    let mut open = Vec::new();
    for path in [secrets.clone(), config.paths.database_key()] {
        if host.entry(&path).is_some_and(|e| e.mode & 0o077 != 0) {
            open.push(path.display().to_string());
        }
    }
    if !open.is_empty() {
        notes.advise(
            AREA,
            "keys",
            Verdict::Problem,
            format!("other users may reach the keys: {}", open.join(", ")),
            "chmod 700 the folder and 600 the files: whoever reads them reads every secret",
        );
    } else if host.entry(&secrets).is_some() {
        notes.say(
            AREA,
            "keys",
            Verdict::Ok,
            format!("{} is closed to the other users", secrets.display()),
        );
    } else {
        notes.say(
            AREA,
            "keys",
            Verdict::Ok,
            "none yet: made when hostrixd first starts".into(),
        );
    }
}

/// Says how systemd is; whether it says hostrixd runs.
fn systemd(notes: &mut Notes, host: &dyn Host) -> Option<bool> {
    const AREA: &str = "systemd";
    let Some((_, version)) = host.run("systemctl", &["--version"]) else {
        notes.advise(
            AREA,
            "systemd",
            Verdict::Warning,
            "systemctl is not there".into(),
            "without systemd, native applications (each a service) cannot run, and something \
             else must start hostrixd with the server",
        );
        return None;
    };
    notes.say(AREA, "systemd", Verdict::Ok, version);
    let said = |unit: &str, question: &str| {
        host.run("systemctl", &[question, unit])
            .map(|(_, word)| word)
            .unwrap_or_default()
    };
    let active = said(SERVICE, "is-active");
    let running = active == "active";
    if running {
        notes.say(AREA, "hostrixd", Verdict::Ok, "runs".into());
    } else {
        notes.advise(
            AREA,
            "hostrixd",
            Verdict::Warning,
            format!(
                "does not run ({})",
                if active.is_empty() {
                    "unknown"
                } else {
                    &active
                }
            ),
            "systemctl start hostrixd; why it stopped: journalctl -u hostrixd -n 50",
        );
    }
    let enabled = said(SERVICE, "is-enabled");
    if enabled == "enabled" {
        notes.say(
            AREA,
            "at boot",
            Verdict::Ok,
            "starts with the server".into(),
        );
    } else {
        notes.advise(
            AREA,
            "at boot",
            Verdict::Warning,
            format!(
                "does not start with the server ({})",
                if enabled.is_empty() {
                    "unknown"
                } else {
                    &enabled
                }
            ),
            "systemctl enable hostrixd",
        );
    }
    let agent = said(AGENT_SERVICE, "is-active");
    if agent == "active" {
        notes.say(AREA, "hostrix-agent", Verdict::Ok, "runs".into());
    } else {
        notes.advise(
            AREA,
            "hostrix-agent",
            Verdict::Warning,
            format!(
                "does not run ({})",
                if agent.is_empty() { "unknown" } else { &agent }
            ),
            "what needs root (the service of each native application, the rules of the network) \
             is not done without it: systemctl enable --now hostrix-agent",
        );
    }
    Some(running)
}

fn ports(notes: &mut Notes, config: &HostrixConfig, host: &dyn Host, running: Option<bool>) {
    const AREA: &str = "ports";
    let mut wanted = vec![
        ("api", config.api.listen.port()),
        ("http", config.proxy.http_port),
        ("https", config.proxy.https_port),
    ];
    if let Some(cluster) = config.cluster.listen {
        wanted.push(("cluster", cluster.port()));
    }
    for (what, port) in wanted {
        let listens = host.listens(port);
        match (running, listens) {
            (Some(true), true) => notes.say(AREA, what, Verdict::Ok, format!("{port} answers")),
            (Some(true), false) => notes.advise(
                AREA,
                what,
                Verdict::Problem,
                format!("hostrixd runs and nothing listens on {port}"),
                "journalctl -u hostrixd -n 50 says why it could not take the port",
            ),
            (Some(false), true) => notes.advise(
                AREA,
                what,
                Verdict::Problem,
                format!("hostrixd is stopped and something else listens on {port}"),
                "hostrixd cannot start while another program holds its port: ss -ltnp shows which",
            ),
            (Some(false), false) => notes.say(AREA, what, Verdict::Ok, format!("{port} is free")),
            (None, true) => notes.say(
                AREA,
                what,
                Verdict::Ok,
                format!("something listens on {port}"),
            ),
            (None, false) => notes.say(
                AREA,
                what,
                Verdict::Warning,
                format!("nothing listens on {port}"),
            ),
        }
    }
    if !config.api.listen.ip().is_loopback() {
        notes.advise(
            AREA,
            "api",
            Verdict::Warning,
            format!(
                "the API listens on {}, beyond this server",
                config.api.listen.ip()
            ),
            "the proxy publishes it with a certificate: keep [api] listen on 127.0.0.1 unless a \
             firewall closes the port",
        );
    }
}

fn docker(notes: &mut Notes, config: &HostrixConfig, base: &Base, host: &dyn Host) {
    const AREA: &str = "docker";
    let containers = match base {
        Base::Sound(facts) => facts.containers,
        _ => 0,
    };
    let socket = Path::new(hostrix_container::DOCKER_SOCKET);
    if host.answers(socket) {
        notes.say(
            AREA,
            "engine",
            Verdict::Ok,
            format!("answers on {}", socket.display()),
        );
        return;
    }
    let found = if host.entry(socket).is_some() {
        format!("{} is there and nothing answers on it", socket.display())
    } else {
        format!("nothing at {}", socket.display())
    };
    if containers > 0 {
        notes.advise(
            AREA,
            "engine",
            Verdict::Problem,
            format!("{found}, and {containers} application(s) run in a container"),
            "start Docker (systemctl start docker) and let the user of hostrixd reach its socket \
             (the docker group)",
        );
    } else if config.databases.enabled {
        notes.advise(
            AREA,
            "engine",
            Verdict::Problem,
            format!("{found}, and the databases ([databases]) run in containers"),
            "start Docker (systemctl start docker) and let the user of hostrixd reach its socket \
             (the docker group)",
        );
    } else {
        notes.advise(
            AREA,
            "engine",
            Verdict::Warning,
            format!("{found}: no application can run in a container"),
            "nothing to do while every application runs natively",
        );
    }
}

fn storage(notes: &mut Notes, config: &HostrixConfig, host: &dyn Host) {
    const AREA: &str = "storage";
    let data = &config.paths.data_dir;
    match host.disk(data) {
        Some((free, total)) if total > 0 => {
            let used = 100 - free.min(total) * 100 / total;
            let message = format!("{} GiB free of {} ({used} % used)", free / GIB, total / GIB);
            if used >= DISK_PROBLEM_PERCENT {
                notes.advise(
                    AREA,
                    "disk",
                    Verdict::Problem,
                    message,
                    "builds and deployments fail on a full disk: remove old releases and \
                     backups, or grow the disk",
                );
            } else if used >= DISK_WARNING_PERCENT {
                notes.say(AREA, "disk", Verdict::Warning, message);
            } else {
                notes.say(AREA, "disk", Verdict::Ok, message);
            }
        }
        _ => notes.say(
            AREA,
            "disk",
            Verdict::Warning,
            format!("the disk of {} could not be measured", data.display()),
        ),
    }
    if host.entry(data).is_some_and(|e| e.dir) {
        if host.writable(data) {
            notes.say(
                AREA,
                "writing",
                Verdict::Ok,
                "a file can be made there".into(),
            );
        } else {
            notes.advise(
                AREA,
                "writing",
                Verdict::Problem,
                format!("this user cannot write in {}", data.display()),
                "a read-only disk, or a folder of another user: mount shows the first, ls -ld \
                 the second",
            );
        }
    }
}

fn database(notes: &mut Notes, base: &Base) {
    const AREA: &str = "database";
    match base {
        Base::Missing => notes.say(
            AREA,
            "file",
            Verdict::Ok,
            "none yet: made when hostrixd first starts".into(),
        ),
        Base::InUse => notes.say(
            AREA,
            "file",
            Verdict::Ok,
            "hostrixd runs and holds it: not opened here (GET /v1/status says how it is, with \
             the certificates and the nodes)"
                .into(),
        ),
        Base::Unreadable(why) => notes.advise(
            AREA,
            "file",
            Verdict::Problem,
            format!("cannot be opened: {why}"),
            "its key is in the secrets folder of the data: without the key it was written with, \
             only a backup brings it back (hostrixd --list-backups)",
        ),
        Base::Damaged(why) => notes.advise(
            AREA,
            "pages",
            Verdict::Problem,
            format!("damaged: {why}"),
            "hostrixd --restore-snapshot puts the last snapshot back; hostrixd \
             --check-integrity says more",
        ),
        Base::Sound(facts) => notes.say(
            AREA,
            "pages",
            Verdict::Ok,
            format!(
                "sound: {} application(s), {} domain(s), {} node(s)",
                facts.apps,
                facts.domains.len(),
                facts.nodes.len()
            ),
        ),
    }
}

fn certificates(notes: &mut Notes, base: &Base, now: DateTime<Utc>) {
    const AREA: &str = "certificates";
    let Base::Sound(facts) = base else {
        return;
    };
    let mut valid = 0;
    let mut first: Option<i64> = None;
    for domain in &facts.domains {
        let days = domain.ends.map(|ends| (ends - now).num_days());
        match (domain.tls, days) {
            (TlsStatus::Failed, _) => notes.advise(
                AREA,
                &domain.hostname,
                Verdict::Problem,
                "its certificate could not be obtained".into(),
                "its DNS must point to this server and port 80 be reachable from outside",
            ),
            (TlsStatus::Active, Some(days)) if days < CERTIFICATE_LATE_DAYS => notes.advise(
                AREA,
                &domain.hostname,
                Verdict::Problem,
                if days < 0 {
                    format!("its certificate ended {} day(s) ago", -days)
                } else {
                    format!("its certificate ends in {days} day(s)")
                },
                "it is renewed a month before its end: something prevents it (DNS, port 80, the \
                 journal of hostrixd)",
            ),
            (TlsStatus::Active, Some(days)) if days < CERTIFICATE_SOON_DAYS => notes.say(
                AREA,
                &domain.hostname,
                Verdict::Warning,
                format!("its certificate ends in {days} day(s) and was not renewed yet"),
            ),
            (TlsStatus::Active, days) => {
                valid += 1;
                if let Some(days) = days {
                    first = Some(first.map_or(days, |least| least.min(days)));
                }
            }
            (TlsStatus::Pending, _) => notes.say(
                AREA,
                &domain.hostname,
                Verdict::Warning,
                "its certificate is being asked for".into(),
            ),
            (TlsStatus::None, _) => notes.say(
                AREA,
                &domain.hostname,
                Verdict::Warning,
                "it has no certificate: it is served without HTTPS".into(),
            ),
        }
    }
    let message = match (facts.domains.len(), first) {
        (0, _) => "no domain".to_owned(),
        (_, Some(days)) => format!("{valid} valid, the first ends in {days} day(s)"),
        _ => format!("{valid} valid"),
    };
    notes.say(AREA, "valid", Verdict::Ok, message);
}

fn backups(notes: &mut Notes, config: &HostrixConfig, host: &dyn Host, now: DateTime<Utc>) {
    const AREA: &str = "backups";
    let settings = &config.backups;
    if !settings.is_configured() {
        notes.advise(
            AREA,
            "destination",
            Verdict::Warning,
            "none: the server is not backed up".into(),
            "choose a bucket on the page Backups of the dashboard, or set [backups] dir (another \
             disk), [backups.s3] (a bucket) or [[backups.destinations]]",
        );
        return;
    }
    for destination in settings.every_destination() {
        if let Some(s3) = &destination.s3 {
            notes.say(
                AREA,
                &destination.name,
                Verdict::Ok,
                format!(
                    "sent to the bucket {}; hostrixd --list-backups lists what it holds",
                    s3.bucket
                ),
            );
        }
        if let Some(dir) = &destination.dir {
            backup_folder(
                notes,
                &destination.name,
                dir,
                settings.every_hours,
                host,
                now,
            );
        }
    }
    if settings.passphrase.is_none() {
        notes.advise(
            AREA,
            "keys",
            Verdict::Warning,
            "the keys of the server are not kept beside the backups".into(),
            "without [backups] passphrase, a backup restores only on a server that still has \
             its secrets folder: set one, or keep that folder elsewhere",
        );
    } else {
        notes.say(
            AREA,
            "keys",
            Verdict::Ok,
            "sealed beside each backup with the passphrase".into(),
        );
    }
}

/// The disks, the buckets and the databases: in no backup of the server.
fn copies(notes: &mut Notes, config: &HostrixConfig) {
    let machines = config.compute.enabled && config.compute.cpus > 0;
    let all = [
        (machines, "the disks of the machines"),
        (config.objects.enabled, "the buckets"),
        (config.databases.enabled, "the databases"),
    ];
    let there: Vec<&str> = all.iter().filter(|one| one.0).map(|one| one.1).collect();
    if there.is_empty() {
        return;
    }
    let what = there.join(", ");
    if config.copies.to.is_empty() {
        notes.advise(
            "backups",
            "copies",
            Verdict::Warning,
            format!("{what} are on this server only: no backup has them"),
            "set [copies] to, with the name of a destination of [backups]",
        );
    } else {
        let to = config.copies.to.join(", ");
        notes.say(
            "backups",
            "copies",
            Verdict::Ok,
            format!("{what} are copied to: {to}"),
        );
    }
}

/// The backups in the folder `dir`, the destination `name`.
fn backup_folder(
    notes: &mut Notes,
    name: &str,
    dir: &Path,
    every_hours: u32,
    host: &dyn Host,
    now: DateTime<Utc>,
) {
    const AREA: &str = "backups";
    match (host.entry(dir), host.newest(dir)) {
        (None, _) => notes.advise(
            AREA,
            name,
            Verdict::Problem,
            format!("{} does not exist", dir.display()),
            "a disk that is not mounted? Backups cannot be written there",
        ),
        (Some(_), None) => notes.say(
            AREA,
            name,
            Verdict::Warning,
            format!("{} holds no backup yet", dir.display()),
        ),
        (Some(_), Some(last)) => {
            let hours = (now - last).num_hours().max(0);
            if hours > i64::from(every_hours) * 2 {
                notes.advise(
                    AREA,
                    name,
                    Verdict::Problem,
                    format!("the last one is {hours} hour(s) old, one is made every {every_hours}"),
                    "hostrixd makes them while it runs: its journal says why it did not",
                );
            } else {
                notes.say(
                    AREA,
                    name,
                    Verdict::Ok,
                    format!("the last one is {hours} hour(s) old"),
                );
            }
        }
    }
}

/// The smallest sandbox: whether the kernel lets bubblewrap make one without
/// privilege.
const SANDBOX: [&str; 5] = ["--unshare-user", "--ro-bind", "/", "/", "true"];

/// Whether the kernel refuses the namespaces of a sandbox to who has no
/// profile, as Ubuntu does.
const RESTRICTED: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";

fn plugins(notes: &mut Notes, subject: &Subject<'_>, host: &dyn Host) {
    const AREA: &str = "plugins";
    let config = subject.config;
    let on = config.plugins.enabled;
    let how_many = subject.plugins.as_ref().map_or(0, BTreeSet::len);
    notes.say(
        AREA,
        "external plugins",
        Verdict::Ok,
        if on {
            format!("on ([plugins] enabled), {how_many} installed")
        } else {
            "off ([plugins] enabled = false): none runs".to_owned()
        },
    );
    if on {
        // Never without their sandbox: no setting goes around it.
        match host.run("bwrap", &["--version"]) {
            Some((true, version)) => notes.say(AREA, "sandbox", Verdict::Ok, version),
            Some((false, _)) => notes.advise(
                AREA,
                "sandbox",
                Verdict::Problem,
                "bwrap does not answer: no plugin runs".into(),
                "bwrap --version says why; install the package bubblewrap again",
            ),
            None => notes.advise(
                AREA,
                "sandbox",
                Verdict::Problem,
                "bubblewrap is not installed: no plugin runs".into(),
                "install the package bubblewrap, then restart hostrixd",
            ),
        }
    }
    // The sandbox of the builds is made of the same namespaces: tried.
    if (on || config.builds.sandbox)
        && let Some((false, said)) = host.run("bwrap", &SANDBOX)
    {
        let restricted = host
            .run("cat", &[RESTRICTED])
            .is_some_and(|(read, said)| read && said == "1");
        notes.advise(
            AREA,
            "namespaces",
            Verdict::Problem,
            format!("bubblewrap cannot make a sandbox here: no build runs, and no plugin ({said})"),
            if restricted {
                "AppArmor refuses it (kernel.apparmor_restrict_unprivileged_userns is 1): run \
                 scripts/install.sh again, it gives hostrixd a profile that allows `userns` \
                 (/etc/apparmor.d/hostrixd)"
            } else {
                "the kernel refuses user namespaces without privilege: see `sysctl \
                 user.max_user_namespaces kernel.unprivileged_userns_clone`; inside a container \
                 (LXC, OpenVZ) its host decides. Otherwise [builds] sandbox = false, for \
                 projects you trust only"
            },
        );
    }
    if let Err(why) = &subject.plugins {
        notes.advise(
            AREA,
            "installed",
            Verdict::Problem,
            format!("what was approved and revoked does not read: {why}"),
            "no plugin runs until it does: run the doctor as root or as the user of hostrixd; \
             damaged, move the file aside, restart hostrixd, then install and revoke again",
        );
    }
    for (plugin, channel) in crate::plugins::used(config) {
        let what = format!("channel {channel}");
        if !on {
            notes.advise(
                AREA,
                &what,
                Verdict::Warning,
                format!(
                    "goes through the plugin {plugin}, and the plugins are off: it sends nothing"
                ),
                "set [plugins] enabled = true and restart hostrixd, or remove the channel",
            );
        } else if subject.plugins.as_ref().is_ok_and(|p| !p.contains(&plugin)) {
            notes.advise(
                AREA,
                &what,
                Verdict::Problem,
                format!(
                    "goes through the plugin {plugin}, which is not installed: it sends nothing"
                ),
                "put its package in the folder plugins/incoming of the data, then approve it: \
                 hostrix plugins install",
            );
        } else if subject.plugins.is_ok() {
            notes.say(
                AREA,
                &what,
                Verdict::Ok,
                format!("goes through the plugin {plugin}, installed"),
            );
        }
    }
}

/// The plugins installed, read where hostrixd keeps them and as it left
/// them: opening them would make their folders.
pub fn installed_plugins(config: &HostrixConfig) -> Result<BTreeSet<String>, String> {
    #[derive(serde::Deserialize)]
    struct Kept {
        installed: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
    }
    let file = config.paths.plugins().join("state.json");
    let said = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(|kept: Kept| kept.installed.into_keys().collect())
            .map_err(|error| said(&error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(said(&error)),
    }
}

fn agents(
    notes: &mut Notes,
    config: &HostrixConfig,
    base: &Base,
    host: &dyn Host,
    now: DateTime<Utc>,
) {
    const AREA: &str = "agents";
    let socket = Path::new(hostrix_native::broker::SOCKET);
    if host.answers(socket) {
        notes.say(
            AREA,
            "hostrix-agent",
            Verdict::Ok,
            format!("answers on {}", socket.display()),
        );
    } else if !config.apps_need_agent() {
        notes.say(
            AREA,
            "hostrix-agent",
            Verdict::Ok,
            "not needed by the applications, as they are set".to_owned(),
        );
    } else {
        notes.say(
            AREA,
            "hostrix-agent",
            Verdict::Warning,
            format!("does not answer on {}", socket.display()),
        );
    }
    let Base::Sound(facts) = base else {
        return;
    };
    let nodes: Vec<&NodeFact> = facts
        .nodes
        .iter()
        .filter(|node| node.state != "revoked")
        .collect();
    if nodes.is_empty() {
        notes.say(AREA, "nodes", Verdict::Ok, "none: one server".into());
        return;
    }
    if !config.cluster.is_on() {
        notes.advise(
            AREA,
            "nodes",
            Verdict::Problem,
            format!(
                "{} node(s) registered and nothing listens for them",
                nodes.len()
            ),
            "set [cluster] enabled = true, or turn it on in the page Nodes",
        );
    }
    let late = i64::from(config.cluster.heartbeat_timeout_secs);
    for node in nodes {
        let silent = node.seen.map(|seen| (now - seen).num_seconds().max(0));
        match silent {
            None => notes.say(
                AREA,
                &format!("node {}", node.name),
                Verdict::Warning,
                "registered, never connected".into(),
            ),
            Some(secs) if secs > late || node.state == "lost" => notes.advise(
                AREA,
                &format!("node {}", node.name),
                Verdict::Problem,
                format!(
                    "not heard from for {} minute(s) ({})",
                    secs / 60,
                    node.state
                ),
                "on that machine: systemctl status hostrix-node, and that it reaches the \
                 Control Plane",
            ),
            Some(secs) => notes.say(
                AREA,
                &format!("node {}", node.name),
                Verdict::Ok,
                format!("heard from {secs} second(s) ago"),
            ),
        }
    }
}

fn versions(notes: &mut Notes, host: &dyn Host) {
    const AREA: &str = "versions";
    notes.say(
        AREA,
        "hostrixd",
        Verdict::Ok,
        hostrix_core::version().to_owned(),
    );
    for (what, program, args) in [
        ("kernel", "uname", &["-sr"][..]),
        ("nftables", "nft", &["--version"][..]),
        ("git", "git", &["--version"][..]),
    ] {
        match host.run(program, args) {
            Some((true, said)) => notes.say(AREA, what, Verdict::Ok, said),
            Some((false, _)) => notes.say(
                AREA,
                what,
                Verdict::Warning,
                format!("{program} does not answer"),
            ),
            None if what == "kernel" => {}
            None => notes.say(
                AREA,
                what,
                Verdict::Warning,
                format!("{program} is not installed"),
            ),
        }
    }
}

/// How long a program may take to answer the doctor.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// Runs `program args…`, stopped when it takes longer than `limit`.
fn run_within(program: &str, args: &[&str], limit: Duration) -> Option<(bool, String)> {
    use std::process::{Command, Stdio};
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some((false, String::new())),
    };
    // One that hangs is not waited for: it is ours, it is stopped.
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Some((false, String::new()));
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    let said = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    Some((output.status.success(), said))
}

/// The machine hostrixd is on.
#[derive(Debug, Default)]
pub struct Machine;

impl Host for Machine {
    fn run(&self, program: &str, args: &[&str]) -> Option<(bool, String)> {
        run_within(program, args, ANSWER_WITHIN)
    }

    fn listens(&self, port: u16) -> bool {
        let local = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        std::net::TcpStream::connect_timeout(&local, Duration::from_secs(1)).is_ok()
    }

    fn entry(&self, path: &Path) -> Option<Entry> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        Some(Entry {
            dir: meta.is_dir(),
            mode: meta.mode() & 0o7777,
            uid: meta.uid(),
        })
    }

    fn uid(&self) -> u32 {
        use std::os::unix::fs::MetadataExt;
        // Who a process is, is who its folder in /proc belongs to.
        std::fs::metadata("/proc/self").map_or(u32::MAX, |meta| meta.uid())
    }

    fn disk(&self, path: &Path) -> Option<(u64, u64)> {
        use hostrix_metrics::Probe;
        // Measured where the data will be, when it is not there yet.
        let there = path.ancestors().find(|p| p.exists())?;
        let there = there.canonicalize().ok()?;
        let sample = hostrix_metrics::SystemProbe::new()?.host(&there);
        (sample.disk_total > 0).then(|| {
            (
                sample.disk_total.saturating_sub(sample.disk_used),
                sample.disk_total,
            )
        })
    }

    fn writable(&self, dir: &Path) -> bool {
        let trial: PathBuf = dir.join(format!(".doctor-{}", std::process::id()));
        let made = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&trial)
            .is_ok();
        if made {
            let _ = std::fs::remove_file(&trial);
        }
        made
    }

    fn answers(&self, socket: &Path) -> bool {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    }

    fn newest(&self, dir: &Path) -> Option<DateTime<Utc>> {
        std::fs::read_dir(dir)
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok()?.modified().ok())
            .max()
            .map(DateTime::<Utc>::from)
    }
}

/// Reads what the database says, changing nothing: it is opened only when
/// it is there with its key, and never while hostrixd holds it (`busy`).
pub async fn read_base(
    config: &HostrixConfig,
    mut options: hostrix_database::DatabaseOptions,
    busy: bool,
) -> Base {
    use hostrix_contracts::prelude::ExecutionMode;
    let dir = config.paths.database();
    let empty = std::fs::read_dir(&dir).map_or(true, |mut entries| entries.next().is_none());
    if empty {
        return Base::Missing;
    }
    if busy {
        return Base::InUse;
    }
    // Opening would make a new key, and a database nothing else opens.
    if options.encryption_key.is_none() && !options.key_file.exists() {
        return Base::Unreadable(format!("its key {} is missing", options.key_file.display()));
    }
    // As it is: never put back from a snapshot by an examination.
    options.backup = None;
    let database = match hostrix_database::Database::open(options) {
        Ok(database) => std::sync::Arc::new(database),
        Err(error) => return Base::Unreadable(error.to_string()),
    };
    match database.check_integrity() {
        Ok(Ok(())) => {}
        Ok(Err(reason)) => return Base::Damaged(reason),
        Err(error) => return Base::Unreadable(error.to_string()),
    }
    let stores = hostrix_database::stores::Stores::new(
        database,
        std::sync::Arc::new(hostrix_core::clock::SystemClock),
    );
    let read = async {
        let apps = stores.apps().list().await?;
        let mut domains = Vec::new();
        for app in &apps {
            for domain in stores.domains().of_app(app.id).await? {
                domains.push(DomainFact {
                    hostname: domain.hostname,
                    tls: domain.tls,
                    ends: domain.tls_expires_at,
                });
            }
        }
        let nodes = stores
            .nodes()
            .list()
            .await?
            .into_iter()
            .map(|node| NodeFact {
                name: node.name,
                state: node.state,
                seen: node.last_seen_at,
            })
            .collect();
        hostrix_contracts::prelude::HostrixResult::Ok(Facts {
            containers: apps
                .iter()
                .filter(|app| app.mode == Some(ExecutionMode::Container))
                .count(),
            apps: apps.len(),
            domains,
            nodes,
        })
    };
    match read.await {
        Ok(facts) => Base::Sound(facts),
        Err(error) => Base::Unreadable(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::{HashMap, HashSet};

    use super::*;

    /// A machine made up.
    #[derive(Default)]
    struct Simulated {
        /// What each command answers; absent: not installed.
        programs: HashMap<String, (bool, String)>,
        listening: HashSet<u16>,
        entries: HashMap<PathBuf, Entry>,
        uid: u32,
        disk: Option<(u64, u64)>,
        read_only: bool,
        sockets: HashSet<PathBuf>,
        newest: HashMap<PathBuf, DateTime<Utc>>,
    }

    impl Simulated {
        fn says(&mut self, command: &str, ok: bool, said: &str) {
            self.programs
                .insert(command.to_owned(), (ok, said.to_owned()));
        }

        fn has(&mut self, path: &str, dir: bool, mode: u32, uid: u32) {
            self.entries
                .insert(PathBuf::from(path), Entry { dir, mode, uid });
        }
    }

    impl Host for Simulated {
        fn run(&self, program: &str, args: &[&str]) -> Option<(bool, String)> {
            let installed = self
                .programs
                .keys()
                .any(|command| command.split(' ').next() == Some(program));
            let command = format!("{program} {}", args.join(" "));
            match self.programs.get(&command) {
                Some(answer) => Some(answer.clone()),
                None if installed => Some((false, String::new())),
                None => None,
            }
        }

        fn listens(&self, port: u16) -> bool {
            self.listening.contains(&port)
        }

        fn entry(&self, path: &Path) -> Option<Entry> {
            self.entries.get(path).copied()
        }

        fn uid(&self) -> u32 {
            self.uid
        }

        fn disk(&self, _path: &Path) -> Option<(u64, u64)> {
            self.disk
        }

        fn writable(&self, _dir: &Path) -> bool {
            !self.read_only
        }

        fn answers(&self, socket: &Path) -> bool {
            self.sockets.contains(socket)
        }

        fn newest(&self, dir: &Path) -> Option<DateTime<Utc>> {
            self.newest.get(dir).copied()
        }
    }

    const CONFIG: &str = r#"
[paths]
data_dir = "/var/lib/hostrix"
[api]
public_url = "https://hostrix.example.com/"
[proxy]
acme_email = "admin@example.com"
[cluster]
listen = "0.0.0.0:7443"
[backups]
dir = "/mnt/backups"
passphrase = "correct horse battery staple"
[[alerts.channels]]
name = "chat"
kind = "slack"
url = "https://hooks.example.com/services/T0/B0/hunter2token"
"#;

    fn now() -> DateTime<Utc> {
        chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 22, 12, 0, 0)
            .single()
            .unwrap()
    }

    /// A machine where everything is as it should be.
    fn in_order() -> Simulated {
        let mut host = Simulated {
            uid: 990,
            disk: Some((60 * GIB, 100 * GIB)),
            ..Simulated::default()
        };
        host.says("systemctl --version", true, "systemd 255 (255.4-1ubuntu8)");
        host.says("systemctl is-active hostrixd.service", true, "active");
        host.says("systemctl is-enabled hostrixd.service", true, "enabled");
        host.says("systemctl is-active hostrix-agent.service", true, "active");
        host.says("uname -sr", true, "Linux 6.8.0");
        host.says("nft --version", true, "nftables v1.0.9 (Old Doc Yak #3)");
        host.says("git --version", true, "git version 2.43.0");
        host.listening.extend([7070, 80, 443, 7443]);
        host.has("/etc/hostrix/hostrix.toml", false, 0o640, 0);
        host.has("/var/lib/hostrix", true, 0o750, 990);
        host.has("/var/lib/hostrix/secrets", true, 0o700, 990);
        host.has("/var/lib/hostrix/secrets/database.key", false, 0o600, 990);
        host.has("/mnt/backups", true, 0o750, 990);
        host.has(hostrix_container::DOCKER_SOCKET, false, 0o660, 0);
        host.sockets
            .insert(PathBuf::from(hostrix_container::DOCKER_SOCKET));
        host.sockets
            .insert(PathBuf::from(hostrix_native::broker::SOCKET));
        host.newest.insert(
            PathBuf::from("/mnt/backups"),
            now() - chrono::Duration::hours(3),
        );
        host
    }

    fn facts() -> Facts {
        Facts {
            apps: 3,
            containers: 1,
            domains: vec![DomainFact {
                hostname: "shop.example.com".into(),
                tls: TlsStatus::Active,
                ends: Some(now() + chrono::Duration::days(60)),
            }],
            nodes: vec![NodeFact {
                name: "node-b".into(),
                state: "active".into(),
                seen: Some(now() - chrono::Duration::seconds(5)),
            }],
        }
    }

    fn examined(config: &HostrixConfig, base: &Base, host: &Simulated) -> Report {
        examine(
            &Subject {
                config,
                file: Some(Path::new("/etc/hostrix/hostrix.toml")),
                github_key: Ok(()),
                base,
                plugins: Ok(BTreeSet::new()),
                now: now(),
            },
            host,
        )
    }

    fn found<'a>(report: &'a Report, area: &str, what: &str) -> &'a Finding {
        report
            .findings
            .iter()
            .filter(|f| f.area == area && f.what == what)
            .max_by_key(|f| f.verdict)
            .unwrap_or_else(|| panic!("nothing about {area} / {what}:\n{}", report.text()))
    }

    fn config(toml: &str) -> HostrixConfig {
        let config = HostrixConfig::from_toml_str(toml).unwrap();
        assert_eq!(
            config.paths.database_key(),
            Path::new("/var/lib/hostrix/secrets/database.key")
        );
        config
    }

    #[test]
    fn disks_and_buckets_that_are_copied_nowhere_are_said() {
        let said = |config: &HostrixConfig| {
            let report = examined(config, &Base::Sound(facts()), &in_order());
            let mut all = report.findings.into_iter();
            all.find(|f| (f.area, f.what.as_str()) == ("backups", "copies"))
        };
        let mut config = config(CONFIG);
        assert!(said(&config).is_none());
        config.objects.enabled = true;
        let nowhere = said(&config).unwrap();
        assert_eq!(nowhere.verdict, Verdict::Warning);
        config.objects.enabled = false;
        config.databases.enabled = true;
        assert!(said(&config).unwrap().message.contains("the databases"));
        config.copies.to = vec!["folder".into()];
        assert_eq!(said(&config).unwrap().verdict, Verdict::Ok);
    }

    #[test]
    fn a_server_in_order_has_nothing_to_be_told() {
        let config = config(CONFIG);
        assert_eq!(
            config.api.listen.port(),
            7070,
            "the port the made-up machine answers on"
        );
        let report = examined(&config, &Base::Sound(facts()), &in_order());
        assert_eq!(report.verdict, Verdict::Ok, "{}", report.text());
        assert_eq!(
            report.count(Verdict::Warning) + report.count(Verdict::Problem),
            0
        );
        // Every part of the server is looked at, in this order.
        let mut areas: Vec<&str> = report.findings.iter().map(|f| f.area).collect();
        areas.dedup();
        assert_eq!(
            areas,
            [
                "configuration",
                "permissions",
                "systemd",
                "ports",
                "docker",
                "storage",
                "database",
                "certificates",
                "backups",
                "plugins",
                "agents",
                "versions"
            ]
        );
        assert_eq!(found(&report, "ports", "https").message, "443 answers");
        assert_eq!(
            found(&report, "storage", "disk").message,
            "60 GiB free of 100 (40 % used)"
        );
        assert_eq!(
            found(&report, "database", "pages").message,
            "sound: 3 application(s), 1 domain(s), 1 node(s)"
        );
        assert_eq!(
            found(&report, "certificates", "valid").message,
            "1 valid, the first ends in 60 day(s)"
        );
        assert_eq!(
            found(&report, "backups", "folder").message,
            "the last one is 3 hour(s) old"
        );
        assert_eq!(
            found(&report, "agents", "node node-b").message,
            "heard from 5 second(s) ago"
        );
        assert_eq!(found(&report, "versions", "kernel").message, "Linux 6.8.0");
        let text = report.text();
        assert!(text.starts_with("HOSTRIX doctor · hostrixd "), "{text}");
        assert!(
            text.contains("\nports\n  ok       api: 7070 answers\n"),
            "{text}"
        );
        assert!(text.ends_with(&format!(
            "\n0 problem(s), 0 warning(s), {} fine.\n",
            report.findings.len()
        )));
    }

    #[test]
    fn what_is_wrong_is_said_with_what_to_do_about_it() {
        // Its applications run as users of their own: they need the agent.
        let config = config(&format!(
            "{CONFIG}[deployments]\nnative_isolation = \"systemd\"\n"
        ));
        let mut host = in_order();
        // hostrixd is stopped and another program took its port.
        host.says("systemctl is-active hostrixd.service", false, "failed");
        host.says("systemctl is-enabled hostrixd.service", false, "disabled");
        host.says(
            "systemctl is-active hostrix-agent.service",
            false,
            "inactive",
        );
        host.listening = HashSet::from([80]);
        // Everyone reads the configuration, writes the data, reaches the keys.
        host.has("/etc/hostrix/hostrix.toml", false, 0o644, 0);
        host.has("/var/lib/hostrix", true, 0o777, 990);
        host.has("/var/lib/hostrix/secrets", true, 0o755, 990);
        // No Docker, a full disk that is read-only, a backup of last week.
        host.sockets.clear();
        host.entries
            .remove(Path::new(hostrix_container::DOCKER_SOCKET));
        host.disk = Some((3 * GIB, 100 * GIB));
        host.read_only = true;
        host.newest.insert(
            PathBuf::from("/mnt/backups"),
            now() - chrono::Duration::days(7),
        );
        host.programs.remove("nft --version");
        let mut facts = facts();
        facts.domains = vec![
            DomainFact {
                hostname: "late.example.com".into(),
                tls: TlsStatus::Active,
                ends: Some(now() + chrono::Duration::days(3)),
            },
            DomainFact {
                hostname: "over.example.com".into(),
                tls: TlsStatus::Active,
                ends: Some(now() - chrono::Duration::days(2)),
            },
            DomainFact {
                hostname: "soon.example.com".into(),
                tls: TlsStatus::Active,
                ends: Some(now() + chrono::Duration::days(15)),
            },
            DomainFact {
                hostname: "failed.example.com".into(),
                tls: TlsStatus::Failed,
                ends: None,
            },
            DomainFact {
                hostname: "plain.example.com".into(),
                tls: TlsStatus::None,
                ends: None,
            },
        ];
        facts.nodes = vec![
            NodeFact {
                name: "node-b".into(),
                state: "lost".into(),
                seen: Some(now() - chrono::Duration::minutes(42)),
            },
            NodeFact {
                name: "node-c".into(),
                state: "active".into(),
                seen: None,
            },
            NodeFact {
                name: "gone".into(),
                state: "revoked".into(),
                seen: None,
            },
        ];
        let base = Base::Sound(facts);
        let mut report = examine(
            &Subject {
                config: &config,
                file: Some(Path::new("/etc/hostrix/hostrix.toml")),
                github_key: Err("the key /etc/hostrix/github.pem cannot be read".into()),
                base: &base,
                plugins: Ok(BTreeSet::new()),
                now: now(),
            },
            &host,
        );
        assert_eq!(report.verdict, Verdict::Problem);
        let expected = [
            (
                "configuration",
                "file",
                Verdict::Warning,
                "holds secrets and every user of the server may read it",
            ),
            (
                "configuration",
                "github",
                Verdict::Problem,
                "github.pem cannot be read",
            ),
            (
                "permissions",
                "data",
                Verdict::Problem,
                "every user of the server may write in /var/lib/hostrix",
            ),
            (
                "permissions",
                "keys",
                Verdict::Problem,
                "other users may reach the keys: /var/lib/hostrix/secrets",
            ),
            (
                "systemd",
                "hostrixd",
                Verdict::Warning,
                "does not run (failed)",
            ),
            (
                "systemd",
                "at boot",
                Verdict::Warning,
                "does not start with the server (disabled)",
            ),
            (
                "systemd",
                "hostrix-agent",
                Verdict::Warning,
                "does not run (inactive)",
            ),
            (
                "ports",
                "http",
                Verdict::Problem,
                "hostrixd is stopped and something else listens on 80",
            ),
            ("ports", "https", Verdict::Ok, "443 is free"),
            (
                "docker",
                "engine",
                Verdict::Problem,
                "nothing at /var/run/docker.sock, and 1 application(s) run in a container",
            ),
            (
                "storage",
                "disk",
                Verdict::Problem,
                "3 GiB free of 100 (97 % used)",
            ),
            (
                "storage",
                "writing",
                Verdict::Problem,
                "this user cannot write in /var/lib/hostrix",
            ),
            (
                "certificates",
                "late.example.com",
                Verdict::Problem,
                "its certificate ends in 3 day(s)",
            ),
            (
                "certificates",
                "over.example.com",
                Verdict::Problem,
                "its certificate ended 2 day(s) ago",
            ),
            (
                "certificates",
                "soon.example.com",
                Verdict::Warning,
                "ends in 15 day(s) and was not renewed yet",
            ),
            (
                "certificates",
                "failed.example.com",
                Verdict::Problem,
                "could not be obtained",
            ),
            (
                "certificates",
                "plain.example.com",
                Verdict::Warning,
                "served without HTTPS",
            ),
            ("certificates", "valid", Verdict::Ok, "0 valid"),
            (
                "backups",
                "folder",
                Verdict::Problem,
                "the last one is 168 hour(s) old, one is made every 24",
            ),
            (
                "agents",
                "hostrix-agent",
                Verdict::Warning,
                "does not answer on /run/hostrix/units.sock",
            ),
            (
                "agents",
                "node node-b",
                Verdict::Problem,
                "not heard from for 42 minute(s) (lost)",
            ),
            (
                "agents",
                "node node-c",
                Verdict::Warning,
                "registered, never connected",
            ),
            (
                "versions",
                "nftables",
                Verdict::Warning,
                "nft is not installed",
            ),
        ];
        for (area, what, verdict, said) in expected {
            let finding = found(&report, area, what);
            assert_eq!(
                finding.verdict, verdict,
                "{area} / {what}: {}",
                finding.message
            );
            assert!(
                finding.message.contains(said),
                "{area} / {what}: {}",
                finding.message
            );
            if verdict == Verdict::Problem {
                assert!(finding.advice.is_some(), "{area} / {what} says what to do");
            }
        }
        assert!(
            !report.findings.iter().any(|f| f.what == "node gone"),
            "a node sent away is not waited for"
        );
        let text = report.text();
        assert!(
            text.contains("  problem  http: hostrixd is stopped and something else listens on 80\n           → hostrixd cannot start"),
            "{text}"
        );
        // As JSON, for a program.
        report.findings.truncate(2);
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["verdict"], "problem");
        assert_eq!(json["findings"][0]["area"], "configuration");
        assert_eq!(json["findings"][0]["verdict"], "ok");
        assert_eq!(json["findings"][0]["advice"], serde_json::Value::Null);
        assert_eq!(json["findings"][1]["verdict"], "warning");
    }

    #[test]
    fn the_databases_need_docker() {
        let config = config("[databases]\nenabled = true");
        let subject = Subject {
            config: &config,
            file: None,
            github_key: Ok(()),
            base: &Base::Missing,
            plugins: Ok(BTreeSet::new()),
            now: now(),
        };
        let report = examine(&subject, &Simulated::default());
        assert_eq!(found(&report, "docker", "engine").verdict, Verdict::Problem);
    }

    #[test]
    fn what_cannot_be_known_is_not_guessed() {
        // No systemd, nothing configured, no database yet, as root.
        let config =
            config("[paths]\ndata_dir = \"/var/lib/hostrix\"\n[api]\nlisten = \"0.0.0.0:7000\"");
        let mut host = Simulated::default();
        host.listening.insert(80);
        let report = examine(
            &Subject {
                config: &config,
                file: None,
                github_key: Ok(()),
                base: &Base::Missing,
                plugins: Ok(BTreeSet::new()),
                now: now(),
            },
            &host,
        );
        assert_eq!(report.verdict, Verdict::Warning, "{}", report.text());
        assert_eq!(
            found(&report, "configuration", "file").message,
            "no file: the defaults and the environment"
        );
        assert_eq!(
            found(&report, "systemd", "systemd").verdict,
            Verdict::Warning
        );
        assert_eq!(
            found(&report, "ports", "http").message,
            "something listens on 80"
        );
        assert_eq!(found(&report, "ports", "https").verdict, Verdict::Warning);
        assert!(
            found(&report, "ports", "api")
                .message
                .contains("beyond this server")
        );
        assert!(
            found(&report, "permissions", "user")
                .message
                .starts_with("examined as root")
        );
        assert!(
            found(&report, "permissions", "data")
                .message
                .contains("does not exist yet")
        );
        assert_eq!(found(&report, "permissions", "keys").verdict, Verdict::Ok);
        // Without an application in a container, no Docker is no problem.
        assert_eq!(found(&report, "docker", "engine").verdict, Verdict::Warning);
        assert_eq!(found(&report, "storage", "disk").verdict, Verdict::Warning);
        assert_eq!(found(&report, "database", "file").verdict, Verdict::Ok);
        assert_eq!(
            found(&report, "backups", "destination").verdict,
            Verdict::Warning
        );
        assert_eq!(
            found(&report, "configuration", "alerts").verdict,
            Verdict::Warning
        );
        assert!(!report.findings.iter().any(|f| f.area == "certificates"));
        assert!(!report.findings.iter().any(|f| f.what == "kernel"));

        // The database of a hostrixd that runs is left to it; one that does
        // not open or is damaged is a problem.
        for (base, verdict, said) in [
            (Base::InUse, Verdict::Ok, "hostrixd runs and holds it"),
            (
                Base::Unreadable("wrong key".into()),
                Verdict::Problem,
                "cannot be opened: wrong key",
            ),
        ] {
            let report = examined(&config, &base, &host);
            let finding = found(&report, "database", "file");
            assert_eq!(finding.verdict, verdict);
            assert!(finding.message.contains(said), "{}", finding.message);
        }
        let report = examined(&config, &Base::Damaged("page 12".into()), &host);
        assert_eq!(
            found(&report, "database", "pages").message,
            "damaged: page 12"
        );
        // Another user than the one the data belongs to.
        host.uid = 1000;
        host.has("/var/lib/hostrix", true, 0o750, 990);
        let report = examined(&config, &Base::Missing, &host);
        assert_eq!(
            found(&report, "permissions", "data").message,
            "/var/lib/hostrix belongs to user 990, not to this one (1000)"
        );
        // Nodes, and nothing listening for them.
        let nodes = Base::Sound(Facts {
            nodes: facts().nodes,
            ..Facts::default()
        });
        let report = examined(&config, &nodes, &host);
        assert_eq!(found(&report, "agents", "nodes").verdict, Verdict::Problem);
        let alone = examined(&config, &Base::Sound(Facts::default()), &host);
        assert_eq!(found(&alone, "agents", "nodes").message, "none: one server");
        assert_eq!(found(&alone, "certificates", "valid").message, "no domain");
    }

    #[test]
    fn the_plugins_are_said_with_what_keeps_them_from_running() {
        let with = |enabled: bool, installed: Result<&[&str], &str>, host: &Simulated| {
            let config = config(&format!(
                r#"
[paths]
data_dir = "/var/lib/hostrix"
[plugins]
enabled = {enabled}
[[plugins.publishers]]
name = "acme"
keys = ["{}"]
plugins = ["pager"]
[[alerts.channels]]
name = "phone"
kind = "plugin"
plugin = "pager"
"#,
                "0123".repeat(16)
            ));
            examine(
                &Subject {
                    config: &config,
                    file: None,
                    github_key: Ok(()),
                    base: &Base::Missing,
                    plugins: installed
                        .map(|names| names.iter().map(|n| (*n).to_owned()).collect())
                        .map_err(str::to_owned),
                    now: now(),
                },
                host,
            )
        };
        let mut host = in_order();
        let off = with(false, Ok(&["pager"]), &host);
        assert_eq!(
            found(&off, "plugins", "external plugins").verdict,
            Verdict::Ok
        );
        let channel = found(&off, "plugins", "channel phone");
        assert_eq!(channel.verdict, Verdict::Warning);
        assert!(channel.message.contains("the plugins are off"));
        assert!(!off.findings.iter().any(|f| f.what == "sandbox"));

        // On, and nothing to isolate them with.
        let bare = with(true, Ok(&[]), &host);
        for what in ["sandbox", "channel phone"] {
            let finding = found(&bare, "plugins", what);
            assert_eq!(finding.verdict, Verdict::Problem, "{}", finding.message);
            assert!(finding.advice.is_some());
        }
        host.says("bwrap --version", true, "bubblewrap 0.9.0");
        let sandbox = format!("bwrap {}", SANDBOX.join(" "));
        host.says(&sandbox, false, "setting up uid map: Permission denied");
        host.says(&format!("cat {RESTRICTED}"), true, "1");
        let restricted = with(true, Ok(&["pager"]), &host);
        assert_eq!(
            found(&restricted, "plugins", "sandbox").message,
            "bubblewrap 0.9.0"
        );
        assert_eq!(
            found(&restricted, "plugins", "channel phone").verdict,
            Verdict::Ok
        );
        let namespaces = found(&restricted, "plugins", "namespaces");
        assert_eq!(namespaces.verdict, Verdict::Problem);
        assert!(namespaces.message.contains("uid map"));
        assert!(namespaces.advice.as_ref().unwrap().contains("AppArmor"));
        host.says(&format!("cat {RESTRICTED}"), false, "");
        let refused = with(true, Ok(&["pager"]), &host);
        let namespaces = found(&refused, "plugins", "namespaces");
        assert!(namespaces.advice.as_ref().unwrap().contains("LXC"));
        // Restricted, but with a profile: what counts is that it works.
        host.says(&sandbox, true, "");
        host.says(&format!("cat {RESTRICTED}"), true, "1");
        let allowed = with(true, Ok(&["pager"]), &host);
        assert!(!allowed.findings.iter().any(|f| f.what == "namespaces"));

        // What was decided does not read: it is not taken for nothing.
        let damaged = with(true, Err("state.json: expected value"), &host);
        assert_eq!(
            found(&damaged, "plugins", "installed").verdict,
            Verdict::Problem
        );
        assert!(!damaged.findings.iter().any(|f| f.what == "channel phone"));
    }

    #[test]
    fn the_plugins_installed_are_read_as_hostrixd_left_them() {
        let dir = tempfile::tempdir().unwrap();
        let config = HostrixConfig::from_toml_str(&format!(
            "[paths]\ndata_dir = {:?}\n",
            dir.path().display().to_string()
        ))
        .unwrap();
        assert_eq!(installed_plugins(&config), Ok(BTreeSet::new()));
        assert!(!config.paths.plugins().exists(), "nothing is made");
        std::fs::create_dir_all(config.paths.plugins()).unwrap();
        let file = config.paths.plugins().join("state.json");
        std::fs::write(
            &file,
            r#"{"format":1,"installed":{"pager":{"version":"1.0.0"}},"highest":{},"revoked":[]}"#,
        )
        .unwrap();
        assert_eq!(installed_plugins(&config), Ok(["pager".to_owned()].into()));
        std::fs::write(&file, "{").unwrap();
        let why = installed_plugins(&config).unwrap_err();
        assert!(why.contains("state.json"), "{why}");
    }

    #[test]
    fn the_report_holds_no_secret() {
        // Made here, so that nothing that looks like a key is in a file.
        let key = "0123".repeat(16);
        let config = config(&format!(
            r#"
[paths]
data_dir = "/var/lib/hostrix"
[database]
encryption_key = "{key}"
[github]
app_id = 1
private_key_path = "/etc/hostrix/github.pem"
webhook_secret = "whsec-of-github"
[backups]
passphrase = "correct horse battery staple"
[backups.s3]
endpoint = "https://s3.example.com"
bucket = "hostrix-backups"
region = "auto"
access_key_id = "AKIDEXAMPLE7"
secret_access_key = "s3-secret-key-value"
[alerts.smtp]
host = "smtp.example.com"
username = "ops"
password = "smtp-pass-word"
from = "hostrix@example.com"
[[alerts.channels]]
name = "chat"
kind = "slack"
url = "https://hooks.example.com/services/T0/B0/hunter2token"
[[alerts.channels]]
name = "hook"
kind = "webhook"
url = "https://example.com/in"
secret = "signing-secret-1"
[plugins.given.pushover]
settings = {{ priority = "1" }}
secrets = {{ token = "plugin-token-1" }}
"#
        ));
        let secrets = secrets_of(&config);
        assert_eq!(secrets.len(), 10, "{secrets:?}");
        assert!(secrets.iter().any(|s| s == "plugin-token-1"));
        // Even when an error of the server repeats one.
        let base = Base::Unreadable(format!("the key {key} is refused"));
        let report = examine(
            &Subject {
                config: &config,
                file: Some(Path::new("/etc/hostrix/hostrix.toml")),
                github_key: Err(
                    "whsec-of-github, smtp-pass-word and plugin-token-1 were in an error".into(),
                ),
                base: &base,
                plugins: Ok(BTreeSet::new()),
                now: now(),
            },
            &in_order(),
        );
        let said = format!(
            "{}\n{}",
            report.text(),
            serde_json::to_string(&report).unwrap()
        );
        for secret in &secrets {
            assert!(
                !said.contains(secret.as_str()),
                "a secret is in the report:\n{said}"
            );
        }
        assert!(
            said.contains("cannot be opened: the key *** is refused"),
            "{said}"
        );
        assert!(said.contains("***, *** and *** were in an error"), "{said}");
        // What is not a secret is said: where, not what.
        assert!(
            said.contains("sent to the bucket hostrix-backups"),
            "{said}"
        );
        assert!(said.contains("2 channel(s)"));
    }

    #[test]
    fn the_real_machine_answers() {
        use std::os::unix::fs::PermissionsExt;
        let machine = Machine;
        assert_eq!(
            machine.run("sh", &["-c", "echo ' first '; echo second"]),
            Some((true, "first".into()))
        );
        assert_eq!(
            machine.run("sh", &["-c", "echo no; exit 3"]),
            Some((false, "no".into()))
        );
        assert_eq!(machine.run("hostrix-no-such-program", &[]), None);
        // One that hangs is stopped, not waited for.
        let started = std::time::Instant::now();
        assert_eq!(
            run_within("sleep", &["30"], Duration::from_millis(200)),
            Some((false, String::new()))
        );
        assert!(started.elapsed() < Duration::from_secs(5));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(machine.listens(port));
        // A port held without listening: one only given back could be taken
        // by another program before it is looked at.
        let held = tokio::net::TcpSocket::new_v4().unwrap();
        held.bind(([127, 0, 0, 1], 0).into()).unwrap();
        assert!(!machine.listens(held.local_addr().unwrap().port()));

        let dir = tempfile::tempdir().unwrap();
        assert_eq!(machine.newest(dir.path()), None);
        let file = dir.path().join("key");
        std::fs::write(&file, "k").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let entry = machine.entry(&file).unwrap();
        assert_eq!(
            (entry.dir, entry.mode, entry.uid),
            (false, 0o600, machine.uid())
        );
        assert!(machine.entry(dir.path()).unwrap().dir);
        assert_eq!(machine.entry(&dir.path().join("nothing")), None);
        let written = machine.newest(dir.path()).unwrap();
        assert!((Utc::now() - written).num_seconds().abs() < 60);
        assert!(machine.writable(dir.path()));
        assert!(!machine.writable(&dir.path().join("nothing")));
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "trying to write leaves nothing behind"
        );
        let (free, total) = machine.disk(&dir.path().join("not/there/yet")).unwrap();
        assert!(free <= total && total > 0);

        let socket = dir.path().join("agent.sock");
        assert!(!machine.answers(&socket));
        let _listening = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(machine.answers(&socket));
    }

    #[tokio::test]
    async fn the_database_is_read_without_being_changed() {
        use hostrix_database::stores::NewApp;
        let dir = tempfile::tempdir().unwrap();
        let config = HostrixConfig::from_toml_str(&format!(
            "[paths]\ndata_dir = {:?}",
            dir.path().display().to_string()
        ))
        .unwrap();
        let options = || {
            hostrix_database::DatabaseOptions::new(
                config.paths.database(),
                config.paths.database_key(),
            )
        };
        // None yet: none is made, nor its key.
        assert_eq!(read_base(&config, options(), false).await, Base::Missing);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        {
            let database =
                std::sync::Arc::new(hostrix_database::Database::open(options()).unwrap());
            hostrix_database::migrations::migrate(&database)
                .await
                .unwrap();
            let stores = hostrix_database::stores::Stores::new(
                database,
                std::sync::Arc::new(hostrix_core::clock::SystemClock),
            );
            let shop = stores.apps().create(NewApp::new("shop")).await.unwrap();
            stores.apps().create(NewApp::new("blog")).await.unwrap();
            let production = stores.environments().of_app(shop.id).await.unwrap()[0].id;
            stores
                .domains()
                .add(production, "shop.example.com")
                .await
                .unwrap();
            stores.nodes().register("node-b", None).await.unwrap();
        }
        // Held by a hostrixd that runs: left alone.
        assert_eq!(read_base(&config, options(), true).await, Base::InUse);
        // A program another test starts at this very moment holds, until it
        // runs, a copy of the lock just let go: the next look finds it free.
        let mut tries = 0;
        let facts = loop {
            match read_base(&config, options(), false).await {
                Base::Sound(facts) => break facts,
                Base::Unreadable(why) if why.contains("already open") && tries < 100 => {
                    tries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                other => panic!("it is sound: {other:?}"),
            }
        };
        assert_eq!((facts.apps, facts.containers), (2, 0));
        assert_eq!(facts.domains.len(), 1);
        assert_eq!(
            (facts.domains[0].hostname.as_str(), facts.domains[0].ends),
            ("shop.example.com", None)
        );
        assert_eq!(facts.nodes.len(), 1);
        assert_eq!(
            (facts.nodes[0].name.as_str(), facts.nodes[0].seen),
            ("node-b", None)
        );

        // Its key gone: said, and no new key is written in its place.
        std::fs::remove_file(config.paths.database_key()).unwrap();
        let Base::Unreadable(why) = read_base(&config, options(), false).await else {
            panic!("it cannot be read");
        };
        assert!(
            why.starts_with("its key ") && why.ends_with(" is missing"),
            "{why}"
        );
        assert!(!config.paths.database_key().exists());
    }
}
