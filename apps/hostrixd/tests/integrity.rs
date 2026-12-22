//! A damaged database, from the disk to a server that runs again:
//! `--check-integrity` says what is wrong, hostrixd refuses to start on it
//! and says what to do, `--restore-snapshot` puts the last snapshot back
//! (the damaged database moved aside), and the server runs again.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";

fn hostrixd(data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hostrixd"));
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        command.env_remove(key);
    }
    command
        .env("HOSTRIX_PATHS__DATA_DIR", data)
        .env("HOSTRIX_API__LISTEN", "127.0.0.1:0")
        .env("HOSTRIX_PROXY__HTTP_PORT", "24410")
        .env("HOSTRIX_PROXY__APP_PORT_START", "21000")
        .env("HOSTRIX_PROXY__APP_PORT_END", "21999")
        .env("HOSTRIX_NETWORK__SERVICE_PORT_START", "22000")
        .env("HOSTRIX_NETWORK__SERVICE_PORT_END", "22999");
    command
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// hostrixd started then stopped cleanly, once ready.
fn run_once(data: &Path) {
    let mut child = hostrixd(data)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut ready = false;
    for line in lines.map_while(Result::ok) {
        if line.contains("hostrixd is ready") {
            ready = true;
            break;
        }
    }
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "hostrixd never got ready");
}

#[test]
fn a_damaged_database_is_found_refused_and_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let made = hostrixd(data)
        .args(["--create-owner", EMAIL])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", said(&made));
    run_once(data);

    // Sound.
    let checked = hostrixd(data).arg("--check-integrity").output().unwrap();
    let text = said(&checked);
    assert!(checked.status.success(), "{text}");
    for line in [
        "database: sound",
        "audit log: intact",
        "audit copy: matches the log",
        "volumes: readable",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }

    // The disk rots: bytes flipped in the middle of every page but the
    // first (a page left free by the engine would hide a single spot).
    let pages = data.join("db/nuage.db");
    let mut bytes = std::fs::read(&pages).unwrap();
    let mut at = 4096 + 2048;
    while at + 64 <= bytes.len() {
        for b in &mut bytes[at..at + 64] {
            *b ^= 0xff;
        }
        at += 4096;
    }
    std::fs::write(&pages, bytes).unwrap();

    // Found, and said what to do.
    let checked = hostrixd(data).arg("--check-integrity").output().unwrap();
    let text = said(&checked);
    assert_eq!(checked.status.code(), Some(1), "{text}");
    assert!(text.contains("database: damaged"), "{text}");
    assert!(text.contains("hostrixd --restore-snapshot"), "{text}");

    // hostrixd does not start on it.
    let started = hostrixd(data).output().unwrap();
    let text = said(&started);
    assert!(!started.status.success(), "{text}");
    assert!(text.contains("the database is damaged"), "{text}");
    assert!(text.contains("hostrixd --restore-snapshot"), "{text}");

    // Put back from its last snapshot; the damaged one kept aside.
    let restored = hostrixd(data).arg("--restore-snapshot").output().unwrap();
    let text = said(&restored);
    assert!(restored.status.success(), "{text}");
    assert!(text.contains("the damaged one is kept in"), "{text}");
    let aside: Vec<_> = std::fs::read_dir(data)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("db.damaged-"))
        .collect();
    assert_eq!(aside.len(), 1);
    let checked = hostrixd(data).arg("--check-integrity").output().unwrap();
    assert!(checked.status.success(), "{}", said(&checked));

    // It runs again, its owner there: making the owner again is refused.
    run_once(data);
    let again = hostrixd(data)
        .args(["--create-owner", EMAIL])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        !again.status.success(),
        "the owner was lost: {}",
        said(&again)
    );
}

#[test]
fn a_log_that_no_longer_matches_its_copy_is_said_and_the_copy_kept() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    run_once(data);
    let copy = data.join("backups/audit/audit-000000000001.jsonl");
    let copied = std::fs::read_to_string(&copy).unwrap();
    assert_eq!(copied.lines().count(), 2, "start and stop: {copied}");

    // The copy says something else than the log: the entry of the stop was
    // not `system.stop` when it was copied (the log was rewritten since,
    // or the copy was).
    let other = copied.replacen("system.stop", "system.other", 1);
    assert_ne!(other, copied);
    std::fs::write(&copy, &other).unwrap();
    let checked = hostrixd(data).arg("--check-integrity").output().unwrap();
    let text = said(&checked);
    assert_eq!(checked.status.code(), Some(1), "{text}");
    assert!(text.contains("audit log: intact"), "{text}");
    assert!(text.contains("audit copy: differs"), "{text}");

    // The server starts all the same and says it; the copy is kept whole
    // aside, never written over, and a new one starts from the log.
    run_once(data);
    let aside: Vec<_> = std::fs::read_dir(data.join("backups"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("audit-until-"))
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(
        std::fs::read_to_string(aside[0].path().join("audit-000000000001.jsonl")).unwrap(),
        other
    );
    let copied = std::fs::read_to_string(&copy).unwrap();
    let actions: Vec<&str> = [
        "system.start",
        "system.stop",
        "audit.copy.restart",
        "system.start",
        "system.stop",
    ]
    .to_vec();
    assert_eq!(copied.lines().count(), actions.len(), "{copied}");
    for (line, action) in copied.lines().zip(actions) {
        assert!(line.contains(action), "{action}: {line}");
    }
    let checked = hostrixd(data).arg("--check-integrity").output().unwrap();
    let text = said(&checked);
    assert!(checked.status.success(), "{text}");
    assert!(
        text.contains("audit copy: matches the log (5 entries)"),
        "{text}"
    );
}
