//! The machines, from what is asked to what the hosts have.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use hostrix_compute::catalog::Catalog;
use hostrix_compute::simulated::SimulatedHost;
use hostrix_compute::{Ask, Compute, NewMachine};
use hostrix_contracts::cloud::{
    Capacity, Checksum, Hypervisor, Image, MachineSpec, MachineState, Meter, NewResource,
    Operation, Power, Quota, Resource, ResourceKind, ResourceState, ResourceStore,
};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_testkit::MemoryResources;

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJq0dJ8bXb1V1k3o1qk0yQx0mD5m1h1uYw0bq2m1Zp3a me@laptop";

fn size(cpu_millis: u64, memory_mib: u64, disk_mib: u64) -> Capacity {
    Capacity {
        cpu_millis,
        memory_mib,
        disk_mib,
        gpus: 0,
    }
}

struct World {
    store: Arc<MemoryResources>,
    hosts: Vec<SimulatedHost>,
    compute: Compute,
}

/// Hosts named `host-1`, `host-2`…, giving each of `offers`.
fn world(offers: &[Capacity]) -> World {
    let store = Arc::new(MemoryResources::new(Arc::new(ManualClock::default())));
    let hosts: Vec<SimulatedHost> = offers.iter().map(|o| SimulatedHost::new(*o)).collect();
    let named = hosts.iter().enumerate().map(|(i, host)| {
        let host: Arc<dyn Hypervisor> = Arc::new(host.clone());
        (format!("host-{}", i + 1), host)
    });
    let compute = Compute::new(store.clone(), named, Catalog::default());
    World {
        store,
        hosts,
        compute,
    }
}

fn new(name: &str) -> NewMachine {
    NewMachine {
        name: name.to_owned(),
        image: "debian-13".to_owned(),
        capacity: size(1000, 1024, 10_240),
        keys: vec![KEY.to_owned()],
        ..NewMachine::default()
    }
}

impl World {
    async fn make(&self, new: NewMachine) -> Resource {
        let key = format!("make-{}", new.name);
        let made = self.compute.create(key, None, new).await.unwrap();
        assert_eq!(made.resource.state, ResourceState::Pending);
        made.resource
    }

    async fn now(&self, machine: &Resource) -> (Resource, MachineSpec) {
        let now = self.store.get(machine.id).await.unwrap();
        let spec = now.spec().unwrap();
        (now, spec)
    }

    async fn ask(&self, machine: &Resource, ask: Ask) -> Resource {
        let (now, _) = self.now(machine).await;
        let key = format!("ask-{}-{}", machine.name, now.version);
        let asked = self.compute.ask(key, None, &now, None, ask).await;
        asked.unwrap().resource
    }

    async fn settled(&self, machine: &Resource) -> (Resource, MachineSpec) {
        self.compute.settle().await.unwrap();
        self.now(machine).await
    }
}

fn id(machine: &Resource) -> InstanceId {
    InstanceId::from_uuid(*machine.id.as_uuid())
}

#[tokio::test]
async fn a_machine_lives_from_its_making_to_its_end() {
    let w = world(&[size(8000, 16_384, 100_000)]);
    let host = &w.hosts[0];
    let web = w.make(new("web")).await;
    let (now, spec) = w.settled(&web).await;
    assert_eq!(now.state, ResourceState::Active);
    assert!(spec.seen.running);
    assert_eq!(spec.seen.host.as_deref(), Some("host-1"));
    assert_eq!(spec.seen.ssh.as_deref(), Some("127.0.0.1:2201"));
    let plan = host.plan(id(&web)).unwrap();
    assert_eq!((plan.name.as_str(), plan.keys.len()), ("web", 1));
    assert_eq!(plan.image.user, "debian");

    // As it is asked to be: nothing is done, nothing is written.
    let (again, _) = w.settled(&web).await;
    assert_eq!(again.version, now.version);
    assert_eq!(host.calls(), ["prepare web", "start web"]);

    w.ask(&web, Ask::Restart).await;
    let (_, spec) = w.settled(&web).await;
    assert_eq!((spec.restarts, spec.seen.restarts), (1, 1));
    assert_eq!(host.calls()[2..], ["stop web", "start web"]);

    // Another size: it starts again with it.
    w.ask(&web, Ask::Resize(size(2000, 2048, 20_480))).await;
    let (now, spec) = w.settled(&web).await;
    assert_eq!(now.capacity.memory_mib, 2048);
    assert!(spec.seen.running);
    assert_eq!(host.calls()[4..], ["stop web", "resize web", "start web"]);

    w.ask(&web, Ask::Stop).await;
    let (now, spec) = w.settled(&web).await;
    assert_eq!(
        (now.state, spec.seen.running),
        (ResourceState::Active, false)
    );
    let (now, _) = w.now(&now).await;
    let refused = w.compute.ask("k", None, &now, None, Ask::Restart).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::Conflict);
    w.ask(&web, Ask::Start).await;
    assert!(w.settled(&web).await.1.seen.running);

    w.ask(&web, Ask::Remove).await;
    w.compute.settle().await.unwrap();
    assert!(w.compute.list(None).await.unwrap().is_empty());
    assert!(host.machines().await.unwrap().is_empty());
}

