//! The final manifest: what HOSTRIX will do with a repository, every
//! value taken from `hostrix.toml` when it says so, else from what was
//! detected, else from a default, and each one remembering where it came
//! from so the dashboard can show it.
//!
//! - the **stack** and the **framework** come from the detection unless
//!   `app.stack` names another one;
//! - the **mode** is a container for a Dockerfile, else a native process;
//! - **static** sites (plain files, or a build whose output is served) have
//!   nothing to start;
//! - the **port** is fixed only when the manifest or the Dockerfile says
//!   so; otherwise HOSTRIX chooses one and gives it in `$PORT`;
//! - the **health** check is HTTP on the path given or detected, else a TCP
//!   connection to the port.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use hostrix_contracts::execution::Triggers;
use hostrix_contracts::function::FunctionSpec;
use hostrix_contracts::model::{
    BEFORE_RELEASE, ExecutionMode, HealthCheck, ResourceLimits, Stack, Strategy, Worker,
};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_detector::needs::{Folders, Needs};
use hostrix_detector::packages::{BROWSERS, PackageNeed};
use hostrix_detector::{Analysis, Candidate, Hints};
use serde::{Deserialize, Serialize};

use crate::Manifest;

/// Seconds between two health checks, by default.
pub const DEFAULT_INTERVAL_SECS: u32 = 10;
/// Seconds a health check may take, by default.
pub const DEFAULT_TIMEOUT_SECS: u32 = 3;
/// Consecutive successes before an instance counts as healthy, by default.
pub const DEFAULT_HEALTHY_THRESHOLD: u32 = 1;
/// Consecutive failures before an instance counts as unhealthy, by default.
pub const DEFAULT_UNHEALTHY_THRESHOLD: u32 = 3;
/// Seconds a new instance has to become healthy, by default.
pub const DEFAULT_GRACE_SECS: u32 = 60;

/// Where a value of the plan comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// `hostrix.toml`.
    Manifest,
    /// The detection.
    Detected,
    /// A default of HOSTRIX.
    Default,
    /// A proposal people accepted (or modified).
    Accepted,
}

impl Origin {
    /// In words.
    pub const fn label(self) -> &'static str {
        match self {
            Origin::Manifest => "from hostrix.toml",
            Origin::Detected => "detected",
            Origin::Default => "default",
            Origin::Accepted => "proposed, then accepted",
        }
    }
}

/// How the health of an instance is checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthPlan {
    /// The check.
    pub check: HealthCheck,
    /// Seconds between two checks.
    pub interval_secs: u32,
    /// Seconds a check may take.
    pub timeout_secs: u32,
    /// Seconds a new instance has to become healthy.
    pub grace_secs: u32,
    /// Consecutive successes before an instance counts as healthy.
    #[serde(default = "one")]
    pub healthy_threshold: u32,
    /// Consecutive failures before an instance counts as unhealthy.
    #[serde(default = "three")]
    pub unhealthy_threshold: u32,
}

fn one() -> u32 {
    DEFAULT_HEALTHY_THRESHOLD
}

fn three() -> u32 {
    DEFAULT_UNHEALTHY_THRESHOLD
}

