//! The databases, on a server that is not there.
#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use common::World;
use hostrix_contracts::cloud::{
    Capacity, Change, CopySource as _, DatabaseArrived, DatabaseHost, DatabasePlan, DatabaseState,
    DatabaseUse, Engine, Operation, ResourceId, ResourceKind, ResourceState, ResourceStore as _,
};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_databases::simulated::SimulatedServer;
use hostrix_databases::{Ask, NewDatabase};
use hostrix_network::{Network, ServicePorts};

fn server() -> SimulatedServer {
    SimulatedServer::new(Capacity {
        cpu_millis: 4000,
        memory_mib: 2048,
        disk_mib: 10_000,
        gpus: 0,
    })
}

async fn world(dir: &tempfile::TempDir, server: &SimulatedServer) -> World {
    World::new(dir.path(), Arc::new(server.clone()), None).await
}

#[tokio::test(start_paused = true)]
async fn an_application_is_given_a_database_and_keeps_it_through_a_new_password() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("shop-db", Engine::Postgresql).await;
    let (one, _) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Pending);
    world.databases.settle().await.unwrap();
    let (one, spec) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Active);
    assert!(spec.seen.ready);
    assert_eq!(spec.seen.version.as_deref(), Some("18.7"));

    // Given: its address is a secret of the application, for what runs.
    let shop = world.app("shop").await;
    let give = Ask::Give(shop, "DATABASE_URL".into());
    world.ask(id, give).await.unwrap();
    world.databases.settle().await.unwrap();
    let address = world.secret(shop, "DATABASE_URL").await.unwrap();
    let password = server.password(id).unwrap();
    assert_eq!(
        address,
        format!("postgresql://shop_db:{password}@server.hostrix.internal:43001/shop_db")
    );
    let build = hostrix_secrets::Stage::Build;
    let given = world.vault.give(shop, "production", build).await.unwrap();
    assert!(given.values.is_empty(), "not to a build");
    assert!(world.alerts.restarted().is_empty());

    // What it prints of it is hidden, whatever the server is called there.
    let run = hostrix_secrets::Stage::Run;
    world.vault.give(shop, "production", run).await.unwrap();
    let printed = address.replace("server.hostrix.internal", "127.0.0.1");
    let hidden = world.masks.mask(shop, &printed).into_owned();
    assert!(!hidden.contains(&password), "{hidden}");

    // Another password: the application has it, and starts again with it.
    world.ask(id, Ask::NewPassword).await.unwrap();
    world.databases.settle().await.unwrap();
    let other = server.password(id).unwrap();
    assert_ne!(other, password);
    let address = world.secret(shop, "DATABASE_URL").await.unwrap();
    assert!(address.contains(&other));
    assert_eq!(world.alerts.restarted(), [shop]);
    world.databases.settle().await.unwrap();
    assert!(world.alerts.restarted().is_empty(), "once");

    // What an application has already is not written over.
    let blog = world.app("blog").await;
    let own = hostrix_core::secret::Secret::new("mine".to_owned());
    world
        .vault
        .set(blog, "DATABASE_URL", &own, None)
        .await
        .unwrap();
    let give = Ask::Give(blog, "DATABASE_URL".into());
    let refused = world.ask(id, give).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Conflict);

    // It does not go while it is given; taken back, the secret goes.
    assert!(world.ask(id, Ask::Remove).await.is_err());
    world.ask(id, Ask::TakeBack(shop)).await.unwrap();
    world.databases.settle().await.unwrap();
    assert!(world.secret(shop, "DATABASE_URL").await.is_none());
    world.ask(id, Ask::Remove).await.unwrap();
    world.databases.settle().await.unwrap();
    assert!(world.databases.list(None).await.unwrap().is_empty());
    assert!(server.password(id).is_none());
}

