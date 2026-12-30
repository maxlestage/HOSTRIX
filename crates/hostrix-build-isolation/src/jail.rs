//! The jail of a build command: bubblewrap (`bwrap`, the sandbox of
//! Flatpak), started by HOSTRIX without any privilege, gives the command
//!
//! - **namespaces** of its own: user (and no further one: `--disable-userns`),
//!   processes (it sees only its own; they all end with it), IPC, host name,
//!   cgroup, and network when it is cut;
//! - a **file system read-only**, but its own directory, the shared download
//!   caches and an empty `/tmp`; what is HOSTRIX's own (its data, its
//!   configuration: keys, database, secrets) hidden under empty folders;
//! - **no capability** at all, and a **seccomp** filter refusing the system
//!   calls a build never needs and an attacker would ([`DENIED`]: mounting,
//!   tracing other processes, loading kernel modules or BPF programs, entering
//!   or making namespaces…), with `EPERM`;
//! - the **network** cut ([`Network::None`]), or left as the server's
//!   ([`Network::Open`], to download dependencies).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

/// What a build may reach on the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    /// Nothing: a network of its own, with its loopback only.
    None,
    /// The network of the server (the dependencies are downloaded).
    Open,
}

/// The system calls refused to builds: none is needed to build software;
/// each lets a process reach beyond its sandbox, or the kernel itself.
pub const DENIED: &[&str] = &[
    // Mounts and namespaces.
    "mount",
    "umount2",
    "pivot_root",
    "move_mount",
    "open_tree",
    "fsopen",
    "fsconfig",
    "fsmount",
    "fspick",
    "mount_setattr",
    "unshare",
    "setns",
    // Other processes.
    "ptrace",
    "process_vm_readv",
    "process_vm_writev",
    "kcmp",
    // The kernel.
    "init_module",
    "finit_module",
    "delete_module",
    "kexec_load",
    "kexec_file_load",
    "bpf",
    "perf_event_open",
    "userfaultfd",
    "reboot",
    "swapon",
    "swapoff",
    "syslog",
    "acct",
    "quotactl",
    "iopl",
    "ioperm",
    "lookup_dcookie",
    "vhangup",
    "fanotify_init",
    // Keys of the kernel, files by handle.
    "keyctl",
    "add_key",
    "request_key",
    "open_by_handle_at",
    "name_to_handle_at",
    // The clock of the server.
    "settimeofday",
    "clock_settime",
    "clock_adjtime",
    "adjtimex",
];

/// What the filters are compiled for.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) const TARGET: seccompiler::TargetArch = seccompiler::TargetArch::x86_64;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(crate) const TARGET: seccompiler::TargetArch = seccompiler::TargetArch::aarch64;

/// The number of the system call `name` on this machine, if it has it.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn number(name: &str) -> Option<i64> {
    let n = match name {
        "mount" => libc::SYS_mount,
        "umount2" => libc::SYS_umount2,
        "pivot_root" => libc::SYS_pivot_root,
        "move_mount" => libc::SYS_move_mount,
        "open_tree" => libc::SYS_open_tree,
        "fsopen" => libc::SYS_fsopen,
        "fsconfig" => libc::SYS_fsconfig,
        "fsmount" => libc::SYS_fsmount,
        "fspick" => libc::SYS_fspick,
        "mount_setattr" => libc::SYS_mount_setattr,
        "unshare" => libc::SYS_unshare,
        "setns" => libc::SYS_setns,
        "ptrace" => libc::SYS_ptrace,
        "process_vm_readv" => libc::SYS_process_vm_readv,
        "process_vm_writev" => libc::SYS_process_vm_writev,
        "kcmp" => libc::SYS_kcmp,
        "init_module" => libc::SYS_init_module,
        "finit_module" => libc::SYS_finit_module,
        "delete_module" => libc::SYS_delete_module,
        "kexec_load" => libc::SYS_kexec_load,
        "kexec_file_load" => libc::SYS_kexec_file_load,
        "bpf" => libc::SYS_bpf,
        "perf_event_open" => libc::SYS_perf_event_open,
        "userfaultfd" => libc::SYS_userfaultfd,
        "reboot" => libc::SYS_reboot,
        "swapon" => libc::SYS_swapon,
        "swapoff" => libc::SYS_swapoff,
        "syslog" => libc::SYS_syslog,
        "acct" => libc::SYS_acct,
        "quotactl" => libc::SYS_quotactl,
        // The ports of a PC: no such call elsewhere.
        #[cfg(target_arch = "x86_64")]
        "iopl" => libc::SYS_iopl,
        #[cfg(target_arch = "x86_64")]
        "ioperm" => libc::SYS_ioperm,
        "lookup_dcookie" => libc::SYS_lookup_dcookie,
        "vhangup" => libc::SYS_vhangup,
        "fanotify_init" => libc::SYS_fanotify_init,
        "keyctl" => libc::SYS_keyctl,
        "add_key" => libc::SYS_add_key,
        "request_key" => libc::SYS_request_key,
        "open_by_handle_at" => libc::SYS_open_by_handle_at,
        "name_to_handle_at" => libc::SYS_name_to_handle_at,
        "settimeofday" => libc::SYS_settimeofday,
        "clock_settime" => libc::SYS_clock_settime,
        "clock_adjtime" => libc::SYS_clock_adjtime,
        "adjtimex" => libc::SYS_adjtimex,
        _ => return None,
    };
    Some(n)
}