/// What HOSTRIX will do with a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// The technology.
    pub stack: Stack,
    /// The framework, when one was recognized.
    pub framework: Option<String>,
    /// Native process or container.
    pub mode: ExecutionMode,
    /// The directory of the project, relative to the repository.
    pub root: String,
    /// The folder of the project in its workspace, when it is built from the
    /// root of it.
    #[serde(default)]
    pub member: Option<String>,
    /// The build command, when there is one.
    pub build: Option<String>,
    /// The tests, run after the build.
    #[serde(default)]
    pub test: Option<String>,
    /// The Dockerfile that makes the image, when it is not at the root of the
    /// project under its usual name.
    #[serde(default)]
    pub dockerfile: Option<String>,
    /// The stage of the Dockerfile that makes it, when it is not the last.
    #[serde(default)]
    pub target: Option<String>,
    /// What the build produces.
    pub output: Option<String>,
    /// The command that starts the application; `None` for static files.
    pub run: Option<String>,
    /// How it is hosted, when it is a function.
    #[serde(default)]
    pub function: Option<FunctionSpec>,
    /// Whether the files of `output` are served as they are.
    pub serve_static: bool,
    /// A fixed port; `None`: HOSTRIX chooses one and gives it in `$PORT`.
    pub port: Option<u16>,
    /// How many instances run.
    pub instances: u16,
    /// How health is checked (not for static files).
    pub health: Option<HealthPlan>,
    /// The limits of the build.
    pub build_limits: ResourceLimits,
    /// The limits of an instance.
    pub run_limits: ResourceLimits,
    /// The persistent volumes of the instances.
    #[serde(default)]
    pub volumes: Vec<hostrix_contracts::model::VolumeMount>,
    /// The version of the runtime the project asks for.
    pub runtime_version: Option<String>,
    /// The command run once before the instances of a new release start.
    #[serde(default)]
    pub before: Option<Worker>,
    /// Whether the previews of its pull requests run it, and the processes
    /// beside the web instances.
    #[serde(default)]
    pub in_previews: bool,
    /// The processes that run beside its web instances.
    #[serde(default)]
    pub workers: BTreeMap<String, Worker>,
    /// The programs and libraries of the system it needs.
    #[serde(default)]
    pub packages: Vec<PackageNeed>,
    /// Plain variables for the build and the run.
    pub env: BTreeMap<String, String>,
    /// Plain variables for the build only.
    pub build_env: BTreeMap<String, String>,
    /// Variables the application cannot start without, given by `[env]` or
    /// the secrets: from the proposals accepted.
    #[serde(default)]
    pub expected_env: std::collections::BTreeSet<String>,
    /// The branch deployed, when the manifest names it.
    pub deploy_branch: Option<String>,
    /// Whether a push deploys, when the manifest says so.
    pub auto_deploy: Option<bool>,
    /// How a release replaces the one before.
    pub strategy: hostrix_contracts::model::Strategy,
    /// How the proxy spreads its requests.
    pub routing: hostrix_contracts::model::Routing,
    /// What is done before its instances.
    #[serde(default)]
    pub edge: hostrix_contracts::edge::EdgePolicy,
    /// Who may enter.
    #[serde(default)]
    pub access: hostrix_contracts::access::AccessPolicy,
    /// Where its instances run, in a cluster.
    #[serde(default)]
    pub placement: hostrix_contracts::model::Placement,
    /// What starts its executions.
    #[serde(default)]
    pub triggers: Triggers,
    /// Stopped after this many seconds without a request, in production.
    #[serde(default)]
    pub sleep_after_secs: Option<u32>,
    /// How a canary release takes the traffic.
    pub canary: hostrix_contracts::model::CanaryPolicy,
    /// Its database migrations.
    pub migrations: crate::MigrationsSection,
    /// Where each value came from (`stack`, `mode`, `root`, `build`,
    /// `run`, `port`, `health`, `memory`, `cpu`).
    pub origins: BTreeMap<String, Origin>,
    /// How sure HOSTRIX is, from 0 to 100.
    pub confidence: u8,
    /// What deserves a look.
    pub warnings: Vec<String>,
}

fn pick<T: Clone>(manifest: Option<T>, detected: Option<T>) -> (Option<T>, Origin) {
    match (manifest, detected) {
        (Some(value), _) => (Some(value), Origin::Manifest),
        (None, Some(value)) => (Some(value), Origin::Detected),
        (None, None) => (None, Origin::Default),
    }
}

