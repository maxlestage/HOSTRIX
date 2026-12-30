use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hostrix_build::{BuildLog, BuildStatus, Cancel, CommandStep, Pipeline, StepContext};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_core::clock::ManualClock;
use hostrix_core::error::ErrorKind;
use hostrix_core::id::BuildId;

use super::*;

/// A cgroup v2 tree in a temporary folder: the files the kernel would
/// show, written by hand.
pub(crate) fn fake_cgroups(controllers: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("cgroup.controllers"), controllers).unwrap();
    std::fs::write(dir.path().join("cgroup.subtree_control"), "").unwrap();
    dir
}

#[test]
fn the_limits_are_written_to_the_cgroup() {
    let root = fake_cgroups("cpuset cpu io memory hugetlb pids rdma misc\n");
    assert!(Cgroup::available(root.path()));
    let build = BuildId::new();
    let limits = Limits {
        cpu_millis: Some(1500),
        memory_mib: Some(512),
        pids: 256,
        timeout: Duration::from_secs(60),
    };
    let cgroup = Cgroup::create(root.path(), build, &limits).unwrap();
    let read = |name: &str| std::fs::read_to_string(cgroup.path().join(name)).unwrap();
    assert_eq!(
        cgroup.path(),
        root.path().join("builds").join(build.to_string())
    );
    assert_eq!(read("cpu.max"), "150000 100000", "1.5 CPU");
    assert_eq!(read("memory.max"), "536870912");
    assert_eq!(read("memory.swap.max"), "0", "no swap");
    assert_eq!(read("pids.max"), "256");
    assert_eq!(
        std::fs::read_to_string(root.path().join("cgroup.subtree_control")).unwrap(),
        "+cpu +memory +pids"
    );

    cgroup.attach(4242).unwrap();
    assert_eq!(read("cgroup.procs"), "4242");
    cgroup.kill();
    assert_eq!(read("cgroup.kill"), "1");

    std::fs::write(cgroup.path().join("memory.peak"), "268435456\n").unwrap();
    std::fs::write(
        cgroup.path().join("cpu.stat"),
        "usage_usec 1500000\nuser_usec 1000000\n",
    )
    .unwrap();
    assert_eq!(cgroup.usage(), (Some(268_435_456), Some(1_500_000)));
    cgroup.remove().unwrap();
    assert!(!cgroup.path().exists());

    let unlimited = Cgroup::create(
        root.path(),
        BuildId::new(),
        &Limits {
            cpu_millis: None,
            memory_mib: None,
            ..limits
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(unlimited.path().join("cpu.max")).unwrap(),
        "max 100000"
    );
    assert_eq!(
        std::fs::read_to_string(unlimited.path().join("memory.max")).unwrap(),
        "max"
    );
}

#[test]
fn a_cgroup_has_the_group_and_the_name_it_is_given() {
    let root = fake_cgroups("cpu memory pids");
    let limits = Limits {
        cpu_millis: Some(500),
        memory_mib: Some(128),
        pids: 128,
        timeout: Duration::from_secs(20),
    };
    let cgroup = Cgroup::create_in(root.path(), "plugins", "pushover-1", &limits).unwrap();
    assert_eq!(cgroup.path(), root.path().join("plugins/pushover-1"));
    let read = |name: &str| std::fs::read_to_string(cgroup.path().join(name)).unwrap();
    assert_eq!(read("cpu.max"), "50000 100000");
    assert_eq!(read("memory.max"), "134217728");
    assert_eq!(read("memory.swap.max"), "0");
    assert_eq!(read("pids.max"), "128");
    assert!(!root.path().join("builds").exists());

    // The kernel says what it killed, not only that the limit was met.
    assert!(!cgroup.out_of_memory(), "nothing said");
    let events = cgroup.path().join("memory.events");
    std::fs::write(&events, "max 3\noom 1\noom_kill 0\n").unwrap();
    assert!(!cgroup.out_of_memory(), "nothing killed");
    std::fs::write(&events, "max 3\noom 1\noom_kill 2\n").unwrap();
    assert!(cgroup.out_of_memory());

    // A name, never a path out of the group.
    for (group, name) in [
        ("plugins", "../builds"),
        ("plugins", ".."),
        ("plugins", "."),
        ("plugins", ""),
        ("..", "pushover-1"),
        ("/tmp", "pushover-1"),
    ] {
        let error = Cgroup::create_in(root.path(), group, name, &limits).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{group} {name}");
    }
}

#[test]
fn without_the_controllers_there_are_no_limits() {
    let root = fake_cgroups("cpuset io\n");
    assert!(!Cgroup::available(root.path()));
    let workspaces = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(workspaces.path()).with_cgroups(root.path());
    let prepared = sandbox.prepare(BuildId::new(), &Limits::default()).unwrap();
    assert!(
        prepared
            .notes
            .iter()
            .any(|n| n.contains("cgroups v2 are not available"))
    );
    assert!(
        prepared
            .notes
            .iter()
            .any(|n| n.contains("set a build user"))
    );
    assert!(!Cgroup::available(Path::new("/nonexistent/cgroup")));
}

#[test]
fn each_build_gets_a_private_disposable_folder() {
    let root = fake_cgroups("cpu memory pids");
    let workspaces = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(workspaces.path()).with_cgroups(root.path());
    let build = BuildId::new();
    let prepared = sandbox.prepare(build, &Limits::default()).unwrap();
    assert_eq!(
        prepared.workspace,
        workspaces.path().join(build.to_string())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&prepared.workspace)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    assert!(
        prepared
            .notes
            .iter()
            .any(|n| n.starts_with("limits: all the CPUs, 4096 MiB, 4096 processes, 1800 s")),
        "{:?}",
        prepared.notes
    );
    std::fs::write(prepared.workspace.join("leftover"), "x").unwrap();
    let cgroup = root.path().join("builds").join(build.to_string());
    assert!(cgroup.is_dir());
    prepared.dispose().unwrap();
    assert!(!workspaces.path().join(build.to_string()).exists());
    assert!(!cgroup.exists());
}

#[derive(Debug, Default)]
struct Lines(Mutex<Vec<String>>);

impl EventSink for Lines {
    fn publish(&self, event: Event) {
        if let EventKind::BuildLog { line, .. } = event.kind {
            self.0.lock().unwrap().push(line);
        }
    }
}

async fn run(
    prepared: &Prepared,
    command: &str,
    timeout: Duration,
    events: Arc<Lines>,
) -> hostrix_build::BuildReport {
    let clock = ManualClock::default();
    let build = BuildId::new();
    let log = BuildLog::new(build, None, None, events.clone(), Arc::new(clock.clone())).unwrap();
    let step = CommandStep::new("build", command, timeout)
        .isolated(Arc::new(prepared.confinement.clone()));
    let pipeline = Pipeline::new().then(step);
    let ctx = StepContext {
        build,
        dir: prepared.workspace.clone(),
        env: BTreeMap::new(),
        writable: Vec::new(),
        values: BTreeMap::new(),
        log,
        cancel: Cancel::default(),
    };
    pipeline.run(ctx, None, events.as_ref(), &clock).await
}

#[tokio::test]
async fn commands_are_attached_to_the_cgroup_and_report_what_they_used() {
    let root = fake_cgroups("cpu memory pids");
    let workspaces = tempfile::tempdir().unwrap();
    let prepared = Sandbox::new(workspaces.path())
        .with_cgroups(root.path())
        .prepare(BuildId::new(), &Limits::default())
        .unwrap();
    let cgroup = prepared.confinement.cgroup().unwrap().clone();
    std::fs::write(cgroup.path().join("memory.peak"), "134217728").unwrap();
    std::fs::write(cgroup.path().join("cpu.stat"), "usage_usec 2500000\n").unwrap();

    let events = Arc::new(Lines::default());
    let report = run(
        &prepared,
        "echo $$ > pid && echo inside",
        Duration::from_secs(30),
        events.clone(),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    let pid = std::fs::read_to_string(prepared.workspace.join("pid")).unwrap();
    assert_eq!(
        std::fs::read_to_string(cgroup.path().join("cgroup.procs"))
            .unwrap()
            .trim(),
        pid.trim(),
        "the shell itself went into the cgroup"
    );
    let lines = events.0.lock().unwrap().clone();
    assert!(
        lines.contains(&"   used 2.5 s of CPU, 128 MiB of memory at most".to_owned()),
        "{lines:?}"
    );
    prepared.dispose().unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_timeout_kills_the_whole_cgroup() {
    let root = fake_cgroups("cpu memory pids");
    let workspaces = tempfile::tempdir().unwrap();
    let prepared = Sandbox::new(workspaces.path())
        .with_cgroups(root.path())
        .prepare(BuildId::new(), &Limits::default())
        .unwrap();
    let report = run(
        &prepared,
        "sleep 30 & echo $! > background; sleep 30",
        Duration::from_millis(300),
        Arc::new(Lines::default()),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Failed);
    // Even the process left in the background is gone (a zombie, waiting
    // to be reaped by init, counts as gone).
    let background = std::fs::read_to_string(prepared.workspace.join("background")).unwrap();
    let alive = || {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", background.trim()));
        match stat {
            Ok(stat) => stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| !rest.starts_with('Z') && !rest.starts_with('X')),
            Err(_) => false,
        }
    };
    for _ in 0..100 {
        if !alive() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!alive(), "the background process was killed with its group");
    let cgroup = prepared.confinement.cgroup().unwrap().clone();
    assert_eq!(
        std::fs::read_to_string(cgroup.path().join("cgroup.kill")).unwrap(),
        "1"
    );
    prepared.dispose().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn commands_run_as_the_build_user() {
    use std::os::unix::fs::MetadataExt as _;
    // Without root, the only user a process may become is its own: the
    // owner of a file it creates.
    let probe = tempfile::NamedTempFile::new().unwrap();
    let meta = std::fs::metadata(probe.path()).unwrap();
    let user = BuildUser {
        uid: meta.uid(),
        gid: meta.gid(),
    };
    let workspaces = tempfile::tempdir().unwrap();
    let prepared = Sandbox::new(workspaces.path())
        .as_user(user)
        .prepare(BuildId::new(), &Limits::default())
        .unwrap();
    assert!(prepared.notes.iter().any(|n| n.contains("not root")));
    let report = run(
        &prepared,
        "id -u > uid",
        Duration::from_secs(30),
        Arc::new(Lines::default()),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    let uid = std::fs::read_to_string(prepared.workspace.join("uid")).unwrap();
    assert_eq!(uid.trim(), user.uid.to_string());
    assert_eq!(
        std::fs::metadata(&prepared.workspace).unwrap().uid(),
        user.uid
    );
    prepared.dispose().unwrap();
}

#[test]
fn the_seccomp_filter_refuses_each_call_listed() {
    let Some(filter) = seccomp_filter(true).unwrap() else {
        return;
    };
    // BPF instructions of 8 bytes: at least a check per call refused.
    assert_eq!(DENIED.len(), 44, "docs/*/operations.md say 44");
    assert_eq!(filter.len() % 8, 0);
    assert!(filter.len() / 8 > DENIED.len(), "{}", filter.len());
}

#[test]
fn the_jail_binds_hides_and_cuts() {
    let jail = Jail::of("/usr/bin/bwrap".into(), Network::None, true)
        .unwrap()
        .hiding("/var/lib/hostrix")
        .hiding("/etc/hostrix")
        .reading("/var/lib/hostrix/runtimes")
        .writing("/var/lib/hostrix/builds/dependencies/tools");
    let dir = Path::new("/var/lib/hostrix/builds/b1/project");
    let args = jail.args(dir).join(" ");
    for wanted in [
        "--unshare-user --unshare-pid",
        "--disable-userns",
        "--cap-drop ALL",
        "--ro-bind-try /etc /etc",
        "--ro-bind-try /usr /usr",
        "--remount-ro /",
        "--tmpfs /run --disable-userns --unshare-net",
        "--tmpfs /var/lib/hostrix --tmpfs /etc/hostrix --ro-bind-try /var/lib/hostrix/runtimes /var/lib/hostrix/runtimes --bind /var/lib/hostrix/builds/dependencies/tools /var/lib/hostrix/builds/dependencies/tools --bind /var/lib/hostrix/builds/b1/project /var/lib/hostrix/builds/b1/project --remount-ro / --chdir /var/lib/hostrix/builds/b1/project",
    ] {
        assert!(args.contains(wanted), "{wanted}: {args}");
    }
    // An older bubblewrap is not given what it does not know.
    let older = Jail::of("/usr/bin/bwrap".into(), Network::None, false).unwrap();
    assert!(!older.args(dir).contains(&"--disable-userns".to_owned()));
    let open = Jail::of("/usr/bin/bwrap".into(), Network::Open, true).unwrap();
    assert!(!open.args(dir).contains(&"--unshare-net".to_owned()));
    let open_args = open.args(dir).join(" ");
    let resolver = "/run/systemd/resolve/stub-resolv.conf";
    assert!(
        open_args.contains(&format!(
            "--tmpfs /run --disable-userns --ro-bind-try {resolver} {resolver}"
        )),
        "{open_args}"
    );
    assert!(!args.contains(resolver), "{args}");
    assert!(open.notes().iter().any(|n| n.starts_with("network: open")));
}

/// A command of a build run through [`Jailer`], in `dir`: its report and
/// what it logged.
async fn jailed(
    jailer: Jailer,
    dir: &Path,
    command: &str,
    cancel: Cancel,
) -> (hostrix_build::BuildReport, Vec<String>) {
    let events = Arc::new(Lines::default());
    let clock = ManualClock::default();
    let build = BuildId::new();
    let log = BuildLog::new(build, None, None, events.clone(), Arc::new(clock.clone())).unwrap();
    let step = CommandStep::new("build", command, Duration::from_secs(60))
        .confined(Some(Arc::new(jailer)));
    let ctx = StepContext {
        build,
        dir: dir.to_path_buf(),
        env: BTreeMap::from([("GREETING".to_owned(), "hello".to_owned())]),
        writable: Vec::new(),
        values: BTreeMap::new(),
        log,
        cancel,
    };
    let report = Pipeline::new()
        .then(step)
        .run(ctx, None, events.as_ref(), &clock)
        .await;
    let lines = events.0.lock().unwrap().clone();
    (report, lines)
}

/// Bubblewrap here, able to make namespaces without privilege; none
/// otherwise (skipped, unless `BWRAP_REQUIRED` is set: the CI).
pub(crate) fn bubblewrap() -> Option<PathBuf> {
    let found = Jail::find().filter(|bwrap| {
        std::process::Command::new(bwrap)
            .args(["--unshare-user", "--ro-bind", "/", "/", "true"])
            .status()
            .is_ok_and(|status| status.success())
    });
    if found.is_none() {
        assert!(
            std::env::var_os("BWRAP_REQUIRED").is_none(),
            "bubblewrap cannot make a sandbox here"
        );
        eprintln!("skipped: bubblewrap cannot make a sandbox here");
    }
    found
}

#[tokio::test]
async fn a_jailed_build_writes_only_its_folder_and_sees_nothing_of_hostrix() {
    let Some(bwrap) = bubblewrap() else {
        return;
    };
    // As this bubblewrap does it, then as with one too old to close the user
    // namespaces itself (Ubuntu 22.04, Red Hat 9): the same walls.
    let jail = Jail::new(&bwrap, Network::None).unwrap();
    walls_of(jail).await;
    walls_of(Jail::of(bwrap, Network::None, false).unwrap()).await;
}

async fn walls_of(jail: Jail) {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let project = data.join("builds/b1/project");
    let cache = data.join("builds/dependencies/tools");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(data.join("secrets")).unwrap();
    std::fs::write(data.join("secrets/master.key"), "the keys of everything").unwrap();
    let runtimes = data.join("runtimes");
    std::fs::create_dir_all(&runtimes).unwrap();
    std::fs::write(runtimes.join("rythme"), "installed").unwrap();
    let jail = jail.hiding(&data).reading(&runtimes).writing(&cache);
    let secret = data.join("secrets/master.key").display().to_string();
    let script = format!(
        "set -e
echo built > out.txt
echo cached > {cache}/npm.txt
echo $GREETING
if cat {secret} 2>/dev/null; then echo SECRET-$((40+2)); fi
if touch /etc/hostrix-was-here 2>/dev/null; then echo SYSTEM-$((40+2)); fi
if touch /hostrix-was-here 2>/dev/null; then echo ROOT-$((40+2)); fi
if [ \"$(stat -c %u /)\" = \"$(id -u)\" ]; then echo root=own; fi
echo runtime=$(cat {runtimes}/rythme)
if touch {runtimes}/changed 2>/dev/null; then echo RUNTIME-$((40+2)); fi
echo tmp > /tmp/x && cat /tmp/x
echo sockets=$(find /run/ -type s 2>/dev/null | wc -l)
if [ -e /var/run/docker.sock ]; then echo DOCKER-$((40+2)); fi
echo interfaces=$(grep -c : /proc/net/dev)
echo processes=$(ls /proc | grep -c '^[0-9]')
grep -E '^(Seccomp|NoNewPrivs|CapEff):' /proc/self/status | tr -s '\\t ' ' '
if unshare -r true 2>/dev/null; then echo NAMESPACE-$((40+2)); fi
# Bubblewrap makes its namespaces by `clone`, `unshare` by the call of its name.
if bwrap --unshare-user --ro-bind / / true 2>/dev/null; then echo NESTED-$((40+2)); fi
echo threads=$(seq 200000 | sort -n --parallel=4 | tail -1)
if mount -t tmpfs none /tmp 2>/dev/null; then echo MOUNTED-$((40+2)); fi
echo uid=$(id -u)",
        cache = cache.display(),
        runtimes = runtimes.display()
    );
    let (report, lines) = jailed(
        Jailer::new(Some(jail)),
        &project,
        &script,
        Cancel::default(),
    )
    .await;
    let text = lines.join("\n");
    assert_eq!(report.status, BuildStatus::Succeeded, "{text}");
    assert_eq!(
        std::fs::read_to_string(project.join("out.txt")).unwrap(),
        "built\n"
    );
    assert_eq!(
        std::fs::read_to_string(cache.join("npm.txt")).unwrap(),
        "cached\n"
    );
    for wanted in [
        "sandbox: namespaces of its own",
        "network: cut",
        "hello",
        "tmp",
        "sockets=0",
        "interfaces=1",
        "Seccomp: 2",
        "NoNewPrivs: 1",
        "CapEff: 0000000000000000",
        "runtime=installed",
        "root=own",
        "threads=200000",
    ] {
        assert!(text.contains(wanted), "{wanted}:\n{text}");
    }
    for unwanted in [
        "SECRET-42",
        "SYSTEM-42",
        "ROOT-42",
        "NAMESPACE-42",
        "NESTED-42",
        "MOUNTED-42",
        "RUNTIME-42",
        "DOCKER-42",
    ] {
        assert!(!text.contains(unwanted), "{unwanted}:\n{text}");
    }
    let processes: usize = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("processes="))
        .and_then(|n| n.parse().ok())
        .unwrap();
    assert!(
        processes < 10,
        "it sees the processes of the server: {processes}"
    );
    // Nothing escaped to the real folders.
    assert!(!Path::new("/etc/hostrix-was-here").exists());
}

/// Bubblewrap itself is started outside of the walls: what a build says it
/// wants in its environment must reach what is inside only.
#[tokio::test]
async fn the_variables_of_a_build_never_reach_what_makes_its_walls() {
    let Some(bwrap) = bubblewrap() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    // Says the environment it was started with, then starts the true one.
    let seen = dir.path().join("seen");
    let spy = dir.path().join("bwrap");
    let script = format!(
        "#!/bin/sh\nenv > {}\nprintf '%s\\n' \"$@\" >> {0}\nexec {} \"$@\"\n",
        seen.display(),
        bwrap.display()
    );
    std::fs::write(&spy, script).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&spy, mode).unwrap();

    let jail = Jail::of(spy, Network::None, true).unwrap();
    let jailer = Jailer::new(Some(jail));
    let events = Arc::new(Lines::default());
    let clock = ManualClock::default();
    let build = BuildId::new();
    let log = BuildLog::new(build, None, None, events.clone(), Arc::new(clock.clone())).unwrap();
    let ctx = StepContext {
        build,
        dir: project,
        env: BTreeMap::from([
            ("LD_PRELOAD".to_owned(), "/nowhere/evil.so".to_owned()),
            ("GREETING".to_owned(), "hello $HOME\nsecond".to_owned()),
        ]),
        writable: Vec::new(),
        values: BTreeMap::new(),
        log,
        cancel: Cancel::default(),
    };
    let step = CommandStep::new(
        "build",
        "echo \"preload=$LD_PRELOAD\"; echo \"$GREETING\"",
        Duration::from_secs(60),
    )
    .confined(Some(Arc::new(jailer)));
    let report = Pipeline::new()
        .then(step)
        .run(ctx, None, events.as_ref(), &clock)
        .await;
    let inside = events.0.lock().unwrap().join("\n");
    assert_eq!(report.status, BuildStatus::Succeeded, "{inside}");
    assert!(inside.contains("preload=/nowhere/evil.so"), "{inside}");
    assert!(inside.contains("hello $HOME\nsecond"), "{inside}");
    let outside = std::fs::read_to_string(seen).unwrap();
    assert!(!outside.contains("evil.so"), "{outside}");
    assert!(!outside.contains("GREETING="), "{outside}");
}

#[tokio::test]
async fn a_cancelled_jailed_build_leaves_nothing_running() {
    let Some(bwrap) = bubblewrap() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // A duration no other process sleeps: the mark of these ones.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let marker = format!("sleep 9{nanos}");
    let cancel = Cancel::default();
    let cancelling = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        cancelling.cancel();
    });
    let jail = Jail::new(bwrap, Network::None).unwrap();
    let command = format!("{marker} & {marker}");
    let (report, _) = jailed(Jailer::new(Some(jail)), dir.path(), &command, cancel).await;
    assert_eq!(report.status, BuildStatus::Cancelled);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let left = std::process::Command::new("pgrep")
        .args(["-f", &marker])
        .output()
        .unwrap();
    assert!(
        left.stdout.is_empty(),
        "left running: {}",
        String::from_utf8_lossy(&left.stdout)
    );
}

#[tokio::test]
async fn without_bubblewrap_the_log_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (report, lines) = jailed(Jailer::new(None), dir.path(), "true", Cancel::default()).await;
    assert_eq!(report.status, BuildStatus::Succeeded);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("sandbox: none (install the package bubblewrap")),
        "{lines:?}"
    );
}

