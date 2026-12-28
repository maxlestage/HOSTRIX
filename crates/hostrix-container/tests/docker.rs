//! A container for real, on the Docker of this computer. Only when
//! `HOSTRIX_DOCKER` is `1`.
#![allow(missing_docs, clippy::unwrap_used)]

use std::os::unix::fs::{MetadataExt as _, chown};
use std::sync::Arc;
use std::time::Duration;

use hostrix_container::{ContainerEngine as _, ContainerRuntime, DOCKER_SOCKET, DockerEngine};
use hostrix_contracts::model::{
    Artifact, ExecutionMode, InstanceSpec, ResourceLimits, VolumeMount,
};
use hostrix_contracts::ports::{NullLogs, Runtime as _};
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{AppId, BuildId, InstanceId, ReleaseId};
use hostrix_storage::Storage;

fn alpine(app: AppId, port: u16, command: &str) -> InstanceSpec {
    InstanceSpec {
        placement: Default::default(),
        instance: InstanceId::new(),
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "docker.io/library/alpine:3".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Container,
            start_command: Some(command.into()),
        },
        port,
        env: Default::default(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    }
}

/// A server without any privilege makes the volume, the application writes
/// there, then the server reads it, replaces it and removes it.
#[tokio::test]
async fn an_application_writes_in_its_volume_and_the_server_keeps_it() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30).owned_by(10001, 10001);
    let app = AppId::new();
    let folder = storage.ensure(app, "data").unwrap();
    if std::fs::metadata(dir.path()).unwrap().uid() == 0 {
        // Root could give it to 10001: as for the service, it is not.
        chown(&folder, Some(4242), Some(4242)).unwrap();
    }
    let mut spec = alpine(
        app,
        32_300,
        "mkdir -p /data/orders && id -u > /data/orders/one && exec sleep 60",
    );
    spec.volumes = vec![VolumeMount {
        name: "data".into(),
        path: "/data".into(),
    }];
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let runtime =
        ContainerRuntime::new(engine, Arc::new(SystemClock)).with_storage(storage.clone());
    runtime.start(&spec, &NullLogs).await.unwrap();
    let written = folder.join("orders/one");
    for _ in 0..100 {
        if std::fs::read_to_string(&written).is_ok_and(|text| text.ends_with('\n')) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let who = std::fs::read_to_string(&written);
    runtime.stop(spec.instance, 1).await.unwrap();
    let owner = std::fs::metadata(&folder).unwrap().uid();
    assert_eq!(who.unwrap().trim(), owner.to_string());
    let put_back = |new: &std::path::Path| Ok(std::fs::write(new.join("two"), "2")?);
    storage.replace(app, "data", put_back).unwrap();
    assert!(!written.exists() && folder.join("two").exists());
    assert!(storage.remove(app, "data").unwrap());
}

/// hostrixd restarts: what the engine says of the container is enough to take
/// it back, and what it wrote is written down once.
#[tokio::test]
async fn a_container_outlives_what_started_it() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let runtime = || {
        ContainerRuntime::new(engine.clone(), Arc::new(SystemClock))
            .with_logs(dir.path().join("logs"))
            .with_secrets_dir(dir.path().join("secrets"))
    };
    let counting = "i=0; while true; do i=$((i+1)); echo \"line $i\"; sleep 0.2; done";
    let mut spec = alpine(AppId::new(), 32_301, counting);
    spec.env.insert("API_TOKEN".into(), "0123".into());
    spec.secrets.insert("API_TOKEN".into());
    spec.limits.memory_mib = Some(64);

    // The run before, gone with what it was following.
    let before = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (first, given) = (runtime(), spec.clone());
    let started = before.spawn(async move { first.start(&given, &NullLogs).await });
    let started = started.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    before.shutdown_background();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let next = runtime();
    let left = next.left().await.unwrap();
    let left = left.iter().find(|one| one.instance == spec.instance);
    let taken = next.take_back(&spec).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut other = spec.clone();
    other.limits.memory_mib = Some(65);
    let otherwise = next.take_back(&other).await;
    next.stop(spec.instance, 0).await.unwrap();

    let left = left.unwrap();
    assert_eq!(
        (left.app, left.release, left.port),
        (Some(spec.app), Some(spec.release), Some(spec.port))
    );
    assert_eq!(taken.unwrap().unwrap().handle, started.handle);
    assert_eq!(otherwise.unwrap(), None);
    let log = dir.path().join(format!("logs/{}.log", spec.instance));
    let written = std::fs::read_to_string(log).unwrap();
    let lines: Vec<&str> = written.lines().collect();
    let expected: Vec<String> = (1..=lines.len()).map(|i| format!("line {i}")).collect();
    assert!(lines.len() > 12, "{written}");
    assert_eq!(lines, expected, "each line once, those of the gap too");
    assert!(
        next.left()
            .await
            .unwrap()
            .iter()
            .all(|one| one.instance != spec.instance)
    );
}

/// On a new server, the first applications start together: one of them makes
/// the network, the others find it made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn those_that_start_together_share_one_network() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let engine = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    let name = format!("hostrix-test-{}", InstanceId::new());
    let asked = (0..8).map(|_| {
        let (engine, name) = (Arc::clone(&engine), name.clone());
        tokio::spawn(async move { engine.ensure_network(&name, true).await })
    });
    let asked: Vec<_> = asked.collect();
    let mut answers = Vec::new();
    for one in asked {
        answers.push(one.await.unwrap());
    }
    let removed = std::process::Command::new("docker")
        .args(["network", "rm", &name])
        .output();
    assert!(removed.unwrap().status.success());
    let first = answers[0].as_ref().unwrap();
    for one in &answers {
        assert_eq!(one.as_ref().unwrap(), first);
    }
}
