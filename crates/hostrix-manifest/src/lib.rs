//! # Hostrix hostrix-manifest
//!
//! The `hostrix.toml` an application may keep at the root of its
//! repository, to say what detection cannot guess or to override it. Every
//! part is optional: a repository without the file is deployed from what
//! is detected alone.
//!
//! ```toml
//! [app]
//! stack = "rust"            # rust, node, python, go, php, ruby, elixir, java, dotnet, rythme, static, docker, wasm
//! mode = "native"           # or "container"
//! root = "services/api"     # where the project is, in a monorepo
//!
//! [build]
//! command = "cargo build --release --locked"
//! test = "cargo test --release --locked"   # a failure stops the deployment
//! output = "target/release/api"
//! memory_mib = 4096
//! timeout_secs = 1800
//! env = { RUSTFLAGS = "-C target-cpu=native" }
//!
//! [run]
//! command = "./target/release/api --port $PORT"
//! port = 8080
//! instances = 2
//! memory_mib = 512
//! volumes = { data = "/var/lib/data" }   # kept across deployments (containers)
//!
//! [function]                # a WebAssembly component answering HTTP requests
//! file = "dist/app.wasm"    # found by itself in a Rust project (`wstd`)
//! memory_mib = 128          # those of one request
//! timeout_secs = 30
//! concurrency = 64          # requests answered at once by an instance
//! outbound = ["api.example.com"]   # what it may call; nothing by default
//!
//! [health]
//! path = "/health"         # or command = "./healthcheck", or tcp = true
//! interval_secs = 10
//! timeout_secs = 3
//! grace_secs = 30
//! healthy_threshold = 1     # consecutive successes to be healthy
//! unhealthy_threshold = 3   # consecutive failures to be unhealthy
//!
//! [deploy]
//! branch = "main"
//! auto = true
//!
//! [placement]               # in a cluster: on its nodes
//! nodes = true
//!
//! [queues.emails]           # its messages, given to a path one by one
//! path = "/emails"
//!
//! [[triggers]]              # or event = "deployment_succeeded"
//! schedule = "0 3 * * *"
//! path = "/clean"          # or command = "python manage.py clean"
//!
//! [[workflows.order.steps]] # each step after those it names
//! name = "ship"
//! path = "/ship"
//! after = ["pay"]
//!
//! [env]                     # plain settings; secrets go in the dashboard
//! RUST_LOG = "info"
//! ```
//!
//! Unknown keys are errors (a typo must not be silently ignored), and every
//! problem is reported at once, with where it is.
//!
//! [`plan::plan`] puts the manifest and the detection together into the
//! final [`Plan`]: how the application is built, started and checked.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use hostrix_contracts::execution::{Queue, Trigger, Triggers, Workflow};
use hostrix_contracts::function::FunctionSpec;
use hostrix_contracts::model::{ExecutionMode, Stack, is_process_name};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_detector::packages::is_package;
use hostrix_scheduler::Schedule;
use serde::{Deserialize, Serialize};

pub mod credentials;
pub mod dotenv;
pub mod plan;
pub mod proposal;

pub use hostrix_detector::needs::looks_secret;
pub use plan::{Origin, Plan, plan_for};

/// The name of the file, at the root of the repository.
pub const FILE_NAME: &str = "hostrix.toml";
/// A manifest larger than this is refused.
pub const MAX_BYTES: usize = 64 * 1024;
/// The most instances a manifest may ask for.
pub const MAX_INSTANCES: u16 = 32;
/// The longest command.
pub const MAX_COMMAND: usize = 4096;
/// Variables HOSTRIX sets itself.
pub const RESERVED_VARIABLES: &[&str] = &["PORT", "HOST"];

