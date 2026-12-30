//! A region and the global Control Plane: two servers with a database each,
//! over mutual TLS on this machine.

use hostrix_agent_protocol::region::{
    self, Ending, Order, RegionEvent, RegionMessage, VERSIONS, Work,
};
use hostrix_agent_protocol::{HELLO, tls};
use hostrix_contracts::cloud::{
    Change, Filter, NewResource, Operation, ResourceKind, ResourceState, ResourceStore as _,
};
use hostrix_contracts::events::Severity;
use hostrix_contracts::model::{Artifact, ExecutionMode};
use hostrix_contracts::prelude::ErrorKind;
use hostrix_core::id::AppId;
use hostrix_database::models::ClusterOrder;
use hostrix_database::stores::NewApp;
use tokio::sync::watch;

use super::*;
use crate::agent::FixedCapacity;
use crate::clusters::{Asked, ClusterEnrollment, MAX_VALID, VALID};
use crate::identity::Credentials;
use crate::uplink::{LinkState, ThisRegion, Uplink, UplinkOptions};

mod many;

const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";

/// The global Control Plane, listening, with the region `france`.
struct Global {
    world: World,
    address: String,
    accepting: tokio::task::JoinHandle<()>,
}

impl Drop for Global {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

async fn global(change: impl FnOnce(&mut Registry)) -> Global {
    let mut world = world().await;
    change(&mut world.registry);
    let resources = world.stores.resources();
    resources.ensure_local().await.unwrap();
    let france = NewResource::new(ResourceKind::Region, "france");
    let made = Operation::create("france", france);
    resources.apply(&made).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let registry = world.registry.clone();
    let accepting = tokio::spawn(async move { registry.accept(listener).await });
    Global {
        world,
        address,
        accepting,
    }
}

impl Global {
    async fn state(&self, name: &str) -> String {
        let cluster = self.world.stores.clusters().get(name).await;
        cluster.unwrap().state
    }

    async fn place(&self, kind: ResourceKind, name: &str) -> ResourceState {
        let all = self.world.stores.resources();
        let all = all.list(&Filter::kind(kind)).await.unwrap();
        all.iter().find(|r| r.name == name).unwrap().state
    }

    fn alerts(&self) -> Vec<String> {
        let seen = self.world.seen.1.lock().unwrap();
        let alerts = seen.iter().filter_map(|e| match &e.kind {
            EventKind::Alert { message, .. } => Some(message.clone()),
            _ => None,
        });
        alerts.collect()
    }

    async fn ask(&self, work: Work, key: &str) -> HostrixResult<(ClusterOrder, bool)> {
        self.world.registry.order("paris", asked(work, key)).await
    }

    async fn order(&self, id: &str) -> ClusterOrder {
        let clusters = self.world.stores.clusters();
        let orders = clusters.orders("paris", 100).await.unwrap();
        orders.into_iter().find(|o| o.id == id).unwrap()
    }
}

fn asked(work: Work, key: &str) -> Asked {
    Asked {
        work,
        expect: None,
        valid: VALID,
        key: Some(key.into()),
        by: None,
    }
}

fn deploy(commit: Option<&str>) -> Work {
    Work::Deploy {
        app: "shop".into(),
        environment: "production".into(),
        commit: commit.map(str::to_owned),
    }
}

/// A region: a server of its own, that runs `shop`.
struct Region {
    world: World,
    shop: AppId,
    /// Whether it gives its audit log.
    audit: std::sync::atomic::AtomicBool,
}

async fn region() -> Region {
    let world = world().await;
    let shop = NewApp::new("shop").repository("acme/shop");
    let shop = world.stores.apps().create(shop).await.unwrap().id;
    let audit = Default::default();
    let region = Region { world, shop, audit };
    region.deployed(FIRST).await;
    region
}

impl Region {
    /// `commit` serves now.
    async fn deployed(&self, commit: &str) {
        let stores = &self.world.stores;
        let production = stores.environments().production(self.shop).await.unwrap();
        let build = stores.builds().create(self.shop, commit).await.unwrap().id;
        stores.builds().start(build).await.unwrap();
        let artifact = Artifact {
            build,
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        };
        let finished = stores.builds().finish(build, Ok(&artifact)).await;
        finished.unwrap();
        let (releases, config) = (stores.releases(), serde_json::json!({}));
        let release = releases.create(production.id, build, &config).await;
        let release = release.unwrap().id;
        let current = stores.environments();
        let current = current.set_current_release(production.id, release).await;
        current.unwrap();
    }

