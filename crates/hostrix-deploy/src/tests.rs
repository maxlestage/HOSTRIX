//! The whole path, end to end: a signed GitHub push reaches the API, the
//! application is fetched from a real git repository, analyzed, built,
//! stored, started as a real process, checked, and answers on its local
//! URL. Then a second push replaces it, and a broken one leaves it running.

use std::sync::Arc;
use std::time::Duration;

use hostrix_api::{ApiState, app as api};
use hostrix_contracts::events::EventKind;
use hostrix_contracts::model::InstanceState;
use hostrix_core::clock::SystemClock;
use hostrix_core::id::AppId;
use hostrix_core::secret::Secret;
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_events::{EventBus, Filter, Subscription};
use hostrix_git::testing::{Origin, origin};
use hostrix_native::NativeRuntime;
use paquets::test::TestClient;

use super::*;
use hostrix_process::Ports;
use hostrix_runtime::Instances;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const SECRET: &str = "webhook-secret";

/// The application of the tests: Python's own HTTP server, serving the
/// files of the project once the build wrote `built.txt`.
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

/// A server with Python and no container engine.
fn python_server() -> hostrix_dependency::Capabilities {
    hostrix_dependency::Capabilities {
        engine: None,
        cgroups_v2: true,
        runtimes: [(
            hostrix_dependency::Runtime::Python,
            hostrix_dependency::Version::new(3, 13, 9),
        )]
        .into(),
    }
}

struct World {
    _dir: tempfile::TempDir,
    origin: Origin,
    client: TestClient,
    stores: Stores,
    instances: Instances,
    bus: Arc<EventBus>,
    app: AppId,
    deployer: Deployer,
    _ended: Ended,
}

/// Kills what the instances of a test run when it ends, even on a failure:
/// left behind, they would hold the ports of the next run.
struct Ended(Instances);

impl Drop for Ended {
    fn drop(&mut self) {
        for instance in self.0.all() {
            // The simulated runtimes have no process.
            if let Some(Ok(pid)) = instance.status.handle.map(|h| h.parse())
                && instance.status.state.is_alive()
            {
                let _ = hostrix_process::signal_group(pid, hostrix_process::Signal::Kill);
            }
        }
    }
}

async fn world() -> World {
    world_with(|_, _| {}).await
}

/// A world whose deployer is set up by `setup` before it follows events.
/// A range of ports of its own: worlds of tests running at once must not hand
/// out the same port (a server has one `Ports` for everything). Below 32768:
/// above, Linux takes the ports of the connections going out, and one could hold
/// that of an instance about to start (on a server, the agent sets them aside).
fn fresh_ports() -> Ports {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(29_000);
    let start = NEXT.fetch_add(20, std::sync::atomic::Ordering::Relaxed);
    Ports::new(start..=start + 19).unwrap()
}

/// This machine as the node of a test: `instances` on fresh ports.
fn node_of(
    instances: &Instances,
    supervisor: Option<hostrix_supervisor::Supervisor>,
) -> Arc<dyn hostrix_contracts::node::DataPlane> {
    let node = node::LocalNode::new(instances.clone(), fresh_ports());
    Arc::new(match supervisor {
        Some(supervisor) => node.with_supervisor(supervisor),
        None => node,
    })
}

async fn world_with(setup: impl FnOnce(&mut Deployer, &Instances)) -> World {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut options = DatabaseOptions::new(root.join("db"), root.join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let stores = Stores::new(Arc::new(db), Arc::clone(&clock));
    let app = stores
        .apps()
        .create(NewApp {
            auto_deploy: true,
            ..NewApp::new("shop").repository("acme/shop").branch("main")
        })
        .await
        .unwrap();
    stores.apps().give_repository(&app).await.unwrap();
    let app = app.id;

    let mut origin = origin();
    origin.commit("hostrix.toml", MANIFEST);
    origin.commit("index.html", "<h1>shop</h1>\n");
    origin.commit("tools/requirements.txt", "requests==2.19.1\n");
    origin.commit("VERSION", "1");

    let mut state = ApiState::new(stores.clone());
    state.webhook_secret = Some(Secret::new(SECRET.to_owned()));
    state.rate_limit = (10_000, 10_000);
    let bus = Arc::clone(&state.events);
    let client = TestClient::new(api(state));

    let native = NativeRuntime::new(root.join("instance-logs"), Arc::clone(&clock));
    let instances = Instances::new(Arc::new(native), bus.clone(), Arc::clone(&clock));
    let url = origin.url.clone();
    let mut deployer = Deployer {
        stores: stores.clone(),
        repositories: RepositoryCache::new(root.join("repos"), Arc::clone(&clock)),
        url_of: Arc::new(move |_repository: &str| url.clone()),
        toolbox: Toolbox::bare(root.join("packaged")),
        workspaces: root.join("workspaces"),
        artifacts: ArtifactStore::new(root.join("artifacts"), Arc::clone(&clock)),
        node: node_of(&instances, None),
        events: bus.clone(),
        clock,
        default_grace: Duration::from_secs(30),
        probe: Arc::new(hostrix_dependency::choice::FixedProbe(python_server())),
        engine: None,
        registries: None,
        sent: hostrix_artifacts::sent::Sent::new(ArtifactStore::new(
            root.join("sent"),
            Arc::new(SystemClock),
        )),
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
        drain: std::time::Duration::from_millis(200),
    };
    setup(&mut deployer, &instances);
    deployer.clone().follow(&bus);
    World {
        deployer,
        _ended: Ended(instances.clone()),
        _dir: dir,
        origin,
        client,
        stores,
        instances,
        bus,
        app,
    }
}

/// A push of `commit` to `main` of acme/shop, as GitHub sends it.
async fn push(world: &World, delivery: &str, commit: &str) {
    let body = serde_json::to_vec(&serde_json::json!({
        "ref": "refs/heads/main",
        "before": "0".repeat(40),
        "after": commit,
        "repository": { "full_name": "acme/shop" },
        "pusher": { "name": "max" },
        "head_commit": null
    }))
    .unwrap();
    let signature = hostrix_webhooks::sign(SECRET.as_bytes(), &body);
    let res = world
        .client
        .post("/v1/webhooks/github")
        .header("content-type", "application/json")
        .header("user-agent", "GitHub-Hookshot/044aadd")
        .header("x-github-event", "push")
        .header("x-github-delivery", delivery)
        .header("x-hub-signature-256", &signature)
        .body(body)
        .await;
    assert_eq!(
        res.status().as_u16(),
        202,
        "{}",
        String::from_utf8_lossy(res.bytes())
    );
}

/// Waits for the end of the next deployment: its release, or its error.
async fn outcome(subscription: &mut Subscription) -> Result<ReleaseId, String> {
    let wait = async {
        while let Some(event) = subscription.next().await {
            match &event.kind {
                EventKind::DeploymentSucceeded { release, .. } => return Ok(*release),
                EventKind::DeploymentFailed { error, .. } => return Err(error.clone()),
                _ => {}
            }
        }
        Err("the bus closed".to_owned())
    };
    tokio::time::timeout(Duration::from_secs(120), wait)
        .await
        .expect("no deployment ended")
}

/// The body of `GET path` on the local `port`.
async fn get(port: u16, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

fn live(world: &World) -> Vec<hostrix_runtime::Instance> {
    world
        .instances
        .of_app(world.app)
        .into_iter()
        .filter(|i| i.status.state == InstanceState::Running)
        .collect()
}

#[tokio::test]
async fn a_push_becomes_a_running_application() {
    let mut world = world().await;
    let mut deployments = world.bus.subscribe(Filter::all().app(world.app));
    let first = world.origin.commits.last().unwrap().clone();
    push(&world, "aaaa-0001", &first).await;
    let release = outcome(&mut deployments)
        .await
        .expect("the first deployment");

    // It answers on its local URL, built from the pushed commit.
    let running = live(&world);
    assert_eq!(running.len(), 1);
    let port = running[0].port;
    assert!((29_000..=31_199).contains(&port));
    let page = get(port, "/").await;
    assert!(
        page.starts_with("HTTP/1.0 200") || page.starts_with("HTTP/1.1 200"),
        "{page}"
    );
    assert!(get(port, "/index.html").await.contains("<h1>shop</h1>"));
    // What it is made of is kept.
    let build = world.stores.releases().get(release).await.unwrap().build;
    let parts = hostrix_security::watch::parts_of(&world.stores, build).await;
    let parts = parts.unwrap().unwrap();
    assert_eq!(parts.files, ["tools/requirements.txt"]);
    assert_eq!(parts.parts.first().unwrap().name, "requests");
    assert!(get(port, "/built.txt").await.contains("built from 1"));

    // Everything was recorded.
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_eq!(environment.current_release, Some(release));
    let deployment = &world
        .stores
        .deployments()
        .recent(world.app, 1)
        .await
        .unwrap()[0];
    assert_eq!(deployment.status, RunStatus::Succeeded);
    assert_eq!(deployment.step, 19);
    assert_eq!(deployment.commit, first);
    let build = world
        .stores
        .builds()
        .get(deployment.build.unwrap())
        .await
        .unwrap();
    assert_eq!(build.status, RunStatus::Succeeded);
    assert_eq!(build.artifact_sha256.as_deref().map(str::len), Some(64));

    // A second push replaces it: v2 runs, v1 stopped.
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    push(&world, "aaaa-0002", &second).await;
    let release_2 = outcome(&mut deployments)
        .await
        .expect("the second deployment");
    assert_ne!(release_2, release);
    let running = live(&world);
    assert_eq!(running.len(), 1, "the old instance stopped");
    assert!(
        get(running[0].port, "/built.txt")
            .await
            .contains("built from 2")
    );
    let v2 = world.stores.releases().get(release_2).await.unwrap();
    assert_eq!(v2.version, 2);

    // A broken push fails, and the application keeps running as it was.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace("command = \"echo", "command = \"exit 7; echo"),
    );
    let broken = world.origin.commits.last().unwrap().clone();
    push(&world, "aaaa-0003", &broken).await;
    let error = outcome(&mut deployments)
        .await
        .expect_err("the build fails");
    assert!(error.contains("exit code 7"), "{error}");
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert!(
        get(running[0].port, "/built.txt")
            .await
            .contains("built from 2"),
        "v2 still answers"
    );
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_eq!(environment.current_release, Some(release_2));

    // The 19 steps were published, in order, each starting then ending.
    let history = world
        .bus
        .history(&Filter::all().app(world.app).kind("deployment_step"));
    let first_run: Vec<(u8, StepStatus)> = history
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::DeploymentStep { step, status, .. } => Some((*step, *status)),
            _ => None,
        })
        .take(38)
        .collect();
    let skipped = [6, 8, 15, 16];
    let expected: Vec<(u8, StepStatus)> = (1..=19)
        .flat_map(|n| {
            let end = if skipped.contains(&n) {
                StepStatus::Skipped
            } else {
                StepStatus::Succeeded
            };
            [(n, StepStatus::Running), (n, end)]
        })
        .collect();
    assert_eq!(first_run, expected);
    let notes: Vec<String> = history
        .iter()
        .take(38)
        .filter_map(|e| match &e.kind {
            EventKind::DeploymentStep {
                status: StepStatus::Skipped,
                note,
                ..
            } => note.clone(),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|n| n.contains("runtimes of the server")),
        "{notes:?}"
    );
    assert!(
        notes.iter().any(|n| n.contains("no proxy yet")),
        "{notes:?}"
    );
    assert!(
        history.iter().all(|e| match &e.kind {
            EventKind::DeploymentStep {
                status: StepStatus::Running,
                duration_ms,
                ..
            } => duration_ms.is_none(),
            EventKind::DeploymentStep { duration_ms, .. } => duration_ms.is_some(),
            _ => true,
        }),
        "every step that ends says how long it took"
    );

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

mod modes {
    use hostrix_container::{ContainerRuntime, MemoryEngine};
    use hostrix_contracts::model::ExecutionMode;
    use hostrix_dependency::choice::{Engine, FixedProbe};
    use hostrix_dependency::{Capabilities, Runtime, Version};

    use super::*;
    use crate::mode::{Decider, select};

    fn server(engine: bool, python: bool) -> Capabilities {
        Capabilities {
            engine: engine.then(|| Engine {
                name: "docker".into(),
                version: Version::new(28, 1, 1),
            }),
            cgroups_v2: true,
            runtimes: if python {
                [(Runtime::Python, Version::new(3, 13, 9))].into()
            } else {
                Default::default()
            },
        }
    }

    fn plan_of(
        files: &[(&str, &str)],
    ) -> (
        tempfile::TempDir,
        Plan,
        Vec<hostrix_dependency::RuntimeRequest>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in files {
            std::fs::write(dir.path().join(path), content).unwrap();
        }
        let plan = hostrix_manifest::plan_for(dir.path()).unwrap();
        let requests = hostrix_dependency::requests(dir.path(), plan.stack).unwrap();
        (dir, plan, requests)
    }

    const APP: (&str, &str) = (
        "hostrix.toml",
        "[app]\nstack = \"python\"\n[run]\ncommand = \"python3 app.py\"\n",
    );

    #[test]
    fn what_the_server_lacks_is_in_a_container() {
        let (_d, plan, requests) = plan_of(&[APP, ("requirements.txt", "pytesseract\n")]);
        let lacking = ["tesseract-ocr".to_owned()];
        let choose = |plan: &Plan, engine, lacking: &[String]| {
            let server = server(engine, true);
            select(None, plan, false, &requests, &server, lacking, |_| {
                Err(None)
            })
        };
        let chosen = choose(&plan, true, &[]).unwrap();
        assert_eq!(chosen.mode, ExecutionMode::Native);

        let chosen = choose(&plan, true, &lacking).unwrap();
        assert_eq!(chosen.mode, ExecutionMode::Container);
        assert!(chosen.base_image.is_some());
        let why = chosen.reasons.last().unwrap();
        assert!(
            why.contains("tesseract-ocr (pytesseract in the packages of Python)"),
            "{why}"
        );

        // It is only thought to need it.
        let chosen = choose(&plan, false, &lacking).unwrap();
        assert_eq!(chosen.mode, ExecutionMode::Native);
        let why = chosen.reasons.last().unwrap();
        assert!(why.contains("`apt-get install tesseract-ocr`"), "{why}");

        // Its processes are on the other servers.
        let mut spread = plan.clone();
        spread.placement.nodes = true;
        let chosen = choose(&spread, true, &lacking).unwrap();
        assert_eq!(chosen.mode, ExecutionMode::Native);

        // It says it needs it.
        let (_d, asked, _) = plan_of(&[APP, ("Aptfile", "tesseract-ocr\n")]);
        let error = choose(&asked, false, &lacking).unwrap_err().to_string();
        assert!(error.contains("`apt-get install tesseract-ocr`"), "{error}");
        assert!(choose(&asked, true, &lacking).is_ok());
    }

    #[test]
    fn the_first_that_speaks_decides() {
        let (_d, plan, requests) = plan_of(&[APP]);
        let none = |_: &_| Err(None);
        let chosen = select(
            None,
            &plan,
            false,
            &requests,
            &server(true, true),
            &[],
            none,
        )
        .unwrap();
        assert_eq!(
            (chosen.mode, chosen.decided_by),
            (ExecutionMode::Native, Decider::Server)
        );
        assert!(
            chosen
                .reasons
                .iter()
                .any(|r| r.contains("python 3.13.9 is on the server"))
        );

        let chosen = select(
            None,
            &plan,
            false,
            &requests,
            &server(true, false),
            &[],
            none,
        )
        .unwrap();
        assert_eq!(
            (chosen.mode, chosen.decided_by),
            (ExecutionMode::Container, Decider::Server)
        );
        assert_eq!(
            chosen.base_image.as_deref(),
            Some("docker.io/library/python:latest")
        );

        let chosen = select(None, &plan, true, &requests, &server(true, true), &[], none).unwrap();
        assert_eq!(
            (chosen.mode, chosen.decided_by),
            (ExecutionMode::Container, Decider::Project)
        );

        let chosen = select(
            Some(ExecutionMode::Native),
            &plan,
            true,
            &requests,
            &server(true, true),
            &[],
            none,
        )
        .unwrap();
        assert_eq!(
            (chosen.mode, chosen.decided_by),
            (ExecutionMode::Native, Decider::Dashboard)
        );
        assert_eq!(chosen.reasons[0], "native chosen in the dashboard");

        let (_d, plan, requests) = plan_of(&[(
            "hostrix.toml",
            "[app]\nstack = \"python\"\nmode = \"container\"\n[run]\ncommand = \"python3 app.py\"\n",
        )]);
        let chosen = select(
            None,
            &plan,
            false,
            &requests,
            &server(true, true),
            &[],
            none,
        )
        .unwrap();
        assert_eq!(
            (chosen.mode, chosen.decided_by),
            (ExecutionMode::Container, Decider::Manifest)
        );

        let error = select(
            None,
            &plan,
            false,
            &requests,
            &server(false, true),
            &[],
            none,
        )
        .unwrap_err();
        assert!(error.to_string().contains("no container engine"), "{error}");
        let (_d, plan, requests) = plan_of(&[APP]);
        let error = select(
            None,
            &plan,
            false,
            &requests,
            &server(false, false),
            &[],
            none,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("no container engine"),
            "nothing can run it: {error}"
        );
    }

    /// A deployer with a simulated container engine, its single port held
    /// by a listener standing in for the container.
    async fn container_world(
        files: &[(&str, &str)],
        dashboard: Option<ExecutionMode>,
    ) -> (
        Origin,
        tempfile::TempDir,
        Arc<MemoryEngine>,
        Stores,
        AppId,
        Deployer,
        tokio::net::TcpListener,
        String,
        Instances,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut options = DatabaseOptions::new(root.join("db"), root.join("key"));
        options.sync = false;
        let db = Database::open(options).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let stores = Stores::new(Arc::new(db), Arc::clone(&clock));
        let mut created = stores
            .apps()
            .create(NewApp::new("api").repository("acme/api").branch("main"))
            .await
            .unwrap();
        if dashboard.is_some() {
            created.mode = dashboard;
            created = stores.apps().update(created).await.unwrap();
        }
        stores.apps().give_repository(&created).await.unwrap();
        let mut origin = origin();
        for (path, content) in files {
            origin.commit(path, content);
        }
        let commit = origin.commits.last().unwrap().clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let engine = MemoryEngine::new();
        let containers = ContainerRuntime::new(engine.clone(), Arc::clone(&clock));
        let instances = Instances::new(
            hostrix_runtime::MemoryRuntime::new(),
            Arc::new(hostrix_contracts::events::NoEvents),
            Arc::clone(&clock),
        )
        .with_containers(Arc::new(containers));
        let url = origin.url.clone();
        let deployer = Deployer {
            stores: stores.clone(),
            repositories: RepositoryCache::new(root.join("repos"), Arc::clone(&clock)),
            url_of: Arc::new(move |_: &str| url.clone()),
            toolbox: Toolbox::bare(root.join("packaged")),
            workspaces: root.join("workspaces"),
            artifacts: ArtifactStore::new(root.join("artifacts"), Arc::clone(&clock)),
            node: Arc::new(node::LocalNode::new(
                instances.clone(),
                Ports::with_probe(port..=port, |_| true).unwrap(),
            )),
            events: Arc::new(hostrix_contracts::events::NoEvents),
            clock,
            default_grace: Duration::from_secs(5),
            probe: Arc::new(FixedProbe(server(true, true))),
            engine: Some(engine.clone()),
            registries: None,
            sent: hostrix_artifacts::sent::Sent::new(ArtifactStore::new(
                root.join("sent"),
                Arc::new(SystemClock),
            )),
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
            drain: std::time::Duration::from_millis(200),
        };
        (
            origin, dir, engine, stores, created.id, deployer, listener, commit, instances,
        )
    }

