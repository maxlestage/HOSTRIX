//! A step running a shell command in the directory of the build.
//!
//! The command gets only the variables of the build (and a `PATH`), its
//! standard output and errors are logged line by line as they come, and
//! it is stopped when the build is cancelled or when it takes longer than
//! its time limit. Its exit code decides the step.

use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_core::ports::LogSink;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use tokio::io::{AsyncBufReadExt as _, BufReader};

use crate::log::BuildLog;
use crate::pipeline::{Step, StepContext, StepOutcome};

/// The `PATH` of commands that do not bring theirs.
pub const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Runs `command` with `sh -c`.
#[derive(Debug, Clone)]
pub struct CommandStep {
    name: String,
    command: String,
    timeout: Duration,
}

impl CommandStep {
    /// A step named `name` running `command`, for at most `timeout`.
    pub fn new(name: impl Into<String>, command: impl Into<String>, timeout: Duration) -> Self {
        CommandStep {
            name: name.into(),
            command: command.into(),
            timeout,
        }
    }
}

async fn pump(stream: impl tokio::io::AsyncRead + Unpin, log: BuildLog) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        log.line(&line);
    }
}

#[async_trait]
impl Step for CommandStep {
    fn name(&self) -> &str {
        &self.name
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        ctx.log.line(&format!("$ {}", self.command));
        let mut command = tokio::process::Command::new("sh");
        command
            .arg("-c")
            .arg(&self.command)
            .current_dir(&ctx.dir)
            .env_clear()
            .envs(&ctx.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if !ctx.env.contains_key("PATH") {
            command.env("PATH", DEFAULT_PATH);
        }
        if !ctx.env.contains_key("HOME") {
            command.env("HOME", &ctx.dir);
        }
        let mut child = command
            .spawn()
            .map_err(|e| HostrixError::other(format!("cannot start the command: {e}")))?;
        let stdout = child
            .stdout
            .take()
            .map(|s| tokio::spawn(pump(s, ctx.log.clone())));
        let stderr = child
            .stderr
            .take()
            .map(|s| tokio::spawn(pump(s, ctx.log.clone())));
        let cancel = ctx.cancel.clone();
        let ended = tokio::select! {
            status = child.wait() => Some(status),
            () = tokio::time::sleep(self.timeout) => None,
            () = cancel.cancelled() => {
                let _ = child.kill().await;
                return Err(HostrixError::Cancelled("the build was cancelled".into()));
            }
        };
        let Some(status) = ended else {
            let _ = child.kill().await;
            return Err(HostrixError::Timeout(format!(
                "the command took longer than {} s",
                self.timeout.as_secs()
            )));
        };
        let status =
            status.map_err(|e| HostrixError::other(format!("the command was lost: {e}")))?;
        // Everything it wrote is logged before the step ends.
        for pump in [stdout, stderr].into_iter().flatten() {
            let _ = pump.await;
        }
        if status.success() {
            Ok(StepOutcome::Done)
        } else {
            // The project failed, not HOSTRIX.
            Err(HostrixError::invalid(match status.code() {
                Some(code) => format!("the command failed (exit code {code})"),
                None => "the command was killed by a signal".to_owned(),
            }))
        }
    }
}