    fn folder(&self) -> std::path::PathBuf {
        self.world._dir.path().join("region")
    }

    fn uplink(&self, global: &Global, enrollment: &ClusterEnrollment, orders: bool) -> Uplink {
        let work = ThisRegion {
            stores: self.world.stores.clone(),
            events: self.world.seen.clone(),
            capacity: Arc::new(FixedCapacity(Capacity {
                memory_mib: 4096,
                ..Capacity::default()
            })),
            audit: self.audit.load(std::sync::atomic::Ordering::SeqCst),
        };
        let options = UplinkOptions {
            control: global.address.clone(),
            orders,
            heartbeat: Duration::from_millis(50),
            software: "0.2.0".into(),
        };
        let clock = Arc::new(self.world.clock.clone());
        Uplink::open(
            &self.folder(),
            enrollment.clone(),
            options,
            Arc::new(work),
            clock,
        )
        .unwrap()
    }

    fn requests(&self) -> Vec<EventKind> {
        let seen = self.world.seen.1.lock().unwrap();
        seen.iter().map(|e| e.kind.clone()).collect()
    }

    fn alert(&self, message: &str) -> Event {
        let alert = EventKind::Alert {
            severity: Severity::Warning,
            message: message.into(),
        };
        Event::new(&self.world.clock, None, alert)
    }
}

/// An uplink that follows, until it is cut.
struct Linked {
    uplink: Arc<Uplink>,
    stop: watch::Sender<bool>,
    going: tokio::task::JoinHandle<()>,
}

fn link(uplink: Uplink) -> Linked {
    let uplink = Arc::new(uplink);
    let (stop, stopped) = watch::channel(false);
    let following = Arc::clone(&uplink);
    let going = tokio::spawn(async move { following.follow(stopped).await });
    Linked {
        uplink,
        stop,
        going,
    }
}

impl Linked {
    async fn cut(self) {
        self.stop.send(true).unwrap();
        self.going.await.unwrap();
    }
}

async fn until(what: &str, mut fine: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if fine().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never: {what}");
}

#[tokio::test]
async fn a_region_joins_says_what_it_runs_and_does_what_it_is_asked() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    for (name, place, why) in [
        ("paris", "local", ErrorKind::InvalidInput),
        ("paris", "spain", ErrorKind::NotFound),
        ("Paris!", "france", ErrorKind::InvalidInput),
    ] {
        let refused = registry.register_cluster(name, place, None).await;
        assert_eq!(refused.unwrap_err().kind(), why, "{name} in {place}");
    }
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    assert!(!format!("{given:?}").contains("PRIVATE"), "never printed");
    let twice = registry.register_cluster("paris", "france", None).await;
    assert_eq!(twice.unwrap_err().kind(), ErrorKind::Conflict);
    assert_eq!(
        global.place(ResourceKind::Cluster, "paris").await,
        ResourceState::Pending
    );

    let linked = link(region.uplink(&global, &given, true));
    let clusters = global.world.stores.clusters();
    until("a report", async || {
        let paris = clusters.get("paris").await.unwrap();
        paris.reported_at.is_some() && paris.capacity.contains("4096")
    })
    .await;
    let paris = clusters.get("paris").await.unwrap();
    assert_eq!(paris.state, "online");
    assert_eq!(paris.software.as_deref(), Some("0.2.0"));
    assert!(paris.orders);
    assert!(paris.report.contains(FIRST), "{}", paris.report);
    assert_eq!(linked.uplink.status().state, LinkState::Connected);
    assert_eq!(
        global.place(ResourceKind::Cluster, "paris").await,
        ResourceState::Active
    );

    // Asked, done there once, answered.
    let (order, again) = global.ask(deploy(Some(SECOND)), "k").await.unwrap();
    assert!(!again);
    assert_eq!(order.expect.as_deref(), Some(FIRST), "what serves now");
    until("the order is done", async || {
        global.order(&order.id).await.state == "done"
    })
    .await;
    let (same, again) = global.ask(deploy(Some(SECOND)), "k").await.unwrap();
    assert!(again);
    assert_eq!(same.id, order.id);
    assert_eq!(
        region.requests(),
        [EventKind::DeployRequested {
            environment: "production".into(),
            commit: Some(SECOND.into()),
            rebuild: false,
            hook: false
        }]
    );
    let entries = region.world.stores.audit();
    let entries = entries.list(&Default::default()).await.unwrap();
    assert!(entries.iter().any(|e| e.action == "region.order"));

