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

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{api, eventually, fake_github, hostrixd, run, start, stop};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const SECRET: &str = "the secret of the webhook";
const HTTP_PORT: u16 = 25180;
const HTTPS_PORT: u16 = 25543;
const PAGE: &str = "Hello from the shop, served by HOSTRIX";
const PASSPHRASE: &str = "a long passphrase for the backups";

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
public_url = "https://hostrix.apps.test"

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

/// The page of the shop through the proxy, by `curl`: `https` with the root
/// `ca`. `None` while it does not answer.
fn shop(https: Option<&Path>) -> Option<String> {
    page("shop.apps.test", "/", https)
}

/// What answers at `path` of `host` through the proxy.
fn page(host: &str, path: &str, https: Option<&Path>) -> Option<String> {
    let (scheme, port) = match https {
        Some(_) => ("https", HTTPS_PORT),
        None => ("http", HTTP_PORT),
    };
    let mut curl = Command::new("curl");
    curl.args(["-sS", "--fail", "--max-time", "5", "--noproxy", "*"])
        .args(["--resolve", &format!("{host}:{port}:127.0.0.1")])
        .arg(format!("{scheme}://{host}:{port}{path}"));
    if let Some(ca) = https {
        curl.arg("--cacert").arg(ca);
    }
    let out = curl.output().unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The authorization of the owner.
fn signed_in(address: &str) -> String {
    let (status, signed) = api(
        address,
        "POST",
        "/v1/auth/sign-in",
        &[],
        &format!(r#"{{"email":"{EMAIL}","password":"{PASSWORD}"}}"#),
    );
    assert_eq!(status, 201, "{signed}");
    let token: serde_json::Value = serde_json::from_str(&signed).unwrap();
    format!("Bearer {}", token["token"].as_str().unwrap())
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
    let bearer = signed_in(&address);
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
    // HOSTRIX itself, at its own name: in HTTPS, and in HTTP the way to it.
    let info = eventually("HOSTRIX in HTTPS", Duration::from_secs(60), || {
        self::page("hostrix.apps.test", "/v1/info", Some(&root))
    });
    assert!(info.contains("https://hostrix.apps.test"), "{info}");
    let clear = self::page("hostrix.apps.test", "/v1/info", None).unwrap();
    assert!(clear.contains("moved to HTTPS"), "{clear}");
    let (status, refused) = api(
        &address,
        "POST",
        &format!("/v1/apps/{id}/domains"),
        &auth,
        r#"{"hostname":"hostrix.apps.test"}"#,
    );
    assert_eq!(status, 409, "{refused}");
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
    // Installed, it has started once, with keys and a database of its own,
    // and it was asked for the link of the first account.
    run(hostrixd(&second).arg("--setup-link"));
    let (server, _) = start(&second);
    stop(server);
    run(hostrixd(&second).arg("--list-backups"));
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
    // What the first start made is set aside, not lost.
    let aside = |what: &str| {
        let mut kept = std::fs::read_dir(&fresh).unwrap();
        kept.any(|e| {
            let name = e.unwrap().file_name();
            name.to_string_lossy()
                .starts_with(&format!("{what}.before-"))
        })
    };
    assert!(aside("db") && aside("secrets"));
    // One that is used never becomes another.
    let used = config(
        dir.path(),
        &dir.path().join("server-used"),
        &mirror,
        &github,
        &key,
    );
    run(hostrixd(&used)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    let (server, address) = start(&used);
    let bearer = signed_in(&address);
    let auth = [("authorization", bearer.as_str())];
    let mine = r#"{"name":"mine","repository":"acme/shop","branch":"main"}"#;
    assert_eq!(api(&address, "POST", "/v1/apps", &auth, mine).0, 201);
    stop(server);
    let refused = hostrixd(&used)
        .arg("--restore-backup")
        .arg(&name)
        .env("HOSTRIX_BACKUPS__PASSPHRASE", PASSPHRASE)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stdout);
    assert!(said.contains("of its own"), "{said}");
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

    // Moved to a third one, by a folder alone.
    let folder = dir.path().join("move");
    let moved = |file: &Path, args: [&str; 2], passphrase: &str| {
        hostrixd(file)
            .args(args)
            .env("HOSTRIX_MOVE_PASSPHRASE", passphrase)
            .output()
            .unwrap()
    };
    let at = folder.to_str().unwrap();
    let short = moved(&second, ["--move-out", at], "short");
    assert_eq!(short.status.code(), Some(2));
    let out = moved(&second, ["--move-out", at], PASSPHRASE);
    let said = String::from_utf8_lossy(&out.stdout);
    let refused = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}{refused}");
    assert!(said.contains("proved to restore") && said.contains("copy this folder"));

    let third_data = dir.path().join("server-3");
    let third = config(dir.path(), &third_data, &mirror, &github, &key);
    let wrong = moved(&third, ["--move-in", at], "another passphrase");
    assert!(!wrong.status.success());
    let empty = moved(
        &third,
        ["--move-in", dir.path().to_str().unwrap()],
        PASSPHRASE,
    );
    assert_eq!(empty.status.code(), Some(2));
    let back = moved(&third, ["--move-in", at], PASSPHRASE);
    assert!(
        back.status.success(),
        "{}",
        String::from_utf8_lossy(&back.stdout)
    );
    // Never over a server that is there.
    assert!(
        !moved(&third, ["--move-in", at], PASSPHRASE)
            .status
            .success()
    );
    let old = std::fs::read_to_string(third_data.join("restored-hostrix.toml")).unwrap();
    assert!(old.contains("server-2"), "{old}");
    // With the key of the GitHub App, for hostrixd alone.
    let kept = third_data.join("restored-github-app.pem");
    assert_eq!(std::fs::read(&kept).unwrap(), std::fs::read(&key).unwrap());
    let (server, _) = start(&third);
    let page = eventually("the page once moved", Duration::from_secs(180), || {
        shop(Some(&third_data.join("ssl/local-authority.pem")))
    });
    assert!(page.contains(PAGE), "{page}");
    stop(server);
}
