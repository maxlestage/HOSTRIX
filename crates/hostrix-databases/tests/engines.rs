//! The databases, for real: each engine in its container, on the Docker of
//! this computer. Only when `HOSTRIX_DATABASES` says which
//! (`postgresql,valkey`, or `all`), and never as root: the engines refuse
//! to be.
#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::World;
use hostrix_container::{ContainerEngine, DOCKER_SOCKET, DockerEngine, Ran};
use hostrix_contracts::cloud::{
    Capacity, CopySource as _, DatabaseHost, DatabaseStatus, Engine, ResourceId, ResourceState,
};
use hostrix_core::secret::Secret;
use hostrix_databases::Ask;
use hostrix_databases::server::{Server, ServerSettings};

/// The engines asked for.
fn wanted() -> Vec<Engine> {
    let asked = std::env::var("HOSTRIX_DATABASES").unwrap_or_default();
    let all = Engine::ALL.into_iter();
    all.filter(|e| asked == "all" || asked.split(',').any(|name| name == e.text()))
        .collect()
}

fn docker() -> Arc<DockerEngine> {
    Arc::new(DockerEngine::connect(DOCKER_SOCKET).unwrap())
}

/// A server whose databases have the twenty ports from `port` on.
fn named(dir: &Path, docker: &Arc<DockerEngine>, name: &str, port: u16) -> Arc<Server> {
    let settings = ServerSettings {
        folder: dir.join("databases"),
        offers: Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 20_000,
            gpus: 0,
        },
        ports: port..=port + 19,
        suffix: name.to_owned(),
    };
    let engine = Arc::clone(docker) as Arc<dyn ContainerEngine>;
    Arc::new(Server::new(settings, engine).unwrap())
}

/// The container of one.
fn container(id: ResourceId) -> String {
    format!("hostrix-db-{}", id.as_uuid().simple())
}

/// Speaks to a database as an application would, with its address.
async fn speak(
    docker: &DockerEngine,
    id: ResourceId,
    engine: Engine,
    address: &str,
    what: &str,
) -> Ran {
    speak_in(docker, &container(id), engine, address, what).await
}

