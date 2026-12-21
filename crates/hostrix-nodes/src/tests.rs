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
    struct Fake {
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
            software: "test".into(),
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
            &sealed(&mut sender, now(), Message::Welcome { version: 1 }),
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
        assert_eq!(node.hear().await, Some(Message::Welcome { version: 1 }));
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
