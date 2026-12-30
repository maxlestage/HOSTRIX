#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use hostrix_agent_protocol::{Capacity, Message, Receiver, Sender, frame};
use hostrix_contracts::events::{Event, EventSink};
use hostrix_contracts::node::NodeInfo;
use hostrix_core::clock::{Clock, ManualClock};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use tokio::io::DuplexStream;

use super::*;

mod link;

#[derive(Default)]
struct Seen(
    std::sync::Mutex<Vec<(String, String)>>,
    std::sync::Mutex<Vec<Event>>,
);

impl EventSink for Seen {
    fn publish(&self, event: Event) {
        if let EventKind::NodeChanged { node, state } = &event.kind {
            self.0.lock().unwrap().push((node.clone(), state.clone()));
        } else {
            self.1.lock().unwrap().push(event);
        }
    }
}

struct World {
    _dir: tempfile::TempDir,
    registry: Registry,
    clock: ManualClock,
    seen: Arc<Seen>,
    stores: Stores,
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let seen = Arc::new(Seen::default());
    let registry = Registry::open(
        &dir.path().join("cluster"),
        stores.clone(),
        Arc::new(clock.clone()),
        seen.clone(),
        Duration::from_secs(30),
    )
    .unwrap();
    World {
        _dir: dir,
        registry,
        clock,
        seen,
        stores,
    }
}

/// Those of no one: the pipes of these tests prove nothing.
fn credentials() -> Arc<crate::identity::Credentials> {
    let none = tls::Identity {
        name: String::new(),
        cert_pem: String::new(),
        key_pem: String::new(),
        serial: 0,
    };
    Arc::new(crate::identity::Credentials::fixed(none, ""))
}

/// The node side of a connection: says what it is given, reads answers.
struct Node {
    stream: DuplexStream,
    sender: Sender,
    receiver: Receiver,
    clock: ManualClock,
}

impl Node {
    fn new(world: &World, name: &str, stream: DuplexStream) -> Self {
        let key = world.registry.key_of(name);
        Node {
            stream,
            sender: Sender::new(key, name, 1).unwrap(),
            receiver: Receiver::new(key, CONTROL),
            clock: world.clock.clone(),
        }
    }

    async fn say(&mut self, message: &Message) {
        let at = self.clock.now().timestamp_millis();
        let envelope = self.sender.seal(message, at).unwrap();
        frame::write(&mut self.stream, &envelope).await.unwrap();
    }

    async fn hear(&mut self) -> Option<Message> {
        let envelope = frame::read(&mut self.stream).await.ok()??;
        Some(
            self.receiver
                .open(&envelope, self.clock.now().timestamp_millis())
                .unwrap(),
        )
    }
}

fn hello(name: &str, versions: Vec<u16>) -> Message {
    Message::Hello {
        node: NodeInfo {
            id: name.into(),
            name: name.into(),
        },
        versions,
        software: "0.1.0".into(),
        arch: Some(hostrix_update::ARCH.into()),
        machine: None,
    }
}

fn heartbeat(memory_mib: u64) -> Message {
    Message::Heartbeat {
        capacity: Capacity {
            cpu_millis: 2000,
            memory_mib,
            disk_mib: 10_000,
            ports: 500,
        },
        instances: 2,
    }
}

/// Serves `name` on one end of a pipe; the node gets the other.
fn connect(world: &World, name: &str) -> (Node, tokio::task::JoinHandle<HostrixResult<()>>) {
    let (control_end, node_end) = tokio::io::duplex(64 * 1024);
    let registry = world.registry.clone();
    let name_owned = name.to_owned();
    let served = tokio::spawn(async move { registry.serve(&name_owned, control_end).await });
    (Node::new(world, name, node_end), served)
}

#[tokio::test]
async fn a_registered_node_is_welcomed_followed_lost_and_back() {
    let world = world().await;
    let enrollment = world.registry.register("paris-1", None).await.unwrap();
    assert_eq!(enrollment.node, "paris-1");
    assert!(enrollment.cert_pem.contains("BEGIN CERTIFICATE"));
    assert_eq!(enrollment.protocol_key.len(), 64);
    assert_eq!(
        world.stores.nodes().get("paris-1").await.unwrap().state,
        "registered"
    );
    assert!(matches!(
        world.registry.register("paris-1", None).await,
        Err(HostrixError::Conflict(_))
    ));

    let (mut node, served) = connect(&world, "paris-1");
    node.say(&hello("paris-1", vec![1, 7])).await;
    assert_eq!(
        node.hear().await,
        Some(Message::Welcome {
            version: 1,
            fence: 0
        })
    );
    node.say(&heartbeat(4096)).await;
    // A message from a newer version: answered as unknown.
    let at = world.clock.now().timestamp_millis();
    let unknown = node.sender.seal_body(r#"{"type":"teleport"}"#.into(), at);
    frame::write(&mut node.stream, &unknown).await.unwrap();
    assert_eq!(
        node.hear().await,
        Some(Message::Unsupported { seq: unknown.seq })
    );
    let record = world.stores.nodes().get("paris-1").await.unwrap();
    assert_eq!(record.state, "online");
    assert_eq!(record.protocol, Some(1));
    assert_eq!(record.instances, 2);
    assert!(record.capacity.contains("4096"), "{}", record.capacity);

    // Silent past the timeout: lost.
    world.clock.advance(Duration::from_secs(20));
    assert!(world.registry.sweep().await.unwrap().is_empty());
    world.clock.advance(Duration::from_secs(20));
    assert_eq!(world.registry.sweep().await.unwrap(), ["paris-1"]);
    assert_eq!(
        world.stores.nodes().get("paris-1").await.unwrap().state,
        "lost"
    );
    assert!(world.registry.sweep().await.unwrap().is_empty(), "once");

    // Heard again: back.
    node.say(&heartbeat(2048)).await;
    drop(node);
    served.await.unwrap().unwrap();
    assert_eq!(
        world.stores.nodes().get("paris-1").await.unwrap().state,
        "online"
    );
    assert_eq!(
        *world.seen.0.lock().unwrap(),
        [
            ("paris-1".to_owned(), "online".to_owned()),
            ("paris-1".to_owned(), "lost".to_owned()),
            ("paris-1".to_owned(), "online".to_owned())
        ]
    );
}

#[tokio::test]
async fn an_unknown_revoked_or_incompatible_node_is_refused() {
    let world = world().await;

    // Not registered.
    let (mut node, served) = connect(&world, "ghost");
    node.say(&hello("ghost", vec![1])).await;
    let Some(Message::Refused { reason, .. }) = node.hear().await else {
        panic!("not refused");
    };
    assert!(reason.contains("not registered"), "{reason}");
    served.await.unwrap().unwrap();

    // No version in common.
    world.registry.register("lyon-1", None).await.unwrap();
    let (mut node, served) = connect(&world, "lyon-1");
    node.say(&hello("lyon-1", vec![9])).await;
    let Some(Message::Refused { reason, versions }) = node.hear().await else {
        panic!("not refused");
    };
    assert!(reason.contains("no version in common"), "{reason}");
    assert_eq!(versions, VERSIONS);
    served.await.unwrap().unwrap();

    // Another architecture: what is built here would not run there.
    let (mut node, served) = connect(&world, "lyon-1");
    let mut other = hello("lyon-1", vec![1]);
    if let Message::Hello { arch, .. } = &mut other {
        *arch = Some("riscv64".into());
    }
    node.say(&other).await;
    let Some(Message::Refused { reason, .. }) = node.hear().await else {
        panic!("not refused");
    };
    assert!(reason.contains("riscv64"), "{reason}");
    served.await.unwrap().unwrap();

    // A heartbeat before the hello.
    let (mut node, served) = connect(&world, "lyon-1");
    node.say(&heartbeat(1)).await;
    assert!(served.await.unwrap().is_err());
    drop(node);

    // Another node's key: refused.
    world.registry.register("nice-1", None).await.unwrap();
    let (control_end, node_end) = tokio::io::duplex(64 * 1024);
    let registry = world.registry.clone();
    let served = tokio::spawn(async move { registry.serve("lyon-1", control_end).await });
    let mut liar = Node::new(&world, "nice-1", node_end);
    liar.sender = Sender::new(world.registry.key_of("nice-1"), "lyon-1", 1).unwrap();
    liar.say(&hello("lyon-1", vec![1])).await;
    let error = served.await.unwrap().unwrap_err().to_string();
    assert!(error.contains("MAC"), "{error}");

    // Revoked: refused at its hello, its connection ended at its heartbeat.
    let (mut node, served) = connect(&world, "lyon-1");
    node.say(&hello("lyon-1", vec![1])).await;
    assert_eq!(
        node.hear().await,
        Some(Message::Welcome {
            version: 1,
            fence: 0
        })
    );
    world.registry.revoke("lyon-1").await.unwrap();
    node.say(&heartbeat(1)).await;
    assert!(served.await.unwrap().is_err());
    let (mut node, served) = connect(&world, "lyon-1");
    node.say(&hello("lyon-1", vec![1])).await;
    let Some(Message::Refused { reason, .. }) = node.hear().await else {
        panic!("not refused");
    };
    assert!(reason.contains("revoked"), "{reason}");
    served.await.unwrap().unwrap();
    assert!(world.registry.register("bad name", None).await.is_err());
    assert_eq!(world.registry.nodes().await.unwrap().len(), 2);

    // Its name is another machine's now: nothing of the one before is.
    world.registry.register("lyon-1", None).await.unwrap();
    assert_eq!(world.registry.nodes().await.unwrap().len(), 2);
    let again = world.stores.nodes().get("lyon-1").await.unwrap();
    assert_eq!(
        (again.state.as_str(), again.last_seen_at),
        ("registered", None)
    );
    assert!(!world.registry.dismissed.borrow().contains("lyon-1"));
    let taken = world.registry.register("lyon-1", None).await;
    assert_eq!(taken.unwrap_err().kind(), hostrix_core::ErrorKind::Conflict);

    // Unless it keeps a volume: empty on another machine, the application
    // would start as new.
    let app = hostrix_core::id::AppId::new();
    let nodes = world.stores.nodes();
    nodes.bind_volume(app, "uploads", "lyon-1").await.unwrap();
    world.registry.revoke("lyon-1").await.unwrap();
    let kept = world.registry.register("lyon-1", None).await.unwrap_err();
    assert!(kept.to_string().contains("uploads"), "{kept}");
}

#[tokio::test]
async fn a_node_joins_over_mutual_tls_with_its_enrollment() {
    joins(async |registry, listener| registry.accept(listener).await).await;
}

#[tokio::test]
async fn a_node_joins_on_the_port_of_somebody_else_too() {
    joins(async |registry, listener| {
        let (socket, address) = listener.accept().await.unwrap();
        let acceptor = tokio_rustls::rustls::server::Acceptor::default();
        let hello = tokio_rustls::LazyConfigAcceptor::new(acceptor, socket);
        let hello = hello.await.unwrap();
        assert_eq!(hello.client_hello().server_name(), Some(tls::CONTROL_NAME));
        registry.take(hello, address);
    })
    .await;
}

/// `paris-1` joins the registry behind the listener that `answers`.
async fn joins<A>(answers: impl FnOnce(Registry, tokio::net::TcpListener) -> A)
where
    A: Future<Output = ()> + Send + 'static,
{
    use hostrix_agent_protocol::tls;

    let world = world().await;
    let enrollment = world.registry.register("paris-1", None).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepting = tokio::spawn(answers(world.registry.clone(), listener));

    let identity = tls::Identity {
        name: tls::node_name("paris-1"),
        cert_pem: enrollment.cert_pem.clone(),
        key_pem: enrollment.key_pem.clone(),
        serial: 0,
    };
    let connector = tokio_rustls::TlsConnector::from(
        tls::client_config(&enrollment.ca_pem, &identity).unwrap(),
    );
    let socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut stream = connector
        .connect(tls::control_server_name(), socket)
        .await
        .unwrap();
    let key: [u8; 32] = (0..32)
        .map(|i| u8::from_str_radix(&enrollment.protocol_key[i * 2..i * 2 + 2], 16).unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let mut sender = Sender::new(key, "paris-1", 1).unwrap();
    let at = world.clock.now().timestamp_millis();
    frame::write(
        &mut stream,
        &sender.seal(&hello("paris-1", vec![1]), at).unwrap(),
    )
    .await
    .unwrap();
    let answer = frame::read(&mut stream).await.unwrap().unwrap();
    assert_eq!(
        Receiver::new(key, CONTROL).open(&answer, at).unwrap(),
        Message::Welcome {
            version: 1,
            fence: 0
        }
    );
    assert_eq!(
        world.stores.nodes().get("paris-1").await.unwrap().state,
        "online"
    );
    accepting.abort();
}

#[tokio::test]
async fn a_stream_goes_only_to_who_asked_from_the_node_asked() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let world = world().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let registry = world.registry.clone();
    let accepting = tokio::spawn(async move { registry.accept(listener).await });
    let dial = async |name: &str, ticket: String| {
        let enrollment = world.registry.register(name, None).await.unwrap();
        let config =
            hostrix_agent_protocol::tls::stream_config(&enrollment.ca_pem, &enrollment.identity());
        let socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let mut stream = tokio_rustls::TlsConnector::from(config.unwrap())
            .connect(tls::control_server_name(), socket)
            .await
            .unwrap();
        stream.write_all(ticket.as_bytes()).await.unwrap();
        stream
    };

    let (ticket, waiting) = world.registry.ticket("paris-1").unwrap();
    // Another node of the cluster, with the ticket of this one; and one
    // nobody gave: closed, the ticket still good.
    for (name, text) in [
        ("madrid-1", ticket.text.clone()),
        ("oslo-1", "0".repeat(64)),
    ] {
        let mut stream = dial(name, text).await;
        let mut nothing = Vec::new();
        let _ = stream.read_to_end(&mut nothing).await;
        assert!(nothing.is_empty(), "{name}");
    }
    let mut node = dial("paris-1", ticket.text.clone()).await;
    let mut here = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    node.write_all(b"hello").await.unwrap();
    let mut heard = [0; 5];
    here.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"hello");

    // Used once, or not at all: forgotten.
    assert!(world.registry.awaited.lock().unwrap().is_empty());
    let (unused, _waiting) = world.registry.ticket("paris-1").unwrap();
    drop(unused);
    assert!(world.registry.awaited.lock().unwrap().is_empty());
    accepting.abort();
}