    const HEALTH: &str = "[health]\npath = \"/\"\ngrace_secs = 5\n";

    /// Two neighbouring free ports, each held by a listener answering 200.
    async fn two_ports() -> u16 {
        loop {
            let first = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = first.local_addr().unwrap().port();
            if port == u16::MAX {
                continue;
            }
            if let Ok(second) = tokio::net::TcpListener::bind(("127.0.0.1", port + 1)).await {
                tokio::spawn(answer_200(first));
                tokio::spawn(answer_200(second));
                return port;
            }
        }
    }

    /// Each deployment takes what the image is then; going back, what it was.
    #[tokio::test]
    async fn an_image_already_built_is_deployed() {
        use hostrix_container::Declared;
        use hostrix_database::models::AppImage;

        let (_origin, _dir, engine, stores, app, mut deployer, listener, _, instances) =
            container_world(&[("README.md", "")], None).await;
        drop(listener);
        let port = two_ports().await;
        deployer.node = Arc::new(node::LocalNode::new(
            instances.clone(),
            Ports::with_probe(port..=port + 1, |_| true).unwrap(),
        ));
        let mut record = stores.apps().get(app).await.unwrap();
        record.repository = None;
        stores.apps().update(record.clone()).await.unwrap();
        let installations = stores.installations();
        assert!(installations.deployable(&record).await.is_err());
        let image = AppImage {
            app,
            image: "ghost:5".into(),
            port: None,
            folders: "[\"/kept\"]".into(),
            given: false,
            updated_at: stores.now(),
        };
        installations.set_image(image).await.unwrap();
        assert!(installations.deployable(&record).await.is_ok());

        // Not there: said as it is.
        let refused = deployer.deploy_requested(app, "production", None).await;
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("image not found: ghost:5"), "{refused}");

        let (old, new) = ("sha256:0a", "sha256:0b");
        let says = Declared {
            ports: vec![2368],
            volumes: vec!["/var/lib/ghost".into()],
        };
        engine.publish("ghost:5", old, says.clone());
        let first = deployer.deploy_requested(app, "production", None).await;
        let first = first.unwrap();
        let handle = instances.get(first.instance).unwrap().status.handle;
        let spec = engine.spec_of(&handle.unwrap()).unwrap();
        assert_eq!(spec.env["PORT"], "2368");
        let kept: Vec<_> = spec.volumes.iter().map(|(_, at)| at.as_str()).collect();
        assert_eq!(kept, ["/kept", "/var/lib/ghost"]);

        engine.publish("ghost:5", new, says);
        let second = deployer.deploy_requested(app, "production", None).await;
        second.unwrap();
        let pulled = engine.pulls();
        assert!(pulled.contains(&format!("ghost:5@{old}")), "{pulled:?}");
        assert!(pulled.contains(&format!("ghost:5@{new}")), "{pulled:?}");
        let commits: Vec<String> = stores
            .deployments()
            .recent(app, 10)
            .await
            .unwrap()
            .into_iter()
            .map(|one| one.commit)
            .collect();
        assert_eq!(commits.len(), 2);
        assert_ne!(commits[0], commits[1]);
        // The first again, by its commit.
        deployer
            .deploy_requested(app, "production", Some(&commits[1]))
            .await
            .unwrap();

        // Followed: a new one is told of once, and going back stays.
        let bus = EventBus::new(16, 16);
        deployer.events = bus.clone();
        record.auto_deploy = false;
        stores.apps().update(record.clone()).await.unwrap();
        engine.publish("ghost:5", "sha256:0c", Declared::default());
        assert_eq!(deployer.look_at_images().await.unwrap(), 0);
        record.auto_deploy = true;
        stores.apps().update(record).await.unwrap();
        assert_eq!(deployer.look_at_images().await.unwrap(), 1);
        let told = bus.history(&Filter::all().app(app).kind("git_pushed"));
        let EventKind::GitPushed { commit, deploy, .. } = &told[0].kind else {
            panic!("{told:?}");
        };
        assert!(*deploy && !commits.contains(commit));
        engine.publish("ghost:5", new, Declared::default());
        assert_eq!(deployer.look_at_images().await.unwrap(), 0);
    }

    /// Files sent are deployed, without a repository; going back, what they
    /// were.
    #[tokio::test]
    async fn what_was_sent_is_deployed() {
        use hostrix_database::models::AppFiles;

        let (_origin, _dir, _engine, stores, app, mut deployer, listener, _, instances) =
            container_world(&[("README.md", "")], None).await;
        drop(listener);
        let port = two_ports().await;
        deployer.node = Arc::new(node::LocalNode::new(
            instances.clone(),
            Ports::with_probe(port..=port + 1, |_| true).unwrap(),
        ));
        let mut record = stores.apps().get(app).await.unwrap();
        record.repository = None;
        stores.apps().update(record.clone()).await.unwrap();
        let installations = stores.installations();
        let send = async |greeting: &str| {
            let dir = deployer.sent.incoming().unwrap();
            let mut files = Vec::new();
            for (name, text) in [
                ("Dockerfile", "FROM scratch\nEXPOSE 80\n"),
                ("hostrix.toml", "[app]\nmode = \"container\"\n"),
                ("greeting", greeting),
            ] {
                std::fs::write(dir.join(name), text).unwrap();
                files.push((name.to_owned(), dir.join(name)));
            }
            let arrived = deployer.sent.keep(app, dir, files).await.unwrap();
            let files = AppFiles {
                app,
                sha256: arrived.stored.sha256,
                commit: String::new(),
                name: "shop.zip".into(),
                files: 3,
                bytes: 1,
                sent_by: None,
                updated_at: stores.now(),
            };
            installations.set_files(files).await.unwrap().commit
        };
        let first = send("one").await;
        assert!(installations.deployable(&record).await.is_ok());
        let deployed = async |commit: Option<&str>| {
            let done = deployer.deploy_requested(app, "production", commit).await;
            let release = stores.releases().get(done.unwrap().release).await.unwrap();
            stores.builds().get(release.build).await.unwrap().commit
        };
        assert_eq!(deployed(None).await, first);
        let second = send("two").await;
        assert_ne!(first, second);
        let in_use = installations.files_in_use(app).await.unwrap();
        assert_eq!(in_use.len(), 2, "what runs, and what was sent last");
        assert_eq!(deployed(None).await, second);
        assert_eq!(deployed(Some(&first)).await, first);
        // Sent again, it is the same.
        assert_eq!(send("two").await, second);

        // Too old, its files are gone: said as it is.
        for n in 0..hostrix_artifacts::sent::KEPT {
            send(&n.to_string()).await;
        }
        deployed(None).await;
        let gone = deployer.deploy_requested(app, "production", Some(&second));
        let gone = gone.await.unwrap_err().to_string();
        assert!(gone.contains("send them again"), "{gone}");
        deployer.retire_app(app).await.unwrap();
        assert!(deployer.sent.store().list(app).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn what_was_installed_is_deployed_from_its_edition() {
        use hostrix_contracts::installation::InstallationState;
        use hostrix_database::models::Installation;
        use hostrix_database::stores::installations::commit_of;
        use hostrix_templates::service::Edition;

        let (_origin, dir, engine, stores, app, mut deployer, listener, _, instances) =
            container_world(&[("README.md", "")], None).await;
        drop(listener);
        let port = two_ports().await;
        deployer.node = Arc::new(node::LocalNode::new(
            instances.clone(),
            Ports::with_probe(port..=port + 1, |_| true).unwrap(),
        ));
        let mut record = stores.apps().get(app).await.unwrap();
        record.repository = None;
        stores.apps().update(record).await.unwrap();
        let edition = |greeting: &str| -> Edition {
            let manifest =
                format!("[app]\nmode = \"container\"\n[env]\nGREETING = \"{greeting}\"\n{HEALTH}");
            let files = [
                ("hostrix.toml".to_owned(), manifest),
                ("Dockerfile".to_owned(), "FROM scratch\n".to_owned()),
            ];
            std::collections::BTreeMap::from(files).try_into().unwrap()
        };
        let (one, two) = (edition("one"), edition("two"));
        let installations = stores.installations();
        for edition in [&one, &two] {
            let (digest, content) = (edition.digest(), edition.text());
            installations.keep(app, &digest, &content).await.unwrap();
        }
        let (first, second) = (one.digest(), two.digest());
        let commits = [commit_of(&first), commit_of(&second)];

        let greeting = |instance| {
            let handle = instances.get(instance).unwrap().status.handle.unwrap();
            engine.spec_of(&handle).unwrap().env["GREETING"].clone()
        };
        let done = deployer
            .deploy(app, commits[0], Trigger::Manual)
            .await
            .unwrap();
        assert_eq!(greeting(done.instance), "one");
        let done = deployer
            .deploy(app, commits[1], Trigger::Manual)
            .await
            .unwrap();
        assert_eq!(greeting(done.instance), "two");
        // An edition it never had is not made up.
        let other = "0".repeat(40);
        assert!(deployer.deploy(app, &other, Trigger::Manual).await.is_err());

        // Nothing said: that of what is installed.
        assert!(installations.of_app(app).await.unwrap().is_none());
        let organization = stores.organizations().create("acme", "Acme", None).await;
        let now = stores.now();
        let installed = Installation {
            id: hostrix_core::id::InstallationId::new(),
            organization: organization.unwrap().id,
            app,
            name: "api".into(),
            service: None,
            title: "Api".into(),
            infrastructure: None,
            publisher: None,
            digest: first.clone(),
            version: "1.0.0".into(),
            next: None,
            databases: "[]".into(),
            before: None,
            state: InstallationState::Running,
            since: now,
            keeps_data: false,
            error: None,
            created_by: None,
            created_at: now,
        };
        installations.add(installed).await.unwrap();
        let deployments = stores.deployments();
        deployer
            .deploy_requested(app, "production", None)
            .await
            .unwrap();
        let newest = deployments.recent(app, 1).await.unwrap().remove(0);
        assert_eq!(newest.commit, commits[0]);
        drop(dir);
    }

    /// Without it, Phoenix sends its visitors to `example.com`.
    #[tokio::test]
    async fn phoenix_is_told_its_name() {
        for said in [None, Some("www.example.net")] {
            let env = said.map_or(String::new(), |host| {
                format!("[env]\nPHX_HOST = \"{host}\"\n")
            });
            let manifest = format!("{env}{HEALTH}");
            let files = [
                ("hostrix.toml", manifest.as_str()),
                ("mix.exs", "[deps: [{:phoenix, \"~> 1.8\"}]]\n"),
            ];
            let (_origin, _dir, engine, stores, app, deployer, listener, commit, instances) =
                container_world(&files, None).await;
            tokio::spawn(answer_200(listener));
            let environment = stores.environments().production(app).await.unwrap().id;
            let domains = stores.domains();
            domains.add(environment, "z.example.com").await.unwrap();
            let secured = domains.add(environment, "shop.example.com").await.unwrap();
            let active = hostrix_database::models::TlsStatus::Active;
            domains
                .set_status(secured.id, true, active, None)
                .await
                .unwrap();
            let done = deployer
                .deploy(app, &commit, Trigger::Manual)
                .await
                .unwrap();
            let handle = instances.get(done.instance).unwrap().status.handle.unwrap();
            let env = engine.spec_of(&handle).unwrap().env;
            assert_eq!(env["PHX_HOST"], said.unwrap_or("shop.example.com"));
            assert_eq!(env["MIX_ENV"], "prod");
        }
    }

    #[tokio::test]
    async fn a_switch_keeps_the_configuration_and_volumes_guard_native() {
        let manifest = format!(
            "[app]\nstack = \"python\"\n[run]\ncommand = \"python3 -m http.server $PORT\"\n[env]\nGREETING = \"bonjour\"\n{HEALTH}"
        );
        let files = [("hostrix.toml", manifest.as_str()), ("app.py", "")];
        let (_origin, _dir, engine, stores, app, mut deployer, listener, commit, instances) =
            container_world(&files, Some(ExecutionMode::Container)).await;
        drop(listener);
        let port = two_ports().await;
        deployer.node = Arc::new(node::LocalNode::new(
            instances.clone(),
            Ports::with_probe(port..=port + 1, |_| true).unwrap(),
        ));

        let first = deployer
            .deploy(app, &commit, Trigger::Manual)
            .await
            .unwrap();
        let first_spec = engine
            .spec_of(
                &instances
                    .get(first.instance)
                    .unwrap()
                    .status
                    .handle
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(first_spec.env["GREETING"], "bonjour");

        // Container → native: the same commit, the same variables.
        let native = deployer
            .switch_mode(app, Some(ExecutionMode::Native))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            instances.get(native.instance).unwrap().mode,
            ExecutionMode::Native
        );
        assert_eq!(
            engine.containers(),
            0,
            "the container stopped once native was healthy"
        );
        let release = stores.releases().get(native.release).await.unwrap();
        assert_eq!(release.version, 2);
        let config: serde_json::Value = serde_json::from_str(&release.config).unwrap();
        assert_eq!(config["mode"], "native");
        let builds = stores.builds().get(release.build).await.unwrap();
        assert_eq!(builds.commit, commit, "the running commit, not a new one");

        // Native → back to the choice of HOSTRIX (container: the dashboard said so before).
        let back = deployer
            .switch_mode(app, Some(ExecutionMode::Container))
            .await
            .unwrap()
            .unwrap();
        let back_spec = engine
            .spec_of(&instances.get(back.instance).unwrap().status.handle.unwrap())
            .unwrap();
        assert_eq!(back_spec.env["GREETING"], "bonjour");
        assert_eq!(back_spec.volumes, first_spec.volumes);
    }

    #[tokio::test]
    async fn a_failed_switch_restores_the_mode() {
        let manifest = format!(
            "[app]\nstack = \"python\"\n[run]\ncommand = \"python3 -m http.server $PORT\"\nvolumes = {{ data = \"/data\" }}\n{HEALTH}"
        );
        let files = [("hostrix.toml", manifest.as_str())];
        let (_origin, _dir, _engine, stores, app, mut deployer, listener, commit, instances) =
            container_world(&files, Some(ExecutionMode::Container)).await;
        drop(listener);
        let port = two_ports().await;
        deployer.node = Arc::new(node::LocalNode::new(
            instances.clone(),
            Ports::with_probe(port..=port + 1, |_| true).unwrap(),
        ));
        let running = deployer
            .deploy(app, &commit, Trigger::Manual)
            .await
            .unwrap();

        let error = deployer
            .switch_mode(app, Some(ExecutionMode::Native))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("its volumes (data) would not be reachable natively"),
            "{error}"
        );
        assert_eq!(
            stores.apps().get(app).await.unwrap().mode,
            Some(ExecutionMode::Container),
            "restored"
        );
        let environment = stores.environments().production(app).await.unwrap();
        assert_eq!(
            environment.current_release,
            Some(running.release),
            "still running"
        );

        // Nothing running: the switch only sets the mode.
        let fresh = stores.apps().create(NewApp::new("fresh")).await.unwrap().id;
        assert_eq!(
            deployer
                .switch_mode(fresh, Some(ExecutionMode::Native))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            stores.apps().get(fresh).await.unwrap().mode,
            Some(ExecutionMode::Native)
        );
    }

    #[tokio::test]
    async fn a_project_with_a_dockerfile_runs_as_a_container() {
        let manifest = format!("[app]\nstack = \"docker\"\n{HEALTH}");
        let files = [
            ("Dockerfile", "FROM busybox\nCMD [\"httpd\", \"-f\"]\n"),
            ("hostrix.toml", manifest.as_str()),
        ];
        let (_origin, _dir, engine, stores, app, deployer, listener, commit, _instances) =
            container_world(&files, None).await;
        tokio::spawn(answer_200(listener));
        // Its build is given the secrets of the builds, and no other.
        let keys = tempfile::tempdir().unwrap();
        let keyring = hostrix_secrets::Keyring::open(&keys.path().join("secrets")).unwrap();
        let vault = hostrix_secrets::Vault::new(stores.clone(), keyring);
        for name in ["NPM_TOKEN", "API_TOKEN"] {
            let value = Secret::new(format!("value of {name}"));
            vault.set(app, name, &value, None).await.unwrap();
        }
        let builds = hostrix_secrets::Uses::of(&[hostrix_secrets::Stage::Build]).unwrap();
        let only = vault.set_use(app, "NPM_TOKEN", builds, None);
        only.await.unwrap();
        let mut deployer = deployer.clone();
        deployer.secrets = Some(vault);
        let deployed = deployer
            .deploy(app, &commit, Trigger::Manual)
            .await
            .unwrap();

        let given = engine.given().pop().unwrap().0;
        assert_eq!(
            given.into_iter().collect::<Vec<_>>(),
            [("NPM_TOKEN".to_owned(), "value of NPM_TOKEN".to_owned())]
        );
        let builds = engine.builds();
        assert_eq!(builds.len(), 1);
        assert_eq!(builds[0].1, "Dockerfile", "the project's own");
        assert!(builds[0].0.starts_with("hostrix/"));
        let release = stores.releases().get(deployed.release).await.unwrap();
        let config: serde_json::Value = serde_json::from_str(&release.config).unwrap();
        assert_eq!(config["mode"], "container");
        assert_eq!(config["mode_decided_by"], "project");
        assert!(
            config["mode_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r.as_str().unwrap().contains("Dockerfile"))
        );
        assert_eq!(engine.containers(), 1);
    }

    #[tokio::test]
    async fn the_dashboard_can_ask_for_a_container() {
        let manifest = format!(
            "[app]\nstack = \"python\"\n[run]\ncommand = \"python3 -m http.server $PORT\"\n{HEALTH}"
        );
        let files = [("hostrix.toml", manifest.as_str()), ("app.py", "")];
        let (_origin, _dir, engine, stores, app, deployer, listener, commit, _instances) =
            container_world(&files, Some(ExecutionMode::Container)).await;
        tokio::spawn(answer_200(listener));
        let deployed = deployer
            .deploy(app, &commit, Trigger::Manual)
            .await
            .unwrap();
        let builds = engine.builds();
        assert_eq!(
            builds[0].1,
            hostrix_container::image::GENERATED,
            "HOSTRIX writes the Dockerfile"
        );
        let release = stores.releases().get(deployed.release).await.unwrap();
        let config: serde_json::Value = serde_json::from_str(&release.config).unwrap();
        assert_eq!(config["mode_decided_by"], "dashboard");
        assert_eq!(
            config["mode_reasons"][0],
            "container chosen in the dashboard"
        );
    }

    /// Answers `200 OK` to every connection, like the application would.
    async fn answer_200(listener: tokio::net::TcpListener) {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 1024];
                let _ = socket.read(&mut buffer).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
            });
        }
    }
}

/// Remembers the routes it is given.
#[derive(Debug, Default)]
struct Routes(std::sync::Mutex<Vec<hostrix_contracts::model::Route>>);