#[tokio::test(start_paused = true)]
async fn it_is_started_again_resized_stopped_and_its_loss_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("cache", Engine::Valkey).await;
    world.databases.settle().await.unwrap();
    assert_eq!(server.starts(), 1);
    world.databases.settle().await.unwrap();
    assert_eq!(server.starts(), 1, "nothing to do");

    server.crash(id, "code 1: out of memory");
    world.databases.settle().await.unwrap();
    assert_eq!(server.starts(), 2);
    let (one, spec) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Degraded);
    assert!(spec.seen.note.unwrap().contains("out of memory"));
    assert_eq!(world.alerts.take().len(), 1);
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    world.databases.settle().await.unwrap();
    let (one, _) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Active);
    assert_eq!(world.alerts.take(), ["the database cache runs again"]);

    world.ask(id, Ask::Restart).await.unwrap();
    world.databases.settle().await.unwrap();
    assert_eq!(server.starts(), 3);
    let more = Capacity {
        memory_mib: 1024,
        ..one.capacity
    };
    world.ask(id, Ask::Resize(more)).await.unwrap();
    world.databases.settle().await.unwrap();
    assert_eq!(server.starts(), 4);
    let small = Capacity {
        memory_mib: 32,
        ..more
    };
    assert!(world.ask(id, Ask::Resize(small)).await.is_err());

    world.ask(id, Ask::Stop).await.unwrap();
    world.databases.settle().await.unwrap();
    let (one, spec) = world.get(id).await;
    assert_eq!((one.state, spec.seen.ready), (ResourceState::Active, false));
    assert!(world.ask(id, Ask::Restart).await.is_err());
    world.ask(id, Ask::Start).await.unwrap();
    world.databases.settle().await.unwrap();
    assert_eq!(server.starts(), 5);
    assert!(world.alerts.take().is_empty(), "stopped on purpose");

    // Away, then back; its data gone, nothing empty takes its place.
    server.away(Some("the engine does not answer"));
    world.databases.settle().await.unwrap();
    let (one, _) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Unreachable);
    server.away(None);
    world.databases.settle().await.unwrap();
    assert_eq!(world.get(id).await.0.state, ResourceState::Active);
    server.lose(id);
    world.databases.settle().await.unwrap();
    let (one, spec) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Failed);
    assert!(spec.seen.note.unwrap().contains("no longer on its server"));
    assert_eq!(server.starts(), 5);
    assert_eq!(world.alerts.take().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn what_each_takes_is_kept_and_what_fills_up_is_said_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("shop", Engine::Mariadb).await;
    world.databases.settle().await.unwrap();
    let used = |mib: u64, connections| DatabaseUse {
        disk_bytes: mib << 20,
        connections: Some(connections),
        max_connections: Some(100),
        ..DatabaseUse::default()
    };
    server.takes(id, used(2000, 95));
    world.databases.look().await;
    world.databases.look().await;
    let said = world.alerts.take();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("97 % of the disk"));
    server.takes(id, used(100, 5));
    world.databases.look().await;
    assert_eq!(world.alerts.take().len(), 2);
    let history = world.databases.history(id);
    let took: Vec<u64> = history.iter().map(|used| used.disk_bytes >> 20).collect();
    assert_eq!(took, [2000, 2000, 100]);
}

#[tokio::test(start_paused = true)]
async fn a_server_gives_no_more_than_it_has() {
    let dir = tempfile::tempdir().unwrap();
    let world = world(&dir, &server()).await;
    world.make("one", Engine::Postgresql).await;
    world.make("two", Engine::Postgresql).await;
    let three = world.make("three", Engine::Postgresql).await;
    world.databases.settle().await.unwrap();
    let (one, spec) = world.get(three).await;
    assert_eq!(one.state, ResourceState::Pending);
    assert!(spec.seen.note.unwrap().contains("it waits"));
    let huge = NewDatabase {
        organization: world.organization,
        name: "huge".into(),
        engine: Engine::Mysql,
        version: Some("8.4".into()),
        capacity: Capacity {
            memory_mib: 1 << 20,
            ..one.capacity
        },
    };
    let refused = world.databases.create("huge", None, huge).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::LimitExceeded);
}

