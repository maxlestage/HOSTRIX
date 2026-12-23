//! The disks copied elsewhere, and put back from there.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_backup::{
    BackupKey, Copies, CopiesOf, CopyPlan, Destination, DirectoryTarget, Restore, Retention,
};
use hostrix_compute::catalog::Catalog;
use hostrix_compute::simulated::SimulatedHost;
use hostrix_compute::{Ask, AskVolume, Compute, NewMachine, NewVolume};
use hostrix_contracts::cloud::{Capacity, Resource, ResourceId, ResourceState, ResourceStore};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_testkit::MemoryResources;

const MIB: usize = 1 << 20;
const HOUR: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct Alerts(Mutex<Vec<String>>);

impl EventSink for Alerts {
    fn publish(&self, event: Event) {
        if let EventKind::Alert { message, .. } = event.kind {
            self.0.lock().unwrap().push(message);
        }
    }
}

struct World {
    dir: tempfile::TempDir,
    clock: ManualClock,
    store: Arc<MemoryResources>,
    host: SimulatedHost,
    compute: Compute,
    copies: Copies,
    alerts: Arc<Alerts>,
    organization: OrganizationId,
}

fn open(
    dir: &Path,
    folder: &str,
    compute: &Compute,
    clock: &ManualClock,
    alerts: &Arc<Alerts>,
) -> Copies {
    let place = |name: &str| Destination {
        name: name.to_owned(),
        target: Arc::new(DirectoryTarget::new(dir.join(name))),
    };
    let plan = CopyPlan {
        buckets_every: HOUR,
        disks_every: 24 * HOUR,
        keep: Retention::newest(2),
        keep_removed_days: 30,
        check_every: Some(7 * 24 * HOUR),
    };
    Copies::open(
        vec![Arc::new(compute.clone())],
        vec![place("near"), place("far")],
        BackupKey::from_bytes([7; 32]),
        dir.join(folder),
        plan,
        Arc::clone(alerts) as Arc<dyn EventSink>,
        Arc::new(clock.clone()),
    )
    .unwrap()
}

/// Bytes that are not all the same, from a seed.
fn data(seed: u64, size: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    };
    (0..size / 8).flat_map(|_| next()).collect()
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::default();
        let store = Arc::new(MemoryResources::new(Arc::new(clock.clone())));
        let host = SimulatedHost::new(Capacity {
            cpu_millis: 8000,
            memory_mib: 16_384,
            disk_mib: 100_000,
            gpus: 0,
        });
        let hosts = [("server".to_owned(), Arc::new(host.clone()) as Arc<_>)];
        let compute = Compute::new(store.clone(), hosts, Catalog::default());
        let alerts = Arc::new(Alerts::default());
        let copies = open(dir.path(), "copies", &compute, &clock, &alerts);
        Self {
            dir,
            clock,
            store,
            host,
            compute,
            copies,
            alerts,
            organization: OrganizationId::new(),
        }
    }

    async fn settle(&self) {
        for _ in 0..4 {
            self.compute.settle().await.unwrap();
        }
    }

    async fn machine(&self, name: &str) -> Resource {
        let new = NewMachine {
            organization: Some(self.organization),
            name: name.to_owned(),
            image: "debian-13".to_owned(),
            capacity: Capacity {
                cpu_millis: 1000,
                memory_mib: 1024,
                disk_mib: 10_240,
                gpus: 0,
            },
            ..NewMachine::default()
        };
        let made = self.compute.create(name, None, new).await.unwrap();
        self.settle().await;
        self.store.get(made.resource.id).await.unwrap()
    }

    async fn disk(&self, name: &str) -> Resource {
        let new = NewVolume {
            organization: Some(self.organization),
            name: name.to_owned(),
            size_mib: 2048,
        };
        let made = self.compute.create_volume(name, None, new, None).await;
        self.settle().await;
        self.store.get(made.unwrap().resource.id).await.unwrap()
    }

    fn files(&self, place: &str, kind: &str) -> Vec<PathBuf> {
        let all = std::fs::read_dir(self.dir.path().join(place)).unwrap();
        let mut all: Vec<PathBuf> = all.map(|entry| entry.unwrap().path()).collect();
        all.retain(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.starts_with(kind)
        });
        all.sort();
        all
    }

    fn of(&self, id: ResourceId) -> CopiesOf {
        self.copies.one(id).unwrap()
    }

    async fn restore(&self, of: ResourceId, into: Option<ResourceId>) -> CopiesOf {
        let asked = Restore { of, at: None, into };
        self.copies.ask_restore(asked).unwrap();
        self.copies.round().await;
        self.settle().await;
        self.of(of)
    }
}