/// The `hostrix.toml` of an application.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Manifest {
    /// What the application is.
    pub app: AppSection,
    /// How it is built.
    pub build: BuildSection,
    /// How it runs.
    pub run: RunSection,
    /// The processes that run beside its web instances: a queue of tasks, a
    /// scheduler.
    pub workers: BTreeMap<String, WorkerSection>,
    /// How it is hosted, when it is a function.
    pub function: FunctionSection,
    /// How its health is checked.
    pub health: HealthSection,
    /// When it is deployed.
    pub deploy: DeploySection,
    /// How the proxy spreads its requests: `balance = "round_robin"` (the
    /// default), `"least_connections"` or `"latency"`, `sticky = true` to keep each
    /// client on its instance.
    pub routing: hostrix_contracts::model::Routing,
    /// What is done before the instances: `cache = true` to give again the
    /// answers that may be shared, `rules` for how long by path, `limit`
    /// for how many requests an address makes, `block` for the networks
    /// refused, `nodes = true` for the edges to answer for it.
    pub edge: hostrix_contracts::edge::EdgePolicy,
    /// Who may enter: `people = "members"` for those who see the
    /// application in HOSTRIX, `"signed-in"` for whoever has an account;
    /// `public` for the paths everybody reaches.
    pub access: hostrix_contracts::access::AccessPolicy,
    /// Where its instances run, in a cluster: `nodes = true` for the nodes
    /// (the server of hostrixd when none can), `labels = { zone = "a" }`
    /// for those that have these labels only.
    pub placement: hostrix_contracts::model::Placement,
    /// How a canary release takes the traffic (`[deploy] strategy =
    /// "canary"`): `initial_percent`, `steps`, `observe_secs`,
    /// `max_error_percent`, `max_p95_ms`, `min_requests`.
    pub canary: hostrix_contracts::model::CanaryPolicy,
    /// Its database migrations, for what they forbid: going back over a
    /// destructive one.
    pub migrations: MigrationsSection,
    /// Its queues: the path their messages go to.
    pub queues: BTreeMap<String, Queue>,
    /// The paths events and hours call.
    pub triggers: Vec<Trigger>,
    /// Its workflows: steps in an order, each a path.
    pub workflows: BTreeMap<String, Workflow>,
    /// Plain environment variables, for the build and the run.
    pub env: BTreeMap<String, String>,
}

/// `[app]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSection {
    /// The technology, when detection should not decide.
    pub stack: Option<Stack>,
    /// Native process or container.
    pub mode: Option<ExecutionMode>,
    /// The directory of the project, relative to the repository.
    pub root: Option<String>,
    /// The packages of Debian or Ubuntu it needs around it (`ffmpeg`), in
    /// place of those found.
    pub packages: Option<Vec<String>>,
}

/// `[migrations]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MigrationsSection {
    /// Folders of migrations HOSTRIX does not find by itself, relative to
    /// the project.
    pub paths: Vec<String>,
    /// Whether the releases made with it migrate destructively in a way
    /// their files do not show.
    pub destructive: bool,
}

/// `[build]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildSection {
    /// The build command, run by a shell in the project directory.
    pub command: Option<String>,
    /// The tests, run after the build; a failure stops the deployment.
    pub test: Option<String>,
    /// The Dockerfile that makes the image, relative to the project, when it is
    /// not at its root under its usual name.
    pub dockerfile: Option<String>,
    /// The stage of the Dockerfile that makes it, when it is not the last.
    pub target: Option<String>,
    /// What the build produces (a file or a directory), relative to the project.
    pub output: Option<String>,
    /// The memory of the build, in mebibytes.
    pub memory_mib: Option<u32>,
    /// How long the build may take, in seconds.
    pub timeout_secs: Option<u32>,
    /// Plain variables for the build only.
    pub env: BTreeMap<String, String>,
}

