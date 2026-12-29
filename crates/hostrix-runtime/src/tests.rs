use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_contracts::model::{Artifact, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::ErrorKind;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::BuildId;

use super::*;

#[derive(Debug, Default)]
struct Recorder(Mutex<Vec<(InstanceId, InstanceState)>>);

impl EventSink for Recorder {
    fn publish(&self, event: Event) {
        if let EventKind::InstanceChanged { instance, state } = event.kind {
            self.0.lock().unwrap().push((instance, state));
        }
    }
}

fn spec(app: AppId, port: u16, mode: ExecutionMode) -> InstanceSpec {
    InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "/var/lib/hostrix/artifacts/x".into(),
            sha256: "0".repeat(64),
            mode,
            start_command: Some("./server".into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    }
}

fn world() -> (Instances, Arc<MemoryRuntime>, Arc<Recorder>) {
    let runtime = MemoryRuntime::new();
    let events = Arc::new(Recorder::default());
    let instances = Instances::new(
        runtime.clone(),
        events.clone(),
        Arc::new(ManualClock::default()),
    );
    (instances, runtime, events)
}

#[test]
fn only_possible_changes_are_accepted() {
    use InstanceState::*;
    assert!(transition(Starting, Running));
    assert!(transition(Running, Unhealthy));
    assert!(transition(Unhealthy, Running));
    assert!(transition(Stopping, Stopped));
    assert!(transition(Crashed, Starting), "a restart");
    assert!(!transition(Stopped, Running));
    assert!(!transition(Running, Starting));
    assert!(!transition(Stopped, Stopping));
    assert!(is_alive(Unhealthy) && !is_alive(Crashed));
}

#[tokio::test]
async fn an_instance_starts_becomes_healthy_and_stops() {
    let (instances, runtime, events) = world();
    let app = AppId::new();
    let spec = spec(app, 41001, ExecutionMode::Native);
    let started = instances.start(&spec, &NullLogs).await.unwrap();
    assert_eq!(started.status.state, InstanceState::Starting);
    assert_eq!(started.status.handle.as_deref(), Some("sim-1"));
    assert_eq!(started.port, 41001);

    let healthy = instances.health(spec.instance, true).unwrap();
    assert_eq!(healthy.status.state, InstanceState::Running);
    instances.health(spec.instance, false).unwrap();
    instances.health(spec.instance, true).unwrap();
    let stopped = instances
        .stop(spec.instance, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(stopped.status.state, InstanceState::Stopped);
    assert_eq!(runtime.alive(), 0);

    let states: Vec<InstanceState> = events.0.lock().unwrap().iter().map(|(_, s)| *s).collect();
    use InstanceState::*;
    assert_eq!(
        states,
        [Starting, Running, Unhealthy, Running, Stopping, Stopped]
    );
    let error = instances.health(spec.instance, true).unwrap_err();
    assert_eq!(
        error.kind(),
        ErrorKind::Conflict,
        "a stopped instance is not healthy"
    );
}

#[tokio::test]
async fn a_port_and_an_instance_are_used_once() {
    let (instances, _, _) = world();
    let app = AppId::new();
    let first = spec(app, 41001, ExecutionMode::Native);
    instances.start(&first, &NullLogs).await.unwrap();
    let error = instances.start(&first, &NullLogs).await.unwrap_err();
    assert!(error.to_string().contains("already running"), "{error}");
    let error = instances
        .start(&spec(app, 41001, ExecutionMode::Native), &NullLogs)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("port 41001 is taken"), "{error}");
    instances
        .stop(first.instance, Duration::ZERO)
        .await
        .unwrap();
    instances
        .start(&spec(app, 41001, ExecutionMode::Native), &NullLogs)
        .await
        .unwrap();
}

#[tokio::test]
async fn crashes_are_noticed_and_restarts_counted() {
    let (instances, runtime, events) = world();
    let spec = spec(AppId::new(), 41002, ExecutionMode::Native);
    instances.start(&spec, &NullLogs).await.unwrap();
    instances.health(spec.instance, true).unwrap();
    runtime.crash(spec.instance);
    let crashed = instances.refresh(spec.instance).await.unwrap();
    assert_eq!(crashed.status.state, InstanceState::Crashed);
    assert_eq!(
        events.0.lock().unwrap().last().unwrap().1,
        InstanceState::Crashed
    );

    let restarted = instances.start(&spec, &NullLogs).await.unwrap();
    assert_eq!(restarted.status.restarts, 1);
    assert_eq!(restarted.status.state, InstanceState::Starting);
}

#[tokio::test]
async fn a_failed_start_is_a_crash() {
    let (instances, runtime, _) = world();
    runtime.refuse_starts(Some("the binary is missing"));
    let spec = spec(AppId::new(), 41003, ExecutionMode::Native);
    let error = instances.start(&spec, &NullLogs).await.unwrap_err();
    assert!(error.to_string().contains("the binary is missing"));
    assert_eq!(
        instances.get(spec.instance).unwrap().status.state,
        InstanceState::Crashed
    );
    instances.forget(spec.instance).unwrap();
    assert!(instances.get(spec.instance).is_err());
}

#[tokio::test]
async fn each_mode_has_its_runtime() {
    let (instances, _, _) = world();
    let container = spec(AppId::new(), 41004, ExecutionMode::Container);
    let error = instances.start(&container, &NullLogs).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);

    let containers = MemoryRuntime::new();
    let instances = instances.with_containers(containers.clone());
    instances.start(&container, &NullLogs).await.unwrap();
    assert_eq!(containers.alive(), 1);
}

