use std::collections::BTreeMap;

use hostrix_backup::BackupState;
use hostrix_contracts::model::{Artifact, ExecutionMode, InstanceSpec, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{BuildId, InstanceId, ReleaseId};
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_events::{EventBus, Filter};
use hostrix_runtime::MemoryRuntime;

use super::*;

/// Backups that say what they are told.
struct Told(Mutex<BackupState>);

impl BackupSource for Told {
    fn state(&self) -> BackupState {
        self.0.lock().unwrap().clone()
    }

    fn every(&self) -> Duration {
        Duration::from_secs(3600)
    }
}

struct World {
    _dir: tempfile::TempDir,
    stores: Stores,
    clock: Arc<ManualClock>,
    instances: Instances,
    bus: Arc<EventBus>,
    app: AppId,
    release: ReleaseId,
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = Arc::new(ManualClock::default());
    let stores = Stores::new(Arc::new(db), clock.clone());
    let app = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let environment = stores.environments().production(app).await.unwrap();
    let commit = "1".repeat(40);
    let build = stores.builds().create(app, &commit).await.unwrap();
    stores.builds().start(build.id).await.unwrap();
    let artifact = Artifact {
        build: build.id,
        location: "/a".into(),
        sha256: "0".repeat(64),
        mode: ExecutionMode::Native,
        start_command: Some("./server".into()),
    };
    stores
        .builds()
        .finish(build.id, Ok(&artifact))
        .await
        .unwrap();
    let config = serde_json::json!({
        "schema": 1, "artifact": artifact, "mode": "native", "mode_decided_by": "server",
        "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 2,
        "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
        "env": {}, "secrets": [], "volumes": [], "commit": commit, "branch": "main"
    });
    let release = stores
        .releases()
        .create(environment.id, build.id, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(environment.id, release.id)
        .await
        .unwrap();
    let bus = EventBus::new(64, 100);
    let instances = Instances::new(MemoryRuntime::new(), bus.clone(), clock.clone());
    World {
        _dir: dir,
        stores,
        clock,
        instances,
        bus,
        app,
        release: release.id,
    }
}

async fn start(w: &World) -> InstanceId {
    let spec = InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app: w.app,
        release: w.release,
        artifact: Artifact {
            build: BuildId::new(),
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        },
        port: 41000 + u16::try_from(w.instances.all().len()).unwrap(),
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    };
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.instances.health(spec.instance, true).unwrap();
    spec.instance
}

fn level_of(report: &Report, subject: &str) -> Level {
    report
        .checks
        .iter()
        .find(|c| c.subject == subject)
        .unwrap_or_else(|| panic!("no check of {subject}: {report:?}"))
        .level
}

#[tokio::test]
async fn applications_are_checked_against_their_release() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let report = monitor.check().await.unwrap();
    assert_eq!(
        level_of(&report, "app shop"),
        Level::Critical,
        "nothing runs"
    );
    let one = start(&w).await;
    assert_eq!(
        level_of(&monitor.check().await.unwrap(), "app shop"),
        Level::Warning
    );
    let two = start(&w).await;
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "app shop"), Level::Ok);
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.message.contains("2 instance(s) running"))
    );
    w.instances.health(two, false).unwrap();
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "app shop"), Level::Warning);
    let shop = report
        .checks
        .iter()
        .find(|c| c.subject == "app shop")
        .unwrap();
    assert!(
        shop.message
            .starts_with("v1: 1 of 2 instance(s) unhealthy, no connection accepted on port 4100"),
        "{}",
        shop.message
    );
    assert_eq!(shop.fault, Fault::Tcp);
    assert_eq!(shop.app, Some(w.app));
    w.instances.stop(one, Duration::ZERO).await.unwrap();
    w.instances.stop(two, Duration::ZERO).await.unwrap();
    assert_eq!(
        level_of(&monitor.check().await.unwrap(), "app shop"),
        Level::Critical
    );
}

