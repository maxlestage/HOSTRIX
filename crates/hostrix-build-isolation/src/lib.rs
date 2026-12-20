//! # Hostrix hostrix-build-isolation
//!
//! A build runs confined, so that a project cannot harm the server nor the
//! other applications:
//!
//! - a **dedicated user** (`hostrix-build`), never root, owning only the
//!   build's own folder;
//! - a **disposable folder** per build (`0700`), removed afterwards;
//! - a **cgroup v2** per build: `cpu.max` from the CPU limit,
//!   `memory.max` with no swap, `pids.max` against fork bombs; every
//!   process the build starts lands in it, `cgroup.kill` stops them all at
//!   once (a timeout or a cancellation leaves nothing behind), and
//!   `memory.peak` and `cpu.stat` say what the build used;
//! - the **duration** is bounded by the build command's time limit.
//!
//! - a **jail** ([`Jail`], bubblewrap): namespaces of its own, a read-only
//!   system where HOSTRIX's own data is hidden, no capability, dangerous
//!   system calls refused (seccomp), the network cut or not.
//!
//! [`Jailer`] confines each command of a build as it starts.
//!
//! The cgroup tree is read from a configurable root
//! (`/sys/fs/cgroup/hostrix` on the server): without cgroups v2, or
//! without the rights to use them, the build still runs and its report
//! says that the limits did not apply.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hostrix_build::{Confiner, Isolation};
use hostrix_core::id::BuildId;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

/// The default root of the cgroups of HOSTRIX.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup/hostrix";
/// The most processes a build may run at once.
pub const DEFAULT_PIDS: u32 = 4096;
/// The period of `cpu.max`, in microseconds.
const CPU_PERIOD: u64 = 100_000;

/// The limits of a build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// Thousandths of a CPU (1000 = one CPU); `None`: no limit.
    pub cpu_millis: Option<u32>,
    /// Memory, in mebibytes; `None`: no limit.
    pub memory_mib: Option<u32>,
    /// The most processes at once.
    pub pids: u32,
    /// How long the build may take.
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            cpu_millis: None,
            memory_mib: Some(4096),
            pids: DEFAULT_PIDS,
            timeout: Duration::from_secs(1800),
        }
    }
}

/// The user builds run as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildUser {
    /// Its user id.
    pub uid: u32,
    /// Its group id.
    pub gid: u32,
}

/// The cgroup of one build.
#[derive(Debug, Clone)]
pub struct Cgroup {
    path: PathBuf,
}

fn write(path: &Path, value: &str) -> HostrixResult<()> {
    std::fs::write(path, value)
        .map_err(|e| HostrixError::Unavailable(format!("cannot write {}: {e}", path.display())))
}

impl Cgroup {
    /// Whether the cgroup tree at `root` can hold builds: cgroups v2 with
    /// the `cpu`, `memory` and `pids` controllers.
    pub fn available(root: &Path) -> bool {
        let controllers = root
            .join("cgroup.controllers")
            .exists()
            .then(|| std::fs::read_to_string(root.join("cgroup.controllers")).ok())
            .flatten()
            .or_else(|| {
                // The root of HOSTRIX may not exist yet: its parent decides.
                root.parent()
                    .and_then(|p| std::fs::read_to_string(p.join("cgroup.controllers")).ok())
            })
            .unwrap_or_default();
        ["cpu", "memory", "pids"]
            .iter()
            .all(|c| controllers.split_whitespace().any(|have| have == *c))
    }

    /// Creates the cgroup of `build` under `root`, with `limits`.
    pub fn create(root: &Path, build: BuildId, limits: &Limits) -> HostrixResult<Self> {
        let builds = root.join("builds");
        std::fs::create_dir_all(&builds)?;
        // The controllers must be handed down to the children.
        for dir in [root, &builds] {
            let control = dir.join("cgroup.subtree_control");
            if control.exists() {
                write(&control, "+cpu +memory +pids")?;
            }
        }
        let path = builds.join(build.to_string());
        std::fs::create_dir_all(&path)?;
        let cgroup = Cgroup { path };
        let cpu = match limits.cpu_millis {
            Some(millis) => format!("{} {CPU_PERIOD}", u64::from(millis) * CPU_PERIOD / 1000),
            None => format!("max {CPU_PERIOD}"),
        };
        write(&cgroup.path.join("cpu.max"), &cpu)?;
        let memory = limits.memory_mib.map_or_else(
            || "max".to_owned(),
            |mib| (u64::from(mib) * 1024 * 1024).to_string(),
        );
        write(&cgroup.path.join("memory.max"), &memory)?;
        write(&cgroup.path.join("memory.swap.max"), "0")?;
        write(&cgroup.path.join("pids.max"), &limits.pids.to_string())?;
        Ok(cgroup)
    }

    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Moves the process `pid` (and so its future children) into it.
    pub fn attach(&self, pid: u32) -> HostrixResult<()> {
        write(&self.path.join("cgroup.procs"), &pid.to_string())
    }

