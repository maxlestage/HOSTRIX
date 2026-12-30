//! The instances of a deployment on the nodes of a cluster: two real
//! `hostrix-node` programs, and the node of hostrixd as the deployment
//! engine sees it. An application goes on the nodes, is reached through
//! this machine, is started again when it crashes, moves when its node is
//! lost, and is stopped where it was left.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use hostrix_agent_protocol::{Command as NodeCommand, Outcome};
use hostrix_artifacts::{ArtifactStore, StoredArtifact};
use hostrix_contracts::events::NoEvents;
use hostrix_contracts::model::{
    Artifact, ExecutionMode, HealthCheck, InstanceSpec, Placement, ResourceLimits,
};
use hostrix_contracts::node::{DataPlane, HealthWatch, NodeInstance};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::{Clock, SystemClock};
use hostrix_core::id::{AppId, BuildId, InstanceId, ReleaseId};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_deploy::node::LocalNode;
use hostrix_nodes::Registry;
use hostrix_nodes::cluster::{ClusterRuntime, Sources};
use hostrix_supervisor::{Policy, Supervisor};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// A node program, killed when dropped, with what it runs.
struct Node {
    program: Child,
    first_port: u16,
}

impl Node {
    fn start(world: &World, name: &str, first_port: u16) -> Self {
        Self::start_with(world, name, first_port, world.port, &[])
    }

