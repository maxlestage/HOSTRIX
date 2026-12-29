use std::collections::BTreeMap;

use hostrix_contracts::model::{Artifact, ExecutionMode, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{BuildId, ReleaseId};
use hostrix_events::{EventBus, Filter};
use hostrix_runtime::MemoryRuntime;

use super::*;

fn policy() -> Policy {
    Policy {
        initial_delay: Duration::from_millis(20),
        max_delay: Duration::from_millis(80),
        stable_after: Duration::from_secs(60),
        loop_crashes: 5,
        loop_window: Duration::from_secs(60),
        check_every: Duration::from_millis(5),
    }
}

#[test]
fn the_delay_doubles_up_to_the_longest() {
    let p = Policy::default();
    let delays: Vec<u64> = (1..=9).map(|n| p.delay(n).as_secs()).collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    assert_eq!(p.delay(0), p.initial_delay);
    assert_eq!(p.delay(u32::MAX), p.max_delay);
}

#[test]
fn crashes_in_a_row_wait_longer_then_make_a_loop() {
    let p = Policy::default();
    let start = Instant::now();
    let mut history = History::new(start);
    let mut now = start;
    let mut decisions = Vec::new();
    for _ in 0..5 {
        now += Duration::from_secs(10);
        decisions.push(history.crashed(now, &p));
        history.started(now);
    }
    assert_eq!(
        decisions,
        [
            Decision::Restart {
                attempt: 1,
                after: Duration::from_secs(1)
            },
            Decision::Restart {
                attempt: 2,
                after: Duration::from_secs(2)
            },
            Decision::Restart {
                attempt: 3,
                after: Duration::from_secs(4)
            },
            Decision::Restart {
                attempt: 4,
                after: Duration::from_secs(8)
            },
            Decision::GiveUp { crashes: 5 },
        ]
    );
}

#[test]
fn a_stable_run_starts_over_and_old_crashes_leave_the_window() {
    let p = Policy::default();
    let start = Instant::now();
    let mut history = History::new(start);
    let mut now = start;
    for _ in 0..3 {
        now += Duration::from_secs(5);
        history.crashed(now, &p);
        history.started(now);
    }
    // Then it runs for 10 minutes: the next crash waits 1 s again, and the
    // three crashes before are out of the window.
    now += Duration::from_secs(600);
    assert_eq!(
        history.crashed(now, &p),
        Decision::Restart {
            attempt: 1,
            after: Duration::from_secs(1)
        }
    );
    history.started(now);
    for _ in 0..3 {
        now += Duration::from_secs(1);
        assert!(matches!(history.crashed(now, &p), Decision::Restart { .. }));
        history.started(now);
    }
    now += Duration::from_secs(1);
    assert_eq!(history.crashed(now, &p), Decision::GiveUp { crashes: 5 });
}

fn spec(app: AppId, port: u16, location: &str, command: &str) -> InstanceSpec {
    InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: location.into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some(command.into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    }
}

struct World {
    runtime: Arc<MemoryRuntime>,
    instances: Instances,
    bus: Arc<EventBus>,
    supervisor: Supervisor,
}

fn world() -> World {
    let runtime = MemoryRuntime::new();
    let bus = EventBus::new(256, 1000);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let instances = Instances::new(runtime.clone(), bus.clone(), Arc::clone(&clock));
    let supervisor = Supervisor::new(
        instances.clone(),
        bus.clone(),
        clock,
        Arc::new(NullLogs),
        policy(),
    );
    World {
        runtime,
        instances,
        bus,
        supervisor,
    }
}

/// Checks until `done`, for at most two seconds.
async fn until(supervisor: &Supervisor, mut done: impl FnMut() -> bool) {
    for _ in 0..400 {
        supervisor.check().await;
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never happened");
}

#[tokio::test]
async fn a_crashed_instance_starts_again_on_its_port() {
    let w = world();
    let app = AppId::new();
    let spec = spec(app, 41500, "/a", "./server");
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.supervisor.watch(spec.clone());
    w.supervisor.check().await;
    assert_eq!(
        w.supervisor.get(spec.instance).unwrap().phase,
        Phase::Watching
    );

    w.runtime.crash(spec.instance);
    let started = Instant::now();
    until(&w.supervisor, || {
        w.instances.get(spec.instance).unwrap().status.restarts == 1
    })
    .await;
    assert!(started.elapsed() >= Duration::from_millis(20), "it waited");
    let instance = w.instances.get(spec.instance).unwrap();
    assert_eq!(instance.status.state, InstanceState::Starting);
    assert_eq!(instance.port, 41500);
    assert_eq!(w.runtime.alive(), 1);
    let seen = w.supervisor.get(spec.instance).unwrap();
    assert_eq!((seen.phase, seen.attempt), (Phase::Watching, 1));

    let restarting = w
        .bus
        .history(&Filter::all().app(app).kind("instance_restarting"));
    assert!(matches!(
        restarting[0].kind,
        EventKind::InstanceRestarting {
            attempt: 1,
            delay_ms: 20,
            ..
        }
    ));
}

#[tokio::test]
async fn an_instance_that_ends_well_starts_again_too() {
    use hostrix_contracts::ports::Runtime as _;
    let w = world();
    let spec = spec(AppId::new(), 41512, "/a", "./server");
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.supervisor.watch(spec.clone());
    // Without an error, and nobody asked for it.
    w.runtime.stop(spec.instance, 1).await.unwrap();
    until(&w.supervisor, || {
        w.instances.get(spec.instance).unwrap().status.restarts == 1
    })
    .await;
    assert_eq!(w.runtime.alive(), 1);

    // Asked for, it stays so.
    let grace = Duration::from_secs(1);
    w.instances.stop(spec.instance, grace).await.unwrap();
    for _ in 0..10 {
        w.supervisor.check().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(w.runtime.alive(), 0);
}

#[tokio::test]
async fn a_background_process_in_a_loop_is_said_once_and_tried_again() {
    let w = world();
    let app = AppId::new();
    let mut spec = spec(app, 41511, "/a", "./queue");
    let name = hostrix_contracts::model::PROCESS_VARIABLE.to_owned();
    spec.env.insert(name, "queue".into());
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.supervisor.watch(spec.clone());
    let id = spec.instance;
    let alerts = || w.bus.history(&Filter::all().app(app).kind("alert"));
    until(&w.supervisor, || {
        if w.instances.get(id).unwrap().status.state.is_alive() {
            w.runtime.crash(id);
        }
        !alerts().is_empty()
    })
    .await;
    // The application is not gone back for it.
    let loops = w.bus.history(&Filter::all().app(app).kind("crash_loop"));
    assert!(loops.is_empty());
    let seen = w.supervisor.get(id).unwrap();
    assert_eq!(seen.phase, Phase::Restarting, "it is started again, later");
    let EventKind::Alert { message, .. } = &alerts()[0].kind else {
        panic!("not an alert");
    };
    assert!(
        message.contains("the background process queue"),
        "{message}"
    );
    assert_eq!(alerts().len(), 1);
}

#[tokio::test]
async fn a_crash_loop_is_left_alone_until_retried() {
    let w = world();
    let app = AppId::new();
    let spec = spec(app, 41501, "/a", "./server");
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.supervisor.watch(spec.clone());

    // It crashes as soon as it starts.
    let id = spec.instance;
    until(&w.supervisor, || {
        if w.instances.get(id).unwrap().status.state == InstanceState::Starting {
            w.runtime.crash(id);
        }
        w.supervisor.get(id).unwrap().phase == Phase::GaveUp
    })
    .await;
    let delays: Vec<u64> = w
        .bus
        .history(&Filter::all().app(app).kind("instance_restarting"))
        .iter()
        .map(|e| match e.kind {
            EventKind::InstanceRestarting { delay_ms, .. } => delay_ms,
            _ => 0,
        })
        .collect();
    assert_eq!(delays, [20, 40, 80, 80], "it doubled up to the longest");
    let looped = w.bus.history(&Filter::all().app(app).kind("crash_loop"));
    assert!(matches!(
        looped[0].kind,
        EventKind::CrashLoop {
            crashes: 5,
            window_secs: 60,
            ..
        }
    ));

    // Left alone.
    let restarts = w.instances.get(id).unwrap().status.restarts;
    for _ in 0..30 {
        w.supervisor.check().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(w.instances.get(id).unwrap().status.restarts, restarts);
    assert_eq!(
        w.instances.get(id).unwrap().status.state,
        InstanceState::Crashed
    );

    // Retried: it starts at once, with its crashes forgotten.
    assert!(w.supervisor.retry(id));
    assert!(!w.supervisor.retry(id), "only a given up instance");
    w.supervisor.check().await;
    assert_eq!(
        w.instances.get(id).unwrap().status.state,
        InstanceState::Starting
    );
    let seen = w.supervisor.get(id).unwrap();
    assert_eq!((seen.phase, seen.attempt), (Phase::Watching, 0));
}

#[tokio::test]
async fn a_start_that_fails_counts_as_a_crash() {
    let w = world();
    let spec = spec(AppId::new(), 41502, "/a", "./server");
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.supervisor.watch(spec.clone());
    w.runtime.refuse_starts(Some("the disk is full"));
    w.runtime.crash(spec.instance);
    until(&w.supervisor, || {
        w.supervisor.get(spec.instance).unwrap().phase == Phase::GaveUp
    })
    .await;
    assert_eq!(w.runtime.alive(), 0);
}

#[tokio::test]
async fn what_is_stopped_on_purpose_stays_stopped() {
    let w = world();
    let app = AppId::new();
    let a = spec(app, 41503, "/a", "./server");
    let b = spec(app, 41504, "/a", "./server");
    let other = spec(AppId::new(), 41505, "/a", "./server");
    for s in [&a, &b, &other] {
        w.instances.start(s, &NullLogs).await.unwrap();
        w.supervisor.watch(s.clone());
    }
    assert_eq!(w.supervisor.all().len(), 3);

    // Unwatched, then stopped: never started again.
    assert!(w.supervisor.unwatch(a.instance));
    w.instances.stop(a.instance, Duration::ZERO).await.unwrap();
    // Stopped without unwatch: dropped at the next pass, not restarted.
    w.instances.stop(b.instance, Duration::ZERO).await.unwrap();
    for _ in 0..20 {
        w.supervisor.check().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for s in [&a, &b] {
        let instance = w.instances.get(s.instance).unwrap();
        assert_eq!(instance.status.state, InstanceState::Stopped);
        assert_eq!(instance.status.restarts, 0);
    }
    assert_eq!(w.supervisor.all().len(), 1);

    // Unwatched while waiting for its restart: not started.
    w.runtime.crash(other.instance);
    w.supervisor.check().await;
    assert_eq!(
        w.supervisor.get(other.instance).unwrap().phase,
        Phase::Restarting
    );
    assert_eq!(w.supervisor.unwatch_app(other.app), 1);
    tokio::time::sleep(Duration::from_millis(40)).await;
    w.supervisor.check().await;
    assert_eq!(
        w.instances.get(other.instance).unwrap().status.state,
        InstanceState::Crashed
    );
}

#[tokio::test]
async fn a_real_process_that_dies_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let bus = EventBus::new(256, 1000);
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let native = hostrix_native::NativeRuntime::new(dir.path().join("logs"), Arc::clone(&clock));
    let instances = Instances::new(Arc::new(native), bus.clone(), Arc::clone(&clock));
    let supervisor = Supervisor::new(
        instances.clone(),
        bus.clone(),
        clock,
        Arc::new(NullLogs),
        policy(),
    );
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(supervisor.clone().run(stopped));

    // It counts its starts in a file, and dies after a moment.
    let counter = dir.path().join("starts");
    let command = format!("echo x >> {}; sleep 0.05; exit 0", counter.display());
    let spec = spec(
        AppId::new(),
        41506,
        &dir.path().display().to_string(),
        &command,
    );
    instances.start(&spec, &NullLogs).await.unwrap();
    supervisor.watch(spec.clone());

    let starts = || {
        std::fs::read_to_string(&counter)
            .unwrap_or_default()
            .lines()
            .count()
    };
    for _ in 0..400 {
        if supervisor.get(spec.instance).unwrap().phase == Phase::GaveUp {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(supervisor.get(spec.instance).unwrap().phase, Phase::GaveUp);
    assert_eq!(starts(), 5, "started once, then again 4 times");

    stop.send_replace(true);
    running.await.unwrap();
}
