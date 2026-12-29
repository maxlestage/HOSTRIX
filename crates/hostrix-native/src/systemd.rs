//! Instances as systemd services, so they outlive `hostrixd` and start
//! again with the server.
//!
//! - [`unit()`] writes the service of an instance: a Linux user of its
//!   application alone ([`user_of`], allocated by systemd), its artifact
//!   mounted read-only at [`APP_DIR`], one state folder it may write
//!   (`$STATE_DIRECTORY`), a `/tmp` of its own, the data and configuration of
//!   HOSTRIX out of sight, no capability, the system calls of a service
//!   only; its limits (`CPUQuota`, `MemoryMax`, `TasksMax`), a graceful
//!   stop of the whole control group, restarts on failure. The variables
//!   go to a separate `0600` file, never in the unit, which anyone can read;
//! - [`SystemdRuntime`] runs instances as services made by a [`UnitHost`]:
//!   [`LocalUnits`] on the server (root), driven by `systemctl` behind the
//!   [`Systemctl`] interface ([`FakeSystemctl`] stands in for it in tests),
//!   or [`crate::broker::AgentUnits`]: hostrixd has no privilege, so it asks
//!   `hostrix-agent` ([`crate::broker`]), which writes each unit itself by
//!   its own rules: hostrixd never writes a line of a unit.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::model::{
    BEFORE_RELEASE, ExecutionMode, InstanceSpec, InstanceState, InstanceStatus,
};
use hostrix_contracts::ports::{Left, LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::InstanceId;
use hostrix_core::programs;

/// What a unit says of its instance, for [`UnitHost::left`].
const UNIT_APP: &str = "X-HostrixApp=";
const UNIT_RELEASE: &str = "X-HostrixRelease=";
const UNIT_PORT: &str = "X-HostrixPort=";
const UNIT_PROCESS: &str = "X-HostrixProcess=";

/// Where the units of HOSTRIX are written on the server.
pub const UNIT_DIR: &str = "/etc/systemd/system";
/// The target grouping every instance.
pub const TARGET: &str = "hostrix-apps.target";

/// How units are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitSettings {
    /// Each application runs as a user of its own, allocated by systemd
    /// (`DynamicUser`): this, then a part of the id of the application
    /// ([`user_of`]).
    pub user_prefix: String,
    /// Where the output of instances goes, one file each.
    pub logs: PathBuf,
    /// When the files of `logs` are made here, the group that may read them:
    /// systemd would make them for root alone. `None` when who asks for the
    /// services makes them.
    pub logs_for: Option<u32>,
    /// Where the variables of instances are written, one file each.
    pub env_dir: PathBuf,
    /// Seconds an instance has to stop before it is killed.
    pub stop_timeout_secs: u32,
    /// What applications must never see (the data and the configuration
    /// of HOSTRIX).
    pub hidden: Vec<PathBuf>,
    /// The nftables table (of the `inet` family) whose set `u_<key>`
    /// ([`key_of`]) systemd fills with the user of the application while
    /// an instance runs (`NFTSet=`, systemd 255 and later): what the rules
    /// between applications know it by. `None` writes nothing.
    pub nft_table: Option<String>,
}

/// Where the output of the instances goes when the installer made this folder:
/// root's, that hostrixd reads and cannot change. systemd writes there as root:
/// in a folder of hostrixd, a link would lead it anywhere.
pub const APPS_LOGS: &str = "/var/log/hostrix-apps";

/// The output of an instance gone is kept this long after its last line.
const LOGS_KEPT: std::time::Duration = std::time::Duration::from_secs(3600);

/// Where the artifact of an instance is seen from inside it, read-only.
pub const APP_DIR: &str = "/app";

