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
        let dir = world.dir.path();
        let program = Command::new(env!("CARGO_BIN_EXE_hostrix-node"))
            .arg("--enrollment")
            .arg(dir.join(format!("{name}.json")))
            .args(["--control", &format!("127.0.0.1:{}", world.port)])
            .arg("--data-dir")
            .arg(dir.join(name))
            .args(["--ports", &format!("{first_port}-{}", first_port + 49)])
            .args(["--heartbeat-secs", "1"])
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
        for pid in self.pids.lock().unwrap().iter() {
            // Each leads a group of its own.
            let _ = Command::new("kill")
                .args(["-9", "--", &format!("-{pid}")])
                .stderr(Stdio::null())
                .status();
        }
    }
}

async fn world(names: &[&str]) -> World {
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
    let ports = hostrix_process::Ports::new(39_700..=39_749).unwrap();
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
        };
        self.node.start(&spec).await.unwrap();
        self.node
            .wait_healthy(instance, port, &watch)
            .await
            .unwrap();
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
    let world = world(&["node-a", "node-b"]).await;
    let app = AppId::new();
    let artifact = world.artifact(app).await;
    let first = Node::start(&world, "node-a", 39_600);
    let second = Node::start(&world, "node-b", 39_650);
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