#[tokio::test]
async fn what_cannot_be_is_refused_at_once() {
    let w = world(&[size(4000, 8192, 50_000)]);
    let refused = async |change: &dyn Fn(&mut NewMachine)| {
        let mut asked = new("web");
        change(&mut asked);
        let error = w.compute.create("k", None, asked).await.unwrap_err();
        (error.kind(), error.to_string())
    };
    let (kind, _) = refused(&|m| m.image = "windows".into()).await;
    assert_eq!(kind, ErrorKind::NotFound);
    let (_, why) = refused(&|m| m.capacity.memory_mib = 64).await;
    assert!(why.contains("256 MiB of memory"), "{why}");
    let (kind, why) = refused(&|m| m.capacity.memory_mib = 9000).await;
    assert_eq!(kind, ErrorKind::LimitExceeded);
    assert!(why.contains("8192 MiB"), "{why}");
    let (_, why) = refused(&|m| m.keys = vec!["command=\"x\" ssh-ed25519 AAAA".into()]).await;
    assert!(why.contains("not a public SSH key"), "{why}");
    let (_, why) = refused(&|m| m.keys = vec![format!("{KEY}\nssh-rsa AAAA")]).await;
    assert!(why.contains("not a public SSH key"), "{why}");
    let (_, why) = refused(&|m| m.setup = "echo hello".into()).await;
    assert!(why.contains("#cloud-config"), "{why}");
    let (_, why) = refused(&|m| m.name = "My Web".into()).await;
    assert!(why.contains("not a valid instance name"), "{why}");
    assert!(w.compute.list(None).await.unwrap().is_empty());

    // Sent twice, it is made once.
    let web = w.make(new("web")).await;
    let twice = w
        .compute
        .create("make-web", None, new("web"))
        .await
        .unwrap();
    assert!(twice.again);
    assert_eq!(twice.resource.id, web.id);
    // A disk only grows; what is decided on an old state is refused.
    let (now, _) = w.settled(&web).await;
    let smaller = Ask::Resize(size(1000, 1024, 5000));
    let error = w.compute.ask("a", None, &now, None, smaller).await;
    assert!(error.unwrap_err().to_string().contains("only grows"));
    let late = w.compute.ask("b", None, &now, Some(1), Ask::Stop).await;
    assert_eq!(late.unwrap_err().kind(), ErrorKind::Conflict);
}

#[tokio::test]
async fn an_organisation_stays_within_its_quota() {
    let w = world(&[size(64_000, 65_536, 1_000_000)]);
    let org = OrganizationId::new();
    let quota = Quota::default()
        .limit(Meter::Instances, 2)
        .limit(Meter::MemoryMib, 3000);
    let quota = NewResource::new(ResourceKind::ResourceQuota, "quota")
        .of(org)
        .spec(&quota)
        .unwrap();
    let quota = Operation::create("quota", quota);
    w.store.apply(&quota).await.unwrap();
    let theirs = |name: &str| NewMachine {
        organization: Some(org),
        ..new(name)
    };
    let one = w.make(theirs("one")).await;
    let (one, _) = w.settled(&one).await;
    let more = Ask::Resize(size(1000, 4096, 10_240));
    let over = w.compute.ask("more", None, &one, None, more).await;
    assert_eq!(over.unwrap_err().kind(), ErrorKind::LimitExceeded);
    w.make(theirs("two")).await;
    let third = w.compute.create("three", None, theirs("three")).await;
    assert_eq!(third.unwrap_err().kind(), ErrorKind::LimitExceeded);
    // Those of the others are not theirs.
    w.make(new("ours")).await;
    assert_eq!(w.compute.list(Some(org)).await.unwrap().len(), 2);
    // One removed gives its place back, once it is gone.
    w.ask(&one, Ask::Remove).await;
    w.compute.settle().await.unwrap();
    w.make(theirs("three")).await;
}

