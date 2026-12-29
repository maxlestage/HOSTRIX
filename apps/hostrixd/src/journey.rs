//! The journey of a recovery, whole: an application that breaks for real, on
//! real processes behind the real proxy, with the parts put together as
//! hostrixd does. The fault is seen, diagnosed, repaired within the policy
//! (or once a person agrees), the site answers again, and the incident tells
//! it all.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use hostrix_core::id::{AppId, UserId};
use hostrix_database::models::{IncidentRecord, RepairRecord, Trigger};
use hostrix_deploy::Deployer;
use hostrix_deploy::node::LocalNode;
use hostrix_git::testing::{Origin, origin};
use hostrix_healing::{Healer, how, state};
use hostrix_runtime::Instance;

use super::*;

/// Says its version, and crashes while the file `CRASH` exists.
const SERVER: &str = r#"
import http.server, os, threading, time
VERSION = open("VERSION").read().strip()
CRASH = os.environ["CRASH"]
if os.path.exists(CRASH): os._exit(3)
def look():
    while True:
        if os.path.exists(CRASH): os._exit(3)
        time.sleep(0.05)
threading.Thread(target=look, daemon=True).start()
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(VERSION)))
        self.end_headers()
        self.wfile.write(VERSION.encode())
    def do_POST(self):
        said = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        ours = self.headers.get("X-Hostrix-Token") == os.environ["HOSTRIX_CALL_TOKEN"]
        self.send_response(200 if ours else 403)
        self.send_header("Content-Length", str(len(said)))
        self.end_headers()
        self.wfile.write(said)
    def log_message(self, *a): pass
print("version", VERSION, "listens", flush=True)
http.server.ThreadingHTTPServer(("127.0.0.1", int(os.environ["PORT"])), H).serve_forever()
"#;

struct Journey {
    dir: tempfile::TempDir,
    origin: Origin,
    stores: Stores,
    deployer: Deployer,
    node: LocalNode,
    healer: Arc<Healer>,
    app: AppId,
    /// The port of the proxy.
    port: u16,
    stop: watch::Sender<bool>,
}

/// `shop`, whose version `v1` is live at `shop.com`, watched and healed as
/// `healing` says; the instances take their ports from `ports`, forty at
/// the most: two journeys at once are not to share any.
async fn journey(ports: u16, healing: &str) -> Journey {
    journey_on(ports, healing, false).await
}