/// Puts `manifest` (if any) and `analysis` together.
pub fn plan(manifest: Option<&Manifest>, analysis: &Analysis) -> HostrixResult<Plan> {
    let empty = Manifest::default();
    let m = manifest.unwrap_or(&empty);

    // The candidate whose hints are used: the chosen one, or the one of
    // the stack the manifest asks for.
    let candidate: Option<&Candidate> = match m.app.stack {
        Some(stack) => analysis
            .chosen
            .iter()
            .chain(&analysis.alternatives)
            .filter(|c| c.finding.detection.stack == stack)
            .find(|c| {
                m.app
                    .root
                    .as_deref()
                    .is_none_or(|root| c.root == root.trim_matches('/'))
            }),
        None => analysis.chosen.as_ref(),
    };
    let stack = match (m.app.stack, candidate) {
        (Some(stack), _) => stack,
        // The component it names says enough.
        (None, None) if m.function.file.is_some() => Stack::Wasm,
        (None, None) if m.build.dockerfile.is_some() => Stack::Docker,
        (None, Some(c)) => c.finding.detection.stack,
        (None, None) => {
            return Err(HostrixError::invalid(
                "nothing was recognized in the repository: set app.stack, build.command and run.command in hostrix.toml, or add a Dockerfile",
            ));
        }
    };
    let no_hints = Hints::default();
    // A member of a workspace is built from its root, with what it uses
    // there; unless its build is written: it runs in its folder then.
    let member = candidate
        .filter(|_| m.build.command.is_none() && m.build.dockerfile.is_none())
        .and_then(|c| Some((c.root.as_str(), c.workspace.as_ref()?)));
    let hints = match member {
        Some((_, hints)) => hints,
        None => candidate.map_or(&no_hints, |c| &c.finding.hints),
    };
    let mut origins = BTreeMap::new();
    let mut warnings = Vec::new();
    origins.insert(
        "stack".to_owned(),
        if m.app.stack.is_some() {
            Origin::Manifest
        } else {
            Origin::Detected
        },
    );

    let (mode, mode_origin) = match m.app.mode {
        Some(mode) => (mode, Origin::Manifest),
        None if stack == Stack::Docker || m.build.dockerfile.is_some() => {
            (ExecutionMode::Container, Origin::Detected)
        }
        None => (ExecutionMode::Native, Origin::Default),
    };
    origins.insert("mode".to_owned(), mode_origin);

    let (root, root_origin) = match (&m.app.root, candidate) {
        (Some(root), _) => (root.trim_matches('/').to_owned(), Origin::Manifest),
        (None, Some(c)) => (c.root.clone(), Origin::Detected),
        (None, None) => (".".to_owned(), Origin::Default),
    };
    let (root, member) = match member {
        Some(_) => (".".to_owned(), Some(root)),
        None => (root, None),
    };
    origins.insert("root".to_owned(), root_origin);

    let (build, build_origin) = pick(m.build.command.clone(), hints.build.clone());
    origins.insert("build".to_owned(), build_origin);
    // What the manifest says is said from the folder of the project.
    let (output, _) = pick(
        m.build.output.as_ref().map(|output| match &member {
            Some(member) => format!("{member}/{output}"),
            None => output.clone(),
        }),
        hints.output.clone(),
    );
    let (run, run_origin) = pick(
        m.run.command.as_ref().map(|command| match &member {
            Some(member) => hostrix_detector::workspace::start_in(member, command),
            None => command.clone(),
        }),
        hints.run.clone(),
    );
    // A command of its own wins over the component found.
    let (component, component_origin) = pick(m.function.file.clone(), hints.function.clone());
    let function = component
        .filter(|_| m.run.command.is_none())
        .map(|file| m.function.spec(&file));
    if let Some(function) = &function {
        function.check()?;
    } else if m.function != crate::FunctionSection::default() {
        return Err(HostrixError::invalid(
            "function: no WebAssembly component was found: name it with function.file in \
             hostrix.toml",
        ));
    }
    let (output, run, run_origin) = match &function {
        Some(function) => (
            Some(function.file.clone()),
            Some(function.command()),
            component_origin,
        ),
        None => (output, run, run_origin),
    };
    // What runs beside it. Nothing for pages: the first of them is the application.
    let named = &analysis.needs.processes;
    let mut workers = match &function {
        Some(_) => BTreeMap::new(),
        None => workers(m, named, member.as_deref(), &mut warnings)?,
    };
    let bot = analysis.needs.bot.as_ref();
    let made_by_us = stack != Stack::Docker && m.build.dockerfile.is_none();
    let no_pages = stack != Stack::Static && output.is_none() && run.is_none() || bot.is_some();
    let alone = match m.run.command.is_none() && made_by_us && no_pages {
        true => workers.pop_first(),
        false => None,
    };
    // Whether nobody is answered.
    let quiet = alone.is_some() || bot.is_some();
    let (run, run_origin) = match &alone {
        Some((_, worker)) => (Some(worker.command.clone()), Origin::Detected),
        None => (run, run_origin),
    };
    let alone = alone.map(|(_, worker)| worker);
    origins.insert("run".to_owned(), run_origin);

    let serve_static = run.is_none()
        && mode == ExecutionMode::Native
        && (stack == Stack::Static || output.is_some());
    if run.is_none() && !serve_static && mode == ExecutionMode::Native {
        let why = candidate
            .map(|c| c.finding.detection.reasons.join("; "))
            .unwrap_or_default();
        return Err(HostrixError::invalid(format!(
            "nothing says how to start the application: set run.command in hostrix.toml ({why})"
        )));
    }

    for (field, set) in [
        ("deploy.command", m.deploy.command.is_some()),
        ("workers", !m.workers.is_empty()),
        ("memory", m.run.memory_mib.is_some()),
        ("cpu", m.run.cpu_millis.is_some()),
    ] {
        if set {
            origins.insert(field.to_owned(), Origin::Manifest);
        }
    }
    let (port, port_origin) = pick(m.run.port, hints.port);
    origins.insert("port".to_owned(), port_origin);

    let health = if serve_static {
        None
    } else {
        let (check, origin) = match (&m.health.command, m.health.tcp, &m.health.path) {
            (Some(command), _, _) => (
                HealthCheck::Command {
                    command: command.clone(),
                },
                Origin::Manifest,
            ),
            (None, Some(true), _) => (HealthCheck::Tcp, Origin::Manifest),
            (None, _, None) if m.health.running == Some(true) => {
                (HealthCheck::Running, Origin::Manifest)
            }
            (None, None, None) if quiet && m.health.running.is_none() => {
                (HealthCheck::Running, Origin::Detected)
            }
            _ => {
                let (path, origin) = pick(m.health.path.clone(), hints.health.clone());
                match path {
                    Some(path) => (HealthCheck::Http { path }, origin),
                    // Its host listens once the component is compiled.
                    None if function.is_some() => (HealthCheck::Tcp, Origin::Detected),
                    None => (HealthCheck::Tcp, origin),
                }
            }
        };
        origins.insert("health".to_owned(), origin);
        if origin == Origin::Default {
            warnings.push(
                "no health path: an open port counts as healthy (set health.path for a real check)"
                    .to_owned(),
            );
        }
        let interval_secs = m.health.interval_secs.unwrap_or(DEFAULT_INTERVAL_SECS);
        Some(HealthPlan {
            check,
            interval_secs,
            timeout_secs: m
                .health
                .timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .min(interval_secs),
            grace_secs: m.health.grace_secs.unwrap_or(DEFAULT_GRACE_SECS),
            healthy_threshold: m
                .health
                .healthy_threshold
                .unwrap_or(DEFAULT_HEALTHY_THRESHOLD),
            unhealthy_threshold: m
                .health
                .unhealthy_threshold
                .unwrap_or(DEFAULT_UNHEALTHY_THRESHOLD),
        })
    };

    let answers_nobody = health
        .as_ref()
        .is_some_and(|health| health.check == HealthCheck::Running);
    if answers_nobody && m.run.sleep_after_secs.is_some() {
        warnings.push(
            "run.sleep_after_secs is ignored: it answers nobody, no visitor would wake it up"
                .to_owned(),
        );
    }
    if answers_nobody && origins.get("health") == Some(&Origin::Detected) {
        warnings.push(format!(
            "{}: it answers nobody, so it only has to go on running, and no domain leads to it. \
             If it serves pages, set health.path (or health.tcp = true)",
            bot.map_or("only background processes are named".to_owned(), |bot| {
                format!("made with {bot}, a bot")
            })
        ));
    }

    let settled = m.app.stack.is_some() && m.build.command.is_some() && m.run.command.is_some();
    let confidence = if settled { 100 } else { analysis.confidence };
    if analysis.ambiguous && m.app.root.is_none() {
        warnings.push(
            "another project of the repository is about as likely: choose the folder of this \
                 application in its settings, or set app.root in hostrix.toml"
                .to_owned(),
        );
    }
    if let (Some(asked), Some(found)) = (m.app.stack, analysis.chosen.as_ref())
        && asked != found.finding.detection.stack
    {
        warnings.push(format!(
            "hostrix.toml says {}, the files look like {}",
            asked.label(),
            found.finding.detection.stack.label()
        ));
    }

    let packages = packages(m, candidate, analysis);
    // Nothing of the project runs, or HOSTRIX runs it itself.
    let before = match serve_static || function.is_some() {
        true => None,
        false => before(m, named, member.as_deref()),
    };
    if serve_static {
        workers.clear();
    }

    if m.placement.nodes && mode == ExecutionMode::Container {
        warnings.push(
            "placement.nodes is for native applications: a container runs on this server, where \
             its image is"
                .to_owned(),
        );
    }

    Ok(Plan {
        stack,
        framework: candidate.and_then(|c| c.finding.detection.framework.clone()),
        mode,
        root,
        test: m.build.test.as_ref().map(|test| match &member {
            Some(member) => format!("cd {member} && {test}"),
            None => test.clone(),
        }),
        member,
        build,
        dockerfile: m.build.dockerfile.clone().or(hints.dockerfile.clone()),
        target: match m.build.dockerfile {
            Some(_) => m.build.target.clone(),
            None => m.build.target.clone().or(hints.target.clone()),
        },
        output,
        run,
        function,
        serve_static,
        port,
        instances: (m.run.instances)
            .or(alone.as_ref().map(|alone| alone.instances))
            .unwrap_or(1),
        health,
        build_limits: ResourceLimits {
            cpu_millis: None,
            memory_mib: m.build.memory_mib,
            timeout_secs: m.build.timeout_secs,
        },
        run_limits: alone.map_or(
            ResourceLimits {
                cpu_millis: m.run.cpu_millis,
                memory_mib: m.run.memory_mib,
                timeout_secs: None,
            },
            |alone| alone.limits,
        ),
        volumes: m
            .run
            .volumes
            .iter()
            .map(|(name, path)| hostrix_contracts::model::VolumeMount {
                name: name.clone(),
                path: path.clone(),
            })
            .collect(),
        runtime_version: hints.runtime_version.clone(),
        before,
        in_previews: m.deploy.in_previews,
        workers,
        packages,
        env: m.env.clone(),
        build_env: m.build.env.clone(),
        expected_env: std::collections::BTreeSet::new(),
        deploy_branch: m.deploy.branch.clone(),
        auto_deploy: m.deploy.auto,
        strategy: m.deploy.strategy.unwrap_or(match answers_nobody {
            // Two at once would answer twice, or be refused.
            true => Strategy::Standard,
            false => Strategy::default(),
        }),
        routing: m.routing,
        edge: edge_of(m),
        access: m.access.clone(),
        placement: m.placement.clone(),
        triggers: m.triggers(),
        sleep_after_secs: m.run.sleep_after_secs.filter(|_| !answers_nobody),
        canary: m.canary.clone(),
        migrations: m.migrations.clone(),
        origins,
        confidence,
        warnings,
    })
}

