//! hostrixd as a program: its configuration checks, and a start then a clean stop.

#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_hostrixd");

fn hostrixd() -> Command {
    let mut cmd = Command::new(BIN);
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        cmd.env_remove(key);
    }
    cmd
}

#[test]
fn checks_the_example_configuration() {
    let example = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config/hostrix.example.toml"
    );
    let out = hostrixd()
        .args(["--config", example, "--check-config"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("is valid"));
}

#[test]
fn checks_the_key_of_the_github_app() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hostrix.toml");
    let key = dir.path().join("github.pem");
    std::fs::write(
        &file,
        format!(
            "[github]\napp_id = 1\nprivate_key_path = {:?}\nwebhook_secret = \"s3cr3t\"\n",
            key.display().to_string()
        ),
    )
    .unwrap();
    let check = || {
        hostrixd()
            .args(["--check-config", "--config"])
            .arg(&file)
            .output()
            .unwrap()
    };
    let out = check();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("github.pem"), "{err}");
    std::fs::write(&key, "not a key").unwrap();
    let out = check();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("private key of the GitHub App is not valid"),
        "{err}"
    );
}

#[test]
fn explains_a_wrong_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hostrix.toml");
    std::fs::write(&file, "[builds]\nmax_parallel = 0\n").unwrap();
    let out = hostrixd()
        .args(["--check-config", "--config"])
        .arg(&file)
        .env("HOSTRIX_PROXY__HTTP_PORT", "443")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("2 problem(s)"), "{err}");
    assert!(
        err.contains("max_parallel") && err.contains("both 443"),
        "{err}"
    );
}

#[test]
fn prints_the_configuration_without_secrets() {
    let out = hostrixd()
        .arg("--print-config")
        .env("HOSTRIX_CONFIG", "/nonexistent/hostrix.toml")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a missing file given explicitly is an error"
    );

    let out = hostrixd()
        .arg("--print-config")
        .env("HOSTRIX_GITHUB__APP_ID", "7")
        .env("HOSTRIX_GITHUB__PRIVATE_KEY_PATH", "/etc/hostrix/gh.pem")
        .env("HOSTRIX_GITHUB__WEBHOOK_SECRET", "topsecret")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        text.contains("app_id = 7") && !text.contains("topsecret"),
        "{text}"
    );
}

/// Kills hostrixd if the test stops halfway (a failure): forgotten once it
/// has stopped by itself.
struct KillOnDrop(u32);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-KILL", &self.0.to_string()])
            .status();
    }
}

/// A GET over a plain socket: the answer, headers and body.
fn http_get(addr: &str, path: &str) -> std::io::Result<String> {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: hostrix-test\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer)
}

