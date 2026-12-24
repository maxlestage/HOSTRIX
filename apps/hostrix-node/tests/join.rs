//! hostrix-node, the program, joins a Control Plane: registered, it dials
//! out over mutual TLS, is welcomed and sends its heartbeats with what the
//! machine has free. (Refusals are tested with the registry, in
//! hostrix-nodes.)

#![allow(clippy::unwrap_used)]

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::SystemClock;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_nodes::Registry;

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn state_of(stores: &Stores, name: &str, wanted: &str) -> bool {
    for _ in 0..150 {
        if stores.nodes().get(name).await.unwrap().state == wanted {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn a_registered_node_joins_and_beats() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
    let registry = Registry::open(
        &dir.path().join("cluster"),
        stores.clone(),
        Arc::new(SystemClock),
        Arc::new(hostrix_contracts::events::NoEvents),
        Duration::from_secs(30),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepting = registry.clone();
    tokio::spawn(async move { accepting.accept(listener).await });

    let enrollment = registry.register("test-node", None).await.unwrap();
    let file = dir.path().join("node.json");
    std::fs::write(&file, serde_json::to_vec(&enrollment).unwrap()).unwrap();
    let node = Killed(
        Command::new(env!("CARGO_BIN_EXE_hostrix-node"))
            .args(["--enrollment", file.to_str().unwrap()])
            .args(["--control", &format!("127.0.0.1:{port}")])
            .args(["--data-dir", dir.path().join("node").to_str().unwrap()])
            .args(["--ports", "39200-39299", "--heartbeat-secs", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    assert!(
        state_of(&stores, "test-node", "online").await,
        "never online"
    );
    let seen = stores.nodes().get("test-node").await.unwrap();
    assert_eq!(
        seen.protocol,
        hostrix_agent_protocol::VERSIONS
            .last()
            .map(|v| i64::from(*v))
    );
    assert_eq!(seen.software.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    // A heartbeat said what the machine has free.
    let mut measured = false;
    for _ in 0..50 {
        let capacity = stores.nodes().get("test-node").await.unwrap().capacity;
        if capacity.contains("\"ports\":100") {
            measured = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(measured, "no heartbeat with the capacity");
    drop(node);
}

/// Opens two ports, then becomes the program given with them, as systemd
/// does with `hostrix-edge.socket`.
const AS_SYSTEMD: &str = r#"
import os, socket, sys
sockets = [socket.create_server(("127.0.0.1", 0)) for _ in range(2)]
ports = [s.getsockname()[1] for s in sockets]
print(*ports, flush=True)
kept = [os.dup2(s.fileno(), 30 + i) for i, s in enumerate(sockets)]
for i, fd in enumerate(kept):
    os.dup2(fd, 3 + i, inheritable=True)
env = dict(os.environ, LISTEN_FDS="2", LISTEN_PID=str(os.getpid()))
more = ["--edge-http", f"127.0.0.1:{ports[0]}", "--edge-https", f"127.0.0.1:{ports[1]}"]
os.execve(sys.argv[1], sys.argv[1:] + more, env)
"#;

#[tokio::test]
async fn an_edge_takes_the_ports_it_is_given() {
    use std::io::BufRead as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let registry = Registry::open(
        &dir.path().join("cluster"),
        Stores::new(Arc::new(db), Arc::new(SystemClock)),
        Arc::new(SystemClock),
        Arc::new(hostrix_contracts::events::NoEvents),
        Duration::from_secs(30),
    )
    .unwrap();
    let enrollment = registry.register("edge", None).await.unwrap();
    let file = dir.path().join("node.json");
    std::fs::write(&file, serde_json::to_vec(&enrollment).unwrap()).unwrap();
    // Its server is not there: it answers all the same.
    let mut program = Command::new("python3")
        .args(["-c", AS_SYSTEMD, env!("CARGO_BIN_EXE_hostrix-node")])
        .args(["--enrollment", file.to_str().unwrap()])
        .args(["--control", "127.0.0.1:1"])
        .arg("--data-dir")
        .arg(dir.path().join("data"))
        .args(["--ports", "39910-39919"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut out = std::io::BufReader::new(program.stdout.take().unwrap());
    out.read_line(&mut said).unwrap();
    let _killed = Killed(program);
    let ports: Vec<u16> = said.split(' ').map(|p| p.trim().parse().unwrap()).collect();

    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", ports[0]))
        .await
        .unwrap();
    socket
        .write_all(b"GET / HTTP/1.1\r\nHost: nobody.test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    // Asked before it was ready: it waits in the queue, it is not refused.
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(20), socket.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
}

#[test]
fn a_file_that_is_not_an_enrollment_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("node.json");
    std::fs::write(&file, "{}").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hostrix-node"))
        .args([
            "--enrollment",
            file.to_str().unwrap(),
            "--control",
            "127.0.0.1:1",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not an enrollment"));
}