/// A node that stops answering, its connection still open: whoever was
/// carried there is let go, and so is whoever comes, until it speaks again.
#[tokio::test]
async fn the_visitors_of_a_silent_node_are_let_go() {
    use hostrix_agent_protocol::Command;
    use tokio::io::AsyncReadExt as _;

    let mut world = world().await;
    world.registry.silent_after = Duration::from_millis(200);
    world.registry.register("paris-1", None).await.unwrap();
    let (mut node, _served) = connect(&world, "paris-1");
    node.say(&hello("paris-1", vec![1, 2, 3])).await;
    assert!(matches!(node.hear().await, Some(Message::Welcome { .. })));
    node.sender.speak(3);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let instance = hostrix_core::id::InstanceId::new();
    let registry = world.registry.clone();
    let _relay = crate::agent::AbortOnDrop(tokio::spawn(cluster::relay(
        listener,
        registry.clone(),
        "paris-1".into(),
        instance,
    )));
    // Whether a visitor is let go at once.
    let let_go = async |visitor: &mut tokio::net::TcpStream| {
        tokio::time::timeout(Duration::from_millis(500), visitor.read(&mut [0; 1]))
            .await
            .is_ok()
    };
    let mut before = tokio::net::TcpStream::connect(address).await.unwrap();
    let opened = |message| {
        matches!(
            message,
            Some(Message::Command {
                command: Command::Open { .. },
                ..
            })
        )
    };
    assert!(opened(node.hear().await));
    assert!(!let_go(&mut before).await, "it waits for the node");

    // Slow at one thing, and heard meanwhile: it is there.
    let ask = || {
        let logs = Command::Logs {
            instance,
            offset: 0,
            last: false,
        };
        let asked = registry.command("paris-1", logs, Duration::from_millis(600));
        registry.expecting("paris-1", asked)
    };
    let speaks = async {
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            node.say(&heartbeat(4000)).await;
        }
    };
    let (outcome, ()) = tokio::join!(ask(), speaks);
    assert!(outcome.is_err());
    assert!(registry.silent().borrow().is_empty());

    // A last word just after the question, then nothing: its visitors do not
    // wait for the end of the question.
    let last_word = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        node.say(&heartbeat(4000)).await;
        tokio::time::sleep(Duration::from_millis(350)).await;
        registry.silent().borrow().contains("paris-1")
    };
    let (outcome, silent) = tokio::join!(ask(), last_word);
    assert!(outcome.is_err());
    assert!(silent);
    assert!(let_go(&mut before).await);
    node.say(&heartbeat(4000)).await;
    let mut silent = registry.silent();
    silent.wait_for(|s| s.is_empty()).await.unwrap();
    let mut before = tokio::net::TcpStream::connect(address).await.unwrap();
    // After the questions it left.
    while !opened(node.hear().await) {}

    assert!(ask().await.is_err());
    assert!(registry.silent().borrow().contains("paris-1"));
    assert!(let_go(&mut before).await);
    let mut meanwhile = tokio::net::TcpStream::connect(address).await.unwrap();
    assert!(let_go(&mut meanwhile).await);

    node.say(&heartbeat(4000)).await;
    let mut silent = registry.silent();
    silent.wait_for(|s| s.is_empty()).await.unwrap();
    let mut after = tokio::net::TcpStream::connect(address).await.unwrap();
    assert!(!let_go(&mut after).await, "carried there again");
}

