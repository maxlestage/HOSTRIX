use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use hostrix_artifacts::ArtifactStore;
use hostrix_buildpacks::Toolbox;
use hostrix_container::{ContainerEngine, ContainerSpec, MemoryEngine};
use hostrix_contracts::model::{InstanceSpec, InstanceState};
use hostrix_contracts::ports::{Left, NullLogs, Runtime};
use hostrix_core::clock::{Clock, SystemClock};
use hostrix_database::models::Trigger;
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_events::{EventBus, Filter};
use hostrix_git::testing::{Origin, origin};
use hostrix_native::NativeRuntime;
use hostrix_native::systemd::{SystemdRuntime, UnitHost};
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
    started: Mutex<Vec<Instances>>,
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
        self.boot_with(ports, Arc::new(self.processes()))
    }

    fn processes(&self) -> NativeRuntime {
        NativeRuntime::new(self.dir.path().join("instance-logs"), Arc::new(SystemClock))
    }

    fn boot_with(
        &self,
        ports: std::ops::RangeInclusive<u16>,
        native: Arc<dyn Runtime>,
    ) -> (Deployer, Arc<EventBus>, Instances) {
        let root = self.dir.path();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let bus = EventBus::new(256, 1000);
        let instances = Instances::new(native, bus.clone(), Arc::clone(&clock));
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
            registries: None,
            sent: hostrix_artifacts::sent::Sent::new(ArtifactStore::new(
                root.join("sent"),
                Arc::new(SystemClock),
            )),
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

/// The systemd of the server: what it runs outlives hostrixd.
#[derive(Debug)]
struct Services {
    processes: NativeRuntime,
    units: Mutex<BTreeMap<InstanceId, InstanceSpec>>,
    /// Those of a version that said nothing of them in their unit.
    silent: Mutex<Vec<InstanceId>>,
    /// Whether what makes them is of a version that cannot say which are left.
    old: std::sync::atomic::AtomicBool,
}

impl Services {
    fn running(&self) -> Vec<InstanceId> {
        self.units.lock().unwrap().keys().copied().collect()
    }
}

#[async_trait::async_trait]
impl UnitHost for Services {
    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        self.processes.start(spec, &NullLogs).await?;
        (self.units.lock().unwrap()).insert(spec.instance, spec.clone());
        Ok(())
    }

    async fn stop(&self, instance: InstanceId) -> HostrixResult<()> {
        if self.units.lock().unwrap().remove(&instance).is_some() {
            self.processes.stop(instance, 5).await?;
        }
        Ok(())
    }

    async fn show(&self, instance: InstanceId) -> HostrixResult<String> {
        let known = self.units.lock().unwrap().contains_key(&instance);
        let alive = known && self.processes.status(instance).await?.state.is_alive();
        Ok(format!(
            "ActiveState={}\nMainPID=0\n",
            if alive { "active" } else { "inactive" }
        ))
    }

    async fn left(&self) -> HostrixResult<Vec<Left>> {
        if self.old.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(hostrix_core::HostrixError::invalid("not a request"));
        }
        let silent = self.silent.lock().unwrap().clone();
        let said = |spec: &InstanceSpec| !silent.contains(&spec.instance);
        Ok((self.units.lock().unwrap().values())
            .map(|spec| Left {
                instance: spec.instance,
                mode: spec.artifact.mode,
                app: said(spec).then_some(spec.app),
                release: said(spec).then_some(spec.release),
                port: said(spec).then_some(spec.port),
                process: spec.process().map(str::to_owned),
            })
            .collect())
    }

    async fn runs(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        let written = self.units.lock().unwrap().get(&spec.instance).cloned();
        let same = written.is_some_and(|w| (w.release, w.port) == (spec.release, spec.port));
        Ok(same
            && self
                .show(spec.instance)
                .await?
                .contains("ActiveState=active"))
    }
}