    fn start_with(
        world: &World,
        name: &str,
        first_port: u16,
        control: u16,
        more: &[String],
    ) -> Self {
        let dir = world.dir.path();
        let program = Command::new(env!("CARGO_BIN_EXE_hostrix-node"))
            .arg("--enrollment")
            .arg(dir.join(format!("{name}.json")))
            .args(["--control", &format!("127.0.0.1:{control}")])
            .arg("--data-dir")
            .arg(dir.join(name))
            .args(["--ports", &format!("{first_port}-{}", first_port + 49)])
            .args(["--heartbeat-secs", "1"])
            .args(more)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Node {
            program,
            first_port,
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

struct World {
    dir: tempfile::TempDir,
    registry: Registry,
    runtime: ClusterRuntime,
    node: LocalNode,
    artifacts: ArtifactStore,
    port: u16,
    /// The processes of the instances, killed at the end: a node killed at
    /// once leaves its own.
    pids: std::sync::Mutex<Vec<String>>,
    _stop: tokio::sync::watch::Sender<bool>,
}

impl Drop for World {
    fn drop(&mut self) {
        // And what a node started again by itself, that nobody asked about: it
        // runs in here, and would keep its port from the next test.
        let here = self.dir.path();
        let left = std::fs::read_dir("/proc").unwrap().flatten().filter(|one| {
            std::fs::read_link(one.path().join("cwd")).is_ok_and(|cwd| cwd.starts_with(here))
        });
        let left: Vec<String> = left
            .map(|one| one.file_name().to_string_lossy().into_owned())
            .collect();
        for pid in self.pids.lock().unwrap().iter().chain(&left) {
            // Each leads a group of its own.
            let _ = Command::new("kill")
                .args(["-9", "--", &format!("-{pid}")])
                .stderr(Stdio::null())
                .status();
        }
    }
}

async fn world(names: &[&str], ports: std::ops::RangeInclusive<u16>) -> World {
    let dir = tempfile::tempdir().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::clone(&clock));
    let registry = Registry::open(
        &dir.path().join("cluster"),
        stores,
        Arc::clone(&clock),
        Arc::new(NoEvents),
        Duration::from_secs(4),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepting = registry.clone();
    tokio::spawn(async move { accepting.accept(listener).await });
    for name in names {
        let enrollment = registry.register(name, None).await.unwrap();
        std::fs::write(
            dir.path().join(format!("{name}.json")),
            serde_json::to_vec(&enrollment).unwrap(),
        )
        .unwrap();
    }

    let artifacts = ArtifactStore::new(dir.path().join("artifacts"), Arc::clone(&clock));
    let logs = dir.path().join("logs");
    let here = hostrix_native::NativeRuntime::new(logs.clone(), Arc::clone(&clock));
    let runtime = ClusterRuntime::new(
        Arc::new(here),
        registry.clone(),
        Sources {
            artifacts: artifacts.clone(),
            runtimes: dir.path().join("runtimes"),
            logs,
            scratch: dir.path().join("bundles"),
        },
    );
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(runtime.clone().follow(stopped.clone()));
    let instances = hostrix_runtime::Instances::new(
        Arc::new(runtime.clone()),
        Arc::new(NoEvents),
        Arc::clone(&clock),
    );
    let supervisor = Supervisor::new(
        instances.clone(),
        Arc::new(NoEvents),
        clock,
        Arc::new(NullLogs),
        Policy {
            initial_delay: Duration::from_millis(100),
            check_every: Duration::from_millis(200),
            loop_crashes: 50,
            ..Policy::default()
        },
    );
    tokio::spawn(supervisor.clone().run(stopped));
    let ports = hostrix_process::Ports::new(ports).unwrap();
    World {
        dir,
        registry,
        runtime,
        node: LocalNode::new(instances, ports).with_supervisor(supervisor),
        artifacts,
        port,
        pids: std::sync::Mutex::default(),
        _stop: stop,
    }
}

/// Tries `what` until it answers something, for a minute at most.
async fn until<T>(name: &str, mut what: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..600 {
        if let Some(found) = what().await {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never: {name}");
}

/// What the instance on `port` answers to `GET /`.
async fn get(port: u16) -> Option<String> {
    let asking = async {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        socket
            .write_all(b"GET / HTTP/1.0\r\nHost: test\r\n\r\n")
            .await
            .ok()?;
        let mut answer = String::new();
        socket.read_to_string(&mut answer).await.ok()?;
        let (_, body) = answer.split_once("\r\n\r\n")?;
        Some(body.trim().to_owned())
    };
    tokio::time::timeout(Duration::from_secs(5), asking)
        .await
        .ok()?
}

impl World {
    async fn online(&self, name: &str) {
        until(&format!("{name} online"), async || {
            let nodes = self.registry.candidates().await.unwrap();
            let node = nodes.iter().find(|n| n.name == name)?;
            (self.registry.takes_instances(name) && node.capacity.ports > 0).then_some(())
        })
        .await;
    }

    async fn artifact(&self, app: AppId) -> StoredArtifact {
        let packaged = self.dir.path().join("packaged");
        std::fs::create_dir_all(packaged.join("site")).unwrap();
        std::fs::write(packaged.join("site/index.html"), "from the artifact\n").unwrap();
        let command = "exec python3 -u -m http.server \"$PORT\" --bind \"$HOST\" --directory site";
        self.artifacts
            .adopt(
                app,
                BuildId::new(),
                &packaged,
                ExecutionMode::Native,
                Some(command.to_owned()),
            )
            .await
            .unwrap()
    }

    /// Starts one instance of `artifact`, as the deployment engine does.
    async fn deploy(&self, artifact: &StoredArtifact, placement: Placement) -> InstanceSpec {
        let instance = InstanceId::new();
        let port = self.node.reserve(artifact.app, instance).unwrap();
        let location = self.artifacts.files(artifact);
        let spec = InstanceSpec {
            listens: None,
            instance,
            app: artifact.app,
            release: ReleaseId::new(),
            artifact: Artifact {
                build: artifact.build,
                location: location.display().to_string(),
                sha256: artifact.sha256.clone(),
                mode: ExecutionMode::Native,
                start_command: artifact.start_command.clone(),
            },
            port,
            env: Default::default(),
            limits: ResourceLimits::default(),
            volumes: Vec::new(),
            secrets: Default::default(),
            placement,
        };
        let watch = HealthWatch {
            check: HealthCheck::Http { path: "/".into() },
            interval: Duration::from_millis(500),
            timeout: Duration::from_secs(3),
            grace: Duration::from_secs(40),
            healthy_threshold: 1,
            unhealthy_threshold: 3,
            dir: Some(location),
            env: Default::default(),
            asked: false,
        };
        self.node.start(&spec).await.unwrap();
        if let Err(error) = self.node.wait_healthy(instance, port, &watch).await {
            let log = self.dir.path().join(format!("logs/{instance}.log"));
            let said = std::fs::read_to_string(log);
            panic!("{error}; its log: {said:?}");
        }
        self.node.keep(spec.clone(), watch);
        spec
    }

    /// What `name` runs, by itself.
    async fn runs(&self, name: &str, app: AppId) -> Vec<NodeInstance> {
        let command = NodeCommand::Instances { app };
        let within = Duration::from_secs(5);
        let Ok(Outcome::Instances { mut instances }) =
            self.registry.command(name, command, within).await
        else {
            return Vec::new();
        };
        instances.retain(|i| i.status.state.is_alive());
        for pid in instances.iter().filter_map(|i| i.status.handle.clone()) {
            self.pids.lock().unwrap().push(pid);
        }
        instances
    }
}

fn on_nodes() -> Placement {
    Placement {
        nodes: true,
        ..Placement::default()
    }
}

fn alive(pid: &str) -> bool {
    // Not there, or ended and not waited for by who started it.
    std::fs::read_to_string(Path::new("/proc").join(pid).join("stat"))
        .is_ok_and(|stat| !stat.contains(") Z "))
}

#[tokio::test]
async fn a_deployment_runs_on_the_nodes_and_outlives_one() {
    let world = world(&["node-a", "node-b"], 32_700..=32_749).await;
    let app = AppId::new();
    let artifact = world.artifact(app).await;
    let first = Node::start(&world, "node-a", 32_600);
    let second = Node::start(&world, "node-b", 32_650);
    let mut programs = [("node-a", Some(first)), ("node-b", Some(second))];
    world.online("node-a").await;
    world.online("node-b").await;

    // Two instances: one on each node, reached through this machine.
    let one = world.deploy(&artifact, on_nodes()).await;
    let two = world.deploy(&artifact, on_nodes()).await;
    let homes = [&one, &two].map(|s| world.runtime.node_of(s.instance).unwrap());
    assert_ne!(homes[0], homes[1], "spread");
    for spec in [&one, &two] {
        assert_eq!(get(spec.port).await.unwrap(), "from the artifact");
    }
    for (name, node) in &programs {
        let runs = world.runs(name, app).await;
        assert_eq!(runs.len(), 1, "{name}: {runs:?}");
        let first = node.as_ref().unwrap().first_port;
        assert!((first..first + 50).contains(&runs[0].port), "{runs:?}");
    }
    // What they write is read here, whole and once.
    let log = world.dir.path().join(format!("logs/{}.log", one.instance));
    until("its logs", async || {
        let text = std::fs::read_to_string(&log).ok()?;
        assert!(text.matches("Serving HTTP").count() <= 1, "{text}");
        (text.contains("Serving HTTP") && text.contains("GET /")).then_some(())
    })
    .await;

    // It crashes: started again, at the same address.
    let crashed = world.runs(&homes[0], app).await.remove(0);
    let pid = crashed.status.handle.unwrap();
    let killed = Command::new("kill").args(["-9", &pid]).status().unwrap();
    assert!(killed.success());
    until("it answers again after a crash", async || {
        let elsewhere = world.runtime.node_of(one.instance)?;
        let again = world.runs(&elsewhere, app).await;
        let another = again
            .iter()
            .any(|i| i.id == one.instance && i.status.handle.as_ref() != Some(&pid));
        (another && get(one.port).await? == "from the artifact").then_some(())
    })
    .await;

    // Its node is lost: it moves to the other one, at the same address.
    let lost = world.runtime.node_of(two.instance).unwrap();
    let rest = programs.iter().find(|(n, _)| *n != lost).unwrap().0;
    // Where both are now: the crashed one may have been placed there too.
    let left = world.runs(&lost, app).await;
    assert!(left.iter().any(|i| i.id == two.instance));
    let program = programs.iter_mut().find(|(n, _)| *n == lost).unwrap();
    let first_port = program.1.as_ref().unwrap().first_port;
    program.1 = None;
    until("it moves", async || {
        let on = world.runtime.node_of(two.instance)?;
        (on == rest && get(two.port).await? == "from the artifact").then_some(())
    })
    .await;
    assert_eq!(get(one.port).await.unwrap(), "from the artifact");

    // The node is back with what it kept: it runs elsewhere now, stopped.
    program.1 = Some(Node::start(&world, &lost, first_port));
    until("the lost node is back", async || {
        world.registry.takes_instances(&lost).then_some(())
    })
    .await;
    until("what it kept is stopped", async || {
        world.runs(&lost, app).await.is_empty().then_some(())
    })
    .await;
    assert_eq!(get(two.port).await.unwrap(), "from the artifact");

    // Stopped for good: its process, its port, its logs on the node.
    let runs = world.runs(rest, app).await;
    let there = runs.iter().find(|i| i.id == two.instance).unwrap();
    let pid = there.status.handle.clone().unwrap();
    world
        .node
        .retire(two.instance, Duration::from_secs(5))
        .await;
    assert!(!alive(&pid));
    assert!(get(two.port).await.is_none());
    assert!(world.runtime.node_of(two.instance).is_none());
    let logs = world.dir.path().join(rest).join("logs");
    assert!(!logs.join(format!("{}.log", two.instance)).exists());

    // What asks for a region runs there or nowhere: not here.
    let port = world.node.reserve(app, InstanceId::new()).unwrap();
    let mut abroad = one.clone();
    abroad.instance = InstanceId::new();
    abroad.port = port;
    abroad.placement = Placement {
        nodes: true,
        regions: vec!["moon".into()],
        ..Placement::default()
    };
    let refused = world.node.start(&abroad).await.unwrap_err().to_string();
    assert!(
        refused.contains("the region local is not one of moon"),
        "{refused}"
    );
    assert!(world.runtime.node_of(abroad.instance).is_none());

    // What no node can take, and what did not ask for them, runs here.
    let nowhere = Placement {
        nodes: true,
        labels: [("zone".to_owned(), "moon".to_owned())].into(),
        ..Placement::default()
    };
    for placement in [nowhere, Placement::default()] {
        let here = world.deploy(&artifact, placement).await;
        assert!(world.runtime.node_of(here.instance).is_none());
        assert_eq!(get(here.port).await.unwrap(), "from the artifact");
        world
            .node
            .retire(here.instance, Duration::from_secs(5))
            .await;
    }
    world
        .node
        .retire(one.instance, Duration::from_secs(5))
        .await;
}

/// An application on this machine that counts what it is asked, and says it
/// may be kept.
async fn counting(asked: Arc<std::sync::atomic::AtomicU64>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let n = 1 + asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let body = format!("answer {n}");
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nCache-Control: max-age=600\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    port
}

/// What `GET /` of `host` answers on `stream`: its status and its body.
async fn asked_on(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    host: &str,
) -> Option<(u16, String)> {
    let asking = async {
        let request = format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let status = answer.split(' ').nth(1)?.parse().ok()?;
        let (_, body) = answer.split_once("\r\n\r\n")?;
        Some((status, body.trim().to_owned()))
    };
    tokio::time::timeout(Duration::from_secs(20), asking)
        .await
        .ok()?
}

async fn at(port: u16, host: &str) -> Option<(u16, String)> {
    let socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .ok()?;
    asked_on(socket, host).await
}

/// A real `hostrix-node` as an edge: it answers with what it runs, asks this
/// server for the rest, keeps what may be, forgets it when told, and goes on
/// alone.
#[tokio::test]
async fn an_edge_answers_near_the_visitors() {
    use hostrix_contracts::edge::{EdgeCertificate, EdgePolicy, Purge};
    use hostrix_contracts::model::Route;
    use hostrix_contracts::ports::Proxy as _;
    use hostrix_ssl::Issuer as _;

    let world = world(&["edge-a"], 31_850..=31_899).await;
    let free = || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let (http, https) = (free(), free());
    let more = [
        "--edge-http".to_owned(),
        format!("127.0.0.1:{http}"),
        "--edge-https".to_owned(),
        format!("127.0.0.1:{https}"),
    ];

    // What this server answers for: one application here, one on the node,
    // one that keeps to this server.
    let proxy = hostrix_proxy::HttpProxy::new();
    let answering = proxy.clone();
    world.registry.answer_edges(move |stream| {
        tokio::spawn(answering.clone().serve_edge(stream));
    });
    let issuer = hostrix_ssl::LocalIssuer::new().unwrap();
    let issued = issuer
        .issue("shop.test", &hostrix_ssl::Challenges::default())
        .await
        .unwrap();
    let certificate = move |domain: &str| {
        (domain == "shop.test").then(|| EdgeCertificate {
            domain: domain.to_owned(),
            chain_pem: issued.chain_pem.clone(),
            key_pem: issued.key_pem.clone(),
        })
    };
    let edges = hostrix_nodes::edges::Edges::new(
        world.registry.clone(),
        Arc::new(proxy.clone()),
        Arc::new(certificate),
    );
    edges.with_instances_of(world.runtime.clone());
    let asked = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let here = counting(Arc::clone(&asked)).await;
    let edge = EdgePolicy {
        cache: true,
        nodes: true,
        ..EdgePolicy::default()
    };
    let route = |domain: &str, app, port: u16, edge: &EdgePolicy| Route {
        domain: domain.into(),
        app,
        upstreams: vec![format!("127.0.0.1:{port}")],
        force_https: false,
        weights: Vec::new(),
        paths: Vec::new(),
        balance: Default::default(),
        sticky: false,
        edge: edge.clone(),
        access: Default::default(),
        unlisted: false,
        closed: None,
        forward: None,
    };
    let (shop, near, kept_here) = (AppId::new(), AppId::new(), AppId::new());
    edges
        .set_route(route("shop.test", shop, here, &edge))
        .await
        .unwrap();
    edges
        .set_route(route("own.test", kept_here, here, &EdgePolicy::default()))
        .await
        .unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(edges.clone().follow(stopped));

    let program = Node::start_with(&world, "edge-a", 31_800, world.port, &more);
    world.online("edge-a").await;
    // Nothing is said to the edges before the routes are all there.
    until("the edge is known", async || {
        let all = edges.all().await.unwrap();
        (all.len() == 1).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(at(http, "shop.test").await.unwrap().0, 404);
    edges.ready();
    until("the edge answers", async || {
        (at(http, "shop.test").await?.0 == 200).then_some(())
    })
    .await;

    // Asked once of the application, whatever the visitors.
    let first = at(http, "shop.test").await.unwrap().1;
    for _ in 0..3 {
        assert_eq!(at(http, "shop.test").await.unwrap().1, first);
    }
    // Over HTTPS, with the certificate of this server.
    let mut roots = rustls::RootCertStore::empty();
    use rustls::pki_types::pem::PemObject as _;
    let root = rustls::pki_types::CertificateDer::from_pem_slice(issuer.root_pem().as_bytes());
    roots.add(root.unwrap()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    // It is kept apart from what is asked over HTTP.
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let mut secure = Vec::new();
    for _ in 0..2 {
        let socket = tokio::net::TcpStream::connect(("127.0.0.1", https))
            .await
            .unwrap();
        let name = "shop.test".try_into().unwrap();
        let stream = connector.connect(name, socket).await.unwrap();
        secure.push(asked_on(stream, "shop.test").await.unwrap());
    }
    assert_eq!(secure[0].0, 200);
    assert_eq!(secure[0], secure[1]);
    // What did not ask for the edges is not answered there.
    assert_eq!(at(http, "own.test").await.unwrap().0, 404);

    // Purged: asked again, everywhere, at the return of the call.
    edges.purge(shop, &Purge::everything()).await.unwrap();
    let second = at(http, "shop.test").await.unwrap().1;
    assert_ne!(second, first);
    assert_eq!(edges.behind(), Vec::<String>::new());

    // HTTPS only: said there, and what comes over HTTPS is not sent back to
    // it by this server.
    let mut safe = route("shop.test", shop, here, &edge);
    safe.force_https = true;
    edges.set_route(safe).await.unwrap();
    until("HTTP goes to HTTPS", async || {
        (at(http, "shop.test").await?.0 == 308).then_some(())
    })
    .await;
    edges.purge(shop, &Purge::everything()).await.unwrap();
    let socket = tokio::net::TcpStream::connect(("127.0.0.1", https))
        .await
        .unwrap();
    let name = "shop.test".try_into().unwrap();
    let stream = connector.connect(name, socket).await.unwrap();
    assert_eq!(asked_on(stream, "shop.test").await.unwrap().0, 200);
    edges
        .set_route(route("shop.test", shop, here, &edge))
        .await
        .unwrap();

    // What the node runs answers there, without this server.
    let artifact = world.artifact(near).await;
    let spec = world.deploy(&artifact, on_nodes()).await;
    assert_eq!(world.runtime.node_of(spec.instance).unwrap(), "edge-a");
    let mut policy = edge.clone();
    policy.cache = false;
    edges
        .set_route(route("near.test", near, spec.port, &policy))
        .await
        .unwrap();
    until("the instance of the node answers", async || {
        let (status, body) = at(http, "near.test").await?;
        (status == 200 && body == "from the artifact").then_some(())
    })
    .await;

    // Measured, by region.
    let measured = until("measured", async || {
        let mut regions = edges.regions(shop).await.unwrap();
        (regions.first()?.hour.cache.hits >= 4).then(|| regions.remove(0))
    })
    .await;
    assert_eq!(measured.region, "local");
    assert_eq!(measured.edges, ["edge-a"]);
    assert!(measured.hour.p95_ms.is_some(), "{measured:?}");
    // It answers with what it was told before this server knows it did.
    until("up to date", async || {
        let view = edges.all().await.unwrap().remove(0);
        (view.synchronized && view.problems.is_empty()).then_some(())
    })
    .await;
    assert!(world.runs("edge-a", near).await.len() == 1);

    // This server is gone, the edge started again: it goes on with what it
    // was told.
    stop.send(true).unwrap();
    drop(program);
    let _alone = Node::start_with(&world, "edge-a", 31_800, 1, &more);
    until("alone, it answers with what it runs", async || {
        let (status, body) = at(http, "near.test").await?;
        (status == 200 && body == "from the artifact").then_some(())
    })
    .await;
    // What only this server has: said unavailable, nothing hangs.
    let (status, _) = at(http, "shop.test").await.unwrap();
    assert!((500..600).contains(&status), "{status}");

    // Its file holds the keys of the certificates: its own only.
    use std::os::unix::fs::PermissionsExt as _;
    let file = world.dir.path().join("edge-a/edge/config.json");
    let mode = std::fs::metadata(file).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
}