/// What the usual processes of a `Procfile` are called, beside the web one.
/// The others are often there to be started by hand (`console`, `test`).
const USUAL: &[&str] = &[
    "worker", "job", "queue", "sched", "clock", "cron", "beat", "sidekiq", "celery", "resque",
    "horizon", "consumer",
];

/// How long the command run before a release may take, when nothing says so.
pub(crate) const BEFORE_WITHIN: u32 = 900;

/// The command run once before the instances of a release start: that of `m`,
/// or of the `Procfile` (`named`).
fn before(m: &Manifest, named: &BTreeMap<String, String>, member: Option<&str>) -> Option<Worker> {
    let command = (m.deploy.command.as_ref()).or_else(|| named.get(BEFORE_RELEASE))?;
    if command.trim().is_empty() {
        return None;
    }
    Some(Worker {
        command: match member {
            Some(member) => hostrix_detector::workspace::start_in(member, command),
            None => command.clone(),
        },
        instances: 1,
        limits: ResourceLimits {
            cpu_millis: m.run.cpu_millis,
            memory_mib: m.run.memory_mib,
            timeout_secs: Some(m.deploy.command_timeout_secs.unwrap_or(BEFORE_WITHIN)),
        },
    })
}

/// The processes that run beside the web instances: those `m` names, and
/// those of the `Procfile` (`named`).
fn workers(
    m: &Manifest,
    named: &BTreeMap<String, String>,
    member: Option<&str>,
    warnings: &mut Vec<String>,
) -> HostrixResult<BTreeMap<String, Worker>> {
    let mut workers = BTreeMap::new();
    let nothing = crate::WorkerSection::default();
    let usual = named.keys().filter(|name| {
        let lower = name.to_ascii_lowercase();
        USUAL.iter().any(|usual| lower.contains(usual))
    });
    let all: std::collections::BTreeSet<&String> = m.workers.keys().chain(usual).collect();
    for name in &all {
        let said = m.workers.get(*name).unwrap_or(&nothing);
        let instances = said.instances.unwrap_or(1);
        if instances == 0 {
            continue;
        }
        let Some(command) = said.command.as_ref().or_else(|| named.get(*name)) else {
            return Err(HostrixError::invalid(format!(
                "workers.{name}.command: nothing says how to start it"
            )));
        };
        let worker = Worker {
            command: match member {
                Some(member) => hostrix_detector::workspace::start_in(member, command),
                None => command.clone(),
            },
            instances,
            limits: ResourceLimits {
                cpu_millis: said.cpu_millis.or(m.run.cpu_millis),
                memory_mib: said.memory_mib.or(m.run.memory_mib),
                timeout_secs: None,
            },
        };
        workers.insert((*name).clone(), worker);
    }
    let others = named.keys().filter(|name| *name != BEFORE_RELEASE);
    for name in others.filter(|name| !all.contains(name)) {
        warnings.push(format!(
            "the Procfile names {name} too: [workers.{name}] in hostrix.toml starts it"
        ));
    }
    Ok(workers)
}

