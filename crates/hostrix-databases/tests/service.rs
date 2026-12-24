//! The databases, on a server that is not there.
#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use common::World;
use hostrix_contracts::cloud::{Capacity, CopySource as _, DatabaseUse, Engine, ResourceState};
use hostrix_contracts::prelude::*;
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
    let ports = ServicePorts::in_memory(46_100..=46_120);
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
