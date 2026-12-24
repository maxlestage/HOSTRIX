//! The databases, for real: each engine in its container, on the Docker of
//! this computer. Only when `HOSTRIX_DATABASES` says which
//! (`postgresql,valkey`, or `all`), and never as root: the engines refuse
//! to be.
#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::World;
use hostrix_container::{ContainerEngine, DOCKER_SOCKET, DockerEngine, Ran};
use hostrix_contracts::cloud::{Capacity, Engine, ResourceId, ResourceState};
use hostrix_databases::Ask;
use hostrix_databases::server::{Server, ServerSettings};

/// The engines asked for.
fn wanted() -> Vec<Engine> {
    let asked = std::env::var("HOSTRIX_DATABASES").unwrap_or_default();
    let all = Engine::ALL.into_iter();
    all.filter(|e| asked == "all" || asked.split(',').any(|name| name == e.text()))
        .collect()
}

fn server(dir: &Path, docker: &Arc<DockerEngine>) -> Arc<Server> {
    let settings = ServerSettings {
        folder: dir.join("databases"),
        offers: Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 20_000,
            gpus: 0,
        },
        ports: 43_900..=43_919,
    };
    let engine = Arc::clone(docker) as Arc<dyn ContainerEngine>;
    Arc::new(Server::new(settings, engine).unwrap())
}

/// Speaks to a database as an application would, with its address.
async fn speak(
    docker: &DockerEngine,
    id: ResourceId,
    engine: Engine,
    address: &str,
    what: &str,
) -> Ran {
    let address = address.replace("server.hostrix.internal", "127.0.0.1");
    let part = |after: &str, before: &str| {
        let rest = address.split_once(after).unwrap().1;
        rest.split_once(before).unwrap().0.to_owned()
    };
    let password = {
        let before = address.rsplit_once('@').unwrap().0;
        before.rsplit_once(':').unwrap().1.to_owned()
    };
    let port = part("@127.0.0.1:", "/");
    let user = part("://", ":");
    let command = match engine {
        Engine::Postgresql => vec!["psql".into(), "-Atq".into(), address.clone()],
        Engine::Mariadb | Engine::Mysql => {
            let program = if engine == Engine::Mysql {
                "mysql"
            } else {
                "mariadb"
            };
            vec![
                program.into(),
                "--protocol=tcp".into(),
                "-h127.0.0.1".into(),
                format!("-P{port}"),
                format!("-u{user}"),
                format!("-p{password}"),
                "-N".into(),
                user,
            ]
        }
        Engine::Valkey | Engine::Redis => {
            let program = if engine == Engine::Redis {
                "redis-cli"
            } else {
                "valkey-cli"
            };
            vec![program.into(), "-u".into(), address.clone()]
        }
    };
    let name = format!("hostrix-db-{}", id.as_uuid().simple());
    docker
        .run_in(&name, &command, what.as_bytes())
        .await
        .unwrap()
}

async fn settled(world: &World, id: ResourceId) {
    for _ in 0..60 {
        world.databases.settle().await.unwrap();
        let (one, spec) = world.get(id).await;
        assert_ne!(one.state, ResourceState::Failed, "{:?}", spec.seen.note);
        if one.state == ResourceState::Active && spec.seen.ready {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("it does not answer: {:?}", world.get(id).await.1.seen);
}

async fn lives(engine: Engine, docker: &Arc<DockerEngine>) {
    let dir = tempfile::tempdir().unwrap();
    let world = World::new(dir.path(), server(dir.path(), docker), None).await;
    let id = world.make("my-shop", engine).await;
    settled(&world, id).await;
    let shop = world.app("shop").await;
    let give = Ask::Give(shop, "ADDRESS".into());
    world.ask(id, give).await.unwrap();
    settled(&world, id).await;
    let address = world.secret(shop, "ADDRESS").await.unwrap();
    println!("{engine}: made");

    let (write, read) = match engine {
        Engine::Valkey | Engine::Redis => ("SET fruit apple\n", "GET fruit\n"),
        _ => (
            "CREATE TABLE t (fruit text); INSERT INTO t VALUES ('apple');\n",
            "SELECT fruit FROM t;\n",
        ),
    };
    let ran = speak(docker, id, engine, &address, write).await;
    assert_eq!(ran.code, 0, "{ran:?}");
    let has = async |address: &str| {
        let ran = speak(docker, id, engine, address, read).await;
        String::from_utf8_lossy(&ran.out).contains("apple")
    };
    assert!(has(&address).await);

    // It is what it should be to the others: no privilege, no secret.
    let name = format!("hostrix-db-{}", id.as_uuid().simple());
    let password = hostrix_contracts::cloud::password_in(&address).unwrap();
    let shown = std::process::Command::new("docker")
        .args(["inspect", &name])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(shown.contains(&name) && !shown.contains(password));
    assert!(!shown.contains("\"HostIp\": \"0.0.0.0\""));

    let (one, _) = world.get(id).await;
    let used = world.databases.used(&one).await.unwrap();
    println!("{engine}: {used:?}");
    assert!(used.disk_bytes > 0 && used.memory_bytes > 0);
    assert!(used.queries.is_some() && used.max_connections.unwrap() >= 40);
    assert!(used.up_secs.is_some() && used.connections.is_some());

    // Another size: it starts again, its data there.
    let more = Capacity {
        memory_mib: 1024,
        ..one.capacity
    };
    world.ask(id, Ask::Resize(more)).await.unwrap();
    settled(&world, id).await;
    assert!(has(&address).await);

    // Another password: the one before opens nothing.
    world.ask(id, Ask::NewPassword).await.unwrap();
    settled(&world, id).await;
    let other = world.secret(shop, "ADDRESS").await.unwrap();
    assert_ne!(other, address);
    assert!(has(&other).await);
    assert!(!has(&address).await);
    world.ask(id, Ask::Restart).await.unwrap();
    settled(&world, id).await;
    assert!(has(&other).await && !has(&address).await);
    println!("{engine}: another password");

    // Killed, it comes back with its data, and it is said.
    docker_kill(&name);
    settled(&world, id).await;
    assert!(has(&other).await);
    let said = world.alerts.take();
    assert!(
        said.iter().any(|s| s.contains("ended by itself")),
        "{said:?}"
    );

    world.ask(id, Ask::TakeBack(shop)).await.unwrap();
    settled(&world, id).await;
    world.ask(id, Ask::Remove).await.unwrap();
    world.databases.settle().await.unwrap();
    assert!(world.databases.list(None).await.unwrap().is_empty());
    let left = std::fs::read_dir(dir.path().join("databases")).unwrap();
    assert_eq!(left.count(), 0);
    println!("{engine}: gone");
}

fn docker_kill(name: &str) {
    let killed = std::process::Command::new("docker")
        .args(["kill", name])
        .output()
        .unwrap();
    assert!(killed.status.success(), "{killed:?}");
}

#[tokio::test]
async fn each_engine_lives_its_whole_life() {
    let wanted = wanted();
    if wanted.is_empty() {
        println!("skipped: HOSTRIX_DATABASES says no engine");
        return;
    }
    let docker = Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap());
    for engine in wanted {
        lives(engine, &docker).await;
    }
}