/// A node that is connected and answers nothing more (its network cut, its
/// machine frozen): a deployment does not wait for it longer than for a node
/// lost, and the application runs here.
#[tokio::test]
async fn a_deployment_does_not_wait_for_a_node_that_no_longer_answers() {
    use hostrix_contracts::ports::{NullLogs, Runtime as _};

    let mut world = world().await;
    world.registry.timeout = Duration::from_secs(1);
    world.registry.register("paris-1", None).await.unwrap();
    let (mut node, _served) = connect(&world, "paris-1");
    node.say(&hello("paris-1", vec![1, 2, 3])).await;
    assert_eq!(
        node.hear().await,
        Some(Message::Welcome {
            version: 3,
            fence: 0
        })
    );
    node.sender.speak(3);
    node.say(&heartbeat(4000)).await;
    while world.registry.candidates().await.unwrap()[0].capacity.ports == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let packaged = world._dir.path().join("packaged");
    std::fs::create_dir_all(&packaged).unwrap();
    let (mut spec, _) = crate::journal::tests::spec();
    spec.placement.nodes = true;
    // A port free now is enough: nothing else is started on it.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    spec.port = free.local_addr().unwrap().port();
    drop(free);
    let artifacts = hostrix_artifacts::ArtifactStore::new(
        world._dir.path().join("artifacts"),
        Arc::new(world.clock.clone()),
    );
    artifacts
        .adopt(
            spec.app,
            spec.artifact.build,
            &packaged,
            spec.artifact.mode,
            None,
        )
        .await
        .unwrap();
    let here = hostrix_runtime::MemoryRuntime::new();
    let runtime = cluster::ClusterRuntime::new(
        here.clone(),
        world.registry.clone(),
        cluster::Sources {
            artifacts,
            runtimes: world._dir.path().join("runtimes"),
            logs: world._dir.path().join("logs"),
            scratch: world._dir.path().join("bundles"),
        },
    );
    let started = tokio::time::timeout(Duration::from_secs(20), runtime.start(&spec, &NullLogs));
    started.await.unwrap().unwrap();
    // It was asked, and never answered.
    assert!(matches!(
        node.hear().await,
        Some(Message::Command {
            command: hostrix_agent_protocol::Command::Fetch { ticket: None, .. },
            ..
        })
    ));
    assert_eq!(here.alive(), 1, "it runs here");
    assert!(runtime.node_of(spec.instance).is_none());
}

#[tokio::test]
async fn a_stop_of_the_control_plane_is_not_the_fault_of_the_nodes() {
    let world = world().await;
    world.registry.register("paris-1", None).await.unwrap();
    let mut node = world.stores.nodes().get("paris-1").await.unwrap();
    node.state = "online".to_owned();
    node.last_seen_at = Some(world.clock.now());
    world.stores.nodes().save(&node).await.unwrap();

    // Stopped for an hour, then started: the node has its time to connect.
    world.clock.advance(Duration::from_secs(3600));
    let again = Registry::open(
        &world._dir.path().join("cluster"),
        world.stores.clone(),
        Arc::new(world.clock.clone()),
        world.seen.clone(),
        Duration::from_secs(30),
    )
    .unwrap();
    assert!(again.sweep().await.unwrap().is_empty());
    world.clock.advance(Duration::from_secs(31));
    assert_eq!(again.sweep().await.unwrap(), ["paris-1"]);
}

mod agent {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use hostrix_agent_protocol::{Command, Outcome};
    use hostrix_contracts::model::{HealthCheck, InstanceSpec};
    use hostrix_contracts::node::{DataPlane, HealthWatch, NodeInstance};
    use hostrix_core::id::{AppId, InstanceId};

    use super::*;
    use crate::agent::{Ended, FixedCapacity, NodeAgent};

    /// A Data Plane that answers at once, but waits for health.
    #[derive(Default)]
    pub(super) struct Fake {
        reserved: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl DataPlane for Fake {
        fn node(&self) -> NodeInfo {
            NodeInfo::local()
        }
        fn ports_free(&self, _: usize) -> bool {
            true
        }
        fn port_range(&self) -> (u16, u16) {
            (21_000, 21_999)
        }
        fn reserve(&self, _: AppId, _: InstanceId) -> HostrixResult<u16> {
            let n = self.reserved.fetch_add(1, Ordering::SeqCst);
            Ok(21_000 + u16::try_from(n).unwrap())
        }
        async fn start(&self, _: &InstanceSpec) -> HostrixResult<()> {
            Err(HostrixError::invalid("nothing to start here"))
        }
        async fn wait_healthy(&self, _: InstanceId, _: u16, _: &HealthWatch) -> HostrixResult<()> {
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(())
        }
        fn keep(&self, _: InstanceSpec, _: HealthWatch) {}
        async fn retire(&self, _: InstanceId, _: Duration) {}
        fn forget(&self, _: InstanceId) {}
        fn instance(&self, id: InstanceId) -> HostrixResult<NodeInstance> {
            Err(HostrixError::not_found("instance", id))
        }
        fn instances_of(&self, _: AppId) -> Vec<NodeInstance> {
            Vec::new()
        }
        fn running(&self) -> usize {
            self.reserved.load(Ordering::SeqCst)
        }
    }

    fn sealed(sender: &mut Sender, at: i64, message: Message) -> hostrix_agent_protocol::Envelope {
        sender.seal(&message, at).unwrap()
    }

    fn agent(world: &World, name: &str) -> NodeAgent {
        NodeAgent {
            name: name.into(),
            key: world.registry.key_of(name),
            node: Arc::new(Fake::default()),
            capacity: Arc::new(FixedCapacity(Capacity {
                cpu_millis: 1000,
                memory_mib: 512,
                disk_mib: 9000,
                ports: 999,
            })),
            clock: Arc::new(world.clock.clone()),
            heartbeat: Duration::from_millis(50),
            quiet: crate::agent::QUIET,
            software: "test".into(),
            journal: Arc::new(
                crate::journal::Journal::open(&world._dir.path().join(format!("journal-{name}")))
                    .unwrap(),
            ),
            updates: None,
            credentials: credentials(),
            outpost: None,
            databases: None,
            edge: None,
        }
    }

