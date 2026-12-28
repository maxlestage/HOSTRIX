use std::collections::BTreeMap;
use std::time::Duration;

use hostrix_artifacts::ArtifactStore;
use hostrix_buildpacks::Toolbox;
use hostrix_container::{ContainerEngine, ContainerSpec, MemoryEngine};
use hostrix_contracts::model::InstanceState;
use hostrix_core::clock::{Clock, SystemClock};
use hostrix_database::models::Trigger;
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_events::{EventBus, Filter};
use hostrix_git::testing::{Origin, origin};
use hostrix_native::NativeRuntime;
use hostrix_process::Ports;
use hostrix_repository::RepositoryCache;
use hostrix_runtime::Instances;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::*;

const MANIFEST: &str = r#"
[app]
stack = "python"
[build]
command = "echo \"built from $(cat VERSION)\" > built.txt"
[run]
command = "exec python3 -m http.server \"$PORT\" --bind 127.0.0.1"
[health]
path = "/built.txt"
grace_secs = 30
interval_secs = 1
timeout_secs = 1
"#;

fn python_server() -> hostrix_dependency::Capabilities {
    hostrix_dependency::Capabilities {
        engine: None,
        cgroups_v2: true,
        runtimes: [(
            hostrix_dependency::Runtime::Python,
            hostrix_dependency::Version::new(3, 13, 0),
        )]
        .into(),
    }
}

/// A server: its folders and database outlive `hostrixd`, its processes
/// and memory do not.
struct Server {
    dir: tempfile::TempDir,
    stores: Stores,
    engine: Arc<MemoryEngine>,
    origin: Origin,
    /// What each run of `hostrixd` started.
    started: std::sync::Mutex<Vec<Instances>>,
}

/// Nothing outlives the test: left behind, its processes would hold the
/// ports of the next run.
impl Drop for Server {
    fn drop(&mut self) {
        for instance in self.started.lock().unwrap().iter().flat_map(Instances::all) {
            if let Some(Ok(pid)) = instance.status.handle.map(|h| h.parse())
                && instance.status.state.is_alive()
            {
                let _ = hostrix_process::signal_group(pid, hostrix_process::Signal::Kill);
            }
        }
    }
}

impl Server {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        options.sync = false;
        let db = Database::open(options).unwrap();
        migrations::migrate(&db).await.unwrap();
        let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
        let mut origin = origin();
        origin.commit("hostrix.toml", MANIFEST);
        origin.commit("VERSION", "1");
        Server {
            dir,
            stores,
            engine: MemoryEngine::new(),
            origin,
            started: Default::default(),
        }
    }

    /// One run of `hostrixd`: a fresh table of instances and ports.
    fn boot(&self, ports: std::ops::RangeInclusive<u16>) -> (Deployer, Arc<EventBus>, Instances) {
        let root = self.dir.path();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let bus = EventBus::new(256, 1000);
        let native = NativeRuntime::new(root.join("instance-logs"), Arc::clone(&clock));
        let instances = Instances::new(Arc::new(native), bus.clone(), Arc::clone(&clock));
        self.started.lock().unwrap().push(instances.clone());
        let url = self.origin.url.clone();
        let deployer = Deployer {
            stores: self.stores.clone(),
            repositories: RepositoryCache::new(root.join("repos"), Arc::clone(&clock)),
            url_of: Arc::new(move |_repository: &str| url.clone()),
            toolbox: Toolbox::bare(root.join("packaged")),
            workspaces: root.join("workspaces"),
            artifacts: ArtifactStore::new(root.join("artifacts"), Arc::clone(&clock)),
            node: Arc::new(hostrix_deploy::node::LocalNode::new(
                instances.clone(),
                Ports::new(ports).unwrap(),
            )),
            events: bus.clone(),
            clock,
            default_grace: Duration::from_secs(30),
            drain: Duration::from_millis(100),
            probe: Arc::new(hostrix_dependency::choice::FixedProbe(python_server())),
            engine: Some(self.engine.clone()),
            proxy: None,
            turns: Arc::default(),
            secrets: None,
            auto_rollback: true,
            network: None,
            room: None,
            compliance: None,
            min_free_disk_mib: 0,
            caches: Default::default(),
            previews: Default::default(),
            safeguard: None,
            canaries: Default::default(),
            kept_in: Vec::new(),
            activity: Default::default(),
            blue_green: Default::default(),
        };
        (deployer, bus, instances)
    }

    async fn app(&self, name: &str) -> AppId {
        let new = NewApp {
            auto_deploy: true,
            ..NewApp::new(name).repository("acme/shop").branch("main")
        };
        let app = self.stores.apps().create(new).await.unwrap();
        self.stores.apps().give_repository(&app).await.unwrap();
        app.id
    }
}

