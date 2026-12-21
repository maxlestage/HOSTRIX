//! The whole journey of an application, through the real hostrixd, from
//! outside, as its owner and GitHub would go:
//!
//! 1. a Git repository (`acme/shop`, a static site), served as a mirror
//!    (`[github] url = "file:///…"`), and a stand-in for the API of GitHub
//!    (`[github] api_url`, on this machine);
//! 2. the owner creates the application; GitHub announces a push (a signed
//!    webhook): HOSTRIX fetches, builds (in its sandbox), deploys;
//! 3. the site answers through the proxy, in HTTP and in HTTPS (a
//!    certificate of the server's own authority, `certificates = "local"`);
//! 4. hostrixd stopped, a backup made (proved to restore), then restored on
//!    a new server (an empty data directory, given only the passphrase of
//!    the backups: the keys come from beside them, sealed):
//!    the site answers again there, by itself.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const SECRET: &str = "the secret of the webhook";
const HTTP_PORT: u16 = 25180;
const HTTPS_PORT: u16 = 25543;
const PAGE: &str = "Hello from the shop, served by HOSTRIX";
const PASSPHRASE: &str = "a long passphrase for the backups";

/// Kills hostrixd when the test ends, even on a failure.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The repository `acme/shop` under `mirror`, bare as a server keeps it:
/// its commit.
fn repository(dir: &Path, mirror: &Path) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("public")).unwrap();
    std::fs::write(
        work.join("public/index.html"),
        format!("<!doctype html><title>Shop</title><h1>{PAGE}</h1>\n"),
    )
    .unwrap();
    std::fs::write(
        work.join("hostrix.toml"),
        "[app]\nstack = \"static\"\nmode = \"native\"\n\n[build]\noutput = \"public\"\n\n[health]\npath = \"/\"\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        run(Command::new("git")
            .args(args)
            .current_dir(&work)
            .env("GIT_AUTHOR_NAME", "Shop")
            .env("GIT_AUTHOR_EMAIL", "shop@example.com")
            .env("GIT_COMMITTER_NAME", "Shop")
            .env("GIT_COMMITTER_EMAIL", "shop@example.com"))
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "The shop"]);
    let commit = git(&["rev-parse", "HEAD"]).trim().to_owned();
    let bare = mirror.join("acme/shop.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    run(Command::new("git")
        .args(["clone", "-q", "--bare"])
        .arg(&work)
        .arg(&bare));
    commit
}

/// A stand-in for the API of GitHub: the App, its installation on every
/// repository, a token for it; the check runs and deployments HOSTRIX
/// reports, accepted.
fn fake_github() -> String {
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

/// The configuration of a server whose data is in `data`.
fn config(dir: &Path, data: &Path, mirror: &Path, api: &str, key: &Path) -> PathBuf {
    let file = data.with_extension("toml");
    std::fs::write(
        &file,
        format!(
            r#"[paths]
data_dir = "{data}"

[api]
listen = "127.0.0.1:0"
rate_limit_per_second = 10000
rate_limit_burst = 10000

[proxy]
http_port = {HTTP_PORT}
https_port = {HTTPS_PORT}
certificates = "local"
app_port_start = 26000
app_port_end = 26999

[network]
service_port_start = 27000
service_port_end = 27999

[domains]
base = "apps.test"

[backups]
dir = "{backups}"
every_hours = 1000

[log]
format = "json"

[github]
url = "file://{mirror}"
api_url = "{api}"
app_id = 42
private_key_path = "{key}"
webhook_secret = "{SECRET}"
"#,
            data = data.display(),
            backups = dir.join("backups").display(),
            mirror = mirror.display(),
            key = key.display(),
        ),
    )
    .unwrap();
    file
}

fn hostrixd(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hostrixd"));
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        command.env_remove(key);
    }
    command.arg("--config").arg(config);
    command
}

