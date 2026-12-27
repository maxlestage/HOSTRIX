//! What each published version left on a server (`tests/versions/`, made by
//! `tools/old_version.py` with the real one), opened by the version of today:
//! in place, then from its backup on a new server.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{api, eventually, fake_github, hostrixd, run, start, stop};
use serde_json::{Value, json};

const PASSPHRASE: &str = "a passphrase kept elsewhere";

fn config(dir: &Path, data: &str, port: u16) -> PathBuf {
    let key = dir.join("github-app.pem");
    if !key.exists() {
        run(Command::new("openssl")
            .args(["genrsa", "-out"])
            .arg(&key)
            .arg("2048"));
    }
    let file = dir.join(format!("{data}.toml"));
    let text = format!(
        r#"[paths]
data_dir = "{data}"

[api]
listen = "127.0.0.1:0"

[proxy]
http_port = {port}
app_port_start = {start}
app_port_end = {end}

[network]
service_port_start = {services}
service_port_end = {last}

[backups]
dir = "{backups}"
every_hours = 1000

[log]
format = "json"

[github]
url = "file://{mirror}"
api_url = "{github}"
app_id = 42
private_key_path = "{key}"
webhook_secret = "the secret of the webhook"
"#,
        data = dir.join(data).display(),
        start = port + 1,
        end = port + 20,
        services = port + 21,
        last = port + 40,
        backups = dir.join("backups").display(),
        mirror = dir.join("git").display(),
        github = fake_github(),
        key = key.display(),
    );
    std::fs::write(&file, text).unwrap();
    file
}

/// Whether what an old version said is still said: more may be.
fn still(old: &Value, now: &Value) -> bool {
    match (old, now) {
        (Value::Object(old), Value::Object(now)) => old.iter().all(|(name, was)| {
            // Used by this very test, one way or the other; built again, since what
            // was built is not kept.
            // The digest of 0.1.0 was of what it read, not of what it kept.
            [
                "last_used_at",
                "via",
                "current_release",
                "current",
                "digest",
            ]
            .contains(&name.as_str())
                || now.get(name).is_some_and(|is| still(was, is))
        }),
        (Value::Array(old), Value::Array(now)) => {
            old.len() == now.len() && old.iter().zip(now).all(|(was, is)| still(was, is))
        }
        _ => old == now,
    }
}

/// What `kept` says is still true of the server at `address`.
fn compare(kept: &Value, address: &str) {
    let version = &kept["version"];
    let words = json!({ "email": kept["email"], "password": kept["password"] });
    let signed = api(address, "POST", "/v1/auth/sign-in", &[], &words.to_string());
    assert_eq!(signed.0, 201, "{version}: {}", signed.1);
    let signed: Value = serde_json::from_str(&signed.1).unwrap();
    // With a new session, and with the token that version gave.
    for token in [&signed["token"], &kept["token"]] {
        let bearer = format!("Bearer {}", token.as_str().unwrap());
        let auth = [("authorization", bearer.as_str())];
        for (path, was) in kept["answers"].as_object().unwrap() {
            let (status, now) = api(address, "GET", path, &auth, "");
            assert_eq!(status, 200, "{version} {path}: {now}");
            let mut now: Value = serde_json::from_str(&now).unwrap();
            if ["/audit", "/releases", "/deployments"]
                .iter()
                .any(|end| path.ends_with(end))
            {
                // The newest first: what is new is before.
                let all = now.as_array_mut().unwrap();
                let new = all.len() - was.as_array().unwrap().len();
                all.drain(..new);
            }
            assert!(still(was, &now), "{version} {path}\n was {was}\n is  {now}");
        }
        let (_, intact) = api(address, "GET", "/v1/audit/integrity", &auth, "");
        assert!(intact.contains(r#""intact":true"#), "{version}: {intact}");
    }
}

#[test]
fn what_a_published_version_left_is_opened_by_this_one() {
    let versions = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/versions");
    let mut found = 0;
    for packed in std::fs::read_dir(versions).unwrap() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        run(Command::new("tar")
            .arg("xzf")
            .arg(packed.unwrap().path())
            .arg("-C")
            .arg(dir));
        let kept = std::fs::read_to_string(dir.join("kept.json")).unwrap();
        let kept: Value = serde_json::from_str(&kept).unwrap();
        let app = kept["app"].as_str().unwrap();
        found += 1;

        // In place, twice: what is done at the first start is done once.
        let here = config(dir, "data", 24_100);
        for _ in 0..2 {
            let (server, address) = start(&here);
            compare(&kept, &address);
            stop(server);
        }

        // From the backup that version made, on a new server.
        let listed = run(hostrixd(&here).arg("--list-backups"));
        let name = listed.split_whitespace().next().unwrap().to_owned();
        let new = config(dir, "new", 24_200);
        run(hostrixd(&new)
            .args(["--restore-backup", &name])
            .env("HOSTRIX_BACKUPS__PASSPHRASE", PASSPHRASE));
        let volume = dir.join("new/volumes").join(app).join("data/orders.csv");
        assert_eq!(std::fs::read_to_string(volume).unwrap(), "1,a cat\n");
        let (_server, address) = start(&new);
        compare(&kept, &address);
        // The application of that version is built again, and answers.
        let page = eventually("the page", Duration::from_secs(120), || {
            (24_201..=24_220).find_map(|port| {
                let out = Command::new("curl")
                    .args(["-sS", "--fail"])
                    .arg(format!("http://127.0.0.1:{port}/"))
                    .output()
                    .unwrap();
                let page = String::from_utf8(out.stdout).unwrap();
                out.status.success().then_some(page)
            })
        });
        assert!(page.contains("<h1>Shop</h1>"), "{page}");
    }
    assert!(found >= 1);
}
