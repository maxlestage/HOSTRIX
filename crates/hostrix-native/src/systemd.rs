//! Instances as systemd services, so they outlive `hostrixd` and start
//! again with the server.
//!
//! - [`unit()`] writes the service of an instance: its folder, its start
//!   command, its port, its limits (`CPUQuota`, `MemoryMax`, `TasksMax`),
//!   a graceful stop of the whole control group, restarts on failure, and
//!   the hardening systemd offers (`NoNewPrivileges`, `ProtectSystem`,
//!   `PrivateTmp`…). The variables go to a separate `0600` file, never in
//!   the unit, which anyone can read;
//! - [`SystemdRuntime`] runs instances through `systemctl`, behind the
//!   [`Systemctl`] interface: [`FakeSystemctl`] stands in for it in tests
//!   and on the simulated platform.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::model::{InstanceSpec, InstanceState, InstanceStatus};
use hostrix_contracts::ports::{LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::InstanceId;

/// Where the units of HOSTRIX are written on the server.
pub const UNIT_DIR: &str = "/etc/systemd/system";
/// The target grouping every instance.
pub const TARGET: &str = "hostrix-apps.target";

/// How units are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitSettings {
    /// The user instances run as.
    pub user: String,
    /// Where the output of instances goes, one file each.
    pub logs: PathBuf,
    /// Where the variables of instances are written, one file each.
    pub env_dir: PathBuf,
    /// Seconds an instance has to stop before it is killed.
    pub stop_timeout_secs: u32,
}

/// The name of the service of `instance`.
pub fn unit_name(instance: InstanceId) -> String {
    format!("hostrix-{instance}.service")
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
    let mut env: BTreeMap<&str, String> = spec
        .env
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    env.insert("PORT", spec.port.to_string());
    env.entry("HOST").or_insert_with(|| "127.0.0.1".to_owned());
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
    let _ = writeln!(text, "StartLimitIntervalSec=60");
    let _ = writeln!(text, "StartLimitBurst=5");
    let _ = writeln!(text);
    let _ = writeln!(text, "[Service]");
    let _ = writeln!(text, "Type=simple");
    let _ = writeln!(text, "User={}", settings.user);
    let _ = writeln!(text, "Group={}", settings.user);
    let _ = writeln!(text, "WorkingDirectory={}", spec.artifact.location);
    let _ = writeln!(text, "EnvironmentFile={}", env.display());
    let _ = writeln!(text, "ExecStart=/bin/sh -c {}", exec_quote(command));
    let _ = writeln!(text, "Restart=on-failure");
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
    for line in [
        "NoNewPrivileges=yes",
        "PrivateTmp=yes",
        "PrivateDevices=yes",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "ProtectKernelTunables=yes",
        "ProtectKernelModules=yes",
        "ProtectControlGroups=yes",
        "RestrictSUIDSGID=yes",
        "RestrictNamespaces=yes",
        "LockPersonality=yes",
        "RestrictRealtime=yes",
    ] {
        let _ = writeln!(text, "{line}");
    }
    let _ = writeln!(text, "ReadWritePaths={}", spec.artifact.location);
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
                let pid = if active == "active" { 4242 } else { 0 };
                Ok(format!(
                    "ActiveState={active}\nSubState={sub}\nMainPID={pid}\nNRestarts={restarts}\n"
                ))
            }
            _ => Err(HostrixError::invalid(format!(
                "unexpected systemctl {}",
                args.join(" ")
            ))),
        }
    }
}

/// Runs instances as systemd services.
#[derive(Clone)]
pub struct SystemdRuntime {
    unit_dir: PathBuf,
    settings: UnitSettings,
    systemctl: Arc<dyn Systemctl>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for SystemdRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemdRuntime")
            .field("unit_dir", &self.unit_dir)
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
    /// Writes units into `unit_dir` and drives them with `systemctl`.
    pub fn new(
        unit_dir: impl Into<PathBuf>,
        settings: UnitSettings,
        systemctl: Arc<dyn Systemctl>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        SystemdRuntime {
            unit_dir: unit_dir.into(),
            settings,
            systemctl,
            clock,
        }
    }

    fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let partial = path.with_extension("partial");
        std::fs::write(&partial, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(partial, path)?;
        Ok(())
    }

    async fn status_of(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        let show = self
            .systemctl
            .run(&[
                "show",
                &unit_name(instance),
                "--property=ActiveState,SubState,MainPID,NRestarts",
            ])
            .await?;
        let (state, pid, restarts) = state_of(&show);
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
        let name = unit_name(spec.instance);
        let unit = unit(spec, &self.settings)?;
        Self::write_private(
            &self.settings.env_dir.join(format!("{}.env", spec.instance)),
            &env_file(spec)?,
        )?;
        std::fs::create_dir_all(&self.unit_dir)?;
        std::fs::write(self.unit_dir.join(&name), unit)?;
        self.systemctl.run(&["daemon-reload"]).await?;
        self.systemctl.run(&["enable", &name]).await?;
        self.systemctl.run(&["start", &name]).await?;
        logs.line(&format!("started the service {name} on port {}", spec.port));
        self.status_of(spec.instance).await
    }

    async fn stop(&self, instance: InstanceId, _grace_secs: u32) -> HostrixResult<InstanceStatus> {
        let name = unit_name(instance);
        // systemd applies TimeoutStopSec, then kills the control group.
        self.systemctl.run(&["stop", &name]).await?;
        self.systemctl.run(&["disable", &name]).await?;
        let status = self.status_of(instance).await?;
        let _ = std::fs::remove_file(self.unit_dir.join(&name));
        let _ = std::fs::remove_file(self.settings.env_dir.join(format!("{instance}.env")));
        self.systemctl.run(&["daemon-reload"]).await?;
        Ok(status)
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.status_of(instance).await
    }
}