#[cfg(unix)]
#[test]
fn starts_then_stops_cleanly_on_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let dashboard = dir.path().join("dashboard");
    std::fs::create_dir_all(&dashboard).unwrap();
    std::fs::write(dashboard.join("index.html"), "<title>HOSTRIX</title>").unwrap();
    let mut child = hostrixd()
        .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
        .env("HOSTRIX_LOG__FORMAT", "json")
        .env("HOSTRIX_API__LISTEN", "127.0.0.1:0")
        .env("HOSTRIX_API__DASHBOARD_DIR", &dashboard)
        .env("HOSTRIX_PROXY__HTTP_PORT", "24310")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let guard = KillOnDrop(child.id());
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut before = Vec::new();
    let mut ready = String::new();
    for line in lines.by_ref() {
        let line = line.unwrap();
        if line.contains("hostrixd is ready") {
            ready = line;
            break;
        }
        assert!(
            before.len() < 20,
            "hostrixd never said it was ready: {before:?}"
        );
        before.push(line);
    }
    assert!(
        before.iter().any(|l| l.contains("database open")),
        "{before:?}"
    );
    assert!(
        before.iter().any(|l| l.contains("audit log intact")),
        "{before:?}"
    );
    assert!(dir.path().join("db").is_dir() && dir.path().join("backups").is_dir());
    assert!(
        dir.path().join("secrets/database.key").is_file(),
        "the database key is made"
    );

    // The API answers on the port it opened.
    let ready: serde_json::Value = serde_json::from_str(&ready).unwrap();
    let api = ready["fields"]["api"].as_str().unwrap().to_string();
    let health = http_get(&api, "/health").unwrap();
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    assert!(health.contains(r#""status":"ok""#), "{health}");
    let page = http_get(&api, "/").unwrap();
    assert!(
        page.starts_with("HTTP/1.1 200") && page.contains("<title>HOSTRIX</title>"),
        "{page}"
    );
    let info = http_get(&api, "/v1/info").unwrap();
    assert!(info.contains(r#""name":"HOSTRIX""#), "{info}");
    // hostrix-agent is known by the file only root and hostrixd read.
    let key = dir.path().join("agent.token");
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&key).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    let key = std::fs::read_to_string(&key).unwrap();
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(&api).unwrap();
    write!(
        stream,
        "GET /v1/updates HTTP/1.1\r\nhost: {api}\r\nauthorization: Bearer {}\r\nconnection: close\r\n\r\n",
        key.trim()
    )
    .unwrap();
    let mut updates = String::new();
    stream.read_to_string(&mut updates).unwrap();
    assert!(updates.starts_with("HTTP/1.1 200"), "{updates}");
    assert!(updates.contains(r#""preparation":null"#), "{updates}");
    let refused = http_get(&api, "/v1/updates").unwrap();
    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    // The reverse proxy listens on its port, and knows no application yet.
    let proxied = http_get("127.0.0.1:24310", "/").unwrap();
    assert!(proxied.starts_with("HTTP/1.1 404"), "{proxied}");
    assert!(proxied.contains("no application at 127.0.0.1"), "{proxied}");

    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "hostrixd did not stop"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    std::mem::forget(guard);
    assert!(status.success());
    let rest: Vec<String> = lines.map_while(Result::ok).collect();
    assert!(rest.iter().any(|l| l.contains("SIGTERM")), "{rest:?}");
    assert!(
        rest.last().is_some_and(|l| l.contains("hostrixd stopped")),
        "{rest:?}"
    );
    assert!(
        rest.iter().any(|l| l.contains("database backed up")),
        "{rest:?}"
    );
    let head = std::fs::read_to_string(dir.path().join("backups/audit-head.json")).unwrap();
    assert!(
        head.contains("\"seq\": 2"),
        "start and stop are audited: {head}"
    );
    // The log is copied apart from the database, entry by entry.
    let copy =
        std::fs::read_to_string(dir.path().join("backups/audit/audit-000000000001.jsonl")).unwrap();
    let copied: Vec<&str> = copy.lines().collect();
    assert_eq!(copied.len(), 2, "{copy}");
    assert!(copied[0].contains("system.start") && copied[1].contains("system.stop"));

    // The disk of the database is lost: the backup is restored, once.
    let backup = dir.path().join("backups/database");
    std::fs::remove_dir_all(dir.path().join("db")).unwrap();
    let restore = || {
        hostrixd()
            .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
            .arg("--restore")
            .arg(&backup)
            .output()
            .unwrap()
    };
    let out = restore();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        std::fs::read_dir(dir.path().join("db"))
            .unwrap()
            .next()
            .is_some()
    );
    let again = restore();
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stdout).contains("is not empty"));

    // And the next start finds the audit log whole, up to the head kept.
    let mut child = hostrixd()
        .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
        .env("HOSTRIX_LOG__FORMAT", "json")
        .env("HOSTRIX_API__LISTEN", "127.0.0.1:0")
        .env("HOSTRIX_PROXY__HTTP_PORT", "24310")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let guard = KillOnDrop(child.id());
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut seen = Vec::new();
    for line in lines.map_while(Result::ok) {
        let ready = line.contains("hostrixd is ready");
        seen.push(line);
        if ready || seen.len() > 20 {
            break;
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();
    std::mem::forget(guard);
    assert!(
        seen.iter()
            .any(|l| l.contains("audit log intact") && l.contains("\"entries\":2")),
        "{seen:?}"
    );
}

#[test]
fn creates_the_owner_once_with_a_password_from_the_input() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let create = |password: &str| {
        let mut child = hostrixd()
            .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
            .args(["--create-owner", "max@example.com", "--name", "Max"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
        child.wait_with_output().unwrap()
    };
    let weak = create("short");
    assert!(!weak.status.success());
    assert!(String::from_utf8_lossy(&weak.stderr).contains("12 characters"));
    let made = create("correct horse battery staple");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    assert!(String::from_utf8_lossy(&made.stdout).contains("max@example.com is created"));
    let again = create("correct horse battery staple");
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("only once"));
}

#[cfg(unix)]
#[test]
fn sighup_reloads_the_proxy_without_stopping() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hostrix.toml");
    let config = |max_body: u32| {
        format!(
            "[paths]\ndata_dir = \"{}\"\n[api]\nlisten = \"127.0.0.1:0\"\n[log]\nformat = \"json\"\n[proxy]\nhttp_port = 43212\nmax_body_mib = {max_body}\n",
            dir.path().display()
        )
    };
    std::fs::write(&file, config(100)).unwrap();
    let mut child = hostrixd()
        .arg("--config")
        .arg(&file)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let guard = KillOnDrop(child.id());
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut wait_for = |text: &str| {
        for line in lines.by_ref() {
            let line = line.unwrap();
            if line.contains(text) {
                return line;
            }
        }
        panic!("hostrixd never said {text:?}");
    };
    wait_for("hostrixd is ready");
    let hup = || {
        assert!(
            Command::new("kill")
                .args(["-HUP", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    };

    std::fs::write(&file, config(5)).unwrap();
    hup();
    let reloaded = wait_for("proxy limits reloaded");
    assert!(reloaded.contains("max_body: 5242880"), "{reloaded}");
    wait_for("configuration reloaded");

    // A mistake is refused; hostrixd keeps running on what it had.
    std::fs::write(&file, config(0)).unwrap();
    hup();
    let refused = wait_for("configuration not reloaded");
    assert!(refused.contains("max_body_mib"), "{refused}");
    assert!(child.try_wait().unwrap().is_none(), "still running");

    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(10), "did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::mem::forget(guard);
}

#[cfg(unix)]
#[test]
fn a_lost_server_comes_back_from_its_backup() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = dir.path().join("hostrix.toml");
    std::fs::write(
        &file,
        format!(
            "[paths]\ndata_dir = \"{}\"\n[api]\nlisten = \"127.0.0.1:0\"\n[log]\nformat = \"json\"\n[proxy]\nhttp_port = 43213\n[backups]\ndir = \"{}\"\n",
            data.display(),
            dir.path().join("disk2").display()
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        use std::io::Write as _;
        let mut child = hostrixd()
            .arg("--config")
            .arg(&file)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"correct horse battery staple\n")
            .unwrap();
        child.wait_with_output().unwrap()
    };
    // A server with an owner, and a volume.
    let made = run(&["--create-owner", "max@example.com", "--name", "Max"]);
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let volume = data.join("volumes/app_0123456789abcdef0123456789abcdef/data");
    std::fs::create_dir_all(&volume).unwrap();
    std::fs::write(volume.join("orders"), "order 1").unwrap();

    let backup = run(&["--backup-now"]);
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stdout)
    );
    let stdout = String::from_utf8_lossy(&backup.stdout);
    let name = stdout
        .lines()
        .find(|l| l.starts_with("hostrix-") && l.ends_with(".hxb"))
        .unwrap()
        .to_owned();
    assert!(stdout.contains("proved to restore"), "{stdout}");
    let listed = run(&["--list-backups"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&name));
    // The audit log went with it, apart: its copy is listed beside the
    // backups, and comes back readable.
    let copies = run(&["--audit-copies"]);
    let copies = String::from_utf8_lossy(&copies.stdout).into_owned();
    let copy = copies
        .lines()
        .filter_map(|l| l.split('\t').next())
        .find(|n| n.starts_with("audit-") && n.ends_with("-000000000001.jsonl"))
        .unwrap_or_else(|| panic!("no copy of the audit log: {copies}"))
        .to_owned();
    let sealed = std::fs::read(dir.path().join("disk2").join(format!("{copy}.hxa"))).unwrap();
    assert!(!sealed.windows(14).any(|w| w == b"user.bootstrap"));
    let fetched = run(&["--fetch-audit-copy", &copy]);
    assert!(
        fetched.status.success(),
        "{}",
        String::from_utf8_lossy(&fetched.stdout)
    );
    let entries = std::fs::read_to_string(data.join("backups/audit-fetched").join(&copy)).unwrap();
    assert!(entries.contains("user.bootstrap"), "{entries}");
    // A name that is not one of them is refused, nothing written elsewhere.
    assert!(
        !run(&["--fetch-audit-copy", "../../etc/passwd"])
            .status
            .success()
    );

    // The disk is lost, but for the keys (kept elsewhere by the owner).
    for gone in ["db", "volumes", "snapshots"] {
        let _ = std::fs::remove_dir_all(data.join(gone));
    }
    let restored = run(&["--restore-backup", &name]);
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(volume.join("orders")).unwrap(),
        "order 1"
    );
    // The owner is back: creating it again is refused.
    let again = run(&["--create-owner", "max@example.com", "--name", "Max"]);
    assert!(!again.status.success());
    // A second restore into the database now there is refused.
    assert!(!run(&["--restore-backup", &name]).status.success());

    // One application alone: its volumes, the others left as they are.
    let shop = {
        use hostrix_database::{Database, DatabaseOptions, stores};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let options = DatabaseOptions::new(data.join("db"), data.join("secrets/database.key"));
            let database = std::sync::Arc::new(Database::open(options).unwrap());
            let clock = std::sync::Arc::new(hostrix_core::clock::SystemClock);
            let app = stores::Stores::new(database.clone(), clock)
                .apps()
                .create(stores::NewApp::new("shop"))
                .await
                .unwrap();
            database.close().unwrap();
            data.join("volumes").join(app.id.to_string()).join("data")
        })
    };
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::write(shop.join("orders"), "shop 1").unwrap();
    let from_before = run(&["--restore-backup", &name, "--into", "shop"]);
    assert!(!from_before.status.success(), "it holds nothing of shop");
    let backup = run(&["--backup-now"]);
    let name = String::from_utf8_lossy(&backup.stdout)
        .lines()
        .find(|l| l.starts_with("hostrix-") && l.ends_with(".hxb"))
        .unwrap()
        .to_owned();
    std::fs::write(shop.join("orders"), "shop 2").unwrap();
    std::fs::write(volume.join("orders"), "order 2").unwrap();
    let restored = run(&[
        "--restore-backup",
        &name,
        "--into",
        "shop",
        "--volume",
        "data",
    ]);
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stdout)
    );
    let read = |dir: &std::path::Path| std::fs::read_to_string(dir.join("orders")).unwrap();
    assert_eq!(read(&shop), "shop 1");
    assert_eq!(read(&volume), "order 2");
    // What was replaced is kept: brought back from its own backup.
    let own = std::fs::read_dir(dir.path().join("disk2"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|n| n.starts_with("app_"))
        .unwrap();
    assert!(
        run(&["--restore-backup", &own, "--into", "shop"])
            .status
            .success()
    );
    assert_eq!(read(&shop), "shop 2");
    assert!(
        !run(&["--restore-backup", &own, "--into", "nobody"])
            .status
            .success()
    );
}

