//! What a quorum promises, on a simulated network and a simulated clock:
//! one leader at most, and nothing lost of what it said was kept.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_database::DatabaseOptions;
use hostrix_quorum::kinds::{Kinds, Peer};
use hostrix_quorum::member::{Lead, Member, Rhythm, Role};
use hostrix_quorum::simulated::{Chance, Network};
use hostrix_quorum::store::Store;
use openraft::StorageError;
use openraft::testing::log::{StoreBuilder, Suite};
use tokio::time::sleep;

fn options(dir: &std::path::Path) -> DatabaseOptions {
    let mut options = DatabaseOptions::new(dir.join("db"), dir.join("db.key"));
    options.sync = false;
    options.cache_mb = 4;
    options
}

struct Fresh;

impl StoreBuilder<Kinds, Store, Store, tempfile::TempDir> for Fresh {
    async fn build(&self) -> Result<(tempfile::TempDir, Store, Store), StorageError<Kinds>> {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(options(dir.path())).await.unwrap();
        Ok((dir, store.clone(), store))
    }
}

/// The checks openraft has for what keeps its log.
#[tokio::test]
async fn the_store_is_one_raft_can_stand_on() {
    Suite::test_all(Fresh).await.unwrap();
}

fn peer(id: u64) -> Peer {
    Peer {
        name: format!("cloud-{id}"),
        address: format!("10.0.0.{id}:7444"),
    }
}

/// Servers, their disks, and the network between them.
struct Cloud {
    network: Network,
    disks: BTreeMap<u64, tempfile::TempDir>,
    up: BTreeMap<u64, Member>,
}

impl Cloud {
    /// `count` servers that vote, the first having founded the quorum.
    async fn new(count: u64, seed: u64) -> Self {
        let mut cloud = Self {
            network: Network::new(seed),
            disks: BTreeMap::new(),
            up: BTreeMap::new(),
        };
        for id in 1..=count {
            cloud.disks.insert(id, tempfile::tempdir().unwrap());
            cloud.start(id).await;
        }
        cloud.up[&1].found(peer(1)).await.unwrap();
        let lead = cloud.up[&1].lead().await.unwrap();
        for id in 2..=count {
            lead.member().admit(id, peer(id)).await.unwrap();
        }
        cloud
    }

    async fn start(&mut self, id: u64) {
        let store = Store::open(options(self.disks[&id].path())).await.unwrap();
        let channel = self.network.channel(id);
        let member = Member::start(id, store, channel, Rhythm::default())
            .await
            .unwrap();
        self.network.plug(&member);
        self.up.insert(id, member);
    }

    async fn stop(&mut self, id: u64) {
        self.network.unplug(id);
        self.up.remove(&id).unwrap().stop().await.unwrap();
    }

    /// The first of the servers `among` to lead.
    async fn leader(&self, among: &[u64]) -> Lead {
        let leads = among.iter().map(|id| Box::pin(self.up[id].lead()));
        let first = futures_util::future::select_all(leads);
        let (lead, _, _) = tokio::time::timeout(Duration::from_secs(120), first)
            .await
            .unwrap();
        lead.unwrap()
    }

    /// Waits until every server holds the same objects, and gives them.
    async fn agreed(&self) -> BTreeMap<String, Vec<u8>> {
        for _ in 0..600 {
            sleep(Duration::from_millis(100)).await;
            let applied: Vec<u64> = self.up.values().map(|m| m.standing().applied).collect();
            if applied.windows(2).any(|two| two[0] != two[1]) {
                continue;
            }
            let mut all = Vec::new();
            for member in self.up.values() {
                all.push(member.store().objects().await.unwrap());
            }
            if all.windows(2).all(|two| two[0] == two[1]) {
                return all.remove(0);
            }
        }
        panic!("the servers never agreed");
    }
}

/// One larger than a part.
fn large(byte: u8) -> Vec<u8> {
    vec![byte; 600 * 1024]
}

#[tokio::test(start_paused = true)]
async fn a_server_lost_changes_nothing_that_was_kept() {
    let mut cloud = Cloud::new(3, 1).await;
    let first = cloud.leader(&[1, 2, 3]).await;
    first.put("manifest", b"one").await.unwrap();
    first.put("snapshot", &large(7)).await.unwrap();
    first.put("old", b"old").await.unwrap();
    first.delete("old").await.unwrap();
    first.delete("never there").await.unwrap();

    let lost = first.member().id();
    cloud.stop(lost).await;
    let left: Vec<u64> = cloud.up.keys().copied().collect();
    let before = tokio::time::Instant::now();
    let second = cloud.leader(&left).await;
    assert!(
        before.elapsed() < Duration::from_secs(20),
        "{:?}",
        before.elapsed()
    );
    assert!(second.term() > first.term());
    let store = second.member().store();
    assert_eq!(store.names("").await.unwrap(), ["manifest", "snapshot"]);
    assert_eq!(store.object("snapshot").await.unwrap().unwrap(), large(7));
    second.put("manifest", b"two").await.unwrap();

    // Back, it follows, and has what was done without it.
    assert!(!first.holds());
    drop(first);
    cloud.start(lost).await;
    let objects = cloud.agreed().await;
    assert_eq!(objects["manifest"], b"two");
    assert_eq!(cloud.up[&lost].standing().role, Role::Standby);
}