#[async_trait::async_trait]
impl hostrix_contracts::ports::Proxy for Routes {
    async fn set_route(
        &self,
        route: hostrix_contracts::model::Route,
    ) -> hostrix_contracts::prelude::HostrixResult<()> {
        let mut routes = self.0.lock().unwrap();
        routes.retain(|r| r.domain != route.domain);
        routes.push(route);
        Ok(())
    }

    async fn remove_route(&self, domain: &str) -> hostrix_contracts::prelude::HostrixResult<()> {
        self.0.lock().unwrap().retain(|r| r.domain != domain);
        Ok(())
    }

    async fn routes(
        &self,
    ) -> hostrix_contracts::prelude::HostrixResult<Vec<hostrix_contracts::model::Route>> {
        Ok(self.0.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn the_report_the_tests_the_routes_and_the_turns() {
    let mut world = world().await;
    let routes = Arc::new(Routes::default());
    let mut deployer = world.deployer.clone();
    deployer.proxy = Some(routes.clone());
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    world
        .stores
        .domains()
        .add(environment.id, "shop.example.com")
        .await
        .unwrap();

    // Tests that pass, then a deployment that goes through all 19 steps.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace("[run]", "test = \"test -f built.txt\"\n[run]"),
    );
    let commit = world.origin.commits.last().unwrap().clone();
    let deployed = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(deployed.steps.len(), 19);
    let status = |n: usize| deployed.steps[n - 1].status;
    assert_eq!(status(8), StepStatus::Succeeded, "the tests ran");
    assert_eq!(status(15), StepStatus::Succeeded, "the traffic was routed");
    assert!(
        deployed
            .steps
            .iter()
            .all(|s| s.name == STEPS[usize::from(s.step) - 1])
    );
    let port = world.instances.get(deployed.instance).unwrap().port;
    let route = routes.0.lock().unwrap()[0].clone();
    assert_eq!(route.domain, "shop.example.com");
    assert_eq!(route.upstreams, [format!("127.0.0.1:{port}")]);

    // Tests that fail stop the deployment at step 8; the release before stays.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace("[run]", "test = \"exit 4\"\n[run]"),
    );
    let broken = world.origin.commits.last().unwrap().clone();
    let error = deployer
        .deploy(world.app, &broken, Trigger::Manual)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("the tests failed"), "{error}");
    let failed = &world
        .stores
        .deployments()
        .recent(world.app, 1)
        .await
        .unwrap()[0];
    assert_eq!((failed.status, failed.step), (RunStatus::Failed, 8));
    // They last no longer than the project says of its build.
    let slow = "test = \"sleep 60\"\ntimeout_secs = 10\n[run]";
    world
        .origin
        .commit("hostrix.toml", &MANIFEST.replace("[run]", slow));
    let slow = world.origin.commits.last().unwrap().clone();
    let begun = std::time::Instant::now();
    let error = deployer
        .deploy(world.app, &slow, Trigger::Manual)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("the tests failed"), "{error}");
    assert!(begun.elapsed() < Duration::from_secs(30));
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_eq!(environment.current_release, Some(deployed.release));

    // Two deployments of the same application take turns.
    let (a, b) = tokio::join!(
        deployer.deploy(world.app, &commit, Trigger::Manual),
        deployer.deploy(world.app, &commit, Trigger::Manual)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let versions = [
        world
            .stores
            .releases()
            .get(a.release)
            .await
            .unwrap()
            .version,
        world
            .stores
            .releases()
            .get(b.release)
            .await
            .unwrap()
            .version,
    ];
    assert!(
        versions.contains(&2) && versions.contains(&3),
        "{versions:?}"
    );
    let running: Vec<_> = live(&world);
    assert_eq!(running.len(), 1, "the second replaced the first");

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

/// A proxy that really forwards: every connection to its port goes to one
/// of the current upstreams, in turn.
#[derive(Debug, Default)]
struct Forwarder {
    upstreams: std::sync::RwLock<Vec<String>>,
    next: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl hostrix_contracts::ports::Proxy for Forwarder {
    async fn set_route(
        &self,
        route: hostrix_contracts::model::Route,
    ) -> hostrix_contracts::prelude::HostrixResult<()> {
        *self.upstreams.write().unwrap() = route.upstreams;
        Ok(())
    }

    async fn remove_route(&self, _domain: &str) -> hostrix_contracts::prelude::HostrixResult<()> {
        Ok(())
    }

    async fn routes(
        &self,
    ) -> hostrix_contracts::prelude::HostrixResult<Vec<hostrix_contracts::model::Route>> {
        Ok(Vec::new())
    }
}

async fn forward(listener: tokio::net::TcpListener, forwarder: Arc<Forwarder>) {
    while let Ok((mut client, _)) = listener.accept().await {
        let upstream = {
            let upstreams = forwarder.upstreams.read().unwrap();
            let n = forwarder
                .next
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            upstreams.get(n % upstreams.len().max(1)).cloned()
        };
        tokio::spawn(async move {
            let Some(upstream) = upstream else { return };
            if let Ok(mut server) = tokio::net::TcpStream::connect(upstream).await {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            }
        });
    }
}

#[tokio::test]
async fn a_redeployment_drops_no_request() {
    let mut world = world().await;
    let forwarder = Arc::new(Forwarder::default());
    let mut deployer = world.deployer.clone();
    deployer.proxy = Some(forwarder.clone());
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    world
        .stores
        .domains()
        .add(environment.id, "shop.example.com")
        .await
        .unwrap();
    let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let front_port = front.local_addr().unwrap().port();
    tokio::spawn(forward(front, forwarder.clone()));

    // Two instances per release.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace("[run]", "[run]\ninstances = 2"),
    );
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(v1.instances.len(), 2);
    assert_eq!(
        forwarder.upstreams.read().unwrap().len(),
        2,
        "both instances receive the traffic"
    );

    // Requests, one after another, for as long as the redeployment lasts.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let load = {
        let stop = Arc::clone(&stop);
        tokio::spawn(async move {
            let (mut answers, mut failures) = (Vec::new(), Vec::new());
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let response =
                    tokio::time::timeout(Duration::from_secs(5), get(front_port, "/built.txt"))
                        .await;
                match response {
                    Ok(text)
                        if text.starts_with("HTTP/1.0 200") || text.starts_with("HTTP/1.1 200") =>
                    {
                        answers.push(text.lines().last().unwrap_or_default().to_owned());
                    }
                    Ok(text) => {
                        failures.push(text.lines().next().unwrap_or("empty answer").to_owned())
                    }
                    Err(_) => failures.push("no answer within 5 s".to_owned()),
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            (answers, failures)
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    let v2 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (answers, failures) = load.await.unwrap();

    assert!(
        failures.is_empty(),
        "requests failed during the redeployment: {failures:?}"
    );
    assert!(answers.len() > 10, "{} answers", answers.len());
    assert_eq!(answers.first().map(String::as_str), Some("built from 1"));
    assert_eq!(answers.last().map(String::as_str), Some("built from 2"));
    let switch = answers.iter().position(|a| a == "built from 2").unwrap();
    assert!(
        answers[switch..].iter().all(|a| a == "built from 2"),
        "never back to v1 once switched"
    );
    assert_eq!(v2.instances.len(), 2);
    assert_eq!(
        live(&world).len(),
        2,
        "the two v1 instances stopped after the drain"
    );
    let drained = v2.steps.iter().find(|s| s.step == 16).unwrap();
    assert!(
        drained.duration_ms >= 200,
        "the drain period was waited: {} ms",
        drained.duration_ms
    );

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn new_instances_that_fail_leave_the_old_ones_serving() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let old_port = world.instances.get(v1.instance).unwrap().port;

    // The new release never answers on its health path.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST
            .replace("path = \"/built.txt\"", "path = \"/missing\"")
            .replace("grace_secs = 30", "grace_secs = 2"),
    );
    let broken = world.origin.commits.last().unwrap().clone();
    let error = deployer
        .deploy(world.app, &broken, Trigger::Manual)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("did not become healthy"),
        "{error}"
    );
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v1.instance, "the old instance never stopped");
    assert!(get(old_port, "/built.txt").await.contains("built from 1"));
    let new_alive = world
        .instances
        .of_app(world.app)
        .into_iter()
        .filter(|i| i.id != v1.instance && hostrix_runtime::is_alive(i.status.state))
        .count();
    assert_eq!(new_alive, 0, "the failed instance was stopped");

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_command_that_passes_no_more_keeps_no_known_release_out_of_service() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    let there = world._dir.path().join("there");
    std::fs::write(&there, "").unwrap();
    let command = format!("command = \"test -f {}\"", there.display());
    let manifest = MANIFEST.replace("grace_secs = 30", "grace_secs = 2");
    let checked = manifest.replace("path = \"/built.txt\"", &command);
    assert_ne!(checked, manifest);
    world.origin.commit("hostrix.toml", &checked);
    let commit = world.origin.commits.last().unwrap().clone();
    let deploy = |commit: String| {
        let deployer = deployer.clone();
        async move { deployer.deploy(world.app, &commit, Trigger::Manual).await }
    };
    let v1 = deploy(commit).await.unwrap();
    world.origin.commit("hostrix.toml", &manifest);
    let v2 = deploy(world.origin.commits.last().unwrap().clone());
    let v2 = v2.await.unwrap();

    // What it looks at is gone. While another release answers, that one stays.
    std::fs::remove_file(&there).unwrap();
    let error = deployer.rollback(world.app, Some(1)).await.unwrap_err();
    assert!(error.to_string().contains("become healthy"), "{error}");
    assert!(live(&world).iter().any(|i| i.release == v2.release));
    // A new one is refused.
    world.origin.commit("hostrix.toml", &checked);
    let refused = deploy(world.origin.commits.last().unwrap().clone());
    assert!(refused.await.is_err());

    // Nothing answers any more, as when the server starts: it is served, and
    // its people are told.
    let stopping = world.instances.stop_app(world.app, Duration::from_secs(5));
    stopping.await.unwrap();
    let back = deployer.rollback(world.app, Some(1)).await.unwrap();
    assert_eq!(back.release, v1.release);
    let alerts = world
        .bus
        .history(&hostrix_events::Filter::all().kind("alert"));
    assert!(
        (alerts.iter()).any(|e| format!("{:?}", e.kind).contains("only their port is checked")),
        "{alerts:?}"
    );
}

#[tokio::test]
async fn a_rollback_brings_the_earlier_release_back_in_one_action() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    let v2 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();

    let back = deployer.rollback(world.app, None).await.unwrap();
    assert_eq!(back.release, v1.release, "v1 runs again, no new release");
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert!(
        get(running[0].port, "/built.txt")
            .await
            .contains("built from 1")
    );
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_eq!(environment.current_release, Some(v1.release));
    let skipped: Vec<u8> = back
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Skipped)
        .map(|s| s.step)
        .collect();
    // 15 too: no proxy in this world.
    assert_eq!(skipped, [2, 3, 4, 5, 6, 7, 8, 9, 11, 15, 18]);
    assert_eq!(back.steps.len(), 19);
    let deployment = &world
        .stores
        .deployments()
        .recent(world.app, 1)
        .await
        .unwrap()[0];
    assert_eq!(deployment.trigger, Trigger::Rollback);
    assert_eq!(deployment.status, RunStatus::Succeeded);

    // Forward again, by version.
    let forward = deployer.rollback(world.app, Some(2)).await.unwrap();
    assert_eq!(forward.release, v2.release);
    assert!(
        get(live(&world)[0].port, "/built.txt")
            .await
            .contains("built from 2")
    );

    // An artifact cleaned up cannot be started again: v2 stays.
    let v1_build = world.stores.releases().get(v1.release).await.unwrap().build;
    let artifact = deployer.artifacts.get(world.app, v1_build).await.unwrap();
    std::fs::remove_dir_all(deployer.artifacts.files(&artifact).parent().unwrap()).unwrap();
    let error = deployer.rollback(world.app, Some(1)).await.unwrap_err();
    assert!(error.to_string().contains("was cleaned up"), "{error}");
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_eq!(environment.current_release, Some(v2.release));
    assert!(
        get(live(&world)[0].port, "/built.txt")
            .await
            .contains("built from 2")
    );

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn what_its_project_gives_is_below_what_the_application_has() {
    let mut world = world().await;
    let vault = hostrix_secrets::Vault::new(
        world.stores.clone(),
        hostrix_secrets::Keyring::with_key(hostrix_secrets::MasterKey::generate().unwrap()),
    );
    let mut deployer = world.deployer.clone();
    deployer.secrets = Some(vault.clone());
    let organizations = world.stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap().id;
    let project = organizations.create_project(acme, "web", None).await;
    let project = project.unwrap().id;
    organizations.put(world.app, Some(project)).await.unwrap();
    let plain = [("REGION", "eu"), ("LEVEL", "info"), ("SIZE", "small")];
    let plain = plain.map(|(name, value)| (name.to_owned(), value.to_owned()));
    organizations
        .set_variables(project, &plain.into())
        .await
        .unwrap();
    for name in ["SHARED_KEY", "OWN_KEY"] {
        let value = Secret::new(format!("{name}-value"));
        vault
            .set(project.vault(), name, &value, None)
            .await
            .unwrap();
    }
    // Its own: in the repository, and written in HOSTRIX.
    let own = MANIFEST.replace(
        "[health]",
        "[env]\nLEVEL = \"debug\"\nOWN_KEY = \"plainly\"\n[health]",
    );
    world.origin.commit("hostrix.toml", &own);
    let environments = world.stores.environments();
    let production = environments.production(world.app).await.unwrap();
    let mut settings = environments.settings(production.id).await.unwrap();
    settings.env = r#"{"SIZE":"large"}"#.into();
    environments.set_settings(settings).await.unwrap();

    let commit = world.origin.commits.last().unwrap().clone();
    let done = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let release = world.stores.releases().get(done.release).await.unwrap();
    let frozen = ReleaseConfig::parse(&release.config).unwrap();
    let given = |name: &str| frozen.env.get(name).map(String::as_str);
    assert_eq!(given("REGION"), Some("eu"));
    assert_eq!(given("LEVEL"), Some("debug"));
    assert_eq!(given("SIZE"), Some("large"));
    assert_eq!(given("OWN_KEY"), Some("plainly"));
    assert_eq!(frozen.secrets, ["SHARED_KEY"]);
}

