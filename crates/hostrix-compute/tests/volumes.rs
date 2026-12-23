//! The disks apart, from what is asked to what the hosts have.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use hostrix_compute::catalog::Catalog;
use hostrix_compute::simulated::SimulatedHost;
use hostrix_compute::{Ask, AskVolume, Compute, NewMachine, NewVolume};
use hostrix_contracts::cloud::{
    Capacity, Hypervisor, MachineSpec, MachineState, Resource, ResourceState, ResourceStore,
    VolumeSpec,
};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_testkit::MemoryResources;

struct World {
    store: Arc<MemoryResources>,
    hosts: Vec<SimulatedHost>,
    compute: Compute,
}

fn size(cpu_millis: u64, memory_mib: u64, disk_mib: u64) -> Capacity {
    Capacity {
        cpu_millis,
        memory_mib,
        disk_mib,
        gpus: 0,
    }
}

fn id(machine: &Resource) -> InstanceId {
    InstanceId::from_uuid(*machine.id.as_uuid())
}

impl World {
    /// Hosts of 100 000 MiB of disk each.
    fn new(hosts: usize) -> Self {
        let store = Arc::new(MemoryResources::new(Arc::new(ManualClock::default())));
        let offers = size(8000, 16_384, 100_000);
        let hosts: Vec<SimulatedHost> = (0..hosts).map(|_| SimulatedHost::new(offers)).collect();
        let named = hosts.iter().enumerate().map(|(i, host)| {
            let host: Arc<dyn Hypervisor> = Arc::new(host.clone());
            (format!("host-{}", i + 1), host)
        });
        let compute = Compute::new(store.clone(), named, Catalog::default());
        Self {
            store,
            hosts,
            compute,
        }
    }

    async fn machine(&self, name: &str) -> Resource {
        let new = NewMachine {
            name: name.to_owned(),
            image: "debian-13".to_owned(),
            capacity: size(1000, 1024, 10_240),
            setup: "#!/bin/sh".to_owned(),
            ..NewMachine::default()
        };
        let made = self.compute.create(name, None, new).await.unwrap().resource;
        self.settle().await;
        self.store.get(made.id).await.unwrap()
    }

    async fn disk(&self, name: &str, size_mib: u64, machine: Option<&Resource>) -> Resource {
        let new = NewVolume {
            name: name.to_owned(),
            size_mib,
            organization: None,
        };
        let made = self.compute.create_volume(name, None, new, machine).await;
        let made = made.unwrap().resource;
        assert_eq!(made.state, ResourceState::Pending);
        self.settle().await;
        self.now(&made).await.0
    }

    async fn settle(&self) {
        for _ in 0..4 {
            self.compute.settle().await.unwrap();
        }
    }

    async fn now(&self, volume: &Resource) -> (Resource, VolumeSpec) {
        let now = self.store.get(volume.id).await.unwrap();
        let spec = now.spec().unwrap();
        (now, spec)
    }

    async fn ask(&self, volume: &Resource, ask: AskVolume<'_>) -> HostrixResult<()> {
        let (now, _) = self.now(volume).await;
        let key = format!("ask-{}-{}", volume.name, now.version);
        self.compute.ask_volume(key, None, &now, None, ask).await?;
        self.settle().await;
        Ok(())
    }

    async fn ask_machine(&self, machine: &Resource, ask: Ask) {
        let now = self.store.get(machine.id).await.unwrap();
        let key = format!("ask-{}-{}", machine.name, now.version);
        self.compute.ask(key, None, &now, None, ask).await.unwrap();
        self.settle().await;
    }
}