async fn speak_in(
    docker: &DockerEngine,
    name: &str,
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
    docker
        .run_in(name, &command, what.as_bytes())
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
    let world = World::new(dir.path(), named(dir.path(), docker, "", 32_100), None).await;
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

    // Taken away: a file that says all of it.
    world.databases.export(&one).unwrap();
    assert!(world.databases.export(&one).is_err(), "one at a time");
    let bytes = loop {
        match world.databases.export_of(id).unwrap().done {
            Some(done) => break done.unwrap(),
            None => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    };
    let mut file = Vec::new();
    while (file.len() as u64) < bytes {
        let part = world.databases.exported(&one, file.len() as u64).await;
        file.extend(part.unwrap());
    }
    let called = hostrix_databases::Databases::export_name(&one).unwrap();
    println!("{engine}: {called}, {bytes} bytes");
    if called.ends_with(".sql.gz") {
        let mut sql = String::new();
        let mut reader = flate2::read::GzDecoder::new(&file[..]);
        std::io::Read::read_to_string(&mut reader, &mut sql).unwrap();
        assert!(sql.contains("CREATE TABLE"), "{sql}");
        // Under any name, for any account.
        assert!(!sql.contains("OWNER TO") && !sql.contains("CREATE DATABASE"));
    } else {
        let head = String::from_utf8_lossy(&file[..9]).into_owned();
        assert!(
            head.starts_with("REDIS") || head.starts_with("VALKEY"),
            "{head}"
        );
    }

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

    let folder = dir.path().join("databases").join(id.to_string());
    goes_back(&world, docker, id, engine, &other, &folder).await;

    world.ask(id, Ask::TakeBack(shop)).await.unwrap();
    settled(&world, id).await;
    world.ask(id, Ask::Remove).await.unwrap();
    world.databases.settle().await.unwrap();
    assert!(world.databases.list(None).await.unwrap().is_empty());
    let left = std::fs::read_dir(dir.path().join("databases")).unwrap();
    assert_eq!(left.count(), 0);
    println!("{engine}: gone");
}

/// It is what it was at an instant, then at a later one, then last.
async fn goes_back(
    world: &World,
    docker: &DockerEngine,
    id: ResourceId,
    engine: Engine,
    address: &str,
    folder: &Path,
) {
    let write = async |fruit: &str| {
        let what = match engine {
            Engine::Valkey | Engine::Redis => format!("SADD basket {fruit}\n"),
            // A table of its own, and one named whole.
            Engine::Postgresql => {
                format!("CREATE TABLE {fruit} (a int); INSERT INTO t VALUES ('{fruit}');\n")
            }
            _ => {
                format!("CREATE TABLE my_shop.{fruit} (a int); INSERT INTO t VALUES ('{fruit}');\n")
            }
        };
        let ran = speak(docker, id, engine, address, &what).await;
        assert_eq!(ran.code, 0, "{ran:?}");
        tokio::time::sleep(Duration::from_millis(2100)).await;
        chrono::Utc::now() - chrono::Duration::seconds(1)
    };
    let has = async || {
        let read = match engine {
            Engine::Valkey | Engine::Redis => "SMEMBERS basket\n",
            _ => "SELECT fruit FROM t;\n",
        };
        let ran = speak(docker, id, engine, address, read).await;
        assert_eq!(ran.code, 0, "{ran:?}");
        let said = String::from_utf8_lossy(&ran.out).into_owned();
        let all = ["cherry", "plum", "pear", "fig"].into_iter();
        all.filter(|fruit| said.contains(fruit)).collect::<Vec<_>>()
    };
    let back = async |to| {
        world.ask(id, Ask::Restore(to)).await.unwrap();
        settled(world, id).await;
        let (_, spec) = world.get(id).await;
        let restored = spec.seen.restored.unwrap();
        assert_eq!((restored.to, restored.error), (to, None));
    };
    let save = async || {
        for _ in 0..100 {
            world.databases.back_up().await;
            let (one, spec) = world.get(id).await;
            let kept = world.databases.backups(&one).await.unwrap();
            let last = kept.spans.last().is_some_and(|span| span.to.is_none());
            if last && spec.backups == spec.seen.backups {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let (_, spec) = world.get(id).await;
        assert_eq!(spec.seen.unsaved, None);
    };

    write("cherry").await;
    save().await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let first = chrono::Utc::now();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let second = write("plum").await;
    // Another base in between: what is before it is there still.
    world.ask(id, Ask::BackUp).await.unwrap();
    save().await;
    write("pear").await;
    let (one, _) = world.get(id).await;
    let kept = world.databases.backups(&one).await.unwrap();
    println!("{engine}: {kept:?}");
    assert_eq!((kept.bases.len(), kept.spans.len()), (2, 1));

    back(Some(second)).await;
    assert_eq!(has().await, ["cherry", "plum"]);
    back(Some(first)).await;
    assert_eq!(has().await, ["cherry"]);
    println!("{engine}: as it was");
    // It goes on from there, on another line.
    save().await;
    write("fig").await;
    assert_eq!(has().await, ["cherry", "fig"]);
    back(None).await;
    assert_eq!(has().await, ["cherry", "fig"]);
    // What it was before all that is there too.
    let (one, _) = world.get(id).await;
    let kept = world.databases.backups(&one).await.unwrap();
    let last = kept.spans[0].to.unwrap();
    back(Some(last)).await;
    assert_eq!(has().await, ["cherry", "plum", "pear"]);
    // Before it was made: refused.
    let never = Ask::Restore(Some(first - chrono::Duration::days(1)));
    assert!(world.ask(id, never).await.is_err());
    println!("{engine}: goes back and forth");

    // Copied elsewhere, it comes back once its server lost it.
    let copy = folder.with_extension("copy");
    std::fs::create_dir(&copy).unwrap();
    let (one, _) = world.get(id).await;
    save().await;
    write("fig").await;
    let copied = world.databases.take(&one, &copy).await.unwrap();
    println!("{engine}: {} files", copied.len());
    for file in copied {
        let to = copy.join(&file.name);
        if file.path != to {
            std::fs::copy(file.path, to).unwrap();
        }
    }
    docker_kill(&format!("hostrix-db-{}", id.as_uuid().simple()));
    std::fs::remove_dir_all(folder).unwrap();
    for _ in 0..20 {
        world.databases.settle().await.unwrap();
        if world.get(id).await.0.state == ResourceState::Failed {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (one, _) = world.get(id).await;
    assert_eq!(one.state, ResourceState::Failed);
    world.databases.put_back(&one, &copy).await.unwrap();
    settled(world, id).await;
    assert_eq!(has().await, ["cherry", "plum", "pear", "fig"]);
    // With all it could go back to.
    back(Some(second)).await;
    assert_eq!(has().await, ["cherry", "plum"]);
    std::fs::remove_dir_all(copy).unwrap();
    println!("{engine}: comes back from its copy");
    save().await;

    // Its backups damaged: it stays what it is, and says why.
    for file in files(&folder.join("archive"), "/bases/") {
        std::fs::write(file, "damaged").unwrap();
    }
    world.ask(id, Ask::Restore(None)).await.unwrap();
    settled(world, id).await;
    let error = world.get(id).await.1.seen.restored.unwrap().error;
    println!("{engine}: {error:?}");
    assert!(error.is_some());
    assert_eq!(has().await, ["cherry", "plum"]);

    // HOSTRIX stopped in the middle: it is what it was before.
    world.ask(id, Ask::Stop).await.unwrap();
    world.databases.settle().await.unwrap();
    let about = folder.join("about.json");
    let text = std::fs::read_to_string(&about).unwrap();
    assert!(text.contains("\"restoring\": null"));
    let text = text.replace("\"restoring\": null", "\"restoring\": 99");
    std::fs::write(about, text).unwrap();
    std::fs::rename(folder.join("data"), folder.join("before")).unwrap();
    std::fs::create_dir(folder.join("data")).unwrap();
    world.ask(id, Ask::Start).await.unwrap();
    settled(world, id).await;
    assert_eq!(has().await, ["cherry", "plum"]);
    assert!(!folder.join("before").exists());
}

/// The files under `dir` whose path has `part`.
fn files(dir: &Path, part: &str) -> Vec<std::path::PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path, part));
        } else if path.to_str().unwrap().contains(part) {
            all.push(path);
        }
    }
    all
}