#[tokio::test]
async fn machines_are_shared_between_the_hosts_and_wait_for_room() {
    let small = size(4000, 3000, 100_000);
    let w = world(&[small, small]);
    let mut all = Vec::new();
    for name in ["a", "b", "c", "d", "e"] {
        all.push(w.make(new(name)).await);
    }
    w.compute.settle().await.unwrap();
    let mut on = [0, 0];
    for machine in &all[..4] {
        let (_, spec) = w.now(machine).await;
        let first = spec.seen.host.as_deref() == Some("host-1");
        on[usize::from(first)] += 1;
    }
    assert_eq!(on, [2, 2]);
    let (last, spec) = w.now(&all[4]).await;
    assert_eq!(last.state, ResourceState::Pending);
    assert!(spec.seen.note.unwrap().contains("no host has room"));

    // Larger than what is left beside it: it waits, and still runs.
    w.ask(&all[0], Ask::Resize(size(1000, 2048, 10_240))).await;
    let (_, spec) = w.settled(&all[0]).await;
    assert!(spec.seen.running && !spec.seen.down);
    assert_ne!(spec.seen.given.unwrap(), size(1000, 2048, 10_240));
    assert!(spec.seen.note.unwrap().contains("no room for its new size"));
    let host = spec.seen.host.unwrap();
    let beside = async |w: &World| {
        for machine in &all[1..4] {
            if w.now(machine).await.1.seen.host.as_ref() == Some(&host) {
                return machine.clone();
            }
        }
        panic!("nothing is beside it");
    };
    let beside = beside(&w).await;
    w.ask(&beside, Ask::Remove).await;
    w.compute.settle().await.unwrap();
    let (now, spec) = w.settled(&all[0]).await;
    assert_eq!((now.state, spec.seen.note), (ResourceState::Active, None));
    assert_eq!(spec.seen.given, None);
    // No room yet for the last one: the larger took it.
    assert_eq!(w.now(&all[4]).await.0.state, ResourceState::Pending);
    w.ask(&all[0], Ask::Remove).await;
    w.compute.settle().await.unwrap();
    assert_eq!(w.settled(&all[4]).await.0.state, ResourceState::Active);
}

#[tokio::test(start_paused = true)]
async fn what_fails_is_tried_again_later_and_later() {
    let w = world(&[size(8000, 16_384, 100_000)]);
    let host = &w.hosts[0];
    for _ in 0..2 {
        host.fail("prepare", HostrixError::Unavailable("the image".into()));
    }
    let web = w.make(new("web")).await;
    let (now, spec) = w.settled(&web).await;
    assert_eq!(now.state, ResourceState::Pending);
    assert!(spec.seen.note.unwrap().contains("the image"));
    // Not at once.
    w.compute.settle().await.unwrap();
    assert_eq!(host.calls().len(), 1);
    tokio::time::advance(Duration::from_secs(3)).await;
    w.compute.settle().await.unwrap();
    assert_eq!(host.calls().len(), 2);
    tokio::time::advance(Duration::from_secs(3)).await;
    w.compute.settle().await.unwrap();
    assert_eq!(host.calls().len(), 2, "twice as long");
    tokio::time::advance(Duration::from_secs(3)).await;
    let (now, spec) = w.settled(&web).await;
    assert_eq!((now.state, spec.seen.note), (ResourceState::Active, None));

    // What would fail the same way is not tried again by itself.
    host.fail("prepare", HostrixError::invalid("its checksum is wrong"));
    let bad = w.make(new("bad")).await;
    let (now, spec) = w.settled(&bad).await;
    assert_eq!(now.state, ResourceState::Failed);
    assert!(spec.seen.note.unwrap().contains("checksum"));
    let start = w.compute.ask("s", None, &now, None, Ask::Start).await;
    assert_eq!(start.unwrap_err().kind(), ErrorKind::Conflict);
    w.ask(&bad, Ask::Retry).await;
    assert_eq!(w.settled(&bad).await.0.state, ResourceState::Active);
}