/// What names `app` on the server, where its id is too long: 16
/// hexadecimal digits of it.
pub fn key_of(app: hostrix_core::id::AppId) -> String {
    // FNV-1a: stable across builds and machines.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in app.to_string().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The user the instances of `app` run as: `prefix-` then its key
/// ([`key_of`]; a Linux user name has at most 32 characters).
pub fn user_of(prefix: &str, app: hostrix_core::id::AppId) -> String {
    format!("{prefix}-{}", key_of(app))
}

/// The name of the service of `instance`.
pub fn unit_name(instance: InstanceId) -> String {
    format!("hostrix-{instance}.service")
}

/// The instance whose service is `name`.
pub fn instance_of(name: &str) -> Option<InstanceId> {
    name.strip_prefix("hostrix-")?
        .strip_suffix(".service")?
        .parse()
        .ok()
}

/// What `unit`, the service of `instance`, says of it.
fn left_by(instance: InstanceId, unit: &str) -> Left {
    let said = |key: &str| unit.lines().find_map(|line| line.strip_prefix(key));
    Left {
        instance,
        mode: ExecutionMode::Native,
        app: said(UNIT_APP).and_then(|app| app.parse().ok()),
        release: said(UNIT_RELEASE).and_then(|release| release.parse().ok()),
        port: said(UNIT_PORT).and_then(|port| port.parse().ok()),
        process: said(UNIT_PROCESS).map(str::to_owned),
    }
}

/// `ExecStart` quoting: `$` and `%` are special to systemd.
fn exec_quote(command: &str) -> String {
    let escaped = command
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

/// Refuses what would break the line structure of a unit.
fn one_line(what: &str, value: &str) -> HostrixResult<()> {
    if value.contains(['\n', '\r', '\0']) {
        Err(HostrixError::invalid(format!(
            "the {what} cannot hold a line break"
        )))
    } else {
        Ok(())
    }
}

/// The file of variables of an instance (`KEY="value"`).
pub fn env_file(spec: &InstanceSpec) -> HostrixResult<String> {
    let mut env: BTreeMap<String, String> = spec.env.clone();
    if programs::has_programs(Path::new(&spec.artifact.location)) {
        programs::with_programs(&mut env, APP_DIR, crate::DEFAULT_PATH);
    }
    env.insert("PORT".to_owned(), spec.port.to_string());
    env.entry("HOST".to_owned())
        .or_insert_with(|| "127.0.0.1".to_owned());
    let mut text = String::new();
    for (name, value) in env {
        let valid = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(HostrixError::invalid(format!(
                "{name:?} is not a variable name"
            )));
        }
        let value = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('$', "\\$");
        let _ = writeln!(text, "{name}=\"{value}\"");
    }
    Ok(text)
}

/// The service of the instance of `spec`.
pub fn unit(spec: &InstanceSpec, settings: &UnitSettings) -> HostrixResult<String> {
    let command = spec
        .artifact
        .start_command
        .as_deref()
        .ok_or_else(|| HostrixError::invalid("the artifact has no start command"))?;
    one_line("start command", command)?;
    one_line("artifact folder", &spec.artifact.location)?;
    let instance = spec.instance;
    let log = settings.logs.join(format!("{instance}.log"));
    let env = settings.env_dir.join(format!("{instance}.env"));
    let mut text = String::new();
    let _ = writeln!(text, "# Written by HOSTRIX: changes are overwritten.");
    let _ = writeln!(text, "[Unit]");
    let _ = writeln!(
        text,
        "Description=HOSTRIX application {} (instance {instance})",
        spec.app
    );
    let _ = writeln!(text, "After=network-online.target");
    let _ = writeln!(text, "Wants=network-online.target");
    let _ = writeln!(text, "PartOf={TARGET}");
    // For the next hostrixd, that finds it running (systemd ignores `X-`).
    let _ = writeln!(text, "{UNIT_APP}{}", spec.app);
    let _ = writeln!(text, "{UNIT_RELEASE}{}", spec.release);
    let _ = writeln!(text, "{UNIT_PORT}{}", spec.port);
    if let Some(process) = spec.process() {
        one_line("name of a process", process)?;
        let _ = writeln!(text, "{UNIT_PROCESS}{process}");
    }
    let _ = writeln!(text, "StartLimitIntervalSec=60");
    let _ = writeln!(text, "StartLimitBurst=5");
    let _ = writeln!(text);
    let _ = writeln!(text, "[Service]");
    let _ = writeln!(text, "Type=simple");
    // A user of its own, made by systemd while it runs; its files, the
    // artifact (read-only) and its own state folder.
    let user = user_of(&settings.user_prefix, spec.app);
    let _ = writeln!(text, "DynamicUser=yes");
    let _ = writeln!(text, "User={user}");
    let _ = writeln!(
        text,
        "BindReadOnlyPaths={}:{APP_DIR}",
        spec.artifact.location
    );
    let _ = writeln!(text, "WorkingDirectory={APP_DIR}");
    let _ = writeln!(text, "StateDirectory=hostrix-apps/{user}");
    if let Some(table) = &settings.nft_table {
        one_line("nftables table", table)?;
        // Its user in the set of its application, as long as it runs.
        let _ = writeln!(text, "NFTSet=user:inet:{table}:u_{}", key_of(spec.app));
    }
    let _ = writeln!(text, "EnvironmentFile={}", env.display());
    let _ = writeln!(text, "ExecStart=/bin/sh -c {}", exec_quote(command));
    // A command run once is not run again: it says whether it failed.
    let again = match spec.process() == Some(BEFORE_RELEASE) {
        true => "no",
        false => "on-failure",
    };
    let _ = writeln!(text, "Restart={again}");
    let _ = writeln!(text, "RestartSec=2");
    let _ = writeln!(text, "KillMode=control-group");
    let _ = writeln!(text, "KillSignal=SIGTERM");
    let _ = writeln!(text, "TimeoutStopSec={}", settings.stop_timeout_secs);
    let _ = writeln!(text, "StandardOutput=append:{}", log.display());
    let _ = writeln!(text, "StandardError=append:{}", log.display());
    if let Some(millis) = spec.limits.cpu_millis {
        let _ = writeln!(text, "CPUQuota={}%", u64::from(millis) / 10);
    }
    if let Some(mib) = spec.limits.memory_mib {
        let _ = writeln!(text, "MemoryMax={mib}M");
        let _ = writeln!(text, "MemorySwapMax=0");
    }
    let _ = writeln!(text, "TasksMax=4096");
    // No core dump: the memory of an instance holds its secrets.
    let _ = writeln!(text, "LimitCORE=0");
    for line in [
        "NoNewPrivileges=yes",
        "CapabilityBoundingSet=",
        "AmbientCapabilities=",
        "UMask=0077",
        "PrivateTmp=yes",
        "PrivateDevices=yes",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "ProtectProc=invisible",
        "ProcSubset=pid",
        "ProtectClock=yes",
        "ProtectHostname=yes",
        "ProtectKernelLogs=yes",
        "ProtectKernelTunables=yes",
        "ProtectKernelModules=yes",
        "ProtectControlGroups=yes",
        "RestrictSUIDSGID=yes",
        "RestrictNamespaces=yes",
        "RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX",
        "LockPersonality=yes",
        "RestrictRealtime=yes",
        "SystemCallArchitectures=native",
        "SystemCallFilter=@system-service",
    ] {
        let _ = writeln!(text, "{line}");
    }
    for path in &settings.hidden {
        let path = path.display().to_string();
        one_line("hidden path", &path)?;
        let _ = writeln!(text, "InaccessiblePaths=-{path}");
    }
    let _ = writeln!(text);
    let _ = writeln!(text, "[Install]");
    let _ = writeln!(text, "WantedBy={TARGET}");
    Ok(text)
}

/// Runs `systemctl`.
#[async_trait]
pub trait Systemctl: Send + Sync + std::fmt::Debug {
    /// Runs `systemctl args…`, answering its output.
    async fn run(&self, args: &[&str]) -> HostrixResult<String>;
}

/// The real `systemctl` of the server.
#[derive(Debug, Clone, Default)]
pub struct RealSystemctl;

#[async_trait]
impl Systemctl for RealSystemctl {
    async fn run(&self, args: &[&str]) -> HostrixResult<String> {
        let output = tokio::process::Command::new("systemctl")
            .args(args)
            .output()
            .await
            .map_err(|e| HostrixError::Unavailable(format!("cannot run systemctl: {e}")))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(HostrixError::Unavailable(format!(
                "systemctl {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }
}

/// A `systemctl` that only pretends: it remembers every command, and its
/// services start, stop and crash on demand.
#[derive(Debug, Default)]
pub struct FakeSystemctl {
    calls: Mutex<Vec<String>>,
    states: Mutex<BTreeMap<String, (&'static str, &'static str, u32)>>,
}

impl FakeSystemctl {
    /// Every command run, in order.
    pub fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Pretends the service crashed (`failed`), counting a restart.
    pub fn crash(&self, unit: &str) {
        if let Some(state) = self
            .states
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(unit)
        {
            *state = ("failed", "failed", state.2 + 1);
        }
    }
}

#[async_trait]
impl Systemctl for FakeSystemctl {
    async fn run(&self, args: &[&str]) -> HostrixResult<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(args.join(" "));
        let mut states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
        match args {
            ["daemon-reload"] => Ok(String::new()),
            ["enable" | "disable", ..] => Ok(String::new()),
            ["start", unit] => {
                let restarts = states.get(*unit).map_or(0, |s| s.2);
                states.insert((*unit).to_owned(), ("active", "running", restarts));
                Ok(String::new())
            }
            ["stop", unit] => {
                let restarts = states.get(*unit).map_or(0, |s| s.2);
                states.insert((*unit).to_owned(), ("inactive", "dead", restarts));
                Ok(String::new())
            }
            ["show", unit, ..] => {
                let (active, sub, restarts) = states
                    .get(*unit)
                    .copied()
                    .unwrap_or(("inactive", "dead", 0));
                let (pid, uid) = if active == "active" {
                    (4242, FAKE_UID.to_string())
                } else {
                    (0, "[not set]".to_owned())
                };
                Ok(format!(
                    "ActiveState={active}\nSubState={sub}\nMainPID={pid}\nNRestarts={restarts}\nUID={uid}\n"
                ))
            }
            _ => Err(HostrixError::invalid(format!(
                "unexpected systemctl {}",
                args.join(" ")
            ))),
        }
    }
}

/// The user every service of [`FakeSystemctl`] runs as.
pub const FAKE_UID: u32 = 61_500;

/// The user a service runs as, from what `systemctl show` says of it
/// (`UID=`); `None` while it does not run.
pub fn uid_of(show: &str) -> Option<u32> {
    show.lines()
        .find_map(|line| line.strip_prefix("UID="))
        .and_then(|uid| uid.trim().parse().ok())
        // What systemd says of a user it does not know.
        .filter(|uid| *uid != u32::MAX)
}

/// Where the services of the instances are made: the server itself (as
/// root: [`LocalUnits`]), or through `hostrix-agent` ([`crate::broker::AgentUnits`]),
/// which writes each unit itself from the instance asked, by its own rules.
#[async_trait]
pub trait UnitHost: Send + Sync + std::fmt::Debug {
    /// Writes the service of `spec` and starts it.
    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()>;
    /// Stops the service of `instance` and removes it.
    async fn stop(&self, instance: InstanceId) -> HostrixResult<()>;
    /// What `systemctl show` says of the service of `instance`.
    async fn show(&self, instance: InstanceId) -> HostrixResult<String>;
    /// The instances that have a service here, running or not.
    async fn left(&self) -> HostrixResult<Vec<Left>>;
    /// Whether the service of the instance of `spec` runs, and is the one that
    /// would be written now (its variables are not compared: they are those it
    /// started with).
    async fn runs(&self, spec: &InstanceSpec) -> HostrixResult<bool>;
}

/// The services written on this server, driven by `systemctl`.
#[derive(Debug, Clone)]
pub struct LocalUnits {
    unit_dir: PathBuf,
    settings: UnitSettings,
    systemctl: Arc<dyn Systemctl>,
}

impl LocalUnits {
    /// Writes units into `unit_dir`, as `settings` says, and drives them
    /// with `systemctl`.
    pub fn new(
        unit_dir: impl Into<PathBuf>,
        settings: UnitSettings,
        systemctl: Arc<dyn Systemctl>,
    ) -> Self {
        LocalUnits {
            unit_dir: unit_dir.into(),
            settings,
            systemctl,
        }
    }

    /// Makes the file of `instance`, for `group` to read; and removes those of
    /// the instances gone for a while.
    fn make_log(&self, instance: InstanceId, group: u32) -> HostrixResult<()> {
        let logs = &self.settings.logs;
        for entry in std::fs::read_dir(logs)?.flatten() {
            let path = entry.path();
            let gone = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse::<InstanceId>().ok())
                .is_some_and(|other| !self.unit_dir.join(unit_name(other)).exists());
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|written| written.elapsed().ok())
                .is_some_and(|age| age >= LOGS_KEPT);
            if gone && old {
                let _ = std::fs::remove_file(path);
            }
        }
        let path = logs.join(format!("{instance}.log"));
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o660);
        let file = options.open(&path)?;
        // Whoever collects it empties it too, once read.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::os::unix::fs::fchown(&file, None, Some(group))?;
            file.set_permissions(std::fs::Permissions::from_mode(0o660))?;
        }
        Ok(())
    }

    fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        let partial = path.with_extension("partial");
        let _ = std::fs::remove_file(&partial);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // Closed to the others from its first byte.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::io::Write::write_all(&mut options.open(&partial)?, text.as_bytes())?;
        std::fs::rename(partial, path)?;
        Ok(())
    }
}

