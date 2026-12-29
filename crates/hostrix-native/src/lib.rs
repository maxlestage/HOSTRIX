//! # Hostrix hostrix-native
//!
//! The native runtime: an instance is the start command of its artifact,
//! run by `sh -c` in the artifact's folder.
//!
//! - it gets the variables of its release and nothing else, plus `PORT`
//!   (the port it must listen on), `HOST` (`127.0.0.1`: only the proxy
//!   reaches it), a `PATH` and a `HOME`;
//! - its output goes, line by line, to its own log file;
//! - it runs in its own process group: stopping sends `SIGTERM` to the
//!   whole group, waits the grace period, then sends `SIGKILL`;
//! - an exit nobody asked for is a crash, with its exit code.
//!
//! [`systemd`] runs instances as systemd services instead, so they outlive
//! `hostrixd`.

pub mod broker;
pub mod systemd;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::model::{InstanceSpec, InstanceState, InstanceStatus};
use hostrix_contracts::ports::{CommandCheck, LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::InstanceId;
use hostrix_core::programs;
use hostrix_process::Signal;
use tokio::io::AsyncReadExt as _;
use tokio::sync::watch;

/// The `PATH` of instances that do not bring theirs.
pub const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

struct Process {
    pid: u32,
    status: InstanceStatus,
    stopping: bool,
    exit_code: Option<i32>,
    exited: watch::Receiver<bool>,
}

type Table = Arc<Mutex<HashMap<InstanceId, Process>>>;

/// Runs instances as processes of the server.
#[derive(Clone)]
pub struct NativeRuntime {
    logs: PathBuf,
    clock: Arc<dyn Clock>,
    processes: Table,
}

impl std::fmt::Debug for NativeRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeRuntime")
            .field("logs", &self.logs)
            .finish_non_exhaustive()
    }
}

/// Sends `signal` to the process group `pid`.
fn signal_group(pid: u32, signal: Signal) {
    let _ = hostrix_process::signal_group(pid, signal);
}

impl NativeRuntime {
    /// Writes the output of each instance to `<logs>/<instance>.log`.
    pub fn new(logs: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        NativeRuntime {
            logs: logs.into(),
            clock,
            processes: Arc::default(),
        }
    }

    /// Where the output of an instance goes.
    pub fn log_file(&self, instance: InstanceId) -> PathBuf {
        self.logs.join(format!("{instance}.log"))
    }