/// `filter` as bubblewrap reads it (`--seccomp`): the BPF program, its
/// instructions one after the other in the order of the machine.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) fn encode(filter: seccompiler::SeccompFilter) -> HostrixResult<Vec<u8>> {
    let program: seccompiler::BpfProgram =
        filter.try_into().map_err(|e: seccompiler::BackendError| {
            HostrixError::other(format!("the seccomp filter: {e}"))
        })?;
    let mut bytes = Vec::with_capacity(program.len() * 8);
    for instruction in program {
        bytes.extend_from_slice(&instruction.code.to_ne_bytes());
        bytes.push(instruction.jt);
        bytes.push(instruction.jf);
        bytes.extend_from_slice(&instruction.k.to_ne_bytes());
    }
    Ok(bytes)
}

/// The flags of `clone` that make a namespace.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) const NAMESPACES: libc::c_int = libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET;

/// The seccomp filter of builds, as bubblewrap reads it. HOSTRIX is built for
/// Linux on x86_64 and ARM64; elsewhere there is none.
///
/// `closes_userns`: bubblewrap itself keeps the build from making a user
/// namespace of its own (`--disable-userns`). Otherwise the filter does:
/// `clone` with the flag of a namespace is refused, and `clone3`, whose
/// flags no filter can read, is said not to exist (the C libraries then use
/// `clone`).
pub fn seccomp_filter(closes_userns: bool) -> HostrixResult<Option<Vec<u8>>> {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        use seccompiler::{
            SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
            SeccompRule,
        };
        let failed =
            |e: seccompiler::BackendError| HostrixError::other(format!("the seccomp filter: {e}"));
        let mut rules: std::collections::BTreeMap<i64, Vec<SeccompRule>> = DENIED
            .iter()
            .filter_map(|name| number(name))
            .map(|n| (n, Vec::new()))
            .collect();
        let mut refusal = libc::EPERM;
        if !closes_userns {
            // One rule for each flag: any of them is enough to refuse.
            let mut flags = Vec::new();
            for bit in (0..32).map(|n| 1_u64 << n) {
                if NAMESPACES as u64 & bit != 0 {
                    let set = SeccompCmpOp::MaskedEq(bit);
                    let set = SeccompCondition::new(0, SeccompCmpArgLen::Qword, set, bit);
                    flags.push(
                        set.and_then(|set| SeccompRule::new(vec![set]))
                            .map_err(failed)?,
                    );
                }
            }
            rules.insert(libc::SYS_clone, flags);
            rules.insert(libc::SYS_clone3, Vec::new());
            // The only error after which `clone` is tried instead of `clone3`.
            refusal = libc::ENOSYS;
        }
        let filter = SeccompFilter::new(
            rules,
            SeccompAction::Allow,
            SeccompAction::Errno(refusal as u32),
            TARGET,
        )
        .map_err(failed)?;
        encode(filter).map(Some)
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    Ok(None)
}

/// What `/etc/resolv.conf` is a link to, on the systems that make one.
const RESOLVERS: [&str; 4] = [
    "/run/systemd/resolve/stub-resolv.conf",
    "/run/systemd/resolve/resolv.conf",
    "/run/NetworkManager/resolv.conf",
    "/run/resolvconf/resolv.conf",
];

/// The jail of builds: bubblewrap, the network allowed, what is hidden, what
/// may still be read inside it, and what may be written.
#[derive(Debug, Clone)]
pub struct Jail {
    bwrap: PathBuf,
    network: Network,
    hidden: Vec<PathBuf>,
    readable: Vec<PathBuf>,
    writable: Vec<PathBuf>,
    closes_userns: bool,
    filter: Option<Arc<Vec<u8>>>,
}

/// Whether this bubblewrap has `--disable-userns` (0.8, 2023): those of
/// Ubuntu 22.04 and of Red Hat 8 and 9 do not. One that does not run is
/// taken as recent: it starts nothing anyway.
fn closes_userns(bwrap: &Path) -> bool {
    std::process::Command::new(bwrap)
        .arg("--help")
        .output()
        .map_or(true, |said| {
            [said.stdout, said.stderr]
                .iter()
                .any(|text| String::from_utf8_lossy(text).contains("--disable-userns"))
        })
}

impl Jail {
    /// A jail through the bubblewrap at `bwrap`.
    pub fn new(bwrap: impl Into<PathBuf>, network: Network) -> HostrixResult<Self> {
        let bwrap = bwrap.into();
        let closes_userns = closes_userns(&bwrap);
        Self::of(bwrap, network, closes_userns)
    }