#[tokio::test]
async fn certificates_are_checked_against_their_end() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let environment = w.stores.environments().production(w.app).await.unwrap();
    let now = w.clock.now();
    for (host, tls, days) in [
        ("ok.com", TlsStatus::Active, Some(60)),
        ("soon.com", TlsStatus::Active, Some(10)),
        ("now.com", TlsStatus::Active, Some(3)),
        ("gone.com", TlsStatus::Active, Some(-1)),
        ("failed.com", TlsStatus::Failed, None),
        ("none.com", TlsStatus::None, None),
    ] {
        let d = w.stores.domains().add(environment.id, host).await.unwrap();
        w.stores
            .domains()
            .set_status(
                d.id,
                true,
                tls,
                days.map(|n| now + chrono::Duration::days(n)),
            )
            .await
            .unwrap();
    }
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "certificate ok.com"), Level::Ok);
    assert_eq!(level_of(&report, "certificate soon.com"), Level::Warning);
    assert_eq!(level_of(&report, "certificate now.com"), Level::Critical);
    assert_eq!(level_of(&report, "certificate gone.com"), Level::Critical);
    assert_eq!(level_of(&report, "certificate failed.com"), Level::Warning);
    assert!(
        !report
            .checks
            .iter()
            .any(|c| c.subject == "certificate none.com")
    );
    assert_eq!(report.level, Level::Critical);
    assert!(
        report.checks.windows(2).all(|w| w[0].level >= w[1].level),
        "the worst first"
    );
}

#[tokio::test]
async fn backups_are_checked_against_their_interval() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    assert_eq!(
        level_of(&monitor.check().await.unwrap(), "backups"),
        Level::Warning,
        "none configured"
    );

    let told = Arc::new(Told(Mutex::new(BackupState::default())));
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    )
    .with_backups(told.clone());
    assert_eq!(
        level_of(&monitor.check().await.unwrap(), "backups"),
        Level::Ok,
        "the first is to come"
    );
    w.clock.advance(Duration::from_secs(3 * 3600));
    assert_eq!(
        level_of(&monitor.check().await.unwrap(), "backups"),
        Level::Critical,
        "none made in time"
    );

    *told.0.lock().unwrap() = BackupState {
        last_success_at: Some(w.clock.now()),
        last_name: Some("hostrix-x.hxb".into()),
        last_error: None,
        last_drill: Some(Ok("hostrix-x.hxb".into())),
    };
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "backups"), Level::Ok);
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.message.contains("proved to restore"))
    );
    w.clock.advance(Duration::from_secs(3 * 3600));
    assert_eq!(
        level_of(&monitor.check().await.unwrap(), "backups"),
        Level::Critical,
        "late"
    );

    told.0.lock().unwrap().last_success_at = Some(w.clock.now());
    told.0.lock().unwrap().last_drill = Some(Err("damaged".into()));
    let report = monitor.check().await.unwrap();
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.message.contains("does not restore: damaged"))
    );
}

#[tokio::test]
async fn what_gets_worse_is_said_once_and_what_heals_too() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    )
    .with_backups(Arc::new(Told(Mutex::new(BackupState::default()))));
    let alerts = |w: &World| {
        w.bus
            .history(&Filter::all().kind("alert"))
            .into_iter()
            .filter_map(|e| match &e.kind {
                EventKind::Alert { severity, message } => Some((*severity, message.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    monitor.watch().await.unwrap();
    monitor.watch().await.unwrap();
    let said = alerts(&w);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].0, Severity::Critical);
    assert!(said[0].1.starts_with("app shop: "));
    start(&w).await;
    start(&w).await;
    monitor.watch().await.unwrap();
    let said = alerts(&w);
    assert_eq!(said.len(), 2);
    assert_eq!(said[1].0, Severity::Info, "fine again");
}

fn found<'a>(report: &'a Report, subject: &str) -> &'a Check {
    report
        .checks
        .iter()
        .find(|c| c.subject == subject)
        .unwrap_or_else(|| panic!("no check of {subject}: {report:?}"))
}

/// An instance of the release of `w` that listens for real, answering
/// `status` to every request.
async fn listening(w: &World, status: &'static str) -> (InstanceId, u16) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut asked = [0u8; 1024];
                if stream.read(&mut asked).await.unwrap_or(0) > 0 {
                    let answer = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(answer.as_bytes()).await;
                }
            });
        }
    });
    let spec = InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app: w.app,
        release: w.release,
        artifact: Artifact {
            build: BuildId::new(),
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    };
    w.instances.start(&spec, &NullLogs).await.unwrap();
    w.instances.health(spec.instance, true).unwrap();
    (spec.instance, port)
}

