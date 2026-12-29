//! Applications in real containers, through the real hostrixd: two of them
//! built and started by the same push, then hostrixd restarted, then killed.
//! The same containers go on, none runs twice, and what is deleted leaves
//! nothing. Only when `HOSTRIX_DOCKER` is `1`.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::{api, eventually, fake_github, hostrixd, run, start, stop};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const SECRET: &str = "the secret of the webhook";
const HTTP_PORT: u16 = 25181;
const APPS: [&str; 2] = ["shop", "blog"];

/// Says who it is (drawn when the container starts), what it was given and
/// how many times this container, or one before it, was started.
const ANSWER: &str = r#"#!/bin/sh
while read -r line && [ "${line%?}" ]; do :; done
body="$BORN $GREETING ${#API_TOKEN} $(wc -l < /data/starts)"
printf 'HTTP/1.1 200 OK\r\ncontent-length: %s\r\nconnection: close\r\n\r\n%s' "${#body}" "$body"
"#;

const DOCKERFILE: &str = r#"FROM docker.io/library/alpine:3
COPY answer /answer
CMD ["sh", "-c", "echo one >> /data/starts; export BORN=$(cat /proc/sys/kernel/random/uuid); exec nc -lk -p $PORT -e sh /answer"]
"#;

const MANIFEST: &str = r#"[app]
stack = "docker"
mode = "container"
[run]
volumes = { data = "/data" }
[health]
path = "/"
"#;

/// The repository `acme/shop` under `mirror`: its commit.
fn repository(dir: &Path, mirror: &Path) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    for (name, text) in [
        ("answer", ANSWER),
        ("Dockerfile", DOCKERFILE),
        ("hostrix.toml", MANIFEST),
        // As many do: it is built all the same.
        (".dockerignore", "Dockerfile\n.git\n"),
    ] {
        std::fs::write(work.join(name), text).unwrap();
    }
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

fn docker(args: &[&str]) -> Vec<String> {
    let said = run(Command::new("docker").args(args));
    said.split_whitespace().map(str::to_owned).collect()
}

/// The containers of `app`, running or not.
fn containers(app: &str) -> Vec<String> {
    let label = format!("label=dev.hostrix.app={app}");
    docker(&["ps", "-aq", "--no-trunc", "--filter", &label])
}

/// Removes what the test leaves in Docker, even on a failure.
#[derive(Default)]
struct Left(Vec<String>);

impl Drop for Left {
    fn drop(&mut self) {
        for app in &self.0 {
            for one in containers(app) {
                if std::thread::panicking() {
                    let _ = Command::new("docker").args(["logs", &one]).status();
                }
                let _ = Command::new("docker").args(["rm", "-f", &one]).output();
            }
            for one in docker(&["images", "-q", &format!("hostrix/{app}")]) {
                let _ = Command::new("docker").args(["rmi", "-f", &one]).output();
            }
        }
    }
}