    /// Kills every process in it.
    pub fn kill(&self) {
        let _ = std::fs::write(self.path.join("cgroup.kill"), "1");
    }

    /// The peak memory, in bytes, and the CPU time, in microseconds.
    pub fn usage(&self) -> (Option<u64>, Option<u64>) {
        let peak = std::fs::read_to_string(self.path.join("memory.peak"))
            .ok()
            .and_then(|t| t.trim().parse().ok());
        let cpu = std::fs::read_to_string(self.path.join("cpu.stat"))
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.strip_prefix("usage_usec "))
                    .and_then(|v| v.trim().parse().ok())
            });
        (peak, cpu)
    }

    /// Removes it, once its processes are gone.
    pub fn remove(&self) -> HostrixResult<()> {
        self.kill();
        // On cgroupfs the files go with the folder; elsewhere (tests) they
        // are ordinary files.
        for _ in 0..20 {
            match std::fs::remove_dir(&self.path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) if !self.path.join("cgroup.events").exists() => {
                    std::fs::remove_dir_all(&self.path)?;
                    return Ok(());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        Err(HostrixError::Unavailable(format!(
            "the cgroup {} still holds processes",
            self.path.display()
        )))
    }
}

/// The isolation of one build: its user, its cgroup, and the process
/// group of its command.
#[derive(Debug, Clone)]
pub struct Confinement {
    user: Option<BuildUser>,
    cgroup: Option<Cgroup>,
    jail: Option<Jail>,
    notes: Vec<String>,
    group: std::sync::Arc<std::sync::Mutex<Option<u32>>>,
}

impl Confinement {
    /// The cgroup of the build, when there is one.
    pub fn cgroup(&self) -> Option<&Cgroup> {
        self.cgroup.as_ref()
    }
}

impl Isolation for Confinement {
    fn wrap(&self, program: &str, args: Vec<String>, dir: &Path) -> (String, Vec<String>) {
        match &self.jail {
            Some(jail) => {
                let mut wrapped = jail.args(dir);
                wrapped.push("--".to_owned());
                wrapped.push(program.to_owned());
                wrapped.extend(args);
                (jail.program().display().to_string(), wrapped)
            }
            None => (program.to_owned(), args),
        }
    }

    fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }

    fn release(&self) {
        if let Some(cgroup) = &self.cgroup {
            let _ = cgroup.remove();
        }
    }

    fn configure(&self, command: &mut tokio::process::Command) -> HostrixResult<()> {
        #[cfg(unix)]
        if let Some(user) = self.user {
            command.uid(user.uid).gid(user.gid);
        }
        // The seccomp program, read by bubblewrap on its descriptor 3.
        #[cfg(target_os = "linux")]
        if let Some(filter) = self.jail.as_ref().and_then(Jail::filter) {
            use command_fds::{CommandFdExt as _, FdMapping};
            use std::io::{Seek as _, Write as _};
            let mut file = tempfile::tempfile()?;
            file.write_all(filter)?;
            file.rewind()?;
            command
                .fd_mappings(vec![FdMapping {
                    parent_fd: file.into(),
                    child_fd: 3,
                }])
                .map_err(|e| HostrixError::other(e.to_string()))?;
        }
        // Its own process group: a signal reaches the whole build.
        #[cfg(unix)]
        command.process_group(0);
        Ok(())
    }

    fn attach(&self, pid: u32) -> HostrixResult<()> {
        *self
            .group
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pid);
        match &self.cgroup {
            Some(cgroup) => cgroup.attach(pid),
            None => Ok(()),
        }
    }

    fn kill_all(&self) {
        if let Some(cgroup) = &self.cgroup {
            cgroup.kill();
        }
        // The process group too: what left the cgroup, or a server without
        // cgroups, does not survive the build either.
        let group = *self
            .group
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(unix)]
        if let Some(pid) = group {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{pid}")])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(not(unix))]
        let _ = group;
    }

    fn usage(&self) -> Option<String> {
        let (peak, cpu) = self.cgroup.as_ref()?.usage();
        let mut parts = Vec::new();
        if let Some(cpu) = cpu {
            parts.push(format!("{:.1} s of CPU", cpu as f64 / 1_000_000.0));
        }
        if let Some(peak) = peak {
            parts.push(format!("{} MiB of memory at most", peak / (1024 * 1024)));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// A prepared build: its folder and its confinement.
#[derive(Debug)]
pub struct Prepared {
    /// The disposable folder of the build.
    pub workspace: PathBuf,
    /// What confines its commands.
    pub confinement: Confinement,
    /// What is enforced and what is not, in words.
    pub notes: Vec<String>,
}

impl Prepared {
    /// Removes the folder and the cgroup.
    pub fn dispose(self) -> HostrixResult<()> {
        if let Some(cgroup) = &self.confinement.cgroup {
            cgroup.remove()?;
        }
        match std::fs::remove_dir_all(&self.workspace) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// Prepares the confinement of builds.
#[derive(Debug, Clone)]
pub struct Sandbox {
    workspaces: PathBuf,
    cgroups: Option<PathBuf>,
    user: Option<BuildUser>,
}

impl Sandbox {
    /// Builds get a folder under `workspaces`.
    pub fn new(workspaces: impl Into<PathBuf>) -> Self {
        Sandbox {
            workspaces: workspaces.into(),
            cgroups: None,
            user: None,
        }
    }

    /// The same sandbox, giving each build a cgroup under `root`.
    pub fn with_cgroups(mut self, root: impl Into<PathBuf>) -> Self {
        self.cgroups = Some(root.into());
        self
    }

    /// The same sandbox, running builds as `user`.
    pub fn as_user(mut self, user: BuildUser) -> Self {
        self.user = Some(user);
        self
    }

    /// Prepares the folder and the cgroup of `build`.
    pub fn prepare(&self, build: BuildId, limits: &Limits) -> HostrixResult<Prepared> {
        let mut notes = Vec::new();
        let workspace = self.workspaces.join(build.to_string());
        if workspace.exists() {
            std::fs::remove_dir_all(&workspace)?;
        }
        std::fs::create_dir_all(&workspace)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o700))?;
            if let Some(user) = self.user {
                std::os::unix::fs::chown(&workspace, Some(user.uid), Some(user.gid))?;
                notes.push(format!("runs as the user {} (not root)", user.uid));
            }
        }
        if self.user.is_none() {
            notes.push("runs as the user of HOSTRIX: set a build user on the server".to_owned());
        }
        let cgroup = match &self.cgroups {
            Some(root) if Cgroup::available(root) => match Cgroup::create(root, build, limits) {
                Ok(cgroup) => {
                    notes.push(format!(
                        "limits: {}, {}, {} processes, {} s",
                        limits
                            .cpu_millis
                            .map_or("all the CPUs".to_owned(), |m| format!(
                                "{:.2} CPU",
                                f64::from(m) / 1000.0
                            )),
                        limits
                            .memory_mib
                            .map_or("all the memory".to_owned(), |m| format!("{m} MiB")),
                        limits.pids,
                        limits.timeout.as_secs()
                    ));
                    Some(cgroup)
                }
                Err(error) => {
                    notes.push(format!("the limits do not apply: {error}"));
                    None
                }
            },
            Some(_) => {
                notes.push(
                    "cgroups v2 are not available: the limits of CPU and memory do not apply"
                        .to_owned(),
                );
                None
            }
            None => None,
        };
        Ok(Prepared {
            workspace,
            confinement: Confinement {
                user: self.user,
                cgroup,
                jail: None,
                notes: Vec::new(),
                group: std::sync::Arc::default(),
            },
            notes,
        })
    }
}

/// Confines each command of the builds as it starts: in a [`Jail`] when
/// there is one, in a cgroup with the limits when cgroups are available.
#[derive(Debug, Clone)]
pub struct Jailer {
    jail: Option<Jail>,
    cgroups: Option<PathBuf>,
    limits: Limits,
}

impl Jailer {
    /// Commands in `jail` (none: not jailed, and the log says so).
    pub fn new(jail: Option<Jail>) -> Self {
        Jailer {
            jail,
            cgroups: None,
            limits: Limits::default(),
        }
    }

    /// The same, each command in a cgroup under `root` with `limits`.
    pub fn with_cgroups(mut self, root: impl Into<PathBuf>, limits: Limits) -> Self {
        self.cgroups = Some(root.into());
        self.limits = limits;
        self
    }
}

impl Confiner for Jailer {
    fn confine(&self, build: BuildId, _dir: &Path) -> HostrixResult<std::sync::Arc<dyn Isolation>> {
        let mut notes = match &self.jail {
            Some(jail) => jail.notes(),
            None => vec!["sandbox: none (install bubblewrap: apt install bubblewrap)".to_owned()],
        };
        let cgroup = match &self.cgroups {
            Some(root) if Cgroup::available(root) => {
                match Cgroup::create(root, build, &self.limits) {
                    Ok(cgroup) => Some(cgroup),
                    Err(error) => {
                        notes.push(format!("the limits do not apply: {error}"));
                        None
                    }
                }
            }
            _ => None,
        };
        Ok(std::sync::Arc::new(Confinement {
            user: None,
            cgroup,
            jail: self.jail.clone(),
            notes,
            group: std::sync::Arc::default(),
        }))
    }
}

mod jail;

pub use jail::{DENIED, Jail, Network, seccomp_filter};

#[cfg(test)]
mod tests;