#[tokio::test]
async fn an_unhealthy_instance_that_listens_answers_wrongly() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let (one, _) = listening(&w, "500 Internal Server Error").await;
    w.instances.health(one, false).unwrap();
    let report = monitor.check().await.unwrap();
    let shop = found(&report, "app shop");
    assert_eq!(shop.fault, Fault::Http);
    assert_eq!(shop.symptom, Some(Symptom::WrongAnswer));
    assert_eq!(
        shop.level,
        Level::Critical,
        "none is well: the site is down"
    );
}

#[tokio::test]
async fn the_proxy_is_tried_and_its_routes_followed() {
    let w = world().await;
    let proxy = hostrix_proxy::HttpProxy::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let serving = tokio::spawn(
        proxy
            .clone()
            .serve(listener, stopped, Duration::from_millis(100)),
    );
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    )
    .with_proxy(Arc::new(proxy.clone()), port, None);
    assert_eq!(
        found(&monitor.check().await.unwrap(), "proxy").level,
        Level::Ok
    );

    // A domain of a running application, not routed.
    let (_, one) = listening(&w, "500 Internal Server Error").await;
    let production = w.stores.environments().production(w.app).await.unwrap();
    w.stores
        .domains()
        .add(production.id, "shop.com")
        .await
        .unwrap();
    let report = monitor.check().await.unwrap();
    assert_eq!(found(&report, "proxy").fault, Fault::Proxy);
    assert_eq!(found(&report, "proxy").message, "shop.com is not routed");
    assert_eq!(found(&report, "proxy").symptom, Some(Symptom::NotRouted));
    // Routed to a port nobody of it listens on, then to its instance.
    let route = |port: u16| hostrix_contracts::model::Route {
        domain: "shop.com".into(),
        app: w.app,
        upstreams: vec![format!("127.0.0.1:{port}")],
        force_https: false,
        weights: Vec::new(),
        paths: Vec::new(),
        balance: Default::default(),
        sticky: false,
        edge: Default::default(),
        access: Default::default(),
        unlisted: false,
        closed: None,
        forward: None,
    };
    proxy.set_route(route(1)).await.unwrap();
    let report = monitor.check().await.unwrap();
    assert!(found(&report, "proxy").message.contains("are gone"));
    proxy.set_route(route(one)).await.unwrap();
    assert_eq!(
        found(&monitor.check().await.unwrap(), "proxy").level,
        Level::Ok
    );

    // Its requests fail: said once there are enough.
    monitor.watch().await.unwrap();
    let ask = |n: usize| async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        for _ in 0..n {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: shop.com\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).await.unwrap();
        }
    };
    ask(5).await;
    let report = monitor.watch().await.unwrap();
    assert!(!report.checks.iter().any(|c| c.subject == "requests shop"));
    ask(20).await;
    let report = monitor.watch().await.unwrap();
    let requests = found(&report, "requests shop");
    assert_eq!(requests.level, Level::Critical);
    assert_eq!(requests.fault, Fault::Http);
    assert_eq!(requests.message, "100.0 % of its last 25 requests failed");

    // The proxy itself stops.
    stop.send_replace(true);
    serving.await.unwrap();
    let report = monitor.check().await.unwrap();
    assert_eq!(found(&report, "proxy").level, Level::Critical);
    assert!(
        found(&report, "proxy")
            .message
            .contains("accepts no connection")
    );
}

#[tokio::test]
async fn a_lost_node_is_critical_and_one_held_out_is_said() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    for name in ["new", "fine", "lost", "back", "drained"] {
        w.stores.nodes().register(name, None).await.unwrap();
    }
    for (name, state) in [
        ("fine", "online"),
        ("lost", "lost"),
        ("back", "online"),
        ("drained", "online"),
    ] {
        let mut node = w.stores.nodes().get(name).await.unwrap();
        node.state = state.into();
        w.stores.nodes().save(&node).await.unwrap();
    }
    for (name, reason) in [("back", "back after an incident"), ("drained", "drained")] {
        let mut settings = w.stores.nodes().settings(name).await.unwrap();
        settings.held = true;
        settings.reason = Some(reason.into());
        w.stores.nodes().set_settings(settings).await.unwrap();
    }
    let report = monitor.check().await.unwrap();
    assert!(!report.checks.iter().any(|c| c.subject == "node new"));
    assert_eq!(level_of(&report, "node fine"), Level::Ok);
    assert_eq!(level_of(&report, "node lost"), Level::Critical);
    assert_eq!(found(&report, "node lost").fault, Fault::Node);
    assert_eq!(level_of(&report, "node back"), Level::Warning);
    assert_eq!(level_of(&report, "node drained"), Level::Ok);
}