#[tokio::test]
async fn only_those_it_was_given_to_reach_it() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ServicePorts::in_memory(32_400..=32_420);
    let network = Network::new(ports, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]).restricted(None);
    let server = server();
    let host = Arc::new(server.clone());
    let world = World::new(dir.path(), host, Some(network.clone())).await;
    let id = world.make("shop-db", Engine::Postgresql).await;
    let (shop, blog) = (world.app("shop").await, world.app("blog").await);
    world.databases.settle().await.unwrap();
    let give = Ask::Give(shop, "DATABASE_URL".into());
    world.ask(id, give).await.unwrap();
    world.databases.settle().await.unwrap();
    let as_app = AppId::from_uuid(*id.as_uuid());
    assert!(network.reaches(shop, as_app));
    assert!(!network.reaches(blog, as_app));
    assert!(!network.reaches(as_app, shop), "it reaches nothing itself");
    // Its address is a secret, not one more variable.
    assert!(network.env_for(shop, false).is_empty());
    let port = network.port(as_app).unwrap();
    let address = world.secret(shop, "DATABASE_URL").await.unwrap();
    assert!(address.contains(&format!(":{port}/")));
    world.ask(id, Ask::TakeBack(shop)).await.unwrap();
    world.databases.settle().await.unwrap();
    assert!(!network.reaches(shop, as_app));
}

