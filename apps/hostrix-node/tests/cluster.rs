//! A cluster simulated on one machine: three `hostrix-node` programs join a
//! Control Plane over mutual TLS, answer its commands and share the
//! instances placed; one is killed (lost: placement and commands go
//! without it), started again (back, held out until reintegrated), then
//! reintegrated.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_agent_protocol::{Command as NodeCommand, Outcome};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{AppId, InstanceId};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_nodes::Registry;
use hostrix_nodes::placement::Request;

/// The changes of the nodes, in order.
#[derive(Default)]
struct Changes(Mutex<Vec<(String, String)>>);

impl EventSink for Changes {
    fn publish(&self, event: Event) {
        if let EventKind::NodeChanged { node, state } = event.kind {
            self.0.lock().unwrap().push((node, state));
        }
    }
}

/// A node program, killed when dropped.
struct Node(Child);

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Cluster {
    dir: tempfile::TempDir,
    stores: Stores,
    registry: Registry,
    changes: Arc<Changes>,
    port: u16,
}

impl Cluster {
    fn start(&self, name: &str, n: u16) -> Node {
        let first = 39_300 + n * 100;
        Node(
            Command::new(env!("CARGO_BIN_EXE_hostrix-node"))
                .args([
                    "--enrollment",
                    self.dir
                        .path()
                        .join(format!("{name}.json"))
                        .to_str()
                        .unwrap(),
                ])
                .args(["--control", &format!("127.0.0.1:{}", self.port)])
                .args(["--data-dir", self.dir.path().join(name).to_str().unwrap()])
                .args(["--ports", &format!("{first}-{}", first + 49)])
                .args(["--heartbeat-secs", "1"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }

    /// Waits until `name` is `state`, sweeping for the lost.
    async fn until(&self, name: &str, state: &str) {
        for _ in 0..200 {
            self.registry.sweep().await.unwrap();
            if self.stores.nodes().get(name).await.unwrap().state == state
                && (state != "online" || self.registry.connected(name))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{name} never {state}");
    }

    /// Whether an instance that must go to `name` can be placed. Not where
    /// free ones go: these nodes measure the memory of the same machine, and
    /// what they read changes from one moment to the next. It asks for no
    /// room either: on a machine busy with other tests a node has no CPU
    /// left, which is not what is looked at here.
    async fn takes(&self, name: &str) -> bool {
        let request = Request {
            instances: 1,
            memory_mib: 0,
            cpu_millis: 0,
            constraints: BTreeMap::from([("node".to_owned(), name.to_owned())]),
            ..Request::default()
        };
        match self.registry.plan(AppId::new(), request).await {
            Ok(assignment) => {
                assert_eq!(assignment.nodes, BTreeMap::from([(name.to_owned(), 1)]));
                true
            }
            Err(refused) => {
                eprintln!("{name} does not take: {refused}");
                false
            }
        }
    }
}

async fn cluster(names: &[&str]) -> Cluster {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
    let changes = Arc::new(Changes::default());
    let registry = Registry::open(
        &dir.path().join("cluster"),
        stores.clone(),
        Arc::new(SystemClock),
        changes.clone(),
        Duration::from_secs(3),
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
    Cluster {
        dir,
        stores,
        registry,
        changes,
        port,
    }
}

async fn reserve(cluster: &Cluster, name: &str) -> Result<u16, String> {
    let command = NodeCommand::Reserve {
        app: AppId::new(),
        instance: InstanceId::new(),
    };
    match cluster
        .registry
        .command(name, command, Duration::from_secs(5))
        .await
    {
        Ok(Outcome::Port { port }) => Ok(port),
        Ok(other) => Err(format!("{other:?}")),
        Err(error) => Err(error.to_string()),
    }
}

#[tokio::test]
async fn three_nodes_one_lost_then_back() {
    let names = ["node-a", "node-b", "node-c"];
    let cluster = cluster(&names).await;
    let mut nodes: Vec<Option<Node>> = names
        .iter()
        .zip(0..)
        .map(|(name, n)| Some(cluster.start(name, n)))
        .collect();
    for name in names {
        cluster.until(name, "online").await;
        let labels = BTreeMap::from([("node".to_owned(), name.to_owned())]);
        cluster.registry.label(name, &labels).await.unwrap();
    }

    // Each said what it is made of.
    let machines = cluster.stores.nodes().machines().await.unwrap();
    assert_eq!(machines.len(), 3);
    for said in machines {
        let machine: hostrix_agent_protocol::Machine = serde_json::from_str(&said.machine).unwrap();
        assert!(machine.cores > 0 && machine.memory_mib > 0, "{machine:?}");
        assert!(
            machine.disk_mib > 0 && !machine.system.is_empty(),
            "{machine:?}"
        );
    }

    // Each answers its own commands, from its own ports.
    for (name, n) in names.iter().zip(0u16..) {
        let port = reserve(&cluster, name).await.unwrap();
        let first = 39_300 + n * 100;
        assert!((first..first + 50).contains(&port), "{name}: {port}");
    }
    // Each takes instances.
    for name in names {
        assert!(cluster.takes(name).await, "{name}");
    }

    // node-b dies at once.
    nodes[1] = None;
    cluster.until("node-b", "lost").await;
    let error = reserve(&cluster, "node-b").await.unwrap_err();
    assert!(
        error.contains("not connected") || error.contains("went before"),
        "{error}"
    );
    assert!(!cluster.takes("node-b").await);
    // The others still take instances.
    for name in ["node-a", "node-c"] {
        assert!(cluster.takes(name).await, "{name}");
    }
    // The others did not notice.
    reserve(&cluster, "node-a").await.unwrap();
    reserve(&cluster, "node-c").await.unwrap();

    // Back: online, answering, but held out until reintegrated.
    nodes[1] = Some(cluster.start("node-b", 1));
    cluster.until("node-b", "online").await;
    reserve(&cluster, "node-b").await.unwrap();
    assert!(!cluster.takes("node-b").await);
    cluster.registry.reintegrate("node-b").await.unwrap();
    assert!(cluster.takes("node-b").await);

    let changes = cluster.changes.0.lock().unwrap().clone();
    let of_b: Vec<&str> = changes
        .iter()
        .filter(|(node, _)| node == "node-b")
        .map(|(_, state)| state.as_str())
        .collect();
    assert_eq!(
        of_b,
        ["online", "lost", "online", "reintegrated"],
        "{changes:?}"
    );
    for name in ["node-a", "node-c"] {
        assert!(
            !changes.iter().any(|(n, s)| n == name && s == "lost"),
            "{name} was never lost: {changes:?}"
        );
    }
    drop(nodes);
}