/// Every file under `dir`, with what it holds.
fn contents(dir: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(contents(&path));
        } else {
            let held = std::fs::read(&path).unwrap();
            found.insert(path, held);
        }
    }
    found
}

/// Flips bytes all along every large file under `dir`: a disk that rots.
fn rot(dir: &std::path::Path) {
    for (path, mut held) in contents(dir) {
        if held.len() < 4096 {
            continue;
        }
        for at in (4096..held.len()).step_by(512) {
            held[at] ^= 0xff;
        }
        std::fs::write(path, held).unwrap();
    }
}

fn moved_aside(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("db.damaged-")
        })
        .count()
}

#[cfg(unix)]
#[test]
fn a_damaged_database_comes_back_from_its_snapshot_once_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let start = || {
        let mut child = hostrixd()
            .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
            .env("HOSTRIX_LOG__FORMAT", "json")
            .env("HOSTRIX_API__LISTEN", "127.0.0.1:0")
            .env("HOSTRIX_PROXY__HTTP_PORT", "24340")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let guard = KillOnDrop(child.id());
        let mut said = Vec::new();
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let ready = line.contains("hostrixd is ready");
            said.push(line);
            if ready {
                break;
            }
        }
        // Its last snapshot is made when it stops.
        assert!(
            Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        child.wait().unwrap();
        std::mem::forget(guard);
        said
    };
    let said = start();
    assert!(said.last().unwrap().contains("is ready"), "{said:?}");
    let database = dir.path().join("db");
    let marker = dir.path().join("restore-snapshot");

    // Allowed by an owner: hostrixd left this file, then stopped.
    rot(&database);
    std::fs::write(&marker, "").unwrap();
    let said = start();
    assert!(
        said.iter()
            .any(|l| l.contains("the database is back as it was")),
        "{said:?}"
    );
    assert!(said.last().unwrap().contains("is ready"), "{said:?}");
    assert!(!marker.exists(), "once");
    assert_eq!(moved_aside(dir.path()), 1, "the damaged one is kept");
    let sound = hostrixd()
        .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
        .arg("--check-integrity")
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&sound.stdout).contains("database: sound"),
        "{sound:?}"
    );

    // The snapshot is no better: what was there stays, as it was.
    rot(&dir.path().join("backups"));
    let before = contents(&database);
    let refused = hostrixd()
        .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
        .arg("--restore-snapshot")
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(contents(&database), before, "untouched");
    assert_eq!(moved_aside(dir.path()), 1);
}