#[tokio::test]
async fn a_lost_region_and_data_gone_abroad_are_critical() {
    use hostrix_contracts::cloud::{
        Change, Filter, NewResource, Operation, RegionSpec, ResourceKind, ResourceState,
        ResourceStore as _,
    };
    use hostrix_contracts::model::KeptIn;

    let w = world().await;
    let copies = |country: Option<&str>| {
        vec![KeptIn {
            name: "bucket".into(),
            country: country.map(Into::into),
        }]
    };
    let watching = |country| {
        let (stores, instances) = (w.stores.clone(), w.instances.clone());
        Monitor::new(stores, instances, w.bus.clone(), w.clock.clone()).with_copies(copies(country))
    };
    let resources = w.stores.resources();
    resources.ensure_local().await.unwrap();
    let new = NewResource::new(ResourceKind::Region, "milan");
    let new = new.spec(&RegionSpec::default()).unwrap();
    let made = resources.apply(&Operation::create("milan", new)).await;
    let id = made.unwrap().resource.id;
    let about = |report: &Report| {
        let subjects = report.checks.iter().map(|c| c.subject.clone());
        subjects
            .filter(|s| s.starts_with("region") || s.starts_with("data of"))
            .collect::<Vec<_>>()
    };
    let report = watching(None).check().await.unwrap();
    assert!(about(&report).is_empty(), "nothing asked, nothing lost");

    let lost = Change::Move {
        id,
        expect: None,
        to: ResourceState::Unreachable,
    };
    resources
        .apply(&Operation::new("lost", lost))
        .await
        .unwrap();
    let report = watching(None).check().await.unwrap();
    assert_eq!(level_of(&report, "region milan"), Level::Critical);

    // Its data stays in France: this server must be there, and its backups.
    let release = w.stores.releases().get(w.release).await.unwrap();
    let mut config: serde_json::Value = serde_json::from_str(&release.config).unwrap();
    config["placement"] = serde_json::json!({ "countries": ["FR"] });
    let environment = w.stores.environments().production(w.app).await.unwrap().id;
    let releases = w.stores.releases();
    let again = releases.create(environment, release.build, &config).await;
    let (environments, again) = (w.stores.environments(), again.unwrap().id);
    let moved = environments.set_current_release(environment, again).await;
    moved.unwrap();
    let report = watching(Some("FR")).check().await.unwrap();
    let said = found(&report, "data of shop").message.clone();
    assert!(said.contains("in a country not said"), "{said}");

    let regions = resources.list(&Filter::kind(ResourceKind::Region)).await;
    let regions = regions.unwrap();
    let local = regions.iter().find(|r| r.name == "local").unwrap();
    let france = RegionSpec {
        title: String::new(),
        country: Some("FR".into()),
    };
    let here = Change::Update {
        id: local.id,
        expect: None,
        spec: Some(serde_json::to_value(france).unwrap()),
        capacity: None,
    };
    resources
        .apply(&Operation::new("here", here))
        .await
        .unwrap();
    let report = watching(Some("FR")).check().await.unwrap();
    assert_eq!(about(&report), ["region milan"]);
    let report = watching(Some("US")).check().await.unwrap();
    let abroad = found(&report, "data of shop");
    assert_eq!(abroad.level, Level::Critical);
    assert!(abroad.message.contains("`bucket`, in US"), "{abroad:?}");
}

/// Plugins that are as they are told.
struct Plugged(Mutex<Vec<PluginSeen>>);

impl PluginSource for Plugged {
    fn plugins(&self) -> Vec<PluginSeen> {
        self.0.lock().unwrap().clone()
    }
}

fn plugin(name: &str, held: Option<&str>, failing: Option<&str>) -> PluginSeen {
    PluginSeen {
        name: name.into(),
        held: held.map(Into::into),
        failing: failing.map(Into::into),
        said: "1.0.0, enabled".into(),
    }
}

