//! The jail of a plugin: a program written by someone else, that reads
//! messages on its standard input, answers on its standard output, and needs
//! nothing else of the server. Stricter than the [`crate::Jail`] of builds,
//! that sees the whole system read-only:
//!
//! - its **file system** starts empty: its own files in `/plugin`, read-only,
//!   a `/tmp` of 16 MiB, a minimal `/dev`, and `/usr` read-only for a plugin
//!   that asks for the languages of the system. No `/proc`, `/etc` nor
//!   `/run`: no socket of the system to be found;
//! - its **files** come by descriptor, from the bytes HOSTRIX checked: never
//!   from a path someone could change in between;
//! - only the **system calls** listed exist ([`PLUGIN_CALLS`]). The others
//!   answer `ENOSYS`, as on a kernel without them: programs fall back to
//!   what they know, and a call added to the kernel later stays closed;
//! - **no network**, and no socket but a pair between its own processes;
//! - no jail without a filter or a cgroup: a plugin that cannot be confined
//!   does not run.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

use crate::{Cgroup, give_files, joining};

/// The most a plugin may write in its `/tmp`, in bytes.
const TMP_BYTES: u32 = 16 * 1024 * 1024;

/// Declares the calls once: their names, and their numbers in the same
/// order. Those after `pc:` only exist on x86_64: elsewhere, the C libraries
/// use the newer ones (`openat` for `open`).
macro_rules! calls {
    ($($number:ident),* ; pc: $($old:ident),* $(,)?) => {
        /// The system calls a plugin may make: files, memory, time, signals,
        /// threads and processes of its own.
        ///
        /// Two are allowed in part: `clone` without any namespace flag, and
        /// `socketpair` of the Unix family only. `clone3` is left out on
        /// purpose: its flags are in memory, where a filter cannot read them,
        /// and the C libraries fall back to `clone` when it is missing.
        pub const PLUGIN_CALLS: &[&str] = &[
            $(stringify!($number).split_at("SYS_".len()).1,)*
            $(#[cfg(target_arch = "x86_64")] stringify!($old).split_at("SYS_".len()).1,)*
        ];

        /// The numbers of [`PLUGIN_CALLS`], in the same order.
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        const NUMBERS: &[i64] = &[
            $(libc::$number,)*
            $(#[cfg(target_arch = "x86_64")] libc::$old,)*
        ];
    };
}

#[rustfmt::skip]
calls! {
    SYS_read, SYS_write, SYS_readv, SYS_writev, SYS_pread64, SYS_pwrite64, SYS_preadv,
    SYS_pwritev, SYS_preadv2, SYS_pwritev2, SYS_openat, SYS_openat2, SYS_close, SYS_close_range,
    SYS_lseek, SYS_fstat, SYS_newfstatat, SYS_statx, SYS_statfs, SYS_fstatfs, SYS_faccessat,
    SYS_faccessat2, SYS_readlinkat, SYS_getdents64, SYS_mkdirat, SYS_unlinkat, SYS_renameat,
    SYS_renameat2, SYS_linkat, SYS_symlinkat, SYS_truncate, SYS_ftruncate, SYS_fallocate,
    SYS_fchmod, SYS_fchmodat, SYS_umask, SYS_utimensat, SYS_fsync, SYS_fdatasync, SYS_flock,
    SYS_fadvise64, SYS_sendfile, SYS_copy_file_range, SYS_splice, SYS_tee, SYS_chdir,
    SYS_fchdir, SYS_getcwd, SYS_dup, SYS_dup3, SYS_fcntl, SYS_ioctl, SYS_pipe2, SYS_eventfd2,
    SYS_memfd_create, SYS_mmap, SYS_mprotect, SYS_munmap, SYS_mremap, SYS_madvise, SYS_brk,
    SYS_msync, SYS_mincore, SYS_mlock, SYS_munlock, SYS_membarrier, SYS_rseq, SYS_ppoll,
    SYS_pselect6, SYS_epoll_create1, SYS_epoll_ctl, SYS_epoll_pwait, SYS_epoll_pwait2,
    SYS_socketpair, SYS_sendto, SYS_recvfrom, SYS_sendmsg, SYS_recvmsg, SYS_shutdown,
    SYS_getsockopt, SYS_setsockopt, SYS_getsockname, SYS_getpeername, SYS_futex,
    SYS_set_robust_list, SYS_get_robust_list, SYS_set_tid_address, SYS_sched_yield,
    SYS_sched_getaffinity, SYS_sched_setaffinity, SYS_sched_getparam, SYS_sched_getscheduler,
    SYS_sched_get_priority_max, SYS_sched_get_priority_min, SYS_getpriority, SYS_setpriority,
    SYS_clone, SYS_execve, SYS_exit, SYS_exit_group, SYS_wait4, SYS_waitid, SYS_kill, SYS_tkill,
    SYS_tgkill, SYS_pidfd_open, SYS_pidfd_send_signal, SYS_rt_sigaction, SYS_rt_sigprocmask,
    SYS_rt_sigreturn, SYS_rt_sigpending, SYS_rt_sigtimedwait, SYS_rt_sigsuspend,
    SYS_sigaltstack, SYS_signalfd4, SYS_restart_syscall, SYS_setitimer, SYS_getitimer,
    SYS_timer_create, SYS_timer_settime, SYS_timer_gettime, SYS_timer_delete,
    SYS_timerfd_create, SYS_timerfd_settime, SYS_timerfd_gettime, SYS_nanosleep,
    SYS_clock_nanosleep, SYS_clock_gettime, SYS_clock_getres, SYS_gettimeofday, SYS_times,
    SYS_getpid, SYS_getppid, SYS_gettid, SYS_getpgid, SYS_setpgid, SYS_getsid, SYS_setsid,
    SYS_getuid, SYS_geteuid, SYS_getgid, SYS_getegid, SYS_getresuid, SYS_getresgid,
    SYS_getgroups, SYS_getrlimit, SYS_prlimit64, SYS_getrusage, SYS_sysinfo, SYS_uname,
    SYS_getrandom, SYS_prctl, SYS_capget, SYS_getxattr, SYS_lgetxattr, SYS_fgetxattr,
    SYS_listxattr, SYS_llistxattr, SYS_flistxattr;
    pc:
    SYS_open, SYS_creat, SYS_stat, SYS_lstat, SYS_access, SYS_readlink, SYS_getdents, SYS_mkdir,
    SYS_rmdir, SYS_unlink, SYS_rename, SYS_link, SYS_symlink, SYS_chmod, SYS_dup2, SYS_pipe,
    SYS_poll, SYS_select, SYS_epoll_create, SYS_epoll_wait, SYS_fork, SYS_vfork, SYS_pause,
    SYS_alarm, SYS_time, SYS_getpgrp, SYS_arch_prctl,
}

/// The flags of `clone` that make a namespace.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
const NAMESPACES: libc::c_int = libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET;

/// The seccomp filter of plugins, as bubblewrap reads it. HOSTRIX is built
/// for Linux on x86_64 and ARM64; elsewhere there is none, and no plugin runs.
pub fn plugin_filter() -> HostrixResult<Option<Vec<u8>>> {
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
        let first = |length, operator, value| {
            SeccompCondition::new(0, length, operator, value)
                .and_then(|condition| SeccompRule::new(vec![condition]))
                .map_err(failed)
        };
        let mut rules = std::collections::BTreeMap::new();
        for number in NUMBERS {
            let conditions = match *number {
                libc::SYS_clone => vec![first(
                    SeccompCmpArgLen::Qword,
                    SeccompCmpOp::MaskedEq(NAMESPACES as u64),
                    0,
                )?],
                libc::SYS_socketpair => vec![first(
                    SeccompCmpArgLen::Dword,
                    SeccompCmpOp::Eq,
                    libc::AF_UNIX as u64,
                )?],
                // No condition: allowed whatever the arguments.
                _ => Vec::new(),
            };
            rules.insert(*number, conditions);
        }
        let filter = SeccompFilter::new(
            rules,
            SeccompAction::Errno(libc::ENOSYS as u32),
            SeccompAction::Allow,
            crate::jail::TARGET,
        )
        .map_err(failed)?;
        crate::jail::encode(filter).map(Some)
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    Ok(None)
}

/// The jail of plugins: bubblewrap and the filter it applies.
#[derive(Debug, Clone)]
pub struct PluginJail {
    bwrap: PathBuf,
    filter: Arc<Vec<u8>>,
}

impl PluginJail {
    /// A jail through the bubblewrap at `bwrap`. `Unavailable` where there
    /// is no filter: a plugin never runs without it.
    pub fn new(bwrap: impl Into<PathBuf>) -> HostrixResult<Self> {
        let filter = plugin_filter()?.ok_or_else(|| {
            HostrixError::Unavailable("plugins run on Linux only (x86_64 and ARM64)".to_owned())
        })?;
        Ok(PluginJail {
            bwrap: bwrap.into(),
            filter: Arc::new(filter),
        })
    }

    /// The arguments of bubblewrap for the program `run`, one of `paths`:
    /// the files of the plugin, that it reads on the descriptors 4, 5… in
    /// this order (the filter is on 3). `system`: with `/usr`.
    pub fn args(&self, paths: &[&str], run: &str, system: bool) -> Vec<String> {
        let mut args: Vec<String> = [
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-net",
            "--unshare-cgroup-try",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--uid",
            "65534",
            "--gid",
            "65534",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "HOME",
            "/tmp",
            "--hostname",
            "hostrix-plugin",
            "--tmpfs",
            "/",
        ]
        .map(str::to_owned)
        .to_vec();
        if system {
            args.extend(
                [
                    "--ro-bind",
                    "/usr",
                    "/usr",
                    // What the operator installed is not part of the system.
                    "--tmpfs",
                    "/usr/local",
                    "--remount-ro",
                    "/usr/local",
                    "--symlink",
                    "usr/bin",
                    "/bin",
                    "--symlink",
                    "usr/lib",
                    "/lib",
                    "--symlink",
                    "usr/lib64",
                    "/lib64",
                ]
                .map(str::to_owned),
            );
        }
        args.extend(["--dev", "/dev", "--perms", "0700", "--size"].map(str::to_owned));
        args.extend([TMP_BYTES.to_string(), "--tmpfs".into(), "/tmp".into()]);
        for (descriptor, path) in (4..).zip(paths) {
            args.extend([
                "--perms".to_owned(),
                "0555".to_owned(),
                "--ro-bind-data".to_owned(),
                descriptor.to_string(),
                format!("/plugin/{path}"),
            ]);
        }
        // Last: until then, bubblewrap makes its files there.
        args.extend(
            [
                "--remount-ro",
                "/dev",
                "--remount-ro",
                "/",
                "--chdir",
                "/plugin",
                "--seccomp",
                "3",
                "--",
            ]
            .map(str::to_owned),
        );
        args.push(format!("/plugin/{run}"));
        args
    }

    /// The command that runs `run`, one of `files` (path, content), in the
    /// jail and in `cgroup`, that it enters before anything else: without
    /// its cgroup it does not run, and ends with 125. Its three standard
    /// streams are pipes. Dropped, it is killed, and bubblewrap takes what
    /// it started with it.
    pub fn command(
        &self,
        cgroup: &Cgroup,
        files: &[(&str, &[u8])],
        run: &str,
        system: bool,
    ) -> HostrixResult<tokio::process::Command> {
        let paths: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
        // Whoever calls: no path leaves `/plugin`, and what runs is one of
        // the files that were checked, not a program of the system.
        for path in &paths {
            if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
                return Err(HostrixError::invalid(format!(
                    "\"{path}\" is not the path of a file of a plugin"
                )));
            }
        }
        if !paths.contains(&run) {
            return Err(HostrixError::invalid(format!(
                "\"{run}\" is not one of the files of the plugin"
            )));
        }
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args(joining(
                "hostrix-plugin",
                cgroup,
                self.bwrap.display().to_string(),
                self.args(&paths, run, system),
            ))
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let given: Vec<&[u8]> = std::iter::once(self.filter.as_slice())
            .chain(files.iter().map(|(_, content)| *content))
            .collect();
        give_files(&mut command, &given)?;
        Ok(command)
    }
}

// Elsewhere there is no jail to try.
#[cfg(all(
    test,
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod tests;
