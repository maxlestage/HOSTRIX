//! hostrixd through failures:
//!
//! - the power cut: killed at any moment (`SIGKILL`) while clients write,
//!   again and again, it starts again each time, its audit log intact, and
//!   nothing it acknowledged is lost;
//! - the full disk: its data on a small disk filled up, it refuses what it
//!   cannot write without stopping, nor breaking what it has, and works
//!   again once there is room (in a mount namespace of its own: skipped
//!   where the system does not allow one, unless `FAILURES_REQUIRED` is
//!   set, as in the CI).

#![cfg(unix)]
// The helpers stop the test on any surprise, as the tests themselves do.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EMAIL: &str = "max@example.com";
const PASSWORD: &str = "correct horse battery staple";

/// hostrixd on `data`, through `wrapper` (none, or a namespace).
fn hostrixd(data: &Path, wrapper: &[&str]) -> Command {
    let mut command = match wrapper.split_first() {
        Some((first, rest)) => {
            let mut command = Command::new(first);
            command.args(rest).arg(env!("CARGO_BIN_EXE_hostrixd"));
            command
        }
        None => Command::new(env!("CARGO_BIN_EXE_hostrixd")),
    };
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        command.env_remove(key);
    }
    let port = free_port();
    command
        .env("HOSTRIX_PATHS__DATA_DIR", data)
        .env("HOSTRIX_LOG__FORMAT", "json")
        .env("HOSTRIX_API__LISTEN", "127.0.0.1:0")
        .env("HOSTRIX_API__RATE_LIMIT_PER_SECOND", "100000")
        .env("HOSTRIX_API__RATE_LIMIT_BURST", "100000")
        .env("HOSTRIX_PROXY__HTTP_PORT", port.to_string())
        .env("HOSTRIX_PROXY__APP_PORT_START", "21000")
        .env("HOSTRIX_PROXY__APP_PORT_END", "21999")
        .env("HOSTRIX_NETWORK__SERVICE_PORT_START", "22000")
        .env("HOSTRIX_NETWORK__SERVICE_PORT_END", "22999");
    command
}