    /// The same, `closes_userns` saying whether this bubblewrap has
    /// `--disable-userns`.
    pub(crate) fn of(bwrap: PathBuf, network: Network, closes_userns: bool) -> HostrixResult<Self> {
        Ok(Jail {
            bwrap,
            network,
            hidden: Vec::new(),
            readable: Vec::new(),
            writable: Vec::new(),
            closes_userns,
            filter: seccomp_filter(closes_userns)?.map(Arc::new),
        })
    }

    /// Bubblewrap where the system has it (`/usr/bin/bwrap`, or in `PATH`).
    pub fn find() -> Option<PathBuf> {
        let candidates = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default();
        std::iter::once(PathBuf::from("/usr/bin"))
            .chain(candidates)
            .map(|dir| dir.join("bwrap"))
            .find(|file| file.is_file())
    }

    /// The same jail, `dir` hidden under an empty folder (the data of
    /// HOSTRIX, its configuration).
    pub fn hiding(mut self, dir: impl Into<PathBuf>) -> Self {
        self.hidden.push(dir.into());
        self
    }

    /// The same jail, `dir` readable, not writable, though it lies in a
    /// hidden one (the runtimes HOSTRIX installs).
    pub fn reading(mut self, dir: impl Into<PathBuf>) -> Self {
        self.readable.push(dir.into());
        self
    }

    /// The same jail, `dir` writable too (the shared download caches).
    pub fn writing(mut self, dir: impl Into<PathBuf>) -> Self {
        self.writable.push(dir.into());
        self
    }

    /// The network it allows.
    pub fn network(&self) -> Network {
        self.network
    }

    /// Whether system calls are filtered.
    pub fn filters(&self) -> bool {
        self.filter.is_some()
    }

    /// The seccomp program, for `--seccomp 3`.
    pub fn filter(&self) -> Option<&[u8]> {
        self.filter.as_deref().map(Vec::as_slice)
    }

    /// What bubblewrap is.
    pub fn program(&self) -> &Path {
        &self.bwrap
    }

    /// The arguments of bubblewrap for a command in `dir`, before `--`.
    pub fn args(&self, dir: &Path) -> Vec<String> {
        let mut args: Vec<String> = [
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-cgroup-try",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--hostname",
            "hostrix-build",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        args.extend(system(Path::new("/")));
        let more = [
            "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/var/tmp",
            // The sockets of the system, that of Docker and of the agent
            // first: a network cut does not close them, and who may write
            // to Docker is root.
            "--tmpfs", "/run",
        ];
        args.extend(more.map(str::to_owned));
        if self.closes_userns {
            args.push("--disable-userns".to_owned());
        }
        match self.network {
            Network::None => args.push("--unshare-net".to_owned()),
            // Where `/etc/resolv.conf` leads: the files only, not the
            // sockets beside them.
            Network::Open => {
                for file in RESOLVERS {
                    args.extend(["--ro-bind-try", file, file].map(str::to_owned));
                }
            }
        }
        let path = |p: &Path| p.display().to_string();
        // Hidden first: what is bound afterwards may lie inside.
        for dir in &self.hidden {
            args.extend(["--tmpfs".to_owned(), path(dir)]);
        }
        for dir in &self.readable {
            // `--ro-bind-try`: nothing installed yet is no failure.
            args.extend(["--ro-bind-try".to_owned(), path(dir), path(dir)]);
        }
        for dir in self.writable.iter().map(PathBuf::as_path).chain([dir]) {
            args.extend(["--bind".to_owned(), path(dir), path(dir)]);
        }
        // Nothing more is to be bound.
        args.extend(["--remount-ro", "/"].map(str::to_owned));
        args.extend(["--chdir".to_owned(), path(dir)]);
        if self.filter.is_some() {
            args.extend(["--seccomp".to_owned(), "3".to_owned()]);
        }
        args
    }

    /// What it enforces, in words.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = vec![
            "sandbox: namespaces of its own, read-only system, no socket of it, no capability"
                .to_owned(),
        ];
        if self.filter.is_some() {
            notes.push(format!("{} system calls refused (seccomp)", DENIED.len()));
        }
        notes.push(match self.network {
            Network::None => "network: cut".to_owned(),
            Network::Open => {
                "network: open, to download dependencies (builds.network = \"none\" cuts it)"
                    .to_owned()
            }
        });
        notes
    }
}

/// What binds the system, read-only: each entry of its root, in a root that is
/// the build's own. That of the system would belong to nobody known here, and
/// what is careful of who owns the folders above its files (Nx, for its
/// sockets) would refuse every folder.
fn system(root: &Path) -> Vec<String> {
    /// Made for the build alone.
    const OWN: [&str; 4] = ["dev", "proc", "run", "tmp"];
    let Ok(entries) = std::fs::read_dir(root) else {
        return ["--ro-bind", "/", "/"].map(str::to_owned).to_vec();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| !OWN.iter().any(|own| entry.file_name() == *own))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    let mut args = Vec::new();
    for path in found {
        let there = path.display().to_string();
        // `/bin` leads to `usr/bin`: still a link, inside.
        match std::fs::read_link(&path) {
            Ok(to) => args.extend(["--symlink".to_owned(), to.display().to_string(), there]),
            Err(_) => args.extend(["--ro-bind-try".to_owned(), there.clone(), there]),
        }
    }
    args
}
