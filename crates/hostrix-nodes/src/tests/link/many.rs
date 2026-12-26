//! The whole cloud: many regions at once, then a storm of failures.
//!
//! The regions are the real links, over mutual TLS on this machine; what
//! they run is only said.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use hostrix_agent_protocol::region::{Answer, Report, RunningApp};
use hostrix_database::models::ClusterRecord;

use super::*;

/// A region said by its report alone: nothing runs.
#[derive(Default)]
struct Told {
    apps: Vec<RunningApp>,
    /// The orders begun, and how many times each.
    obeyed: Mutex<BTreeMap<String, u32>>,
}

impl Told {
    /// That runs `shop` and as many others as to be `many`.
    fn with(many: usize) -> Self {
        let app = |n| RunningApp {
            id: AppId::new(),
            name: if n == 0 {
                "shop".into()
            } else {
                format!("app-{n}")
            },
            environment: "production".into(),
            commit: Some(FIRST.into()),
            version: Some(1),
        };
        Told {
            apps: (0..many).map(app).collect(),
            ..Told::default()
        }
    }

    fn uplink(
        self: &Arc<Self>,
        folder: &Path,
        given: &ClusterEnrollment,
        control: &str,
        clock: &ManualClock,
    ) -> Uplink {
        let options = UplinkOptions {
            control: control.into(),
            orders: true,
            heartbeat: Duration::from_millis(500),
            software: "0.2.0".into(),
        };
        let (work, clock) = (Arc::clone(self), Arc::new(clock.clone()));
        Uplink::open(folder, given.clone(), options, work, clock).unwrap()
    }
}

#[async_trait::async_trait]
impl crate::uplink::RegionWork for Told {
    async fn report(&self) -> HostrixResult<Report> {
        Ok(Report {
            total: self.apps.len(),
            apps: self.apps.clone(),
            nodes: Vec::new(),
        })
    }

    fn capacity(&self) -> Capacity {
        Capacity::default()
    }

    async fn obey(&self, order: &Order) -> Answer {
        *self
            .obeyed
            .lock()
            .unwrap()
            .entry(order.id.clone())
            .or_default() += 1;
        // Long enough for a server to stop in the middle.
        tokio::time::sleep(Duration::from_millis(20)).await;
        Answer::new(Ending::Done, "done")
    }
}

/// A network between two servers, that can be cut, or lead elsewhere.
struct Network {
    address: String,
    to: Arc<Mutex<String>>,
    cut: Arc<watch::Sender<u32>>,
}

async fn network(to: &str) -> Network {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let to = Arc::new(Mutex::new(to.to_owned()));
    let cut = Arc::new(watch::channel(0).0);
    let (cuts, leads) = (Arc::clone(&cut), Arc::clone(&to));
    tokio::spawn(async move {
        while let Ok((mut near, _)) = listener.accept().await {
            let (to, mut cut) = (leads.lock().unwrap().clone(), cuts.subscribe());
            tokio::spawn(async move {
                let Ok(mut far) = tokio::net::TcpStream::connect(to).await else {
                    return;
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                    _ = cut.changed() => {}
                }
            });
        }
    });
    Network { address, to, cut }
}

impl Network {
    /// Every connection over it ends, now.
    fn cut(&self) {
        self.cut.send_modify(|times| *times += 1);
    }
}