/// The packages of the system it needs: those `m` names, else those found
/// where the candidate chosen is.
fn packages(m: &Manifest, candidate: Option<&Candidate>, analysis: &Analysis) -> Vec<PackageNeed> {
    let Some(named) = &m.app.packages else {
        // What was read is that of the project chosen.
        return match candidate.map(|c| &c.root) == analysis.chosen.as_ref().map(|c| &c.root) {
            true => analysis.needs.packages.clone(),
            false => Vec::new(),
        };
    };
    named
        .iter()
        .map(|name| PackageNeed {
            name: name.clone(),
            reason: "hostrix.toml".to_owned(),
            asked: true,
        })
        .collect()
}

/// What is done before the instances of `m`: its data stays in the
/// countries it says, at the edges too.
fn edge_of(m: &Manifest) -> hostrix_contracts::edge::EdgePolicy {
    let mut edge = m.edge.clone();
    if edge.nodes && edge.countries.is_empty() {
        edge.countries.clone_from(&m.placement.countries);
    }
    edge
}

/// Reads `hostrix.toml` in the checkout at `dir`, analyzes the project it
/// points to, and puts both together.
pub fn plan_for(dir: &Path) -> HostrixResult<Plan> {
    Ok(read(dir, None)?.0)
}

/// `folder`, written as [`Candidate`]s are.
///
/// [`Candidate`]: hostrix_detector::analysis::Candidate
fn tidy(folder: &str) -> &str {
    match folder.trim_start_matches("./").trim_matches('/') {
        "" => ".",
        folder => folder,
    }
}