async fn get(port: u16, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream
        .write_all(format!("GET {path} HTTP/1.0\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    text
}

#[tokio::test]
async fn after_a_reboot_everything_runs_again() {
    let mut server = Server::new().await;
    let shop = server.app("shop").await;
    let blog = server.app("blog").await;
    let gone = server.app("gone").await;
    let empty = server.app("empty").await;

    // Before: three applications deployed (shop twice: v2 runs).
    let (before, _, before_instances) = server.boot(32_200..=32_219);
    let first = server.origin.commits.last().unwrap().clone();
    for app in [shop, blog, gone] {
        before.deploy(app, &first, Trigger::Manual).await.unwrap();
    }
    server.origin.commit("VERSION", "2");
    let second = server.origin.commits.last().unwrap().clone();
    before.deploy(shop, &second, Trigger::Manual).await.unwrap();

    // A build and a deployment were running when the power went off.
    let cut = server.stores.builds().create(shop, &second).await.unwrap();
    server.stores.builds().start(cut.id).await.unwrap();
    let environment = server.stores.environments().production(blog).await.unwrap();
    let half = server
        .stores
        .deployments()
        .create(environment.id, &second, Trigger::Push, None)
        .await
        .unwrap();
    server.stores.deployments().step(half.id, 4).await.unwrap();
    // A container of the run before is still there.
    server.engine.add_image("old");
    let left = server
        .engine
        .create(&ContainerSpec {
            name: "hostrix-shop-old".into(),
            image: "old".into(),
            labels: BTreeMap::from([(hostrix_container::LABEL_APP.to_owned(), shop.to_string())]),
            ..ContainerSpec::default()
        })
        .await
        .unwrap();
    server.engine.start(&left).await.unwrap();
    // What was built for `gone` is lost (a new server).
    let gone_release = server
        .stores
        .environments()
        .production(gone)
        .await
        .unwrap()
        .current_release
        .unwrap();
    let gone_build = server
        .stores
        .releases()
        .get(gone_release)
        .await
        .unwrap()
        .build;
    let artifact = before.artifacts.get(gone, gone_build).await.unwrap();
    std::fs::remove_dir_all(before.artifacts.files(&artifact).parent().unwrap()).unwrap();

    // The reboot: every process is gone, and hostrixd starts afresh.
    for app in [shop, blog, gone] {
        before_instances
            .stop_app(app, Duration::from_secs(5))
            .await
            .unwrap();
    }
    drop(before);
    let (after, bus, after_instances) = server.boot(32_220..=32_239);
    let report = recover(&after).await.unwrap();

    assert_eq!(report.interrupted_builds, 1);
    assert_eq!(report.interrupted_deployments, 1);
    assert_eq!(report.orphans_removed, 1);
    assert_eq!(server.engine.containers(), 0);
    assert_eq!(report.idle, 1, "empty has nothing to run");
    let restored: Vec<(&str, i64, usize)> = report
        .restored
        .iter()
        .map(|r| (r.name.as_str(), r.version, r.instances))
        .collect();
    // `gone` lost what was built (a server restored from a backup): built
    // again from its commit, as a new release.
    assert_eq!(restored, [("blog", 1, 1), ("gone", 2, 1), ("shop", 2, 1)]);
    assert!(report.failed.is_empty(), "{:?}", report.failed);

    // They answer, as they were.
    for (app, version) in [(shop, "2"), (blog, "1"), (gone, "1")] {
        let live: Vec<_> = after
            .node
            .instances_of(app)
            .into_iter()
            .filter(|i| i.status.state == InstanceState::Running)
            .collect();
        assert_eq!(live.len(), 1);
        assert!(
            get(live[0].port, "/built.txt")
                .await
                .contains(&format!("built from {version}"))
        );
    }
    assert!(after.node.instances_of(empty).is_empty());

    // What was cut short says why; the recovery is a deployment of its own.
    let build = server.stores.builds().get(cut.id).await.unwrap();
    assert_eq!(build.error.as_deref(), Some(INTERRUPTED));
    let half = server.stores.deployments().get(half.id).await.unwrap();
    assert_eq!(
        (half.status, half.error.as_deref()),
        (RunStatus::Failed, Some(INTERRUPTED))
    );
    let last = &server.stores.deployments().recent(shop, 1).await.unwrap()[0];
    assert_eq!(
        (last.trigger, last.status),
        (Trigger::Recovery, RunStatus::Succeeded)
    );

    // Nothing failed, so no alert; the whole is audited.
    let alerts = bus.history(&Filter::all().app(gone).kind("alert"));
    assert!(alerts.is_empty(), "{alerts:?}");
    let log = server
        .stores
        .audit()
        .list(&Default::default())
        .await
        .unwrap();
    assert!(log.iter().any(|e| e.action == "system.recovery"));

    assert!(!report.is_empty());
    // Recovering again changes nothing: they already run.
    let again = recover(&after).await.unwrap();
    assert!(again.restored.is_empty());
    assert_eq!(again.idle, 4);
    assert!(again.failed.is_empty());

    for app in [shop, blog, gone] {
        after_instances
            .stop_app(app, Duration::from_secs(5))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_new_installation_has_nothing_to_recover() {
    let server = Server::new().await;
    server.app("shop").await;
    let (deployer, _, _) = server.boot(32_240..=32_249);
    let report = recover(&deployer).await.unwrap();
    assert!(report.is_empty());
    assert_eq!(report.idle, 1);
    let log = server
        .stores
        .audit()
        .list(&Default::default())
        .await
        .unwrap();
    assert!(log.iter().all(|e| e.action != "system.recovery"));
}
