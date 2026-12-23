#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::Duration;

use hostrix_core::error::ErrorKind;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use super::*;
use crate::Limits;
use crate::tests::{bubblewrap, fake_cgroups};

#[test]
fn the_arguments_of_the_jail_are_these() {
    let jail = PluginJail::new("/usr/bin/bwrap").unwrap();
    let before = "--unshare-user --unshare-pid --unshare-ipc --unshare-uts --unshare-net \
         --unshare-cgroup-try --die-with-parent --new-session --cap-drop ALL \
         --uid 65534 --gid 65534 --clearenv --setenv PATH /usr/bin \
         --setenv LANG C.UTF-8 --setenv TMPDIR /tmp --setenv HOME /tmp \
         --hostname hostrix-plugin --tmpfs /";
    let system = "--ro-bind /usr /usr --tmpfs /usr/local --remount-ro /usr/local \
         --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64";
    let after = "--dev /dev --perms 0700 --size 16777216 --tmpfs /tmp \
         --perms 0555 --ro-bind-data 4 /plugin/main.py \
         --perms 0555 --ro-bind-data 5 /plugin/lib/send.py \
         --remount-ro /dev --remount-ro / --chdir /plugin --seccomp 3 -- /plugin/main.py";
    let paths = ["main.py", "lib/send.py"];
    assert_eq!(
        jail.args(&paths, "main.py", true).join(" "),
        format!("{before} {system} {after}")
    );
    assert_eq!(
        jail.args(&paths, "main.py", false).join(" "),
        format!("{before} {after}"),
        "nothing of the system unless it is asked for"
    );
}

#[test]
fn the_calls_allowed_are_known_and_none_reaches_out() {
    let x86 = cfg!(target_arch = "x86_64");
    assert_eq!(PLUGIN_CALLS.len(), if x86 { 186 } else { 159 });
    let numbers: std::collections::BTreeSet<i64> = NUMBERS.iter().copied().collect();
    assert_eq!(numbers.len(), PLUGIN_CALLS.len(), "a number each");
    let number = |name| NUMBERS[PLUGIN_CALLS.iter().position(|c| *c == name).unwrap()];
    assert_eq!(number("read"), if x86 { 0 } else { 63 });
    assert_eq!(number("execve"), if x86 { 59 } else { 221 });
    assert_eq!(number("flistxattr"), if x86 { 196 } else { 13 });
    assert_eq!(PLUGIN_CALLS.contains(&"open"), x86);
    assert_eq!(crate::jail::NAMESPACES, 0x7E02_0000);
    for refused in [
        "socket",
        "connect",
        "bind",
        "listen",
        "accept",
        "accept4",
        "clone3",
        "unshare",
        "setns",
        "chroot",
        "io_uring_setup",
        "execveat",
        "seccomp",
        "setuid",
        "chown",
        "mknod",
    ] {
        assert!(!PLUGIN_CALLS.contains(&refused), "{refused}");
    }
    // What a build may not do, a plugin may not either.
    for refused in crate::DENIED {
        assert!(!PLUGIN_CALLS.contains(refused), "{refused}");
    }
}

#[test]
fn only_a_file_of_the_plugin_runs() {
    let root = fake_cgroups("cpu memory pids");
    let cgroup = Cgroup::create_in(root.path(), "plugins", "p-1", &Limits::default()).unwrap();
    let jail = PluginJail::new("/usr/bin/bwrap").unwrap();
    for (path, run) in [
        ("main", "other"),
        ("main", "../usr/bin/sh"),
        ("../usr/bin/sh", "../usr/bin/sh"),
        ("lib/../../x", "lib/../../x"),
        ("/main", "/main"),
        ("./main", "./main"),
        ("", ""),
    ] {
        let error = jail
            .command(&cgroup, &[(path, b"")], run, false)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{path} {run}");
    }
}

/// The jail for real, with the bubblewrap of the server and its Perl, that
/// makes any system call; none, and skipped, without them.
fn real_jail() -> Option<PluginJail> {
    let jail = PluginJail::new(bubblewrap()?).unwrap();
    if !Path::new("/usr/bin/perl").exists() {
        assert!(
            std::env::var_os("BWRAP_REQUIRED").is_none(),
            "no /usr/bin/perl here"
        );
        eprintln!("skipped: no /usr/bin/perl here");
        return None;
    }
    Some(jail)
}