#[tokio::test(start_paused = true)]
async fn what_happens_to_a_host_is_told_and_mended() {
    let w = world(&[size(8000, 16_384, 100_000)]);
    let host = &w.hosts[0];
    let web = w.make(new("web")).await;
    w.compute.settle().await.unwrap();

    // The host started again: so does the machine.
    host.reboot();
    assert!(w.settled(&web).await.1.seen.running);
    assert_eq!(host.calls().last().unwrap(), "start web");

    // It crashed: started again, and said.
    host.becomes(id(&web), MachineState::Crashed("out of memory".into()));
    let (now, spec) = w.settled(&web).await;
    assert_eq!(now.state, ResourceState::Degraded);
    assert!(spec.seen.running && spec.seen.note.unwrap().contains("out of memory"));
    tokio::time::advance(Duration::from_secs(5)).await;
    assert_eq!(w.settled(&web).await.0.state, ResourceState::Active);

    // Turned off from inside: it stays off, until it is started.
    host.becomes(id(&web), MachineState::TurnedOff);
    let (_, spec) = w.settled(&web).await;
    assert_eq!((spec.power, spec.seen.running), (Power::Off, false));
    let (_, spec) = w.settled(&web).await;
    assert_eq!(spec.seen.note.as_deref(), Some("turned off from inside"));
    w.ask(&web, Ask::Start).await;
    let (_, spec) = w.settled(&web).await;
    assert!(spec.seen.running && spec.seen.note.is_none());

    // It does not answer: nobody knows, nothing is done.
    let calls = host.calls().len();
    host.fail("machines", HostrixError::Unavailable("no answer".into()));
    let (now, spec) = w.settled(&web).await;
    assert_eq!(now.state, ResourceState::Unreachable);
    assert!(spec.seen.note.unwrap().contains("no answer"));
    assert_eq!(host.calls().len(), calls);
    assert_eq!(w.settled(&web).await.0.state, ResourceState::Active);

    // Its disk is gone: it is said, not made again, empty.
    host.wipe();
    let (now, spec) = w.settled(&web).await;
    assert_eq!(now.state, ResourceState::Failed);
    assert!(spec.seen.note.unwrap().contains("no longer on its host"));
    w.compute.settle().await.unwrap();
    assert!(host.machines().await.unwrap().is_empty());

    // Another control plane, without this host: it touches nothing.
    w.ask(&web, Ask::Retry).await;
    w.compute.settle().await.unwrap();
    let elsewhere = Compute::new(w.store.clone(), [], Catalog::default());
    elsewhere.settle().await.unwrap();
    let (now, spec) = w.now(&web).await;
    assert_eq!(now.state, ResourceState::Unreachable);
    assert!(spec.seen.note.unwrap().contains("not one of the hosts"));
}