/// A port nobody listens on, below those the system gives to who asks for
/// any: no connection of another test takes it before `hostrixd` does.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(24_500);
    loop {
        let port = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(port < 25_000, "no free port");
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn create_owner(data: &Path, wrapper: &[&str]) {
    let mut command = hostrixd(data, wrapper);
    let out = command
        .args(["--create-owner", EMAIL, "--name", "Max"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A running hostrixd: its process, the address of its API, what it said
/// before being ready.
struct Running {
    child: Guard,
    api: String,
    before: Vec<String>,
}

fn start(data: &Path, wrapper: &[&str]) -> Running {
    let mut child = hostrixd(data, wrapper)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut before = Vec::new();
    for line in lines.by_ref().map_while(Result::ok) {
        if line.contains("hostrixd is ready") {
            let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
            let api = ready["fields"]["api"].as_str().unwrap().to_owned();
            std::thread::spawn(move || lines.for_each(drop));
            let errors = child.stderr.take().unwrap();
            std::thread::spawn(move || BufReader::new(errors).lines().for_each(drop));
            return Running {
                child: Guard(child),
                api,
                before,
            };
        }
        before.push(line);
    }
    let mut said = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut said);
    panic!("hostrixd stopped before it was ready: {said}\n{before:#?}");
}

fn signal(child: &Child, name: &str) {
    let sent = Command::new("kill")
        .args([&format!("-{name}"), &child.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

/// A request on a connection of its own: status and body.
fn request(
    api: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> std::io::Result<(u16, String)> {
    let mut stream = std::net::TcpStream::connect(api)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {api}\r\nUser-Agent: hostrix-test\r\n\
         Accept: application/json\r\nContent-Type: application/json\r\n{auth}\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, rest) = answer
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::other(format!("no answer: {answer:?}")))?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other(format!("no status: {head:?}")))?;
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        unchunk(rest)
    } else {
        rest.to_owned()
    };
    Ok((status, body))
}

fn unchunk(mut rest: &str) -> String {
    let mut body = String::new();
    while let Some((size, after)) = rest.split_once("\r\n") {
        let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if size == 0 || after.len() < size {
            break;
        }
        body.push_str(&after[..size]);
        rest = after[size..].trim_start_matches("\r\n");
    }
    body
}

fn sign_in(api: &str) -> String {
    let body = format!(r#"{{"email":"{EMAIL}","password":"{PASSWORD}"}}"#);
    let (status, answer) = request(api, "POST", "/v1/auth/sign-in", None, &body).unwrap();
    assert_eq!(status, 201, "{answer}");
    let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    answer["token"].as_str().unwrap().to_owned()
}

fn app_names(api: &str, token: &str) -> BTreeSet<String> {
    let (status, answer) = request(api, "GET", "/v1/apps", Some(token), "").unwrap();
    assert_eq!(status, 200, "{answer}");
    let apps: Vec<serde_json::Value> = serde_json::from_str(&answer).unwrap();
    apps.iter()
        .filter_map(|app| app["name"].as_str().map(str::to_owned))
        .collect()
}

fn create_app(api: &str, token: &str, name: &str) -> std::io::Result<(u16, String)> {
    let body = format!(r#"{{"name":"{name}","auto_deploy":false}}"#);
    request(api, "POST", "/v1/apps", Some(token), &body)
}

#[test]
fn a_power_cut_loses_nothing_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    create_owner(dir.path(), &[]);
    let mut acknowledged = BTreeSet::new();
    for round in 0..4u64 {
        let running = start(dir.path(), &[]);
        assert!(
            running
                .before
                .iter()
                .any(|l| l.contains("audit log intact")),
            "round {round}: {:#?}",
            running.before
        );
        let token = sign_in(&running.api);
        // Everything acknowledged before the cuts is there.
        let names = app_names(&running.api, &token);
        let lost: Vec<_> = acknowledged.difference(&names).collect();
        assert!(lost.is_empty(), "round {round}: lost {lost:?}");

        // Clients writing without a pause, cut at some moment.
        let writing = Arc::new(AtomicBool::new(true));
        let done = Arc::new(Mutex::new(Vec::new()));
        let writers: Vec<_> = (0..4)
            .map(|writer| {
                let (writing, done, api, token) = (
                    writing.clone(),
                    done.clone(),
                    running.api.clone(),
                    token.clone(),
                );
                std::thread::spawn(move || {
                    let mut n = 0;
                    while writing.load(Ordering::SeqCst) {
                        let name = format!("r{round}-w{writer}-{n}");
                        match create_app(&api, &token, &name) {
                            Ok((201, _)) => done.lock().unwrap().push(name),
                            Ok((status, answer)) => panic!("{name}: {status} {answer}"),
                            // Cut: no answer, the write may or may not be there.
                            Err(_) => return,
                        }
                        n += 1;
                    }
                })
            })
            .collect();
        // Once something is acknowledged (a loaded machine is slow to give the
        // first answer), cut at a moment that changes from round to round.
        let since = std::time::Instant::now();
        while done.lock().unwrap().is_empty() && since.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(20 + 170 * round));
        signal(&running.child.0, "KILL");
        let mut child = running.child;
        child.0.wait().unwrap();
        writing.store(false, Ordering::SeqCst);
        for writer in writers {
            writer.join().unwrap();
        }
        let written = done.lock().unwrap().clone();
        assert!(
            !written.is_empty(),
            "round {round}: nothing written before the cut"
        );
        acknowledged.extend(written);
    }
    // After the last cut too, and hostrixd stops cleanly.
    let running = start(dir.path(), &[]);
    assert!(
        running
            .before
            .iter()
            .any(|l| l.contains("audit log intact"))
    );
    let token = sign_in(&running.api);
    let names = app_names(&running.api, &token);
    let lost: Vec<_> = acknowledged.difference(&names).collect();
    assert!(lost.is_empty(), "lost {lost:?}");
    assert!(acknowledged.len() > 20, "{}", acknowledged.len());
    signal(&running.child.0, "TERM");
    let mut child = running.child;
    assert!(child.0.wait().unwrap().success());
}

/// Kills a process (and its children) when the test ends, even on a
/// failure: nothing is left running.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = Command::new("pkill")
            .args(["-KILL", "-P", &self.0.id().to_string()])
            .status();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The lines hostrixd writes, read as they come.
fn lines_of(stdout: ChildStdout) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    });
    receive
}

/// Waits for the next `hostrixd is ready`: the address of the API, and
/// what was said before.
fn next_ready(lines: &mpsc::Receiver<String>) -> (String, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut before = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = lines
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("hostrixd never got ready: {before:#?}"));
        if line.contains("hostrixd is ready") {
            let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
            return (ready["fields"]["api"].as_str().unwrap().to_owned(), before);
        }
        before.push(line);
    }
}

/// How to give hostrixd a small disk of its own: a mount namespace, as
/// root or through a user namespace; and how to enter it then.
struct Isolation {
    unshare: Vec<&'static str>,
    enter: Vec<&'static str>,
}

