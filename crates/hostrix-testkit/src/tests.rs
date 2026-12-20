use std::collections::BTreeMap;
use std::sync::Arc;

use hostrix_core::prelude::*;

use crate::*;

fn spec(port: u16) -> InstanceSpec {
    InstanceSpec {
        instance: InstanceId::new(),
        app: AppId::new(),
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "/tmp/a".into(),
            sha256: "00".into(),
            mode: ExecutionMode::Native,
            start_command: Some("./shop".into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
    }
}

#[test]
fn projects_are_written_and_removed() {
    let path;
    {
        let p = Project::node_app();
        path = p.path_buf();
        assert!(p.read("package.json").unwrap().contains("express"));
        p.write("src/extra/deep.txt", "x").remove("server.js");
        assert_eq!(p.read("src/extra/deep.txt").as_deref(), Some("x"));
        assert!(p.read("server.js").is_none());
        for other in [
            Project::rust_app(),
            Project::python_app(),
            Project::static_site(),
            Project::docker_app(),
        ] {
            assert!(std::fs::read_dir(other.path()).unwrap().count() >= 1);
        }
    }
    assert!(!path.exists());
}

#[tokio::test]
async fn fake_source_checks_out_registered_projects() {
    let project = Project::rust_app();
    let source = FakeSource::default();
    source.add("acme/shop", project.path());
    let co = source.checkout("acme/shop", "main").await.unwrap();
    assert_eq!(co.branch.as_deref(), Some("main"));
    assert_eq!(co.commit.len(), 40);
    let sha = "a".repeat(40);
    assert_eq!(
        source.checkout("acme/shop", &sha).await.unwrap().commit,
        sha
    );
    assert!(source.checkout("acme/none", "main").await.is_err());
}

#[tokio::test]
async fn fake_runtime_keeps_states_and_ports() {
    let clock = ManualClock::default();
    let runtime = FakeRuntime::new(Arc::new(clock.clone()));
    let logs = RecordedLogs::default();
    let a = spec(41000);
    let status = runtime.start(&a, &logs).await.unwrap();
    assert_eq!(status.state, InstanceState::Running);
    assert!(logs.contains("port 41000"));
    let taken = runtime.start(&spec(41000), &logs).await.unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::Conflict);

    runtime.crash(a.instance).unwrap();
    assert_eq!(runtime.in_state(InstanceState::Crashed).len(), 1);
    runtime.start(&spec(41000), &logs).await.unwrap();

    runtime.fail_next_start("binary not found");
    assert!(runtime.start(&spec(41001), &logs).await.is_err());
    assert!(logs.contains("binary not found"));
    assert_eq!(
        runtime.stop(a.instance, 10).await.unwrap().state,
        InstanceState::Stopped
    );
    assert!(runtime.status(InstanceId::new()).await.is_err());
}

#[tokio::test]
async fn proxy_health_and_events() {
    let proxy = MemoryProxy::default();
    let route = Route {
        domain: "shop.example.com".into(),
        app: AppId::new(),
        upstreams: vec!["127.0.0.1:41000".into()],
        force_https: true,
    };
    proxy.set_route(route.clone()).await.unwrap();
    assert_eq!(proxy.route("shop.example.com"), Some(route));
    assert_eq!(proxy.routes().await.unwrap().len(), 1);
    proxy.remove_route("shop.example.com").await.unwrap();
    assert!(proxy.remove_route("shop.example.com").await.is_err());

    let health = ScriptedHealth::default();
    health.then(&[false, true]);
    let check = HealthCheck::Tcp;
    assert!(!health.check(&check, 1).await.unwrap().healthy);
    assert!(health.check(&check, 1).await.unwrap().healthy);
    assert!(health.check(&check, 1).await.unwrap().healthy);

    let events = RecordedEvents::default();
    events.publish(Event::new(
        &ManualClock::default(),
        None,
        EventKind::AppCreated,
    ));
    assert_eq!(events.kinds(), ["app_created"]);
    assert_eq!(events.events().len(), 1);
}
