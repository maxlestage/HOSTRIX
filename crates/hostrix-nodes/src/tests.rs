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

#[derive(Default)]
struct Seen(std::sync::Mutex<Vec<(String, String)>>);

impl EventSink for Seen {
    fn publish(&self, event: Event) {
        if let EventKind::NodeChanged { node, state } = event.kind {
            self.0.lock().unwrap().push((node, state));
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
    assert_eq!(node.hear().await, Some(Message::Welcome { version: 1 }));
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
    assert_eq!(node.hear().await, Some(Message::Welcome { version: 1 }));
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
}

#[tokio::test]
async fn a_node_joins_over_mutual_tls_with_its_enrollment() {
    use hostrix_agent_protocol::tls;

    let world = world().await;
    let enrollment = world.registry.register("paris-1", None).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let registry = world.registry.clone();
    let accepting = tokio::spawn(async move { registry.accept(listener).await });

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
        Message::Welcome { version: 1 }
    );
    assert_eq!(
        world.stores.nodes().get("paris-1").await.unwrap().state,
        "online"
    );
    accepting.abort();
}