#[tokio::test(start_paused = true)]
async fn a_database_takes_what_another_holds() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("shop-db", Engine::Postgresql).await;
    let address = "postgres://u:hidden@db.example.com/old";
    let import = |address: &str| Ask::Import(Secret::new(address.to_owned()));
    let early = world.ask(id, import(address)).await.unwrap_err();
    assert!(early.to_string().contains("does not answer yet"));
    world.databases.settle().await.unwrap();

    // Nobody there: it is said, once.
    world.ask(id, import(address)).await.unwrap();
    let twice = world.ask(id, import(address)).await.unwrap_err();
    assert_eq!(twice.kind(), ErrorKind::Conflict);
    world.databases.settle().await.unwrap();
    world.databases.settle().await.unwrap();
    let imported = async || world.get(id).await.1.seen.imported.unwrap();
    assert!(imported().await.error.unwrap().contains("nobody answers"));

    // HOSTRIX stopped before: the address is no longer known.
    let (one, mut spec) = world.get(id).await;
    spec.imports += 1;
    let change = Change::Update {
        id,
        expect: Some(one.version),
        spec: Some(serde_json::to_value(&spec).unwrap()),
        capacity: None,
    };
    let resources = world.stores.resources();
    resources
        .apply(&Operation::new("again", change))
        .await
        .unwrap();
    world.databases.settle().await.unwrap();
    assert!(imported().await.error.unwrap().contains("ask again"));

    let holds = DatabaseArrived {
        tables: 12,
        left_out: vec!["vector".into()],
    };
    server.elsewhere(address, holds.clone());
    world.ask(id, import(address)).await.unwrap();
    world.databases.settle().await.unwrap();
    let done = imported().await;
    assert_eq!((done.error, done.arrived), (None, holds));
    assert_eq!(done.from, "db.example.com/old");
    let (one, spec) = world.get(id).await;
    assert_eq!((one.state, spec.seen.ready), (ResourceState::Active, true));
    let said = world.alerts.take();
    assert_eq!(said.len(), 3, "{said:?}");
    let all = format!("{said:?}{}", serde_json::to_string(&spec).unwrap());
    assert!(said[2].contains("12 table(s)") && !all.contains("hidden"));

    let cache = world.make("cache", Engine::Valkey).await;
    world.databases.settle().await.unwrap();
    assert!(world.ask(cache, import("redis://h/0")).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_copy_holds_what_the_other_held() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("shop-db", Engine::Postgresql).await;
    let copy = async |key: &str, id, name: &str| {
        let source = world.get(id).await.0;
        let made = world.databases.copy(key, None, &source, name.into());
        made.await.map(|made| made.resource.id)
    };
    let early = copy("a", id, "early").await.unwrap_err();
    assert!(early.to_string().contains("does not answer"), "{early}");
    world.databases.settle().await.unwrap();
    let address = "postgres://u:p@db.example.com/old";
    let holds = DatabaseArrived {
        tables: 7,
        left_out: Vec::new(),
    };
    server.elsewhere(address, holds.clone());
    let from = Ask::Import(Secret::new(address.to_owned()));
    world.ask(id, from).await.unwrap();
    world.databases.settle().await.unwrap();

    let twin = copy("b", id, "staging-db").await.unwrap();
    world.databases.settle().await.unwrap();
    let ((one, spec), (source, of)) = (world.get(twin).await, world.get(id).await);
    let done = spec.seen.imported.clone().unwrap();
    assert_eq!((done.error, done.arrived), (None, holds));
    assert_eq!((done.from.as_str(), spec.seen.imports), ("shop-db", 1));
    assert_eq!(
        (one.capacity, &spec.version),
        (source.capacity, &of.version)
    );
    assert_eq!(spec.seen.host, of.seen.host);

    // For one environment alone: production keeps its own.
    let shop = world.app("shop").await;
    let give = |name: &str| Ask::Give(shop, name.to_owned());
    world.ask(id, give("DATABASE_URL")).await.unwrap();
    world.ask(twin, give("DATABASE_URL@staging")).await.unwrap();
    assert!(world.ask(twin, give("DATABASE_URL@")).await.is_err());
    world.databases.settle().await.unwrap();
    let theirs = world.secret(shop, "DATABASE_URL").await.unwrap();
    let mine = world.secret(shop, "DATABASE_URL@staging").await.unwrap();
    assert!(
        theirs.contains("shop") && mine.contains("staging"),
        "{mine}"
    );

    // The name is taken; and what a cache keeps is not copied.
    assert!(copy("c", id, "staging-db").await.is_err());
    let cache = world.make("cache", Engine::Valkey).await;
    world.databases.settle().await.unwrap();
    let error = copy("d", cache, "other").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[tokio::test(start_paused = true)]
async fn all_a_database_holds_is_taken_away() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("shop-db", Engine::Postgresql).await;
    let one = world.get(id).await.0;
    let early = world.databases.export(&one).unwrap_err();
    assert_eq!(early.kind(), ErrorKind::Conflict);
    world.databases.settle().await.unwrap();
    let one = world.get(id).await.0;
    assert!(world.databases.export_of(id).is_none());
    assert_eq!(world.databases.export(&one).unwrap().done, None);
    assert_eq!(
        world.databases.export(&one).unwrap_err().kind(),
        ErrorKind::Conflict
    );
    let done = async || loop {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        if let Some(done) = world.databases.export_of(id).unwrap().done {
            break done;
        }
    };
    let bytes = done().await.unwrap();
    let mut file = Vec::new();
    while (file.len() as u64) < bytes {
        let part = world.databases.exported(&one, file.len() as u64).await;
        file.extend(part.unwrap());
    }
    assert!(file.starts_with(b"all of ") && file.len() > 700);
    let end = world.databases.exported(&one, bytes).await.unwrap();
    assert!(end.is_empty());
    let name = hostrix_databases::Databases::export_name(&one).unwrap();
    assert_eq!(name, "shop-db.sql.gz");

    // The one before is replaced, even by none.
    server.away(Some("on fire"));
    world.databases.export(&one).unwrap();
    assert!(done().await.unwrap_err().contains("on fire"));
}