#[test]
fn the_own_cgroup_is_read_from_proc() {
    let mount = Path::new("/sys/fs/cgroup");
    assert_eq!(
        own_cgroup("0::/system.slice/hostrixd.service\n", mount),
        Some(mount.join("system.slice/hostrixd.service"))
    );
    assert_eq!(own_cgroup("0::/\n", mount), None, "the root is nobody's");
    assert_eq!(
        own_cgroup("12:pids:/user.slice\n1:name=systemd:/\n", mount),
        None,
        "cgroups v1"
    );
}

#[test]
fn a_delegated_cgroup_is_taken_over() {
    let own = fake_cgroups("cpuset cpu io memory pids\n");
    std::fs::write(own.path().join("cgroup.procs"), "100\n200\n").unwrap();
    let delegated = Delegated::take(own.path(), &[42]).unwrap();
    assert_eq!(delegated.root(), own.path());
    // The processes moved into the child (the last written, in this fake).
    let moved = std::fs::read_to_string(own.path().join("hostrixd/cgroup.procs")).unwrap();
    assert_eq!(moved, "200");
    assert_eq!(
        std::fs::read_to_string(own.path().join("cgroup.subtree_control")).unwrap(),
        "+cpu +memory +pids"
    );

    // Not delegated: said so.
    let bare = fake_cgroups("io\n");
    let error = Delegated::take(bare.path(), &[42]).unwrap_err().to_string();
    assert!(
        error.contains("cpu, memory, pids are not delegated"),
        "{error}"
    );
    assert!(error.contains("Delegate=yes"), "{error}");
}