/// `[run]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunSection {
    /// The command that starts the application.
    pub command: Option<String>,
    /// The port it listens on, when it does not read `$PORT`.
    pub port: Option<u16>,
    /// How many instances run.
    pub instances: Option<u16>,
    /// The memory of an instance, in mebibytes.
    pub memory_mib: Option<u32>,
    /// Thousandths of a CPU for an instance (1000 = one CPU).
    pub cpu_millis: Option<u32>,
    /// Stopped after this many seconds without a request, in production; the
    /// next request starts it again. Nothing: it always runs.
    pub sleep_after_secs: Option<u32>,
    /// Persistent volumes: their name and where they are mounted
    /// (containers).
    pub volumes: BTreeMap<String, String>,
}

/// `[workers.NAME]`: a process that runs beside the web instances, and that
/// nobody visits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerSection {
    /// The command that starts it, when the `Procfile` does not say it.
    pub command: Option<String>,
    /// How many of them run; 0: none.
    pub instances: Option<u16>,
    /// The memory of each, in mebibytes; that of the web instances otherwise.
    pub memory_mib: Option<u32>,
    /// Thousandths of a CPU for each (1000 = one CPU).
    pub cpu_millis: Option<u32>,
}

/// `[function]`: a WebAssembly component that answers HTTP requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FunctionSection {
    /// The component, relative to the project, when it is not found by
    /// itself.
    pub file: Option<String>,
    /// The memory a request may use, in mebibytes.
    pub memory_mib: Option<u32>,
    /// The time a request may take, in seconds.
    pub timeout_secs: Option<u32>,
    /// How many requests an instance answers at once.
    pub concurrency: Option<u16>,
    /// The hosts it may call over HTTP: `api.example.com`, `*.example.com`,
    /// or `*`.
    pub outbound: Vec<String>,
}

impl FunctionSection {
    /// The function of `file`, as this section says.
    pub fn spec(&self, file: &str) -> FunctionSpec {
        let usual = FunctionSpec::new(file.trim_start_matches("./"));
        FunctionSpec {
            memory_mib: self.memory_mib.unwrap_or(usual.memory_mib),
            timeout_secs: self.timeout_secs.unwrap_or(usual.timeout_secs),
            concurrency: self.concurrency.unwrap_or(usual.concurrency),
            outbound: self.outbound.clone(),
            file: usual.file,
        }
    }
}

/// `[health]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthSection {
    /// The HTTP path answering 2xx when the application is well.
    pub path: Option<String>,
    /// A command that exits with 0 when the application is well (`$PORT`
    /// is its port).
    pub command: Option<String>,
    /// Whether an open port is enough.
    pub tcp: Option<bool>,
    /// Whether it is enough that it runs: it answers nobody, as a bot.
    pub running: Option<bool>,
    /// Consecutive successes before an instance counts as healthy.
    pub healthy_threshold: Option<u32>,
    /// Consecutive failures before an instance counts as unhealthy.
    pub unhealthy_threshold: Option<u32>,
    /// Seconds between two checks.
    pub interval_secs: Option<u32>,
    /// Seconds a check may take.
    pub timeout_secs: Option<u32>,
    /// Seconds a new instance has to become healthy.
    pub grace_secs: Option<u32>,
}

/// `[deploy]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeploySection {
    /// The branch deployed.
    pub branch: Option<String>,
    /// Whether a push to that branch deploys.
    pub auto: Option<bool>,
    /// How a release replaces the one before: `standard`, `zero_downtime`
    /// (the default), `blue_green`, `canary`.
    pub strategy: Option<hostrix_contracts::model::Strategy>,
    /// The command run once with each new release, before its instances start:
    /// a migration. Its failure stops the deployment. That of the `Procfile`
    /// (`release`) when it is not said; empty, none.
    pub command: Option<String>,
    /// How long it may take.
    pub command_timeout_secs: Option<u32>,
    /// Whether the previews of the pull requests run it, and the background
    /// processes: they often have the variables of production.
    pub in_previews: bool,
}

