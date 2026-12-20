//! hostrixd as a program: its configuration checks, and a start then a clean stop.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

#[cfg(unix)]
#[test]
fn starts_then_stops_cleanly_on_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = hostrixd()
        .env("HOSTRIX_PATHS__DATA_DIR", dir.path())
        .env("HOSTRIX_LOG__FORMAT", "json")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut before = Vec::new();
    for line in lines.by_ref() {
        let line = line.unwrap();
        if line.contains("hostrixd is ready") {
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
    assert!(status.success());
    let rest: Vec<String> = lines.map_while(Result::ok).collect();
    assert!(rest.iter().any(|l| l.contains("SIGTERM")), "{rest:?}");
    assert!(
        rest.last().is_some_and(|l| l.contains("hostrixd stopped")),
        "{rest:?}"
    );
}