#[tokio::test(start_paused = true)]
async fn a_database_is_backed_up_and_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world.make("shop-db", Engine::Mysql).await;
    // Nothing to go back to before it is there.
    assert!(world.ask(id, Ask::Restore(None)).await.is_err());
    world.databases.settle().await.unwrap();
    world.databases.back_up().await;
    let kept = async || {
        let (one, _) = world.get(id).await;
        world.databases.backups(&one).await.unwrap()
    };
    let first = kept().await.bases.len();
    assert!(first >= 1);
    world.ask(id, Ask::BackUp).await.unwrap();
    world.databases.back_up().await;
    world.databases.back_up().await;
    assert_eq!(kept().await.bases.len(), first + 1, "once each time asked");

    let now = chrono::Utc::now();
    let day = chrono::Duration::days(1);
    for never in [now - day, now + day] {
        let refused = world.ask(id, Ask::Restore(Some(never))).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Conflict);
    }
    world.ask(id, Ask::Restore(Some(now))).await.unwrap();
    world.databases.settle().await.unwrap();
    world.databases.settle().await.unwrap();
    assert_eq!(server.restored(id), [Some(now)], "once");
    let (one, spec) = world.get(id).await;
    assert_eq!((one.state, spec.seen.ready), (ResourceState::Active, true));
    let restored = spec.seen.restored.unwrap();
    assert_eq!((restored.to, restored.error), (Some(now), None));
    let said = world.alerts.take();
    assert!(said.iter().any(|s| s.contains("is again as it was")));

    // Lost with its server, it comes back from its copy elsewhere.
    let copy = tempfile::tempdir().unwrap();
    assert_eq!(world.databases.to_copy().await.unwrap().len(), 1);
    world.databases.take(&one, copy.path()).await.unwrap();
    server.lose(id);
    world.databases.settle().await.unwrap();
    let (one, _) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Failed);
    world.databases.put_back(&one, copy.path()).await.unwrap();
    world.databases.settle().await.unwrap();
    let (one, spec) = world.get(id).await;
    assert_eq!((one.state, spec.seen.ready), (ResourceState::Active, true));

    // What is not backed up is said once, and once it is again.
    world.alerts.take();
    server.away(Some("no room left"));
    world.databases.back_up().await;
    world.databases.back_up().await;
    let why = world.get(id).await.1.seen.unsaved.unwrap();
    assert!(why.contains("no room left"));
    server.away(None);
    world.databases.back_up().await;
    assert_eq!(world.get(id).await.1.seen.unsaved, None);
    assert_eq!(world.alerts.take().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_database_goes_to_a_later_version_or_stays_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let server = server();
    let world = world(&dir, &server).await;
    let id = world
        .make_at("shop-db", Engine::Postgresql, Some("17.11"))
        .await;
    world.databases.settle().await.unwrap();
    let to = |version: &str| Ask::Update(Some(version.to_owned()));
    for never in ["17.11", "16", "17.x"] {
        assert!(world.ask(id, to(never)).await.is_err(), "{never}");
    }
    let version = async || {
        let (_, spec) = world.get(id).await;
        assert!(spec.seen.ready);
        assert_eq!(spec.seen.version.as_ref(), Some(&spec.version));
        spec.version
    };
    // Without saying which: the newest of its own series.
    world.ask(id, Ask::Update(None)).await.unwrap();
    world.databases.settle().await.unwrap();
    world.databases.settle().await.unwrap();
    assert_eq!(version().await, "17.12");
    let (one, spec) = world.get(id).await;
    let updated = spec.seen.updated.unwrap();
    assert_eq!(
        (updated.from.as_str(), updated.to.as_str(), updated.error),
        ("17.11", "17.12", None)
    );
    let kept = world.databases.backups(&one).await.unwrap();
    assert!(!kept.bases.is_empty(), "copied before");

    // One that does not start: said once, not tried again by itself.
    server.breaks("18.7");
    world.alerts.take();
    world.ask(id, to("18")).await.unwrap();
    for _ in 0..3 {
        world.databases.settle().await.unwrap();
    }
    assert_eq!(version().await, "17.12");
    let error = world.get(id).await.1.seen.updated.unwrap().error;
    assert!(error.unwrap().contains("does not start"));
    let said = world.alerts.take();
    assert_eq!(said.len(), 1, "{said:?}");
    world.ask(id, to("19")).await.unwrap();
    world.databases.settle().await.unwrap();
    assert_eq!(version().await, "19.0");
    world.ask(id, Ask::Stop).await.unwrap();
    world.databases.settle().await.unwrap();
    assert!(world.ask(id, to("19.1")).await.is_err(), "it is stopped");
}