#[tokio::test(start_paused = true)]
async fn one_that_led_before_comes_back_without_disturbing_the_one_that_leads() {
    // Whatever the numbers of the two.
    for lost in 1..=3 {
        let mut cloud = Cloud::new(3, 5).await;
        let founder = cloud.leader(&[1, 2, 3]).await;
        if founder.member().id() != lost {
            founder.member().give_place(lost).await.unwrap();
        }
        drop(founder);
        let first = cloud.leader(&[lost]).await;
        first.put("by", b"the first").await.unwrap();
        cloud.stop(lost).await;
        let left: Vec<u64> = cloud.up.keys().copied().collect();
        let second = cloud.leader(&left).await;
        assert!(second.term() > first.term());
        drop(first);
        cloud.start(lost).await;
        for n in 0..100u8 {
            sleep(Duration::from_millis(100)).await;
            assert!(second.holds(), "{lost} is back, and took the lead");
            second.put("by", &[n]).await.unwrap();
        }
        assert_eq!(cloud.agreed().await["by"], [99]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_alone_leads_as_soon_as_it_is_back() {
    let mut cloud = Cloud::new(1, 6).await;
    let first = cloud.leader(&[1]).await;
    first.put("by", b"itself").await.unwrap();
    let term = first.term();
    drop(first);
    cloud.stop(1).await;
    cloud.start(1).await;
    let before = tokio::time::Instant::now();
    let second = cloud.leader(&[1]).await;
    assert!(second.term() > term);
    let took = before.elapsed();
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_leader_cut_from_the_others_stops_before_another_leads() {
    let cloud = Cloud::new(3, 2).await;
    let first = cloud.leader(&[1, 2, 3]).await;
    let cut = first.member().id();
    let others: Vec<u64> = (1..=3).filter(|id| *id != cut).collect();
    cloud.network.split(&[cut], &others);

    let since = tokio::time::Instant::now();
    let ended = async {
        first.lost().await;
        since.elapsed()
    };
    let elected = async {
        let lead = cloud.leader(&others).await;
        (lead, since.elapsed())
    };
    let (ended, (second, elected)) = tokio::join!(ended, elected);
    // One clear second between the two, for the process to stop in.
    assert!(
        ended + Duration::from_secs(1) < elected,
        "it stopped after {ended:?}, another led after {elected:?}"
    );
    assert!(first.put("late", b"late").await.is_err());
    second.put("now", b"now").await.unwrap();

    cloud.network.mend();
    let objects = cloud.agreed().await;
    assert_eq!(objects.keys().collect::<Vec<_>>(), ["now"]);
}

#[tokio::test(start_paused = true)]
async fn a_lead_that_ended_never_writes_again() {
    let cloud = Cloud::new(3, 3).await;
    let first = cloud.leader(&[1, 2, 3]).await;
    let id = first.member().id();
    let to = if id == 1 { 2 } else { 1 };
    first.member().give_place(to).await.unwrap();
    let second = cloud.leader(&[to]).await;
    second.put("by", b"the second").await.unwrap();
    second.member().give_place(id).await.unwrap();
    let third = cloud.leader(&[id]).await;
    // The same server leads, but not for the election it had.
    assert!(third.holds() && !first.holds());
    assert!(first.put("by", b"the first").await.is_err());
    assert_eq!(cloud.agreed().await["by"], b"the second");
}

#[tokio::test(start_paused = true)]
async fn a_member_far_behind_receives_a_copy_then_votes() {
    let mut cloud = Cloud::new(3, 4).await;
    let lead = cloud.leader(&[1, 2, 3]).await;
    let away = if lead.member().id() == 3 { 2 } else { 3 };
    cloud.stop(away).await;
    lead.put("large", &large(1)).await.unwrap();
    // Past what the log keeps.
    for n in 0..1300u32 {
        lead.put(&format!("n-{}", n % 10), &n.to_be_bytes())
            .await
            .unwrap();
    }
    cloud.start(away).await;
    let objects = cloud.agreed().await;
    assert_eq!(objects.len(), 11);
    assert_eq!(objects["large"], large(1));
    assert_eq!(objects["n-9"], 1299u32.to_be_bytes());

    // One removed does not count any more: two are left, both are needed.
    let id = lead.member().id();
    assert!(lead.member().dismiss(id).await.is_err());
    lead.member().dismiss(away).await.unwrap();
    assert_eq!(lead.member().standing().members.len(), 2);
    lead.put("after", b"after").await.unwrap();
}

/// What a leader wrote: its term, and a number that grows.
fn mark(term: u64, n: u64) -> Vec<u8> {
    [term.to_be_bytes(), n.to_be_bytes()].concat()
}

/// Cuts, losses, delays, servers that stop, at random: never two leaders at
/// once, and nothing that was said kept is lost.
async fn chaos(seed: u64) {
    let mut cloud = Cloud::new(3, seed).await;
    let mut chance = Chance::new(seed ^ 0xC4A05);
    // The objects said kept, and the last value said kept of one of them.
    let kept: Arc<Mutex<(Vec<String>, Vec<u8>)>> = Arc::default();
    let leads: Arc<Mutex<Vec<Lead>>> = Arc::default();
    let count = Arc::new(AtomicU64::new(0));
    // Who was elected each time.
    let elected: Arc<Mutex<BTreeMap<u64, u64>>> = Arc::default();
    for _ in 0..10 {
        // Something breaks.
        let one = 1 + chance.under(3);
        let others: Vec<u64> = (1..=3).filter(|id| *id != one).collect();
        let down = match chance.under(5) {
            0 => {
                cloud.network.split(&[one], &others);
                None
            }
            1 => {
                cloud.network.cut(one, others[0]);
                cloud.network.cut(others[1], one);
                None
            }
            2 => {
                cloud.network.weather(200, Duration::from_millis(800));
                None
            }
            3 => {
                cloud.network.weather(50, Duration::from_millis(300));
                None
            }
            _ => {
                cloud.stop(one).await;
                Some(one)
            }
        };
        // Meanwhile each server that leads writes.
        let mut writers = Vec::new();
        for member in cloud.up.values() {
            let member = member.clone();
            let (kept, leads) = (Arc::clone(&kept), Arc::clone(&leads));
            let (count, elected) = (Arc::clone(&count), Arc::clone(&elected));
            writers.push(tokio::spawn(async move {
                while let Ok(lead) = member.lead().await {
                    leads.lock().unwrap().push(lead.clone());
                    let me = member.id();
                    let one = *elected.lock().unwrap().entry(lead.term()).or_insert(me);
                    assert_eq!(one, me, "seed {seed}: two leaders of the same election");
                    while lead.holds() {
                        let n = count.fetch_add(1, Ordering::Relaxed);
                        let (name, value) = (format!("{}-{n}", lead.term()), mark(lead.term(), n));
                        if lead.put(&name, &value).await.is_ok() {
                            kept.lock().unwrap().0.push(name);
                        }
                        if lead.put("last", &value).await.is_ok() {
                            let mut kept = kept.lock().unwrap();
                            assert!(kept.1 < value, "seed {seed}: a former leader wrote");
                            kept.1 = value;
                        }
                        sleep(Duration::from_millis(200)).await;
                    }
                }
            }));
        }
        for _ in 0..(500 + chance.under(2500)) {
            sleep(Duration::from_millis(10)).await;
            let leading = leads.lock().unwrap().iter().filter(|l| l.holds()).count();
            assert!(leading <= 1, "seed {seed}: {leading} leaders at once");
        }
        for writer in writers {
            writer.abort();
            // Stopped, not broken.
            assert!(writer.await.is_err_and(|end| !end.is_panic()));
        }
        leads.lock().unwrap().clear();
        if let Some(down) = down {
            cloud.start(down).await;
        }
        cloud.network.mend();
        cloud.leader(&[1, 2, 3]).await;
        let objects = cloud.agreed().await;
        let kept = kept.lock().unwrap();
        for name in &kept.0 {
            assert!(objects.contains_key(name), "seed {seed}: {name} was lost");
        }
        assert!(
            kept.1.is_empty() || objects["last"] >= kept.1,
            "seed {seed}: a value went back"
        );
    }
    let count = kept.lock().unwrap().0.len();
    assert!(count > 100, "seed {seed}: only {count} were written");
}

#[tokio::test(start_paused = true)]
async fn never_two_leaders_and_nothing_kept_is_lost() {
    // One seed asked for (HOSTRIX_SEED), to see again what it did.
    let asked = std::env::var("HOSTRIX_SEED").ok();
    let seeds = match asked.and_then(|seed| seed.parse().ok()) {
        Some(seed) => seed..seed + 1,
        None => 0..4,
    };
    for seed in seeds {
        chaos(seed).await;
    }
}
