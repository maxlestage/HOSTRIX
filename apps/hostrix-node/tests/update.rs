//! The program of the nodes replaced for real: two `hostrix-node` programs,
//! one running an instance, are given a newer one, signed, one after the
//! other; each starts on it with its instances. Then a release whose program
//! does not start: the first node goes back to the program before, the
//! second is not touched, and the Control Plane is told to stay.
//!
//! The newer program is this one with another version written in it.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostrix_agent_protocol::{Command as NodeCommand, Outcome, VERSIONS};
use hostrix_contracts::model::{
    Artifact, ExecutionMode, HealthCheck, InstanceSpec, ResourceLimits,
};
use hostrix_contracts::node::HealthWatch;
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{AppId, BuildId, InstanceId, ReleaseId};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_nodes::Registry;
use hostrix_nodes::rollout::{Phase, Precaution, Preparation, Rollout, StepState};
use hostrix_update::{ARCH, ARCHIVE, DirReleases, Keys, MANIFEST, Release, ReleaseKey, SIGNATURE};

/// A node program started again when it ends, as systemd does; killed when
/// dropped.
struct Kept {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Child>>,
    watching: Option<std::thread::JoinHandle<()>>,
}

impl Kept {
    fn start(command: impl Fn() -> Command + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(command().spawn().unwrap()));
        let watching = std::thread::spawn({
            let (stop, child) = (Arc::clone(&stop), Arc::clone(&child));
            move || {
                while !stop.load(Ordering::SeqCst) {
                    {
                        let mut child = child.lock().unwrap();
                        if child.try_wait().unwrap().is_some() {
                            *child = command().spawn().unwrap();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Kept {
            stop,
            child,
            watching: Some(watching),
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(watching) = self.watching.take() {
            let _ = watching.join();
        }
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[derive(Debug)]
struct Backup;

#[async_trait::async_trait]
impl Precaution for Backup {
    async fn take(&self) -> HostrixResult<String> {
        Ok("hostrix-1.hxb".into())
    }
}

/// This program, saying it is `version` (as long as its own); without its
/// symbols, as one published: hundreds of MiB otherwise.
fn said(version: &str, dir: &Path) -> Vec<u8> {
    let stripped = dir.join("hostrix-node.stripped");
    let done = Command::new("strip")
        .arg("-o")
        .arg(&stripped)
        .arg(env!("CARGO_BIN_EXE_hostrix-node"))
        .status()
        .unwrap();
    assert!(done.success(), "strip (binutils) failed");
    let mut bytes = std::fs::read(&stripped).unwrap();
    let own = concat!("hostrix-node/", env!("CARGO_PKG_VERSION")).as_bytes();
    let new = format!("hostrix-node/{version}").into_bytes();
    assert_eq!(own.len(), new.len());
    let mut changed = 0;
    let mut at = 0;
    while let Some(found) = bytes[at..].windows(own.len()).position(|w| w == own) {
        at += found;
        bytes[at..at + new.len()].copy_from_slice(&new);
        changed += 1;
    }
    assert!(changed > 0, "the version is not in the program");
    bytes
}

/// Publishes `program` as the release `version`, signed.
fn publish(dir: &Path, key: &ReleaseKey, version: &str, program: &[u8]) {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_size(program.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, format!("{ARCHIVE}/hostrix-node"), program)
        .unwrap();
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let release = Release::describe(version, &[(ARCH, &archive)], VERSIONS).unwrap();
    let signed = key.sign(&serde_json::to_string(&release).unwrap());
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(format!("{ARCHIVE}.tar.gz")), archive).unwrap();
    std::fs::write(dir.join(MANIFEST), signed.manifest).unwrap();
    std::fs::write(dir.join(SIGNATURE), signed.signature).unwrap();
}

struct World {
    dir: tempfile::TempDir,
    stores: Stores,
    registry: Registry,
    port: u16,
}

impl World {
    async fn node(&self, name: &str, ports: &'static str) -> Kept {
        let enrollment = self.registry.register(name, None).await.unwrap();
        let file = self.dir.path().join(format!("{name}.json"));
        std::fs::write(&file, serde_json::to_vec(&enrollment).unwrap()).unwrap();
        let data: PathBuf = self.dir.path().join(name);
        let control = format!("127.0.0.1:{}", self.port);
        Kept::start(move || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_hostrix-node"));
            command
                .arg("--enrollment")
                .arg(&file)
                .arg("--data-dir")
                .arg(&data)
                .args(["--control", &control, "--ports", ports])
                .args(["--heartbeat-secs", "1"])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command
        })
    }

    async fn ask(&self, name: &str, command: NodeCommand) -> Outcome {
        let outcome = self
            .registry
            .command(name, command, Duration::from_secs(20))
            .await
            .unwrap();
        if let Outcome::Failed { error } = &outcome {
            panic!("{name}: {error}");
        }
        outcome
    }

    async fn software(&self, name: &str) -> Option<String> {
        self.stores.nodes().get(name).await.unwrap().software
    }
}

async fn ended(rollout: &Rollout, version: &str) -> Preparation {
    rollout.begin(version, false).unwrap();
    for _ in 0..600 {
        let now = rollout.preparation().unwrap();
        if now.ended_at.is_some() {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never ended: {rollout:?}");
}

/// Whether something answers on `port`.
async fn answers(port: u16) -> bool {
    tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn nodes_are_updated_one_by_one_and_a_bad_program_goes_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
    let (key, _) = ReleaseKey::generate().unwrap();
    let keys = Keys::parse(&[key.public()]).unwrap();
    let registry = Registry::open(
        &dir.path().join("cluster"),
        stores.clone(),
        Arc::new(SystemClock),
        Arc::new(hostrix_contracts::events::NoEvents),
        Duration::from_secs(30),
    )
    .unwrap()
    .with_release_keys(keys.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let world = World {
        port: listener.local_addr().unwrap().port(),
        dir,
        stores,
        registry: registry.clone(),
    };
    tokio::spawn(async move { registry.accept(listener).await });
    let first = world.node("node-a", "31600-31649").await;
    let second = world.node("node-b", "31650-31699").await;
    for name in ["node-a", "node-b"] {
        for _ in 0..150 {
            if world.registry.connected(name) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(world.registry.connected(name), "{name} never came");
    }

    // An application on node-a, kept by it.
    let (app, instance) = (AppId::new(), InstanceId::new());
    let Outcome::Port { port } = world
        .ask("node-a", NodeCommand::Reserve { app, instance })
        .await
    else {
        panic!("no port");
    };
    let served = world.dir.path().join("served");
    std::fs::create_dir_all(&served).unwrap();
    let spec = Box::new(InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance,
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: served.display().to_string(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("exec python3 -m http.server --bind 127.0.0.1 $PORT".into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    });
    let watch = HealthWatch {
        check: HealthCheck::Tcp,
        interval: Duration::from_millis(200),
        timeout: Duration::from_secs(2),
        grace: Duration::from_secs(20),
        healthy_threshold: 1,
        unhealthy_threshold: 5,
        dir: None,
        env: BTreeMap::new(),
        asked: false,
    };
    world
        .ask("node-a", NodeCommand::Start { spec: spec.clone() })
        .await;
    world
        .ask(
            "node-a",
            NodeCommand::WaitHealthy {
                instance,
                port,
                watch: watch.clone(),
            },
        )
        .await;
    world
        .ask(
            "node-a",
            NodeCommand::Keep {
                spec,
                watch,
                restart: true,
            },
        )
        .await;
    let running = async |count: i64| {
        // Longer than it takes: the machine may be busy with other tests.
        for _ in 0..600 {
            if world.stores.nodes().get("node-a").await.unwrap().instances == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("never {count} instance(s)");
    };
    running(1).await;

    // A newer release, signed: one node, then the other.
    let releases = world.dir.path().join("releases");
    publish(&releases, &key, "9.9.9", &said("9.9.9", world.dir.path()));
    let rollout = Rollout::new(
        Arc::new(DirReleases(releases.clone())),
        keys,
        env!("CARGO_PKG_VERSION"),
        Arc::new(Backup),
        Arc::new(SystemClock),
    )
    .with_nodes(world.registry.clone(), Duration::from_secs(40));
    let now = ended(&rollout, "9.9.9").await;
    assert_eq!(now.phase, Phase::Ready, "{now:?}");
    assert!(now.nodes.iter().all(|s| s.state == StepState::Updated));
    for name in ["node-a", "node-b"] {
        assert_eq!(world.software(name).await.as_deref(), Some("9.9.9"));
        assert!(!world.stores.nodes().settings(name).await.unwrap().held);
    }
    // Its application goes on, started again by the new program.
    running(1).await;
    let Outcome::Instances { instances } =
        world.ask("node-a", NodeCommand::Instances { app }).await
    else {
        panic!("no instances");
    };
    assert_eq!(instances.len(), 1);
    assert!(answers(instances[0].port).await);

    // One that says its version, then never starts.
    publish(
        &releases,
        &key,
        "9.9.10",
        b"#!/bin/sh\n[ \"$1\" = --version ] && echo hostrix-node 9.9.10 && exit 0\nexit 1\n",
    );
    let now = ended(&rollout, "9.9.10").await;
    assert_eq!(now.phase, Phase::Failed, "{now:?}");
    let why = now.error.unwrap();
    assert!(why.contains("came back on 9.9.9"), "{why}");
    let states: Vec<_> = now.nodes.iter().map(|s| s.state).collect();
    assert_eq!(states, [StepState::Failed, StepState::Waiting]);
    for name in ["node-a", "node-b"] {
        assert_eq!(world.software(name).await.as_deref(), Some("9.9.9"));
        assert!(!world.stores.nodes().settings(name).await.unwrap().held);
    }
    running(1).await;
    // Nothing left behind: a node killed leaves its instances running.
    world
        .ask(
            "node-a",
            NodeCommand::Retire {
                instance,
                grace: Duration::from_secs(2),
            },
        )
        .await;
    drop((first, second));
}