#[tokio::test]
async fn a_plugin_that_fails_and_one_held_are_told_apart() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let none = monitor.check().await.unwrap();
    assert!(!none.checks.iter().any(|c| c.subject.starts_with("plugin ")));

    let mut stopped = plugin("stopped", None, None);
    stopped.said = "1.0.0, disabled".into();
    let monitor = monitor.with_plugins(Arc::new(Plugged(Mutex::new(vec![
        plugin("fine", None, None),
        stopped,
        plugin("down", None, Some("the plugin down stopped (exit code 1)")),
        plugin("held", Some("its key is revoked"), None),
        plugin("both", Some("its key is revoked"), Some("exit code 1")),
    ]))));
    let report = monitor.check().await.unwrap();
    let of = |name: &str| {
        let c = found(&report, &format!("plugin {name}"));
        assert_eq!((c.fault, c.app), (Fault::Process, None), "{name}");
        (c.level, c.symptom, c.message.as_str())
    };
    assert_eq!(of("fine"), (Level::Ok, None, "1.0.0, enabled"));
    // As the person who disabled it wants it.
    assert_eq!(of("stopped"), (Level::Ok, None, "1.0.0, disabled"));
    assert_eq!(
        of("down"),
        (
            Level::Warning,
            Some(Symptom::PluginDown),
            "the plugin down stopped (exit code 1)"
        )
    );
    let held = (
        Level::Warning,
        Some(Symptom::PluginHeld),
        "does not run until a person decides: its key is revoked",
    );
    assert_eq!(of("held"), held);
    assert_eq!(of("both"), held);
}