impl Manifest {
    /// Reads a manifest from its text, checking everything.
    pub fn parse(text: &str) -> HostrixResult<Self> {
        if text.len() > MAX_BYTES {
            return Err(HostrixError::invalid(format!(
                "{FILE_NAME} is larger than {} KiB",
                MAX_BYTES / 1024
            )));
        }
        let manifest: Manifest = toml::from_str(text).map_err(|e| {
            HostrixError::invalid(format!("{FILE_NAME}: {}", e.to_string().trim_end()))
        })?;
        let problems = manifest.problems();
        if problems.is_empty() {
            Ok(manifest)
        } else {
            Err(HostrixError::invalid(format!(
                "{FILE_NAME}:\n- {}",
                problems.join("\n- ")
            )))
        }
    }

    /// What a `hostrix.toml` that says the same holds.
    pub fn to_toml(&self) -> HostrixResult<String> {
        toml::to_string(self).map_err(|e| HostrixError::other(format!("writing {FILE_NAME}: {e}")))
    }

    /// Reads `hostrix.toml` at the root of the checkout in `dir`; `None`
    /// when there is none.
    pub fn read(dir: &Path) -> HostrixResult<Option<Self>> {
        let path = dir.join(FILE_NAME);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() {
            return Err(HostrixError::invalid(format!(
                "{FILE_NAME} must be a plain file (not a link or a directory)"
            )));
        }
        if meta.len() > MAX_BYTES as u64 {
            return Err(HostrixError::invalid(format!(
                "{FILE_NAME} is larger than {} KiB",
                MAX_BYTES / 1024
            )));
        }
        Self::from_bytes(&std::fs::read(&path)?).map(Some)
    }