/// A server, two nodes, and a database on the server.
async fn followed(
    dir: &tempfile::TempDir,
    count: u32,
) -> (World, ResourceId, SimulatedServer, [SimulatedServer; 2]) {
    let (here, one, two) = (server(), server(), server());
    let nodes = common::Nodes::default();
    for (name, node) in [("one", &one), ("two", &two)] {
        let node: Arc<dyn DatabaseHost> = Arc::new(node.clone());
        nodes.0.lock().unwrap().insert(name.to_owned(), node);
    }
    let host = Arc::new(here.clone());
    let world = World::with(dir.path(), host, None, Some(Arc::new(nodes))).await;
    let id = world.make("shop-db", Engine::Postgresql).await;
    world.databases.settle().await.unwrap();
    world.ask(id, Ask::Standbys(count)).await.unwrap();
    rounds(&world, 3).await;
    world.alerts.take();
    (world, id, here, [one, two])
}

async fn rounds(world: &World, count: u32) {
    for _ in 0..count {
        world.databases.settle().await.unwrap();
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_copy_takes_the_place_of_one_lost_with_its_server() {
    let dir = tempfile::tempdir().unwrap();
    let (world, id, here, [one, two]) = followed(&dir, 1).await;
    let (_, spec) = world.get(id).await;
    assert_eq!(spec.seen.host.as_deref(), Some("server"), "made here");
    let standby = &spec.seen.standbys["one"];
    assert!(standby.follows.whole && standby.at.is_some(), "{standby:?}");
    assert_eq!(one.sources(id).len(), 1, "copied once");
    assert!(two.has(id).is_none());
    let shop = world.app("shop").await;
    world
        .ask(id, Ask::Give(shop, "DATABASE_URL".into()))
        .await
        .unwrap();
    rounds(&world, 1).await;

    // For a moment: nothing changes.
    here.away(Some("cut off"));
    rounds(&world, 3).await;
    here.away(None);
    rounds(&world, 1).await;
    let (_, spec) = world.get(id).await;
    assert_eq!(spec.seen.host.as_deref(), Some("server"));
    assert!(spec.seen.ready && spec.seen.switched.is_none());

    // For longer: its copy takes its place, at an address given again.
    world.alerts.take();
    here.away(Some("on fire"));
    one.behind(None);
    rounds(&world, 10).await;
    let (now, spec) = world.get(id).await;
    assert_eq!(spec.seen.host.as_deref(), Some("one"));
    assert_eq!(now.state, ResourceState::Active);
    assert!(spec.seen.ready);
    let switched = spec.seen.switched.unwrap();
    assert!(!switched.asked);
    assert_eq!(
        (switched.from.as_str(), switched.to.as_deref()),
        ("server", Some("one"))
    );
    assert!(one.has(id).unwrap().follows.is_none(), "written to");
    let said = world.alerts.take();
    assert!(
        said.iter().any(|said| said.contains("takes its place")),
        "{said:?}"
    );
    let url = world.secret(shop, "DATABASE_URL").await.unwrap();
    assert!(
        url.contains(&format!(":{}/", one.has(id).unwrap().port)),
        "{url}"
    );

    // Back, the one before follows it, and is written to no more.
    assert!(here.sources(id).is_empty());
    here.away(None);
    rounds(&world, 2).await;
    let follows = here.has(id).unwrap().follows;
    assert!(follows.is_some_and(|follows| follows.whole));
    assert_eq!(here.sources(id)[0].at.port(), one.has(id).unwrap().port);
    // Asked, it goes back there: nothing is lost.
    world.alerts.take();
    world.ask(id, Ask::Switch(None)).await.unwrap();
    rounds(&world, 3).await;
    let (_, spec) = world.get(id).await;
    assert_eq!(spec.seen.host.as_deref(), Some("server"));
    assert!(spec.seen.ready && spec.seen.switched.unwrap().asked);
    assert!(here.has(id).unwrap().follows.is_none());
    assert!(one.has(id).unwrap().follows.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_copy_too_far_behind_is_chosen_by_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let (world, id, here, [one, _]) = followed(&dir, 1).await;
    one.behind(Some(600));
    rounds(&world, 2).await;
    let said = world.alerts.take();
    assert!(
        said.iter().any(|said| said.contains("no copy follows")),
        "{said:?}"
    );
    // Asked while it runs: it stays.
    world.ask(id, Ask::Switch(None)).await.unwrap();
    rounds(&world, 2).await;
    let (_, spec) = world.get(id).await;
    assert!(spec.seen.ready);
    assert!(spec.seen.switched.unwrap().error.is_some());
    // Its data lost: neither failed, nor another by itself.
    here.lose(id);
    rounds(&world, 4).await;
    let (now, spec) = world.get(id).await;
    assert_eq!(now.state, ResourceState::Unreachable);
    assert_eq!(spec.seen.host.as_deref(), Some("server"));
    let to = Ask::Switch(Some("two".into()));
    assert!(world.ask(id, to).await.is_err(), "none there");
    let to = Ask::Switch(Some("one".into()));
    world.ask(id, to).await.unwrap();
    rounds(&world, 3).await;
    let (now, spec) = world.get(id).await;
    assert_eq!(now.state, ResourceState::Active);
    assert_eq!(spec.seen.host.as_deref(), Some("one"));
}

#[tokio::test(start_paused = true)]
async fn copies_are_made_anew_and_taken_away() {
    let dir = tempfile::tempdir().unwrap();
    let (world, id, _, [one, two]) = followed(&dir, 2).await;
    assert!(one.has(id).is_some() && two.has(id).is_some());
    assert!(world.ask(id, Ask::Standbys(3)).await.is_err());
    // Other data: each is copied anew.
    let marks = |of: &SimulatedServer| of.sources(id).len();
    world.databases.back_up().await;
    world.ask(id, Ask::Restore(None)).await.unwrap();
    rounds(&world, 3).await;
    assert_eq!((marks(&one), marks(&two)), (2, 2));
    // Cut for long.
    one.behind(None);
    rounds(&world, 130).await;
    assert_eq!(marks(&one), 3);
    one.behind(Some(0));
    rounds(&world, 2).await;
    // A new password is theirs too.
    world.ask(id, Ask::NewPassword).await.unwrap();
    rounds(&world, 3).await;
    let has = one.password(id).unwrap();
    let (resource, _) = world.get(id).await;
    let address = world.databases.address(&resource, "here").await.unwrap();
    assert!(address.expose().contains(&has));
    // Stopped, started, fewer, none.
    world.ask(id, Ask::Stop).await.unwrap();
    rounds(&world, 2).await;
    assert_eq!(two.has(id).unwrap().state, DatabaseState::Stopped);
    world.ask(id, Ask::Start).await.unwrap();
    rounds(&world, 3).await;
    assert_eq!(two.has(id).unwrap().state, DatabaseState::Ready);
    world.ask(id, Ask::Standbys(1)).await.unwrap();
    rounds(&world, 3).await;
    assert_eq!(world.get(id).await.1.seen.standbys.len(), 1);
    assert!(one.has(id).is_none() != two.has(id).is_none());
    world.ask(id, Ask::Remove).await.unwrap();
    rounds(&world, 3).await;
    assert!(one.has(id).is_none() && two.has(id).is_none());
}

#[tokio::test]
async fn the_databases_of_another_server_are_reached_from_here() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let there = server();
    let far = common::far(Arc::new(there.clone()));
    assert_eq!(far.offers().await.unwrap().memory_mib, 2048);
    let plan = DatabasePlan {
        id: ResourceId::new(ResourceKind::Database),
        name: "shop-db".into(),
        engine: Engine::Valkey,
        version: "9.2.2".into(),
        capacity: Capacity::default(),
        password: Secret::new("hidden".to_owned()),
    };
    let call = hostrix_databases::remote::Call::Start {
        plan: (&plan).into(),
    };
    assert!(!format!("{call:?}").contains("hidden"));
    far.prepare(&plan).await.unwrap();
    far.start(&plan).await.unwrap();
    let port = there.has(plan.id).unwrap().port;
    let engine = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    // It has a port of this server, the same each time.
    let here = far.databases().await.unwrap()[0].port;
    assert_ne!(here, port);
    assert_eq!(far.databases().await.unwrap()[0].port, here);
    let mut app = tokio::net::TcpStream::connect(("127.0.0.1", here))
        .await
        .unwrap();
    app.write_all(b"PING").await.unwrap();
    let mut said = [0u8; 4];
    let (mut its, _) = engine.accept().await.unwrap();
    its.read_exact(&mut said).await.unwrap();
    assert_eq!(&said, b"PING");
    let from = hostrix_contracts::cloud::DatabaseSource {
        at: ([127, 0, 0, 1], here).into(),
        nth: 1,
        mark: "0.0".into(),
    };
    far.follow(&plan, &from).await.unwrap();
    assert!(there.has(plan.id).unwrap().follows.is_some());
    // Followed there at an address of its own, which comes back here.
    let at = there.sources(plan.id)[0].at;
    assert_ne!(at.port(), here);
    assert!(tokio::net::TcpStream::connect(at).await.is_ok());
    assert!(far.start(&plan).await.is_err());
    // What it holds, through the messages of the servers.
    let bytes = far.export(plan.id).await.unwrap();
    let part = far.exported(plan.id, 0, 1 << 20).await.unwrap();
    assert!(!part.is_empty() && part.len() as u64 <= bytes);
    far.unexport(plan.id).await.unwrap();
    assert!(far.exported(plan.id, 0, 10).await.is_err());
    assert!(!far.copies());
    far.promote(&plan).await.unwrap();
    far.remove(plan.id).await.unwrap();
    assert!(far.databases().await.unwrap().is_empty());
}

/// A backup may take hours: what is asked of a database of another server
/// meanwhile is done, as on this one.
#[tokio::test]
async fn one_of_another_server_is_backed_up_beside_the_rest() {
    let there = server();
    let far = Arc::new(common::far(Arc::new(there.clone())));
    let plan = DatabasePlan {
        id: ResourceId::new(ResourceKind::Database),
        name: "shop-db".into(),
        engine: Engine::Valkey,
        version: "9.2.2".into(),
        capacity: Capacity::default(),
        password: Secret::new("hidden".to_owned()),
    };
    far.prepare(&plan).await.unwrap();
    far.start(&plan).await.unwrap();
    let copying = Arc::new(tokio::sync::Semaphore::new(0));
    there.copies_until(Arc::clone(&copying));
    let copy = {
        let (far, id) = (Arc::clone(&far), plan.id);
        tokio::spawn(async move { far.back_up(id, 7, true).await })
    };
    tokio::task::yield_now().await;
    assert!(!copy.is_finished());
    // Another backup waits for its turn, nothing else does.
    let twice = far.back_up(plan.id, 7, true).await;
    assert_eq!(twice.unwrap_err().kind(), ErrorKind::Conflict);
    far.stop(plan.id, 1).await.unwrap();
    far.start(&plan).await.unwrap();
    far.remove(plan.id).await.unwrap();
    assert!(there.has(plan.id).is_none());
    copying.add_permits(1);
    assert!(copy.await.unwrap().is_err());
    assert!(far.databases().await.unwrap().is_empty());
}