/// What says, at the root of a repository, that its folders use one another.
const TOGETHER: &[&str] = &[
    "Cargo.toml",
    "build.gradle",
    "build.gradle.kts",
    "global.json",
    "go.work",
    "lerna.json",
    "nx.json",
    "pnpm-workspace.yaml",
    "pom.xml",
    "rush.json",
    "settings.gradle",
    "settings.gradle.kts",
    "turbo.json",
    "uv.lock",
];

/// Whether the application in `folder` of the checkout at `dir` uses nothing
/// of the folders beside it: the repository is no workspace, and no file at the
/// root of its folder leads out of it.
fn apart(dir: &Path, folder: &str) -> HostrixResult<bool> {
    let workspace = std::fs::read_to_string(dir.join("package.json"))
        .is_ok_and(|text| text.contains("\"workspaces\""));
    if folder == "." || workspace || TOGETHER.iter().any(|name| dir.join(name).exists()) {
        return Ok(false);
    }
    let Some(at) = hostrix_core::tree::inside(dir, folder)? else {
        return Ok(false);
    };
    for entry in std::fs::read_dir(at)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let leads_out = kind.is_symlink()
            || kind.is_file()
                && (entry.metadata()?.len() > 4 * 1024 * 1024
                    || std::fs::read(entry.path())?
                        .windows(3)
                        .any(|part| part == b"../" || part == b"..\\"));
        if leads_out {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The plan of one application of the checkout at `dir`, and what it needs.
/// It is in `folder` when that was chosen for it, else where `app.root` of
/// `hostrix.toml` says, else where the detection finds it.
///
/// Its folder may have a `hostrix.toml` of its own, that is then read in the
/// place of the one of the root; so is one that is about another folder left.
pub fn read(dir: &Path, folder: Option<&str>) -> HostrixResult<(Plan, Needs)> {
    let mut manifest = Manifest::read(dir)?;
    let folder = folder.map(tidy);
    let said = manifest.as_ref().and_then(|m| m.app.root.as_deref());
    let said = said.map(|root| tidy(root).to_owned());
    if folder.is_some() && said.is_some() && said.as_deref() != folder {
        manifest = None;
    }
    let asked = folder.or(said.as_deref());
    let mut analysis = hostrix_detector::analyze(dir, asked)?;
    let found = match (asked, &analysis.chosen) {
        (Some(asked), _) => asked,
        (None, Some(chosen)) => &chosen.root,
        (None, None) => ".",
    };
    if found != "."
        && let Some(at) = hostrix_core::tree::inside(dir, found)?
        && let Some(own) = Manifest::read(&at)?
    {
        if own.app.root.is_some() {
            return Err(HostrixError::invalid(format!(
                "app.root is said by the hostrix.toml of the root of the repository, not by {found}/hostrix.toml"
            )));
        }
        manifest = Some(own);
    }
    if let (Some(manifest), Some(asked)) = (&mut manifest, asked) {
        manifest.app.root = Some(asked.to_owned());
    }

    // The others, for who has several applications in one repository.
    let whole = match asked {
        Some(_) => hostrix_detector::analyze(dir, None).ok(),
        None => None,
    };
    let whole = whole.as_ref().unwrap_or(&analysis);
    let mut all = whole.folders();
    if found != "." {
        all.extend(hostrix_detector::analysis::folders(dir)?);
    }
    if folder.is_some() || all.len() > 1 {
        let usual = (said.clone())
            .or_else(|| Some(whole.chosen.as_ref()?.root.clone()))
            .unwrap_or_else(|| ".".to_owned());
        all.extend([usual.clone(), found.to_owned()]);
        analysis.needs.folders = Some(Folders {
            usual,
            all: all.into_iter().collect(),
            apart: apart(dir, found)?,
        });
    }

    let mut plan = plan(manifest.as_ref(), &analysis)?;
    if folder.is_some() {
        plan.origins.insert("root".to_owned(), Origin::Accepted);
    }
    Ok((plan, analysis.needs))
}

/// Without it, the server of PHP answers one visitor at a time.
const PHP_WORKERS: (&str, &str) = ("PHP_CLI_SERVER_WORKERS", "4");

/// Rails before 7.1 writes no log and serves no asset without the last two.
const RUBY: &[(&str, &str)] = &[
    ("RAILS_ENV", "production"),
    ("RACK_ENV", "production"),
    ("RAILS_LOG_TO_STDOUT", "1"),
    ("RAILS_SERVE_STATIC_FILES", "1"),
];

/// The address of the application is given to it at its start, when it has
/// one: `PHX_HOST`.
const ELIXIR: &[(&str, &str)] = &[("MIX_ENV", "prod"), ("PHX_SERVER", "true")];

/// Auth.js refuses every sign-in without it but at two hosts it knows.
const AUTH_JS: (&str, &str) = ("AUTH_TRUST_HOST", "true");

impl Plan {
    /// What tells the frameworks of the project that they serve the public:
    /// without it Rails, Symfony, Express… take themselves to be on the
    /// machine of a developer, and show their errors to the visitors. And
    /// that the proxy in front of them is to be believed: it routes the
    /// names of the application alone, and writes who asks, for which name,
    /// over HTTPS or not, in the place of what a visitor claims. Without it
    /// Angular refuses its own name, and the others send visitors and their
    /// sign-ins back to `http`. What the project sets itself wins.
    pub fn production(&self) -> &'static [(&'static str, &'static str)] {
        match self.stack {
            // Not for its build, that needs its development packages.
            Stack::Node if self.framework.as_deref() == Some("angular") => &[
                ("NODE_ENV", "production"),
                AUTH_JS,
                ("NG_ALLOWED_HOSTS", "*"),
                (
                    "NG_TRUST_PROXY_HEADERS",
                    "x-forwarded-for,x-forwarded-host,x-forwarded-proto",
                ),
            ],
            Stack::Node => &[("NODE_ENV", "production"), AUTH_JS],
            // Uvicorn and Gunicorn believe 127.0.0.1 alone, which a proxy
            // outside the container is not.
            Stack::Python if self.mode == ExecutionMode::Container => {
                &[("FORWARDED_ALLOW_IPS", "*")]
            }
            // Spring Boot.
            Stack::Java => &[("SERVER_FORWARD_HEADERS_STRATEGY", "native")],
            Stack::Dotnet => &[("ASPNETCORE_FORWARDEDHEADERS_ENABLED", "true")],
            // Gin says each of its requests and its routes otherwise.
            Stack::Go if self.framework.as_deref() == Some("gin") => &[("GIN_MODE", "release")],
            Stack::Ruby => RUBY,
            Stack::Elixir => ELIXIR,
            Stack::Php if self.framework.as_deref() == Some("symfony") => {
                &[("APP_ENV", "prod"), PHP_WORKERS]
            }
            Stack::Php => &[PHP_WORKERS],
            _ => &[],
        }
    }

    /// As [`Self::production`], for the build.
    pub fn production_build(&self) -> &'static [(&'static str, &'static str)] {
        match self.stack {
            Stack::Ruby => RUBY,
            Stack::Elixir => &[("MIX_ENV", "prod")],
            Stack::Php if self.framework.as_deref() == Some("symfony") => &[("APP_ENV", "prod")],
            _ => &[],
        }
    }

    /// What tells the libraries that drive a browser where it is, for the
    /// build and the run; `there`: whether the system has it.
    pub fn browser(&self, there: bool) -> &'static [(&'static str, &'static str)] {
        const THERE: &[(&str, &str)] = &[
            BROWSERS,
            ("PUPPETEER_EXECUTABLE_PATH", "/usr/bin/chromium"),
            ("PUPPETEER_SKIP_DOWNLOAD", "true"),
        ];
        match self.packages.iter().any(|p| p.name == "chromium") {
            true if there => THERE,
            true => &[BROWSERS],
            false => &[],
        }
    }

    /// Takes from the Dockerfile in `dir`, which makes the image, the port it
    /// listens on (`EXPOSE`) and the page that says it is well
    /// (`HEALTHCHECK`), unless `hostrix.toml` says them.
    pub fn take_from_image(&mut self, dir: &Path) -> HostrixResult<()> {
        let target = self.target.as_deref();
        let own = |file: &str| hostrix_detector::docker::detect_in(dir, file, target);
        let found = match &self.dockerfile {
            Some(file) => Some(own(file)?.ok_or_else(|| {
                HostrixError::invalid(format!("build.dockerfile: there is no file {file} here"))
            })?),
            None => own("Dockerfile")?.map_or_else(|| own("Containerfile"), |f| Ok(Some(f)))?,
        };
        let Some(found) = found else {
            return Ok(());
        };
        let said = |origins: &BTreeMap<String, Origin>, field: &str| {
            origins.get(field) == Some(&Origin::Manifest)
        };
        if let Some(port) = found.hints.port.filter(|_| !said(&self.origins, "port")) {
            self.port = Some(port);
            self.origins.insert("port".to_owned(), Origin::Detected);
        }
        if let (Some(path), Some(health)) = (found.hints.health, &mut self.health)
            && !said(&self.origins, "health")
        {
            health.check = HealthCheck::Http { path };
            self.origins.insert("health".to_owned(), Origin::Detected);
        }
        Ok(())
    }

    fn origin(&self, field: &str) -> &'static str {
        self.origins.get(field).map_or("default", |o| o.label())
    }

    /// The plan, in plain words, each value with where it came from.
    pub fn explain(&self) -> String {
        let mut text = self.stack.label().to_owned();
        if let Some(framework) = &self.framework {
            let _ = write!(text, " ({framework})");
        }
        let _ = writeln!(text, ", {} % sure.", self.confidence);
        let mode = match self.mode {
            ExecutionMode::Native => "a native process",
            ExecutionMode::Container => "a container",
        };
        let _ = writeln!(text, "Runs as {mode} ({}).", self.origin("mode"));
        if self.root != "." {
            let _ = writeln!(text, "Project: {}/ ({}).", self.root, self.origin("root"));
        }
        if let Some(member) = &self.member {
            let from = self.origin("root");
            let _ = writeln!(
                text,
                "Project: {member}/ ({from}), from the root of its workspace."
            );
        }
        if let Some(build) = &self.build {
            let _ = writeln!(text, "Build: {build} ({}).", self.origin("build"));
        }
        if let Some(file) = &self.dockerfile {
            let _ = writeln!(text, "Image: made by {file}.");
        }
        if let Some(function) = &self.function {
            let _ = writeln!(
                text,
                "Function: {} ({}), {} MiB and {} s a request, {} at once.",
                function.file,
                self.origin("run"),
                function.memory_mib,
                function.timeout_secs,
                function.concurrency
            );
            let _ = match function.outbound.as_slice() {
                [] => writeln!(text, "Calls nothing outside (function.outbound)."),
                hosts => writeln!(text, "Calls {}.", hosts.join(", ")),
            };
        }
        match (&self.run, &self.output) {
            _ if self.function.is_some() => {}
            (Some(run), _) => {
                let _ = writeln!(text, "Start: {run} ({}).", self.origin("run"));
            }
            (None, Some(output)) if self.serve_static => {
                let _ = writeln!(text, "Serves the files of {output}/ as they are.");
            }
            _ => {}
        }
        match self.port {
            Some(port) => {
                let _ = writeln!(text, "Port: {port} ({}).", self.origin("port"));
            }
            None if !self.serve_static => {
                text.push_str("Port: chosen by HOSTRIX, given in $PORT.\n")
            }
            None => {}
        }
        if let Some(health) = &self.health {
            let check = match &health.check {
                HealthCheck::Http { path } => format!("GET {path}"),
                HealthCheck::Tcp => "the port opens".to_owned(),
                HealthCheck::Running => "it goes on running (it answers nobody)".to_owned(),
                HealthCheck::Command { command } => command.clone(),
            };
            let _ = writeln!(
                text,
                "Health: {check}, every {} s ({}).",
                health.interval_secs,
                self.origin("health")
            );
        }
        if let Some(before) = &self.before {
            let _ = writeln!(text, "Before each release: {}.", before.command);
        }
        for (name, worker) in &self.workers {
            let _ = writeln!(
                text,
                "Beside it: {name}, {} ({}).",
                worker.command, worker.instances
            );
        }
        if self.instances > 1 {
            let _ = writeln!(text, "Instances: {}.", self.instances);
        }
        if let Some(secs) = self.sleep_after_secs {
            let _ = writeln!(text, "Sleeps after {secs} s without a request.");
        }
        for (name, queue) in &self.triggers.queues {
            let _ = writeln!(text, "Queue {name}: {}.", queue.path);
        }
        for trigger in &self.triggers.triggers {
            let on = trigger.event.as_ref().or(trigger.schedule.as_ref());
            let _ = writeln!(
                text,
                "On {}: {}.",
                on.map_or("", String::as_str),
                trigger.target()
            );
        }
        for (name, workflow) in &self.triggers.workflows {
            let steps: Vec<&str> = workflow.steps.iter().map(|s| s.name.as_str()).collect();
            let _ = writeln!(text, "Workflow {name}: {}.", steps.join(", "));
        }
        if let Some(version) = &self.runtime_version {
            let _ = writeln!(text, "Version: {version}.");
        }
        if !self.packages.is_empty() {
            let packages: Vec<String> = self
                .packages
                .iter()
                .map(|p| format!("{} ({})", p.name, p.reason))
                .collect();
            let _ = writeln!(text, "Packages of the system: {}.", packages.join(", "));
        }
        if let Some(memory) = self.run_limits.memory_mib {
            let _ = writeln!(text, "Memory: {memory} MiB ({}).", self.origin("memory"));
        }
        if !self.expected_env.is_empty() {
            let names: Vec<&str> = self.expected_env.iter().map(String::as_str).collect();
            let _ = writeln!(text, "Expects: {}.", names.join(", "));
        }
        for warning in &self.warnings {
            let _ = writeln!(text, "Note: {warning}.");
        }
        text
    }
}