    // What cannot be done there says why.
    let unknown = global.ask(Work::Restart { app: "bank".into() }, "b").await;
    assert_eq!(unknown.unwrap_err().kind(), ErrorKind::NotFound);
    let short = deploy(Some("abc"));
    assert!(global.ask(short, "c").await.is_err());
    let mut late = asked(Work::Restart { app: "shop".into() }, "d");
    late.valid = MAX_VALID + Duration::from_secs(1);
    assert!(registry.order("paris", late).await.is_err());
    let many = Work::Scale {
        app: "shop".into(),
        environment: "production".into(),
        instances: 9999,
    };
    let (many, _) = global.ask(many, "many").await.unwrap();
    until("the order failed", async || {
        global.order(&many.id).await.state == "failed"
    })
    .await;
    let said = global.order(&many.id).await.said.unwrap();
    assert!(said.contains("keeps from"), "{said}");
    assert!(
        global.alerts().iter().any(|a| a.contains("was not done")),
        "{:?}",
        global.alerts()
    );
    linked.cut().await;
}

#[tokio::test]
async fn a_region_cut_off_goes_on_then_says_all_and_keeps_what_it_decided() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    let clusters = global.world.stores.clusters();
    let linked = link(region.uplink(&global, &given, true));
    until("a report", async || {
        clusters.get("paris").await.unwrap().reported_at.is_some()
    })
    .await;
    linked.uplink.queue(&region.alert("the disk is full"));
    until("its alert is told here", async || {
        global.alerts() == ["paris: the disk is full"]
    })
    .await;
    {
        let seen = global.world.seen.1.lock().unwrap();
        assert!(registry.told_for_a_region(seen[0].id), "not said back");
    }
    until("acknowledged", async || linked.uplink.status().waiting == 0).await;
    linked.cut().await;
    until("the cut is seen", async || {
        !registry.cluster_connected("paris")
    })
    .await;

    // Lost there; nothing changes in the region but this.
    for clock in [&global.world.clock, &region.world.clock] {
        clock.advance(Duration::from_secs(40));
    }
    registry.sweep().await.unwrap();
    assert_eq!(global.state("paris").await, "lost");
    for (kind, name) in [
        (ResourceKind::Cluster, "paris"),
        (ResourceKind::Region, "france"),
    ] {
        let state = global.place(kind, name).await;
        assert_eq!(state, ResourceState::Unreachable, "{name}");
    }

    // Meanwhile, each side decides: orders wait here, things happen there,
    // kept across a restart.
    let (stale, _) = global.ask(deploy(None), "stale").await.unwrap();
    let restart = Work::Restart { app: "shop".into() };
    let (restart, _) = global.ask(restart, "restart").await.unwrap();
    let cancelled = Work::Restart { app: "shop".into() };
    let (cancelled, _) = global.ask(cancelled, "cancelled").await.unwrap();
    let cancel = registry.cancel_order("paris", &cancelled.id).await;
    assert_eq!(cancel.unwrap().state, "cancelled");
    region.deployed(SECOND).await;
    {
        let alone = region.uplink(&global, &given, true);
        for n in 0..700 {
            alone.queue(&region.alert(&format!("alone {n}")));
        }
        // Not said: the lines of a build stay in the region.
        let line = EventKind::BuildLog {
            build: hostrix_core::id::BuildId::new(),
            line: "secret".into(),
        };
        alone.queue(&Event::new(&region.world.clock, None, line));
        assert_eq!(alone.status().waiting, 700);
        assert_eq!(alone.status().state, LinkState::Alone);
    }

    let linked = link(region.uplink(&global, &given, true));
    assert_eq!(linked.uplink.status().waiting, 700, "kept on the disk");
    until("all is said", async || linked.uplink.status().waiting == 0).await;
    let told = global.alerts();
    let alone: Vec<&String> = told.iter().filter(|a| a.contains("alone")).collect();
    assert_eq!(alone.len(), 700, "once each");
    assert_eq!(alone[699], "paris: alone 699", "in order");
    until("both orders ended", async || {
        clusters.waiting("paris").await.unwrap().is_empty()
    })
    .await;
    // The region deployed something else since: it is kept.
    let stale = global.order(&stale.id).await;
    assert_eq!(stale.state, "conflict", "{stale:?}");
    assert!(stale.said.unwrap().contains(SECOND));
    assert_eq!(global.order(&restart.id).await.state, "done");
    assert_eq!(
        region.requests(),
        [EventKind::RestartRequested {
            environment: "production".into()
        }]
    );
    let given_already = registry.cancel_order("paris", &restart.id).await;
    assert_eq!(given_already.unwrap_err().kind(), ErrorKind::Conflict);

    let report = async || clusters.get("paris").await.unwrap().report;
    assert!(report().await.contains(SECOND), "what it runs now");
    registry.sweep().await.unwrap();
    for (kind, name) in [
        (ResourceKind::Cluster, "paris"),
        (ResourceKind::Region, "france"),
    ] {
        let state = global.place(kind, name).await;
        assert_eq!(state, ResourceState::Active, "{name}");
    }
    linked.cut().await;
}