fn docker_kill(name: &str) {
    let killed = std::process::Command::new("docker")
        .args(["kill", name])
        .output()
        .unwrap();
    assert!(killed.status.success(), "{killed:?}");
}

/// It keeps what it holds, whatever its version becomes, and goes back to
/// before.
async fn follows(engine: Engine, docker: &Arc<DockerEngine>) {
    let dir = tempfile::tempdir().unwrap();
    let here = named(dir.path(), docker, "", 32_120);
    let world = World::new(dir.path(), here.clone(), None).await;
    let versions: &[&str] = match engine {
        Engine::Postgresql => &["17.11", "17.12", "18.7"],
        Engine::Mariadb => &["11.8.10", "12.3.4"],
        Engine::Mysql => &["8.4.13", "9.7.4"],
        Engine::Valkey => &["8.1.13", "9.2.2"],
        Engine::Redis => &["7.4.12", "8.12.2"],
    };
    let id = world.make_at("my-shop", engine, Some(versions[0])).await;
    settled(&world, id).await;
    let (one, _) = world.get(id).await;
    let address = world.databases.address(&one, "127.0.0.1").await.unwrap();
    let address = address.expose().clone();
    let say = async |what: &str| {
        let ran = speak(docker, id, engine, &address, what).await;
        assert_eq!(ran.code, 0, "{ran:?}");
        String::from_utf8_lossy(&ran.out).into_owned()
    };
    let (make, add, read) = match engine {
        Engine::Valkey | Engine::Redis => ("PING\n", "SADD t ", "SMEMBERS t\n"),
        Engine::Postgresql => (
            "CREATE TABLE t (a text); CREATE SEQUENCE s; SELECT nextval('s'), nextval('s');\n\
             CREATE FUNCTION f() RETURNS int LANGUAGE sql AS 'SELECT 7';\n\
             ALTER DATABASE my_shop SET work_mem = '5MB';\n",
            "INSERT INTO t VALUES ",
            "SELECT * FROM t; SELECT 'n' || nextval('s') || f() || current_setting('work_mem');\n",
        ),
        _ => (
            "CREATE TABLE t (a text);\n",
            "INSERT INTO t VALUES ",
            "SELECT * FROM t;\n",
        ),
    };
    let add = |fruit: &str| match engine {
        Engine::Valkey | Engine::Redis => format!("{add}{fruit}\n"),
        _ => format!("{add}('{fruit}');\n"),
    };
    say(make).await;
    say(&add("apple")).await;
    // What is before its first copy is not kept: on a slow machine, that
    // copy comes after it answers.
    let sql = matches!(engine, Engine::Mariadb | Engine::Mysql);
    let making = async {
        // What is made while it is copied is not there twice, once back.
        for nth in 0..if sql { 30 } else { 0 } {
            say(&format!(
                "CREATE TABLE made{nth} (a int); CREATE VIEW seen{nth} AS SELECT 1 AS a;\n"
            ))
            .await;
        }
    };
    let copying = async {
        for _ in 0..100 {
            world.databases.back_up().await;
            let (one, _) = world.get(id).await;
            if !world
                .databases
                .backups(&one)
                .await
                .unwrap()
                .spans
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    };
    tokio::join!(making, copying);
    let mut before = Vec::new();
    for version in &versions[1..] {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        before.push(chrono::Utc::now());
        tokio::time::sleep(Duration::from_millis(1100)).await;
        world
            .ask(id, Ask::Update(Some((*version).into())))
            .await
            .unwrap();
        settled(&world, id).await;
        settled(&world, id).await;
        let (_, spec) = world.get(id).await;
        println!("{engine}: {:?}", spec.seen.updated);
        assert_eq!(spec.seen.version.as_deref(), Some(*version));
        say(&add(&format!("fruit-{version}"))).await;
        let has = say(read).await;
        assert!(has.contains("apple") && has.contains(version), "{has}");
        if engine == Engine::Postgresql {
            // Where a sequence was, a function, a setting.
            assert!(has.contains("75MB"), "{has}");
        }
    }
    // One there is not: it goes on as it is.
    let series = versions.last().unwrap().rsplit_once('.').unwrap().0;
    let never = Ask::Update(Some(format!("{series}.999")));
    world.ask(id, never).await.unwrap();
    settled(&world, id).await;
    let (_, spec) = world.get(id).await;
    println!("{engine}: {:?}", spec.seen.updated);
    assert!(spec.seen.updated.unwrap().error.is_some());
    assert_eq!(spec.version, *versions.last().unwrap());
    assert!(say(read).await.contains("apple"));
    // On another server, with all it can go back to.
    let moved = tempfile::tempdir().unwrap();
    let sealed = |name: &str, from: &mut dyn Read, to: &Path| {
        assert_eq!(name, format!("databases/{id}"));
        std::io::copy(from, &mut std::fs::File::create(to)?)?;
        Ok(())
    };
    let names = here.take_out(moved.path(), &sealed).await.unwrap();
    assert_eq!(names, ["my-shop"]);
    std::fs::remove_dir_all(dir.path().join(format!("databases/{id}"))).unwrap();
    let opened = |_: &str, from: &Path, to: &mut dyn Write| {
        std::io::copy(&mut std::fs::File::open(from)?, to)?;
        Ok(())
    };
    let names = here.bring_in(moved.path(), &opened).unwrap();
    assert_eq!(names, ["my-shop"]);
    assert!(here.bring_in(moved.path(), &opened).unwrap().is_empty());
    settled(&world, id).await;
    let has = say(read).await;
    assert!(has.contains(versions.last().unwrap()), "{has}");
    println!("{engine}: moved");
    // Before its last version, with the last one.
    let to = *before.last().unwrap();
    world.ask(id, Ask::Restore(Some(to))).await.unwrap();
    settled(&world, id).await;
    let (_, spec) = world.get(id).await;
    assert_eq!(spec.seen.restored.unwrap().error, None);
    let has = say(read).await;
    let last = versions.last().unwrap();
    assert!(has.contains("apple") && !has.contains(last), "{has}");
    if sql {
        let has = say("SHOW TABLES;\n").await;
        let made = |what: &str| (0..30).all(|nth| has.contains(&format!("{what}{nth}\n")));
        assert!(made("made") && made("seen"), "{has}");
    }
    println!("{engine}: goes to a later version");
    world.ask(id, Ask::Remove).await.unwrap();
    world.databases.settle().await.unwrap();
}

/// A copy on another server follows it, takes its place when asked, then
/// the other way when that server is lost.
async fn stands_in(engine: Engine, docker: &Arc<DockerEngine>) {
    let dir = tempfile::tempdir().unwrap();
    let (here, there) = (dir.path().join("here"), dir.path().join("there"));
    let node = named(&there, docker, "-b", 32_160);
    let nodes = Arc::new(common::Nodes::default());
    let back = |nodes: &common::Nodes| {
        let node: Arc<dyn DatabaseHost> = Arc::new(common::far(Arc::clone(&node) as _));
        nodes.0.lock().unwrap().insert("b".to_owned(), node);
    };
    back(&nodes);
    let others = Arc::clone(&nodes) as Arc<dyn hostrix_databases::relief::Others>;
    let world = World::with(
        dir.path(),
        named(&here, docker, "", 32_140),
        None,
        Some(others),
    )
    .await;
    let id = world.make("my-shop", engine).await;
    settled(&world, id).await;
    let say = async |what: &str| {
        let (one, spec) = world.get(id).await;
        let address = world.databases.address(&one, "127.0.0.1").await.unwrap();
        let on = spec.seen.host.unwrap();
        let name = container(id) + if on == "b" { "-b" } else { "" };
        // Asked in its container, where its port is its own.
        let port = |of: &[DatabaseStatus]| of.iter().find(|one| one.id == id).unwrap().port;
        let mut address = address.expose().clone();
        if on == "b" {
            let (here, there) = (
                spec.seen.port.unwrap(),
                port(&node.databases().await.unwrap()),
            );
            address = address.replace(&format!(":{here}"), &format!(":{there}"));
        }
        let ran = speak_in(docker, &name, engine, &address, what).await;
        assert_eq!(ran.code, 0, "{ran:?}");
        String::from_utf8_lossy(&ran.out).into_owned()
    };
    let redis = matches!(engine, Engine::Valkey | Engine::Redis);
    let add = |fruit: &str| match redis {
        true => format!("SADD t {fruit}\n"),
        false => format!("INSERT INTO t VALUES ('{fruit}');\n"),
    };
    let read = if redis {
        "SMEMBERS t\n"
    } else {
        "SELECT * FROM t;\n"
    };
    let followed = async || {
        for _ in 0..90 {
            world.databases.settle().await.unwrap();
            let (_, spec) = world.get(id).await;
            let mut all = spec.seen.standbys.values();
            if all.any(|it| it.follows.whole && it.follows.behind_secs.is_some()) {
                return;
            }
            for note in spec
                .seen
                .standbys
                .values()
                .filter_map(|it| it.note.as_ref())
            {
                println!("{engine}: {note}");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("not followed: {:?}", world.get(id).await.1.seen);
    };
    let is_on = async |host: &str, fruits: &[&str]| {
        settled(&world, id).await;
        let (_, spec) = world.get(id).await;
        assert_eq!(spec.seen.host.as_deref(), Some(host), "{:?}", spec.seen);
        let has = say(read).await;
        for fruit in fruits {
            assert!(has.contains(fruit), "{fruit}: {has}");
        }
    };
    if !redis {
        say("CREATE TABLE t (a text);\n").await;
    }
    say(&add("apple")).await;
    world.ask(id, Ask::Standbys(1)).await.unwrap();
    followed().await;
    say(&add("pear")).await;
    println!("{engine}: followed");
    // Another password, then its place, all at once.
    world.ask(id, Ask::NewPassword).await.unwrap();
    settled(&world, id).await;
    followed().await;
    say(&add("plum")).await;
    world.ask(id, Ask::Switch(None)).await.unwrap();
    for _ in 0..3 {
        world.databases.settle().await.unwrap();
    }
    println!("{engine}: {:?}", world.get(id).await.1.seen.switched);
    is_on("b", &["apple", "pear", "plum"]).await;
    say(&add("fig")).await;
    println!("{engine}: on the other server");
    // The one before follows it, then that server is lost.
    followed().await;
    say(&add("kiwi")).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    nodes.0.lock().unwrap().clear();
    docker.stop(&(container(id) + "-b"), 0).await.unwrap();
    for _ in 0..16 {
        world.databases.settle().await.unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        if world.get(id).await.1.seen.host.as_deref() == Some("server") {
            break;
        }
    }
    is_on("server", &["apple", "plum", "fig", "kiwi"]).await;
    say(&add("lime")).await;
    println!("{engine}: lost, and here again");
    // Back, it follows; one can go back to before all of that.
    back(&nodes);
    followed().await;
    world.databases.back_up().await;
    world.ask(id, Ask::Restore(None)).await.unwrap();
    settled(&world, id).await;
    is_on("server", &["lime"]).await;
    followed().await;
    world.ask(id, Ask::Switch(Some("b".into()))).await.unwrap();
    for _ in 0..3 {
        world.databases.settle().await.unwrap();
    }
    is_on("b", &["apple", "lime"]).await;
    world.ask(id, Ask::Remove).await.unwrap();
    for _ in 0..3 {
        world.databases.settle().await.unwrap();
    }
    assert!(!here.join(format!("databases/{id}")).exists());
    assert!(!there.join(format!("databases/{id}")).exists());
    println!("{engine}: followed to the end");
}

#[tokio::test]
async fn a_copy_of_each_engine_takes_its_place() {
    let wanted = wanted();
    if wanted.is_empty() {
        println!("skipped: HOSTRIX_DATABASES says no engine");
        return;
    }
    let docker = docker();
    for engine in wanted {
        stands_in(engine, &docker).await;
    }
}

#[tokio::test]
async fn each_engine_lives_its_whole_life() {
    let wanted = wanted();
    if wanted.is_empty() {
        println!("skipped: HOSTRIX_DATABASES says no engine");
        return;
    }
    let docker = docker();
    for engine in wanted {
        lives(engine, &docker).await;
    }
}

#[tokio::test]
async fn each_engine_goes_to_a_later_version() {
    let wanted = wanted();
    if wanted.is_empty() {
        eprintln!("HOSTRIX_DATABASES is not set: no real engine is tried");
        return;
    }
    let docker = docker();
    for engine in wanted {
        follows(engine, &docker).await;
    }
}

/// Removed while it is backed up, nothing of it is left, then or later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_removed_while_it_is_backed_up_leaves_nothing() {
    let wanted = wanted();
    if wanted.is_empty() {
        println!("skipped: HOSTRIX_DATABASES says no engine");
        return;
    }
    let docker = docker();
    for engine in wanted {
        for wait in [0, 20, 100, 300, 700] {
            let dir = tempfile::tempdir().unwrap();
            let server = named(dir.path(), &docker, "-r", 32_180);
            let world = World::new(dir.path(), Arc::clone(&server) as _, None).await;
            let id = world.make("my-shop", engine).await;
            settled(&world, id).await;
            // As one of another server is.
            let server = Arc::new(common::far(server));
            let copying = {
                let server = Arc::clone(&server);
                tokio::spawn(async move { server.back_up(id, 1, true).await })
            };
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let removed = server.remove(id).await;
            let copied = copying.await.unwrap();
            println!("{engine}, after {wait} ms: {removed:?}, copied: {copied:?}");
            removed.unwrap();
            assert!(!dir.path().join(format!("databases/{id}")).exists());
        }
    }
}

/// Runs `docker` and answers what it says.
fn docker_says(words: &[&str], input: &str) -> String {
    let mut docker = std::process::Command::new("docker");
    let mut docker = docker
        .args(words)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = docker.stdin.take().unwrap();
    to.write_all(input.as_bytes()).unwrap();
    drop(to);
    let ran = docker.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    assert!(ran.status.success(), "{words:?}: {ran:?}");
    said.trim().to_owned()
}

/// A database that HOSTRIX does not keep, until it is dropped.
struct Elsewhere(String);

impl Drop for Elsewhere {
    fn drop(&mut self) {
        let mut docker = std::process::Command::new("docker");
        let _ = docker.args(["rm", "-fv", &self.0]).output();
    }
}

/// One takes what another holds, hosted elsewhere, to the last detail; and
/// nothing at all when it does not go to its end.
async fn takes_another(engine: Engine, docker: &Arc<DockerEngine>) {
    const PASSWORD: &str = r##"p@ :"#\ %s'"##;
    const WRITTEN: &str = "p%40%20:%22%23%5C%20%25s%27";
    let version = hostrix_databases::catalog::version(engine, None).unwrap();
    let image = hostrix_databases::catalog::image(engine, &version).unwrap();
    let (scheme, port, variables, folder) = match engine {
        Engine::Postgresql => (
            "postgres",
            5432,
            ["POSTGRES_PASSWORD", "POSTGRES_USER", "POSTGRES_DB"],
            "/var/lib/postgresql",
        ),
        Engine::Mariadb => (
            "mariadb",
            3306,
            ["MARIADB_ROOT_PASSWORD", "", "MARIADB_DATABASE"],
            "/var/lib/mysql",
        ),
        _ => (
            "mysql",
            3306,
            ["MYSQL_ROOT_PASSWORD", "", "MYSQL_DATABASE"],
            "/var/lib/mysql",
        ),
    };
    let user = if engine == Engine::Postgresql {
        "the boss"
    } else {
        "root"
    };
    // The image of MySQL does not start with a quote in it: given after.
    let first = if engine == Engine::Mysql {
        "first"
    } else {
        PASSWORD
    };
    let name = format!("hostrix-elsewhere-{engine:?}").to_lowercase();
    let there = Elsewhere(name.clone());
    drop(Elsewhere(name.clone()));
    let bridge = docker.bridge().await.unwrap().unwrap();
    let published = format!("{bridge}::{port}");
    let mut words = vec![
        "run", "-d", "--name", &name, "-p", &published, "--tmpfs", folder,
    ];
    let said: Vec<String> = variables
        .iter()
        .zip([first, user, "old shop"])
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    for one in &said {
        words.extend(["-e", one]);
    }
    words.push(&image);
    docker_says(&words, "");
    let place = docker_says(&["port", &name, &port.to_string()], "");
    let address = format!(
        "{scheme}://{}:{WRITTEN}@{place}/old%20shop",
        user.replace(' ', "%20")
    );

    let program = match engine {
        Engine::Postgresql => {
            "exec psql -XAtqv ON_ERROR_STOP=1 -h 127.0.0.1 -U 'the boss' -d 'old shop'"
        }
        Engine::Mariadb => "export MYSQL_PWD=\"$P\"; exec mariadb -h127.0.0.1 -uroot -N 'old shop'",
        _ => "export MYSQL_PWD=\"$P\"; exec mysql -h127.0.0.1 -uroot -N 'old shop'",
    };
    let mut secrets = [format!("P={first}"), format!("PGPASSWORD={PASSWORD}")];
    let speak = |secrets: &[String; 2], what: &str| {
        docker_says(
            &[
                "exec",
                "-i",
                "-e",
                &secrets[0],
                "-e",
                &secrets[1],
                &name,
                "bash",
                "-c",
                program,
            ],
            what,
        )
    };
    // Once it answers over the network, it is as it will be.
    let mut up = false;
    for _ in 0..90 {
        let mut tried = std::process::Command::new("docker");
        let tried = tried
            .args([
                "exec",
                "-e",
                &secrets[0],
                "-e",
                &secrets[1],
                &name,
                "bash",
                "-c",
            ])
            .arg(format!("echo 'SELECT 1;' | ({program})"))
            .output()
            .unwrap();
        if tried.status.success() {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    assert!(up, "{image} does not answer");
    if engine == Engine::Mysql {
        let password = PASSWORD.replace('\\', "\\\\").replace('\'', "\\'");
        let all = ["%", "localhost"]
            .map(|host| format!("ALTER USER root@'{host}' IDENTIFIED BY '{password}';"));
        speak(&secrets, &all.concat());
        secrets[0] = format!("P={PASSWORD}");
    }
    let speak_there = |what: &str| speak(&secrets, what);
    let (made, asked, holds) = match engine {
        Engine::Postgresql => (
            "CREATE SCHEMA more; CREATE EXTENSION hstore SCHEMA more; CREATE EXTENSION citext;\n\
             CREATE TABLE fruits (id serial PRIMARY KEY, name citext UNIQUE, more more.hstore, raw bytea);\n\
             INSERT INTO fruits (name, more, raw) VALUES (E'Pêche\\n\\\\.\\n', 'a=>1', '\\x00ff');\n\
             INSERT INTO fruits (name) SELECT 'fruit ' || g FROM generate_series(1, 5000) g;\n\
             CREATE VIEW few AS SELECT name FROM fruits WHERE id < 3;\n\
             CREATE ROLE reader; GRANT SELECT ON fruits TO reader;\n\
             CREATE FUNCTION twice(a int) RETURNS int LANGUAGE sql AS 'SELECT a * 2';\n\
             CREATE EVENT TRIGGER watch ON ddl_command_end EXECUTE FUNCTION suppress_redundant_updates_trigger();\n",
            "SELECT (SELECT count(*) FROM fruits), (SELECT count(*) FROM few), twice(21), \
             (SELECT md5(name::text || more::text || raw::text) FROM fruits WHERE id = 1);\n",
            "INSERT INTO fruits (name) VALUES ('later') RETURNING id;\n",
        ),
        _ => (
            "CREATE TABLE fruits (id int PRIMARY KEY AUTO_INCREMENT, name varchar(200), raw blob) CHARACTER SET utf8mb4;\n\
             INSERT INTO fruits (name, raw) VALUES ('Pêche\\n DEFINER=`a`@`b` \\\\', x'00ff0a27');\n\
             INSERT INTO fruits (name) SELECT CONCAT('fruit ', a.id) FROM fruits a, information_schema.COLUMNS LIMIT 500;\n\
             CREATE DEFINER=`root`@`%` VIEW few AS SELECT name FROM fruits WHERE id < 3;\n\
             DELIMITER //\n\
             CREATE DEFINER=`root`@`%` TRIGGER named BEFORE INSERT ON fruits FOR EACH ROW BEGIN SET NEW.name = CONCAT('+', NEW.name); END//\n\
             CREATE DEFINER=`root`@`%` FUNCTION twice(a int) RETURNS int DETERMINISTIC BEGIN RETURN a * 2; END//\n\
             CREATE DEFINER=`root`@`%` EVENT often ON SCHEDULE EVERY 1 DAY DO BEGIN DELETE FROM fruits WHERE id < 0; END//\n\
             DELIMITER ;\n",
            "SELECT CONCAT_WS('|', (SELECT COUNT(*) FROM fruits), (SELECT COUNT(*) FROM few), twice(21), \
             (SELECT SHA2(CONCAT(name, HEX(raw)), 256) FROM fruits WHERE id = 1), \
             (SELECT COUNT(*) FROM information_schema.EVENTS WHERE EVENT_SCHEMA = DATABASE()));\n",
            "INSERT INTO fruits (name) VALUES ('later'); SELECT name FROM fruits ORDER BY id DESC LIMIT 1;\n",
        ),
    };
    let made = match engine {
        // What makes one is a program of its own there.
        Engine::Postgresql => made.replace(
            "CREATE EVENT TRIGGER watch ON ddl_command_end EXECUTE FUNCTION suppress_redundant_updates_trigger();",
            "CREATE FUNCTION seen() RETURNS event_trigger LANGUAGE plpgsql AS 'BEGIN END';\n\
             CREATE EVENT TRIGGER watch ON ddl_command_end EXECUTE FUNCTION seen();",
        ),
        _ => made.to_owned(),
    };
    speak_there(&made);
    let expected = speak_there(asked);
    println!("{engine}: elsewhere at {place}: {expected}");

    let dir = tempfile::tempdir().unwrap();
    let server = named(dir.path(), docker, "-i", 32_220);
    let world = World::new(dir.path(), Arc::clone(&server) as _, None).await;
    let id = world.make("my-shop", engine).await;
    settled(&world, id).await;
    let shop = world.app("shop").await;
    world
        .ask(id, Ask::Give(shop, "ADDRESS".into()))
        .await
        .unwrap();
    settled(&world, id).await;
    let mine = world.secret(shop, "ADDRESS").await.unwrap();
    let here = format!("{}-i", container(id));
    let take = async |address: &str| {
        let ask = Ask::Import(Secret::new(address.to_owned()));
        world.ask(id, ask).await.unwrap();
        settled(&world, id).await;
        world.get(id).await.1.seen.imported.unwrap()
    };

    // Not with this password, nor of this name: it is said, and it is empty.
    let wrong = take(&address.replace(WRITTEN, "wrong")).await;
    println!("{engine}: {}", wrong.error.unwrap());
    let wrong = take(&address.replace("old%20shop", "nowhere")).await;
    println!("{engine}: {}", wrong.error.unwrap());
    let began = std::time::Instant::now();
    let done = take(&address).await;
    println!("{engine}: {done:?} in {:?}", began.elapsed());
    assert_eq!(done.error, None);
    assert_eq!(
        (done.arrived.tables, done.from),
        (1, format!("{bridge}/old shop"))
    );
    let said = async |what: &str| {
        let ran = speak_in(docker, &here, engine, &mine, what).await;
        assert_eq!(ran.code, 0, "{ran:?}");
        String::from_utf8_lossy(&ran.out).trim().to_owned()
    };
    assert_eq!(said(asked).await, expected);
    // Who has it writes in it, after what there was.
    let next = said(holds).await;
    assert!(["5002", "+later"].contains(&next.as_str()), "{next}");
    // Nothing of the way is left, and what is there is never written over.
    let folder = dir.path().join(format!("databases/{id}"));
    assert!(!folder.join("archive/origin").exists() && !folder.join("conf/origin.conf").exists());
    let again = take(&address).await.error.unwrap();
    assert!(again.contains("not empty"), "{again}");

    // A copy, that both write in apart.
    let source = world.get(id).await.0;
    let twin = world.databases.copy("twin", None, &source, "twin".into());
    let twin = twin.await.unwrap().resource.id;
    settled(&world, twin).await;
    let give = Ask::Give(shop, "ADDRESS@staging".into());
    world.ask(twin, give).await.unwrap();
    settled(&world, twin).await;
    let done = world.get(twin).await.1.seen.imported.unwrap();
    println!("{engine}: copied: {done:?}");
    assert_eq!((done.error, done.arrived.tables), (None, 1));
    let its = world.secret(shop, "ADDRESS@staging").await.unwrap();
    let name = format!("{}-i", container(twin));
    let in_twin = async |what: &str| {
        let ran = speak_in(docker, &name, engine, &its, what).await;
        assert_eq!(ran.code, 0, "{ran:?}");
        String::from_utf8_lossy(&ran.out).trim().to_owned()
    };
    assert_eq!(in_twin(asked).await, said(asked).await);
    in_twin("DELETE FROM fruits WHERE id = 2;\n").await;
    assert_ne!(in_twin(asked).await, said(asked).await);
    assert!(!folder.join(format!("archive/copy-{twin}")).exists());

    // One that ends in the middle leaves nothing.
    let other = world.make("other", engine).await;
    settled(&world, other).await;
    let there_is = |what: &str| {
        let account = if engine == Engine::Postgresql {
            "-dother"
        } else {
            "other"
        };
        let command = match engine {
            Engine::Postgresql => vec!["psql", "-Atq", account],
            Engine::Mariadb => vec![
                "mariadb",
                "--defaults-extra-file=/hostrix/conf/root.cnf",
                "-N",
                account,
            ],
            _ => vec![
                "mysql",
                "--defaults-extra-file=/hostrix/conf/root.cnf",
                "-N",
                account,
            ],
        };
        let name = format!("{}-i", container(other));
        docker_says(&[&["exec", "-i", &name][..], &command].concat(), what)
    };
    let about = dir.path().join(format!("databases/{other}/about.json"));
    let mut said: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&about).unwrap()).unwrap();
    if engine != Engine::Postgresql {
        there_is("CREATE TABLE half (a int);\n");
    }
    said["import"] = serde_json::json!({ "nth": 1, "whole": false });
    std::fs::write(&about, said.to_string()).unwrap();
    settled(&world, other).await;
    let left =
        there_is("SELECT COUNT(*) FROM information_schema.tables WHERE table_name = 'half';\n");
    assert_eq!(left, "0");
    let one = world.get(other).await.0;
    let ask = Ask::Import(Secret::new(address.clone()));
    world
        .databases
        .ask("again", None, &one, None, ask)
        .await
        .unwrap();
    settled(&world, other).await;
    let done = world.get(other).await.1.seen.imported.unwrap();
    assert_eq!((done.error, done.arrived.tables), (None, 1));
    for id in [id, twin, other] {
        server.remove(id).await.unwrap();
    }
    drop(there);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_engine_takes_what_another_holds() {
    if wanted().is_empty() {
        println!("skipped: HOSTRIX_DATABASES says no engine");
        return;
    }
    let docker = docker();
    let sql = [Engine::Postgresql, Engine::Mariadb, Engine::Mysql];
    for engine in wanted().into_iter().filter(|one| sql.contains(one)) {
        takes_another(engine, &docker).await;
    }
}