#[test]
fn the_doctor_examines_the_server_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hostrix.toml");
    let data = dir.path().join("data");
    // Ports nobody listens on, so that what it says does not depend on
    // what else runs here; those of the applications are below the ones the
    // system picks.
    let free = || {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    std::fs::write(
        &file,
        format!(
            "[paths]\ndata_dir = {:?}\n[api]\nlisten = \"127.0.0.1:{}\"\n[proxy]\nhttp_port = {}\nhttps_port = {}\n\
             app_port_start = 21000\napp_port_end = 21999\n\
             [network]\nservice_port_start = 22000\nservice_port_end = 22999\n\
             [backups]\npassphrase = \"nobody should read this\"\ndir = {:?}\n",
            data.display().to_string(),
            free(),
            free(),
            free(),
            dir.path().join("backups").display().to_string(),
        ),
    )
    .unwrap();
    let out = hostrixd()
        .args(["--doctor", "--json", "--config"])
        .arg(&file)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let report: serde_json::Value = serde_json::from_str(&said)
        .unwrap_or_else(|e| panic!("{e}: {said}{}", String::from_utf8_lossy(&out.stderr)));
    let findings = report["findings"].as_array().unwrap();
    let of = |area: &str, what: &str| {
        findings
            .iter()
            .rfind(|f| f["area"] == area && f["what"] == what)
            .unwrap_or_else(|| panic!("nothing about {area} / {what}: {said}"))
    };
    for area in [
        "configuration",
        "permissions",
        "ports",
        "docker",
        "storage",
        "database",
        "backups",
        "plugins",
        "agents",
        "versions",
    ] {
        assert!(findings.iter().any(|f| f["area"] == area), "{area}: {said}");
    }
    assert_eq!(of("database", "file")["verdict"], "ok", "none yet");
    assert_eq!(
        of("permissions", "data")["verdict"],
        "warning",
        "not made yet"
    );
    // The folder of the backups is not there: a problem, and the exit code says so.
    assert_eq!(of("backups", "folder")["verdict"], "problem");
    assert!(of("backups", "folder")["advice"].is_string());
    assert_eq!(report["verdict"], "problem");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        of("versions", "hostrixd")["message"],
        env!("CARGO_PKG_VERSION")
    );
    // No secret, and nothing was made: no data, no key, no database.
    assert!(!said.contains("nobody should read this"), "{said}");
    assert!(!data.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    // To read: the same, in words.
    let out = hostrixd()
        .args(["--doctor", "--config"])
        .arg(&file)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.starts_with("HOSTRIX doctor · hostrixd "), "{said}");
    assert!(said.contains("\nbackups\n  problem  folder: "), "{said}");
    assert!(said.contains(" problem(s), "), "{said}");
    assert_eq!(out.status.code(), Some(1));

    // A configuration that is wrong is said first, as everywhere.
    std::fs::write(&file, "[builds]\nmax_parallel = 0\n").unwrap();
    let out = hostrixd()
        .args(["--doctor", "--config"])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("max_parallel"));
    // --json goes with --doctor only.
    let out = hostrixd().arg("--json").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn the_unit_leaves_hostrixd_its_cgroup_and_its_namespaces() {
    let unit = include_str!("../../../packaging/hostrixd.service");
    let has = |line: &str| unit.lines().any(|l| l == line);
    for kept in [
        "Delegate=cpu memory pids",
        "CapabilityBoundingSet=",
        "NoNewPrivileges=true",
        "ProtectSystem=strict",
        "ProtectHome=true",
    ] {
        assert!(has(kept), "{kept}");
    }
    // Each would take back what the sandbox and the limits need.
    for key in [
        "ProtectControlGroups=",
        "ProtectKernelTunables=",
        "RestrictNamespaces=",
    ] {
        assert!(!unit.lines().any(|l| l.starts_with(key)), "{key}");
    }
}