/// The background processes that are services do not stop either; what is no
/// longer wanted of them does.
#[tokio::test]
async fn background_processes_that_never_stopped_are_taken_back() {
    let mut server = Server::new().await;
    server.origin.commit(
        "hostrix.toml",
        &format!("{MANIFEST}\n[workers.queue]\ncommand = \"exec sleep 600\"\ninstances = 2\n"),
    );
    let commit = server.origin.commits.last().unwrap().clone();
    let services = Arc::new(Services {
        processes: server.processes(),
        units: Mutex::default(),
        silent: Mutex::default(),
        old: false.into(),
    });
    let systemd = || {
        Arc::new(SystemdRuntime::new(services.clone(), Arc::new(SystemClock))) as Arc<dyn Runtime>
    };
    let (before, _, _) = server.boot_with(32_350..=32_369, systemd());
    let app = server.app("shop").await;
    before.deploy(app, &commit, Trigger::Manual).await.unwrap();
    let ids = |deployer: &Deployer| {
        let all = deployer.node.instances_of(app).into_iter();
        let mut ids: Vec<_> = all.map(|one| (one.process, one.id)).collect();
        ids.sort();
        ids
    };
    let known = ids(&before);
    let processes: Vec<Option<&str>> = known.iter().map(|(p, _)| p.as_deref()).collect();
    assert_eq!(processes, [None, Some("queue"), Some("queue")]);
    // One of them dies while hostrixd is away.
    services.processes.stop(known[2].1, 5).await.unwrap();
    drop(before);

    let (after, _, _) = server.boot_with(32_350..=32_369, systemd());
    after.node.look_for_left().await.unwrap();
    after.restore(app).await.unwrap().unwrap();
    let now = ids(&after);
    assert_eq!(now.len(), 3);
    assert_eq!(now[0], known[0]);
    assert!(now.contains(&known[1]), "{now:?} after {known:?}");
    assert!(!now.contains(&known[2]));
    assert_eq!(services.running().len(), 3, "none runs twice");
    after.retire_app(app).await.unwrap();
    assert!(services.running().is_empty());
}

/// hostrixd restarts, or is updated: the applications that are services of
/// their own never stop, and none runs twice.
#[tokio::test]
async fn services_that_never_stopped_are_taken_back() {
    let server = Server::new().await;
    let commit = server.origin.commits.last().unwrap().clone();
    let services = Arc::new(Services {
        processes: server.processes(),
        units: Mutex::default(),
        silent: Mutex::default(),
        old: false.into(),
    });
    let systemd = || {
        Arc::new(SystemdRuntime::new(services.clone(), Arc::new(SystemClock))) as Arc<dyn Runtime>
    };
    let (before, _, _) = server.boot_with(32_250..=32_269, systemd());
    let mut apps = Vec::new();
    for name in ["shop", "blog", "stuck", "older", "gone"] {
        let app = server.app(name).await;
        before.deploy(app, &commit, Trigger::Manual).await.unwrap();
        apps.push((app, before.node.instances_of(app)[0].clone()));
    }
    let [shop, blog, stuck, older, gone] = <[_; 5]>::try_from(apps).unwrap();
    // While hostrixd is away: one dies; one is to stay stopped; one was
    // written by a version before; the last is deleted.
    services.processes.stop(blog.1.id, 5).await.unwrap();
    (server.stores.apps())
        .quarantine(stuck.0, "it crashes")
        .await
        .unwrap();
    services.silent.lock().unwrap().push(older.1.id);
    server.stores.apps().delete(gone.0).await.unwrap();
    drop(before);

    let (after, _, _) = server.boot_with(32_250..=32_269, systemd());
    let report = recover(&after).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!((report.restored.len(), report.idle), (3, 1));
    assert_eq!(
        report.orphans_removed, 2,
        "the deleted one, and the unknown"
    );

    let now = |app| after.node.instances_of(app);
    // The same one, where it was, healthy; and stopped as any other.
    let kept = &now(shop.0)[0];
    assert_eq!((kept.id, kept.port), (shop.1.id, shop.1.port));
    assert_eq!(kept.status.state, InstanceState::Running);
    assert!(get(kept.port, "/built.txt").await.contains("built from 1"));
    for (app, before) in [&blog, &older] {
        assert_ne!(now(*app)[0].id, before.id);
        assert_eq!(now(*app)[0].status.state, InstanceState::Running);
    }
    assert!(now(stuck.0).is_empty());
    // None twice, none that nothing knows.
    let mut known: Vec<InstanceId> = after.node.all_instances().iter().map(|i| i.id).collect();
    known.sort();
    assert_eq!((services.running(), known.len()), (known.clone(), 3));
    assert!(after.node.left().is_empty());

    // Updated, hostrixd is there before the agent: started again beside, those
    // before are stopped as soon as they are known.
    drop(after);
    let asked = &services.old;
    asked.store(true, std::sync::atomic::Ordering::Relaxed);
    let (last, _, _) = server.boot_with(32_250..=32_269, systemd());
    let report = recover(&last).await.unwrap();
    assert_eq!((report.restored.len(), report.orphans_removed), (3, 0));
    assert_eq!(services.running().len(), 6);
    asked.store(false, std::sync::atomic::Ordering::Relaxed);
    tokio::time::pause();
    tokio::time::sleep(ASKED_EVERY * 2).await;
    tokio::time::resume();
    for _ in 0..100 {
        if services.running().len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let known: Vec<InstanceId> = last.node.all_instances().iter().map(|i| i.id).collect();
    let running = services.running();
    assert_eq!(running.len(), 3);
    assert!(running.iter().all(|one| known.contains(one)));

    for instance in known {
        last.node.retire(instance, Duration::from_secs(5)).await;
    }
    assert!(services.running().is_empty());
}