/// `files` run in `jail`, the first one, with `input`: the code it ended
/// with, its output and its errors.
async fn run(
    jail: &PluginJail,
    files: &[(&str, &[u8])],
    system: bool,
    input: &str,
) -> (Option<i32>, String, String) {
    let root = fake_cgroups("cpu memory pids");
    let cgroup = Cgroup::create_in(root.path(), "plugins", "p-1", &Limits::default()).unwrap();
    let mut child = jail
        .command(&cgroup, files, files[0].0, system)
        .unwrap()
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    // Dropped after: the end of its input. It may have ended without
    // reading it.
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(input.as_bytes()).await;
    drop(stdin);
    let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    // The process HOSTRIX started went into the cgroup itself, and became
    // the sandbox: all that follows is born there.
    let entered = std::fs::read_to_string(cgroup.path().join("cgroup.procs")).unwrap();
    assert_eq!(entered.trim(), pid.to_string());
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// What the Perl `script` prints in the jail, line by line, once it ended
/// well.
async fn perl(jail: &PluginJail, script: &str) -> Vec<String> {
    let mut script = format!("#!/usr/bin/perl\nuse strict; $| = 1;\n{script}");
    // Perl only knows the calls by their numbers, those of this machine.
    for (name, number) in [
        ("SYS_socketpair", libc::SYS_socketpair),
        ("SYS_socket", libc::SYS_socket),
        ("SYS_clone3", libc::SYS_clone3),
        ("SYS_clone", libc::SYS_clone),
        ("SYS_unshare", libc::SYS_unshare),
        ("SYS_mount", libc::SYS_mount),
        ("SYS_ptrace", libc::SYS_ptrace),
        ("SYS_io_uring_setup", libc::SYS_io_uring_setup),
        ("SYS_bpf", libc::SYS_bpf),
        ("SYS_keyctl", libc::SYS_keyctl),
        ("SYS_prctl", libc::SYS_prctl),
        ("SYS_capget", libc::SYS_capget),
        ("SYS_getpid", libc::SYS_getpid),
        ("SYS_exit", libc::SYS_exit),
        ("SYS_fcntl", libc::SYS_fcntl),
    ] {
        script = script.replace(name, &number.to_string());
    }
    let files: [(&str, &[u8]); 1] = [("probe", script.as_bytes())];
    let (code, out, err) = run(jail, &files, true, "").await;
    assert_eq!((code, err.as_str()), (Some(0), ""), "{out}");
    out.lines().map(str::to_owned).collect()
}

/// What a missing system call answers.
const ENOSYS: i32 = 38;

#[tokio::test]
async fn no_socket_no_namespace_and_no_other_way_out() {
    let Some(jail) = real_jail() else {
        return;
    };
    // The result of each call, then its error.
    let seen = perl(
        &jail,
        r#"
sub try { my ($name, @call) = @_; $! = 0; my $r = syscall($call[0], @call[1..$#call]);
  if ($name =~ /^clone/ && $r == 0) { syscall(SYS_exit, 0); }
  print "$name ", ($r >= 0 ? "done" : $!+0), "\n"; waitpid($r, 0) if $name =~ /^clone/ && $r > 0; }
my $two = "\0" x 8;
try("socket unix", SYS_socket, 1, 1, 0);
try("socket inet", SYS_socket, 2, 1, 0);
try("socket inet udp", SYS_socket, 2, 2, 0);
try("socket inet6", SYS_socket, 10, 1, 0);
try("socket netlink", SYS_socket, 16, 3, 0);
try("socket packet", SYS_socket, 17, 3, 0);
try("socket alg", SYS_socket, 38, 5, 0);
try("socket vsock", SYS_socket, 40, 1, 0);
try("socketpair inet", SYS_socketpair, 2, 1, 0, $two);
try("socketpair netlink", SYS_socketpair, 16, 3, 0, $two);
try("clone newns", SYS_clone, 0x00020000 | 17, 0, 0, 0, 0);
try("clone newcgroup", SYS_clone, 0x02000000 | 17, 0, 0, 0, 0);
try("clone newuts", SYS_clone, 0x04000000 | 17, 0, 0, 0, 0);
try("clone newipc", SYS_clone, 0x08000000 | 17, 0, 0, 0, 0);
try("clone newuser", SYS_clone, 0x10000000 | 17, 0, 0, 0, 0);
try("clone newpid", SYS_clone, 0x20000000 | 17, 0, 0, 0, 0);
try("clone newnet", SYS_clone, 0x40000000 | 17, 0, 0, 0, 0);
try("clone newuser and newnet", SYS_clone, 0x50000000 | 17, 0, 0, 0, 0);
my $args = pack("Q11", 0x10000000, 0, 0, 0, 17, 0, 0, 0, 0, 0, 0);
try("clone3", SYS_clone3, $args, 88);
try("unshare", SYS_unshare, 0x10000000);
my ($none, $tmp, $type) = ("none", "/tmp", "tmpfs");
try("mount", SYS_mount, $none, $tmp, $type, 0, 0);
try("ptrace", SYS_ptrace, 0, 0, 0, 0);
try("io_uring_setup", SYS_io_uring_setup, 1, 0);
try("bpf", SYS_bpf, 0, 0, 0);
try("keyctl", SYS_keyctl, 0, 0, 0);
try("getpid by its x32 number", 0x40000000 | SYS_getpid);
"#,
    )
    .await;
    assert_eq!(seen.len(), 26, "{seen:#?}");
    for line in &seen {
        assert!(line.ends_with(&format!(" {ENOSYS}")), "{line}\n{seen:#?}");
    }

    // What programs are made of works: these are refusals of the filter,
    // not of a jail where nothing runs.
    let seen = perl(
        &jail,
        r#"
my $two = "\0" x 8;
print "socketpair ", syscall(SYS_socketpair, 1, 1, 0, $two), "\n";
my $r = syscall(SYS_clone, 17, 0, 0, 0, 0); syscall(SYS_exit, 7) if $r == 0;
waitpid($r, 0); print "clone ", $? >> 8, "\n";
print "child ", `echo hello`;
print "filter ", syscall(SYS_prctl, 21, 0, 0, 0, 0), "\n";
print "no new privileges ", syscall(SYS_prctl, 39, 0, 0, 0, 0), "\n";
my ($head, $sets) = (pack("LL", 0x20080522, 0), "\xff" x 24);
print "capget ", syscall(SYS_capget, $head, $sets), "\n";
print "capabilities ", join(",", unpack("L6", $sets)), "\n";
"#,
    )
    .await;
    assert_eq!(
        seen,
        [
            "socketpair 0",
            "clone 7",
            "child hello",
            "filter 2",
            "no new privileges 1",
            "capget 0",
            "capabilities 0,0,0,0,0,0",
        ]
    );
}

#[tokio::test]
async fn it_sees_its_files_and_nothing_of_the_server() {
    let Some(jail) = real_jail() else {
        return;
    };
    let seen = perl(
        &jail,
        &r#"
use POSIX ();
sub names { my ($dir) = @_; opendir(my $d, $dir) or return "none";
  return join(" ", sort grep { !/^\.\.?$/ } readdir($d)); }
print "root: ", names("/"), "\n";
print "plugin: ", names("/plugin"), "\n";
print "tmp: ", names("/tmp"), "\n";
print "local: ", names("/usr/local"), "\n";
print "$_: ", (-e $_ ? "there" : "absent"), "\n" for qw(/proc /etc /run /var /home /root /sys);
print "sockets: ", scalar(grep { -S $_ } map { glob("$_/*") } qw(/ /dev /tmp /usr)), "\n";
print "environment: ", join(" ", map { "$_=$ENV{$_}" } sort keys %ENV), "\n";
print "here: ", POSIX::getcwd(), "\n";
print "user: $< $> ", $( + 0, " ", $) + 0, "\n";
print "host: ", (POSIX::uname())[1], "\n";
print "sees the test: ", kill(0, TEST), "\n";
# Those open, but /dev/null above 2: what the test itself was started with.
sub null { open(my $f, "<&=", $_[0]) or return 0; -c $f && (stat($f))[6] == 0x103 }
my @open = grep { syscall(SYS_fcntl, $_, 1, 0) >= 0 && ($_ < 3 || !null($_)) } 0 .. 4095;
print "descriptors: @open\n";
"#
        .replace("TEST", &std::process::id().to_string()),
    )
    .await;
    assert_eq!(
        seen,
        [
            "root: bin dev lib lib64 plugin tmp usr",
            "plugin: probe",
            "tmp: ",
            "local: ",
            "/proc: absent",
            "/etc: absent",
            "/run: absent",
            "/var: absent",
            "/home: absent",
            "/root: absent",
            "/sys: absent",
            "sockets: 0",
            "environment: HOME=/tmp LANG=C.UTF-8 PATH=/usr/bin PWD=/plugin TMPDIR=/tmp",
            "here: /plugin",
            "user: 65534 65534 65534 65534",
            "host: hostrix-plugin",
            "sees the test: 0",
            "descriptors: 0 1 2",
        ]
    );
}

/// A file HOSTRIX was started with, left open by who started it, does not
/// reach a plugin: the test above again, in a process that has two.
#[test]
fn what_hostrix_was_started_with_does_not_reach_a_plugin() {
    use command_fds::{CommandFdExt as _, FdMapping};
    if real_jail().is_none() {
        return;
    }
    // One among the descriptors of the files of the plugin, one above.
    let left = [4, 40].map(|child_fd| FdMapping {
        parent_fd: tempfile::tempfile().unwrap().into(),
        child_fd,
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg("plugin::tests::it_sees_its_files_and_nothing_of_the_server")
        .fd_mappings(left.into())
        .unwrap()
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn it_writes_in_its_tmp_only_and_little() {
    let Some(jail) = real_jail() else {
        return;
    };
    let seen = perl(
        &jail,
        r#"
sub done { my ($what, $ok) = @_; print "$what: ", ($ok ? "done" : $!), "\n"; }
done("own file", open(my $a, ">>", "/plugin/probe"));
done("mode", chmod(0777, "/plugin/probe"));
done("removed", unlink("/plugin/probe"));
done($_, open(my $b, ">", "$_/new")) for qw(/plugin / /usr /usr/local /dev /dev/shm);
done("tmp", open(my $c, ">", "/tmp/new"));
my ($block, $wrote) = ("x" x 65536, 0);
while (my $n = syswrite($c, $block)) { $wrote += $n; last if $wrote > 32 << 20; }
print "tmp holds: $wrote\n";
"#,
    )
    .await;
    // Its own files: neither by their mode, nor by changing it.
    let mut wanted = vec!["own file: Permission denied".to_owned()];
    wanted.extend(
        [
            "mode",
            "removed",
            "/plugin",
            "/",
            "/usr",
            "/usr/local",
            "/dev",
            "/dev/shm",
        ]
        .map(|what| format!("{what}: Read-only file system")),
    );
    wanted.push("tmp: done".to_owned());
    wanted.push(format!("tmp holds: {TMP_BYTES}"));
    assert_eq!(seen, wanted);
}

#[tokio::test]
async fn a_shell_plugin_reads_and_answers_with_its_sixteen_files() {
    let Some(jail) = real_jail() else {
        return;
    };
    // Not text, and larger than a pipe holds: given whole.
    let large: Vec<u8> = (0..3_000_000_u32).map(|i| (i * 7 % 251) as u8).collect();
    let script = b"#!/bin/sh
read -r line
echo \"got $line\"
for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14; do cat lib/deep/$i; done
echo
cksum < large
echo said >&2
exit 3
";
    let names: Vec<String> = (1..=14).map(|i| format!("lib/deep/{i}")).collect();
    let mut files: Vec<(&str, &[u8])> = vec![("main.sh", script), ("large", &large)];
    files.extend(names.iter().map(|name| {
        let content = name.rsplit_once('/').unwrap().1.as_bytes();
        (name.as_str(), content)
    }));
    assert_eq!(files.len(), 16);
    let (code, out, err) = run(&jail, &files, true, "{\"op\":\"notify\"}\n").await;
    // The same sum, of the same bytes, outside.
    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("large");
    std::fs::write(&copy, &large).unwrap();
    let sum = std::process::Command::new("cksum")
        .stdin(std::fs::File::open(&copy).unwrap())
        .output()
        .unwrap();
    assert_eq!(
        out,
        format!(
            "got {{\"op\":\"notify\"}}\n1234567891011121314\n{}",
            String::from_utf8(sum.stdout).unwrap()
        )
    );
    assert_eq!((code, err.as_str()), (Some(3), "said\n"));
}

/// The smallest program there is, that needs no library: it ends with the
/// error `access("/usr")` gives, 0 when `/usr` is there.
fn asks_for_usr() -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    let code: &[u8] = &[
        0xb8, 21, 0, 0, 0, // mov eax, SYS_access
        0x48, 0x8d, 0x3d, 15, 0, 0, 0, // lea rdi, [rip + 15], the text at the end
        0x31, 0xf6, // xor esi, esi
        0x0f, 0x05, // syscall
        0xf7, 0xd8, // neg eax
        0x89, 0xc7, // mov edi, eax
        0xb8, 60, 0, 0, 0, // mov eax, SYS_exit
        0x0f, 0x05, // syscall
        b'/', b'u', b's', b'r', 0,
    ];
    #[cfg(target_arch = "aarch64")]
    let code: &[u8] = &[
        0x60, 0x0c, 0x80, 0x92, // mov x0, AT_FDCWD
        0xe1, 0x00, 0x00, 0x10, // adr x1, the text at the end
        0x02, 0x00, 0x80, 0xd2, // mov x2, 0
        0x08, 0x06, 0x80, 0xd2, // mov x8, SYS_faccessat
        0x01, 0x00, 0x00, 0xd4, // svc 0
        0xe0, 0x03, 0x00, 0xcb, // neg x0, x0
        0xa8, 0x0b, 0x80, 0xd2, // mov x8, SYS_exit
        0x01, 0x00, 0x00, 0xd4, // svc 0
        b'/', b'u', b's', b'r', 0,
    ];
    const MACHINE: u16 = if cfg!(target_arch = "aarch64") {
        183
    } else {
        62
    };
    const BASE: u64 = 0x40_0000;
    const HEADERS: u64 = 64 + 56;
    let size = HEADERS + code.len() as u64;
    let mut elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    elf.extend([2_u16, MACHINE].iter().flat_map(|n| n.to_le_bytes())); // a program
    elf.extend(1_u32.to_le_bytes());
    // Where it starts, its segments, no section.
    elf.extend([BASE + HEADERS, 64, 0].iter().flat_map(|n| n.to_le_bytes()));
    elf.extend(0_u32.to_le_bytes());
    elf.extend(
        [64_u16, 56, 1, 0, 0, 0]
            .iter()
            .flat_map(|n| n.to_le_bytes()),
    );
    // One segment, read and executed: the whole file.
    elf.extend([1_u32, 5].iter().flat_map(|n| n.to_le_bytes()));
    let segment = [0, BASE, BASE, size, size, 0x1000];
    elf.extend(segment.iter().flat_map(|n: &u64| n.to_le_bytes()));
    elf.extend(code);
    elf
}

#[tokio::test]
async fn the_system_is_there_only_for_a_plugin_that_asks() {
    let Some(jail) = real_jail() else {
        return;
    };
    let program = asks_for_usr();
    let files: [(&str, &[u8]); 1] = [("main", &program)];
    let (code, _, err) = run(&jail, &files, false, "").await;
    assert_eq!((code, err.as_str()), (Some(2), ""), "no such file");
    let (code, _, err) = run(&jail, &files, true, "").await;
    assert_eq!((code, err.as_str()), (Some(0), ""));
}

#[tokio::test]
async fn without_its_cgroup_a_plugin_does_not_run() {
    let Some(jail) = real_jail() else {
        return;
    };
    let root = fake_cgroups("cpu memory pids");
    let cgroup = Cgroup::create_in(root.path(), "plugins", "p-1", &Limits::default()).unwrap();
    let files: [(&str, &[u8]); 1] = [("main.sh", b"#!/bin/sh\necho it ran\n")];
    let mut command = jail.command(&cgroup, &files, "main.sh", true).unwrap();
    cgroup.remove().unwrap();
    let output = command.spawn().unwrap().wait_with_output().await.unwrap();
    assert_eq!(output.status.code(), Some(125));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
}

#[tokio::test]
async fn dropped_it_leaves_nothing_running() {
    let Some(jail) = real_jail() else {
        return;
    };
    let root = fake_cgroups("cpu memory pids");
    let cgroup = Cgroup::create_in(root.path(), "plugins", "p-1", &Limits::default()).unwrap();
    // A name no other process has: the mark of these ones.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!("wait-{nanos}");
    // Out of its group and of its session, as one that wants to stay.
    let script = b"#!/usr/bin/perl
use POSIX (); $| = 1;
if (!fork) { POSIX::setsid(); sleep 60; exit }
print \"started\\n\"; sleep 60;
";
    let mut child = jail
        .command(&cgroup, &[(&name, script)], &name, true)
        .unwrap()
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.as_deref(), Some("started"));
    let running = || {
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
            .filter(|line| line.windows(name.len()).any(|w| w == name.as_bytes()))
            .count()
    };
    assert!(running() >= 3, "the sandbox, the plugin and its child");
    drop(child);
    for _ in 0..200 {
        if running() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{} processes left running", running());
}