/// The same; `on_a_node`: with the node `node-1` in the cluster, where the
/// instances run.
async fn journey_on(ports: u16, healing: &str, on_a_node: bool) -> Journey {
    let dir = tempfile::tempdir().unwrap();
    let config = HostrixConfig::from_toml_str(&format!(
        "[paths]\ndata_dir = {:?}\n[proxy]\napp_port_start = {ports}\napp_port_end = {}\n\
         [network]\nservice_port_start = {}\nservice_port_end = {}\n\
         [deployments]\nmin_free_disk_mib = 0\n{healing}",
        dir.path().display().to_string(),
        ports + 19,
        ports + 20,
        ports + 39,
    ))
    .unwrap();
    std::fs::create_dir_all(config.paths.secrets()).unwrap();
    let database = Arc::new(Database::open(database_options(&config)).unwrap());
    hostrix_database::migrations::migrate(&database)
        .await
        .unwrap();
    let clock: SharedClock = Arc::new(SystemClock);
    let stores = Stores::new(Arc::clone(&database), Arc::clone(&clock));
    let events = EventBus::new(256, 1000);
    let repositories = RepositoryCache::new(dir.path().join("repos"), Arc::clone(&clock));
    let (stop, stopped) = watch::channel(false);

    let proxy = hostrix_proxy::HttpProxy::new().with_certificates(Default::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(
        proxy
            .clone()
            .serve(listener, stopped.clone(), Duration::from_secs(1)),
    );
    let nodes = if on_a_node {
        let (registry, _) = cluster(&config, &stores, &clock, &events, &stopped, ports + 40).await;
        Some((registry, stopped.clone()))
    } else {
        None
    };
    let (mut deployer, node) = deployer(
        &config,
        &stores,
        repositories.clone(),
        &events,
        Arc::clone(&clock),
        Parts {
            secrets: hostrix_secrets::Vault::new(
                stores.clone(),
                hostrix_secrets::Keyring::open(&dir.path().join("vault")).unwrap(),
            ),
            proxy: proxy.clone(),
            storage: storage_of(&config),
            cgroups: None,
            nodes,
            edges: None,
            compliance: None,
        },
    )
    .unwrap();
    // The code comes from a local repository, and python is there.
    let mut origin = origin();
    let url = origin.url.clone();
    deployer.url_of = Arc::new(move |_: &str| url.clone());
    deployer.toolbox = hostrix_buildpacks::Toolbox::bare(dir.path().join("packaged"));
    deployer.probe = Arc::new(hostrix_dependency::choice::FixedProbe(python()));
    deployer.drain = Duration::from_millis(100);
    deployer.clone().follow(&events);
    tokio::spawn(node.supervisor().unwrap().clone().run(stopped.clone()));

    let monitor = Arc::new(
        hostrix_monitor::Monitor::new(
            stores.clone(),
            node.instances().clone(),
            events.clone(),
            Arc::clone(&clock),
        )
        .with_supervisor(node.supervisor().unwrap().clone())
        .with_activity(deployer.activity.clone())
        .with_proxy(Arc::new(proxy.clone()), port, None),
    );
    let healer = Healer::new(
        stores.clone(),
        hostrix_healing::Policies::from(&config),
        Arc::new(repair::Repairs {
            deployer: deployer.clone(),
            certifier: None,
            repositories,
            app_backups: None,
            restore: repair::RestoreRequest {
                marker: restore_marker(&config),
                snapshots: None,
                stop: Arc::default(),
            },
        }),
        events.clone(),
    );
    tokio::spawn(Arc::clone(&healer).follow(monitor.reports(), stopped.clone()));
    let recorder = hostrix_healing::Recorder {
        stores: stores.clone(),
        instances: node.instances().clone(),
        metrics: None,
        logs: None,
        node: deployer.node.node().name,
        events: events.clone(),
    };
    tokio::spawn(recorder.follow(monitor.reports(), Arc::clone(&events), stopped.clone()));
    tokio::spawn(monitor.run(Duration::from_millis(250), stopped));

    let app = stores
        .apps()
        .create(hostrix_database::stores::NewApp::new("shop").repository("acme/shop"))
        .await
        .unwrap();
    stores.apps().give_repository(&app).await.unwrap();
    let app = app.id;
    let production = stores.environments().production(app).await.unwrap();
    stores
        .domains()
        .add(production.id, "shop.com")
        .await
        .unwrap();
    origin.commit("server.py", SERVER);
    origin.commit(
        "hostrix.toml",
        &format!(
            "[app]\nstack = \"python\"\nmode = \"native\"\n\
             [run]\ncommand = \"exec python3 server.py\"\n\
             [health]\npath = \"/\"\ninterval_secs = 1\ntimeout_secs = 1\n\
             unhealthy_threshold = 2\ngrace_secs = 20\n\
             [placement]\nnodes = {on_a_node}\n[env]\nCRASH = {:?}\n",
            dir.path().join("crash").display().to_string()
        ),
    );
    let journey = Journey {
        dir,
        origin,
        stores,
        deployer,
        node,
        healer,
        app,
        port,
        stop,
    };
    let mut journey = journey;
    journey.goes_live("v1").await;
    journey
}

/// A cluster of this server and the node `node-1`, connected to it over
/// mutual TLS, whose instances take their ports from `ports`.
async fn cluster(
    config: &HostrixConfig,
    stores: &Stores,
    clock: &SharedClock,
    events: &Arc<EventBus>,
    stopped: &watch::Receiver<bool>,
    ports: u16,
) -> (
    hostrix_nodes::Registry,
    hostrix_databases::simulated::SimulatedServer,
) {
    use hostrix_agent_protocol::{Capacity, tls};
    use hostrix_nodes::agent::{FixedCapacity, NodeAgent};
    use hostrix_nodes::outpost::{Dialer, Outpost};

    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = free.local_addr().unwrap();
    drop(free);
    let mut config = config.clone();
    config.cluster.listen = Some(listen);
    let config = &config;
    let proxy = hostrix_proxy::HttpProxy::new();
    let registry = start_cluster(config, &proxy, 0, stores, clock, events, stopped.clone())
        .await
        .unwrap();
    let enrollment = registry.register("node-1", None).await.unwrap();
    let dir = config.paths.data_dir.join("node-1");
    let journal = Arc::new(hostrix_nodes::journal::Journal::open(&dir.join("state")).unwrap());
    let machine = hostrix_deploy::node::this_machine(
        &dir.join("logs"),
        ports..=ports + 19,
        None,
        Arc::clone(&journal) as Arc<dyn hostrix_contracts::events::EventSink>,
        Arc::clone(clock),
        None,
        Default::default(),
    )
    .unwrap();
    let control = hostrix_nodes::controls::Controls::parse(&listen.to_string()).unwrap();
    let dialer = Dialer::new(control, enrollment.credentials());
    let gives = hostrix_contracts::cloud::Capacity {
        cpu_millis: 4000,
        memory_mib: 4096,
        disk_mib: 40_000,
        gpus: 0,
    };
    let databases = hostrix_databases::simulated::SimulatedServer::new(gives);
    let agent = NodeAgent {
        name: enrollment.node.clone(),
        key: enrollment.protocol_key().unwrap(),
        node: Arc::new(machine.node),
        capacity: Arc::new(FixedCapacity(Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 4096,
            ports: 20,
        })),
        clock: Arc::clone(clock),
        heartbeat: Duration::from_secs(1),
        quiet: hostrix_nodes::agent::QUIET,
        software: env!("CARGO_PKG_VERSION").to_owned(),
        journal,
        updates: None,
        credentials: enrollment.credentials(),
        edge: None,
        databases: Some(Arc::new(NodeOnes(hostrix_databases::remote::Served::new(
            Arc::new(databases.clone()),
            Arc::new(NodeDial(dialer.clone())),
        )))),
        outpost: Some(Arc::new(Outpost::new(
            hostrix_artifacts::ArtifactStore::new(dir.join("artifacts"), Arc::clone(clock)),
            dir.join("runtimes"),
            dir.join("logs"),
            dialer,
        ))),
    };
    let config = tls::client_config(&enrollment.ca_pem, &enrollment.identity()).unwrap();
    let socket = tokio::net::TcpStream::connect(listen).await.unwrap();
    let stream = tokio_rustls::TlsConnector::from(config)
        .connect(tls::control_server_name(), socket)
        .await
        .unwrap();
    tokio::spawn(async move { agent.run(stream).await });
    let ready = async {
        while registry.candidates().await.unwrap()[0].capacity.ports == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), ready)
        .await
        .unwrap();
    (registry, databases)
}