/// Answers 200 to whatever is sent to it, and gives back what that was.
fn hook() -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (send, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let _ = send.send(String::from_utf8(body).unwrap());
            let _ = reader
                .into_inner()
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    });
    (format!("http://{address}/in"), received)
}

#[cfg(unix)]
#[test]
fn without_a_cgroup_the_plugins_wait_and_the_rest_works() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hostrix.toml");
    let data = dir.path().join("data");
    let (key, _) = hostrix_update::ReleaseKey::generate().unwrap();
    let (address, received) = hook();
    std::fs::write(
        &file,
        format!(
            r#"
[paths]
data_dir = {:?}
[log]
format = "json"
[api]
listen = "127.0.0.1:0"
[proxy]
http_port = 24311
app_port_start = 24320
app_port_end = 24329
[network]
service_port_start = 24330
service_port_end = 24339
[plugins]
enabled = true
[[plugins.publishers]]
name = "acme"
keys = ["{}"]
plugins = ["pager"]
[[alerts.channels]]
name = "phone"
kind = "plugin"
plugin = "pager"
[[alerts.channels]]
name = "hook"
kind = "webhook"
url = "{address}"
"#,
            data.display().to_string(),
            key.public()
        ),
    )
    .unwrap();
    let password = "correct horse battery staple";
    let mut owner = common::hostrixd(&file)
        .args(["--create-owner", "max@example.com"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(owner.stdin.take().unwrap(), "{password}").unwrap();
    assert!(owner.wait().unwrap().success());

    // As started by hand, wherever the tests run.
    let mut command = common::hostrixd(&file);
    command.env_remove("INVOCATION_ID");
    let (guard, api) = common::start_command(command);
    let ask = |method: &str, path: &str, token: &str, body: &serde_json::Value| {
        let headers = [("authorization", token)];
        let (status, text) = common::api(&api, method, path, &headers, &body.to_string());
        let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
        (status, answer)
    };
    let nothing = serde_json::json!({});
    let (status, signed) = ask(
        "POST",
        "/v1/auth/sign-in",
        "",
        &serde_json::json!({ "email": "max@example.com", "password": password }),
    );
    assert_eq!(status, 201, "{signed}");
    let token = format!("Bearer {}", signed["token"].as_str().unwrap());

    // It says that they are on, that none runs, and why.
    let (status, all) = ask("GET", "/v1/plugins", &token, &nothing);
    assert_eq!(status, 200, "{all}");
    assert_eq!(all["enabled"], true, "{all}");
    assert_eq!(all["ready"], false, "{all}");
    let why = all["why_not"].as_str().unwrap();
    assert!(
        why.contains("not started by systemd") || why.contains("bubblewrap"),
        "{why}"
    );
    assert!(data.join("plugins/incoming").is_dir());
    let install = serde_json::json!({ "digest": "0".repeat(64), "permissions": [] });
    let (status, refused) = ask("POST", "/v1/plugins", &token, &install);
    assert_eq!(status, 503, "{refused}");
    assert!(
        refused["detail"].as_str().unwrap().contains(why),
        "{refused}"
    );

    // The channel that goes through one says so; the other sends.
    let (status, sent) = ask("POST", "/v1/alerts/test", &token, &nothing);
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent[0]["channel"], "phone");
    let error = sent[0]["error"].as_str().unwrap();
    assert!(error.contains("the plugin pager does not run"), "{error}");
    assert_eq!(sent[1]["channel"], "hook");
    assert!(sent[1]["error"].is_null(), "{sent}");
    let body = received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&body).is_ok());

    // And the state of the server says it too.
    let (_, state) = ask("GET", "/v1/status", &token, &nothing);
    let checks = state["checks"].as_array().unwrap();
    let pager = checks.iter().find(|c| c["subject"] == "plugin pager");
    let pager = pager.unwrap_or_else(|| panic!("nothing about the plugin: {state}"));
    assert_eq!(pager["symptom"], "plugin_down", "{pager}");
    assert_eq!(pager["message"], why);
    common::stop(guard);
}
