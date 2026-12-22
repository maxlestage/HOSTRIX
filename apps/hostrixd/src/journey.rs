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
/// `healing` says; the instances take their ports from `ports`.
async fn journey(ports: u16, healing: &str) -> Journey {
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
        .unwrap()
        .id;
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
             unhealthy_threshold = 2\ngrace_secs = 20\n[env]\nCRASH = {:?}\n",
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
        self.deployer
            .deploy(self.app, &commit, Trigger::Manual)
            .await
            .unwrap();
        assert_eq!(self.page().await.as_deref(), Some(version));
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
