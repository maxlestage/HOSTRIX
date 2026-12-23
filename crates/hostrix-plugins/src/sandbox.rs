//! Where a plugin runs: bubblewrap, through the jail of
//! [`hostrix_build_isolation`], in a cgroup of its own.
//!
//! There is no way around it: without bubblewrap, its filter or a cgroup,
//! no plugin starts, and [`Sandbox::ready`] says what to do.

use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_build_isolation::{Cgroup, Limits, PluginJail};
use hostrix_core::prelude::{HostrixError, HostrixResult, ResultExt as _};
use hostrix_plugin_protocol::{CPU_MILLIS, ERRORS_KEPT, MAX_ERRORS, MAX_PROCESSES, clean};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite};
use tokio::process::{Child, ChildStderr};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::host::blocking;

/// What is to be run.
#[derive(Clone)]
pub struct Launch {
    /// The name of the plugin.
    pub name: String,
    /// The file to run, one of `files`.
    pub run: String,
    /// Whether it sees the programs of the server (`/usr`).
    pub system: bool,
    /// Its files, as they were checked.
    pub files: Vec<(String, Vec<u8>)>,
    /// The memory it may use, in mebibytes, its files aside.
    pub memory_mib: u32,
}

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("name", &self.name)
            .field("run", &self.run)
            .field("system", &self.system)
            .field("files", &self.files.len())
            .field("memory_mib", &self.memory_mib)
            .finish()
    }
}

/// How one speaks to a plugin.
pub struct Pipes {
    /// Its standard input.
    pub input: Box<dyn AsyncWrite + Send + Unpin>,
    /// Its standard output.
    pub output: Box<dyn AsyncRead + Send + Unpin>,
}

/// How a run ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ended {
    /// Its exit code; none when it was stopped.
    pub code: Option<i32>,
    /// Whether it was stopped for want of memory.
    pub out_of_memory: bool,
    /// Whether it was stopped for what it wrote on its standard error, more
    /// than [`MAX_ERRORS`].
    pub too_many_errors: bool,
    /// The end of what it wrote there.
    pub said: String,
}

/// What runs plugins.
#[async_trait]
pub trait Sandbox: Send + Sync + std::fmt::Debug {
    /// Whether a plugin can run, tried for real. The error says what is
    /// missing and what to do.
    async fn ready(&self) -> HostrixResult<()>;
    /// Starts a plugin.
    async fn start(&self, launch: Launch) -> HostrixResult<Box<dyn Running>>;
}

/// A plugin running. Dropped, it is stopped too.
#[async_trait]
pub trait Running: Send {
    /// How to speak to it, once.
    fn pipes(&mut self) -> Option<Pipes>;
    /// Stops it and all it started, and says how it ended. One that is
    /// ending by itself has `grace` to do so: its exit code says more than
    /// the signal that would stop it.
    async fn end(self: Box<Self>, grace: Duration) -> Ended;
}

/// Bubblewrap and the cgroup systemd delegates to hostrixd.
#[derive(Debug)]
pub struct Bwrap {
    bwrap: Option<PathBuf>,
    cgroups: Option<PathBuf>,
    /// Names the cgroups apart.
    runs: AtomicU64,
}

/// How long the sandbox has to say that it works.
const PROBE: Duration = Duration::from_secs(10);

impl Bwrap {
    /// Through the bubblewrap at `bwrap`, limited in cgroups under
    /// `cgroups`. Both are needed: without one of them, no plugin runs.
    pub fn new(bwrap: Option<PathBuf>, cgroups: Option<PathBuf>) -> Self {
        Bwrap {
            bwrap,
            cgroups,
            runs: AtomicU64::new(1),
        }
    }