#[tokio::test]
async fn an_order_waits_until_its_end_and_no_longer() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    // Never heard from: the order waits.
    let (order, _) = global.ask(deploy(None), "k").await.unwrap();
    for clock in [&global.world.clock, &region.world.clock] {
        clock.advance(VALID + Duration::from_secs(1));
    }
    registry.sweep().await.unwrap();
    assert_eq!(global.order(&order.id).await.state, "expired");
    let linked = link(region.uplink(&global, &given, true));
    until("connected", async || {
        global.state("paris").await == "online"
    })
    .await;
    linked.cut().await;
    assert!(region.requests().is_empty());
}

#[tokio::test]
async fn a_region_that_takes_no_orders_is_only_seen() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    let (before, _) = global.ask(deploy(None), "before").await.unwrap();
    let linked = link(region.uplink(&global, &given, false));
    let clusters = global.world.stores.clusters();
    until("a report", async || {
        clusters.get("paris").await.unwrap().reported_at.is_some()
    })
    .await;
    let refused = global.ask(deploy(None), "after").await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::Conflict);
    assert!(global.order(&before.id).await.sent_at.is_none());
    assert!(region.requests().is_empty());
    linked.cut().await;
}

#[tokio::test]
async fn a_cluster_removed_is_cut_refused_and_its_region_is_free() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    let linked = link(region.uplink(&global, &given, true));
    until("connected", async || registry.cluster_connected("paris")).await;
    registry.remove_cluster("paris", None).await.unwrap();
    until("refused", async || {
        linked.uplink.status().state == LinkState::Refused
    })
    .await;
    assert!(!registry.cluster_connected("paris"));
    linked.cut().await;

    // Its certificate no longer opens the door, even registered again.
    let again = registry.register_cluster("paris", "france", None).await;
    let again = again.unwrap();
    let old = region.uplink(&global, &given, true).connect().await;
    assert!(
        matches!(old, Err(_) | Ok(crate::agent::Ended::Refused(_))),
        "{old:?}"
    );
    assert_eq!(global.state("paris").await, "registered");
    let linked = link(region.uplink(&global, &again, true));
    until("connected", async || registry.cluster_connected("paris")).await;
    linked.cut().await;
    registry.remove_cluster("paris", None).await.unwrap();

    // Nothing is left in the region.
    let resources = global.world.stores.resources();
    let regions = resources.list(&Filter::kind(ResourceKind::Region)).await;
    let france = regions.unwrap();
    let france = france.iter().find(|r| r.name == "france").unwrap().id;
    let gone = Change::Remove {
        id: france,
        expect: None,
    };
    resources
        .apply(&Operation::new("gone", gone))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_certificate_is_renewed_over_the_link() {
    let far = chrono::Duration::days(tls::VALID_DAYS + 30);
    let global = global(|registry| registry.renew_before = far).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    let file = region.folder().join("identity.json");
    let linked = link(region.uplink(&global, &given, true));
    until("renewed", async || file.exists()).await;
    linked.cut().await;
    let first = std::fs::read_to_string(&file).unwrap();
    assert!(!first.contains(&given.key_pem.replace('\n', "\\n")));
    // The next connection is made with it, and is given another.
    let linked = link(region.uplink(&global, &given, true));
    until("renewed again", async || {
        std::fs::read_to_string(&file).unwrap() != first
    })
    .await;
    linked.cut().await;
}

