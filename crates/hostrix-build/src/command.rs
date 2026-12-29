//! A step running a shell command in the directory of the build.
//!
//! The command gets only the variables of the build (and a `PATH`), its
//! standard output and errors are logged line by line as they come, and
//! it is stopped when the build is cancelled or when it takes longer than
//! its time limit. Its exit code decides the step.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::BuildId;
use tokio::io::AsyncReadExt as _;

use crate::log::BuildLog;
use crate::pipeline::{Step, StepContext, StepOutcome};

/// The `PATH` of commands that do not bring theirs.
pub const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// What confines a command: a user, a cgroup… (`hostrix-build-isolation`).
pub trait Isolation: Send + Sync + std::fmt::Debug {
    /// Prepares the command before it starts (its user, its group…) and
    /// gives it `env`, its variables: what starts a sandbox runs outside of
    /// it, and must not see those a project chose (`LD_PRELOAD`…).
    fn configure(
        &self,
        command: &mut tokio::process::Command,
        env: &BTreeMap<String, String>,
    ) -> HostrixResult<()>;
    /// Confines the started process (`pid`), and every one it starts.
    fn attach(&self, pid: u32) -> HostrixResult<()>;
    /// Stops every process of the command, its children included.
    fn kill_all(&self);
    /// What the command used, in words, once it is over.
    fn usage(&self) -> Option<String> {
        None
    }
    /// The program actually started for `program` with `args` in `dir`: a
    /// sandbox around it, for instance. By default, the program itself.
    fn wrap(&self, program: &str, args: Vec<String>, dir: &Path) -> (String, Vec<String>) {
        let _ = dir;
        (program.to_owned(), args)
    }
    /// What confines the command, in words, written in the log first.
    fn notes(&self) -> Vec<String> {
        Vec::new()
    }
    /// Frees what confined the command, once it is over.
    fn release(&self) {}
    /// Why the command was stopped, when its confinement stopped it (out
    /// of memory, too much written…), in words.
    fn failure(&self) -> Option<String> {
        None
    }
}

/// Confines each command of a build when it starts: an [`Isolation`] of its
/// own, for the build and the directory it runs in.
pub trait Confiner: Send + Sync + std::fmt::Debug {
    /// The isolation of a command of `build` in `dir`, that writes in
    /// `writable` too.
    fn confine(
        &self,
        build: BuildId,
        dir: &Path,
        writable: &[PathBuf],
    ) -> HostrixResult<Arc<dyn Isolation>>;

    /// The same, for commands that take `memory_mib` at most; `None` when it
    /// allows no more already, or limits nothing.
    fn within(&self, memory_mib: u32) -> Option<Arc<dyn Confiner>> {
        let _ = memory_mib;
        None
    }
}

/// Runs `command` with `sh -c`.
#[derive(Debug, Clone)]
pub struct CommandStep {
    name: String,
    command: String,
    timeout: Duration,
    isolation: Option<Arc<dyn Isolation>>,
    confiner: Option<Arc<dyn Confiner>>,
}

impl CommandStep {
    /// A step named `name` running `command`, for at most `timeout`.
    pub fn new(name: impl Into<String>, command: impl Into<String>, timeout: Duration) -> Self {
        CommandStep {
            name: name.into(),
            command: command.into(),
            timeout,
            isolation: None,
            confiner: None,
        }
    }

    /// The same step, confined by `isolation`.
    pub fn isolated(mut self, isolation: Arc<dyn Isolation>) -> Self {
        self.isolation = Some(isolation);
        self
    }

    /// The same step, confined by what `confiner` makes when it starts.
    pub fn confined(mut self, confiner: Option<Arc<dyn Confiner>>) -> Self {
        self.confiner = confiner;
        self
    }
}

async fn pump(mut stream: impl tokio::io::AsyncRead + Unpin, log: BuildLog) {
    let mut lines = hostrix_core::lines::Lines::default();
    let mut part = vec![0; 16 * 1024];
    while let Ok(read @ 1..) = stream.read(&mut part).await {
        lines.take(&part[..read], |line| log.line(line));
    }
    lines.finish(|line| log.line(line));
}

#[async_trait]
impl Step for CommandStep {
    fn name(&self) -> &str {
        &self.name
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        ctx.log.line(&format!("$ {}", self.command));
        // An isolation given is shared by the steps; one made for this
        // command is released after it.
        let (isolation, made) = match (&self.isolation, &self.confiner) {
            (Some(isolation), _) => (Some(Arc::clone(isolation)), false),
            (None, Some(confiner)) => (
                Some(confiner.confine(ctx.build, &ctx.dir, &ctx.writable)?),
                true,
            ),
            (None, None) => (None, false),
        };
        let outcome = self.run_in(ctx, isolation.as_ref()).await;
        if let (Some(isolation), true) = (&isolation, made) {
            isolation.release();
        }
        outcome
    }
}

impl CommandStep {
    async fn run_in(
        &self,
        ctx: &mut StepContext,
        isolation: Option<&Arc<dyn Isolation>>,
    ) -> HostrixResult<StepOutcome> {
        let args = vec!["-c".to_owned(), self.command.clone()];
        let (program, args) = match isolation {
            Some(isolation) => {
                for note in isolation.notes() {
                    ctx.log.line(&format!("   {note}"));
                }
                isolation.wrap("sh", args, &ctx.dir)
            }
            None => ("sh".to_owned(), args),
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .current_dir(&ctx.dir)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut env = ctx.env.clone();
        // What the project installs for itself is there for its next command.
        let dir = ctx.dir.display().to_string();
        hostrix_core::programs::with_programs(&mut env, &dir, DEFAULT_PATH);
        env.entry("HOME".to_owned())
            .or_insert_with(|| ctx.dir.display().to_string());
        match isolation {
            Some(isolation) => isolation.configure(&mut command, &env)?,
            None => {
                command.envs(&env);
            }
        }
        let mut child = command
            .spawn()
            .map_err(|e| HostrixError::other(format!("cannot start the command: {e}")))?;
        if let (Some(isolation), Some(pid)) = (isolation, child.id())
            && let Err(error) = isolation.attach(pid)
        {
            let _ = child.kill().await;
            return Err(error);
        }
        let kill_all = |child: &mut tokio::process::Child| {
            if let Some(isolation) = isolation {
                isolation.kill_all();
            }
            child.start_kill()
        };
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
                let _ = kill_all(&mut child);
                let _ = child.wait().await;
                return Err(HostrixError::Cancelled("the build was cancelled".into()));
            }
        };
        let Some(status) = ended else {
            let _ = kill_all(&mut child);
            let _ = child.wait().await;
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
        if let Some(usage) = isolation.and_then(|i| i.usage()) {
            ctx.log.line(&format!("   used {usage}"));
        }
        if status.success() {
            Ok(StepOutcome::Done)
        } else {
            // A limit reached says so.
            if let Some(reason) = isolation.and_then(|i| i.failure()) {
                return Err(HostrixError::LimitExceeded(reason));
            }
            // The project failed, not HOSTRIX.
            Err(HostrixError::invalid(match status.code() {
                Some(code) => format!("the command failed (exit code {code})"),
                None => "the command was killed by a signal".to_owned(),
            }))
        }
    }
}