/// The whole cloud at once: every region connects, says all it runs, tells
/// what happened and does what it is asked; then all of them lose the global
/// one at the same moment, and come back.
#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_regions_are_followed_at_once() {
    const REGIONS: usize = 100;
    const APPS: usize = 500;
    const TOLD: usize = 20;
    let global = global(|_| {}).await;
    let registry = &global.world.registry;
    let clusters = global.world.stores.clusters();
    let between = network(&global.address).await;
    let folder = tempfile::tempdir().unwrap();
    let since = std::time::Instant::now();
    let mut regions = Vec::new();
    for nth in 0..REGIONS {
        let name = format!("c{nth}");
        let given = registry.register_cluster(&name, "france", None).await;
        let work = Arc::new(Told::with(APPS));
        let at = folder.path().join(&name);
        let uplink = work.uplink(&at, &given.unwrap(), &between.address, &global.world.clock);
        regions.push((name, work, link(uplink)));
    }
    println!("registered: {:?}", since.elapsed());
    // Debug, and a busy machine: a release takes a tenth of it.
    let all = async |what: &str, fine: &dyn Fn(&ClusterRecord) -> bool| {
        for _ in 0..600 {
            if clusters.list().await.unwrap().iter().all(fine) {
                println!("{what}: {:?}", since.elapsed());
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never: {what}");
    };
    let tell = |round: usize| {
        for (_, _, linked) in &regions {
            for n in 0..TOLD {
                let message = format!("{round}.{n}");
                let severity = Severity::Warning;
                let alert = EventKind::Alert { severity, message };
                let clock = &global.world.clock;
                linked.uplink.queue(&Event::new(clock, None, alert));
            }
        }
    };
    let told = async |many: usize| {
        for _ in 0..600 {
            if regions.iter().all(|(.., l)| l.uplink.status().waiting == 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let told = global.alerts();
        assert_eq!(told.len(), many, "each once");
        assert_eq!(
            told.iter().collect::<std::collections::BTreeSet<_>>().len(),
            many
        );
        println!("all told: {:?}", since.elapsed());
    };
    let known = |c: &ClusterRecord| {
        let report: Report = serde_json::from_str(&c.report).unwrap_or_default();
        c.state == "online" && report.apps.len() == APPS
    };
    all("all known", &known).await;
    tell(1);
    let asked_of = async |key: &str| {
        for (name, ..) in &regions {
            let given = registry.order(name, asked(deploy(None), key)).await;
            given.unwrap();
        }
    };
    let done = async |times: usize| {
        for _ in 0..600 {
            let of = |w: &Arc<Told>| w.obeyed.lock().unwrap().len();
            if regions.iter().all(|(_, work, _)| of(work) == times) {
                println!("all done: {:?}", since.elapsed());
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("some orders were not done");
    };
    asked_of("first").await;
    done(1).await;
    told(REGIONS * TOLD).await;

    // Every connection cut at once: what is said and asked meanwhile waits.
    between.cut();
    tell(2);
    asked_of("second").await;
    done(2).await;
    told(REGIONS * TOLD * 2).await;
    all("all back", &known).await;
    for (_, _, linked) in regions {
        linked.cut().await;
    }
}

/// The next of numbers that look drawn at random, always the same ones.
fn drawn(from: &mut u64) -> u64 {
    *from ^= *from << 13;
    *from ^= *from >> 7;
    *from ^= *from << 17;
    *from
}

/// Cuts, regions that stop in the middle, a global Control Plane started
/// again elsewhere, in any order: what happened is known once, and what was
/// asked is done at most once and always answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_storm_of_failures_loses_nothing_and_does_nothing_twice() {
    const REGIONS: usize = 12;
    const ROUNDS: usize = 40;
    let mut seed = std::env::var("STORM_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5EED_u64);
    println!("STORM_SEED={seed}");
    let global = global(|_| {}).await;
    let world = &global.world;
    let clusters = world.stores.clusters();
    // Started again on what it kept, as after a crash.
    let restart = async || {
        let registry = Registry::open(
            &world._dir.path().join("cluster"),
            world.stores.clone(),
            Arc::new(world.clock.clone()),
            world.seen.clone(),
            Duration::from_secs(30),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let accepts = registry.clone();
        let accepting = tokio::spawn(async move { accepts.accept(listener).await });
        (registry, address, accepting)
    };
    global.accepting.abort();
    let (mut registry, mut address, mut accepting) = restart().await;

    let folder = tempfile::tempdir().unwrap();
    let mut regions = Vec::new();
    for nth in 0..REGIONS {
        let name = format!("c{nth}");
        let given = registry.register_cluster(&name, "france", None).await;
        let (given, net) = (given.unwrap(), network(&address).await);
        let work = Arc::new(Told::with(1));
        let at = folder.path().join(&name);
        let linked = link(work.uplink(&at, &given, &net.address, &world.clock));
        regions.push((name, given, net, work, linked));
    }
    until("all known", async || {
        let known = clusters.list().await.unwrap();
        known.iter().all(|c| c.reported_at.is_some())
    })
    .await;
    let mut asked_for = 0;
    let mut told = 0;
    for round in 0..ROUNDS {
        for (name, _, _, _, linked) in &regions {
            let severity = Severity::Warning;
            let message = format!("{name}: {round}");
            let alert = EventKind::Alert { severity, message };
            linked.uplink.queue(&Event::new(&world.clock, None, alert));
            // Asked twice, as after an answer that was lost: one order.
            for _ in 0..2 {
                let restart = Work::Restart { app: "shop".into() };
                let mut order = asked(restart, &format!("round {round}"));
                order.valid = MAX_VALID;
                registry.order(name, order).await.unwrap();
            }
        }
        (told, asked_for) = (told + 1, asked_for + 1);
        for _ in 0..3 {
            let which = usize::try_from(drawn(&mut seed) % REGIONS as u64).unwrap();
            let (name, given, net, work, linked) = &mut regions[which];
            match drawn(&mut seed) % 5 {
                0 | 1 => net.cut(),
                // Cut for a while: tried again in vain.
                2 => {
                    *net.to.lock().unwrap() = "127.0.0.1:1".into();
                    net.cut();
                }
                3 => {
                    linked.going.abort();
                    // Gone before it starts again: its folder has one server.
                    let _ = (&mut linked.going).await;
                    let at = folder.path().join(&*name);
                    *linked = link(work.uplink(&at, given, &net.address, &world.clock));
                }
                _ => {
                    accepting.abort();
                    (registry, address, accepting) = restart().await;
                    for (_, _, net, ..) in &regions {
                        *net.to.lock().unwrap() = address.clone();
                        net.cut();
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(drawn(&mut seed) % 250)).await;
    }

    // The calm: everyone finds everyone.
    for (_, _, net, ..) in &regions {
        *net.to.lock().unwrap() = address.clone();
    }
    let calm = std::time::Instant::now();
    let settled = async || {
        for (name, _, _, _, linked) in &regions {
            if linked.uplink.status().waiting > 0
                || !clusters.waiting(name).await.unwrap().is_empty()
            {
                return false;
            }
        }
        true
    };
    while !settled().await {
        assert!(calm.elapsed() < Duration::from_secs(90), "never calm again");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("calm again in {:?}", calm.elapsed());
    let mut interrupted = 0;
    for (name, _, _, work, _) in &regions {
        let said = clusters.events(name, 1000).await.unwrap();
        let said: Vec<String> = said.into_iter().map(|e| e.event).collect();
        assert_eq!(said.len(), told, "{name}: each once");
        for round in 0..ROUNDS {
            let this = format!("\"{name}: {round}\"");
            assert!(said.iter().any(|e| e.contains(&this)), "{this}");
        }
        let orders = clusters.orders(name, 1000).await.unwrap();
        assert_eq!(orders.len(), asked_for, "{name}");
        let obeyed = work.obeyed.lock().unwrap();
        for order in &orders {
            let times = obeyed.get(&order.id).copied();
            match order.state.as_str() {
                "done" => assert_eq!(times, Some(1), "{order:?}"),
                // It stopped in the middle, and says so.
                "failed" => {
                    assert!(times.unwrap_or(0) <= 1, "{order:?}");
                    let said = order.said.as_deref().unwrap_or_default();
                    assert!(said.contains("stopped"), "{order:?}");
                    interrupted += 1;
                }
                _ => panic!("{order:?}"),
            }
        }
    }
    println!("{interrupted} orders interrupted");
    accepting.abort();
    for (_, _, _, _, linked) in regions {
        linked.cut().await;
    }
}