#[tokio::test]
async fn an_application_is_stopped_whole_and_states_can_be_awaited() {
    let (instances, runtime, _) = world();
    let app = AppId::new();
    let (a, b) = (
        spec(app, 41010, ExecutionMode::Native),
        spec(app, 41011, ExecutionMode::Native),
    );
    instances.start(&a, &NullLogs).await.unwrap();
    instances.start(&b, &NullLogs).await.unwrap();
    instances
        .start(&spec(AppId::new(), 41012, ExecutionMode::Native), &NullLogs)
        .await
        .unwrap();
    assert_eq!(
        instances
            .of_app(app)
            .iter()
            .map(|i| i.port)
            .collect::<Vec<_>>(),
        [41010, 41011]
    );

    let waiter = {
        let instances = instances.clone();
        let id = a.instance;
        tokio::spawn(async move {
            instances
                .wait_for(id, InstanceState::Running, Duration::from_secs(5))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    instances.health(a.instance, true).unwrap();
    assert_eq!(
        waiter.await.unwrap().unwrap().status.state,
        InstanceState::Running
    );
    let error = instances
        .wait_for(
            b.instance,
            InstanceState::Running,
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);

    let stopped = instances
        .stop_app(app, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(stopped.len(), 2);
    assert_eq!(runtime.alive(), 1, "the other application keeps running");
    assert!(instances.forget(a.instance).is_ok());
}

#[tokio::test]
async fn an_end_nobody_asked_for_is_a_crash() {
    let (instances, runtime, _) = world();
    let spec = spec(AppId::new(), 41021, ExecutionMode::Native);
    instances.start(&spec, &NullLogs).await.unwrap();
    runtime.stop(spec.instance, 1).await.unwrap();
    // However many times it is looked at.
    for _ in 0..2 {
        let seen = instances.refresh(spec.instance).await.unwrap();
        assert_eq!(seen.status.state, InstanceState::Crashed);
    }
}

#[tokio::test]
async fn a_refresh_keeps_the_verdict_of_the_health_checks() {
    let (instances, runtime, _) = world();
    let spec = spec(AppId::new(), 41030, ExecutionMode::Native);
    instances.start(&spec, &NullLogs).await.unwrap();
    instances.health(spec.instance, true).unwrap();
    // The runtime only says "the process lives" (Starting).
    let refreshed = instances.refresh(spec.instance).await.unwrap();
    assert_eq!(refreshed.status.state, InstanceState::Running);
    instances.health(spec.instance, false).unwrap();
    assert_eq!(
        instances.refresh(spec.instance).await.unwrap().status.state,
        InstanceState::Unhealthy
    );
    runtime.crash(spec.instance);
    assert_eq!(
        instances.refresh(spec.instance).await.unwrap().status.state,
        InstanceState::Crashed
    );
}
