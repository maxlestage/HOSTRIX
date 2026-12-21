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
    assert_eq!(shop.message, "v1: 1 instance(s) unhealthy");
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