#[tokio::test]
async fn a_disk_goes_from_a_machine_to_another_with_what_it_holds() {
    let w = World::new(1);
    let host = &w.hosts[0];
    let (web, db) = (w.machine("web").await, w.machine("db").await);
    let data = w.disk("data", 2048, Some(&web)).await;
    let (now, spec) = w.now(&data).await;
    assert_eq!(now.state, ResourceState::Active);
    assert_eq!(spec.seen.machine, Some(web.id));
    assert_eq!(spec.seen.host.as_deref(), Some("host-1"));
    assert_eq!(host.plugged(id(&web)), ["data"]);

    // Nothing more to do: nothing is done, nothing is written.
    let calls = host.calls().len();
    w.settle().await;
    assert_eq!(host.calls().len(), calls);
    assert_eq!(w.now(&data).await.0.version, now.version);

    // Not while the first has it, nor away with what it holds.
    let taken = w.ask(&data, AskVolume::Attach(&db)).await.unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::Conflict, "{taken}");
    let kept = w.ask(&data, AskVolume::Remove).await.unwrap_err();
    assert_eq!(kept.kind(), ErrorKind::Conflict, "{kept}");

    w.ask(&data, AskVolume::Detach).await.unwrap();
    assert_eq!(w.now(&data).await.1.seen.machine, None);
    w.ask(&data, AskVolume::Attach(&db)).await.unwrap();
    assert_eq!(w.now(&data).await.1.seen.machine, Some(db.id));
    assert_eq!(host.plugged(id(&web)), [""; 0]);
    assert_eq!(host.plugged(id(&db)), ["data"]);
    // Neither was stopped for it.
    assert!(!host.calls().iter().any(|call| call.starts_with("stop")));

    w.ask(&data, AskVolume::Grow(4096)).await.unwrap();
    assert_eq!(host.volumes().await.unwrap()[0].size_mib, 4096);
    let less = w.ask(&data, AskVolume::Grow(2048)).await.unwrap_err();
    assert_eq!(less.kind(), ErrorKind::InvalidInput);

    // It outlives its machine.
    w.ask_machine(&db, Ask::Remove).await;
    let (now, spec) = w.now(&data).await;
    assert_eq!(now.state, ResourceState::Active);
    assert_eq!((spec.machine, spec.seen.machine), (None, None));
    w.ask(&data, AskVolume::Attach(&web)).await.unwrap();
    assert_eq!(host.plugged(id(&web)), ["data"]);

    w.ask(&data, AskVolume::Detach).await.unwrap();
    w.ask(&data, AskVolume::Remove).await.unwrap();
    assert!(w.compute.volumes(None).await.unwrap().is_empty());
    assert!(host.volumes().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_keeps_its_disk_is_waited_for() {
    let w = World::new(1);
    let host = &w.hosts[0];
    let (web, db) = (w.machine("web").await, w.machine("db").await);
    let data = w.disk("data", 2048, Some(&web)).await;
    host.fail("plug", HostrixError::Timeout("it does not let go".into()));
    w.ask(&data, AskVolume::Detach).await.unwrap();
    let now = w.store.get(web.id).await.unwrap();
    assert_eq!(now.state, ResourceState::Degraded);
    let spec: MachineSpec = now.spec().unwrap();
    assert!(spec.seen.running, "it is not stopped for that");
    assert!(spec.seen.note.unwrap().contains("does not let go"));

    // The other one does not have it before.
    w.ask(&data, AskVolume::Attach(&db)).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    w.settle().await;
    assert_eq!(host.plugged(id(&web)), [""; 0]);
    assert_eq!(host.plugged(id(&db)), ["data"]);
    let now = w.store.get(web.id).await.unwrap();
    assert_eq!(now.state, ResourceState::Active);

    // A machine that starts has its disks, or does not start.
    w.ask_machine(&db, Ask::Stop).await;
    let more = w.disk("more", 2048, None).await;
    let calls = host.calls().len();
    host.fail("plug", HostrixError::Unavailable("busy".into()));
    let (db_now, now) = (w.store.get(db.id).await.unwrap(), w.now(&more).await.0);
    let attach = AskVolume::Attach(&db);
    let asked = w.compute.ask_volume("more-db", None, &now, None, attach);
    asked.await.unwrap();
    let start = w.compute.ask("start", None, &db_now, None, Ask::Start);
    start.await.unwrap();
    w.settle().await;
    assert_eq!(host.calls()[calls..], ["plug db"]);
    tokio::time::sleep(Duration::from_secs(3)).await;
    w.settle().await;
    assert_eq!(host.calls()[calls..], ["plug db", "plug db", "start db"]);
}

#[tokio::test]
async fn what_cannot_be_is_refused_at_once() {
    let w = World::new(1);
    let web = w.machine("web").await;
    let make = async |name: &str, size_mib: u64| {
        let new = NewVolume {
            name: name.to_owned(),
            size_mib,
            organization: None,
        };
        let made = w.compute.create_volume(name, None, new, None).await;
        made.unwrap_err().kind()
    };
    assert_eq!(make(&"a".repeat(21), 2048).await, ErrorKind::InvalidInput);
    assert_eq!(make("small", 1023).await, ErrorKind::InvalidInput);
    assert_eq!(make("large", 100_001).await, ErrorKind::LimitExceeded);

    // Of another organisation: it is not even said to be there.
    let new = NewVolume {
        name: "theirs".into(),
        size_mib: 2048,
        organization: Some(OrganizationId::new()),
    };
    let theirs = w.compute.create_volume("k", None, new, Some(&web)).await;
    assert_eq!(theirs.unwrap_err().kind(), ErrorKind::NotFound);

    for name in ["a", "b", "c", "d"] {
        w.disk(name, 1024, Some(&web)).await;
    }
    assert_eq!(w.hosts[0].plugged(id(&web)).len(), 4);
    let fifth = w.disk("e", 1024, None).await;
    let over = w.ask(&fifth, AskVolume::Attach(&web)).await.unwrap_err();
    assert_eq!(over.kind(), ErrorKind::LimitExceeded);

    // A provider of servers keeps none.
    let store = Arc::new(MemoryResources::new(Arc::new(ManualClock::default())));
    let paid = SimulatedHost::new(size(8000, 16_384, 100_000)).costly();
    let host: Arc<dyn Hypervisor> = Arc::new(paid);
    let compute = Compute::new(store, [("paid".to_owned(), host)], Catalog::default());
    let new = NewVolume {
        name: "data".into(),
        size_mib: 2048,
        organization: None,
    };
    let none = compute.create_volume("k", None, new, None).await;
    assert_eq!(none.unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn a_disk_stays_on_its_host_and_takes_its_room() {
    let w = World::new(2);
    let web = w.machine("web").await;
    let spec: MachineSpec = web.spec().unwrap();
    let home = spec.seen.host.unwrap();
    // The other one has more room left.
    let far = w.disk("far", 95_000, None).await;
    assert_ne!(w.now(&far).await.1.seen.host.as_ref(), Some(&home));
    let refused = w.ask(&far, AskVolume::Attach(&web)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Conflict, "{refused}");
    // With its machine, it is where the machine is.
    let near = w.disk("near", 50_000, Some(&web)).await;
    assert_eq!(w.now(&near).await.1.seen.host.as_ref(), Some(&home));

    // Neither has room for this one: it waits.
    let new = NewVolume {
        name: "late".into(),
        size_mib: 60_000,
        organization: None,
    };
    let late = w.compute.create_volume("late", None, new, None).await;
    let late = late.unwrap().resource;
    w.settle().await;
    let (now, spec) = w.now(&late).await;
    assert_eq!((now.state, spec.seen.host), (ResourceState::Pending, None));
    assert!(spec.seen.note.unwrap().contains("room"));
    // Nor for a larger one.
    w.ask(&near, AskVolume::Grow(95_000)).await.unwrap();
    let (now, spec) = w.now(&near).await;
    assert_eq!(now.state, ResourceState::Degraded);
    assert!(spec.seen.note.unwrap().contains("room"));
    w.ask(&far, AskVolume::Remove).await.unwrap();
    assert_eq!(w.now(&late).await.0.state, ResourceState::Active);
}

#[tokio::test(start_paused = true)]
async fn a_disk_that_is_lost_is_said_and_never_made_again_in_silence() {
    let w = World::new(1);
    let host = &w.hosts[0];
    let data = w.disk("data", 2048, None).await;
    host.wipe();
    w.settle().await;
    let (now, spec) = w.now(&data).await;
    assert_eq!(now.state, ResourceState::Failed);
    assert!(spec.seen.note.unwrap().contains("no longer"));
    assert!(host.volumes().await.unwrap().is_empty());
    w.ask(&data, AskVolume::Retry).await.unwrap();
    assert_eq!(w.now(&data).await.0.state, ResourceState::Active);

    // What fails for a while is tried again.
    host.fail("grow", HostrixError::Unavailable("busy".into()));
    w.ask(&data, AskVolume::Grow(3000)).await.unwrap();
    assert_eq!(w.now(&data).await.0.state, ResourceState::Degraded);
    tokio::time::sleep(Duration::from_secs(3)).await;
    w.settle().await;
    assert_eq!(w.now(&data).await.0.state, ResourceState::Active);
    assert_eq!(host.volumes().await.unwrap()[0].size_mib, 3000);
}

#[tokio::test]
async fn a_disk_goes_back_to_what_it_was() {
    let w = World::new(1);
    let host = &w.hosts[0];
    let web = w.machine("web").await;
    let data = w.disk("data", 2048, Some(&web)).await;
    w.compute.snapshot(&data, "before").await.unwrap();
    assert_eq!(w.compute.snapshots(&data).await.unwrap().len(), 1);
    assert!(w.compute.snapshots(&web).await.unwrap().is_empty());
    // The machine is not cut without being asked to.
    let runs = w.compute.restore(&data, "before").await.unwrap_err();
    assert_eq!(runs.kind(), ErrorKind::Conflict);
    let status = host.machines().await.unwrap();
    assert_eq!(status[0].state, MachineState::Running);
    w.ask(&data, AskVolume::Detach).await.unwrap();
    let data = w.now(&data).await.0;
    w.compute.restore(&data, "before").await.unwrap();
    w.compute.forget_snapshot(&data, "before").await.unwrap();
    assert!(w.compute.snapshots(&data).await.unwrap().is_empty());
}