#[tokio::test]
async fn a_build_that_writes_too_much_is_stopped_and_told_why() {
    let dir = tempfile::tempdir().unwrap();
    let jailer = Jailer::new(None).with_disk_limit(1);
    let started = std::time::Instant::now();
    let (report, lines) = jailed(
        jailer,
        dir.path(),
        "dd if=/dev/zero of=big bs=1M count=20 2>/dev/null; sleep 30",
        Cancel::default(),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Failed);
    let error = report.error.unwrap_or_default();
    assert!(
        error.contains("wrote more than 1 MiB in its folder"),
        "{error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "stopped at once"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("at most 1 MiB written in its folder")),
        "{lines:?}"
    );
    // A sparse file counts for what it holds.
    std::fs::remove_file(dir.path().join("big")).unwrap();
    let file = std::fs::File::create(dir.path().join("sparse")).unwrap();
    file.set_len(100 * 1024 * 1024).unwrap();
    assert!(disk_usage(dir.path()) < 1024 * 1024);
}

#[tokio::test]
async fn a_build_out_of_memory_is_told_so() {
    let root = fake_cgroups("cpuset cpu io memory hugetlb pids rdma misc\n");
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits {
        memory_mib: Some(512),
        ..Limits::default()
    };
    let jailer = Jailer::new(None).with_cgroups(root.path(), limits);
    let build = BuildId::new();
    let isolation = jailer.confine(build, dir.path(), &[]).unwrap();
    assert!(
        isolation
            .notes()
            .iter()
            .any(|n| n.contains("512 MiB of memory")),
        "{:?}",
        isolation.notes()
    );
    assert_eq!(isolation.failure(), None);
    let cgroup = root.path().join("builds").join(build.to_string());
    std::fs::write(
        cgroup.join("memory.events"),
        "low 0\nhigh 0\nmax 3\noom 1\noom_kill 1\n",
    )
    .unwrap();
    assert_eq!(
        isolation.failure().as_deref(),
        Some("the build ran out of memory (512 MiB) (builds.memory_mib)")
    );
    // A project may ask for less, not for more.
    assert!(jailer.within(4096).is_none());
    let less = jailer.within(256).unwrap();
    let isolation = less.confine(BuildId::new(), dir.path(), &[]).unwrap();
    let notes = isolation.notes().join(", ");
    assert!(notes.contains("256 MiB of memory"), "{notes}");
}

