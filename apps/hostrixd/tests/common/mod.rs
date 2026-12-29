//! What the tests driving the real hostrixd share: starting and stopping
//! it, its API, a stand-in for GitHub.

// Each test uses part of it.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Kills hostrixd when the test ends, even on a failure, and what it runs:
/// left behind, the instances would hold the ports of the next run.
pub struct Guard(pub Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let instances = children(self.0.id());
        let _ = self.0.kill();
        let _ = self.0.wait();
        end(&instances);
    }
}

/// The processes `pid` started: each leads a group of its own.
fn children(pid: u32) -> Vec<String> {
    let listed = Command::new("ps")
        .args(["-o", "pid=", "--ppid", &pid.to_string()])
        .output();
    listed.map_or(Vec::new(), |out| {
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    })
}

fn end(leaders: &[String]) {
    for leader in leaders {
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{leader}")])
            .stderr(Stdio::null())
            .status();
    }
}

pub fn run(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A stand-in for the API of GitHub: the App, its installation on every
/// repository, a token for it; the check runs and deployments HOSTRIX
/// reports, accepted.
pub fn fake_github() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() {
                    return;
                }
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let status = if first.starts_with("POST") {
                    "201 Created"
                } else {
                    "200 OK"
                };
                let answer = r#"{"id":42,"slug":"hostrix-test","name":"HOSTRIX test","token":"ghs_journey","expires_at":"2099-01-01T00:00:00Z","permissions":{},"repositories":[]}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            });
        }
    });
    format!("http://{address}")
}

pub fn hostrixd(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hostrixd"));
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        command.env_remove(key);
    }
    // As started by hand, even when systemd started the tests.
    for key in ["INVOCATION_ID", "SYSTEMD_EXEC_PID"] {
        command.env_remove(key);
    }
    command.arg("--config").arg(config);
    command
}

/// hostrixd started on `config`: the address of its API.
pub fn start(config: &Path) -> (Guard, String) {
    start_command(hostrixd(config))
}

/// hostrixd started by `command`, as [`hostrixd`] made it: the address of
/// its API.
pub fn start_command(mut command: Command) -> (Guard, String) {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (send, lines) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    let errors = child.stderr.take().unwrap();
    std::thread::spawn(move || BufReader::new(errors).lines().for_each(drop));
    let guard = Guard(child);
    let mut before = Vec::new();
    loop {
        let line = lines
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("hostrixd never got ready: {before:#?}"));
        if std::env::var_os("JOURNEY_VERBOSE").is_some() {
            eprintln!("{line}");
        }
        if line.contains("hostrixd is ready") {
            let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
            let api = ready["fields"]["api"].as_str().unwrap().to_owned();
            // What it writes next is read away (shown with JOURNEY_VERBOSE).
            std::thread::spawn(move || {
                for line in lines {
                    if std::env::var_os("JOURNEY_VERBOSE").is_some() {
                        eprintln!("{line}");
                    }
                }
            });
            return (guard, api);
        }
        before.push(line);
    }
}

/// Stops hostrixd as the system does, then what it ran.
pub fn stop(mut guard: Guard) {
    let instances = children(guard.0.id());
    run(Command::new("kill").args(["-TERM", &guard.0.id().to_string()]));
    let status = guard.0.wait().unwrap();
    end(&instances);
    assert!(status.success(), "{status}");
}

/// A request to the API: status and body.
pub fn api(
    address: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    write!(stream, "{head}\r\n{body}").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (head, rest) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut body = String::new();
        let mut rest = rest;
        while let Some((size, after)) = rest.split_once("\r\n") {
            let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            body.push_str(&after[..size]);
            rest = after[size..].trim_start_matches("\r\n");
        }
        body
    } else {
        rest.to_owned()
    };
    (status, body)
}

pub fn eventually<T>(what: &str, timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let since = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(since.elapsed() < timeout, "{what}: not within {timeout:?}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The repository `acme/shop` under `mirror`, `more` in its manifest: its
/// commit.
pub fn repository(dir: &Path, mirror: &Path, more: &str) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("public")).unwrap();
    std::fs::write(work.join("public/index.html"), "<h1>Shop</h1>\n").unwrap();
    std::fs::write(
        work.join("hostrix.toml"),
        format!("[app]\nstack = \"static\"\nmode = \"native\"\n\n[build]\noutput = \"public\"\n\n[health]\npath = \"/\"\n\n{more}"),
    )
    .unwrap();
    let git = |args: &[&str]| {
        run(Command::new("git")
            .args(["-c", "user.name=Shop", "-c", "user.email=shop@example.com"])
            .args(args)
            .current_dir(&work))
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "The shop"]);
    let bare = mirror.join("acme/shop.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    run(Command::new("git")
        .args(["clone", "-q", "--bare"])
        .args([&work, &bare]));
    git(&["rev-parse", "HEAD"]).trim().to_owned()
}