#[async_trait]
impl UnitHost for LocalUnits {
    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        let name = unit_name(spec.instance);
        let unit = unit(spec, &self.settings)?;
        if let Some(group) = self.settings.logs_for {
            self.make_log(spec.instance, group)?;
        }
        Self::write_private(
            &self.settings.env_dir.join(format!("{}.env", spec.instance)),
            &env_file(spec)?,
        )?;
        std::fs::create_dir_all(&self.unit_dir)?;
        std::fs::write(self.unit_dir.join(&name), unit)?;
        self.systemctl.run(&["daemon-reload"]).await?;
        self.systemctl.run(&["enable", &name]).await?;
        self.systemctl.run(&["start", &name]).await?;
        Ok(())
    }

    async fn stop(&self, instance: InstanceId) -> HostrixResult<()> {
        let name = unit_name(instance);
        // systemd applies TimeoutStopSec, then kills the control group.
        self.systemctl.run(&["stop", &name]).await?;
        self.systemctl.run(&["disable", &name]).await?;
        let _ = std::fs::remove_file(self.unit_dir.join(&name));
        let _ = std::fs::remove_file(self.settings.env_dir.join(format!("{instance}.env")));
        self.systemctl.run(&["daemon-reload"]).await?;
        Ok(())
    }

    async fn show(&self, instance: InstanceId) -> HostrixResult<String> {
        self.systemctl
            .run(&[
                "show",
                &unit_name(instance),
                "--property=ActiveState,SubState,MainPID,NRestarts,UID",
            ])
            .await
    }

    async fn left(&self) -> HostrixResult<Vec<Left>> {
        let mut left = Vec::new();
        let entries = match std::fs::read_dir(&self.unit_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(left),
            Err(error) => return Err(error.into()),
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(instance) = name.to_str().and_then(instance_of) else {
                continue;
            };
            let unit = std::fs::read_to_string(entry.path()).unwrap_or_default();
            left.push(left_by(instance, &unit));
        }
        left.sort_by_key(|one| one.instance);
        Ok(left)
    }

    async fn runs(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        let written = std::fs::read_to_string(self.unit_dir.join(unit_name(spec.instance)));
        if !written.is_ok_and(|written| unit(spec, &self.settings).is_ok_and(|now| now == written))
        {
            return Ok(false);
        }
        let show = self.show(spec.instance).await?;
        Ok(show.lines().any(|line| line == "ActiveState=active"))
    }
}