#[tokio::test]
async fn neither_a_node_nor_a_cluster_passes_for_the_other() {
    let global = global(|_| {}).await;
    let registry = &global.world.registry;
    let node = registry.register("paris", None).await.unwrap();
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    assert_ne!(node.protocol_key, given.protocol_key);

    // The certificate of the node, with the words of a cluster.
    let region = region().await;
    let forged = ClusterEnrollment {
        cert_pem: node.cert_pem,
        key_pem: node.key_pem,
        ..given.clone()
    };
    let refused = region.uplink(&global, &forged, true).connect().await;
    assert!(
        !matches!(refused, Ok(crate::agent::Ended::Updated)),
        "{refused:?}"
    );
    assert_eq!(global.state("paris").await, "registered");
    // That of the cluster, with another key for its messages.
    let forged = ClusterEnrollment {
        protocol_key: node.protocol_key,
        ..given
    };
    let _ = region.uplink(&global, &forged, true).connect().await;
    assert_eq!(global.state("paris").await, "registered");
}

#[tokio::test]
async fn an_order_given_to_a_connection_that_was_cut_is_given_again() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    let restart = Work::Restart { app: "shop".into() };
    let (order, _) = global.ask(restart, "k").await.unwrap();
    // Given just now, and never heard.
    let now = global.world.clock.now();
    let clusters = global.world.stores.clusters();
    let sent = clusters.change_order("paris", &order.id, move |order| {
        order.sent_at = Some(now);
        true
    });
    sent.await.unwrap();
    let linked = link(region.uplink(&global, &given, true));
    until("done", async || {
        global.order(&order.id).await.state == "done"
    })
    .await;
    linked.cut().await;
}

#[tokio::test]
async fn a_region_finds_the_one_that_leads_among_several() {
    let mut global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    // Nobody listens at the first ones.
    global.address = format!("127.0.0.1:1, 127.0.0.1:2, {}", global.address);
    let linked = link(region.uplink(&global, &given.unwrap(), true));
    until("connected", async || {
        linked.uplink.status().state == LinkState::Connected
    })
    .await;
    assert!(global.address.ends_with(&linked.uplink.status().control));
    linked.cut().await;
}

/// One side of a link, by hand.
struct Hand {
    stream: DuplexStream,
    sender: Sender,
    receiver: Receiver,
    clock: ManualClock,
}

impl Hand {
    async fn say(&mut self, message: &RegionMessage) {
        let at = self.clock.now().timestamp_millis();
        let envelope = region::seal(&mut self.sender, message, at).unwrap();
        frame::write(&mut self.stream, &envelope).await.unwrap();
    }

    async fn hear(&mut self) -> RegionMessage {
        let envelope = frame::read(&mut self.stream).await.unwrap().unwrap();
        let at = self.clock.now().timestamp_millis();
        region::open(&mut self.receiver, &envelope, at).unwrap()
    }

    /// Gives `order` to `uplink` on a connection of its own: its answer.
    async fn give(
        uplink: &Arc<Uplink>,
        clock: &ManualClock,
        key: [u8; 32],
        order: &Order,
    ) -> Answered {
        let (here, there) = tokio::io::duplex(64 * 1024);
        let running = Arc::clone(uplink);
        let running = tokio::spawn(async move { running.run(there).await });
        let mut hand = Hand {
            stream: here,
            sender: Sender::new(key, CONTROL, HELLO).unwrap(),
            receiver: Receiver::new(key, "paris"),
            clock: clock.clone(),
        };
        assert!(matches!(hand.hear().await, RegionMessage::Hello { .. }));
        let version = VERSIONS[0];
        hand.say(&RegionMessage::Welcome {
            audit: None,
            version,
            upto: 0,
            fence: 0,
        })
        .await;
        let order = order.clone();
        hand.say(&RegionMessage::Order { order }).await;
        loop {
            if let RegionMessage::Answered { answer, .. } = hand.hear().await {
                running.abort();
                return (answer.ending, answer.said);
            }
        }
    }
}

type Answered = (Ending, String);

