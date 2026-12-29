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
//! The program of a plugin gets a stricter jail ([`PluginJail`]): nothing
//! of the server but `/usr` when it asks for it, no socket at all, and only
//! the system calls listed.
//!
//! The cgroup tree is read from a configurable root
//! (`/sys/fs/cgroup/hostrix` on the server): without cgroups v2, or
//! without the rights to use them, the build still runs and its report
//! says that the limits did not apply.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hostrix_build::{Confiner, Isolation};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::BuildId;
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
        Self::create_in(root, "builds", &build.to_string(), limits)
    }

    /// Creates the cgroup `name` in the folder `group` of `root`, with
    /// `limits`. Both are one name each, never a path.
    pub fn create_in(root: &Path, group: &str, name: &str, limits: &Limits) -> HostrixResult<Self> {
        for part in [group, name] {
            if part.is_empty() || part == "." || part == ".." || part.contains('/') {
                return Err(HostrixError::invalid(format!(
                    "\"{part}\" is not the name of a cgroup"
                )));
            }
        }
        let group = root.join(group);
        std::fs::create_dir_all(&group)?;
        // The controllers must be handed down to the children.
        for dir in [root, &group] {
            let control = dir.join("cgroup.subtree_control");
            if control.exists() {
                write(&control, "+cpu +memory +pids")?;
            }
        }
        let path = group.join(name);
        std::fs::create_dir_all(&path)?;
        let cgroup = Cgroup { path };
        if let Err(error) = cgroup.limit(limits) {
            // Without its limits it is of no use: not left behind, unless
            // it was there already and holds processes.
            let _ = std::fs::remove_dir(cgroup.path());
            return Err(error);
        }
        Ok(cgroup)
    }

    /// Writes `limits` to it.
    fn limit(&self, limits: &Limits) -> HostrixResult<()> {
        let cpu = match limits.cpu_millis {
            Some(millis) => format!("{} {CPU_PERIOD}", u64::from(millis) * CPU_PERIOD / 1000),
            None => format!("max {CPU_PERIOD}"),
        };
        write(&self.path.join("cpu.max"), &cpu)?;
        let memory = limits.memory_mib.map_or_else(
            || "max".to_owned(),
            |mib| (u64::from(mib) * 1024 * 1024).to_string(),
        );
        write(&self.path.join("memory.max"), &memory)?;
        write(&self.path.join("memory.swap.max"), "0")?;
        write(&self.path.join("pids.max"), &limits.pids.to_string())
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

    /// Whether the kernel killed one of its processes for want of memory.
    pub fn out_of_memory(&self) -> bool {
        std::fs::read_to_string(self.path.join("memory.events"))
            .ok()
            .and_then(|events| {
                events.lines().find_map(|line| {
                    line.strip_prefix("oom_kill ")
                        .and_then(|n| n.trim().parse::<u64>().ok())
                })
            })
            .is_some_and(|kills| kills > 0)
    }

    /// Removes it, once its processes are gone.
    pub fn remove(&self) -> HostrixResult<()> {
        self.kill();
        // On cgroupfs the files go with the folder; elsewhere (tests) they
        // are ordinary files.
        for _ in 0..20 {
            // Those made inside (by the engine of the containers) first.
            remove_inside(&self.path);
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

/// Removes the cgroups inside the one at `path`, those that hold nothing.
fn remove_inside(path: &Path) {
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_inside(&entry.path());
            let _ = std::fs::remove_dir(entry.path());
        }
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
    disk: Option<DiskLimit>,
    watchdog: std::sync::Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    exceeded: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The most a build may write in its folders.
#[derive(Debug, Clone)]
struct DiskLimit {
    dirs: Vec<PathBuf>,
    bytes: u64,
}

/// What `dir` takes on the disk, in bytes (its blocks: a sparse file counts
/// for what it really holds), without following links.
pub fn disk_usage(dir: &Path) -> u64 {
    let mut total = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(path) = pending.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        #[cfg(unix)]
        {
            total += std::os::unix::fs::MetadataExt::blocks(&meta) * 512;
        }
        #[cfg(not(unix))]
        {
            total += meta.len();
        }
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(&path)
        {
            pending.extend(entries.filter_map(Result::ok).map(|e| e.path()));
        }
    }
    total
}

/// The script a confined command starts with: it writes its own process
/// into the cgroup given first, then becomes the command given after.
const JOIN: &str = r#"echo $$ > "$1" || exit 125; shift; exec "$@""#;

/// The arguments of `/bin/sh` that run `program` with `args` in `cgroup`;
/// `name` is what the shell calls itself in its errors.
///
/// The command enters its cgroup itself, before it runs anything: moved
/// there from outside, after it started, what it began in between would
/// escape the limits. If it cannot enter, it does not run (125).
fn joining(name: &str, cgroup: &Cgroup, program: String, args: Vec<String>) -> Vec<String> {
    let mut joined = vec![
        "-c".to_owned(),
        JOIN.to_owned(),
        name.to_owned(),
        cgroup.path().join("cgroup.procs").display().to_string(),
        program,
    ];
    joined.extend(args);
    joined
}

/// The descriptors above 2 of this process that a command it starts would
/// inherit: what it was itself started with, as Rust closes its own.
#[cfg(target_os = "linux")]
fn inheritable() -> std::io::Result<Vec<i32>> {
    /// `O_CLOEXEC`, in the flags `/proc` shows.
    const CLOSED: u32 = 0o2_000_000;
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let name = entry?.file_name();
        let Some(descriptor) = name.to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        let info = match std::fs::read_to_string(format!("/proc/self/fdinfo/{descriptor}")) {
            Ok(info) => info,
            // Closed in between.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let closed = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .and_then(|flags| u32::from_str_radix(flags.trim(), 8).ok())
            .is_some_and(|flags| flags & CLOSED != 0);
        if descriptor > 2 && !closed {
            found.push(descriptor);
        }
    }
    Ok(found)
}

/// Gives `files` to `command` on its descriptors 3, 4, 5… in this order:
/// copies without a name, that nobody else can open and change. What HOSTRIX itself
/// inherited above them becomes `/dev/null` there: it is not for a confined
/// command. To call once per command: a second call would take the same
/// descriptors.
pub fn give_files(command: &mut tokio::process::Command, files: &[&[u8]]) -> HostrixResult<()> {
    #[cfg(target_os = "linux")]
    {
        use command_fds::{CommandFdExt as _, FdMapping};
        use std::io::{Seek as _, Write as _};
        let mut mappings = Vec::with_capacity(files.len());
        for (child_fd, content) in (3..).zip(files) {
            let mut file = tempfile::tempfile()?;
            file.write_all(content)?;
            file.rewind()?;
            mappings.push(FdMapping {
                parent_fd: file.into(),
                child_fd,
            });
        }
        let given = mappings.len();
        for child_fd in inheritable()? {
            if !mappings[..given].iter().any(|m| m.child_fd == child_fd) {
                mappings.push(FdMapping {
                    parent_fd: std::fs::File::open("/dev/null")?.into(),
                    child_fd,
                });
            }
        }
        command
            .fd_mappings(mappings)
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (command, files);
        Err(HostrixError::Unavailable(
            "files are given to a sandbox on Linux only".to_owned(),
        ))
    }
}

/// The arguments of bubblewrap that give `env` to the command, for its
/// `--args`. Bubblewrap itself is started with its `PATH` only: nothing is to
/// be cleared (`--clearenv` is not known before 0.5, that older systems have).
fn given_inside(env: &BTreeMap<String, String>) -> Vec<u8> {
    let mut args = Vec::new();
    for (name, value) in env {
        // Neither can hold a zero: a process could not receive it.
        for word in ["--setenv", name, value] {
            args.extend(word.bytes().filter(|byte| *byte != 0));
            args.push(0);
        }
    }
    args
}

/// How often the folder of a build is measured.
const DISK_EVERY: Duration = Duration::from_millis(500);

impl Confinement {
    /// The cgroup of the build, when there is one.
    pub fn cgroup(&self) -> Option<&Cgroup> {
        self.cgroup.as_ref()
    }
}

impl Isolation for Confinement {
    fn wrap(&self, program: &str, args: Vec<String>, dir: &Path) -> (String, Vec<String>) {
        let (program, args) = match &self.jail {
            Some(jail) => {
                let mut wrapped = jail.args(dir);
                // The variables of the command, which follow the filter.
                let descriptor = 3 + usize::from(jail.filters());
                wrapped.extend(["--args".to_owned(), descriptor.to_string()]);
                wrapped.push("--".to_owned());
                wrapped.push(program.to_owned());
                wrapped.extend(args);
                (jail.program().display().to_string(), wrapped)
            }
            None => (program.to_owned(), args),
        };
        match &self.cgroup {
            Some(cgroup) => (
                "/bin/sh".to_owned(),
                joining("hostrix-build", cgroup, program, args),
            ),
            None => (program, args),
        }
    }

    fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }

    fn release(&self) {
        if let Some(watchdog) = self
            .watchdog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            watchdog.abort();
        }
        if let Some(cgroup) = &self.cgroup {
            let _ = cgroup.remove();
        }
    }

    fn failure(&self) -> Option<String> {
        if self.exceeded.load(std::sync::atomic::Ordering::SeqCst)
            && let Some(disk) = &self.disk
        {
            return Some(format!(
                "the build wrote more than {} MiB in its folder (builds.disk_mib)",
                disk.bytes / (1024 * 1024)
            ));
        }
        if self.cgroup.as_ref().is_some_and(Cgroup::out_of_memory) {
            let limit = self
                .cgroup
                .as_ref()
                .and_then(|c| std::fs::read_to_string(c.path().join("memory.max")).ok())
                .and_then(|m| m.trim().parse::<u64>().ok())
                .map_or_else(String::new, |bytes| {
                    format!(" ({} MiB)", bytes / (1024 * 1024))
                });
            return Some(format!(
                "the build ran out of memory{limit} (builds.memory_mib)"
            ));
        }
        None
    }

    fn configure(
        &self,
        command: &mut tokio::process::Command,
        env: &BTreeMap<String, String>,
    ) -> HostrixResult<()> {
        #[cfg(unix)]
        if let Some(user) = self.user {
            command.uid(user.uid).gid(user.gid);
        }
        // Read by bubblewrap: the seccomp program on its descriptor 3, then the
        // variables of the command. Neither bubblewrap nor the shell that
        // joins the cgroup, both outside of the sandbox, has them itself, and
        // they are in no list of processes.
        if let Some(jail) = &self.jail {
            let variables = given_inside(env);
            let mut files: Vec<&[u8]> = jail.filter().into_iter().collect();
            files.push(&variables);
            give_files(command, &files)?;
            command.env("PATH", hostrix_build::command::DEFAULT_PATH);
        } else {
            command.envs(env);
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
        // The folder measured while the command runs; past the limit, it
        // is stopped.
        if let Some(disk) = self.disk.clone()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let me = self.clone();
            let watchdog = runtime.spawn(async move {
                loop {
                    tokio::time::sleep(DISK_EVERY).await;
                    let dirs = disk.dirs.clone();
                    let used = tokio::task::spawn_blocking(move || {
                        dirs.iter().map(|dir| disk_usage(dir)).sum()
                    })
                    .await
                    .unwrap_or(0);
                    if used > disk.bytes {
                        me.exceeded.store(true, std::sync::atomic::Ordering::SeqCst);
                        me.kill_all();
                        return;
                    }
                }
            });
            *self
                .watchdog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(watchdog);
        }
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
                disk: None,
                watchdog: std::sync::Arc::default(),
                exceeded: std::sync::Arc::default(),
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
    disk_mib: Option<u64>,
}

impl Jailer {
    /// Commands in `jail` (none: not jailed, and the log says so).
    pub fn new(jail: Option<Jail>) -> Self {
        Jailer {
            jail,
            cgroups: None,
            limits: Limits::default(),
            disk_mib: None,
        }
    }

    /// The same, a build stopped once its folder holds more than `mib`.
    pub fn with_disk_limit(mut self, mib: u64) -> Self {
        self.disk_mib = Some(mib);
        self
    }

    /// The same, each command in a cgroup under `root` with `limits`.
    pub fn with_cgroups(mut self, root: impl Into<PathBuf>, limits: Limits) -> Self {
        self.cgroups = Some(root.into());
        self.limits = limits;
        self
    }
}

impl Confiner for Jailer {
    fn within(&self, memory_mib: u32) -> Option<std::sync::Arc<dyn Confiner>> {
        let most = self.limits.memory_mib.unwrap_or(u32::MAX);
        (memory_mib < most).then(|| {
            let mut less = self.clone();
            less.limits.memory_mib = Some(memory_mib);
            std::sync::Arc::new(less) as std::sync::Arc<dyn Confiner>
        })
    }

    fn confine(
        &self,
        build: BuildId,
        dir: &Path,
        writable: &[PathBuf],
    ) -> HostrixResult<std::sync::Arc<dyn Isolation>> {
        let mut notes = match &self.jail {
            Some(jail) => jail.notes(),
            None => vec!["sandbox: none (install the package bubblewrap)".to_owned()],
        };
        let cgroup = match &self.cgroups {
            Some(root) if Cgroup::available(root) => {
                match Cgroup::create(root, build, &self.limits) {
                    Ok(cgroup) => {
                        notes.push(format!(
                            "limits: {}, {}, {} processes",
                            self.limits
                                .cpu_millis
                                .map_or("all the CPUs".to_owned(), |m| {
                                    format!("{:.2} CPU", f64::from(m) / 1000.0)
                                }),
                            self.limits
                                .memory_mib
                                .map_or("all the memory".to_owned(), |m| format!(
                                    "{m} MiB of memory"
                                )),
                            self.limits.pids
                        ));
                        Some(cgroup)
                    }
                    Err(error) => {
                        notes.push(format!("the limits do not apply: {error}"));
                        None
                    }
                }
            }
            Some(_) => {
                notes.push("limits: none (cgroups v2 not available)".to_owned());
                None
            }
            None => {
                notes
                    .push("limits: none (Delegate=yes missing in the unit of hostrixd)".to_owned());
                None
            }
        };
        let disk = self.disk_mib.map(|mib| {
            notes.push(format!("at most {mib} MiB written in its folder"));
            DiskLimit {
                dirs: std::iter::once(dir)
                    .chain(writable.iter().map(PathBuf::as_path))
                    .map(Path::to_path_buf)
                    .collect(),
                bytes: mib * 1024 * 1024,
            }
        });
        Ok(std::sync::Arc::new(Confinement {
            user: None,
            cgroup,
            jail: self
                .jail
                .clone()
                .map(|jail| writable.iter().fold(jail, |jail, dir| jail.writing(dir))),
            notes,
            group: std::sync::Arc::default(),
            disk,
            watchdog: std::sync::Arc::default(),
            exceeded: std::sync::Arc::default(),
        }))
    }
}

mod delegation;
mod jail;
mod plugin;

pub use delegation::{CGROUP_MOUNT, Delegated, own_cgroup};
pub use jail::{DENIED, Jail, Network, seccomp_filter};
pub use plugin::{PLUGIN_CALLS, PluginJail, plugin_filter};

#[cfg(test)]
mod tests;