    /// The exit code of an instance that ended, when it had one.
    pub fn exit_code(&self, instance: InstanceId) -> Option<i32> {
        self.lock().get(&instance).and_then(|p| p.exit_code)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<InstanceId, Process>> {
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn environment(spec: &InstanceSpec, dir: &Path) -> Vec<(String, String)> {
        let mut env = spec.env.clone();
        if programs::has_programs(dir) {
            programs::with_programs(&mut env, &dir.display().to_string(), DEFAULT_PATH);
        }
        let mut env: Vec<(String, String)> = env.into_iter().collect();
        let set =
            |env: &mut Vec<(String, String)>, name: &str, value: String, force: bool| match env
                .iter_mut()
                .find(|(k, _)| k == name)
            {
                Some(entry) if force => entry.1 = value,
                Some(_) => {}
                None => env.push((name.to_owned(), value)),
            };
        set(&mut env, "PORT", spec.port.to_string(), true);
        set(&mut env, "HOST", "127.0.0.1".to_owned(), false);
        set(&mut env, "PATH", DEFAULT_PATH.to_owned(), false);
        set(&mut env, "HOME", dir.display().to_string(), false);
        env
    }
}

/// Copies the lines of `stream` into the shared log file.
async fn pump(mut stream: impl tokio::io::AsyncRead + Unpin, file: Arc<Mutex<std::fs::File>>) {
    let write = |line: &str| {
        let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(file, "{line}");
    };
    let mut lines = hostrix_core::lines::Lines::default();
    let mut part = vec![0; 16 * 1024];
    while let Ok(read @ 1..) = stream.read(&mut part).await {
        lines.take(&part[..read], write);
    }
    lines.finish(write);
}

#[async_trait]
impl Runtime for NativeRuntime {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
    ) -> HostrixResult<InstanceStatus> {
        let command = spec
            .artifact
            .start_command
            .clone()
            .ok_or_else(|| HostrixError::invalid("the artifact has no start command"))?;
        let dir = PathBuf::from(&spec.artifact.location);
        if !dir.is_dir() {
            return Err(HostrixError::not_found("artifact folder", dir.display()));
        }
        if let Some(running) = self.lock().get(&spec.instance)
            && !*running.exited.borrow()
        {
            return Err(HostrixError::Conflict(format!(
                "the instance {} is already running",
                spec.instance
            )));
        }
        std::fs::create_dir_all(&self.logs)?;
        let file = Arc::new(Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.log_file(spec.instance))?,
        ));
        if !spec.volumes.is_empty() {
            logs.line("volumes apply to containers only: this native instance has none");
        }
        let mut child = tokio::process::Command::new("sh");
        child
            .arg("-c")
            // No core dump: the memory of an instance holds its secrets.
            .arg(format!("ulimit -c 0 2>/dev/null; {command}"))
            .current_dir(&dir)
            .env_clear()
            .envs(Self::environment(spec, &dir))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        child.process_group(0);
        let mut child = child
            .spawn()
            .map_err(|e| HostrixError::Unavailable(format!("cannot start `{command}`: {e}")))?;
        let pid = child
            .id()
            .ok_or_else(|| HostrixError::Unavailable("the process ended at once".into()))?;
        if let Some(out) = child.stdout.take() {
            tokio::spawn(pump(out, Arc::clone(&file)));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(pump(err, Arc::clone(&file)));
        }
        let status = InstanceStatus {
            instance: spec.instance,
            state: InstanceState::Starting,
            handle: Some(pid.to_string()),
            since: self.clock.now(),
            restarts: 0,
        };
        let (tx, rx) = watch::channel(false);
        self.lock().insert(
            spec.instance,
            Process {
                pid,
                status: status.clone(),
                stopping: false,
                exit_code: None,
                exited: rx,
            },
        );
        // The watcher owns the child: it notices its end, asked for or not.
        let processes = Arc::clone(&self.processes);
        let clock = Arc::clone(&self.clock);
        let instance = spec.instance;
        tokio::spawn(async move {
            let ended = child.wait().await;
            let code = ended.ok().and_then(|s| s.code());
            {
                let mut table = processes.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(process) = table.get_mut(&instance) {
                    process.exit_code = code;
                    process.status.state = if process.stopping || code == Some(0) {
                        InstanceState::Stopped
                    } else {
                        InstanceState::Crashed
                    };
                    process.status.since = clock.now();
                }
            }
            let _ = tx.send(true);
        });
        logs.line(&format!(
            "started `{command}` on port {} (pid {pid})",
            spec.port
        ));
        Ok(status)
    }

    async fn stop(&self, instance: InstanceId, grace_secs: u32) -> HostrixResult<InstanceStatus> {
        let (pid, mut exited) = {
            let mut table = self.lock();
            let process = table
                .get_mut(&instance)
                .ok_or_else(|| HostrixError::not_found("instance", instance))?;
            if *process.exited.borrow() {
                return Ok(process.status.clone());
            }
            process.stopping = true;
            process.status.state = InstanceState::Stopping;
            (process.pid, process.exited.clone())
        };
        signal_group(pid, Signal::Term);
        let graceful = tokio::time::timeout(
            Duration::from_secs(u64::from(grace_secs)),
            exited.wait_for(|done| *done),
        )
        .await
        .is_ok();
        if !graceful {
            signal_group(pid, Signal::Kill);
            let killed =
                tokio::time::timeout(Duration::from_secs(10), exited.wait_for(|done| *done))
                    .await
                    .is_ok();
            if !killed {
                return Err(HostrixError::Unavailable(format!(
                    "the instance {instance} did not stop, even killed"
                )));
            }
        }
        self.status(instance).await
    }

    async fn command_check(&self, _: InstanceId, _: &str) -> CommandCheck {
        CommandCheck::Beside
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.lock()
            .get(&instance)
            .map(|p| p.status.clone())
            .ok_or_else(|| HostrixError::not_found("instance", instance))
    }
}

#[cfg(test)]
mod tests;