#[tokio::test]
async fn an_order_is_done_once_even_when_the_region_stops_in_the_middle() {
    let global = global(|_| {}).await;
    let region = region().await;
    let given = global
        .world
        .registry
        .register_cluster("paris", "france", None);
    let given = given.await.unwrap();
    let key = given.protocol_key().unwrap();
    let clock = &region.world.clock;
    let order = |id: &str| Order {
        id: id.into(),
        work: Work::Restart { app: "shop".into() },
        expect: None,
        until: clock.now() + chrono::Duration::hours(1),
    };
    let uplink = Arc::new(region.uplink(&global, &given, true));
    let first = Hand::give(&uplink, clock, key, &order("one")).await;
    assert_eq!(first.0, Ending::Done);
    // Given again, by a server that did not hear the answer, to one that
    // restarted.
    let uplink = Arc::new(region.uplink(&global, &given, true));
    let again = Hand::give(&uplink, clock, key, &order("one")).await;
    assert_eq!(again, first);
    assert_eq!(region.requests().len(), 1, "once");

    // Begun, then the server stopped: not begun again.
    let until = serde_json::to_value(order("two").until).unwrap();
    let begun = serde_json::json!({ "two": { "answer": null, "until": until } });
    std::fs::write(region.folder().join("orders.json"), begun.to_string()).unwrap();
    let uplink = Arc::new(region.uplink(&global, &given, true));
    let cut = Hand::give(&uplink, clock, key, &order("two")).await;
    assert_eq!(cut.0, Ending::Failed);
    assert!(cut.1.contains("stopped"), "{}", cut.1);
    let mut late = order("three");
    late.until = clock.now() - chrono::Duration::seconds(1);
    let late = Hand::give(&uplink, clock, key, &late).await;
    assert_eq!(late.0, Ending::Expired);
    assert_eq!(region.requests().len(), 1, "still once");
}

#[tokio::test]
async fn an_event_of_a_newer_region_is_kept_and_holds_nothing_back() {
    let global = global(|_| {}).await;
    let given = global
        .world
        .registry
        .register_cluster("paris", "france", None);
    let key = given.await.unwrap().protocol_key().unwrap();
    let (here, there) = tokio::io::duplex(64 * 1024);
    let registry = global.world.registry.clone();
    let serving = tokio::spawn(async move { registry.serve_cluster("paris", there).await });
    let mut hand = Hand {
        stream: here,
        sender: Sender::new(key, "paris", HELLO).unwrap(),
        receiver: Receiver::new(key, CONTROL),
        clock: global.world.clock.clone(),
    };
    let hello = RegionMessage::Hello {
        versions: vec![1, 9],
        software: "9.0.0\u{1b}[31m".into(),
        orders: true,
    };
    hand.say(&hello).await;
    let welcome = RegionMessage::Welcome {
        audit: None,
        version: 1,
        upto: 0,
        fence: 0,
    };
    assert_eq!(hand.hear().await, welcome);
    let event = |seq, event| RegionEvent { seq, event };
    let alert = Event::new(
        &global.world.clock,
        None,
        EventKind::Alert {
            severity: Severity::Critical,
            message: "fire".into(),
        },
    );
    let events = vec![
        event(1, serde_json::json!({ "type": "teleported", "to": "mars" })),
        event(2, serde_json::to_value(alert).unwrap()),
    ];
    for _ in 0..2 {
        let events = events.clone();
        hand.say(&RegionMessage::Events { events }).await;
        assert_eq!(hand.hear().await, RegionMessage::Ack { upto: 2 });
    }
    assert_eq!(global.alerts(), ["paris: fire"], "once");
    let kept = global.world.stores.clusters().events("paris", 10).await;
    assert_eq!(kept.unwrap()[1].kind, "teleported");
    let paris = global.world.stores.clusters().get("paris").await.unwrap();
    assert_eq!(paris.software.as_deref(), Some("9.0.0[31m"));

    // A second connection takes the place of the first.
    let (here, there) = tokio::io::duplex(64 * 1024);
    let registry = global.world.registry.clone();
    let newer = tokio::spawn(async move { registry.serve_cluster("paris", there).await });
    let mut second = Hand {
        stream: here,
        sender: Sender::new(key, "paris", HELLO).unwrap(),
        receiver: Receiver::new(key, CONTROL),
        clock: global.world.clock.clone(),
    };
    second.say(&hello).await;
    assert!(matches!(
        hand.hear().await,
        RegionMessage::Refused { reason } if reason.contains("took the place")
    ));
    serving.await.unwrap().unwrap();
    assert!(global.world.registry.cluster_connected("paris"));
    drop(second);
    let _ = newer.await.unwrap();
    assert!(!global.world.registry.cluster_connected("paris"));
}

/// A node over mutual TLS, connected again each time it is cut.
struct Joined {
    going: tokio::task::JoinHandle<()>,
    kept: std::path::PathBuf,
}