/// hostrixd started on `config`: the address of its API.
fn start(config: &Path) -> (Guard, String) {
    let mut child = hostrixd(config)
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

fn stop(mut guard: Guard) {
    run(Command::new("kill").args(["-TERM", &guard.0.id().to_string()]));
    let status = guard.0.wait().unwrap();
    assert!(status.success(), "{status}");
}

/// A request to the API: status and body.
fn api(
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

/// The page of the shop through the proxy, by `curl`: `https` with the root
/// `ca`. `None` while it does not answer.
fn shop(https: Option<&Path>) -> Option<String> {
    let (scheme, port) = match https {
        Some(_) => ("https", HTTPS_PORT),
        None => ("http", HTTP_PORT),
    };
    let mut curl = Command::new("curl");
    curl.args(["-sS", "--fail", "--max-time", "5", "--noproxy", "*"])
        .args(["--resolve", &format!("shop.apps.test:{port}:127.0.0.1")])
        .arg(format!("{scheme}://shop.apps.test:{port}/"));
    if let Some(ca) = https {
        curl.arg("--cacert").arg(ca);
    }
    let out = curl.output().unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn eventually<T>(what: &str, timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let since = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(since.elapsed() < timeout, "{what}: not within {timeout:?}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn from_a_push_to_https_then_from_a_backup_to_a_new_server() {
    for tool in ["git", "curl", "openssl", "python3"] {
        if Command::new(tool).arg("--version").output().is_err() {
            panic!("{tool} is needed by this test");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mirror = dir.path().join("git");
    let commit = repository(dir.path(), &mirror);
    let key = dir.path().join("github-app.pem");
    run(Command::new("openssl")
        .args(["genrsa", "-out"])
        .arg(&key)
        .arg("2048"));
    let github = fake_github();
    let data = dir.path().join("server-1");
    let first = config(dir.path(), &data, &mirror, &github, &key);

    // The owner, then the server.
    run(hostrixd(&first)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    let (server, address) = start(&first);
    let (status, signed) = api(
        &address,
        "POST",
        "/v1/auth/sign-in",
        &[],
        &format!(r#"{{"email":"{EMAIL}","password":"{PASSWORD}"}}"#),
    );
    assert_eq!(status, 201, "{signed}");
    let token: serde_json::Value = serde_json::from_str(&signed).unwrap();
    let bearer = format!("Bearer {}", token["token"].as_str().unwrap());
    let auth = [("authorization", bearer.as_str())];

    // The application, linked to its repository.
    let (status, made) = api(
        &address,
        "POST",
        "/v1/apps",
        &auth,
        r#"{"name":"shop","repository":"acme/shop","branch":"main"}"#,
    );
    assert_eq!(status, 201, "{made}");
    let app: serde_json::Value = serde_json::from_str(&made).unwrap();
    let id = app["id"].as_str().unwrap().to_owned();

    // GitHub announces the push.
    let payload = serde_json::json!({
        "ref": "refs/heads/main",
        "before": "0".repeat(40),
        "after": commit,
        "deleted": false,
        "forced": false,
        "repository": { "full_name": "acme/shop" },
        "pusher": { "name": "shop" },
        "head_commit": { "message": "The shop" },
        "installation": { "id": 42 },
    })
    .to_string();
    let signature = hostrix_webhooks::sign(SECRET.as_bytes(), payload.as_bytes());
    let (status, answer) = api(
        &address,
        "POST",
        "/v1/webhooks/github",
        &[
            ("x-github-event", "push"),
            ("x-github-delivery", "6f1c2a3e-0000-4000-8000-000000000001"),
            ("x-hub-signature-256", &signature),
        ],
        &payload,
    );
    assert!(status < 300, "{status} {answer}");

    // Built and deployed.
    let deployed = eventually("the deployment", Duration::from_secs(180), || {
        let (_, list) = api(
            &address,
            "GET",
            &format!("/v1/apps/{id}/deployments"),
            &auth,
            "",
        );
        let list: serde_json::Value = serde_json::from_str(&list).ok()?;
        let last = list.as_array()?.first()?.clone();
        match last["status"].as_str()? {
            "succeeded" => Some(last),
            "failed" | "cancelled" => panic!("the deployment ended: {last:#}"),
            _ => None,
        }
    });
    assert_eq!(deployed["commit"], commit);

    // In HTTP, then in HTTPS with the root of the server's authority.
    // HTTP: the page, or, once the certificate is there, the way to HTTPS.
    let page = eventually("an answer in HTTP", Duration::from_secs(60), || shop(None));
    assert!(
        page.contains(PAGE) || page.contains("moved to HTTPS"),
        "{page}"
    );
    let root = data.join("ssl/local-authority.pem");
    let page = eventually("the page in HTTPS", Duration::from_secs(60), || {
        shop(Some(&root))
    });
    assert!(page.contains(PAGE), "{page}");
    stop(server);
    assert!(shop(None).is_none(), "the server is stopped");

    // A backup, proved to restore.
    run(hostrixd(&first)
        .arg("--backup-now")
        .env("HOSTRIX_BACKUPS__PASSPHRASE", PASSPHRASE));
    let listed = run(hostrixd(&first).arg("--list-backups"));
    let name = listed
        .split_whitespace()
        .find(|word| word.starts_with("hostrix-") && word.ends_with(".hxb"))
        .unwrap_or_else(|| panic!("no backup listed: {listed}"))
        .to_owned();

    // A new server: an empty data directory, nothing copied. Without the
    // passphrase, hostrixd says what it needs; with it, the keys come from
    // beside the backup, and the server comes back.
    let fresh = dir.path().join("server-2");
    let second = config(dir.path(), &fresh, &mirror, &github, &key);
    let refused = hostrixd(&second)
        .arg("--restore-backup")
        .arg(&name)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stdout);
    assert!(said.contains("give [backups] passphrase"), "{said}");
    run(hostrixd(&second)
        .arg("--restore-backup")
        .arg(&name)
        .env("HOSTRIX_BACKUPS__PASSPHRASE", PASSPHRASE));
    for file in ["backup.key", "database.key", "master.key"] {
        let kept = fresh.join("secrets").join(file);
        assert_eq!(
            std::fs::read(&kept).unwrap(),
            std::fs::read(data.join("secrets").join(file)).unwrap(),
            "{file}"
        );
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&kept).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
    // The configuration of the old server, put aside to compare.
    let old = std::fs::read_to_string(fresh.join("restored-hostrix.toml")).unwrap();
    assert!(old.contains("server-1"), "{old}");
    let (server, _) = start(&second);
    let page = eventually(
        "the page on the new server",
        Duration::from_secs(180),
        || shop(Some(&fresh.join("ssl/local-authority.pem"))),
    );
    assert!(page.contains(PAGE), "{page}");
    stop(server);
}