    async fn jailed(&self, launch: Launch) -> HostrixResult<Jailed> {
        let missing = |what: &str| HostrixError::Unavailable(what.to_owned());
        let bwrap = self
            .bwrap
            .clone()
            .ok_or_else(|| missing("bubblewrap is missing: install the package bubblewrap"))?;
        let root = self.cgroups.clone().ok_or_else(|| {
            missing(
                "there is no cgroup to limit a plugin in: hostrixd was not started by systemd, \
                 or its unit does not say Delegate=cpu memory pids",
            )
        })?;
        let run = self.runs.fetch_add(1, Ordering::Relaxed);
        let (mut command, cgroup) = blocking(move || {
            let files: Vec<(&str, &[u8])> = launch
                .files
                .iter()
                .map(|(path, contents)| (path.as_str(), contents.as_slice()))
                .collect();
            // The copy of its files the jail makes is in its memory.
            let weight: usize = files.iter().map(|(_, contents)| contents.len()).sum();
            let weight = u32::try_from(weight.div_ceil(1024 * 1024)).unwrap_or(u32::MAX);
            let limits = Limits {
                cpu_millis: Some(CPU_MILLIS),
                memory_mib: Some(launch.memory_mib.saturating_add(weight)),
                pids: MAX_PROCESSES,
                // Kept by who waits for the answer.
                timeout: Duration::MAX,
            };
            let jail = PluginJail::new(bwrap)?;
            let cgroup =
                Cgroup::create_in(&root, "plugins", &format!("{}-{run}", launch.name), &limits)
                    .map_err(|e| {
                        HostrixError::Unavailable(format!(
                            "the limits of a plugin cannot be set ({e}): the unit of hostrixd \
                             must say Delegate=cpu memory pids, and not ProtectControlGroups="
                        ))
                    })?;
            match jail.command(&cgroup, &files, &launch.run, launch.system) {
                Ok(command) => Ok((command, cgroup)),
                Err(error) => {
                    let _ = cgroup.remove();
                    Err(error)
                }
            }
        })
        .await?;
        // Here and not above: the kernel stops the plugin when the thread
        // that started it ends, and those of `blocking` do not last.
        let started = command.spawn().and_then(|mut child| {
            let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
            let (Some(input), Some(output), Some(errors)) = pipes else {
                return Err(std::io::Error::other("a pipe is missing"));
            };
            Ok((child, input, output, errors))
        });
        let (child, input, output, errors) = match started {
            Ok(started) => started,
            Err(error) => {
                let _ = blocking(move || cgroup.remove()).await;
                return Err(error).context("starting the sandbox of a plugin");
            }
        };
        let (stop, stopped) = oneshot::channel();
        Ok(Jailed {
            cgroup: cgroup.clone(),
            pipes: Some(Pipes {
                input: Box::new(input),
                output: Box::new(output),
            }),
            stop: Some(stop),
            keeper: Some(tokio::spawn(keep(child, errors, cgroup, stopped))),
        })
    }
}

#[async_trait]
impl Sandbox for Bwrap {
    async fn ready(&self) -> HostrixResult<()> {
        const SCRIPT: &[u8] = b"#!/bin/sh\necho here\nread -r _\n";
        const MEMORY_MIB: u32 = 32;
        let mut jailed = self
            .jailed(Launch {
                name: "ready".to_owned(),
                run: "ready".to_owned(),
                system: true,
                files: vec![("ready".to_owned(), SCRIPT.to_vec())],
                memory_mib: MEMORY_MIB,
            })
            .await?;
        // Held until the end: the script waits for a line.
        let pipes = jailed.pipes();
        let mut line = String::new();
        let mut ran = false;
        if let Some(pipes) = pipes {
            let mut output = tokio::io::BufReader::new(pipes.output.take(64));
            ran = tokio::time::timeout(PROBE, output.read_line(&mut line))
                .await
                .is_ok_and(|read| read.is_ok())
                && line == "here\n";
            if ran {
                let limits = jailed.limits();
                // Its file weighs next to nothing, and counts for a whole one.
                let wanted = u64::from(MEMORY_MIB + 1) * 1024 * 1024;
                if limits != (true, Some(wanted)) {
                    Box::new(jailed).end(Duration::ZERO).await;
                    return Err(HostrixError::Unavailable(format!(
                        "the limits of a plugin do not hold: its cgroup says {limits:?} \
                         (process inside, memory). The unit of hostrixd must say \
                         Delegate=cpu memory pids, and not ProtectControlGroups="
                    )));
                }
            }
        }
        let ended = Box::new(jailed).end(Duration::from_millis(500)).await;
        if ran {
            return Ok(());
        }
        let restricted = blocking(|| {
            let file = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";
            Ok(std::fs::read_to_string(file).is_ok_and(|text| text.trim() == "1"))
        })
        .await?;
        let what = if restricted {
            "AppArmor refuses it the namespaces it needs \
             (kernel.apparmor_restrict_unprivileged_userns is 1): allow them to /usr/bin/bwrap"
        } else {
            "bubblewrap does not work here"
        };
        Err(HostrixError::Unavailable(format!(
            "the sandbox of the plugins does not start: {what}: {}",
            match clean(&ended.said, 300) {
                said if said.is_empty() => "it says nothing".to_owned(),
                said => said,
            }
        )))
    }