impl Joined {
    fn new(global: &Global, enrollment: &crate::Enrollment) -> Self {
        let dir = global.world._dir.path().join(&enrollment.node);
        let journal = Arc::new(crate::journal::Journal::open(&dir).unwrap());
        let agent = crate::agent::NodeAgent {
            name: enrollment.node.clone(),
            key: enrollment.protocol_key().unwrap(),
            node: Arc::new(super::agent::Fake::default()),
            capacity: Arc::new(FixedCapacity(Capacity::default())),
            clock: Arc::new(global.world.clock.clone()),
            heartbeat: Duration::from_millis(50),
            quiet: crate::agent::QUIET,
            software: "test".into(),
            journal,
            updates: None,
            credentials: Arc::new(
                Credentials::open(&dir, enrollment.identity(), &enrollment.ca_pem).unwrap(),
            ),
            outpost: None,
            databases: None,
            edge: None,
        };
        let address = global.address.clone();
        let going = tokio::spawn(async move {
            loop {
                let socket = tokio::net::TcpStream::connect(&address).await.unwrap();
                let connector =
                    tokio_rustls::TlsConnector::from(agent.credentials.client().unwrap());
                let stream = connector.connect(tls::control_server_name(), socket).await;
                if let Ok(stream) = stream {
                    let _ = agent.run(stream).await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        Joined {
            going,
            kept: dir.join("identity.json"),
        }
    }

    /// The certificate it was given last.
    fn given(&self) -> Option<String> {
        std::fs::read_to_string(&self.kept).ok()
    }

    async fn cut(self) {
        self.going.abort();
        let _ = self.going.await;
    }
}

#[tokio::test]
async fn a_node_has_its_next_certificate_before_its_own_ends() {
    let far = chrono::Duration::days(tls::VALID_DAYS + 30);
    let global = global(|registry| registry.renew_before = far).await;
    let given = global.world.registry.register("lyon", None).await.unwrap();
    let node = Joined::new(&global, &given);
    until("renewed", async || node.given().is_some()).await;
    let first = node.given();
    node.cut().await;
    // Connected with it, it is given another.
    let node = Joined::new(&global, &given);
    until("renewed again", async || node.given() != first).await;
    node.cut().await;
}

#[tokio::test]
async fn the_authority_is_replaced_and_nobody_is_left_out() {
    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let lyon = registry.register("lyon", None).await.unwrap();
    let nice = registry.register("nice", None).await.unwrap();
    let paris = registry.register_cluster("paris", "france", None).await;
    let paris = paris.unwrap();
    let node = Joined::new(&global, &lyon);
    let linked = link(region.uplink(&global, &paris, true));
    until("connected", async || {
        registry.connected("lyon") && registry.cluster_connected("paris")
    })
    .await;

    let before = registry.authority().await.unwrap();
    let begun = registry.replace_authority().await.unwrap();
    assert_eq!(begun.active, before.active);
    let next = begun.next.unwrap();
    assert_eq!(begun.awaited.len(), 3, "{:?}", begun.awaited);
    let again = registry.replace_authority().await.unwrap_err();
    assert_eq!(again.kind(), ErrorKind::Conflict);
    // Those connected take it at once; the one that is away is awaited, and
    // everyone goes on meanwhile.
    until("two of three", async || {
        registry.authority().await.unwrap().awaited == ["nice"]
    })
    .await;
    registry.sweep().await.unwrap();
    assert!(registry.authority().await.unwrap().next.is_some());
    node.cut().await;
    let node = Joined::new(&global, &lyon);
    until("back meanwhile", async || registry.connected("lyon")).await;

    // It comes with its first certificate: the last one is there.
    let late = Joined::new(&global, &nice);
    until("replaced", async || {
        registry.authority().await.unwrap().active.id == next.id
    })
    .await;
    assert!(registry.authority().await.unwrap().next.is_none());
    // Told to trust the next one alone, whatever is said by the first.
    let first = nice.ca_pem.trim().replace('\n', "\\n");
    for node in [&node, &late] {
        until("the first is forgotten", async || {
            !node.given().unwrap().contains(&first)
        })
        .await;
    }
    // Everything starts again with what was kept.
    late.cut().await;
    node.cut().await;
    linked.cut().await;
    until("gone", async || {
        !registry.connected("nice") && !registry.cluster_connected("paris")
    })
    .await;
    let late = Joined::new(&global, &nice);
    let linked = link(region.uplink(&global, &paris, true));
    until("back", async || {
        registry.connected("nice") && registry.cluster_connected("paris")
    })
    .await;
    // What was signed by the first is worth nothing.
    let stolen = Credentials::fixed(lyon.identity(), &lyon.ca_pem);
    let socket = tokio::net::TcpStream::connect(&global.address)
        .await
        .unwrap();
    let connector = tokio_rustls::TlsConnector::from(stolen.client().unwrap());
    let refused = connector.connect(tls::control_server_name(), socket).await;
    assert!(refused.is_err());
    late.cut().await;
    linked.cut().await;
}

#[tokio::test]
async fn a_replacement_ends_without_who_never_comes() {
    let global = global(|_| {}).await;
    let registry = &global.world.registry;
    assert!(registry.leave_behind().await.is_err(), "nothing to end");
    // Nobody is awaited: done at once.
    let alone = registry.authority().await.unwrap().active.id;
    assert!(registry.replace_authority().await.unwrap().next.is_none());
    assert_ne!(registry.authority().await.unwrap().active.id, alone);

    let gone = registry.register("gone", None).await.unwrap();
    registry.register("old", None).await.unwrap();
    registry.replace_authority().await.unwrap();
    registry.revoke("old").await.unwrap();
    assert_eq!(registry.authority().await.unwrap().awaited, ["gone"]);
    assert_eq!(registry.leave_behind().await.unwrap(), ["gone"]);
    assert!(registry.authority().await.unwrap().next.is_none());
    let node = Joined::new(&global, &gone);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!registry.connected("gone"));
    node.cut().await;
}

#[tokio::test]
async fn the_audit_log_of_a_region_is_collected_when_it_chose_so() {
    use hostrix_database::audit::{Actor, NewEntry};

    let global = global(|_| {}).await;
    let region = region().await;
    let registry = &global.world.registry;
    let given = registry.register_cluster("paris", "france", None).await;
    let given = given.unwrap();
    let note = async |stores: &hostrix_database::stores::Stores, action: &str| {
        let entry = NewEntry::new(Actor::System("test".into()), action);
        stores.audit().record(entry).await.unwrap();
    };
    for _ in 0..3 {
        note(&region.world.stores, "app.first").await;
    }
    let collected = global.world.stores.collected();
    let reported = async || {
        let paris = global.world.stores.clusters().get("paris").await.unwrap();
        paris.reported_at.is_some()
    };

    // It did not: nothing leaves it.
    let linked = link(region.uplink(&global, &given, true));
    until("a report", reported).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(collected.of("paris").await.unwrap(), None);
    linked.cut().await;

    // It did: all of it, then what comes, with nothing twice.
    region
        .audit
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let linked = link(region.uplink(&global, &given, true));
    let head = async || region.world.stores.audit().head().await.unwrap();
    let caught_up = async || {
        let head = head().await;
        let known = collected.of("paris").await.unwrap();
        known.is_some_and(|k| k.seq == head.seq && k.hash == head.hash)
    };
    until("the log is collected", caught_up).await;
    note(&region.world.stores, "app.second").await;
    until("what comes is collected", caught_up).await;
    linked.cut().await;
    note(&region.world.stores, "app.alone").await;
    let linked = link(region.uplink(&global, &given, true));
    until("what came while alone is collected", caught_up).await;
    linked.cut().await;
    let list = async |action| {
        let list = collected.list(Some("paris"), Some(action), None, 100).await;
        list.unwrap()
    };
    assert_eq!(list("app.first").await.len(), 3);
    assert_eq!(list("app.second").await.len(), 1);
    assert_eq!(list("app.alone").await[0].series, 1);

    // Another log under its name: told, and collected apart.
    let other = self::region().await;
    other.audit.store(true, std::sync::atomic::Ordering::SeqCst);
    note(&other.world.stores, "app.other").await;
    let linked = link(other.uplink(&global, &given, true));
    until("the other log is collected", async || {
        !list("app.other").await.is_empty()
    })
    .await;
    linked.cut().await;
    assert_eq!(list("app.other").await[0].series, 2);
    assert_eq!(list("app.first").await.len(), 3, "what was collected stays");
    let told = global.alerts();
    let told = told.iter().filter(|a| a.contains("no longer goes on"));
    assert_eq!(told.count(), 1);
    // What was collected outlives the region.
    registry.remove_cluster("paris", None).await.unwrap();
    assert_eq!(list("app.first").await.len(), 3);
}