#[tokio::test]
async fn a_plugin_that_keeps_failing_is_said_once() {
    // The alert may go through the very plugin that fails: said at each
    // check, it would make it run, and fail, without end.
    let w = world().await;
    let source = Arc::new(Plugged(Mutex::default()));
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    )
    .with_plugins(source.clone());
    let said = || {
        let events = w.bus.history(&Filter::all().kind("alert")).into_iter();
        events
            .filter_map(|e| match &e.kind {
                EventKind::Alert { severity, message } if message.starts_with("plugin ") => {
                    Some((*severity, message.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for turn in 1..=3 {
        // Another reason each time, as an error that tells the time would.
        let why = format!("failed {turn} time(s)");
        *source.0.lock().unwrap() = vec![plugin("pager", None, Some(&why))];
        monitor.watch().await.unwrap();
    }
    let failed = (
        Severity::Warning,
        "plugin pager: failed 1 time(s)".to_owned(),
    );
    assert_eq!(said(), std::slice::from_ref(&failed));
    *source.0.lock().unwrap() = vec![plugin("pager", None, None)];
    monitor.watch().await.unwrap();
    monitor.watch().await.unwrap();
    let fine = (Severity::Info, "plugin pager: 1.0.0, enabled".to_owned());
    assert_eq!(said(), [failed, fine]);
}

#[tokio::test]
async fn what_is_kept_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let database = Arc::new(Database::open(o).unwrap());
    migrations::migrate(&database).await.unwrap();
    let clock = Arc::new(ManualClock::default());
    let stores = Stores::new(Arc::clone(&database), clock.clone());
    let app = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let build = stores.builds().create(app, &"1".repeat(40)).await.unwrap();
    stores.builds().start(build.id).await.unwrap();
    let made = dir.path().join("made");
    std::fs::create_dir_all(&made).unwrap();
    std::fs::write(made.join("server"), "one").unwrap();
    let artifacts = hostrix_artifacts::ArtifactStore::new(dir.path().join("kept"), clock.clone());
    let kept = artifacts
        .adopt(
            app,
            build.id,
            &made,
            ExecutionMode::Native,
            Some("./server".into()),
        )
        .await
        .unwrap();
    let files = artifacts.files(&kept);
    let stored = Artifact {
        build: build.id,
        location: files.display().to_string(),
        sha256: kept.sha256.clone(),
        mode: ExecutionMode::Native,
        start_command: kept.start_command.clone(),
    };
    stores.builds().finish(build.id, Ok(&stored)).await.unwrap();
    let production = stores.environments().production(app).await.unwrap();
    let config = serde_json::json!({
        "schema": 1, "artifact": stored, "mode": "native", "mode_decided_by": "server",
        "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 1,
        "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
        "env": {}, "secrets": [], "volumes": [], "commit": "1".repeat(40), "branch": "main"
    });
    let release = stores
        .releases()
        .create(production.id, build.id, &config)
        .await
        .unwrap();
    stores
        .environments()
        .set_current_release(production.id, release.id)
        .await
        .unwrap();
    let bus = EventBus::new(64, 100);
    let instances = Instances::new(MemoryRuntime::new(), bus.clone(), clock.clone());
    let audit_copy =
        hostrix_database::audit::archive::AuditArchive::new(dir.path().join("backups/audit"));
    for action in ["app.create", "app.deploy"] {
        stores
            .audit()
            .record(hostrix_database::audit::NewEntry::new(
                hostrix_database::audit::Actor::System("test".into()),
                action,
            ))
            .await
            .unwrap();
    }
    audit_copy.sync(stores.audit()).await.unwrap();
    let monitor = Monitor::new(stores.clone(), instances, bus, clock).with_integrity(Integrity {
        database,
        stores: stores.clone(),
        artifacts: artifacts.clone(),
        audit_copy: Some(audit_copy.clone()),
    });
    let report = monitor.check().await.unwrap();
    assert!(
        !report.checks.iter().any(|c| c.subject == "integrity"),
        "not read yet"
    );
    monitor.read_again().await;
    let report = monitor.check().await.unwrap();
    assert_eq!(
        level_of(&report, "integrity"),
        Level::Ok,
        "{:?}",
        found(&report, "integrity")
    );

    // A file of the release running changes.
    let server = files.join("server");
    std::fs::remove_file(&server).unwrap();
    std::fs::write(&server, "two").unwrap();
    // Nobody wrote it: the disk goes bad.
    let long_ago = std::time::SystemTime::UNIX_EPOCH;
    let written = std::fs::File::options().write(true).open(&server);
    written.unwrap().set_modified(long_ago).unwrap();
    monitor.read_again().await;
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "integrity"), Level::Ok, "the server is");
    let artifact = found(&report, "artifact shop");
    assert_eq!(artifact.level, Level::Critical);
    assert_eq!(artifact.fault, Fault::Corruption);
    assert_eq!(artifact.symptom, Some(Symptom::ArtifactDamaged));
    assert_eq!(artifact.app, Some(app));
    assert!(
        artifact.message.contains("v1 (production)"),
        "{}",
        artifact.message
    );

    // The copy of the audit log kept apart no longer says what the log
    // says: one of the two was changed.
    let file = audit_copy.files().unwrap()[0].clone();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.is_empty(), "something was copied");
    let cut: String = text.lines().skip(1).map(|l| format!("{l}\n")).collect();
    std::fs::write(&file, cut).unwrap();
    monitor.read_again().await;
    let report = monitor.check().await.unwrap();
    let integrity = found(&report, "integrity");
    assert_eq!(integrity.level, Level::Critical);
    assert_eq!(integrity.symptom, Some(Symptom::AuditBroken));
    assert!(
        integrity
            .message
            .contains("the copy of the audit log is broken"),
        "{}",
        integrity.message
    );
}

/// A server short of everything, sampled every 15 seconds, as a real one, for a quarter
/// of an hour.
struct Loaded(i64);

impl hostrix_metrics::Probe for Loaded {
    fn host(&mut self, _data: &std::path::Path) -> hostrix_metrics::HostSample {
        self.0 += 1;
        hostrix_metrics::HostSample {
            at: Utc::now() - chrono::Duration::seconds(15 * (60 - self.0)),
            cpu_percent: 99.0,
            load: [0.0; 3],
            memory_used: 96,
            memory_total: 100,
            swap_used: 0,
            swap_total: 0,
            disk_used: 92,
            disk_total: 100,
            net_rx_per_sec: 0,
            net_tx_per_sec: 0,
        }
    }

    fn processes(
        &mut self,
        _pids: &[u32],
    ) -> std::collections::HashMap<u32, hostrix_metrics::ProcessUse> {
        Default::default()
    }
}

#[tokio::test]
async fn a_load_is_said_only_once_it_lasts_and_the_disk_at_once() {
    let w = world().await;
    let metrics = Arc::new(hostrix_metrics::Metrics::new(
        Box::new(Loaded(0)),
        w.instances.clone(),
        None,
        None,
        "/",
    ));
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    )
    .with_metrics(Arc::clone(&metrics))
    // A rule a person added, and one that does not hold.
    .with_rules(vec![
        rules::Rule::new("busy", "server", "cpu_percent", 90, 5, "critical").unwrap(),
        rules::Rule::new("swamped", "server", "memory_percent", 99, 5, "warning").unwrap(),
    ]);
    metrics.sample().await;
    metrics.sample().await;
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "disk"), Level::Warning);
    assert!(
        !report.checks.iter().any(|c| c.subject.starts_with("rule ")),
        "nor of a rule over five minutes"
    );
    assert!(
        !report
            .checks
            .iter()
            .any(|c| ["memory", "processors"].contains(&c.subject.as_str())),
        "two samples say nothing of what lasts"
    );
    for _ in 2..60 {
        metrics.sample().await;
    }
    let report = monitor.check().await.unwrap();
    assert_eq!(level_of(&report, "memory"), Level::Critical);
    assert_eq!(found(&report, "memory").fault, Fault::Memory);
    assert_eq!(
        level_of(&report, "processors"),
        Level::Warning,
        "busy, not broken"
    );
    // The rule holds, as serious as the person said; the other does not.
    let busy = found(&report, "rule busy");
    assert_eq!((busy.level, busy.fault), (Level::Critical, Fault::Cpu));
    assert_eq!(busy.symptom, Some(Symptom::RuleHeld));
    assert_eq!(level_of(&report, "rule swamped"), Level::Ok);
    // Watching says it once, as any alert.
    monitor.watch().await.unwrap();
    monitor.watch().await.unwrap();
    let said: Vec<String> = w
        .bus
        .history(&Filter::all().kind("alert"))
        .into_iter()
        .filter_map(|e| match &e.kind {
            EventKind::Alert {
                severity: Severity::Critical,
                message,
            } if message.starts_with("rule busy: ") => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        said,
        [
            "rule busy: the processors stayed at 99 % or more over the last 5 minute(s) (the rule says 90 %)"
        ]
    );
}