/// What the application answers through the proxy.
fn answer(app: &str) -> Option<String> {
    let host = format!("{app}.apps.test");
    let out = Command::new("curl")
        .args(["-sS", "--fail", "--max-time", "5", "--noproxy", "*"])
        .args(["--resolve", &format!("{host}:{HTTP_PORT}:127.0.0.1")])
        .arg(format!("http://{host}:{HTTP_PORT}/"))
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn containers_go_on_when_hostrixd_restarts_or_is_killed() {
    if std::env::var("HOSTRIX_DOCKER").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mirror = dir.path().join("git");
    let commit = repository(dir.path(), &mirror);
    let key = dir.path().join("github-app.pem");
    run(Command::new("openssl")
        .args(["genrsa", "-out"])
        .arg(&key)
        .arg("2048"));
    let config = dir.path().join("hostrix.toml");
    std::fs::write(
        &config,
        format!(
            r#"[paths]
data_dir = "{data}"
[api]
listen = "127.0.0.1:0"
rate_limit_per_second = 10000
rate_limit_burst = 10000
[proxy]
http_port = {HTTP_PORT}
app_port_start = 28000
app_port_end = 28499
[network]
service_port_start = 28500
service_port_end = 28999
[domains]
base = "apps.test"
[log]
format = "json"
[github]
url = "file://{mirror}"
api_url = "{github}"
app_id = 42
private_key_path = "{key}"
webhook_secret = "{SECRET}"
"#,
            data = dir.path().join("server").display(),
            mirror = mirror.display(),
            github = fake_github(),
            key = key.display(),
        ),
    )
    .unwrap();
    run(hostrixd(&config)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    let (server, address) = start(&config);
    let sign_in = |address: &str| {
        let who = format!(r#"{{"email":"{EMAIL}","password":"{PASSWORD}"}}"#);
        let (status, signed) = api(address, "POST", "/v1/auth/sign-in", &[], &who);
        assert_eq!(status, 201, "{signed}");
        let signed: serde_json::Value = serde_json::from_str(&signed).unwrap();
        format!("Bearer {}", signed["token"].as_str().unwrap())
    };
    let bearer = sign_in(&address);
    let auth = [("authorization", bearer.as_str())];
    let mut left = Left::default();
    for name in APPS {
        let app = format!(r#"{{"name":"{name}","repository":"acme/shop","branch":"main"}}"#);
        let (status, made) = api(&address, "POST", "/v1/apps", &auth, &app);
        assert_eq!(status, 201, "{made}");
        let made: serde_json::Value = serde_json::from_str(&made).unwrap();
        let id = made["id"].as_str().unwrap().to_owned();
        let (status, said) = api(
            &address,
            "PATCH",
            &format!("/v1/apps/{id}/environments/production/variables"),
            &auth,
            r#"{"dotenv":"GREETING=hello\nAPI_TOKEN=0123456789abcdef\n"}"#,
        );
        assert!(status < 300, "{status} {said}");
        left.0.push(id);
    }

    // One push for both: they are built, and start, side by side.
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
    let headers = [
        ("x-github-event", "push"),
        ("x-github-delivery", "6f1c2a3e-0000-4000-8000-000000000002"),
        ("x-hub-signature-256", signature.as_str()),
    ];
    let (status, said) = api(&address, "POST", "/v1/webhooks/github", &headers, &payload);
    assert!(status < 300, "{status} {said}");
    for id in &left.0 {
        eventually("the deployment", Duration::from_secs(300), || {
            let path = format!("/v1/apps/{id}/deployments");
            let (_, list) = api(&address, "GET", &path, &auth, "");
            let list: serde_json::Value = serde_json::from_str(&list).ok()?;
            let last = list.as_array()?.first()?.clone();
            match last["status"].as_str()? {
                "succeeded" => Some(()),
                "failed" | "cancelled" => panic!("the deployment ended: {last:#}"),
                _ => None,
            }
        });
    }
    let all = || -> Vec<(String, Vec<String>)> {
        let answers = APPS
            .iter()
            .map(|name| eventually("an answer", Duration::from_secs(60), || answer(name)));
        let ids = left.0.iter().map(|id| containers(id));
        answers.zip(ids).collect()
    };
    let before = all();
    for (said, ids) in &before {
        assert!(said.ends_with(" hello 16 1"), "{said}");
        assert_eq!(ids.len(), 1, "{ids:?}");
    }

    // Restarted, then killed: the same containers, started once.
    stop(server);
    let (mut server, _) = start(&config);
    assert_eq!(all(), before, "after a restart");
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    let (server, address) = start(&config);
    // Whatever recovery would still start or stop is done by then.
    std::thread::sleep(Duration::from_secs(15));
    assert_eq!(all(), before, "after a kill");

    // Taken back, it is hostrixd's to stop.
    let bearer = sign_in(&address);
    let auth = [("authorization", bearer.as_str())];
    let gone = &left.0[0];
    let (status, said) = api(
        &address,
        "DELETE",
        &format!("/v1/apps/{gone}?confirm=shop"),
        &auth,
        "",
    );
    assert!(status < 300, "{status} {said}");
    let images = |app: &str| docker(&["images", "-q", &format!("hostrix/{app}")]);
    assert_eq!(images(gone).len(), 1);
    eventually(
        "its container and its image removed",
        Duration::from_secs(60),
        || (containers(gone).is_empty() && images(gone).is_empty()).then_some(()),
    );
    assert_eq!(containers(&left.0[1]), before[1].1);
    stop(server);
}