#[tokio::test(start_paused = true)]
async fn what_is_slow_holds_nothing_back() {
    let w = world(&[size(8000, 16_384, 100_000)]);
    let host = &w.hosts[0];
    host.slow(Duration::from_secs(60));
    let web = w.make(new("web")).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(w.compute.clone().run(stopped));
    tokio::time::sleep(Duration::from_secs(10)).await;
    // The first is still being made: the second begins, and the first is
    // asked something else, done as soon as it can be.
    host.slow(Duration::ZERO);
    let quick = w.make(new("quick")).await;
    w.ask(&web, Ask::Remove).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(w.now(&quick).await.0.state, ResourceState::Active);
    assert_eq!(w.now(&web).await.0.state, ResourceState::Deleting);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(w.compute.list(None).await.unwrap().len(), 1);
    // Nothing is asked for: nothing turns in circles.
    let (before, _) = w.now(&quick).await;
    let calls = host.calls().len();
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(w.now(&quick).await.0.version, before.version);
    assert_eq!(host.calls().len(), calls);
    stop.send_replace(true);
    running.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_disk_goes_back_to_what_it_was_and_its_console_is_read() {
    let w = world(&[size(8000, 16_384, 100_000)]);
    let host = &w.hosts[0];
    let web = w.make(new("web")).await;
    let early = w.compute.snapshot(&web, "early").await.unwrap_err();
    assert_eq!(early.kind(), ErrorKind::Conflict, "{early}");
    let (web, _) = w.settled(&web).await;
    w.compute.snapshot(&web, "before").await.unwrap();
    let twice = w.compute.snapshot(&web, "before").await.unwrap_err();
    assert_eq!(twice.kind(), ErrorKind::Conflict);
    for wrong in ["", "1", "Before", "a b", "-a", &"a".repeat(41)] {
        let error = w.compute.snapshot(&web, wrong).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{wrong}");
    }
    let calls = host.calls().len();
    let unknown = w.compute.restore(&web, "after").await.unwrap_err();
    assert_eq!(unknown.kind(), ErrorKind::NotFound);
    assert_eq!(host.calls().len(), calls, "it is not cut for nothing");
    w.compute.restore(&web, "before").await.unwrap();
    assert_eq!(
        host.calls()[calls..],
        ["stop web", "restore web", "start web"]
    );
    // One that is stopped stays so.
    w.ask(&web, Ask::Stop).await;
    w.settled(&web).await;
    w.compute.restore(&web, "before").await.unwrap();
    assert_eq!(host.calls().last().unwrap(), "restore web");
    for name in ["b", "c", "d", "e"] {
        w.compute.snapshot(&web, name).await.unwrap();
    }
    let over = w.compute.snapshot(&web, "f").await.unwrap_err();
    assert_eq!(over.kind(), ErrorKind::LimitExceeded);
    w.compute.forget_snapshot(&web, "b").await.unwrap();
    assert_eq!(w.compute.snapshots(&web).await.unwrap().len(), 4);

    host.says(id(&web), "\u{1b}[32mlogin\u{1b}[0m: \u{1b}[");
    let (text, next) = w.compute.console(&web, 0).await.unwrap();
    assert_eq!((text.as_str(), next), ("login: ", 16));
    w.compute.type_in(&web, "0mroot\n").await.unwrap();
    let (text, next) = w.compute.console(&web, next).await.unwrap();
    assert_eq!(text, "root\n");
    // Nothing new: it answers all the same, in a while.
    let began = tokio::time::Instant::now();
    assert_eq!(w.compute.console(&web, next).await.unwrap().0, "");
    assert!(began.elapsed() >= Duration::from_secs(10));
    // Another one, as after hostrixd started again: from its beginning.
    assert!(
        w.compute
            .console(&web, 9999)
            .await
            .unwrap()
            .0
            .starts_with("login")
    );
}

#[test]
fn the_catalogue_takes_what_can_be_proved() {
    let all = Catalog::default();
    assert!(all.all().len() >= 14);
    for image in all.all() {
        // What is built in passes what is asked of the others.
        all.clone().with(image.clone()).unwrap();
        assert!(!image.url.contains("{}"), "{}", image.url);
    }
    let debian = all.find("debian-13", "aarch64").unwrap();
    assert!(debian.url.ends_with("genericcloud-arm64.qcow2"));
    assert!(all.find("arch", "aarch64").is_err());
    let mine = Image {
        name: "mine".into(),
        checksum: Checksum::Sha256("a".repeat(64)),
        url: "http://10.0.0.5/mine.qcow2".into(),
        ..debian.clone()
    };
    let with = all.clone().with(mine.clone()).unwrap();
    assert_eq!(with.named("mine").count(), 1);
    let refused = |image: Image| all.clone().with(image).unwrap_err().to_string();
    let short = Checksum::Sha256("abc".into());
    assert!(
        refused(Image {
            checksum: short,
            ..mine.clone()
        })
        .contains("SHA-256")
    );
    let plain = Checksum::Listed("http://10.0.0.5/SUMS".into());
    assert!(
        refused(Image {
            checksum: plain,
            ..mine.clone()
        })
        .contains("https")
    );
    assert!(
        refused(Image {
            url: "file:///etc/shadow".into(),
            ..mine
        })
        .contains("http")
    );
}