#[tokio::test]
async fn a_check_says_since_when() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let began = w.clock.now();
    monitor.watch().await.unwrap();
    w.clock.advance(Duration::from_secs(120));
    let report = monitor.watch().await.unwrap();
    assert_eq!(found(&report, "app shop").since, began, "still down");
    start(&w).await;
    start(&w).await;
    let report = monitor.watch().await.unwrap();
    assert_eq!(
        found(&report, "app shop").since,
        w.clock.now(),
        "fine again"
    );
}

#[tokio::test]
async fn an_application_in_quarantine_waits_for_a_person() {
    let w = world().await;
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    );
    let mut reports = monitor.reports();
    w.stores
        .apps()
        .quarantine(w.app, "it crashes in a loop")
        .await
        .unwrap();
    monitor.watch().await.unwrap();
    let report = reports.borrow_and_update().clone().unwrap();
    let shop = found(&report, "app shop");
    assert_eq!(shop.symptom, Some(Symptom::Quarantined));
    assert_eq!(shop.level, Level::Critical);
    assert!(
        shop.message.contains("it crashes in a loop"),
        "{}",
        shop.message
    );
    assert!(w.stores.apps().end_quarantine(w.app).await.unwrap());
    assert!(!w.stores.apps().end_quarantine(w.app).await.unwrap());
    let report = monitor.check().await.unwrap();
    assert_eq!(found(&report, "app shop").symptom, Some(Symptom::Stopped));
}