fn isolation(probe_dir: &Path) -> Option<Isolation> {
    let ways = [
        (
            vec!["unshare", "-m", "--propagation", "private"],
            vec!["-m"],
        ),
        (
            vec!["unshare", "-r", "-m", "--propagation", "private"],
            vec!["-U", "-m", "--preserve-credentials"],
        ),
    ];
    ways.into_iter().find_map(|(unshare, enter)| {
        let mounted = Command::new(unshare[0])
            .args(&unshare[1..])
            .args([
                "sh",
                "-c",
                "mount -t tmpfs -o size=1m tmpfs \"$0\"",
                &probe_dir.display().to_string(),
            ])
            .output()
            .is_ok_and(|out| out.status.success());
        mounted.then_some(Isolation { unshare, enter })
    })
}

/// Runs `script` (`sh -c`) in the mount namespace of `pid`.
fn inside(isolation: &Isolation, pid: u32, script: &str) -> std::process::Output {
    Command::new("nsenter")
        .args(["-t", &pid.to_string()])
        .args(&isolation.enter)
        .args(["sh", "-c", script])
        .output()
        .unwrap()
}

/// What the namespace runs: the small disk mounted on the data of
/// hostrixd, the owner made, then hostrixd, started again each time it
/// stops, until told to end.
const ON_A_SMALL_DISK: &str = r#"set -e
data="$1"; end="$2"; hostrixd="$3"
mount -t tmpfs -o size=32m tmpfs "$data"
"$hostrixd" --create-owner max@example.com --name Max
while :; do
  "$hostrixd" || true
  [ -e "$end" ] && exit 0
done
"#;

#[test]
fn a_full_disk_stops_writes_not_hostrixd() {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe");
    std::fs::create_dir(&probe).unwrap();
    let Some(isolation) = isolation(&probe) else {
        assert!(
            std::env::var_os("FAILURES_REQUIRED").is_none(),
            "no mount namespace can be made here"
        );
        eprintln!("skipped: no mount namespace can be made here");
        return;
    };
    let data = dir.path().join("data");
    let end = dir.path().join("end");
    let script = dir.path().join("on-a-small-disk.sh");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(&script, ON_A_SMALL_DISK).unwrap();
    let mut wrapper = isolation.unshare.clone();
    let (script_arg, data_arg, end_arg) = (
        script.display().to_string(),
        data.display().to_string(),
        end.display().to_string(),
    );
    wrapper.extend(["sh", &script_arg, &data_arg, &end_arg]);
    let mut child = hostrixd(&data, &wrapper)
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let lines = lines_of(child.stdout.take().unwrap());
    let namespace = child.id();
    let guard = Guard(child);

    let (api, _) = next_ready(&lines);
    let token = sign_in(&api);
    let mut acknowledged = BTreeSet::new();
    for n in 0..5 {
        let name = format!("before-{n}");
        assert_eq!(create_app(&api, &token, &name).unwrap().0, 201);
        acknowledged.insert(name);
    }

    // The disk filled up: writes refused as such, hostrixd still there.
    let data_dir = data.display();
    inside(
        &isolation,
        namespace,
        &format!("dd if=/dev/zero of={data_dir}/filler bs=1M 2>/dev/null || true"),
    );
    let mut refused = 0;
    for n in 0..10 {
        let name = format!("during-{n}");
        let (status, answer) = create_app(&api, &token, &name).unwrap();
        match status {
            // What still fitted in a page already there.
            201 => {
                acknowledged.insert(name);
            }
            507 => {
                assert!(answer.contains("disk of the server is full"), "{answer}");
                assert!(answer.contains("storage_full"), "{answer}");
                refused += 1;
            }
            other => panic!("{name}: {other} {answer}"),
        }
    }
    assert!(refused > 0, "nothing refused on a full disk");
    assert_eq!(request(&api, "GET", "/health", None, "").unwrap().0, 200);

    // Room made: it writes again, at once.
    let freed = inside(&isolation, namespace, &format!("rm -f {data_dir}/filler"));
    assert!(freed.status.success(), "{freed:?}");
    assert_eq!(create_app(&api, &token, "after").unwrap().0, 201);
    acknowledged.insert("after".to_owned());

    // Restarted on the same disk: intact, everything acknowledged there.
    let stopped = Command::new("pkill")
        .args(["-TERM", "-P", &namespace.to_string()])
        .status()
        .unwrap();
    assert!(stopped.success());
    let (api, before) = next_ready(&lines);
    assert!(
        before.iter().any(|l| l.contains("audit log intact")),
        "{before:#?}"
    );
    let token = sign_in(&api);
    let names = app_names(&api, &token);
    let lost: Vec<_> = acknowledged.difference(&names).collect();
    assert!(lost.is_empty(), "lost {lost:?}");

    std::fs::write(&end, "").unwrap();
    let _ = Command::new("pkill")
        .args(["-TERM", "-P", &namespace.to_string()])
        .status();
    let mut guard = guard;
    let deadline = Instant::now() + Duration::from_secs(30);
    while guard.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "hostrixd did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}