#[tokio::test]
async fn secrets_go_where_they_are_needed_never_in_logs_nor_artifacts() {
    use hostrix_secrets::{Revoke, Stage, Uses};
    let mut world = world().await;
    let dir = tempfile::tempdir().unwrap();
    let vault = hostrix_secrets::Vault::new(
        world.stores.clone(),
        hostrix_secrets::Keyring::open(&dir.path().join("secrets")).unwrap(),
    );
    let mut deployer = world.deployer.clone();
    deployer.secrets = Some(vault.clone());
    let set = |name: &'static str, value: &'static str| {
        let vault = vault.clone();
        let app = world.app;
        async move {
            vault
                .set(app, name, &Secret::new(value.into()), None)
                .await
                .unwrap()
        }
    };
    // One for the instances (as any secret is unless said), one for the
    // builds alone.
    set("API_TOKEN", "tok-first-0001").await;
    set("NPM_TOKEN", "npm-build-0001").await;
    vault
        .set_use(
            world.app,
            "NPM_TOKEN",
            Uses::of(&[Stage::Build]).unwrap(),
            None,
        )
        .await
        .unwrap();

    // The build prints what it got; the instance writes what it got.
    let building = |written: &str| {
        MANIFEST
            .replace(
                "command = \"echo \\\"built from $(cat VERSION)\\\" > built.txt\"",
                &format!(
                    "command = \"echo \\\"built with $NPM_TOKEN and [$API_TOKEN]\\\" && echo \
                     \\\"built from $(cat VERSION){written}\\\" > built.txt\""
                ),
            )
            .replace(
                "command = \"exec python3",
                // A copy: the artifact itself must not change.
                "command = \"d=$(mktemp -d) && cp built.txt \\\"$d\\\" && printf %s \
                 \\\"$API_TOKEN [$NPM_TOKEN]\\\" > \\\"$d/runtime.txt\\\" && cd \\\"$d\\\" && exec \
                 python3",
            )
    };
    world.origin.commit("hostrix.toml", &building(""));
    let commit = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let runtime = |port: u16| async move {
        let answer = get(port, "/runtime.txt").await;
        answer
            .rsplit("\r\n\r\n")
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let port = live(&world)[0].port;
    // The instance has its secret, and not the one of the builds.
    assert_eq!(runtime(port).await, "tok-first-0001 []");

    // The release names the secret of the instances, without its value.
    let release = world.stores.releases().get(v1.release).await.unwrap();
    let frozen = serde_json::to_string(&release.config).unwrap();
    assert!(frozen.contains("API_TOKEN") && !frozen.contains("tok-first"));
    assert!(
        frozen.contains(r#"\"secrets\":[\"API_TOKEN\"]"#),
        "{frozen}"
    );
    assert!(!frozen.contains("npm-build"));

    // The build had its secret, and not the one of the instances; its log
    // hides it.
    let logs = |deployer: &Deployer| {
        let mut logs = String::new();
        for entry in std::fs::read_dir(&deployer.workspaces).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "log") {
                logs.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
        logs
    };
    let log = logs(&deployer);
    assert!(log.contains("built with *** and []"), "{log}");
    assert!(!log.contains("npm-build") && !log.contains("tok-first"));

    // What production holds is remembered.
    let known = vault.history(world.app, "API_TOKEN").await.unwrap();
    assert_eq!(known.held.len(), 1);
    assert_eq!(
        (known.held[0].environment.as_str(), known.held[0].version),
        ("production", 1)
    );
    let unheld = vault.history(world.app, "NPM_TOKEN").await.unwrap();
    assert!(unheld.held.is_empty(), "no instance holds a build secret");

    // Rotated: the next release gets the new value, and so does a rollback
    // to the first one. The build is not made again for a secret it does
    // not see.
    set("API_TOKEN", "tok-second-0002").await;
    let again = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let build_of = |release| {
        let releases = world.stores.releases();
        async move { releases.get(release).await.unwrap().build }
    };
    assert_eq!(
        build_of(again.release).await,
        build_of(v1.release).await,
        "the artifact is reused"
    );
    assert_eq!(runtime(live(&world)[0].port).await, "tok-second-0002 []");
    let back = deployer.rollback(world.app, Some(1)).await.unwrap();
    assert_eq!(back.release, v1.release);
    assert_eq!(runtime(live(&world)[0].port).await, "tok-second-0002 []");
    let known = vault.history(world.app, "API_TOKEN").await.unwrap();
    assert_eq!(known.held[0].version, 2);

    // A build that writes its secret into what it makes is refused: an
    // artifact never holds one. What runs keeps running.
    world
        .origin
        .commit("hostrix.toml", &building(" for $NPM_TOKEN"));
    let leaking = world.origin.commits.last().unwrap().clone();
    let error = deployer
        .deploy(world.app, &leaking, Trigger::Manual)
        .await
        .unwrap_err();
    let said = error.to_string();
    assert!(
        said.contains("the build wrote the secret NPM_TOKEN into its artifact (built.txt)"),
        "{said}"
    );
    assert!(!said.contains("npm-build"), "{said}");
    assert_eq!(live(&world).len(), 1, "the release before keeps serving");
    assert!(!logs(&deployer).contains("npm-build"));

    // The old value revoked: production does not hold it any more.
    let revoked = vault
        .revoke(world.app, "API_TOKEN", Revoke::Older, None)
        .await
        .unwrap();
    assert_eq!(revoked.versions, [1]);
    assert!(revoked.held_by.is_empty());
    // The current one revoked: production holds it until started again,
    // and a release that asks for it no longer starts.
    let revoked = vault
        .revoke(world.app, "API_TOKEN", Revoke::All, None)
        .await
        .unwrap();
    assert_eq!(revoked.held_by, ["production"]);
    let error = deployer.rollback(world.app, Some(2)).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the secret API_TOKEN was revoked: set it again (release v2 asks for it)"),
        "{error}"
    );
    assert_eq!(live(&world).len(), 1, "v1 keeps serving");
    // Set again, it starts, with the new value.
    set("API_TOKEN", "tok-third-0003").await;
    deployer.rollback(world.app, Some(2)).await.unwrap();
    assert_eq!(runtime(live(&world)[0].port).await, "tok-third-0003 []");

    // Forgotten: a release that asks for it no longer starts.
    vault.delete(world.app, "API_TOKEN", None).await.unwrap();
    let error = deployer.rollback(world.app, Some(1)).await.unwrap_err();
    assert!(error.to_string().contains("API_TOKEN"), "{error}");
    assert_eq!(live(&world).len(), 1, "v2 keeps serving");

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_live_instance_that_dies_is_started_again() {
    let mut world = world().await;
    let supervisor = hostrix_supervisor::Supervisor::new(
        world.instances.clone(),
        world.bus.clone(),
        Arc::new(SystemClock),
        Arc::new(hostrix_contracts::ports::NullLogs),
        hostrix_supervisor::Policy {
            initial_delay: Duration::from_millis(50),
            check_every: Duration::from_millis(20),
            ..hostrix_supervisor::Policy::default()
        },
    );
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let supervising = tokio::spawn(supervisor.clone().run(stopped));
    let mut deployer = world.deployer.clone();
    deployer.node = node_of(&world.instances, Some(supervisor.clone()));

    let first = world.origin.commits.last().unwrap().clone();
    let deployed = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let instance = world.instances.get(deployed.instance).unwrap();
    assert!(supervisor.get(instance.id).is_some(), "watched once live");
    let pid = instance.status.handle.clone().unwrap();

    // Killed from outside: it comes back on its port, and answers.
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status()
        .unwrap();
    assert!(killed.success());
    let mut back = false;
    for _ in 0..300 {
        let now = world.instances.get(instance.id).unwrap();
        if now.status.restarts == 1 && now.status.handle.as_deref() != Some(pid.as_str()) {
            back = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(back, "it was started again");
    let mut answered = String::new();
    for _ in 0..200 {
        if let Ok(Ok(mut stream)) = tokio::time::timeout(
            Duration::from_millis(200),
            tokio::net::TcpStream::connect(("127.0.0.1", instance.port)),
        )
        .await
        {
            stream
                .write_all(b"GET /built.txt HTTP/1.0\r\n\r\n")
                .await
                .unwrap();
            let mut text = String::new();
            let _ = stream.read_to_string(&mut text).await;
            if text.contains("built from 1") {
                answered = text;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(answered.contains("built from 1"));

    // A new release: the old instance is stopped on purpose, not restarted.
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    let next = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    assert!(supervisor.get(instance.id).is_none());
    assert!(supervisor.get(next.instance).is_some());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        world.instances.get(instance.id).unwrap().status.state,
        InstanceState::Stopped
    );

    supervisor.unwatch_app(world.app);
    stop.send_replace(true);
    supervising.await.unwrap();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_release_that_crashes_in_a_loop_gives_way_to_the_last_healthy_one() {
    let mut kept = None;
    let mut world = world_with(|d, instances| {
        let supervisor = hostrix_supervisor::Supervisor::new(
            instances.clone(),
            Arc::clone(&d.events),
            Arc::new(SystemClock),
            Arc::new(hostrix_contracts::ports::NullLogs),
            hostrix_supervisor::Policy {
                initial_delay: Duration::from_millis(20),
                max_delay: Duration::from_millis(40),
                loop_crashes: 3,
                check_every: Duration::from_millis(10),
                ..hostrix_supervisor::Policy::default()
            },
        );
        d.node = node_of(instances, Some(supervisor.clone()));
        kept = Some(supervisor);
    })
    .await;
    let deployer = world.deployer.clone();
    let supervisor = kept.unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let supervising = tokio::spawn(supervisor.clone().run(stopped));

    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();

    // v2 passes its health checks, then dies a little later, every time.
    world.origin.commit("VERSION", "2");
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace(
            "command = \"exec python3",
            "command = \"(sleep 1.5; kill $$) & exec python3",
        ),
    );
    let second = world.origin.commits.last().unwrap().clone();
    let v2 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    assert_ne!(v2.release, v1.release);

    // The supervisor gives up on it; the platform goes back to v1 alone.
    let mut current = None;
    for _ in 0..600 {
        current = world
            .stores
            .environments()
            .production(world.app)
            .await
            .unwrap()
            .current_release;
        if current == Some(v1.release) && live(&world).len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(current, Some(v1.release), "back to v1");
    let looped = world
        .bus
        .history(&Filter::all().app(world.app).kind("crash_loop"));
    assert!(matches!(
        looped[0].kind,
        EventKind::CrashLoop { instance, crashes: 3, .. } if instance == v2.instance
    ));
    let running = live(&world);
    assert!(
        get(running[0].port, "/built.txt")
            .await
            .contains("built from 1")
    );
    let last = &world
        .stores
        .deployments()
        .recent(world.app, 1)
        .await
        .unwrap()[0];
    assert_eq!(
        (last.trigger, last.status),
        (Trigger::Rollback, RunStatus::Succeeded)
    );
    // The crashed instance of v2 is gone, with its port and supervision;
    // v1 is supervised.
    assert!(world.instances.get(v2.instance).is_err());
    assert!(supervisor.get(v2.instance).is_none());
    assert!(supervisor.get(running[0].id).is_some());
    let alerts: Vec<String> = world
        .bus
        .history(&Filter::all().app(world.app).kind("alert"))
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Alert { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert!(
        alerts
            .iter()
            .any(|m| m.contains("v2 crashes in a loop: back to v1")),
        "{alerts:?}"
    );

    // Nothing older than v1 went live: an alert, and v1 stays.
    assert!(
        deployer
            .heal(world.app, running[0].id)
            .await
            .unwrap()
            .is_none()
    );
    let alerts = world
        .bus
        .history(&Filter::all().app(world.app).kind("alert"));
    assert!(alerts.iter().any(|e| matches!(
        &e.kind,
        EventKind::Alert { severity: Severity::Critical, message } if message.contains("cannot be rolled back")
    )));
    // Off: nothing at all.
    let mut off = deployer.clone();
    off.auto_rollback = false;
    assert!(off.heal(world.app, running[0].id).await.unwrap().is_none());

    supervisor.unwatch_app(world.app);
    stop.send_replace(true);
    supervising.await.unwrap();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_routes_follow_the_domains() {
    let world = world().await;
    let routes = Arc::new(Routes::default());
    let mut deployer = world.deployer.clone();
    deployer.proxy = Some(routes.clone());
    // Nothing runs yet: nothing to route.
    assert_eq!(deployer.reroute(world.app).await.unwrap(), 0);
    let first = world.origin.commits.last().unwrap().clone();
    let deployed = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let port = world.instances.get(deployed.instance).unwrap().port;
    let environment = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();

    // A domain added while it runs: routed, over HTTP while it has no
    // certificate, then HTTPS once it has one.
    let shop = world
        .stores
        .domains()
        .add(environment.id, "shop.com")
        .await
        .unwrap();
    assert_eq!(deployer.reroute(world.app).await.unwrap(), 1);
    let routed = routes.0.lock().unwrap().clone();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].upstreams, [format!("127.0.0.1:{port}")]);
    assert!(!routed[0].force_https);
    world
        .stores
        .domains()
        .set_status(
            shop.id,
            true,
            hostrix_database::models::TlsStatus::Active,
            None,
        )
        .await
        .unwrap();
    world
        .stores
        .domains()
        .add(environment.id, "www.shop.com")
        .await
        .unwrap();
    assert_eq!(deployer.reroute(world.app).await.unwrap(), 2);
    let routed = routes.0.lock().unwrap().clone();
    assert!(
        routed
            .iter()
            .any(|r| r.domain == "shop.com" && r.force_https)
    );
    // One leads to the other, that is then its address.
    let domains = world.stores.domains();
    let www = domains.by_hostname("www.shop.com").await.unwrap();
    domains.forward(&www, Some("shop.com")).await.unwrap();
    deployer.reroute(world.app).await.unwrap();
    let sent = routes.0.lock().unwrap().clone();
    let to = |name: &str| {
        sent.iter()
            .find(|r| r.domain == name)
            .unwrap()
            .forward
            .clone()
    };
    assert_eq!(to("www.shop.com").as_deref(), Some("shop.com"));
    assert_eq!(to("shop.com"), None);
    let main = deployer.main_domain(world.app, environment.id).await;
    assert_eq!(main.unwrap().as_deref(), Some("shop.com"));

    // Removed: no longer routed.
    world.stores.domains().remove(shop.id).await.unwrap();
    deployer.reroute(world.app).await.unwrap();
    let routed: Vec<String> = routes
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.domain.clone())
        .collect();
    assert_eq!(routed, ["www.shop.com"]);
    // It shows the site again.
    assert!(routes.0.lock().unwrap()[0].forward.is_none());

    // Without a proxy: nothing.
    assert_eq!(world.deployer.reroute(world.app).await.unwrap(), 0);
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn applications_reach_each_other_on_their_service_port() {
    let mut world = world_with(|d, _| {
        d.network = Some(hostrix_network::Network::new(
            hostrix_network::ServicePorts::in_memory(23400..=23409),
            vec![std::net::IpAddr::from([127, 0, 0, 1])],
        ));
    })
    .await;
    let deployer = world.deployer.clone();
    let network = deployer.network.clone().unwrap();
    let first = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let port = network.port(world.app).unwrap();
    assert!(get(port, "/built.txt").await.contains("built from 1"));

    // The next release: the same port, now to the new instance, which
    // knows where the applications are.
    world.origin.commit("VERSION", "2");
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace(
            "command = \"exec python3",
            "command = \"d=$(mktemp -d) && cp built.txt \\\"$d\\\" && printf %s \\\"$HOSTRIX_SERVICE_SHOP\\\" > \\\"$d/service.txt\\\" && cd \\\"$d\\\" && exec python3",
        ),
    );
    let second = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(network.port(world.app), Some(port));
    assert!(get(port, "/built.txt").await.contains("built from 2"));
    assert_eq!(
        get(port, "/service.txt").await.lines().last().unwrap(),
        format!("127.0.0.1:{port}")
    );

    // Deleted: it stops, it is routed no more, and its port is given back.
    world.stores.apps().delete(world.app).await.unwrap();
    world.bus.publish(Event::new(
        world.stores.clock().as_ref(),
        Some(world.app),
        EventKind::AppDeleted,
    ));
    for _ in 0..200 {
        if network.port(world.app).is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(network.port(world.app), None);
    assert!(world.instances.of_app(world.app).is_empty());
    // What was built of it goes too.
    let built = world.deployer.artifacts.root().join(world.app.to_string());
    for _ in 0..200 {
        if !built.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!built.exists());
    let left = world.deployer.proxy.as_ref().map(|proxy| proxy.routes());
    if let Some(left) = left {
        assert!(left.await.unwrap().iter().all(|r| r.app != world.app));
    }
}

#[tokio::test]
async fn what_a_live_instance_writes_reaches_its_log() {
    let world = world().await;
    let first = world.origin.commits.last().unwrap().clone();
    let deployed = world
        .deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let port = world.instances.get(deployed.instance).unwrap().port;
    get(port, "/built.txt").await;
    let root = world.deployer.workspaces.parent().unwrap().to_path_buf();
    let store = hostrix_logs::LogStore::new(root.join("app-logs"));
    let collector = hostrix_logs::Collector::new(
        root.join("instance-logs"),
        world.instances.clone(),
        store.clone(),
    );
    let mut found = Vec::new();
    for _ in 0..100 {
        collector.collect().unwrap();
        found = store
            .search(
                world.app,
                &hostrix_logs::Query {
                    text: Some("built.txt".into()),
                    ..hostrix_logs::Query::default()
                },
            )
            .unwrap();
        if !found.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(found[0].line.contains("GET /built.txt"), "{found:?}");
    assert_eq!(found[0].instance, Some(deployed.instance));
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[test]
fn static_files_are_served_from_the_folder_the_build_made() {
    assert_eq!(
        static_server(Some("dist")),
        hostrix_contracts::site::command("dist")
    );
    assert!(static_server(Some("public/")).ends_with(" site 'public'"));
    for whole in [None, Some("."), Some(""), Some("out/*.html")] {
        assert!(static_server(whole).ends_with(" site '.'"), "{whole:?}");
    }
}

/// A server with little memory left.
#[derive(Debug)]
struct Short;

impl room::Room for Short {
    fn free_disk_mib(&self) -> Option<u64> {
        Some(50_000)
    }
    fn available_memory_mib(&self) -> Option<u64> {
        Some(100)
    }
}

#[tokio::test]
async fn a_deployment_the_server_cannot_take_is_refused_before_the_build() {
    let world = world_with(|deployer, _| {
        deployer.room = Some(Arc::new(Short));
        deployer.min_free_disk_mib = 1024;
    })
    .await;
    let commit = world.origin.commits.last().unwrap().clone();
    let error = world
        .deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), hostrix_core::ErrorKind::LimitExceeded);
    assert!(error.to_string().contains("not enough memory"), "{error}");
    assert!(
        error.to_string().contains("100 MiB are available"),
        "{error}"
    );
    let failed = &world
        .stores
        .deployments()
        .recent(world.app, 1)
        .await
        .unwrap()[0];
    // Stopped at step 5, before anything was built or started.
    assert_eq!((failed.status, failed.step), (RunStatus::Failed, 5));
    assert!(world.instances.of_app(world.app).is_empty());
}

#[tokio::test]
async fn data_that_stays_in_a_country_is_refused_elsewhere_before_the_build() {
    use hostrix_contracts::cloud::{
        Change, NewResource, Operation, RegionSpec, ResourceKind, ResourceStore as _,
    };

    let mut world = world_with(|deployer, _| {
        deployer.kept_in = vec![KeptIn {
            name: "bucket".into(),
            country: Some("US".into()),
        }];
    })
    .await;
    let resources = world.stores.resources();
    resources.ensure_local().await.unwrap();
    let ask = |world: &mut World, placement: &str| {
        let manifest = format!("{MANIFEST}\n[placement]\n{placement}\n");
        world.origin.commit("hostrix.toml", &manifest);
        world.origin.commits.last().unwrap().clone()
    };
    let deployed = async |world: &World, commit: &str| {
        let app = world.app;
        let done = world.deployer.deploy(app, commit, Trigger::Manual).await;
        done.map_err(|e| e.to_string())
    };

    // The country of this server is not said, then it is; the backups go
    // elsewhere.
    let commit = ask(&mut world, "countries = [\"FR\"]");
    let refused = deployed(&world, &commit).await.unwrap_err();
    assert!(
        refused.contains("country of the region `local`"),
        "{refused}"
    );
    let regions = hostrix_contracts::cloud::Filter::kind(ResourceKind::Region);
    let local = resources.list(&regions).await.unwrap().remove(0);
    let france = RegionSpec {
        title: String::new(),
        country: Some("FR".into()),
    };
    let here = Change::Update {
        id: local.id,
        expect: None,
        spec: Some(serde_json::to_value(&france).unwrap()),
        capacity: None,
    };
    resources
        .apply(&Operation::new("here", here))
        .await
        .unwrap();
    let refused = deployed(&world, &commit).await.unwrap_err();
    assert!(refused.contains("`bucket`, in US"), "{refused}");
    assert!(world.instances.of_app(world.app).is_empty());

    // A region that is not one, then one this server is not in: containers
    // stay here, and so does what does not ask for the nodes.
    let commit = ask(&mut world, "nodes = true\nregions = [\"paris\"]");
    let refused = deployed(&world, &commit).await.unwrap_err();
    assert!(refused.contains("there is no region paris"), "{refused}");
    let new = NewResource::new(ResourceKind::Region, "paris");
    let paris = Operation::create("paris", new.spec(&france).unwrap());
    resources.apply(&paris).await.unwrap();
    let asked = Placement {
        nodes: true,
        regions: vec!["paris".into()],
        ..Placement::default()
    };
    let of = async |mode| world.deployer.may_run(&asked, mode).await;
    of(ExecutionMode::Native).await.unwrap();
    let refused = of(ExecutionMode::Container).await.unwrap_err().to_string();
    assert!(refused.contains("on this server only"), "{refused}");

    // Both countries: it goes live.
    let commit = ask(&mut world, "countries = [\"FR\", \"US\"]");
    deployed(&world, &commit).await.unwrap();
}

/// Serves the files of a folder as downloads.
#[derive(Debug)]
struct LocalFiles(std::path::PathBuf);

#[async_trait::async_trait]
impl hostrix_dependency::install::Fetch for LocalFiles {
    async fn text(&self, url: &str) -> HostrixResult<String> {
        Ok(std::fs::read_to_string(
            self.0.join(url.rsplit('/').next().unwrap()),
        )?)
    }

    async fn download(&self, url: &str, dest: &std::path::Path) -> HostrixResult<()> {
        std::fs::copy(self.0.join(url.rsplit('/').next().unwrap()), dest)?;
        Ok(())
    }
}

#[tokio::test]
async fn a_runtime_hostrix_installs_serves_the_build_and_the_instances() {
    use hostrix_dependency::install::{FixedReleases, Installer, Release};
    // The server has no Python: HOSTRIX installs one, a python3 that says
    // it is the one installed, then runs the real one.
    let system = std::env::var("PATH")
        .unwrap()
        .split(':')
        .map(|dir| std::path::Path::new(dir).join("python3"))
        .find(|p| p.is_file())
        .expect("python3");
    let downloads = tempfile::tempdir().unwrap();
    let top = downloads.path().join("python-3.13.9/bin");
    std::fs::create_dir_all(&top).unwrap();
    std::fs::write(
        top.join("python3"),
        format!(
            "#!/bin/sh\necho \"$0\" > installed-python\nexec {} \"$@\"\n",
            system.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        top.join("python3"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let packed = std::process::Command::new("tar")
        .args(["-czf", "python.tar.gz", "python-3.13.9"])
        .current_dir(downloads.path())
        .status()
        .unwrap();
    assert!(packed.success());
    let sum = std::process::Command::new("sha256sum")
        .arg("python.tar.gz")
        .current_dir(downloads.path())
        .output()
        .unwrap();
    let sum = String::from_utf8(sum.stdout).unwrap()[..64].to_owned();
    let runtimes = downloads.path().join("runtimes");
    let installer = Installer::new(&runtimes, Arc::new(LocalFiles(downloads.path().into())))
        .with_source(
            hostrix_dependency::Runtime::Python,
            Arc::new(FixedReleases(vec![Release {
                version: hostrix_dependency::Version::new(3, 13, 9),
                url: "https://example.com/python.tar.gz".into(),
                sha256: Some(sum),
                checksums_url: None,
                signature_url: None,
                layout: Default::default(),
                parts: Vec::new(),
            }])),
        );
    let world = world_with(|deployer, _| {
        deployer.toolbox.installer = Some(Arc::new(installer));
        deployer.probe = Arc::new(hostrix_dependency::choice::FixedProbe(
            hostrix_dependency::Capabilities {
                runtimes: Default::default(),
                ..python_server()
            },
        ));
    })
    .await;
    let commit = world.origin.commits.last().unwrap().clone();
    let deployed = world
        .deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();

    // The release keeps it first in its PATH; the instance ran it.
    let release = world.stores.releases().get(deployed.release).await.unwrap();
    let frozen = ReleaseConfig::parse(&release.config).unwrap();
    let bin = runtimes.join("python/3.13.9/bin");
    assert!(
        frozen.env["PATH"].starts_with(&format!("{}:", bin.display())),
        "{}",
        frozen.env["PATH"]
    );
    let running = live(&world);
    assert_eq!(running.len(), 1);
    let said = get(running[0].port, "/installed-python").await;
    assert!(
        said.contains(&bin.join("python3").display().to_string()),
        "{said}"
    );

    // Its runtime gone (a new server), the release counts as not built.
    assert!(world.deployer.still_built(world.app, &frozen).await);
    std::fs::remove_dir_all(runtimes.join("python")).unwrap();
    assert!(!world.deployer.still_built(world.app, &frozen).await);
}

#[tokio::test]
async fn a_runtime_the_server_has_is_not_installed_again() {
    // An installer that knows no Python: the server's is used.
    let dir = tempfile::tempdir().unwrap();
    let installer = hostrix_dependency::install::Installer::new(
        dir.path(),
        Arc::new(LocalFiles(dir.path().into())),
    );
    let world =
        world_with(|deployer, _| deployer.toolbox.installer = Some(Arc::new(installer))).await;
    let commit = world.origin.commits.last().unwrap().clone();
    let deployed = world
        .deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let release = world.stores.releases().get(deployed.release).await.unwrap();
    let frozen = ReleaseConfig::parse(&release.config).unwrap();
    assert!(!frozen.env.contains_key("PATH"), "{:?}", frozen.env);
}

/// A node that says what it is asked, around this machine's.
struct Recording {
    inner: node::LocalNode,
    calls: std::sync::Mutex<Vec<String>>,
}

impl Recording {
    fn said(&self, call: &str) {
        self.calls.lock().unwrap().push(call.to_owned());
    }
}

#[async_trait::async_trait]
impl hostrix_contracts::node::DataPlane for Recording {
    fn node(&self) -> hostrix_contracts::node::NodeInfo {
        self.inner.node()
    }
    fn ports_free(&self, wanted: usize) -> bool {
        self.inner.ports_free(wanted)
    }
    fn port_range(&self) -> (u16, u16) {
        self.inner.port_range()
    }
    fn reserve(&self, app: AppId, instance: InstanceId) -> HostrixResult<u16> {
        self.said("reserve");
        self.inner.reserve(app, instance)
    }
    async fn start(&self, spec: &hostrix_contracts::model::InstanceSpec) -> HostrixResult<()> {
        self.said("start");
        self.inner.start(spec).await
    }
    async fn wait_healthy(
        &self,
        instance: InstanceId,
        port: u16,
        watch: &hostrix_contracts::node::HealthWatch,
    ) -> HostrixResult<()> {
        self.said("wait_healthy");
        self.inner.wait_healthy(instance, port, watch).await
    }
    fn keep(
        &self,
        spec: hostrix_contracts::model::InstanceSpec,
        watch: hostrix_contracts::node::HealthWatch,
    ) {
        self.said("keep");
        self.inner.keep(spec, watch);
    }
    async fn retire(&self, instance: InstanceId, grace: Duration) {
        self.said("retire");
        self.inner.retire(instance, grace).await;
    }
    fn forget(&self, instance: InstanceId) {
        self.said("forget");
        self.inner.forget(instance);
    }
    fn instance(&self, id: InstanceId) -> HostrixResult<hostrix_contracts::node::NodeInstance> {
        self.inner.instance(id)
    }
    fn instances_of(&self, app: AppId) -> Vec<hostrix_contracts::node::NodeInstance> {
        self.inner.instances_of(app)
    }
}

#[tokio::test]
async fn the_engine_reaches_the_node_only_through_the_data_plane() {
    let logs = tempfile::tempdir().unwrap();
    let instances = Instances::new(
        Arc::new(NativeRuntime::new(
            logs.path().join("logs"),
            Arc::new(SystemClock),
        )),
        Arc::new(hostrix_contracts::events::NoEvents),
        Arc::new(SystemClock),
    );
    let _ended = Ended(instances.clone());
    let recording = Arc::new(Recording {
        inner: node::LocalNode::new(instances, fresh_ports()),
        calls: std::sync::Mutex::default(),
    });
    let on_node = Arc::clone(&recording);
    let mut world = world_with(move |d, _| d.node = on_node).await;
    let first = world.origin.commits.last().unwrap().clone();
    world
        .deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(
        *recording.calls.lock().unwrap(),
        ["reserve", "start", "wait_healthy", "keep"]
    );

    // A new version: the same, the old instance retired (step 16) before the
    // new one is kept (step 17).
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    let deployed = world
        .deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(
        *recording.calls.lock().unwrap(),
        [
            "reserve",
            "start",
            "wait_healthy",
            "keep",
            "reserve",
            "start",
            "wait_healthy",
            "retire",
            "keep"
        ]
    );
    let live = recording.instances_of(world.app);
    assert!(live.iter().any(|i| i.id == deployed.instance
        && i.status.state == hostrix_contracts::model::InstanceState::Running));
    for instance in live {
        recording.retire(instance.id, Duration::from_secs(5)).await;
    }
}

#[tokio::test]
async fn what_the_project_needs_is_proposed_then_applies_once_decided() {
    let mut world = world().await;
    let dir = tempfile::tempdir().unwrap();
    let vault = hostrix_secrets::Vault::new(
        world.stores.clone(),
        hostrix_secrets::Keyring::open(&dir.path().join("secrets")).unwrap(),
    );
    let mut deployer = world.deployer.clone();
    deployer.secrets = Some(vault.clone());
    world
        .origin
        .commit(".env.example", "GREETING=hello\nAPI_TOKEN=\n");
    let commit = world.origin.commits.last().unwrap().clone();

    // Nothing decided: proposed, nothing applied, the deployment goes on.
    deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let needs = world.stores.needs();
    let proposal = needs.proposal(world.app).await.unwrap().unwrap();
    assert_eq!(proposal.commit, commit);
    let proposal: hostrix_manifest::proposal::Proposal =
        serde_json::from_str(&proposal.body).unwrap();
    let token = proposal.item("env.API_TOKEN").unwrap();
    assert!(token.required);
    assert_eq!(token.area, hostrix_manifest::proposal::Area::Secret);
    assert_eq!(proposal.item("env.GREETING").unwrap().value, "hello");

    // Decided: the greeting changed, the token expected.
    needs
        .decide(world.app, "env.GREETING", "modified", Some("bonjour"), None)
        .await
        .unwrap();
    needs
        .decide(world.app, "env.API_TOKEN", "accepted", None, None)
        .await
        .unwrap();
    let error = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid input: the application expects API_TOKEN: set it in the secrets of the \
         application, or in [env] of hostrix.toml"
    );
    // Nothing was built.
    let failed = &world
        .stores
        .deployments()
        .recent(world.app, 1)
        .await
        .unwrap()[0];
    assert_eq!(failed.status, RunStatus::Failed);
    assert!(failed.step <= 6, "{failed:?}");

    // Given: it deploys, with the value chosen.
    vault
        .set(
            world.app,
            "API_TOKEN",
            &Secret::new("tok-needed-0001".into()),
            None,
        )
        .await
        .unwrap();
    let deployed = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let release = world.stores.releases().get(deployed.release).await.unwrap();
    let frozen = serde_json::to_string(&release.config).unwrap();
    assert!(
        frozen.contains("GREETING") && frozen.contains("bonjour"),
        "{frozen}"
    );
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn two_applications_of_one_repository_have_each_their_folder() {
    let mut world = world().await;
    world.origin.commit("backend/VERSION", "of the backend");
    let starts = r#"{"scripts":{"start":"node a.js"}}"#;
    world.origin.commit("backend/package.json", starts);
    world.origin.commit("frontend/package.json", starts);
    let own = MANIFEST.replace("built from", "backend, built from");
    let commit = world.origin.commit("backend/hostrix.toml", &own);
    let new = NewApp::new("backend")
        .repository("acme/shop")
        .branch("main");
    let backend = world.stores.apps().create(new).await.unwrap();
    world.stores.apps().give_repository(&backend).await.unwrap();
    let needs = world.stores.needs();
    needs
        .decide(backend.id, "app.root", "modified", Some("backend"), None)
        .await
        .unwrap();

    for (app, says) in [
        (backend.id, "backend, built from of the backend"),
        (world.app, "built from 1"),
        (backend.id, "backend, built from of the backend"),
    ] {
        let deployed = world
            .deployer
            .deploy(app, &commit, Trigger::Manual)
            .await
            .unwrap();
        let port = deployed.url.rsplit(':').next().unwrap().parse().unwrap();
        assert!(get(port, "/built.txt").await.contains(says), "{says}");
    }
    let proposal = needs.proposal(backend.id).await.unwrap().unwrap();
    assert!(proposal.body.contains("app.root"), "{}", proposal.body);

    // What is pushed for one is nothing to the other.
    let site = world.origin.commit("frontend/new.html", "new");
    let kept = world.deployer.clone();
    let aside = |app, commit: String| {
        let deployer = kept.clone();
        async move {
            let aside = deployer.left_aside(app, "production", Some("main"), &commit);
            aside.await.unwrap()
        }
    };
    let why = aside(backend.id, site.clone()).await.unwrap();
    assert!(why.contains("nothing changed for backend"), "{why}");
    assert_eq!(aside(world.app, site).await, None, "it has the root");
    let leaves = |commit| kept.leaves(backend.id, "production", None, commit);
    let last = world.origin.commits.last().unwrap().clone();
    assert!(leaves(&last).await);
    let unknown = "0".repeat(40);
    assert!(!leaves(&unknown).await, "not known: it is deployed");
    let shared = world.origin.commit("shared/words.txt", "new");
    assert_eq!(aside(backend.id, shared).await, None);

    // Nor what its own file does not want.
    for (said, why) in [
        ("auto = false", "auto = false"),
        ("branch = \"prod\"", "prod"),
    ] {
        let text = format!("{own}[deploy]\n{said}\n");
        let commit = world.origin.commit("backend/hostrix.toml", &text);
        let told = aside(backend.id, commit.clone()).await.unwrap();
        assert!(told.contains(why), "{told}");
        assert_eq!(aside(world.app, commit).await, None);
    }
    for app in [backend.id, world.app] {
        world
            .instances
            .stop_app(app, Duration::from_secs(5))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn the_same_files_with_the_same_settings_are_built_once() {
    let mut world = world().await;
    let step = |deployed: &Deployed, n: usize| deployed.steps[n - 1].clone();
    let first_commit = world.origin.commits.last().unwrap().clone();
    let first = world
        .deployer
        .deploy(world.app, &first_commit, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(step(&first, 7).status, StepStatus::Succeeded);
    let first_build = world
        .stores
        .releases()
        .get(first.release)
        .await
        .unwrap()
        .build;

    // Deployed again: reused, and said so.
    let again = world
        .deployer
        .deploy(world.app, &first_commit, Trigger::Manual)
        .await
        .unwrap();
    for n in [7, 8, 9] {
        assert_eq!(step(&again, n).status, StepStatus::Skipped, "step {n}");
    }
    assert_eq!(
        step(&again, 7).note.unwrap(),
        format!(
            "build {first_build} was made from the same files with the same settings: its \
             artifact is reused"
        )
    );
    assert_eq!(step(&again, 10).status, StepStatus::Succeeded);
    let release = world.stores.releases().get(again.release).await.unwrap();
    assert_eq!(release.build, first_build, "the release runs that artifact");
    assert!(
        get(live(&world)[0].port, "/built.txt")
            .await
            .contains("built from 1")
    );

    // What it reads elsewhere may have changed: built again when it is asked.
    // Asked three times while another goes on, once; three times at once, too.
    let turn = world.deployer.turn_of(world.app);
    let going = turn.lock().await;
    let mut asked = Vec::new();
    for _ in 0..3 {
        let deployer = world.deployer.clone();
        let (app, commit) = (world.app, first_commit.clone());
        asked.push(tokio::spawn(async move {
            deployer
                .rebuild_requested(app, "production", Some(&commit), Trigger::Hook)
                .await
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(going);
    let mut done = Vec::new();
    for one in asked {
        done.extend(one.await.unwrap().unwrap());
    }
    assert_eq!(done.len(), 1);
    assert_eq!(step(&done[0], 7).status, StepStatus::Succeeded);
    let release = world.stores.releases().get(done[0].release).await.unwrap();
    assert_ne!(release.build, first_build);
    let deployments = world.stores.deployments();
    let last = deployments.recent(world.app, 1).await.unwrap().remove(0);
    assert_eq!(last.trigger, Trigger::Hook);
    let ask = || {
        let deployer = &world.deployer;
        deployer.rebuild_requested(world.app, "production", None, Trigger::Hook)
    };
    let (one, two, three) = tokio::join!(ask(), ask(), ask());
    let done = [one, two, three].map(|asked| asked.unwrap());
    let done: Vec<Deployed> = done.into_iter().flatten().collect();
    assert_eq!(done.len(), 1);
    let release = world.stores.releases().get(done[0].release).await.unwrap();
    let first_build = release.build;

    // Another commit with the same files (a change, then its revert): reused.
    world.origin.commit("VERSION", "2");
    let back = world.origin.commit("VERSION", "1");
    let reverted = world
        .deployer
        .deploy(world.app, &back, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(step(&reverted, 7).status, StepStatus::Skipped);
    // Said to serve, whatever commit its artifact was built from.
    let release = world.stores.releases().get(reverted.release).await.unwrap();
    assert_eq!(release.build, first_build);
    let commit = world.stores.releases().commit(&release).await.unwrap();
    assert_eq!(commit, back);

    // Other files: built.
    let changed = world.origin.commit("VERSION", "3");
    let built = world
        .deployer
        .deploy(world.app, &changed, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(step(&built, 7).status, StepStatus::Succeeded);
    assert!(
        get(live(&world)[0].port, "/built.txt")
            .await
            .contains("built from 3")
    );

    // An artifact gone (or altered) is not reused: built again.
    let third_build = world
        .stores
        .releases()
        .get(built.release)
        .await
        .unwrap()
        .build;
    let stored = world
        .deployer
        .artifacts
        .get(world.app, third_build)
        .await
        .unwrap();
    std::fs::write(
        world.deployer.artifacts.files(&stored).join("built.txt"),
        "tampered",
    )
    .unwrap();
    let rebuilt = world
        .deployer
        .deploy(world.app, &changed, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(step(&rebuilt, 7).status, StepStatus::Succeeded);
    assert!(
        get(live(&world)[0].port, "/built.txt")
            .await
            .contains("built from 3")
    );
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn each_environment_deploys_runs_and_goes_on_its_own() {
    let mut world = world().await;
    let dir = tempfile::tempdir().unwrap();
    let vault = hostrix_secrets::Vault::new(
        world.stores.clone(),
        hostrix_secrets::Keyring::open(&dir.path().join("secrets")).unwrap(),
    );
    let mut deployer = world.deployer.clone();
    deployer.secrets = Some(vault.clone());
    vault
        .set(
            world.app,
            "API_TOKEN",
            &Secret::new("shared-token".into()),
            None,
        )
        .await
        .unwrap();
    vault
        .set(
            world.app,
            "API_TOKEN@staging",
            &Secret::new("staging-token".into()),
            None,
        )
        .await
        .unwrap();
    // Each instance writes the token and the greeting it got.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace(
            "command = \"exec python3",
            "command = \"d=$(mktemp -d) && cp built.txt \\\"$d\\\" && printf %s \\\"$API_TOKEN $GREETING\\\" > \\\"$d/seen.txt\\\" && cd \\\"$d\\\" && exec python3",
        ),
    );
    let commit = world.origin.commits.last().unwrap().clone();
    let staging = world
        .stores
        .environments()
        .create(world.app, "staging")
        .await
        .unwrap();
    let mut settings = world
        .stores
        .environments()
        .settings(staging.id)
        .await
        .unwrap();
    settings.branch = Some("develop".into());
    settings.auto_deploy = true;
    settings.env = r#"{"GREETING":"hello staging"}"#.into();
    world
        .stores
        .environments()
        .set_settings(settings)
        .await
        .unwrap();

    deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let production_instances = live(&world);
    deployer
        .deploy_to(world.app, "staging", &commit, Trigger::Manual)
        .await
        .unwrap();

    // Both run, each with its own secrets and variables.
    let all = live(&world);
    assert_eq!(all.len(), 2, "production kept running: {all:?}");
    let mut seen = Vec::new();
    for instance in &all {
        seen.push(get(instance.port, "/seen.txt").await);
    }
    assert!(
        seen.iter()
            .any(|s| s.contains("shared-token ") && !s.contains("staging")),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|s| s.contains("staging-token hello staging")),
        "{seen:?}"
    );
    let environment = world.stores.environments().get(staging.id).await.unwrap();
    assert!(environment.current_release.is_some());
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_ne!(production.current_release, environment.current_release);

    // Deployed again, staging replaces its own instance only.
    deployer
        .deploy_to(world.app, "staging", &commit, Trigger::Manual)
        .await
        .unwrap();
    let after = live(&world);
    assert_eq!(after.len(), 2);
    assert!(after.iter().any(|i| i.id == production_instances[0].id));

    // Started again, or back to the release before: itself only, too.
    let now = async || world.stores.environments().get(staging.id).await.unwrap();
    let second = now().await.current_release;
    deployer
        .restart_environment(world.app, "staging")
        .await
        .unwrap();
    assert_eq!(now().await.current_release, second);
    deployer
        .roll_back(world.app, "staging", None, false)
        .await
        .unwrap();
    assert_eq!(now().await.current_release, environment.current_release);
    let back = live(&world);
    assert_eq!(back.len(), 2);
    assert!(back.iter().any(|i| i.id == production_instances[0].id));

    // A push to develop deploys staging; production follows its own branch.
    assert_eq!(
        deployer.following(world.app, "develop").await.unwrap(),
        ["staging"]
    );
    assert!(
        deployer
            .following(world.app, "main")
            .await
            .unwrap()
            .is_empty()
    );

    // Deleted: its instances stop, production goes on.
    world
        .stores
        .environments()
        .delete(staging.id)
        .await
        .unwrap();
    assert_eq!(
        deployer
            .retire_environment(world.app, staging.id)
            .await
            .unwrap(),
        1
    );
    let left = live(&world);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, production_instances[0].id);
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_pull_request_gets_its_preview_until_it_is_closed_or_expires() {
    let mut world = world().await;
    let mut deployer = world.deployer.clone();
    deployer.previews = hostrix_deploy_previews();
    deployer.proxy = Some(Arc::new(Routes::default()));
    let first = world.origin.commits.last().unwrap().clone();

    // Off: nothing.
    assert!(
        world
            .deployer
            .preview(world.app, 7, "feature", &first)
            .await
            .is_err()
    );

    // Opened: its environment, its address, deployed.
    let deployed = deployer
        .preview(world.app, 7, "feature", &first)
        .await
        .unwrap();
    let environment = world
        .stores
        .environments()
        .named(world.app, "preview-7")
        .await
        .unwrap();
    assert_eq!(
        world
            .stores
            .releases()
            .get(deployed.release)
            .await
            .unwrap()
            .environment,
        environment.id
    );
    let previews = world.stores.previews().of_app(world.app).await.unwrap();
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].number, 7);
    assert_eq!(previews[0].head_commit, first);
    let url = previews[0].url.clone().unwrap();
    let domain = world.stores.domains().by_hostname(&url).await.unwrap();
    assert_eq!(url, "preview-7-shop.apps.example.com");
    assert!(domain.verified);
    assert_eq!(domain.environment, environment.id);
    assert_eq!(live(&world).len(), 1);
    // The search engines are not to show it.
    let front = Front::default();
    let unlisted = async |environment| {
        let routes = deployer.routes_to(world.app, environment, &[], &[], &front);
        let routes = routes.await.unwrap();
        routes.iter().map(|r| r.unlisted).collect::<Vec<_>>()
    };
    assert_eq!(unlisted(environment.id).await, [true]);
    // Closed for works: said to its routes, and to those that come after.
    let environments = world.stores.environments();
    let shut = async || {
        let routes = deployer.proxy.as_ref().unwrap().routes().await.unwrap();
        let route = routes.into_iter().find(|route| route.domain == url);
        route.unwrap().closed
    };
    assert_eq!(shut().await, None);
    environments.close(environment.id, "Works").await.unwrap();
    deployer.doors_of(world.app, "preview-7").await.unwrap();
    assert_eq!(shut().await.as_deref(), Some("Works"));
    deployer.reroute(world.app).await.unwrap();
    assert_eq!(shut().await.as_deref(), Some("Works"));
    assert!(environments.open(environment.id).await.unwrap());
    deployer.doors_of(world.app, "preview-7").await.unwrap();
    assert_eq!(shut().await, None);
    // Its visitors asked for a password: who comes in is asked for a month,
    // or as its repository says.
    environments
        .lock(environment.id, "hash".into())
        .await
        .unwrap();
    let asked = async |front: &Front| {
        let routes = deployer.routes_to(world.app, environment.id, &[], &[], front);
        routes.await.unwrap()[0].access.clone()
    };
    let ours = asked(&front).await;
    assert_eq!(
        (ours.people, ours.session_hours),
        (Some(People::Members), Some(GUEST_HOURS))
    );
    let theirs = AccessPolicy {
        people: Some(People::SignedIn),
        public: vec!["/health".into()],
        session_hours: None,
    };
    let reserved = Front {
        access: theirs.clone(),
        ..Front::default()
    };
    assert_eq!(asked(&reserved).await, theirs);
    // What runs is asked at once, and opened at once.
    let asks = async || {
        let routes = deployer.proxy.as_ref().unwrap().routes().await.unwrap();
        let route = routes.into_iter().find(|route| route.domain == url);
        route.unwrap().access.people
    };
    assert_eq!(asks().await, None);
    deployer.doors_of(world.app, "preview-7").await.unwrap();
    assert_eq!(asks().await, Some(People::Members));
    assert!(environments.unlock(environment.id).await.unwrap());
    deployer.doors_of(world.app, "preview-7").await.unwrap();
    assert_eq!(asks().await, None);
    assert!(asked(&front).await.is_empty());
    // Production asks for one: its previews do too, unless they have theirs.
    let production = environments.production(world.app).await.unwrap();
    let locked = environments.lock(production.id, "of all".into());
    let locked = locked.await.unwrap();
    let door = async || {
        let change = deployer.doors_with_previews(world.app, &production.name);
        change.await.unwrap();
        environments.asked(environment.id).await.unwrap()
    };
    assert_eq!(door().await, Some(locked));
    assert_eq!(asks().await, Some(People::Members));
    let own = environments.lock(environment.id, "of its own".into());
    let own = own.await.unwrap();
    assert_eq!(door().await, Some(own));
    assert!(environments.unlock(environment.id).await.unwrap());
    assert!(environments.unlock(production.id).await.unwrap());
    assert_eq!(door().await, None);
    assert_eq!(asks().await, None);

    // Pushed to: the same environment, the new commit, its time again.
    let second = world.origin.commit("VERSION", "2");
    deployer
        .preview(world.app, 7, "feature", &second)
        .await
        .unwrap();
    let previews = world.stores.previews().of_app(world.app).await.unwrap();
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].head_commit, second);
    assert!(
        get(live(&world)[0].port, "/built.txt")
            .await
            .contains("built from 2")
    );

    // Another, which expires.
    deployer
        .preview(world.app, 8, "other", &second)
        .await
        .unwrap();
    assert_eq!(live(&world).len(), 2);
    assert_eq!(deployer.expire_previews().await.unwrap(), 0, "not yet");
    // Their time passes.
    for preview in world.stores.previews().of_app(world.app).await.unwrap() {
        world
            .stores
            .previews()
            .record(
                world.app,
                preview.environment,
                preview.number,
                &preview.head_branch,
                &preview.head_commit,
                preview.url.as_deref(),
                world.stores.now() - chrono::Duration::seconds(1),
            )
            .await
            .unwrap();
    }
    assert_eq!(deployer.expire_previews().await.unwrap(), 2);
    assert!(live(&world).is_empty());
    assert!(
        world
            .stores
            .previews()
            .of_app(world.app)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        world
            .stores
            .environments()
            .named(world.app, "preview-7")
            .await
            .is_err()
    );
    assert!(world.stores.domains().by_hostname(&url).await.is_err());

    // Closed: gone at once; closing again does nothing.
    deployer
        .preview(world.app, 9, "third", &second)
        .await
        .unwrap();
    assert!(deployer.close_preview(world.app, 9).await.unwrap());
    assert!(!deployer.close_preview(world.app, 9).await.unwrap());
    assert!(live(&world).is_empty());
}

/// Previews on, a day long, under `apps.example.com`.
fn hostrix_deploy_previews() -> crate::previews::PreviewSettings {
    crate::previews::PreviewSettings {
        enabled: true,
        ttl: Duration::from_secs(72 * 3600),
        base: Some("apps.example.com".into()),
    }
}

/// Records the backups asked for, or fails them.
#[derive(Default)]
struct Saves {
    asked: std::sync::Mutex<Vec<String>>,
    fail: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl crate::Safeguard for Saves {
    async fn save(&self, why: &str) -> HostrixResult<String> {
        self.asked.lock().unwrap().push(why.to_owned());
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            Err(HostrixError::Unavailable(
                "the bucket does not answer".into(),
            ))
        } else {
            Ok("backup-1".into())
        }
    }
}

#[tokio::test]
async fn a_change_of_runtime_is_checked_and_backed_up_first() {
    let world = world().await;
    let saves = Arc::new(Saves::default());
    let mut deployer = world.deployer.clone();
    deployer.safeguard = Some(saves.clone());
    let commit = world.origin.commits.last().unwrap().clone();
    let first = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();

    // No container engine here: refused before anything, the mode back.
    let error = deployer
        .switch_mode(world.app, Some(ExecutionMode::Container))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("no container engine"), "{error}");
    assert_eq!(world.stores.apps().get(world.app).await.unwrap().mode, None);
    assert!(saves.asked.lock().unwrap().is_empty(), "nothing done");

    // The backup fails: nothing changes either.
    saves.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = deployer
        .switch_mode(world.app, Some(ExecutionMode::Native))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the backup before the switch failed"),
        "{error}"
    );
    assert_eq!(world.stores.apps().get(world.app).await.unwrap().mode, None);
    let current = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap()
        .current_release;
    assert_eq!(
        current,
        Some(first.release),
        "the release before still runs"
    );

    // Backed up, then deployed again.
    saves.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    let switched = deployer
        .switch_mode(world.app, Some(ExecutionMode::Native))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(switched.release, first.release);
    let asked = saves.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2);
    assert!(
        asked[1].starts_with("before changing the runtime"),
        "{asked:?}"
    );
    assert_eq!(
        world.stores.apps().get(world.app).await.unwrap().mode,
        Some(ExecutionMode::Native)
    );
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn scaling_by_hand_stays_within_the_bounds_and_lasts() {
    let world = world().await;
    let commit = world.origin.commits.last().unwrap().clone();
    let first = world
        .deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(first.instances.len(), 1);
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    let frozen = |id| {
        let stores = world.stores.clone();
        async move { ReleaseConfig::parse(&stores.releases().get(id).await.unwrap().config).unwrap() }
    };

    // Out: three instances, the same build, nothing rebuilt.
    let out = world
        .deployer
        .scale(
            world.app,
            production.id,
            crate::Scale {
                instances: Some(3),
                ..crate::Scale::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.instances.len(), 3);
    let scaled = frozen(out.release).await;
    let before = frozen(first.release).await;
    assert_eq!(scaled.instances, 3);
    assert_eq!(scaled.artifact, before.artifact, "the same build");
    let skipped: Vec<_> = out
        .steps
        .iter()
        .filter(|s| s.status == hostrix_contracts::events::StepStatus::Skipped)
        .collect();
    assert!(skipped.len() >= 8, "nothing fetched nor built: {skipped:?}");

    // Up: more memory each; the instances stay three.
    let up = world
        .deployer
        .scale(
            world.app,
            production.id,
            crate::Scale {
                memory_mib: Some(256),
                ..crate::Scale::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    let scaled = frozen(up.release).await;
    assert_eq!((scaled.instances, scaled.limits.memory_mib), (3, Some(256)));
    // Nothing changes: nothing done.
    let same = world
        .deployer
        .scale(
            world.app,
            production.id,
            crate::Scale {
                memory_mib: Some(256),
                ..crate::Scale::default()
            },
        )
        .await
        .unwrap();
    assert!(same.is_none());

    // Bounds: from 1 to 2; three is refused, nothing changes.
    let mut bounds = world
        .stores
        .environments()
        .bounds(production.id)
        .await
        .unwrap();
    bounds.max_instances = 2;
    world
        .stores
        .environments()
        .set_bounds(bounds)
        .await
        .unwrap();
    let error = world
        .deployer
        .scale(
            world.app,
            production.id,
            crate::Scale {
                instances: Some(3),
                memory_mib: Some(128),
                ..crate::Scale::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("3 instances: production keeps from 1 to 2"),
        "{error}"
    );
    let settings = world
        .stores
        .environments()
        .settings(production.id)
        .await
        .unwrap();
    assert_eq!(
        (settings.instances, settings.memory_mib),
        (Some(3), Some(256))
    );

    // The next deployment keeps the scale, within the bounds now.
    let next = world
        .deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let kept = frozen(next.release).await;
    assert_eq!((kept.instances, kept.limits.memory_mib), (2, Some(256)));
    assert_eq!(next.instances.len(), 2);

    // Impossible bounds are refused.
    let mut wrong = world
        .stores
        .environments()
        .bounds(production.id)
        .await
        .unwrap();
    wrong.min_instances = 3;
    assert!(world.stores.environments().set_bounds(wrong).await.is_err());

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

/// A load given by the test.
struct Busy {
    each_percent: std::sync::Mutex<f64>,
    now: chrono::DateTime<chrono::Utc>,
}

impl crate::autoscale::LoadSource for Busy {
    fn load(&self, _app: AppId, window: Duration) -> Vec<crate::autoscale::Load> {
        let each = *self.each_percent.lock().unwrap();
        let secs = i64::try_from(window.as_secs()).unwrap();
        (0..=secs / 15)
            .rev()
            .map(|i| crate::autoscale::Load {
                at: self.now - chrono::Duration::seconds(i * 15),
                instances: 1,
                cpu_percent: each,
                memory_bytes: 64 * 1024 * 1024,
                beside: 0,
            })
            .collect()
    }

    fn free_memory_mib(&self) -> Option<u64> {
        Some(8192)
    }
}

#[tokio::test]
async fn busy_instances_get_company_by_themselves_within_the_bounds() {
    use hostrix_events::Filter;

    let world = world().await;
    let commit = world.origin.commits.last().unwrap().clone();
    world
        .deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    let source = Arc::new(Busy {
        each_percent: std::sync::Mutex::new(95.0),
        now: world.stores.clock().now(),
    });
    let limits = crate::autoscale::Limits {
        max_instances: 32,
        memory_reserve_mib: 512,
    };
    let autoscaler =
        crate::autoscale::Autoscaler::new(world.deployer.clone(), source.clone(), limits);

    // No policy: nothing, however busy.
    assert!(autoscaler.tick().await.unwrap().is_empty());

    let mut policy = world
        .stores
        .environments()
        .autoscaling(production.id)
        .await
        .unwrap();
    policy.enabled = true;
    world
        .stores
        .environments()
        .set_autoscaling(policy)
        .await
        .unwrap();
    let mut bounds = world
        .stores
        .environments()
        .bounds(production.id)
        .await
        .unwrap();
    bounds.max_instances = 2;
    world
        .stores
        .environments()
        .set_bounds(bounds)
        .await
        .unwrap();

    let done = autoscaler.tick().await.unwrap();
    assert!(
        matches!(
            done.as_slice(),
            [(_, crate::autoscale::Decision::Out { to: 2, .. })]
        ),
        "{done:?}"
    );
    let running = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap()
        .current_release
        .unwrap();
    let frozen =
        ReleaseConfig::parse(&world.stores.releases().get(running).await.unwrap().config).unwrap();
    assert_eq!(frozen.instances, 2);
    let said = world
        .bus
        .history(&Filter::all().app(world.app).kind("alert"));
    assert!(
        said.iter()
            .any(|e| matches!(&e.kind, EventKind::Alert { message, .. }
            if message.contains("production scaled to 2 instances by itself"))),
        "{said:?}"
    );
    // Cooling down: nothing more right away, even idle.
    *source.each_percent.lock().unwrap() = 1.0;
    assert!(autoscaler.tick().await.unwrap().is_empty());
    let policy = world
        .stores
        .environments()
        .autoscaling(production.id)
        .await
        .unwrap();
    assert!(policy.last_change_at.is_some());

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_standard_strategy_stops_first_and_brings_the_old_back_on_failure() {
    use hostrix_contracts::model::Strategy;

    let mut world = world().await;
    let deployer = world.deployer.clone();
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    world
        .stores
        .apps()
        .set_strategy(world.app, Some(Strategy::Standard))
        .await
        .unwrap();
    assert_eq!(
        world.stores.apps().strategy(world.app).await.unwrap(),
        Some(Strategy::Standard)
    );

    // On the nodes, whatever its repository says: here without any, it runs
    // on this server all the same.
    let apps = world.stores.apps();
    apps.set_on_nodes(world.app, Some(true)).await.unwrap();

    // Stopped first, then started: never two at once.
    let v2 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let stop_step = v2.steps.iter().find(|s| s.step == 16).unwrap();
    assert_eq!(
        stop_step.note.as_deref(),
        Some("1 stopped before the new ones started (standard strategy)"),
        "{:?}",
        v2.steps
    );
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v2.instance);
    assert_ne!(v2.instance, v1.instance);
    let release = world.stores.releases().get(v2.release).await.unwrap();
    let frozen = hostrix_release::ReleaseConfig::parse(&release.config).unwrap();
    assert!(frozen.placement.nodes);
    let apps = world.stores.apps();
    apps.set_on_nodes(world.app, Some(false)).await.unwrap();
    assert_eq!(apps.on_nodes(world.app).await.unwrap(), Some(false));
    apps.set_on_nodes(world.app, None).await.unwrap();
    assert_eq!(apps.on_nodes(world.app).await.unwrap(), None);

    // A release that fails: the one before runs again.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST
            .replace("path = \"/built.txt\"", "path = \"/missing\"")
            .replace("grace_secs = 30", "grace_secs = 2"),
    );
    let broken = world.origin.commits.last().unwrap().clone();
    let error = deployer
        .deploy(world.app, &broken, Trigger::Manual)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("did not become healthy"),
        "{error}"
    );
    let running = live(&world);
    assert_eq!(running.len(), 1, "the release before runs again");
    let current = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap()
        .current_release;
    assert_eq!(current, Some(v2.release));
    let port = world.instances.get(running[0].id).unwrap().port;
    assert!(get(port, "/built.txt").await.contains("built from 1"));

    world
        .stores
        .apps()
        .set_strategy(world.app, None)
        .await
        .unwrap();
    assert_eq!(world.stores.apps().strategy(world.app).await.unwrap(), None);

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn blue_green_keeps_the_release_before_ready_to_switch_back_at_once() {
    use hostrix_contracts::model::Strategy;

    let mut world = world_with(|deployer, _| {
        deployer.blue_green = crate::bluegreen::BlueGreen::new(Duration::from_secs(4));
    })
    .await;
    let deployer = world.deployer.clone();
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    world
        .stores
        .apps()
        .set_strategy(world.app, Some(Strategy::BlueGreen))
        .await
        .unwrap();
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();

    // Green prepared, checked, switched; blue kept ready.
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    let v2 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    let kept = v2.steps.iter().find(|s| s.step == 16).unwrap();
    assert!(
        kept.note
            .as_deref()
            .unwrap_or_default()
            .contains("kept ready"),
        "{:?}",
        v2.steps
    );
    let standby = deployer.blue_green.standby(production.id).unwrap();
    assert_eq!(standby.instances[0].0, v1.instance);
    assert_eq!(live(&world).len(), 2, "blue and green both run");
    let green_port = world.instances.get(v2.instance).unwrap().port;
    assert!(get(green_port, "/built.txt").await.contains("built from 2"));

    // Back at once: the same instance of v1, nothing started.
    let back = deployer.rollback(world.app, None).await.unwrap();
    assert_eq!(back.release, v1.release);
    assert_eq!(back.instances, vec![v1.instance], "not started again");
    assert!(
        back.steps
            .iter()
            .filter(|s| (2..=13).contains(&s.step))
            .all(|s| s.note.as_deref().unwrap_or_default().contains("kept ready")),
        "{:?}",
        back.steps
    );
    assert!(deployer.blue_green.standby(production.id).is_none());
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v1.instance);
    let current = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap()
        .current_release;
    assert_eq!(current, Some(v1.release));

    // Kept ready only for a while.
    let v3 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(live(&world).len(), 2);
    assert_eq!(deployer.expire_standby().await, 0, "not yet");
    tokio::time::sleep(Duration::from_millis(4200)).await;
    assert_eq!(deployer.expire_standby().await, 1);
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v3.instance);
    // Nothing kept: a rollback starts the release before again.
    let again = deployer.rollback(world.app, None).await.unwrap();
    assert_ne!(again.instances, vec![v1.instance]);

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

/// The background processes of `world` that run: their name and release.
fn beside(world: &World) -> Vec<(String, ReleaseId)> {
    let mut found: Vec<_> = live(world)
        .into_iter()
        .filter_map(|i| Some((i.process?, i.release)))
        .collect();
    found.sort();
    found
}

#[tokio::test]
async fn background_processes_follow_the_release_that_serves() {
    use hostrix_contracts::model::Strategy;

    let mut world = world_with(|deployer, _| {
        deployer.blue_green = crate::bluegreen::BlueGreen::new(Duration::from_secs(60));
    })
    .await;
    let deployer = world.deployer.clone();
    let manifest = format!(
        "{MANIFEST}\n[workers.queue]\ninstances = 2\n\n[workers.broken]\n\
         command = \"exec ./not-there\"\n\n[workers.clock]\ninstances = 0\n"
    );
    world.origin.commit("hostrix.toml", &manifest);
    let said = world._dir.path().join("said.txt");
    let procfile = format!(
        "web: false\nqueue: echo \"$HOSTRIX_PROCESS of $HOSTRIX_RELEASE\" >> {}; \
         exec sleep 600\nclock: exec sleep 600\nconsole: exec sleep 600\n",
        said.display()
    );
    world.origin.commit("Procfile", &procfile);
    let deploy = async |world: &World| {
        let commit = world.origin.commits.last().unwrap();
        let deployed = deployer.deploy(world.app, commit, Trigger::Manual).await;
        deployed.unwrap()
    };
    let v1 = deploy(&world).await;
    // Its web instances alone take the traffic.
    assert_eq!(v1.instances.len(), 1);
    let queues = |release| vec![("queue".to_owned(), release); 2];
    // The one that cannot start does not undo the rest; it stops a moment
    // later.
    let settle = async |world: &World| {
        for _ in 0..100 {
            deployer.node.refresh().await;
            if beside(world).iter().all(|(name, _)| name == "queue") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        beside(world)
    };
    assert_eq!(settle(&world).await, queues(v1.release));
    let web = world.instances.get(v1.instance).unwrap();
    assert_eq!(web.process, None);
    // Started is not yet written.
    let both = "queue of v1\n".repeat(2);
    let mut read = String::new();
    for _ in 0..200 {
        read = std::fs::read_to_string(&said).unwrap_or_default();
        if read == both {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(read, both);

    // Those of the release before are gone.
    world.origin.commit("VERSION", "2");
    let v2 = deploy(&world).await;
    assert_eq!(settle(&world).await, queues(v2.release));
    // More visitors, no more of them.
    let production = world.stores.environments().production(world.app).await;
    let production = production.unwrap().id;
    let scale = Scale {
        instances: Some(2),
        ..Default::default()
    };
    let v3 = deployer.scale(world.app, production, scale).await.unwrap();
    let v3 = v3.unwrap();
    assert_eq!(v3.instances.len(), 2);
    assert_eq!(settle(&world).await, queues(v3.release));

    // Started again, no more of them either: others.
    let ids = |world: &World| -> std::collections::BTreeSet<InstanceId> {
        let all = live(world).into_iter().filter(|i| i.process.is_some());
        all.map(|i| i.id).collect()
    };
    let before = ids(&world);
    let v3 = deployer.restart(world.app).await.unwrap();
    assert_eq!(settle(&world).await, queues(v3.release));
    assert!(before.is_disjoint(&ids(&world)));

    // The release kept ready answers nobody, and does nothing either.
    let stores = world.stores.apps();
    stores
        .set_strategy(world.app, Some(Strategy::BlueGreen))
        .await
        .unwrap();
    world.origin.commit("VERSION", "4");
    let v4 = deploy(&world).await;
    assert_eq!(settle(&world).await, queues(v4.release));
    let back = deployer.rollback(world.app, None).await.unwrap();
    assert_eq!(back.instances, v3.instances, "kept ready");
    assert_eq!(settle(&world).await, queues(v3.release));

    deployer.retire_app(world.app).await.unwrap();
    assert!(live(&world).is_empty());
}

#[tokio::test]
async fn the_command_of_a_release_runs_once_before_its_instances() {
    let mut world = world().await;
    let mut deployer = world.deployer.clone();
    deployer.previews = hostrix_deploy_previews();
    let ran = world._dir.path().join("ran.txt");
    let command = |last: &str| {
        let ran = ran.display();
        format!("web: false\nrelease: echo $HOSTRIX_PROCESS $HOSTRIX_RELEASE >> {ran}; {last}\n")
    };
    let said = || std::fs::read_to_string(&ran).unwrap_or_default();
    let commit = world.origin.commit("Procfile", &command("exit 0"));
    let v1 = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let v1 = v1.unwrap();
    assert_eq!(said(), "release v1\n");
    let started = v1.steps.iter().find(|s| s.step == 13).unwrap();
    let note = started.note.clone().unwrap_or_default();
    assert!(note.contains("ran first"), "{note}");
    assert_eq!(live(&world).len(), 1, "nothing is left of it");
    // The same again, or gone back to: it ran already.
    deployer.restart(world.app).await.unwrap();
    assert_eq!(said(), "release v1\n");

    // It fails: the release before goes on.
    let running = live(&world)[0].id;
    let commit = world.origin.commit("Procfile", &command("exit 4"));
    let error = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("ended with an error"), "{error}");
    assert_eq!(live(&world).len(), 1);
    assert_eq!(live(&world)[0].id, running);
    // It takes too long.
    let commit = world.origin.commit("Procfile", &command("sleep 60"));
    let manifest = format!("{MANIFEST}\n[deploy]\ncommand_timeout_secs = 1\n");
    assert_ne!(world.origin.commit("hostrix.toml", &manifest), commit);
    let commit = world.origin.commits.last().unwrap().clone();
    let error = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("still ran after 1 s"), "{error}");
    assert_eq!(live(&world).len(), 1);

    // A preview may have the database of production.
    std::fs::remove_file(&ran).unwrap();
    let preview = deployer.preview(world.app, 7, "feature", &commit).await;
    let preview = preview.unwrap();
    assert_eq!(said(), "");
    let started = preview.steps.iter().find(|s| s.step == 13).unwrap();
    let note = started.note.clone().unwrap_or_default();
    assert!(note.contains("not run in a preview"), "{note}");
    deployer.retire_app(world.app).await.unwrap();
}

#[tokio::test]
async fn a_command_runs_with_what_is_in_production() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    let within = Duration::from_secs(10);
    let nothing = deployer
        .run_command(world.app, InstanceId::new(), "true", within)
        .await;
    assert!(nothing.unwrap_err().to_string().contains("nothing was"));
    let ran = world._dir.path().join("ran.txt");
    let commit = (world.origin).commit("Procfile", "worker: exec sleep 600\n");
    let v1 = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    v1.unwrap();
    let command = format!(
        "echo $HOSTRIX_PROCESS $HOSTRIX_RELEASE >> {}",
        ran.display()
    );
    for _ in 0..5 {
        let done = deployer
            .run_command(world.app, InstanceId::new(), &command, within)
            .await;
        assert!(done.unwrap().starts_with("v1: done"));
    }
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap(),
        "task v1\n".repeat(5)
    );
    let known = |process: Option<&str>| {
        let all = deployer.node.instances_of(world.app);
        all.iter()
            .filter(|one| one.process.as_deref() == process)
            .count()
    };
    assert_eq!((known(None), known(Some("worker"))), (1, 1));
    assert!(known(Some("task")) <= 3, "the last ones, for their logs");
    let error = deployer
        .run_command(world.app, InstanceId::new(), "exit 3", within)
        .await;
    assert!(error.is_err());
    let soon = Duration::from_millis(300);
    let error = deployer
        .run_command(world.app, InstanceId::new(), "sleep 60", soon)
        .await;
    assert!(error.unwrap_err().to_string().contains("still ran"));
    assert_eq!(
        live(&world)
            .iter()
            .filter(|one| one.process.is_none())
            .count(),
        1
    );
    deployer.retire_app(world.app).await.unwrap();
}

#[tokio::test]
async fn a_bot_that_goes_on_running_is_in_service() {
    let mut world = world().await;
    let mut deployer = world.deployer.clone();
    deployer.previews = hostrix_deploy_previews();
    let manifest = |command: &str| {
        format!(
            "[app]\nstack = \"python\"\n[build]\ncommand = \"true\"\n[run]\n\
             command = \"{command}\"\n[health]\nrunning = true\ngrace_secs = 4\n"
        )
    };
    let commit = (world.origin).commit("hostrix.toml", &manifest("exec sleep 600"));
    let v1 = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let v1 = v1.unwrap();
    assert_eq!(live(&world)[0].id, v1.instance);
    // No request would wake it up.
    let now = Some(Duration::ZERO);
    assert!(!deployer.sleep(world.app, now).await.unwrap());
    // Its preview would answer in its place.
    let preview = deployer.preview(world.app, 7, "feature", &commit).await;
    let error = preview.unwrap_err().to_string();
    assert!(error.contains("in_previews"), "{error}");
    assert_eq!(live(&world).len(), 1);
    // One that does not go on.
    let commit = (world.origin).commit("hostrix.toml", &manifest("sleep 1; exit 0"));
    let error = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("it stopped at its start"), "{error}");
    deployer.retire_app(world.app).await.unwrap();
}

/// Opens its port, then loads the application: a server that forks, as many do.
const LATE_SERVER: &str = r#"
import os, socket, sys, time
held = socket.create_server(("127.0.0.1", int(os.environ["PORT"])))
time.sleep(1.2)
if os.environ.get("WHOLE") != "yes":
    sys.exit("DATABASE_URL is not set")
while True:
    asking, _ = held.accept()
    if asking.recv(1024):
        asking.sendall(b"HTTP/1.1 404 No\\r\\nContent-Length: 0\\r\\n\\r\\n")
    asking.close()
"#;

#[tokio::test]
async fn a_release_that_opens_its_port_and_stops_is_not_put_online() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    world.origin.commit("late.py", LATE_SERVER);
    let manifest = |whole: &str| {
        format!(
            "[app]\nstack = \"python\"\n[build]\ncommand = \"true\"\n[run]\n\
             command = \"exec python3 late.py\"\n[env]\nWHOLE = \"{whole}\"\n\
             [health]\ntcp = true\ngrace_secs = 20\n"
        )
    };
    let commit = (world.origin).commit("hostrix.toml", &manifest("yes"));
    let v1 = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let v1 = v1.unwrap();
    let commit = (world.origin).commit("hostrix.toml", &manifest("no"));
    let error = deployer.deploy(world.app, &commit, Trigger::Manual).await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("it stopped at its start"), "{error}");
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v1.instance, "the one before serves still");
    deployer.retire_app(world.app).await.unwrap();
}

/// An application whose answers say its version, and fail when it is `bad`.
const CANARY_SERVER: &str = r#"
import http.server, os
VERSION = open("VERSION").read().strip()
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def do_GET(self):
        up = self.path == "/up"
        body = VERSION.encode()
        self.send_response(500 if VERSION == "bad" and not up else 200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), H).serve_forever()
"#;

fn canary_manifest(observe_secs: u32, min_requests: u32) -> String {
    format!(
        "[app]\nstack = \"python\"\n[run]\ncommand = \"exec python3 server.py\"\n\
         [health]\npath = \"/up\"\ngrace_secs = 30\ninterval_secs = 1\ntimeout_secs = 1\n\
         [deploy]\nstrategy = \"canary\"\n\
         [canary]\ninitial_percent = 20\nsteps = [50]\nobserve_secs = {observe_secs}\n\
         min_requests = {min_requests}\n"
    )
}

/// Requests through the proxy until stopped; how many each version answered.
struct Clients {
    seen: Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Clients {
    fn start(port: u16) -> Self {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let seen: Arc<std::sync::Mutex<BTreeMap<String, usize>>> = Arc::default();
        let counted = Arc::clone(&seen);
        let task = tokio::spawn(async move {
            loop {
                let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                stream
                    .write_all(b"GET / HTTP/1.1\r\nHost: shop.com\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                let mut answer = String::new();
                let _ = stream.read_to_string(&mut answer).await;
                let version = answer.rsplit("\r\n\r\n").next().unwrap_or("").to_owned();
                *counted.lock().unwrap().entry(version).or_default() += 1;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        Clients { seen, task }
    }

    fn take(&self) -> BTreeMap<String, usize> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

/// `v1` running behind the real proxy at `shop.com`, with clients.
async fn canary_world(
    observe_secs: u32,
    min_requests: u32,
) -> (World, Deployer, Deployed, hostrix_proxy::HttpProxy, Clients) {
    proxied_world(&canary_manifest(observe_secs, min_requests)).await
}

/// The same, as `manifest` says.
async fn proxied_world(
    manifest: &str,
) -> (World, Deployer, Deployed, hostrix_proxy::HttpProxy, Clients) {
    let mut world = world().await;
    world.origin.commit("server.py", CANARY_SERVER);
    world.origin.commit("VERSION", "v1");
    world.origin.commit("hostrix.toml", manifest);
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    world
        .stores
        .domains()
        .add(production.id, "shop.com")
        .await
        .unwrap();
    let proxy = hostrix_proxy::HttpProxy::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = proxy.clone();
    tokio::spawn(async move {
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        serving
            .serve(listener, stopped, Duration::from_secs(1))
            .await
    });
    let mut deployer = world.deployer.clone();
    deployer.proxy = Some(Arc::new(proxy.clone()));
    let commit = world.origin.commits.last().unwrap().clone();
    // The first release: nothing to compare with, all the traffic at once.
    let v1 = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    (world, deployer, v1, proxy, Clients::start(port))
}

#[tokio::test]
async fn a_healthy_canary_takes_the_traffic_step_by_step() {
    use hostrix_events::Filter;

    let (mut world, deployer, v1, proxy, clients) = canary_world(1, 5).await;
    world.origin.commit("VERSION", "v2");
    let commit = world.origin.commits.last().unwrap().clone();
    clients.take();
    let v2 = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    let during = clients.take();
    assert!(during["v1"] > during["v2"], "a share only: {during:?}");
    let steps: Vec<(u32, u64, String)> = world
        .bus
        .history(&Filter::all().app(world.app).kind("canary_step"))
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::CanaryStep {
                percent,
                errors,
                outcome,
                ..
            } => Some((*percent, *errors, outcome.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps,
        [(20, 0, "next".to_owned()), (50, 0, "next".to_owned())]
    );
    // All of it now, the old instance stopped.
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v2.instance);
    let route = Proxy::routes(&proxy).await.unwrap().remove(0);
    assert_eq!(route.upstreams.len(), 1);
    assert!(route.weights.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    clients.take();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = clients.take();
    assert_eq!(after.keys().collect::<Vec<_>>(), ["v2"], "{after:?}");

    // A rollback does not go through the shares again.
    let started = std::time::Instant::now();
    let back = deployer.rollback(world.app, None).await.unwrap();
    assert_eq!(back.release, v1.release);
    let steps = world
        .bus
        .history(&Filter::all().app(world.app).kind("canary_step"));
    assert_eq!(steps.len(), 2, "at once ({:?})", started.elapsed());
    clients.task.abort();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn what_was_kept_of_a_release_goes_with_it() {
    let manifest = canary_manifest(1, 1).replace("\"canary\"", "\"zero_downtime\"")
        + "[edge]\ncache = true\n[[edge.rules]]\npath = \"/\"\nseconds = 3600\n"
        + "[access]\npeople = \"members\"\npublic = [\"/\"]\n";
    let (mut world, deployer, _, proxy, clients) = proxied_world(&manifest).await;
    let settled = async |version: &str| {
        tokio::time::sleep(Duration::from_millis(300)).await;
        clients.take();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let seen = clients.take();
        assert_eq!(seen.keys().collect::<Vec<_>>(), [version], "{seen:?}");
    };
    settled("v1").await;
    // Who enters goes with the release too.
    let route = Proxy::routes(&proxy).await.unwrap().remove(0);
    assert!(route.access.asks("/").is_none());
    assert!(route.access.asks("/orders").is_some());
    let counts = proxy.cache_counts(world.app).await.unwrap().unwrap();
    assert!(counts.hits > 10 && counts.misses == 1, "{counts:?}");
    world.origin.commit("VERSION", "v2");
    let commit = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    settled("v2").await;
    deployer.rollback(world.app, None).await.unwrap();
    settled("v1").await;
    clients.task.abort();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failing_canary_goes_back_before_its_time() {
    let (mut world, deployer, v1, proxy, clients) = canary_world(60, 10).await;
    world.origin.commit("VERSION", "bad");
    let commit = world.origin.commits.last().unwrap().clone();
    let started = std::time::Instant::now();
    let error = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("went back at 20%") && error.contains("requests failed (at most 2%)"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(40), "not the 60 s");
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v1.instance, "it never stopped");
    let route = Proxy::routes(&proxy).await.unwrap().remove(0);
    assert_eq!(route.upstreams, [format!("127.0.0.1:{}", running[0].port)]);
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    assert_eq!(production.current_release, Some(v1.release));
    assert_eq!(deployer.canaries.status(production.id), None);
    clients.task.abort();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_person_decides_of_a_canary_at_any_time() {
    let (mut world, deployer, v1, _proxy, clients) = canary_world(600, 1_000_000).await;
    let production = world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap();
    world.origin.commit("VERSION", "v2");
    let commit = world.origin.commits.last().unwrap().clone();
    for promote in [false, true] {
        let (canaries, id) = (deployer.canaries.clone(), production.id);
        let decided = tokio::spawn(async move {
            while !canaries.status(id).is_some_and(|c| c.requests > 0) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(canaries.status(id).unwrap().percent, 20);
            assert!(canaries.decide(id, promote));
        });
        let outcome = tokio::time::timeout(
            Duration::from_secs(60),
            deployer.deploy(world.app, &commit, Trigger::Manual),
        )
        .await
        .expect("decided long before its 600 s");
        decided.await.unwrap();
        let running = live(&world);
        assert_eq!(running.len(), 1);
        if promote {
            assert_eq!(running[0].id, outcome.unwrap().instance);
        } else {
            let error = outcome.unwrap_err().to_string();
            assert!(error.contains("a person sent it back"), "{error}");
            assert_eq!(running[0].id, v1.instance);
        }
    }
    clients.task.abort();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn applications_do_not_wait_for_each_other_but_keep_their_own_order() {
    let mut queues = crate::Queues::default();
    let (slow, quick) = (AppId::new(), AppId::new());
    let (release, held) = tokio::sync::oneshot::channel::<()>();
    let (say, mut said) = tokio::sync::mpsc::unbounded_channel();
    let tell = say.clone();
    queues.push(slow, async move {
        held.await.unwrap();
        tell.send("slow 1").unwrap();
    });
    let tell = say.clone();
    queues.push(slow, async move { tell.send("slow 2").unwrap() });
    queues.push(quick, async move { say.send("quick").unwrap() });
    assert_eq!(said.recv().await, Some("quick"), "not behind the slow one");
    release.send(()).unwrap();
    assert_eq!(said.recv().await, Some("slow 1"));
    assert_eq!(said.recv().await, Some("slow 2"));
}

#[tokio::test]
async fn a_destructive_migration_closes_the_way_back() {
    let mut world = world_with(|deployer, _| deployer.auto_rollback = true).await;
    let deployer = world.deployer.clone();
    world.origin.commit(
        "migrations/1_users.sql",
        "CREATE TABLE users (id int, age int);",
    );
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let production = v1_environment(&world).await;

    // One that only adds: back and forth as before.
    world
        .origin
        .commit("migrations/2_mail.sql", "ALTER TABLE users ADD mail text;");
    let second = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    let back = deployer.rollback(world.app, None).await.unwrap();
    assert_eq!(back.release, v1.release);
    let v3 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();

    // One that drops a column: said, and the way back closed.
    world
        .origin
        .commit("migrations/3_age.sql", "ALTER TABLE users DROP COLUMN age;");
    let third = world.origin.commits.last().unwrap().clone();
    let v4 = deployer
        .deploy(world.app, &third, Trigger::Manual)
        .await
        .unwrap();
    let alerts = || {
        world
            .bus
            .history(&Filter::all().app(world.app).kind("alert"))
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Alert { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(
        alerts()
            .iter()
            .any(|m| m.contains("migrations/3_age.sql (drops a column)")),
        "{:?}",
        alerts()
    );
    for to in [None, Some(3), Some(1)] {
        let error = deployer
            .rollback(world.app, to)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no longer matches the database: migrations/3_age.sql (drops a column)"),
            "{error}"
        );
    }
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v4.instance, "it serves on");
    // The automatic one does not go over it either, and says so.
    assert!(
        deployer
            .heal(world.app, v4.instance)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        alerts()
            .iter()
            .any(|m| m.contains("cannot be rolled back: ") && m.contains("3_age.sql")),
        "{:?}",
        alerts()
    );

    // A scale of it is not a new migration: back to v4 is allowed.
    let scaled = deployer
        .scale(
            world.app,
            production,
            crate::Scale {
                instances: Some(2),
                ..crate::Scale::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scaled.instances.len(), 2);
    let seen = hostrix_release::history(&world.stores, production, 50)
        .await
        .unwrap();
    let seen: Vec<(i64, bool, bool)> = seen
        .iter()
        .map(|r| (r.version, r.reversible, r.blocked.is_some()))
        .collect();
    assert_eq!(
        seen,
        [
            (5, true, false),
            (4, false, false),
            (3, true, true),
            (2, true, true),
            (1, true, true)
        ]
    );
    let back = deployer.rollback(world.app, Some(4)).await.unwrap();
    assert_eq!(back.release, v4.release);

    // A person who knows better.
    let back = deployer.force_rollback(world.app, Some(3)).await.unwrap();
    assert_eq!(back.release, v3.release);
    // And from there, going further is no worse, nor is going forward.
    deployer.rollback(world.app, Some(1)).await.unwrap();
    deployer.rollback(world.app, Some(4)).await.unwrap();

    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

async fn v1_environment(world: &World) -> hostrix_core::id::EnvironmentId {
    world
        .stores
        .environments()
        .production(world.app)
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn blue_green_does_not_switch_back_over_a_destructive_migration() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    world
        .stores
        .apps()
        .set_strategy(
            world.app,
            Some(hostrix_contracts::model::Strategy::BlueGreen),
        )
        .await
        .unwrap();
    world.origin.commit(
        "db/migrate/1_drop.rb",
        "def change\n  drop_table :old\nend\n",
    );
    let second = world.origin.commits.last().unwrap().clone();
    let v2 = deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    let production = v1_environment(&world).await;
    assert!(deployer.blue_green.standby(production).is_some());
    let error = deployer
        .rollback(world.app, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("1_drop.rb (drops a table)"), "{error}");
    let current = world.stores.environments().get(production).await.unwrap();
    assert_eq!(current.current_release, Some(v2.release));
    let back = deployer.force_rollback(world.app, None).await.unwrap();
    assert_eq!(back.instances, [v1.instance], "still at once");
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_route_that_cannot_be_served_leaves_everything_as_it_was() {
    let mut world = world().await;
    let production = v1_environment(&world).await;
    let shop = world
        .stores
        .domains()
        .add(production, "shop.com")
        .await
        .unwrap();
    // The database says it has a certificate, whose files are not there: a
    // server restored from a backup.
    world
        .stores
        .domains()
        .set_status(
            shop.id,
            true,
            hostrix_database::models::TlsStatus::Active,
            None,
        )
        .await
        .unwrap();
    let proxy = hostrix_proxy::HttpProxy::new().with_certificates(Default::default());
    let mut deployer = world.deployer.clone();
    deployer.proxy = Some(Arc::new(proxy.clone()));
    let first = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let routes = Proxy::routes(&proxy).await.unwrap();
    assert_eq!(routes.len(), 1, "it is served all the same");
    assert!(
        !routes[0].force_https,
        "not sent to a page that cannot open"
    );

    // Everything refused by the proxy: v1 serves on, and stays the one
    // recorded; the new instances are gone.
    struct Refusing(hostrix_proxy::HttpProxy);
    #[async_trait::async_trait]
    impl Proxy for Refusing {
        async fn set_route(&self, route: Route) -> HostrixResult<()> {
            self.0.set_route(route).await
        }
        async fn remove_route(&self, domain: &str) -> HostrixResult<()> {
            self.0.remove_route(domain).await
        }
        async fn routes(&self) -> HostrixResult<Vec<Route>> {
            Proxy::routes(&self.0).await
        }
        async fn apply(&self, _change: RouteChange) -> HostrixResult<RouteChange> {
            Err(HostrixError::Unavailable("refused".into()))
        }
    }
    deployer.proxy = Some(Arc::new(Refusing(proxy.clone())));
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    assert!(
        deployer
            .deploy(world.app, &second, Trigger::Manual)
            .await
            .is_err()
    );
    assert_eq!(Proxy::routes(&proxy).await.unwrap(), routes);
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, v1.instance);
    let place = world.stores.environments().get(production).await.unwrap();
    assert_eq!(place.current_release, Some(v1.release));

    // A switch undone: the routes of before, exactly.
    deployer.proxy = Some(Arc::new(proxy.clone()));
    let mut elsewhere = routes[0].clone();
    elsewhere.balance = hostrix_contracts::model::Balance::LeastConnections;
    let undo = proxy
        .apply(RouteChange {
            set: vec![elsewhere],
            remove: Vec::new(),
        })
        .await
        .unwrap();
    assert_ne!(Proxy::routes(&proxy).await.unwrap(), routes);
    deployer
        .switch_undone(world.app, Some(undo), true, &[running[0].port])
        .await;
    assert_eq!(Proxy::routes(&proxy).await.unwrap(), routes);

    // A domain removed goes, even when nothing answers any more.
    world.stores.domains().remove(shop.id).await.unwrap();
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
    deployer.reroute(world.app).await.unwrap();
    assert!(Proxy::routes(&proxy).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_application_starts_again_and_stays_stopped_in_quarantine() {
    let world = world().await;
    let deployer = world.deployer.clone();
    assert!(deployer.restart(world.app).await.is_err(), "nothing yet");
    assert_eq!(deployer.restart_running(world.app).await.unwrap(), 0);
    let commit = world.origin.commits.last().unwrap().clone();
    let v1 = deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();

    // Again: new instances of the same release, then the old ones stop.
    let again = deployer.restart(world.app).await.unwrap();
    assert_eq!(again.release, v1.release);
    let running = live(&world);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, again.instance);
    assert_ne!(again.instance, v1.instance);
    assert_eq!(deployer.restart_running(world.app).await.unwrap(), 1);
    let again = live(&world).remove(0);
    assert_ne!(again.id, running[0].id);

    // What works is not stopped.
    let error = deployer.quarantine(world.app, "why").await.unwrap_err();
    assert!(error.to_string().contains("is well"), "{error}");
    assert_eq!(live(&world).len(), 1);
    assert!(
        world
            .stores
            .apps()
            .quarantined(world.app)
            .await
            .unwrap()
            .is_none()
    );

    // Unwell: stopped, and nothing starts it again by itself.
    world.instances.health(again.id, false).unwrap();
    assert_eq!(deployer.quarantine(world.app, "why").await.unwrap(), 1);
    assert!(live(&world).is_empty());
    assert_eq!(deployer.restart_running(world.app).await.unwrap(), 0);
    assert!(deployer.restore(world.app).await.unwrap().is_none());
    assert!(
        live(&world).is_empty(),
        "not even after a restart of HOSTRIX"
    );

    // A person starts it again: over.
    deployer.restart(world.app).await.unwrap();
    assert_eq!(live(&world).len(), 1);
    assert!(
        world
            .stores
            .apps()
            .quarantined(world.app)
            .await
            .unwrap()
            .is_none()
    );
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

/// The artifact of the release running in the environment `name`.
async fn artifact_of(world: &World, name: &str) -> std::path::PathBuf {
    let environment = world
        .stores
        .environments()
        .named(world.app, name)
        .await
        .unwrap();
    let release = world
        .stores
        .releases()
        .get(environment.current_release.unwrap())
        .await
        .unwrap();
    ReleaseConfig::parse(&release.config)
        .unwrap()
        .artifact
        .location
        .into()
}

#[tokio::test]
async fn a_cleanup_keeps_what_runs_everywhere_and_the_way_back() {
    let mut world = world().await;
    let deployer = world.deployer.clone();
    world
        .stores
        .environments()
        .create(world.app, "staging")
        .await
        .unwrap();
    let first = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy_to(world.app, "staging", &first, Trigger::Manual)
        .await
        .unwrap();
    let staging = artifact_of(&world, "staging").await;
    // More releases of production than artifacts are kept.
    let mut production = Vec::new();
    for n in 0..7 {
        world.origin.commit("VERSION", &format!("p{n}"));
        let commit = world.origin.commits.last().unwrap().clone();
        deployer
            .deploy(world.app, &commit, Trigger::Manual)
            .await
            .unwrap();
        production.push(artifact_of(&world, "production").await);
    }
    assert!(
        staging.exists(),
        "what staging runs is not cleaned up by production"
    );
    assert!(production[4].exists());

    let cleaned = deployer.clean_up().await.unwrap();
    assert!(
        cleaned.artifacts >= 1 && cleaned.freed_bytes > 0,
        "{cleaned:?}"
    );
    assert!(staging.exists() && production[6].exists(), "they run");
    assert!(production[5].exists(), "the one to go back to");
    assert!(!production[4].exists());
    assert_eq!(deployer.clean_up().await.unwrap().artifacts, 0, "once");
    let (version, _) = deployer.back_to_healthy(world.app).await.unwrap();
    assert_eq!(version, 6);
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
    // Deleted, and nobody heard it: what was built of it goes.
    world.stores.apps().delete(world.app).await.unwrap();
    let cleaned = deployer.clean_up().await.unwrap();
    assert!(cleaned.artifacts >= 1 && cleaned.freed_bytes > 0);
    assert!(deployer.artifacts.every().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_damaged_artifact_is_built_again() {
    let world = world().await;
    let deployer = world.deployer.clone();
    let commit = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &commit, Trigger::Manual)
        .await
        .unwrap();
    assert!(
        deployer
            .rebuild_damaged(world.app)
            .await
            .unwrap()
            .is_empty(),
        "sound"
    );
    let damaged = artifact_of(&world, "production").await;
    let file = damaged.join("built.txt");
    let good = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, "something else").unwrap();
    // Written by the application itself, it is not damaged: it starts again.
    assert!(
        (deployer.rebuild_damaged(world.app).await.unwrap()).is_empty(),
        "written"
    );
    deployer.restart(world.app).await.unwrap();
    assert_eq!(artifact_of(&world, "production").await, damaged);
    let long_ago = std::time::SystemTime::UNIX_EPOCH;
    let written = std::fs::File::options().write(true).open(&file);
    written.unwrap().set_modified(long_ago).unwrap();
    assert!(deployer.restart(world.app).await.is_err(), "not as built");
    assert_eq!(
        deployer.rebuild_damaged(world.app).await.unwrap(),
        ["production"]
    );
    let again = artifact_of(&world, "production").await;
    assert_ne!(again, damaged, "built, not reused");
    assert_eq!(
        std::fs::read_to_string(again.join("built.txt")).unwrap(),
        good
    );
    assert_eq!(live(&world).len(), 1);
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn kept_apart_an_instance_learns_only_the_applications_it_was_given() {
    let mut world = world_with(|d, _| {
        d.network = Some(
            hostrix_network::Network::new(
                hostrix_network::ServicePorts::in_memory(23410..=23419),
                vec![std::net::IpAddr::from([127, 0, 0, 1])],
            )
            .restricted(None),
        );
    })
    .await;
    let deployer = world.deployer.clone();
    let network = deployer.network.clone().unwrap();
    // Another application, exposed beside the shop.
    let api = AppId::new();
    let api_port = network.expose(api, "api", Vec::new()).await.unwrap();
    // The shop writes what it learnt of itself and of the API.
    world.origin.commit(
        "hostrix.toml",
        &MANIFEST.replace(
            "command = \"exec python3",
            "command = \"d=$(mktemp -d) && cp built.txt \\\"$d\\\" && printf '%s|%s' \\\"$HOSTRIX_SERVICE_SHOP\\\" \\\"$HOSTRIX_SERVICE_API\\\" > \\\"$d/service.txt\\\" && cd \\\"$d\\\" && exec python3",
        ),
    );
    let first = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &first, Trigger::Manual)
        .await
        .unwrap();
    let port = network.port(world.app).unwrap();
    // Nothing was given: it does not know where the API is, exposed as it
    // is (and not yet where itself is: its first release).
    assert_eq!(get(port, "/service.txt").await.lines().last().unwrap(), "|");

    // Given the API: its next instances learn where it is.
    assert!(network.allow(world.app, api));
    world.origin.commit("VERSION", "2");
    let second = world.origin.commits.last().unwrap().clone();
    deployer
        .deploy(world.app, &second, Trigger::Manual)
        .await
        .unwrap();
    assert_eq!(
        get(port, "/service.txt").await.lines().last().unwrap(),
        format!("127.0.0.1:{port}|127.0.0.1:{api_port}")
    );
    // The plan for who keeps the server says the same.
    let plan = network.plan();
    let shop = plan.iter().find(|r| r.app == world.app).unwrap();
    assert_eq!(shop.reach, [port, api_port].into());
    assert_eq!(shop.own.len(), 1, "its one instance");
    world
        .instances
        .stop_app(world.app, Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_build_that_would_bring_a_vulnerability_is_refused_until_it_is_accepted() {
    use hostrix_security::advisories::{Advisory, Found, Rating, Simulated};
    use hostrix_security::compliance::{Compliance, Policy};
    use hostrix_security::parts::{Ecosystem, Part};
    use hostrix_security::watch::Watch;

    let known = Arc::new(Simulated::default());
    known.learn(Found {
        part: Part {
            from: Ecosystem::Pypi,
            name: "requests".into(),
            version: "2.19.1".into(),
        },
        advisory: Advisory {
            id: "GHSA-2".into(),
            aliases: Vec::new(),
            summary: "Credentials sent elsewhere".into(),
            rating: Rating::High,
            url: "https://osv.dev/GHSA-2".into(),
        },
        fixed: Some("2.20.0".into()),
    });
    let mut kept = None;
    let world = world_with(|deployer, _| {
        let watch = Watch::new(
            deployer.stores.clone(),
            Some(known),
            deployer.events.clone(),
            Rating::High,
        );
        kept = Some(watch.clone());
        let policy = Policy {
            vulnerabilities: Some(Rating::High),
            fix_days: 30,
            block: true,
            ..Default::default()
        };
        deployer.compliance = Some(Arc::new(Compliance::new(
            deployer.stores.clone(),
            policy,
            watch,
            false,
            deployer.events.clone(),
        )));
    })
    .await;
    let commit = world.origin.commits.last().unwrap().clone();
    let deploy = || world.deployer.deploy(world.app, &commit, Trigger::Manual);
    let refused = deploy().await.unwrap_err().to_string();
    assert!(refused.contains("requests 2.19.1: GHSA-2"), "{refused}");
    let last = world.stores.deployments().recent(world.app, 1).await;
    let last = last.unwrap();
    assert_eq!(last[0].status, RunStatus::Failed);
    assert_eq!(last[0].step, 5, "before the build");

    let watch = kept.unwrap();
    let accepted = watch.waive(world.app, "GHSA-2", "only in the tools", 7, None);
    accepted.await.unwrap();
    deploy().await.unwrap();
}

/// Nobody tells of the pushes: HOSTRIX looks, and says each new commit once.
#[tokio::test]
async fn the_branches_are_looked_at_for_what_nobody_told() {
    let mut world = world().await;
    let mut tips = crate::branches::Tips::default();
    let deployer = world.deployer.clone();
    let told = |world: &World| -> Vec<(String, String, bool)> {
        let all = world.bus.history(&Filter::all().kind("git_pushed"));
        let one = |event: &Arc<Event>| match &event.kind {
            EventKind::GitPushed {
                branch,
                commit,
                deploy,
                ..
            } => (branch.clone().unwrap(), commit.clone(), *deploy),
            other => panic!("{other:?}"),
        };
        all.iter().map(one).collect()
    };
    let mut app = world.stores.apps().get(world.app).await.unwrap();
    app.repository = Some("gitlab.com/acme/web/shop".into());
    let mut app = world.stores.apps().update(app).await.unwrap();

    // Never deployed: nothing begins by itself.
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );
    let deployments = world.stores.deployments();
    let production = world
        .stores
        .environments()
        .production(app.id)
        .await
        .unwrap();
    let deployed = async |commit: &str| {
        let made = deployments.create(production.id, commit, Trigger::Manual, None);
        made.await.unwrap();
    };
    let first = world.origin.commits.last().unwrap().clone();
    deployed(&first).await;
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );

    // A new commit is told of once, deployed or not.
    world.origin.commit("NEWS", "one");
    let second = world.origin.commits.last().unwrap().clone();
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );
    assert_eq!(told(&world), [("main".to_owned(), second.clone(), true)]);
    deployed(&second).await;
    // Back to the first by hand: it stays, after a restart too.
    deployed(&first).await;
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );
    let mut tips = crate::branches::Tips::default();
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );

    // GitHub has until the next look to tell of it itself.
    app.repository = Some("acme/shop".into());
    app = world.stores.apps().update(app).await.unwrap();
    world.origin.commit("NEWS", "two");
    let third = world.origin.commits.last().unwrap().clone();
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );
    deployed(&third).await;
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );
    world.origin.commit("NEWS", "three");
    let fourth = world.origin.commits.last().unwrap().clone();
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        deployer
            .look_at_branches(&world.bus, &mut tips)
            .await
            .unwrap(),
        1
    );
    assert_eq!(told(&world).last().unwrap().1, fourth);

    // GitHub told of it, and its turn to be deployed has not come.
    world.origin.commit("NEWS", "heard");
    let heard = world.origin.commits.last().unwrap().clone();
    let kind = EventKind::GitPushed {
        repository: "acme/shop".into(),
        branch: Some("main".into()),
        tag: None,
        commit: heard,
        pusher: "ana".into(),
        message: None,
        deploy: true,
    };
    let clock = deployer.clock.clone();
    (world.bus).publish(Event::new(clock.as_ref(), Some(app.id), kind));
    for _ in 0..2 {
        assert_eq!(
            deployer
                .look_at_branches(&world.bus, &mut tips)
                .await
                .unwrap(),
            0
        );
    }

    // Not followed: not looked at.
    app.auto_deploy = false;
    world.stores.apps().update(app).await.unwrap();
    world.origin.commit("NEWS", "four");
    for _ in 0..3 {
        assert_eq!(
            deployer
                .look_at_branches(&world.bus, &mut tips)
                .await
                .unwrap(),
            0
        );
    }
}