#[tokio::test]
async fn the_backups_of_an_application_are_checked_as_its_policy_says() {
    use hostrix_backup::{AppBackups, BackupKey, Backups, Destination, DirectoryTarget};

    let w = world().await;
    let dir = tempfile::tempdir().unwrap();
    let storage = hostrix_storage::Storage::new(dir.path().join("volumes"), 1 << 30);
    let server = Backups::new(
        hostrix_snapshot::Snapshots::new(
            dir.path().join("snapshots"),
            storage.clone(),
            Arc::new(hostrix_snapshot::NoFreezer),
        ),
        Vec::new(),
        BackupKey::from_bytes([9; 32]),
        dir.path().join("work"),
        1,
        w.bus.clone(),
        w.clock.clone(),
    );
    // One where a file stands instead of the folder: nothing goes there.
    std::fs::write(dir.path().join("broken"), "").unwrap();
    let to = |name: &str| Destination {
        name: name.into(),
        target: Arc::new(DirectoryTarget::new(dir.path().join(name))),
    };
    let own = AppBackups::new(&server, vec![to("near"), to("broken")], w.stores.clone());
    let monitor = Monitor::new(
        w.stores.clone(),
        w.instances.clone(),
        w.bus.clone(),
        w.clock.clone(),
    )
    .with_app_backups(own.clone());
    let seen = async || {
        let report = monitor.check().await.unwrap();
        report
            .checks
            .into_iter()
            .find(|c| c.subject == "backups of shop")
    };
    assert_eq!(seen().await, None, "no policy, nothing to judge");

    let volume = storage.ensure(w.app, "data").unwrap();
    std::fs::write(volume.join("orders"), "order 1").unwrap();
    let follow = async |destination: &str| {
        let mut policy = w.stores.backups().policy(w.app).await.unwrap();
        policy.enabled = true;
        policy.every_hours = 1;
        policy.destinations = destination.into();
        w.stores.backups().set_policy(policy).await.unwrap();
    };
    follow("near").await;
    assert_eq!(
        seen().await.unwrap().level,
        Level::Ok,
        "the first is to come"
    );
    w.clock.advance(Duration::from_secs(3 * 3600));
    let late = seen().await.unwrap();
    assert_eq!(
        (late.level, late.symptom, late.app),
        (Level::Critical, Some(Symptom::BackupLate), Some(w.app))
    );
    own.run(w.app).await.unwrap();
    assert_eq!(seen().await.unwrap().level, Level::Ok);
    // One that does not restore, of the application then of the server.
    let kept = w.stores.backups().of(w.app).await.unwrap().remove(0).name;
    let file = dir.path().join("near").join(&kept);
    let whole = std::fs::read(&file).unwrap();
    std::fs::write(&file, "gone bad").unwrap();
    let check = own.check(&kept, "near").await.unwrap();
    let broken = seen().await.unwrap();
    assert_eq!(
        (broken.level, broken.symptom),
        (Level::Critical, Some(Symptom::BackupBroken))
    );
    assert!(broken.message.contains(&kept), "{}", broken.message);
    w.stores
        .backups()
        .note_check(hostrix_database::models::BackupCheck { app: None, ..check })
        .await
        .unwrap();
    let report = monitor.check().await.unwrap();
    assert_eq!(
        found(&report, "backups").symptom,
        Some(Symptom::BackupBroken)
    );
    std::fs::write(&file, whole).unwrap();
    own.check(&kept, "near").await.unwrap();
    assert_eq!(seen().await.unwrap().level, Level::Ok);
    // Its objectives: what would be lost, then how long it took.
    let recovery = async || {
        let report = monitor.check().await.unwrap();
        report
            .checks
            .into_iter()
            .find(|c| c.subject == "recovery of shop")
    };
    assert_eq!(recovery().await, None, "no objective, nothing to judge");
    let goals = async |rpo, rto| {
        w.stores
            .backups()
            .set_objective(w.app, Some(rpo), Some(rto))
            .await
            .unwrap();
    };
    goals(2, 10).await;
    assert_eq!(recovery().await.unwrap().level, Level::Ok);
    w.clock.advance(Duration::from_secs(3 * 3600));
    let over = recovery().await.unwrap();
    assert_eq!(
        (over.level, over.symptom, over.app),
        (Level::Critical, Some(Symptom::BackupLate), Some(w.app))
    );
    assert_eq!(over.message, "3 h of data would be lost, 2 h may be");
    own.run(w.app).await.unwrap();
    let mut slow = own.check(&kept, "near").await.unwrap();
    slow.took_secs = 601;
    w.clock.advance(Duration::from_secs(1));
    slow.checked_at = w.clock.now();
    w.stores.backups().note_check(slow).await.unwrap();
    let over = recovery().await.unwrap();
    assert_eq!((over.level, over.symptom), (Level::Warning, None));
    assert_eq!(
        over.message,
        "the last restore took 11 min, 10 min may pass"
    );
    goals(0, 0).await;
    assert_eq!(recovery().await, None);
    // Not everywhere, then nowhere.
    follow("").await;
    own.run(w.app).await.unwrap();
    let partial = seen().await.unwrap();
    assert_eq!((partial.level, partial.symptom), (Level::Warning, None));
    assert!(
        partial.message.contains("not to broken"),
        "{}",
        partial.message
    );
    follow("broken").await;
    w.clock.advance(Duration::from_secs(60));
    own.run(w.app).await.unwrap_err();
    let failed = seen().await.unwrap();
    assert_eq!(
        (failed.level, failed.symptom),
        (Level::Critical, Some(Symptom::BackupFailed))
    );
}