    /// Reads a manifest from the bytes of the file.
    pub fn from_bytes(bytes: &[u8]) -> HostrixResult<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| HostrixError::invalid(format!("{FILE_NAME} is not UTF-8 text")))?;
        Self::parse(text)
    }

    /// What starts executions of the application.
    pub fn triggers(&self) -> Triggers {
        Triggers {
            queues: self.queues.clone(),
            triggers: self.triggers.clone(),
            workflows: self.workflows.clone(),
        }
    }

    /// Every problem of the manifest, at once.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(root) = &self.app.root {
            check_relative("app.root", root, &mut out);
        }
        for name in self.app.packages.iter().flatten() {
            // Written in the Dockerfile.
            if !is_package(name) {
                out.push(format!(
                    "app.packages: {name:?} is not the name of a package of Debian or Ubuntu"
                ));
            }
        }
        if let Some(output) = &self.build.output {
            check_relative("build.output", output, &mut out);
        }
        if let Some(dockerfile) = &self.build.dockerfile {
            check_relative("build.dockerfile", dockerfile, &mut out);
        }
        // Written in the Dockerfile.
        let named = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if let Some(target) = &self.build.target
            && (target.is_empty() || !target.chars().all(named))
        {
            out.push(format!(
                "build.target: {target:?} is not the name of a stage"
            ));
        }
        if self.function != FunctionSection::default() {
            let file = self.function.file.as_deref().unwrap_or("app.wasm");
            if let Err(error) = self.function.spec(file).check() {
                out.push(error.to_string());
            }
            if self.app.mode == Some(ExecutionMode::Container) {
                out.push(
                    "app.mode: a function needs no container, HOSTRIX hosts it itself".to_owned(),
                );
            }
            if self.run.command.is_some() {
                out.push("run.command: a function is started by HOSTRIX itself".to_owned());
            }
        }
        let workers = self.workers.iter();
        let workers = workers.map(|(name, w)| (format!("workers.{name}.command"), &w.command));
        let commands = [
            ("build.command", &self.build.command),
            ("build.test", &self.build.test),
            ("run.command", &self.run.command),
            ("deploy.command", &self.deploy.command),
        ];
        let commands = commands.map(|(name, command)| (name.to_owned(), command));
        for (name, command) in commands.into_iter().chain(workers) {
            if let Some(command) = command {
                if command.trim().is_empty() && name != "deploy.command" {
                    out.push(format!("{name} is empty"));
                } else if command.len() > MAX_COMMAND {
                    out.push(format!("{name} is longer than {MAX_COMMAND} characters"));
                } else if command.contains('\0') {
                    out.push(format!("{name} contains a NUL character"));
                }
            }
        }
        out.extend(self.triggers().problems());
        out.extend(self.edge.problems());
        out.extend(self.access.problems());
        for trigger in &self.triggers {
            if let Some(schedule) = &trigger.schedule
                && let Err(error) = Schedule::parse(schedule)
            {
                out.push(format!("triggers ({}): {error}", trigger.target()));
            }
        }
        if let Some(secs) = self.run.sleep_after_secs
            && !(60..=86_400).contains(&secs)
        {
            out.push(format!(
                "run.sleep_after_secs ({secs}) must be between 60 and 86400"
            ));
        }
        if let Some(port) = self.run.port
            && port < 1024
        {
            out.push(format!(
                "run.port ({port}) must be 1024 or above: applications do not run as root"
            ));
        }
        for (name, worker) in &self.workers {
            if !is_process_name(name) || matches!(name.as_str(), "web" | "release") {
                out.push(format!(
                    "workers: {name:?} is not a name for a process (letters, digits, - and _, 32 \
                     at most, but web and release)"
                ));
            }
            if worker.instances.is_some_and(|n| n > MAX_INSTANCES) {
                out.push(format!(
                    "workers.{name}.instances must be at most {MAX_INSTANCES}"
                ));
            }
            for (field, value, least) in [
                ("memory_mib", worker.memory_mib, 16),
                ("cpu_millis", worker.cpu_millis, 10),
            ] {
                if value.is_some_and(|value| value < least) {
                    out.push(format!("workers.{name}.{field} must be at least {least}"));
                }
            }
        }
        if !self.workers.is_empty() && self.function != FunctionSection::default() {
            out.push("workers: a function has no process beside it".to_owned());
        }
        if let Some(instances) = self.run.instances
            && !(1..=MAX_INSTANCES).contains(&instances)
        {
            out.push(format!(
                "run.instances ({instances}) must be between 1 and {MAX_INSTANCES}"
            ));
        }
        for (name, value, min) in [
            ("build.memory_mib", self.build.memory_mib, 64),
            ("run.memory_mib", self.run.memory_mib, 16),
            ("run.cpu_millis", self.run.cpu_millis, 10),
            ("build.timeout_secs", self.build.timeout_secs, 10),
            (
                "deploy.command_timeout_secs",
                self.deploy.command_timeout_secs,
                1,
            ),
            ("health.interval_secs", self.health.interval_secs, 1),
            ("health.timeout_secs", self.health.timeout_secs, 1),
        ] {
            if let Some(value) = value
                && value < min
            {
                out.push(format!("{name} ({value}) must be at least {min}"));
            }
        }
        if let (Some(timeout), Some(interval)) =
            (self.health.timeout_secs, self.health.interval_secs)
            && timeout > interval
        {
            out.push(format!(
                "health.timeout_secs ({timeout}) must not be longer than health.interval_secs ({interval})"
            ));
        }
        let kinds = [
            self.health.path.is_some(),
            self.health.command.is_some(),
            self.health.tcp == Some(true),
            self.health.running == Some(true),
        ];
        if kinds.iter().filter(|k| **k).count() > 1 {
            out.push("health: choose one of path, command, tcp and running".to_owned());
        }
        if let Some(command) = &self.health.command
            && (command.trim().is_empty() || command.len() > MAX_COMMAND)
        {
            out.push(format!(
                "health.command must hold 1 to {MAX_COMMAND} characters"
            ));
        }
        for (name, value) in [
            ("health.healthy_threshold", self.health.healthy_threshold),
            (
                "health.unhealthy_threshold",
                self.health.unhealthy_threshold,
            ),
        ] {
            if let Some(value) = value
                && !(1..=10).contains(&value)
            {
                out.push(format!("{name} ({value}) must be between 1 and 10"));
            }
        }
        if let Some(path) = &self.health.path
            && (!path.starts_with('/') || path.contains(char::is_whitespace) || path.contains('#'))
        {
            out.push(format!(
                "health.path ({path:?}) must be a path starting with /, like \"/health\""
            ));
        }
        if let Some(branch) = &self.deploy.branch {
            let valid = !branch.is_empty()
                && !branch.starts_with('-')
                && !branch.starts_with('/')
                && !branch.ends_with('/')
                && !branch.ends_with(".lock")
                && !branch.contains("..")
                && !branch.contains("//")
                && !branch.contains("@{")
                && !branch
                    .chars()
                    .any(|c| c.is_control() || " ~^:?*[\\".contains(c));
            if !valid {
                out.push(format!(
                    "deploy.branch ({branch:?}) is not a valid branch name"
                ));
            }
        }
        for (name, path) in &self.run.volumes {
            if !volume_name(name) {
                out.push(format!(
                    "run.volumes.{name} is not a volume name (lowercase letters, digits, - and _)"
                ));
            }
            if !volume_path(path) {
                out.push(format!(
                    "run.volumes.{name} ({path:?}) must be an absolute path inside the container"
                ));
            }
        }
        for (section, env) in [("env", &self.env), ("build.env", &self.build.env)] {
            for (name, value) in env {
                check_variable(section, name, &mut out);
                // Named, never repeated: the message goes in logs.
                if let Some(what) = credentials::credential(value) {
                    out.push(format!(
                        "{section}.{name} holds {what}: a secret never goes in hostrix.toml, \
                         which everyone who reads the repository reads. Set it as a secret of \
                         the application instead"
                    ));
                }
            }
        }
        if !self.placement.nodes && !self.placement.labels.is_empty() {
            out.push(
                "placement.labels chooses among the nodes: add placement.nodes = true".to_owned(),
            );
        }
        let apart = self.placement.spread != hostrix_contracts::model::Spread::Node;
        if !self.placement.nodes && (apart || !self.placement.regions.is_empty()) {
            out.push(
                "placement.regions and placement.spread choose among the nodes: add \
                 placement.nodes = true"
                    .to_owned(),
            );
        }
        for country in &self.placement.countries {
            if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
                out.push(format!(
                    "placement.countries: `{country}` is not a country: two capital letters, as FR"
                ));
            }
        }
        out.extend(self.canary.problems());
        for path in &self.migrations.paths {
            check_relative("migrations.paths", path, &mut out);
        }
        out
    }
}

/// A name of volume: lowercase letters, digits, `-` and `_`, at most 32.
pub(crate) fn volume_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Where a volume is mounted: an absolute path inside the container.
pub(crate) fn volume_path(path: &str) -> bool {
    path.starts_with('/')
        && path != "/"
        && !path.split('/').any(|part| part == "..")
        && !path.contains(':')
}

/// A path inside the repository: relative, without `..`.
fn check_relative(name: &str, path: &str, out: &mut Vec<String>) {
    let inside = !path.trim().is_empty()
        && !path.contains('\\')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !inside {
        out.push(format!(
            "{name} ({path:?}) must be a relative path inside the repository"
        ));
    }
}

/// A variable name: letters, digits and `_`, not starting with a digit,
/// not one HOSTRIX sets.
fn check_variable(section: &str, name: &str, out: &mut Vec<String>) {
    let valid = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        out.push(format!(
            "{section}.{name} is not a valid variable name (letters, digits and _)"
        ));
    } else if RESERVED_VARIABLES.contains(&name) || name.starts_with("HOSTRIX_") {
        out.push(format!("{section}.{name} is set by HOSTRIX itself"));
    }
}

#[cfg(test)]
mod tests;