/// Runs instances as systemd services.
#[derive(Clone)]
pub struct SystemdRuntime {
    host: Arc<dyn UnitHost>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for SystemdRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemdRuntime")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// The state of an instance from what `systemctl show` says.
pub fn state_of(show: &str) -> (InstanceState, Option<u32>, u32) {
    let value = |key: &str| {
        show.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let state = match value("ActiveState").as_str() {
        "active" | "activating" | "reloading" => InstanceState::Starting,
        "deactivating" => InstanceState::Stopping,
        "failed" => InstanceState::Crashed,
        _ => InstanceState::Stopped,
    };
    let pid = value("MainPID").parse().ok().filter(|pid| *pid > 0);
    (state, pid, value("NRestarts").parse().unwrap_or(0))
}

impl SystemdRuntime {
    /// Instances as services made by `host`.
    pub fn new(host: Arc<dyn UnitHost>, clock: Arc<dyn Clock>) -> Self {
        SystemdRuntime { host, clock }
    }

    async fn status_of(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        let (state, pid, restarts) = state_of(&self.host.show(instance).await?);
        Ok(InstanceStatus {
            instance,
            state,
            handle: pid.map(|p| p.to_string()),
            since: self.clock.now(),
            restarts,
        })
    }
}

#[async_trait]
impl Runtime for SystemdRuntime {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
    ) -> HostrixResult<InstanceStatus> {
        self.host.start(spec).await?;
        logs.line(&format!(
            "started the service {} on port {}",
            unit_name(spec.instance),
            spec.port
        ));
        self.status_of(spec.instance).await
    }

    async fn stop(&self, instance: InstanceId, _grace_secs: u32) -> HostrixResult<InstanceStatus> {
        // The status before the service goes: stopped by systemd.
        self.host.stop(instance).await?;
        self.status_of(instance).await
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.status_of(instance).await
    }

    async fn left(&self) -> HostrixResult<Vec<Left>> {
        self.host.left().await
    }

    async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<Option<InstanceStatus>> {
        if self.host.runs(spec).await? {
            self.status_of(spec.instance).await.map(Some)
        } else {
            Ok(None)
        }
    }
}