#[tokio::test]
async fn what_changed_alone_is_sent_and_a_disk_comes_back() {
    let w = World::new();
    let web = w.machine("web").await;
    let mut held = data(1, 12 * MIB);
    held.extend(vec![0; 4 * MIB]);
    held.extend(data(2, MIB));
    w.host.writes(web.id, &held);
    w.copies.round().await;
    let of = w.of(web.id);
    assert_eq!((of.name.as_str(), &of.error), ("web", &None));
    assert_eq!(of.copies.len(), 1);
    assert_eq!(of.copies[0].places, ["near", "far"]);
    assert!(of.proved_at.is_some() && of.proof_error.is_none());
    // Three whole ones, that of a megabyte, that of its size; none for the
    // zeros.
    for place in ["near", "far"] {
        assert_eq!(w.files(place, "piece-").len(), 5, "{place}");
        assert_eq!(w.files(place, "index-").len(), 1, "{place}");
    }
    // It runs all along, and nothing is left of it on its disk.
    let calls = w.host.calls();
    assert!(!calls.iter().any(|call| call.starts_with("stop")));
    assert!(w.host.snapshots_of(web.id).is_empty());
    // Nobody reads there what it holds.
    let some = &held[..64];
    for piece in w.files("far", "") {
        let sealed = std::fs::read(piece).unwrap();
        assert!(!sealed.windows(64).any(|window| window == some));
    }

    // Before a day nothing is done; after it, nothing changed: no copy more.
    w.copies.round().await;
    let calls = w.host.calls().len();
    w.copies.round().await;
    assert_eq!(w.host.calls().len(), calls);
    w.clock.advance(25 * HOUR);
    w.copies.round().await;
    assert_eq!(w.of(web.id).copies.len(), 1);
    assert_eq!(w.of(web.id).same_at, Some(w.clock.now()));
    // One byte: one piece.
    let mut newer = held.clone();
    newer[5 * MIB] ^= 1;
    w.host.writes(web.id, &newer);
    w.clock.advance(25 * HOUR);
    w.copies.round().await;
    assert_eq!(w.of(web.id).copies.len(), 2);
    assert_eq!(w.files("near", "piece-").len(), 6);

    // Back as it was, then as it was before.
    w.host.writes(web.id, b"broken");
    let of = w.restore(web.id, None).await;
    assert_eq!((of.restore_error, of.doing), (None, None));
    assert_eq!(w.host.holds(web.id), newer);
    let oldest = of.copies.last().unwrap().at;
    let asked = Restore {
        of: web.id,
        at: Some(oldest),
        into: None,
    };
    w.copies.ask_restore(asked).unwrap();
    w.copies.round().await;
    assert_eq!(w.host.holds(web.id), held);
    // It runs again.
    w.settle().await;
    assert!(w.host.runs(InstanceId::from_uuid(*web.id.as_uuid())));
    let never = Restore {
        at: Some(oldest - 24 * HOUR),
        ..asked
    };
    let error = w.copies.ask_restore(never).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert!(w.alerts.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn what_the_server_lost_comes_back_on_a_new_one() {
    let w = World::new();
    let (web, disk) = (w.machine("web").await, w.disk("data").await);
    w.host.writes(web.id, &data(3, 5 * MIB));
    w.host.writes(disk.id, &data(4, 5 * MIB));
    w.copies.round().await;

    // Another server, with the list of what there is, the key and nothing
    // else.
    w.host.wipe();
    w.settle().await;
    let state = |id| w.store.get(id);
    assert_eq!(state(web.id).await.unwrap().state, ResourceState::Failed);
    let copies = open(w.dir.path(), "new", &w.compute, &w.clock, &w.alerts);
    copies.round().await;
    let names: Vec<String> = copies
        .list(w.organization)
        .into_iter()
        .map(|of| of.name)
        .collect();
    assert_eq!(names, ["data", "web"]);
    for id in [web.id, disk.id] {
        assert_eq!(
            copies.one(id).unwrap().error,
            None,
            "what is lost is not copied"
        );
        copies
            .ask_restore(Restore {
                of: id,
                at: None,
                into: None,
            })
            .unwrap();
    }
    copies.round().await;
    w.settle().await;
    for id in [web.id, disk.id] {
        assert_eq!(copies.one(id).unwrap().restore_error, None);
        assert_eq!(state(id).await.unwrap().state, ResourceState::Active);
    }
    assert_eq!(w.host.holds(web.id), data(3, 5 * MIB));
    assert_eq!(w.host.holds(disk.id), data(4, 5 * MIB));
    assert!(w.host.runs(InstanceId::from_uuid(*web.id.as_uuid())));
}

#[tokio::test]
async fn a_copy_that_is_not_right_is_said_and_made_again() {
    let w = World::new();
    let web = w.machine("web").await;
    let held = data(5, 9 * MIB);
    w.host.writes(web.id, &held);
    w.copies.round().await;
    // One is altered, one is gone, on one side.
    let pieces = w.files("near", "piece-");
    let mut bytes = std::fs::read(&pieces[0]).unwrap();
    let half = bytes.len() / 2;
    bytes[half] ^= 1;
    std::fs::write(&pieces[0], bytes).unwrap();
    std::fs::remove_file(&pieces[1]).unwrap();
    // It comes back all the same, from the other one.
    w.host.writes(web.id, b"broken");
    assert_eq!(w.restore(web.id, None).await.restore_error, None);
    assert_eq!(w.host.holds(web.id), held);

    w.clock.advance(8 * 24 * HOUR);
    w.copies.round().await;
    let of = w.of(web.id);
    assert!(of.proof_error.as_ref().unwrap().starts_with("near: "));
    assert_eq!(w.alerts.0.lock().unwrap().len(), 1);
    // The next round sends what is missing, and proves it.
    w.copies.round().await;
    let of = w.of(web.id);
    assert_eq!((of.proof_error, of.error), (None, None));
    assert_eq!(
        w.files("near", "piece-").len(),
        w.files("far", "piece-").len()
    );
    // Both altered: nothing is replaced.
    for place in ["near", "far"] {
        for piece in w.files(place, "piece-") {
            std::fs::write(piece, "nothing").unwrap();
        }
    }
    w.host.writes(web.id, b"newer");
    let of = w.restore(web.id, None).await;
    assert!(of.restore_error.is_some());
    assert_eq!(w.host.holds(web.id), b"newer");
}

#[tokio::test]
async fn a_destination_that_fails_does_not_stop_the_other() {
    let w = World::new();
    let web = w.machine("web").await;
    w.host.writes(web.id, &data(6, 6 * MIB));
    // A file where a folder is to be.
    let near = w.dir.path().join("near");
    std::fs::write(&near, "").unwrap();
    w.copies.round().await;
    let of = w.of(web.id);
    assert!(of.error.as_ref().unwrap().starts_with("near: "));
    assert_eq!(of.copies[0].places, ["far"]);
    assert_eq!(w.alerts.0.lock().unwrap().len(), 1);
    // It is there again: it has it at the next one.
    std::fs::remove_file(near).unwrap();
    w.copies.ask(web.id).unwrap();
    w.copies.round().await;
    let of = w.of(web.id);
    assert_eq!((of.error, of.copies.len()), (None, 1));
    assert_eq!(of.copies[0].places, ["near", "far"]);
}

#[tokio::test]
async fn old_copies_go_away_and_those_of_a_removed_disk_stay_a_while() {
    let w = World::new();
    let disk = w.disk("data").await;
    for day in 0..5 {
        w.host.writes(disk.id, &data(11 + 2 * day, 5 * MIB));
        w.copies.round().await;
        w.clock.advance(25 * HOUR);
    }
    w.copies.round().await;
    assert_eq!(w.of(disk.id).copies.len(), 2);
    assert_eq!(w.files("near", "index-").len(), 2);
    assert_eq!(
        w.files("near", "piece-").len(),
        5,
        "two each, and their size"
    );

    // What it held goes into another one.
    let now = w.store.get(disk.id).await.unwrap();
    let remove = w
        .compute
        .ask_volume("gone", None, &now, None, AskVolume::Remove);
    remove.await.unwrap();
    w.settle().await;
    let other = w.disk("other").await;
    let of = w.restore(disk.id, Some(other.id)).await;
    assert_eq!(of.restore_error, None);
    assert_eq!(w.host.holds(other.id), data(19, 5 * MIB));
    // Never into a machine.
    let web = w.machine("web").await;
    let wrong = Restore {
        of: disk.id,
        at: None,
        into: Some(web.id),
    };
    let error = w.copies.ask_restore(wrong).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    // Nor while a machine that runs has it.
    let now = w.store.get(other.id).await.unwrap();
    let attach = AskVolume::Attach(&web);
    w.compute
        .ask_volume("on", None, &now, None, attach)
        .await
        .unwrap();
    w.settle().await;
    let of = w.restore(disk.id, Some(other.id)).await;
    assert!(of.restore_error.unwrap().contains("stop it first"));

    w.clock.advance(31 * 24 * HOUR);
    w.copies.round().await;
    assert!(w.copies.one(disk.id).is_err());
    // Those of the disk that is there stay.
    assert_eq!(w.of(other.id).copies.len(), 1);
    let now = w.store.get(web.id).await.unwrap();
    w.compute
        .ask("stop", None, &now, None, Ask::Stop)
        .await
        .unwrap();
}
