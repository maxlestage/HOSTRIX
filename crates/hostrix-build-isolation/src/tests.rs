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