    async fn start(&self, launch: Launch) -> HostrixResult<Box<dyn Running>> {
        Ok(Box::new(self.jailed(launch).await?))
    }
}

/// A plugin in its jail.
struct Jailed {
    cgroup: Cgroup,
    pipes: Option<Pipes>,
    /// Asks the keeper to stop it; dropped, it stops it at once.
    stop: Option<oneshot::Sender<Duration>>,
    keeper: Option<JoinHandle<Ended>>,
}

impl Jailed {
    /// Whether a process is in its cgroup, and the memory allowed there.
    fn limits(&self) -> (bool, Option<u64>) {
        let read = |file| std::fs::read_to_string(self.cgroup.path().join(file)).ok();
        (
            read("cgroup.procs").is_some_and(|pids| !pids.trim().is_empty()),
            read("memory.max").and_then(|max| max.trim().parse().ok()),
        )
    }
}

#[async_trait]
impl Running for Jailed {
    fn pipes(&mut self) -> Option<Pipes> {
        self.pipes.take()
    }

    async fn end(mut self: Box<Self>, grace: Duration) -> Ended {
        if let Some(stop) = self.stop.take() {
            // Gone already: it ended before.
            let _ = stop.send(grace);
        }
        match self.keeper.take() {
            Some(keeper) => keeper.await.unwrap_or_default(),
            None => Ended::default(),
        }
    }
}

impl Drop for Jailed {
    fn drop(&mut self) {
        // Nobody waits for its end: `stop`, dropped, has the keeper do the
        // rest. The processes do not outlive this line.
        if self.stop.is_some() {
            self.cgroup.kill();
        }
    }
}

/// The end of what a plugin writes on its standard error.
#[derive(Default)]
struct Tail {
    kept: Vec<u8>,
    total: usize,
}

impl Tail {
    fn add(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len());
        self.kept.extend_from_slice(bytes);
        let extra = self.kept.len().saturating_sub(ERRORS_KEPT);
        self.kept.drain(..extra);
    }

    fn is_too_much(&self) -> bool {
        self.total > MAX_ERRORS
    }
}

/// Follows a plugin until it is asked to stop it: reads its standard error,
/// so that it never waits for a reader, and stops it when it writes too
/// much there. Leaves neither a process nor a cgroup.
async fn keep(
    mut child: Child,
    mut errors: ChildStderr,
    cgroup: Cgroup,
    mut stop: oneshot::Receiver<Duration>,
) -> Ended {
    let mut tail = Tail::default();
    let mut piece = [0; 4 * 1024];
    let mut open = true;
    let mut status: Option<ExitStatus> = None;
    let mut until: Option<Instant> = None;
    while !tail.is_too_much() && (open || status.is_none() || until.is_none()) {
        tokio::select! {
            asked = &mut stop, if until.is_none() => {
                until = Some(Instant::now() + asked.unwrap_or_default());
            }
            () = tokio::time::sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => {
                break;
            }
            read = errors.read(&mut piece), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(read) => tail.add(&piece[..read]),
            },
            ended = child.wait(), if status.is_none() => match ended {
                Ok(ended) => status = Some(ended),
                Err(_) => break,
            },
        }
    }
    let too_many_errors = tail.is_too_much();
    cgroup.kill();
    // Bubblewrap itself: all it started goes with it, cgroup or not.
    let _ = child.start_kill();
    if status.is_none() {
        status = child.wait().await.ok();
    }
    // What was still in the pipe, that nobody writes to any more.
    let rest = async {
        while open && !tail.is_too_much() {
            match errors.read(&mut piece).await {
                Ok(0) | Err(_) => break,
                Ok(read) => tail.add(&piece[..read]),
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(500), rest).await;
    let out_of_memory = cgroup.out_of_memory();
    if let Err(error) = blocking(move || cgroup.remove()).await {
        tracing::warn!(%error, "the cgroup of a plugin is left behind");
    }
    Ended {
        code: status.and_then(|status| status.code()),
        out_of_memory,
        too_many_errors,
        said: String::from_utf8_lossy(&tail.kept).into_owned(),
    }
}