    #[tokio::test]
    async fn the_agent_joins_the_registry_and_beats() {
        let world = world().await;
        world.registry.register("paris-1", None).await.unwrap();
        let (control_end, node_end) = tokio::io::duplex(64 * 1024);
        let registry = world.registry.clone();
        let served = tokio::spawn(async move { registry.serve("paris-1", control_end).await });
        let running = tokio::spawn({
            let agent = agent(&world, "paris-1");
            async move { agent.run(node_end).await }
        });
        let mut online = false;
        for _ in 0..100 {
            let node = world.stores.nodes().get("paris-1").await.unwrap();
            if node.state == "online" && node.capacity.contains("9000") {
                online = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(online, "the heartbeat never came");
        running.abort();
        let _ = served.await;
    }

    #[tokio::test]
    async fn a_node_revoked_is_cut_off_at_once() {
        let world = world().await;
        world.registry.register("paris-1", None).await.unwrap();
        let (control_end, node_end) = tokio::io::duplex(64 * 1024);
        let registry = world.registry.clone();
        let served = tokio::spawn(async move { registry.serve("paris-1", control_end).await });
        let agent = agent(&world, "paris-1");
        let running = tokio::spawn(async move { agent.run(node_end).await });
        for _ in 0..200 {
            if world.registry.connected("paris-1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(world.registry.connected("paris-1"));
        world.registry.revoke("paris-1").await.unwrap();
        let soon = Duration::from_secs(5);
        let _ = tokio::time::timeout(soon, served).await.unwrap();
        let _ = tokio::time::timeout(soon, running).await.unwrap();
        assert!(!world.registry.connected("paris-1"));
        // What it said last does not take it back.
        let mut node = world.stores.nodes().get("paris-1").await.unwrap();
        assert_eq!(node.state, "revoked");
        node.state = "online".to_owned();
        let _ = world.stores.nodes().save(&node).await;
        let node = world.stores.nodes().get("paris-1").await.unwrap();
        assert_eq!(node.state, "revoked");
    }

    #[tokio::test]
    async fn a_control_plane_that_says_nothing_any_more_is_left() {
        let world = world().await;
        let (mut control_end, node_end) = tokio::io::duplex(1024 * 1024);
        let key = world.registry.key_of("lyon-1");
        let mut agent = agent(&world, "lyon-1");
        agent.quiet = Duration::from_millis(300);
        let running = tokio::spawn(async move { agent.run(node_end).await });
        let now = world.clock.now().timestamp_millis();
        let mut sender = Sender::new(key, CONTROL, 1).unwrap();
        frame::read(&mut control_end).await.unwrap().unwrap();
        let welcome = Message::Welcome {
            version: 1,
            fence: 0,
        };
        frame::write(&mut control_end, &sealed(&mut sender, now, welcome))
            .await
            .unwrap();
        // Its machine is frozen: the connection stays open, and that is all.
        let ended = tokio::time::timeout(Duration::from_secs(5), running).await;
        let error = ended.unwrap().unwrap().unwrap_err();
        assert_eq!(error.kind(), hostrix_core::ErrorKind::Timeout, "{error}");
        drop(control_end);
    }

    #[tokio::test]
    async fn a_control_plane_with_nothing_to_say_is_not_left() {
        let world = world().await;
        world.registry.register("paris-1", None).await.unwrap();
        let (control_end, node_end) = tokio::io::duplex(64 * 1024);
        let registry = world.registry.clone();
        let served = tokio::spawn(async move { registry.serve("paris-1", control_end).await });
        let mut agent = agent(&world, "paris-1");
        agent.quiet = Duration::from_millis(900);
        let running = tokio::spawn(async move { agent.run(node_end).await });
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!running.is_finished(), "asked, it answers");
        running.abort();
        let _ = served.await;
    }

    #[tokio::test]
    async fn an_unknown_node_is_told_and_stops() {
        let world = world().await;
        let (control_end, node_end) = tokio::io::duplex(64 * 1024);
        let registry = world.registry.clone();
        let served = tokio::spawn(async move { registry.serve("ghost", control_end).await });
        let ended = agent(&world, "ghost").run(node_end).await.unwrap();
        let Ended::Refused(reason) = ended else {
            panic!("{ended:?}");
        };
        assert!(reason.contains("not registered"), "{reason}");
        served.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn commands_are_executed_while_heartbeats_go_on() {
        let world = world().await;
        let (mut control_end, node_end) = tokio::io::duplex(64 * 1024);
        let key = world.registry.key_of("lyon-1");
        let running = tokio::spawn({
            let agent = agent(&world, "lyon-1");
            async move { agent.run(node_end).await }
        });
        let now = || world.clock.now().timestamp_millis();
        let mut receiver = Receiver::new(key, "lyon-1");
        let mut sender = Sender::new(key, CONTROL, 1).unwrap();
        let hello = frame::read(&mut control_end).await.unwrap().unwrap();
        assert!(matches!(
            receiver.open(&hello, now()).unwrap(),
            Message::Hello { .. }
        ));
        frame::write(
            &mut control_end,
            &sealed(
                &mut sender,
                now(),
                Message::Welcome {
                    version: 1,
                    fence: 0,
                },
            ),
        )
        .await
        .unwrap();
        let app = AppId::new();
        let instance = InstanceId::new();
        for (id, command) in [
            (
                1,
                Command::WaitHealthy {
                    instance,
                    port: 21_000,
                    watch: HealthWatch {
                        check: HealthCheck::Tcp,
                        interval: Duration::from_secs(1),
                        timeout: Duration::from_secs(1),
                        grace: Duration::from_secs(5),
                        healthy_threshold: 1,
                        unhealthy_threshold: 3,
                        dir: None,
                        env: Default::default(),
                        asked: false,
                    },
                },
            ),
            (2, Command::Reserve { app, instance }),
            (3, Command::Instances { app }),
            (4, Command::Forget { instance }),
        ] {
            frame::write(
                &mut control_end,
                &sealed(&mut sender, now(), Message::Command { id, command }),
            )
            .await
            .unwrap();
        }
        // A message of a newer version.
        let unknown = sender.seal_body(r#"{"type":"teleport"}"#.into(), now());
        frame::write(&mut control_end, &unknown).await.unwrap();

        let mut done = Vec::new();
        let mut beats_before_health = 0;
        let mut unsupported = false;
        while done.len() < 4 || !unsupported {
            let envelope = frame::read(&mut control_end).await.unwrap().unwrap();
            match receiver.open(&envelope, now()).unwrap() {
                Message::Heartbeat { .. } if done.len() < 4 => beats_before_health += 1,
                Message::Done { id, outcome } => done.push((id, outcome)),
                Message::Unsupported { seq } => {
                    assert_eq!(seq, unknown.seq);
                    unsupported = true;
                }
                _ => {}
            }
        }
        // The slow health check answered last; heartbeats went on meanwhile.
        assert_eq!(done.last().unwrap().0, 1);
        assert!(beats_before_health >= 3, "{beats_before_health}");
        assert!(done.contains(&(2, Outcome::Port { port: 21_000 })));
        assert!(done.contains(&(3, Outcome::Instances { instances: vec![] })));
        assert!(done.contains(&(4, Outcome::Ok)));

        // One more command, then the Control Plane goes: the agent says so.
        let retire = sealed(
            &mut sender,
            now(),
            Message::Command {
                id: 5,
                command: Command::Retire {
                    instance,
                    grace: Duration::from_secs(1),
                },
            },
        );
        frame::write(&mut control_end, &retire).await.unwrap();
        drop(control_end);
        assert_eq!(running.await.unwrap().unwrap(), Ended::Closed);
    }
}

#[tokio::test]
async fn placement_follows_drains_incidents_labels_and_volumes() {
    use crate::placement::Request;
    use hostrix_core::id::AppId;

    let world = world().await;
    for name in ["paris-1", "paris-2"] {
        world.registry.register(name, None).await.unwrap();
        let (mut node, served) = connect(&world, name);
        node.say(&hello(name, vec![1])).await;
        assert_eq!(
            node.hear().await,
            Some(Message::Welcome {
                version: 1,
                fence: 0
            })
        );
        node.say(&heartbeat(if name == "paris-1" { 4096 } else { 2048 }))
            .await;
        drop(node);
        served.await.unwrap().unwrap();
    }
    let app = AppId::new();
    let wanted = |instances| Request {
        instances,
        memory_mib: 256,
        cpu_millis: 100,
        ..Request::default()
    };
    let placed = world.registry.place(app, wanted(2)).await.unwrap();
    assert_eq!(placed.nodes.get("paris-1"), Some(&2));

    // Drained: nothing new.
    world.registry.drain("paris-1").await.unwrap();
    let placed = world.registry.place(app, wanted(2)).await.unwrap();
    assert_eq!(placed.nodes, [("paris-2".to_owned(), 2)].into());
    world.registry.reintegrate("paris-1").await.unwrap();

    // Lost, then back: held out until reintegrated.
    world.clock.advance(Duration::from_secs(60));
    assert_eq!(world.registry.sweep().await.unwrap().len(), 2);
    for (name, memory) in [("paris-1", 4096), ("paris-2", 2048)] {
        let (mut node, served) = connect(&world, name);
        node.say(&hello(name, vec![1])).await;
        node.hear().await;
        node.say(&heartbeat(memory)).await;
        drop(node);
        served.await.unwrap().unwrap();
    }
    for candidate in world.registry.candidates().await.unwrap() {
        assert_eq!(candidate.held.as_deref(), Some("back after an incident"));
    }
    assert!(world.registry.place(app, wanted(1)).await.is_err());
    assert!(
        world
            .seen
            .0
            .lock()
            .unwrap()
            .contains(&("paris-1".into(), "drained".into()))
    );
    world.registry.reintegrate("paris-1").await.unwrap();
    world.registry.reintegrate("paris-2").await.unwrap();

    // Labels and constraints.
    world
        .registry
        .label("paris-2", &[("disk".to_owned(), "ssd".to_owned())].into())
        .await
        .unwrap();
    let mut on_ssd = wanted(1);
    on_ssd.constraints.insert("disk".into(), "ssd".into());
    let placed = world.registry.place(app, on_ssd).await.unwrap();
    assert_eq!(placed.nodes, [("paris-2".to_owned(), 1)].into());
    assert!(
        world
            .registry
            .label(
                "paris-2",
                &[("bad label".to_owned(), "x".to_owned())].into()
            )
            .await
            .is_err()
    );

    // A volume: its home recorded, then followed; paris-2 is too small now.
    let mut with_data = wanted(1);
    with_data.volumes = vec!["data".into()];
    let placed = world.registry.place(app, with_data.clone()).await.unwrap();
    let home = placed.volumes["data"].clone();
    assert_eq!(home, "paris-1", "the roomiest");
    assert_eq!(
        world.stores.nodes().volume_homes(app).await.unwrap()[0].node,
        home
    );
    world.registry.drain("paris-1").await.unwrap();
    let refused = world
        .registry
        .place(app, with_data)
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("paris-1: held out (drained)"), "{refused}");

    // Revoked: never reintegrated.
    world.registry.revoke("paris-2").await.unwrap();
    assert!(world.registry.reintegrate("paris-2").await.is_err());
}

mod alone {
    use std::sync::Mutex;

    use hostrix_agent_protocol::Command;
    use hostrix_contracts::model::{InstanceSpec, InstanceState, InstanceStatus};
    use hostrix_contracts::node::{DataPlane, HealthWatch, NodeInstance};
    use hostrix_core::id::{AppId, InstanceId};

    use super::*;
    use crate::agent::{Ended, FixedCapacity, NodeAgent};
    use crate::journal::Journal;

    /// A Data Plane that runs what it is asked, in memory.
    #[derive(Default)]
    struct Machine {
        running: Mutex<Vec<NodeInstance>>,
        next_port: Mutex<u16>,
    }

    #[async_trait::async_trait]
    impl DataPlane for Machine {
        fn node(&self) -> NodeInfo {
            NodeInfo::local()
        }
        fn ports_free(&self, _: usize) -> bool {
            true
        }
        fn port_range(&self) -> (u16, u16) {
            (22_000, 22_999)
        }
        fn reserve(&self, _: AppId, _: InstanceId) -> HostrixResult<u16> {
            let mut next = self.next_port.lock().unwrap();
            *next += 1;
            Ok(22_000 + *next)
        }
        async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()> {
            self.running.lock().unwrap().push(NodeInstance {
                id: spec.instance,
                app: spec.app,
                release: spec.release,
                process: None,
                port: spec.port,
                status: InstanceStatus {
                    instance: spec.instance,
                    state: InstanceState::Running,
                    handle: None,
                    since: chrono::Utc::now(),
                    restarts: 0,
                },
            });
            Ok(())
        }
        async fn wait_healthy(&self, _: InstanceId, _: u16, _: &HealthWatch) -> HostrixResult<()> {
            Ok(())
        }
        fn keep(&self, _: InstanceSpec, _: HealthWatch) {}
        async fn retire(&self, id: InstanceId, _: Duration) {
            self.running.lock().unwrap().retain(|i| i.id != id);
        }
        fn forget(&self, id: InstanceId) {
            self.running.lock().unwrap().retain(|i| i.id != id);
        }
        fn instance(&self, id: InstanceId) -> HostrixResult<NodeInstance> {
            self.running
                .lock()
                .unwrap()
                .iter()
                .find(|i| i.id == id)
                .cloned()
                .ok_or_else(|| HostrixError::not_found("instance", id))
        }
        fn instances_of(&self, app: AppId) -> Vec<NodeInstance> {
            self.all_instances()
                .into_iter()
                .filter(|i| i.app == app)
                .collect()
        }
        fn all_instances(&self) -> Vec<NodeInstance> {
            self.running.lock().unwrap().clone()
        }
        fn running(&self) -> usize {
            self.running.lock().unwrap().len()
        }
    }

    fn agent(world: &World, name: &str, machine: Arc<Machine>, journal: Arc<Journal>) -> NodeAgent {
        NodeAgent {
            name: name.into(),
            key: world.registry.key_of(name),
            node: machine,
            capacity: Arc::new(FixedCapacity(Capacity::default())),
            clock: Arc::new(world.clock.clone()),
            heartbeat: Duration::from_millis(30),
            quiet: crate::agent::QUIET,
            software: "test".into(),
            journal,
            updates: None,
            credentials: credentials(),
            outpost: None,
            databases: None,
            edge: None,
        }
    }

    #[tokio::test]
    async fn a_server_that_led_before_another_is_not_obeyed() {
        let world = world().await;
        world.registry.register("lyon-1", None).await.unwrap();
        let state = world._dir.path().join("lyon-1-state");
        // Who leads, and whether the node goes on with it.
        for (fence, obeyed) in [
            (0, true),
            (8, true),
            (9, true),
            (8, false),
            (0, false),
            (9, true),
        ] {
            // Read again from its disk each time.
            let journal = Arc::new(Journal::open(&state).unwrap());
            let agent = agent(&world, "lyon-1", Arc::default(), journal);
            let registry = world.registry.clone().with_fence(fence);
            let (control_end, node_end) = tokio::io::duplex(64 * 1024);
            let serving = tokio::spawn(async move { registry.serve("lyon-1", control_end).await });
            let within = Duration::from_millis(300);
            let ended = tokio::time::timeout(within, agent.run(node_end)).await;
            serving.abort();
            match ended {
                Err(_) => assert!(obeyed, "{fence} was obeyed"),
                Ok(ended) => {
                    let error = ended.unwrap_err().to_string();
                    assert!(
                        !obeyed && error.contains("does not lead"),
                        "{fence}: {error}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn a_node_alone_keeps_its_applications_and_resynchronizes() {
        let world = world().await;
        world.registry.register("lyon-1", None).await.unwrap();
        let state = world._dir.path().join("lyon-1-state");
        let journal = Arc::new(Journal::open(&state).unwrap());
        let machine = Arc::new(Machine::default());

        // Connected: the Control Plane has it start and keep an instance.
        let (mut control_end, node_end) = tokio::io::duplex(64 * 1024);
        let running = tokio::spawn({
            let agent = agent(&world, "lyon-1", Arc::clone(&machine), Arc::clone(&journal));
            async move { agent.run(node_end).await }
        });
        let key = world.registry.key_of("lyon-1");
        let now = || world.clock.now().timestamp_millis();
        let mut receiver = Receiver::new(key, "lyon-1");
        let mut sender = Sender::new(key, CONTROL, 1).unwrap();
        frame::read(&mut control_end).await.unwrap().unwrap();
        let welcome = sender
            .seal(
                &Message::Welcome {
                    version: 1,
                    fence: 0,
                },
                now(),
            )
            .unwrap();
        frame::write(&mut control_end, &welcome).await.unwrap();
        let first = frame::read(&mut control_end).await.unwrap().unwrap();
        assert!(matches!(
            receiver.open(&first, now()).unwrap(),
            Message::Inventory { instances } if instances.is_empty()
        ));
        let (spec, watch) = crate::journal::tests::spec();
        for (id, command) in [
            (
                1,
                Command::Start {
                    spec: Box::new(spec.clone()),
                },
            ),
            (
                2,
                Command::Keep {
                    spec: Box::new(spec.clone()),
                    watch: watch.clone(),
                    restart: true,
                },
            ),
        ] {
            let sealed = sender
                .seal(&Message::Command { id, command }, now())
                .unwrap();
            frame::write(&mut control_end, &sealed).await.unwrap();
        }
        let mut done = 0;
        while done < 2 {
            let envelope = frame::read(&mut control_end).await.unwrap().unwrap();
            if matches!(
                receiver.open(&envelope, now()).unwrap(),
                Message::Done { .. }
            ) {
                done += 1;
            }
        }
        assert_eq!(journal.kept().len(), 1, "validated: kept on the disk");

        // The Control Plane goes: the node is alone.
        drop(control_end);
        assert_eq!(running.await.unwrap().unwrap(), Ended::Closed);

        // The node restarts while alone: nothing runs, its journal remains.
        let machine = Arc::new(Machine::default());
        let journal = Arc::new(Journal::open(&state).unwrap());
        let alone = agent(&world, "lyon-1", Arc::clone(&machine), Arc::clone(&journal));
        assert_eq!(alone.restore().await.unwrap(), 1);
        assert_eq!(machine.running(), 1, "its application runs again");
        assert_eq!(alone.restore().await.unwrap(), 0, "once");
        // What happened meanwhile is queued.
        for state in [InstanceState::Crashed, InstanceState::Running] {
            journal.publish(Event::new(
                &world.clock,
                Some(spec.app),
                EventKind::InstanceChanged {
                    instance: spec.instance,
                    state,
                },
            ));
        }
        assert_eq!(journal.waiting(), 2);

        // What it may not say: that an application of another node changed,
        // or that one is deleted, which would take its data away.
        let elsewhere = InstanceId::new();
        for (app, kind) in [
            (spec.app, EventKind::AppDeleted),
            (
                AppId::new(),
                EventKind::InstanceChanged {
                    instance: spec.instance,
                    state: InstanceState::Unhealthy,
                },
            ),
            (
                spec.app,
                EventKind::InstanceChanged {
                    instance: elsewhere,
                    state: InstanceState::Unhealthy,
                },
            ),
        ] {
            journal.publish(Event::new(&world.clock, Some(app), kind));
        }
        let (placed, app) = (spec.instance, spec.app);
        world
            .registry
            .places(Box::new(move |instance| match instance {
                _ if instance == placed => Some(("lyon-1".to_owned(), app)),
                _ if instance == elsewhere => Some(("paris-1".to_owned(), app)),
                _ => None,
            }));

        // Back with the Control Plane: inventory, events published once,
        // acknowledged, dropped.
        world.clock.advance(Duration::from_secs(60));
        world.registry.sweep().await.unwrap();
        let (control_end, node_end) = tokio::io::duplex(64 * 1024);
        let registry = world.registry.clone();
        let served = tokio::spawn(async move { registry.serve("lyon-1", control_end).await });
        let running = tokio::spawn(async move { alone.run(node_end).await });
        for _ in 0..100 {
            if journal.waiting() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(journal.waiting(), 0, "acknowledged");
        assert_eq!(
            world.stores.nodes().get("lyon-1").await.unwrap().instances,
            1
        );
        let republished: Vec<InstanceState> = world
            .seen
            .1
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::InstanceChanged { state, .. } => Some(*state),
                _ => None,
            })
            .collect();
        assert_eq!(
            republished,
            [InstanceState::Crashed, InstanceState::Running]
        );
        let seen: Vec<String> = {
            let seen = world.seen.1.lock().unwrap();
            seen.iter().map(|e| e.kind.name().to_owned()).collect()
        };
        assert!(!seen.contains(&"app_deleted".to_owned()), "{seen:?}");
        running.abort();
        let _ = served.await;

        // An event sent again (its acknowledgement lost) is published once.
        let again = journal.pending(0, 10);
        assert!(again.is_empty());
        let before = world.seen.1.lock().unwrap().len();
        let resent = vec![hostrix_agent_protocol::QueuedEvent {
            seq: 1,
            event: Event::new(&world.clock, None, EventKind::AppCreated),
        }];
        assert_eq!(world.registry.republish("lyon-1", resent), 5);
        assert_eq!(world.seen.1.lock().unwrap().len(), before);
    }
}

/// The program of a node replaced, and what comes before the Control Plane.
mod updates {
    use std::path::Path;

    use base64::Engine as _;
    use hostrix_agent_protocol::{Command, VERSIONS};
    use hostrix_update::{
        ARCH, ARCHIVE, Keys, MANIFEST, NODE_PROGRAM, Release, ReleaseKey, SIGNATURE,
    };

    use super::*;
    use crate::rollout::{Phase, Precaution, Preparation, Rollout, StepState};
    use crate::software::Software;

    /// A program that says it is hostrix-node `version`.
    fn program(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho hostrix-node {version}\n").into_bytes()
    }

    fn archive(version: &str) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let bytes = program(version);
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(
            &mut header,
            format!("{ARCHIVE}/{NODE_PROGRAM}"),
            bytes.as_slice(),
        )
        .unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn release(version: &str) -> Release {
        Release::describe(version, &[(ARCH, &archive(version))], VERSIONS).unwrap()
    }

    fn offer(key: &ReleaseKey, release: &Release) -> Command {
        let signed = key.sign(&serde_json::to_string(release).unwrap());
        Command::UpdateOffer {
            manifest: signed.manifest,
            signature: signed.signature,
        }
    }

    fn part(offset: u64, bytes: &[u8]) -> Command {
        Command::UpdateChunk {
            offset,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    async fn refused(software: &Software, command: Command, why: &str) {
        match software.take(command).await {
            Outcome::Failed { error } => assert!(error.contains(why), "{error}"),
            other => panic!("{other:?}, not `{why}`"),
        }
    }

    /// Gives `version` to `software`, whole.
    async fn give(software: &Software, key: &ReleaseKey, version: &str) {
        assert_eq!(
            software.take(offer(key, &release(version))).await,
            Outcome::Ok
        );
        let bytes = program(version);
        let (first, second) = bytes.split_at(10);
        assert_eq!(software.take(part(0, first)).await, Outcome::Ok);
        assert_eq!(software.take(part(10, second)).await, Outcome::Ok);
        assert_eq!(software.take(Command::UpdateSwitch).await, Outcome::Ok);
    }

    #[tokio::test]
    async fn a_node_takes_only_a_newer_program_that_is_signed_and_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (key, _) = ReleaseKey::generate().unwrap();
        let keys = Keys::parse(&[key.public()]).unwrap();
        let at = |version: &str| Software::new(dir.path(), keys.clone(), version);
        let node = at("1.0.0");
        assert_eq!(node.chosen(), None);

        let none = Software::new(dir.path(), Keys::default(), "1.0.0");
        refused(&none, offer(&key, &release("1.1.0")), "knows no key").await;
        let (other, _) = ReleaseKey::generate().unwrap();
        refused(&node, offer(&other, &release("1.1.0")), "no key known here").await;
        refused(&node, offer(&key, &release("0.9.0")), "not newer").await;
        let mut far = release("3.0.0");
        far.updates_from = "2.0.0".into();
        refused(&node, offer(&key, &far), "install 2.0.0 first").await;
        refused(&node, part(0, b"x"), "no update was offered").await;
        refused(&node, Command::UpdateSwitch, "no update was offered").await;

        // Not in order, then not what was signed: all of it is dropped.
        node.take(offer(&key, &release("1.1.0"))).await;
        refused(&node, part(5, b"x"), "0 was awaited").await;
        refused(&node, Command::UpdateSwitch, "no update was offered").await;
        node.take(offer(&key, &release("1.1.0"))).await;
        node.take(part(0, b"something else")).await;
        refused(&node, Command::UpdateSwitch, "does not match").await;
        // Signed, yet not the version it says.
        let mut lying = release("1.1.0");
        lying.programs.get_mut(ARCH).unwrap().node_sha256 =
            hostrix_update::sha256(&program("1.0.9"));
        node.take(offer(&key, &lying)).await;
        node.take(part(0, &program("1.0.9"))).await;
        refused(&node, Command::UpdateSwitch, "is not version 1.1.0").await;
        assert_eq!(node.chosen(), None, "nothing in place");
    }

    #[tokio::test]
    async fn the_program_of_an_update_is_kept_once_welcomed_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let (key, _) = ReleaseKey::generate().unwrap();
        let keys = Keys::parse(&[key.public()]).unwrap();
        let at = |version: &str| Software::new(dir.path(), keys.clone(), version);
        let installed = at("1.0.0");
        give(&installed, &key, "1.1.0").await;
        let new = installed.chosen().unwrap();
        assert_eq!(new, dir.path().join("1.1.0").join(NODE_PROGRAM));
        assert!(!installed.on_trial());
        assert!(at("1.1.0").on_trial());
        assert_eq!(at("1.1.0").chosen(), None, "it is the one that runs");
        at("1.1.0").confirm();
        assert!(!at("1.1.0").on_trial());
        for _ in 0..5 {
            assert_eq!(installed.chosen().as_ref(), Some(&new), "kept");
        }

        // The next one never starts: after three times, the one before.
        give(&at("1.1.0"), &key, "1.2.0").await;
        for _ in 0..3 {
            assert!(installed.chosen().unwrap().ends_with("1.2.0/hostrix-node"));
        }
        assert_eq!(installed.chosen().as_ref(), Some(&new));
        // Asked again, it is tried again; not welcomed in time, gone.
        give(&at("1.1.0"), &key, "1.2.0").await;
        assert!(installed.chosen().unwrap().ends_with("1.2.0/hostrix-node"));
        at("1.2.0").refuse();
        assert_eq!(installed.chosen().as_ref(), Some(&new));
        at("1.1.0").refuse();
        assert_eq!(installed.chosen().as_ref(), Some(&new), "kept is kept");
        // The installed program caught up: it runs itself.
        assert_eq!(at("1.1.0").chosen(), None);
        assert_eq!(at("2.0.0").chosen(), None);

        // Changed since by something else on the machine: not run.
        std::fs::write(&new, program("1.1.0 changed")).unwrap();
        assert_eq!(installed.chosen(), None);
        std::fs::write(&new, program("1.1.0")).unwrap();
        assert!(installed.chosen().is_some());
        let (thief, _) = ReleaseKey::generate().unwrap();
        let signed = thief.sign(&serde_json::to_string(&release("1.1.0")).unwrap());
        std::fs::write(dir.path().join("1.1.0").join(SIGNATURE), signed.signature).unwrap();
        assert_eq!(installed.chosen(), None);
    }

    /// Backs up, or not; how many times.
    #[derive(Debug, Default)]
    struct Backup {
        taken: std::sync::atomic::AtomicUsize,
        fails: bool,
    }

    #[async_trait::async_trait]
    impl Precaution for Backup {
        async fn take(&self) -> HostrixResult<String> {
            if self.fails {
                return Err(HostrixError::Unavailable("the bucket is full".into()));
            }
            self.taken.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok("hostrix-1.hxb".into())
        }
    }

    impl Backup {
        fn taken(&self) -> usize {
            self.taken.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    fn publish(dir: &Path, key: Option<&ReleaseKey>, release: &Release) {
        std::fs::create_dir_all(dir).unwrap();
        let text = serde_json::to_string(release).unwrap();
        std::fs::write(dir.join(MANIFEST), &text).unwrap();
        let _ = std::fs::remove_file(dir.join(SIGNATURE));
        if let Some(key) = key {
            std::fs::write(dir.join(SIGNATURE), key.sign(&text).signature).unwrap();
        }
        std::fs::write(
            dir.join(format!("{ARCHIVE}.tar.gz")),
            archive(&release.version),
        )
        .unwrap();
    }

    async fn ended(rollout: &Rollout, version: &str) -> Preparation {
        rollout.begin(version, false).unwrap();
        for _ in 0..200 {
            let now = rollout.preparation().unwrap();
            if now.ended_at.is_some() {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never ended: {rollout:?}");
    }

    #[tokio::test]
    async fn what_does_not_go_together_stops_the_update_before_anything_changes() {
        let world = world().await;
        let from = world._dir.path().join("releases");
        let (key, _) = ReleaseKey::generate().unwrap();
        let backup = Arc::new(Backup::default());
        let rollout = |keys: Keys, backup: Arc<Backup>| {
            Rollout::new(
                Arc::new(hostrix_update::DirReleases(from.clone())),
                keys,
                "1.0.0",
                backup,
                Arc::new(world.clock.clone()),
            )
            .with_nodes(world.registry.clone(), Duration::from_secs(2))
        };
        let keys = Keys::parse(&[key.public()]).unwrap();
        let signed = rollout(keys.clone(), backup.clone());
        let error = signed.begin("1.0.0", false).unwrap_err().to_string();
        assert!(error.contains("not newer"), "{error}");
        assert!(signed.begin("../..", false).is_err());

        // Not signed, not the version asked, too far, a backup refused.
        let why = async |rollout: &Rollout, version: &str| {
            let now = ended(rollout, version).await;
            assert_eq!(now.phase, Phase::Failed);
            now.error.unwrap()
        };
        publish(&from, None, &release("1.1.0"));
        assert!(why(&signed, "1.1.0").await.contains("RELEASE.sig"));
        publish(&from, Some(&key), &release("1.1.0"));
        assert!(
            why(&signed, "1.2.0")
                .await
                .contains("latest release is 1.1.0")
        );
        let mut far = release("3.0.0");
        far.updates_from = "2.0.0".into();
        publish(&from, Some(&key), &far);
        assert!(why(&signed, "3.0.0").await.contains("install 2.0.0 first"));
        publish(&from, Some(&key), &release("1.1.0"));
        let failing = rollout(
            keys.clone(),
            Arc::new(Backup {
                fails: true,
                ..Backup::default()
            }),
        );
        assert!(why(&failing, "1.1.0").await.contains("bucket is full"));
        assert_eq!(backup.taken(), 0);

        // Nodes away: left when still spoken with, or in the way.
        for (name, software, protocol) in [
            ("away", Some("1.0.0"), Some(1)),
            ("done", Some("1.1.0"), Some(2)),
            ("gone", Some("0.1.0"), Some(9)),
            ("new", None, None),
        ] {
            world.registry.register(name, None).await.unwrap();
            let mut node = world.stores.nodes().get(name).await.unwrap();
            node.software = software.map(str::to_owned);
            node.protocol = protocol;
            world.stores.nodes().save(&node).await.unwrap();
        }
        let blocked = why(&signed, "1.1.0").await;
        assert!(
            blocked.contains("gone (0.1.0) would no longer be spoken with by 1.1.0"),
            "{blocked}"
        );
        assert_eq!(backup.taken(), 0, "nothing changed");
        world.registry.revoke("gone").await.unwrap();
        let now = ended(&signed, "1.1.0").await;
        assert_eq!((now.phase, now.signed), (Phase::Ready, true), "{now:?}");
        assert_eq!(now.backup.as_deref(), Some("hostrix-1.hxb"));
        assert_eq!(backup.taken(), 1);
        let seen: Vec<_> = now
            .nodes
            .iter()
            .map(|s| (s.node.as_str(), s.state))
            .collect();
        assert_eq!(
            seen,
            [
                ("away", StepState::Left),
                ("done", StepState::Updated),
                ("new", StepState::Left)
            ]
        );
        let note = now.nodes[0].note.as_deref().unwrap();
        assert!(note.contains("not connected: still at 1.0.0"), "{note}");

        // Without any key, one nobody signed goes only when that is asked.
        publish(&from, None, &release("1.1.0"));
        let open = rollout(Keys::default(), backup.clone());
        assert!(why(&open, "1.1.0").await.contains("RELEASE.sig"));
        open.begin("1.1.0", true).unwrap();
        let twice = open.begin("1.1.0", true).unwrap_err().to_string();
        assert!(twice.contains("already being prepared"), "{twice}");
    }

    #[tokio::test]
    async fn a_node_that_does_not_know_updates_says_so() {
        let world = world().await;
        world.registry.register("old", None).await.unwrap();
        let (mut node, _served) = connect(&world, "old");
        node.say(&hello("old", vec![1])).await;
        assert_eq!(
            node.hear().await,
            Some(Message::Welcome {
                version: 1,
                fence: 0
            })
        );
        // A newer one, seen first by a Control Plane that only speaks 1.
        assert_eq!(negotiate(&[1], VERSIONS), Some(1));
        let (key, _) = ReleaseKey::generate().unwrap();
        let from = world._dir.path().join("releases");
        publish(&from, Some(&key), &release("1.1.0"));
        let rollout = Rollout::new(
            Arc::new(hostrix_update::DirReleases(from)),
            Keys::parse(&[key.public()]).unwrap(),
            "1.0.0",
            Arc::new(Backup::default()),
            Arc::new(world.clock.clone()),
        )
        .with_nodes(world.registry.clone(), Duration::from_secs(2));
        let now = ended(&rollout, "1.1.0").await;
        assert_eq!(now.phase, Phase::Ready, "{now:?}");
        let note = now.nodes[0].note.as_deref().unwrap();
        assert!(note.contains("too old to update by itself"), "{note}");
    }
}

#[tokio::test]
async fn a_region_is_lost_with_its_nodes_and_comes_back_with_them() {
    use hostrix_contracts::cloud::{
        Change, NewResource, Operation, RegionSpec, ResourceKind, ResourceState,
        ResourceStore as _, ZoneSpec,
    };

    let world = world().await;
    let resources = world.stores.resources();
    resources.ensure_local().await.unwrap();
    let make = async |new: NewResource| {
        let key = format!("make {} {:?}", new.name, new.parent);
        let made = resources.apply(&Operation::create(key, new)).await;
        made.unwrap().resource.id
    };
    let mut ids = Vec::new();
    for (name, country) in [("paris", "FR"), ("milan", "IT")] {
        let spec = RegionSpec {
            title: String::new(),
            country: Some(country.into()),
        };
        let region = NewResource::new(ResourceKind::Region, name);
        let region = make(region.spec(&spec).unwrap()).await;
        ids.push(region);
        for zone in ["a", "b"] {
            let new = NewResource::new(ResourceKind::AvailabilityZone, zone).inside(region);
            let spec = ZoneSpec::default();
            make(new.spec(&spec).unwrap()).await;
        }
    }
    let beat = async |name: &str| {
        let (mut node, served) = connect(&world, name);
        node.say(&hello(name, vec![1])).await;
        node.hear().await;
        node.say(&heartbeat(4096)).await;
        drop(node);
        served.await.unwrap().unwrap();
    };
    for (name, region, zone) in [
        ("par-1", "paris", "a"),
        ("par-2", "paris", "b"),
        ("mil-1", "milan", "a"),
    ] {
        world.registry.register(name, None).await.unwrap();
        let labels = [
            ("region".to_owned(), region.to_owned()),
            ("zone".to_owned(), zone.to_owned()),
        ];
        world.registry.label(name, &labels.into()).await.unwrap();
        beat(name).await;
    }
    let said = || {
        let events = std::mem::take(&mut *world.seen.1.lock().unwrap());
        let mut said = Vec::new();
        for event in events {
            if let EventKind::RegionChanged {
                region,
                zone,
                state,
            } = event.kind
            {
                said.push(format!("{region}/{} {state}", zone.unwrap_or_default()));
            }
        }
        said
    };
    world.registry.sweep().await.unwrap();
    assert!(said().is_empty(), "all is well");
    let found = world.registry.candidates().await.unwrap();
    let paris = found.iter().find(|c| c.name == "par-1").unwrap();
    assert_eq!(paris.country.as_deref(), Some("FR"));

    // One zone of Paris goes silent, then all of it.
    world.clock.advance(Duration::from_secs(40));
    beat("par-1").await;
    beat("mil-1").await;
    world.registry.sweep().await.unwrap();
    assert_eq!(said(), ["paris/b unreachable", "paris/ degraded"]);
    world.clock.advance(Duration::from_secs(40));
    beat("mil-1").await;
    world.registry.sweep().await.unwrap();
    assert_eq!(said(), ["paris/a unreachable", "paris/ unreachable"]);
    world.registry.sweep().await.unwrap();
    assert!(said().is_empty(), "once");

    // Back.
    beat("par-1").await;
    beat("par-2").await;
    beat("mil-1").await;
    world.registry.sweep().await.unwrap();
    assert_eq!(
        said(),
        ["paris/a active", "paris/b active", "paris/ active"]
    );

    // Drained by a person: it takes nothing, and stays so whatever its nodes
    // do.
    let drain = Change::Move {
        id: ids[1],
        expect: None,
        to: ResourceState::Draining,
    };
    resources
        .apply(&Operation::new("drain", drain))
        .await
        .unwrap();
    let found = world.registry.candidates().await.unwrap();
    let milan = found.iter().find(|c| c.name == "mil-1").unwrap();
    assert_eq!(milan.held.as_deref(), Some("its region milan is drained"));
    world.clock.advance(Duration::from_secs(40));
    beat("par-1").await;
    beat("par-2").await;
    world.registry.sweep().await.unwrap();
    assert_eq!(said(), ["milan/a unreachable"]);
    let milan = resources.get(ids[1]).await.unwrap();
    assert_eq!(milan.state, ResourceState::Draining);
}

#[tokio::test]
async fn a_node_says_what_it_is_made_of() {
    use hostrix_agent_protocol::Machine;

    let world = world().await;
    world.registry.register("paris-1", None).await.unwrap();
    for cores in [4, 8] {
        let (mut node, served) = connect(&world, "paris-1");
        let mut said = hello("paris-1", vec![1]);
        if let Message::Hello { machine, .. } = &mut said {
            *machine = Some(Machine {
                cpu: format!("  AMD\n{}", "x".repeat(300)),
                cores,
                ..Machine::default()
            });
        }
        node.say(&said).await;
        assert!(matches!(node.hear().await, Some(Message::Welcome { .. })));
        drop(node);
        served.await.unwrap().unwrap();
    }
    let kept = world.stores.nodes().machines().await.unwrap();
    assert_eq!(kept.len(), 1);
    let machine: Machine = serde_json::from_str(&kept[0].machine).unwrap();
    assert_eq!(machine.cores, 8);
    assert!(machine.cpu.starts_with("AMDx") && machine.cpu.len() <= 100);
}

mod edges {
    use std::sync::Mutex;

    use hostrix_agent_protocol::{Command, Outcome};
    use hostrix_contracts::edge::{CacheCounts, EdgePolicy, EdgeReport, EdgeTraffic, Purge};
    use hostrix_contracts::model::{AppTraffic, Route};
    use hostrix_contracts::ports::Proxy;
    use hostrix_core::id::AppId;
    use hostrix_testkit::MemoryProxy;

    use super::*;
    use crate::agent::AbortOnDrop;
    use crate::edges::Edges;

    /// What an edge heard, and what it says of itself.
    #[derive(Default)]
    struct Said {
        config: Option<String>,
        apps: Vec<EdgeTraffic>,
        heard: Vec<String>,
    }

    type Told = Arc<Mutex<Said>>;

    /// A node that answers as an edge does, or as one that is not an edge;
    /// it leaves when what this gives is dropped.
    fn joins(world: &World, name: &str, version: u16, told: Option<Told>) -> Leaves {
        let (mut node, served) = connect(world, name);
        let name = name.to_owned();
        let talking = tokio::spawn(async move {
            node.say(&hello(&name, vec![version])).await;
            while let Some(message) = node.hear().await {
                let Message::Command { id, command } = message else {
                    node.say(&heartbeat(1024)).await;
                    continue;
                };
                let outcome = match (&told, command) {
                    (Some(told), Command::EdgeReport) => {
                        let told = told.lock().unwrap();
                        Outcome::Edge {
                            report: Box::new(EdgeReport {
                                config: told.config.clone(),
                                problems: Vec::new(),
                                apps: told.apps.clone(),
                            }),
                        }
                    }
                    (Some(told), Command::EdgeConfig { digest, .. }) => {
                        let mut told = told.lock().unwrap();
                        told.config = Some(digest);
                        told.heard.push("config".into());
                        Outcome::Ok
                    }
                    (Some(told), Command::EdgePurge { all, purges }) => {
                        let paths = purges.into_iter().flat_map(|(_, purge)| purge.paths);
                        let what = match all {
                            true => "purge all".to_owned(),
                            false => format!("purge {}", paths.collect::<Vec<_>>().join(" ")),
                        };
                        told.lock().unwrap().heard.push(what);
                        Outcome::Ok
                    }
                    (Some(_), command) => panic!("{command:?}"),
                    (None, command) => {
                        assert!(version >= 5, "too old for {command:?}");
                        Outcome::Failed {
                            error: "this node is not an edge".into(),
                        }
                    }
                };
                node.say(&Message::Done { id, outcome }).await;
            }
        });
        // Both ends of the pipe go with it.
        Leaves {
            _talking: AbortOnDrop(talking),
            _served: AbortOnDrop(tokio::spawn(async move {
                let _ = served.await;
            })),
        }
    }

    /// What makes a node leave when it is dropped.
    struct Leaves {
        _talking: AbortOnDrop,
        _served: AbortOnDrop,
    }

    fn route(app: AppId, domain: &str, edge: EdgePolicy) -> Route {
        Route {
            domain: domain.into(),
            app,
            upstreams: vec!["127.0.0.1:4000".into()],
            force_https: false,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge,
            access: Default::default(),
            unlisted: false,
            closed: None,
            forward: None,
        }
    }

    fn path(path: &str) -> Purge {
        Purge {
            paths: vec![path.into()],
            ..Purge::default()
        }
    }

    async fn hears(told: &Told, last: &str) -> Vec<String> {
        for _ in 0..500 {
            {
                let mut told = told.lock().unwrap();
                if told.heard.last().is_some_and(|h| h == last) {
                    return std::mem::take(&mut told.heard);
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never {last}: {:?}", told.lock().unwrap().heard);
    }

    #[tokio::test]
    async fn an_edge_takes_what_it_missed() {
        let world = world().await;
        for name in ["edge-1", "old-1", "plain-1"] {
            world.registry.register(name, None).await.unwrap();
        }
        let edges = Edges::new(
            world.registry.clone(),
            Arc::new(MemoryProxy::default()),
            Arc::new(|_: &str| None),
        );
        let near = EdgePolicy {
            nodes: true,
            ..EdgePolicy::default()
        };
        let app = AppId::new();
        edges
            .set_route(route(app, "shop.test", near.clone()))
            .await
            .unwrap();
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        tokio::spawn(edges.clone().follow(stopped));

        let told = Told::default();
        let edge = joins(&world, "edge-1", 5, Some(Arc::clone(&told)));
        let _old = joins(&world, "old-1", 4, None);
        let _plain = joins(&world, "plain-1", 5, None);
        while edges.all().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Right after a start, it keeps what it has.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(told.lock().unwrap().heard.is_empty());
        edges.ready();
        // What it kept from before this server started is not known.
        assert_eq!(hears(&told, "purge all").await, ["config", "purge all"]);

        // The routes of now before the purge: what is asked again is new.
        edges
            .set_route(route(app, "www.shop.test", near.clone()))
            .await
            .unwrap();
        edges.purge(app, &path("/a")).await.unwrap();
        assert_eq!(hears(&told, "purge /a").await, ["config", "purge /a"]);
        assert!(edges.behind().is_empty());

        // Away: it takes those it missed, in order.
        drop(edge);
        while world.registry.connected("edge-1") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for one in ["/b", "/c"] {
            edges.purge(app, &path(one)).await.unwrap();
        }
        assert_eq!(edges.behind(), ["edge-1"]);
        let edge = joins(&world, "edge-1", 5, Some(Arc::clone(&told)));
        assert_eq!(hears(&told, "purge /b /c").await, ["purge /b /c"]);

        // Away for too many: it empties its cache.
        drop(edge);
        while world.registry.connected("edge-1") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for one in 0..600 {
            edges.purge(app, &path(&format!("/{one}"))).await.unwrap();
        }
        let _edge = joins(&world, "edge-1", 5, Some(Arc::clone(&told)));
        assert_eq!(hears(&told, "purge all").await, ["purge all"]);

        // Only one of the three is an edge.
        let all = edges.all().await.unwrap();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(
            (all[0].node.as_str(), all[0].region.as_str()),
            ("edge-1", "local")
        );
        assert!(all[0].connected && all[0].synchronized, "{all:?}");

        // Who enters is asked at the server: the edge keeps nothing of it.
        let kept = EdgePolicy {
            cache: true,
            ..near.clone()
        };
        let mut asks = route(app, "team.shop.test", kept.clone());
        asks.access.people = Some(hostrix_contracts::access::People::Members);
        edges.set_route(asks).await.unwrap();
        let open = route(app, "open.shop.test", kept);
        edges.set_route(open).await.unwrap();
        let place = edges.place("edge-1").await.unwrap().unwrap();
        let config = edges.config(&place).await.unwrap();
        let of = |domain: &str| config.routes.iter().find(|r| r.domain == domain);
        assert!(!of("team.shop.test").unwrap().policy.cache);
        assert!(of("team.shop.test").unwrap().here.is_empty());
        assert!(of("open.shop.test").unwrap().policy.cache);
    }

    #[tokio::test]
    async fn each_region_is_measured() {
        let world = world().await;
        world.registry.register("edge-1", None).await.unwrap();
        let (app, other) = (AppId::new(), AppId::new());
        let edges = Edges::new(
            world.registry.clone(),
            Arc::new(MemoryProxy::default()),
            Arc::new(|_: &str| None),
        );
        let answered = |requests: u64, hits: u64| {
            let mut traffic = AppTraffic {
                requests,
                ..AppTraffic::default()
            };
            traffic.by_class[1] = requests;
            traffic.buckets[0] = requests;
            EdgeTraffic {
                app,
                traffic,
                cache: CacheCounts {
                    hits,
                    ..CacheCounts::default()
                },
            }
        };
        let told = Told::default();
        // Before this server started: not of the last hour, as far as known.
        told.lock().unwrap().apps = vec![answered(1000, 900)];
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        tokio::spawn(edges.clone().follow(stopped));
        let _edge = joins(&world, "edge-1", 5, Some(Arc::clone(&told)));
        let until = async |requests: u64| {
            for _ in 0..1000 {
                let regions = edges.regions(app).await.unwrap();
                if let Some(region) = regions.first()
                    && region.hour.requests == requests
                {
                    return region.clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("never {requests}: {:?}", edges.regions(app).await);
        };
        until(0).await;
        told.lock().unwrap().apps = vec![answered(1010, 905)];
        let region = until(10).await;
        assert_eq!(region.region, "local");
        assert_eq!(region.edges, ["edge-1"]);
        assert_eq!(region.hour.cache.hits, 5);
        assert!(region.hour.p50_ms.is_some());
        // It started again: it counts from nothing.
        told.lock().unwrap().apps = vec![answered(3, 1)];
        assert_eq!(until(13).await.hour.cache.hits, 6);
        assert!(edges.regions(other).await.unwrap().is_empty());
        // An hour later, that is not of the last hour any more.
        world.clock.advance(Duration::from_secs(3700));
        assert_eq!(edges.regions(app).await.unwrap()[0].hour.requests, 0);
    }
}

#[test]
fn a_machine_that_proved_who_it_is_may_come_more_often() {
    let proving = Proving::default();
    let (known, unknown) = ([192, 0, 2, 1].into(), [192, 0, 2, 2].into());
    let take = |address, most: usize| {
        let taken: Vec<_> = (0..most + 1)
            .map_while(|_| proving.one_more(address))
            .collect();
        assert_eq!(taken.len(), most);
        taken
    };
    let mut first = take(known, PROVING.1);
    first.pop().unwrap().proved();
    drop(first);
    let _held = take(known, PROVING.2);
    let _others = take(unknown, PROVING.1);
}
