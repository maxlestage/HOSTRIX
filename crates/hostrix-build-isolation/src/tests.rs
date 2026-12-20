use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hostrix_build::{BuildLog, BuildStatus, Cancel, CommandStep, Pipeline, StepContext};
use hostrix_core::clock::ManualClock;
use hostrix_core::events::{Event, EventKind, EventSink};
use hostrix_core::id::BuildId;

use super::*;

/// A cgroup v2 tree in a temporary folder: the files the kernel would
/// show, written by hand.
fn fake_cgroups(controllers: &str) -> tempfile::TempDir {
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
        std::fs::read_to_string(cgroup.path().join("cgroup.procs")).unwrap(),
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
    let Some(filter) = seccomp_filter().unwrap() else {
        return;
    };
    // BPF instructions of 8 bytes: at least a check per call refused.
    assert_eq!(DENIED.len(), 44, "docs/*/operations.md say 44");
    assert_eq!(filter.len() % 8, 0);
    assert!(filter.len() / 8 > DENIED.len(), "{}", filter.len());
}

#[test]
fn the_jail_binds_hides_and_cuts() {
    let jail = Jail::new("/usr/bin/bwrap", Network::None)
        .unwrap()
        .hiding("/var/lib/hostrix")
        .hiding("/etc/hostrix")
        .writing("/var/lib/hostrix/builds/dependencies/tools");
    let dir = Path::new("/var/lib/hostrix/builds/b1/project");
    let args = jail.args(dir).join(" ");
    for wanted in [
        "--unshare-user --unshare-pid",
        "--disable-userns",
        "--cap-drop ALL",
        "--ro-bind / /",
        "--unshare-net",
        "--tmpfs /var/lib/hostrix --tmpfs /etc/hostrix --bind /var/lib/hostrix/builds/dependencies/tools /var/lib/hostrix/builds/dependencies/tools --bind /var/lib/hostrix/builds/b1/project /var/lib/hostrix/builds/b1/project --chdir /var/lib/hostrix/builds/b1/project",
    ] {
        assert!(args.contains(wanted), "{wanted}: {args}");
    }
    let open = Jail::new("/usr/bin/bwrap", Network::Open).unwrap();
    assert!(!open.args(dir).contains(&"--unshare-net".to_owned()));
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
fn bubblewrap() -> Option<PathBuf> {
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
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let project = data.join("builds/b1/project");
    let cache = data.join("builds/dependencies/tools");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(data.join("secrets")).unwrap();
    std::fs::write(data.join("secrets/master.key"), "the keys of everything").unwrap();
    let jail = Jail::new(bwrap, Network::None)
        .unwrap()
        .hiding(&data)
        .writing(&cache);
    let secret = data.join("secrets/master.key").display().to_string();
    let script = format!(
        "set -e
echo built > out.txt
echo cached > {cache}/npm.txt
echo $GREETING
if cat {secret} 2>/dev/null; then echo SECRET-$((40+2)); fi
if touch /etc/hostrix-was-here 2>/dev/null; then echo SYSTEM-$((40+2)); fi
echo tmp > /tmp/x && cat /tmp/x
echo interfaces=$(grep -c : /proc/net/dev)
echo processes=$(ls /proc | grep -c '^[0-9]')
grep -E '^(Seccomp|NoNewPrivs|CapEff):' /proc/self/status | tr -s '\\t ' ' '
if unshare -r true 2>/dev/null; then echo NAMESPACE-$((40+2)); fi
if mount -t tmpfs none /tmp 2>/dev/null; then echo MOUNTED-$((40+2)); fi
echo uid=$(id -u)",
        cache = cache.display()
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
        "interfaces=1",
        "Seccomp: 2",
        "NoNewPrivs: 1",
        "CapEff: 0000000000000000",
    ] {
        assert!(text.contains(wanted), "{wanted}:\n{text}");
    }
    for unwanted in ["SECRET-42", "SYSTEM-42", "NAMESPACE-42", "MOUNTED-42"] {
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
            .any(|l| l.contains("sandbox: none (install bubblewrap")),
        "{lines:?}"
    );
}