/// The limits for real, in a cgroup delegated by systemd as in production:
/// run in the CI by `systemd-run -p Delegate=yes` (`CGROUP_DELEGATED`);
/// skipped elsewhere.
#[tokio::test]
async fn delegated_limits_hold_for_real() {
    if std::env::var_os("CGROUP_DELEGATED").is_none() {
        eprintln!("skipped: not in a cgroup delegated by systemd");
        return;
    }
    let delegated = Delegated::detect().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits {
        cpu_millis: Some(500),
        memory_mib: Some(64),
        pids: 32,
        timeout: Duration::from_secs(60),
    };
    let jailer = || Jailer::new(None).with_cgroups(delegated.root(), limits);

    // Memory: past 64 MiB, the kernel stops it, and the log says why.
    let (report, lines) = jailed(
        jailer(),
        dir.path(),
        "python3 -c 'x = bytearray(300 * 1024 * 1024); print(len(x))'",
        Cancel::default(),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Failed, "{lines:?}");
    let error = report.error.unwrap_or_default();
    assert!(
        error.contains("ran out of memory (64 MiB)"),
        "{error}\n{lines:?}"
    );

    // Where the commands run, and what holds there (said in the log).
    let (_, seen) = jailed(
        jailer(),
        dir.path(),
        "here=$(cut -d: -f3 /proc/self/cgroup); echo cgroup=$here; \
         echo pids.max=$(cat /sys/fs/cgroup$here/pids.max); \
         echo controllers=$(cat /sys/fs/cgroup$here/cgroup.controllers); \
         echo parent=$(cat /sys/fs/cgroup$here/../cgroup.subtree_control)",
        Cancel::default(),
    )
    .await;
    eprintln!("{seen:#?}");
    // In the cgroup of its build, with its limits, from its first moment.
    let here = seen
        .iter()
        .find_map(|l| l.trim().strip_prefix("cgroup="))
        .unwrap_or_else(|| panic!("{seen:?}"));
    assert!(here.contains("/builds/bld_"), "{seen:#?}");
    assert!(seen.iter().any(|l| l.trim() == "pids.max=32"), "{seen:#?}");
    for name in ["cgroup.controllers", "cgroup.subtree_control"] {
        eprintln!(
            "{name} of {}: {:?}",
            delegated.root().display(),
            std::fs::read_to_string(delegated.root().join(name))
        );
    }

    // Processes: no more than 32 at once; the 33rd is refused.
    let forks = "python3 -c '\nimport os, sys, time\nn = 0\ntry:\n    for i in range(100):\n        if os.fork() == 0:\n            time.sleep(3)\n            os._exit(0)\n        n += 1\nexcept OSError:\n    print(\"refused after\", n)\n    sys.exit(3)\nprint(\"forked\", n)\n'";
    let (report, lines) = jailed(jailer(), dir.path(), forks, Cancel::default()).await;
    assert_eq!(report.status, BuildStatus::Failed, "{lines:?}");
    let refused: usize = lines
        .iter()
        .find_map(|l| l.trim().strip_prefix("refused after "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("{lines:?}"));
    assert!(refused < 32, "{refused}");

    // Within the limits, a build goes well; its cgroup is gone after.
    let (report, lines) = jailed(jailer(), dir.path(), "echo fine", Cancel::default()).await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("limits: 0.50 CPU, 64 MiB of memory, 32 processes")),
        "{lines:?}"
    );
    // No cgroup of a build left (the files there are the kernel's).
    let left: Vec<_> = std::fs::read_dir(delegated.root().join("builds"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_command_enters_its_cgroup_before_it_runs() {
    let root = fake_cgroups("cpuset cpu io memory hugetlb pids rdma misc\n");
    let dir = tempfile::tempdir().unwrap();
    let jailer = Jailer::new(None).with_cgroups(root.path(), Limits::default());
    // What the command finds in its cgroup, first thing: itself.
    let procs = format!("{}/builds/*/cgroup.procs", root.path().display());
    let (report, lines) = jailed(
        jailer,
        dir.path(),
        &format!("echo me=$$; echo there=$(cat {procs})"),
        Cancel::default(),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{lines:?}");
    let value = |key: &str| {
        lines
            .iter()
            .find_map(|l| l.trim().strip_prefix(key).map(str::to_owned))
            .unwrap_or_else(|| panic!("{key}: {lines:?}"))
    };
    assert_eq!(value("me="), value("there="));
}