/// What `hostrix-node` has its databases with.
struct NodeOnes(hostrix_databases::remote::Served);
struct NodeDial(hostrix_nodes::outpost::Dialer);

#[async_trait::async_trait]
impl hostrix_databases::remote::Dial for NodeDial {
    async fn dial(&self, ticket: &str) -> HostrixResult<hostrix_databases::remote::Wire> {
        Ok(Box::new(self.0.dial(ticket).await?))
    }
}

#[async_trait::async_trait]
impl hostrix_nodes::agent::NodeDatabases for NodeOnes {
    async fn call(&self, call: serde_json::Value) -> HostrixResult<serde_json::Value> {
        self.0.call(call).await
    }

    async fn port(&self, id: hostrix_contracts::cloud::ResourceId) -> HostrixResult<u16> {
        self.0.port(id).await
    }
}

/// A server with python and nothing else.
fn python() -> hostrix_dependency::Capabilities {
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

impl Journey {
    async fn goes_live(&mut self, version: &str) {
        self.origin.commit("VERSION", version);
        let commit = self.origin.commits.last().unwrap().clone();
        let deployed = self.deployer.deploy(self.app, &commit, Trigger::Manual);
        if let Err(error) = deployed.await {
            panic!("{version}: {error}\n{}", self.wrote());
        }
        assert_eq!(self.page().await.as_deref(), Some(version));
    }

    /// What the instances wrote.
    fn wrote(&self) -> String {
        let logs = std::fs::read_dir(self.dir.path().join("logs"));
        logs.into_iter()
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path()).ok())
            .collect()
    }

    /// What a visitor of `shop.com` gets, in time.
    async fn page(&self) -> Option<String> {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let visit = async {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", self.port))
                .await
                .ok()?;
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: shop.com\r\nConnection: close\r\n\r\n")
                .await
                .ok()?;
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.ok()?;
            let (head, body) = answer.split_once("\r\n\r\n")?;
            head.starts_with("HTTP/1.1 200").then(|| body.to_owned())
        };
        tokio::time::timeout(Duration::from_millis(800), visit)
            .await
            .ok()?
    }

    fn running(&self) -> Vec<Instance> {
        self.node.instances().of_app(self.app)
    }

    /// Freezes the processes of the application: they no longer answer, and
    /// nothing says they died.
    fn hangs(&self) {
        for instance in self.running() {
            if instance.status.state == hostrix_contracts::model::InstanceState::Running {
                let pid = instance.status.handle.unwrap();
                let frozen = std::process::Command::new("kill")
                    .args(["-STOP", &pid])
                    .status()
                    .unwrap();
                assert!(frozen.success());
            }
        }
    }

    async fn repairs(&self) -> Vec<RepairRecord> {
        self.stores.repairs().recent(20).await.unwrap()
    }

    /// Waits for `what`, at most `secs`.
    async fn until<F: Future<Output = bool>>(&self, what: &str, secs: u64, seen: impl Fn() -> F) {
        let began = std::time::Instant::now();
        while !seen().await {
            assert!(
                began.elapsed() < Duration::from_secs(secs),
                "not in {secs} s: {what}. Repairs: {:?}. Incidents: {:?}",
                self.repairs().await,
                self.stores.incidents().recent(None, false, 9).await
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The incident of the application, once it is over.
    async fn over(&self) -> IncidentRecord {
        self.until("the incident is over", 30, || async {
            let all = self
                .stores
                .incidents()
                .recent(Some(self.app), false, 9)
                .await;
            let open = self.stores.incidents().open().await.unwrap();
            !all.unwrap().is_empty() && open.is_empty()
        })
        .await;
        let mut all = self
            .stores
            .incidents()
            .recent(Some(self.app), false, 9)
            .await
            .unwrap();
        all.retain(|i| i.subject == "app shop");
        assert_eq!(all.len(), 1, "one incident: {all:?}");
        all.remove(0)
    }

    async fn ends(self) {
        self.stop.send_replace(true);
        for instance in self.running() {
            let _ = self
                .node
                .instances()
                .stop(instance.id, Duration::from_secs(1))
                .await;
        }
        drop(self.dir);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_goes_live_on_a_node_of_the_cluster() {
    let mut j = journey_on(24_600, "", true).await;
    let there = |j: &Journey, when: &str| {
        let alive: Vec<Instance> = j
            .running()
            .into_iter()
            .filter(|i| i.status.state.is_alive())
            .collect();
        assert_eq!(alive.len(), 1, "{alive:?}");
        assert_eq!(
            alive[0].status.handle.as_deref(),
            Some("node:node-1"),
            "{when}: {alive:?}"
        );
        alive[0].clone()
    };
    let first = there(&j, "first");
    let kept = j.dir.path().join("node-1/state/kept.json");
    j.until("the node keeps it", 10, || async {
        std::fs::read_to_string(&kept).is_ok_and(|t| t.contains(&first.id.to_string()))
    })
    .await;

    // The next release replaces it there, without the site going down.
    j.goes_live("v2").await;
    let second = there(&j, "the next release");
    assert_ne!(first.id, second.id);
    let logs = j.dir.path().join("logs/instances");
    let said = std::fs::read_to_string(logs.join(format!("{}.log", first.id))).unwrap();
    assert_eq!(said, "version v1 listens\n", "its logs came with it");

    // It crashes: seen from here, and started again.
    let crash = j.dir.path().join("crash");
    std::fs::write(&crash, "").unwrap();
    j.until("the site is down", 10, || async {
        j.page().await.is_none()
    })
    .await;
    std::fs::remove_file(&crash).unwrap();
    j.until("the site answers again", 40, || async {
        j.page().await.as_deref() == Some("v2")
    })
    .await;
    there(&j, "after a crash");
    j.ends().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_release_that_hangs_is_taken_back_without_anyone() {
    let mut j = journey(
        24_400,
        "[healing.policy.http]\nafter_secs = 1\n[healing.policy.tcp]\nafter_secs = 1\n",
    )
    .await;
    j.goes_live("v2").await;
    j.hangs();
    assert_eq!(j.page().await, None, "the site is down");

    j.until("the site answers again", 40, || async {
        j.page().await.is_some()
    })
    .await;
    assert_eq!(j.page().await.as_deref(), Some("v1"));
    let incident = j.over().await;
    // Frozen, it accepts connections until its queue is full: either is true.
    assert!(["http", "tcp"].contains(&incident.fault.as_str()));
    assert_eq!(incident.level, "critical");
    assert_eq!(incident.how.as_deref(), Some(how::REPAIR), "{incident:?}");
    assert!(
        incident
            .outcome
            .as_deref()
            .unwrap()
            .starts_with("back to v1"),
        "{incident:?}"
    );
    assert!(incident.ended_at.unwrap() > incident.started_at);
    let repairs = j.repairs().await;
    assert_eq!(repairs.len(), 1, "the right one at once: {repairs:?}");
    assert_eq!(repairs[0].action, "roll_back");
    assert_eq!(repairs[0].decided_by, None);
    assert!(
        repairs[0].evidence.contains("went live"),
        "the new release was suspected: {}",
        repairs[0].evidence
    );
    j.ends().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn asked_first_nothing_is_done_until_a_person_agrees() {
    let mut j = journey(
        24_440,
        "[healing.policy.http]\nmode = \"ask\"\nafter_secs = 1\n\
         [healing.policy.tcp]\nmode = \"ask\"\nafter_secs = 1\n",
    )
    .await;
    j.goes_live("v2").await;
    j.hangs();
    j.until("a person is asked", 30, || async {
        j.repairs().await.iter().any(|r| r.state == state::ASKED)
    })
    .await;
    // Asked, not done: the site stays down.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(j.page().await, None);
    let asked = j.repairs().await;
    assert_eq!((asked.len(), asked[0].state.as_str()), (1, state::ASKED));

    let who = UserId::new();
    j.healer.answer(asked[0].id, who, true).await.unwrap();
    j.until("the site answers again", 40, || async {
        j.page().await.as_deref() == Some("v1")
    })
    .await;
    let incident = j.over().await;
    assert_eq!(incident.how.as_deref(), Some(how::REPAIR), "{incident:?}");
    assert!(
        incident
            .outcome
            .as_deref()
            .unwrap()
            .ends_with("allowed by a person"),
        "{incident:?}"
    );
    assert_eq!(j.repairs().await[0].decided_by, Some(who));
    j.ends().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_loop_with_nothing_behind_is_left_to_a_person() {
    // The supervisor starts it again four times, over 15 s, before.
    let j = journey(24_480, "[healing.policy.process]\nafter_secs = 25\n").await;
    let crash = j.dir.path().join("crash");
    std::fs::write(&crash, "").unwrap();
    j.until("it is in quarantine", 45, || async {
        j.stores.apps().quarantined(j.app).await.unwrap().is_some()
    })
    .await;
    let actions: Vec<(String, String)> = j
        .repairs()
        .await
        .into_iter()
        .rev()
        .map(|r| (r.action, r.state))
        .collect();
    assert_eq!(
        actions.first().unwrap(),
        &("roll_back".to_owned(), state::IMPOSSIBLE.to_owned()),
        "nothing older to go back to: {actions:?}"
    );
    assert_eq!(actions.last().unwrap().0, "quarantine");
    // It stays so, even fixed.
    std::fs::remove_file(&crash).unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(j.page().await, None);

    // A person looks at it, and starts it again.
    j.deployer.restart(j.app).await.unwrap();
    assert_eq!(j.page().await.as_deref(), Some("v1"));
    let incident = j.over().await;
    assert_eq!(incident.symptom, "stopped", "seen before the loop was sure");
    assert_eq!(
        incident.how.as_deref(),
        Some(how::DEPLOYMENT),
        "a person did, not the quarantine: {incident:?}"
    );
    assert!(incident.timeline.contains("crashes in a loop"));
    assert!(incident.timeline.contains("left stopped"));
    j.ends().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_databases_of_a_node_are_reached_and_follow_through_its_session() {
    use hostrix_contracts::cloud::{
        DatabasePlan, DatabaseSource, Engine, ResourceId, ResourceKind,
    };
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// Answers what it is told, on a port of its own.
    async fn echo(on: u16) -> u16 {
        let engine = tokio::net::TcpListener::bind(("127.0.0.1", on)).await;
        let engine = engine.unwrap();
        let port = engine.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = engine.accept().await {
                let (mut read, mut write) = stream.into_split();
                tokio::spawn(async move { tokio::io::copy(&mut read, &mut write).await });
            }
        });
        port
    }
    async fn answers(port: u16) {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        for _ in 0..2 {
            stream.write_all(b"hello").await.unwrap();
            let mut said = [0u8; 5];
            let read = stream.read_exact(&mut said);
            let read = tokio::time::timeout(Duration::from_secs(10), read);
            read.await.unwrap().unwrap();
            assert_eq!(&said, b"hello");
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut config = HostrixConfig::default();
    config.paths.data_dir = dir.path().join("data");
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let events = EventBus::new(16, 16);
    let (_stop, stopped) = watch::channel(false);
    std::fs::create_dir_all(config.paths.secrets()).unwrap();
    let database = Arc::new(Database::open(database_options(&config)).unwrap());
    hostrix_database::migrations::migrate(&database)
        .await
        .unwrap();
    let stores = Stores::new(database, Arc::clone(&clock));
    let (registry, there) = cluster(&config, &stores, &clock, &events, &stopped, 24_100).await;
    let nodes = databases::nodes(registry, 24_140..=24_159);
    let found = async {
        loop {
            if let Some(node) = nodes.hosts().remove("node-1") {
                return node;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let found = tokio::time::timeout(Duration::from_secs(20), found);
    let node = found.await.unwrap();

    let plan = DatabasePlan {
        id: ResourceId::new(ResourceKind::Database),
        name: "shop-db".into(),
        engine: Engine::Valkey,
        version: "9.2.2".into(),
        capacity: hostrix_contracts::cloud::Capacity::default(),
        password: Secret::new("hidden".to_owned()),
    };
    // It follows one of here: it reaches it from there, each time it likes.
    let here = echo(0).await;
    let from = DatabaseSource {
        at: ([127, 0, 0, 1], here).into(),
        nth: 1,
        mark: "0.0".into(),
    };
    node.follow(&plan, &from).await.unwrap();
    let inlet = there.sources(plan.id)[0].at.port();
    answers(inlet).await;
    answers(inlet).await;
    // It takes its place: it is reached from here.
    node.promote(&plan).await.unwrap();
    node.start(&plan).await.unwrap();
    echo(there.has(plan.id).unwrap().port).await;
    let port = node.databases().await.unwrap()[0].port;
    assert!((24_140..=24_159).contains(&port), "{port}");
    answers(port).await;
    // Why it could not is said.
    there.away(Some("no disk"));
    let error = node.databases().await.unwrap_err().to_string();
    assert!(error.contains("no disk"), "{error}");
}

/// Nobody uses it: it stops, without anything being wrong. A visitor, then
/// a call of HOSTRIX, start it again, and wait for it.
#[tokio::test(flavor = "multi_thread")]
async fn an_application_nobody_uses_sleeps_until_it_is_asked() {
    use hostrix_contracts::execution::{Attempts, ExecutionState};
    use hostrix_executions::{Asked, Executions, Http};

    let j = journey(24_520, "[healing.policy.process]\nafter_secs = 0\n").await;
    j.deployer.activity.woken_by(Arc::new(j.deployer.clone()));
    // Its release does not ask for it.
    assert!(!j.deployer.sleep(j.app, None).await.unwrap());
    let long = Some(Duration::from_secs(3600));
    assert!(!j.deployer.sleep(j.app, long).await.unwrap());
    let now = Some(Duration::ZERO);
    assert!(j.deployer.sleep(j.app, now).await.unwrap());
    assert!(j.running().is_empty(), "{:?}", j.running());
    // The monitor looks four times a second: nothing is repaired.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(j.deployer.activity.asleep(j.app));
    assert!(j.repairs().await.is_empty(), "{:?}", j.repairs().await);
    assert!(j.stores.incidents().open().await.unwrap().is_empty());

    let deployments = async || {
        j.stores
            .deployments()
            .recent(j.app, 50)
            .await
            .unwrap()
            .len()
    };
    let before = deployments().await;
    // Its domains can change meanwhile.
    assert_eq!(j.deployer.reroute(j.app).await.unwrap(), 1);
    // Ten visitors together: one start, and each gets the page.
    let visits = (0..10).map(|_| {
        let address = format!("http://127.0.0.1:{}/", j.port);
        tokio::spawn(async move {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let request = client.get(address).header("host", "shop.com");
            request.send().await.unwrap().text().await.unwrap()
        })
    });
    for visit in visits.collect::<Vec<_>>() {
        assert_eq!(visit.await.unwrap(), "v1");
    }
    assert_eq!(j.running().len(), 1);
    assert_eq!(deployments().await, before, "no deployment is recorded");

    // Asleep again, a call wakes it by its service port, and is known.
    // As soon as the last request is over.
    j.until("it sleeps again", 10, || async {
        j.deployer.sleep(j.app, now).await.unwrap()
    })
    .await;
    let places = CallPlaces {
        network: j.deployer.network.clone(),
        vault: j.deployer.secrets.clone().unwrap(),
    };
    let executions = Executions::new(
        j.stores.clone(),
        Arc::new(hostrix_contracts::events::NoEvents),
        Arc::new(Http::new(places).unwrap()),
    );
    let asked = Asked {
        payload: "{\"order\":7}".into(),
        ..Asked::default()
    };
    let called = executions
        .ask(j.app, "/orders", Attempts::default(), asked)
        .await
        .unwrap();
    for one in executions.turn().await.unwrap() {
        one.await.unwrap();
    }
    let (called, _) = executions.get(j.app, called.id).await.unwrap();
    assert_eq!(called.state, ExecutionState::Succeeded, "{called:?}");
    assert_eq!(called.answer.as_deref(), Some("{\"order\":7}"));
    assert_eq!(j.running().len(), 1);

    // Broken while it sleeps, it is not said to be at rest.
    // As soon as the last request is over.
    j.until("it sleeps again", 10, || async {
        j.deployer.sleep(j.app, now).await.unwrap()
    })
    .await;
    std::fs::write(j.dir.path().join("crash"), "").unwrap();
    assert_eq!(j.page().await, None);
    j.until("the fault is seen", 40, || async {
        !j.stores.incidents().open().await.unwrap().is_empty()
    })
    .await;
    j.ends().await;
}
