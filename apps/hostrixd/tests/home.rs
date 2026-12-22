//! HOSTRIX hosts its own site: the real hostrixd deploys this repository as
//! GitHub would hand it over, its `hostrix.toml` at the root pointing at
//! `site/` (Rythme served by Facile), the Rust workspace around it left
//! aside:
//!
//! 1. the repository (`maxlestage/HOSTRIX`: `hostrix.toml`, `Cargo.toml`,
//!    `site/`, as they are in this checkout) served as a mirror, GitHub
//!    stood in for;
//! 2. a push to `master`: HOSTRIX installs Rythme and Facile itself, from
//!    where they are published, checksums verified (the server has
//!    neither), checks the site in its sandbox, starts `facile serve`;
//! 3. the site answers in HTTPS, in French, English and Spanish.
//!
//! The downloads need the network: without it the test says so and stops,
//! unless `HOME_SITE_REQUIRED=1` (the CI), where that is a failure.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{api, eventually, fake_github, hostrixd, run, start_command, stop};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const SECRET: &str = "the secret of the webhook";
const HTTP_PORT: u16 = 25280;
const HTTPS_PORT: u16 = 25643;

/// The root of this checkout.
fn checkout() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The repository `maxlestage/HOSTRIX` under `mirror`, bare: its commit.
fn repository(dir: &Path, mirror: &Path) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    for file in ["hostrix.toml", "Cargo.toml"] {
        std::fs::copy(checkout().join(file), work.join(file)).unwrap();
    }
    run(Command::new("cp")
        .arg("-R")
        .arg(checkout().join("site"))
        .arg(&work));
    let git = |args: &[&str]| {
        run(Command::new("git")
            .args(args)
            .current_dir(&work)
            .env("GIT_AUTHOR_NAME", "Site")
            .env("GIT_AUTHOR_EMAIL", "site@example.com")
            .env("GIT_COMMITTER_NAME", "Site")
            .env("GIT_COMMITTER_EMAIL", "site@example.com"))
    };
    git(&["init", "-q", "-b", "master"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "The site"]);
    let commit = git(&["rev-parse", "HEAD"]).trim().to_owned();
    let bare = mirror.join("maxlestage/HOSTRIX.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    run(Command::new("git")
        .args(["clone", "-q", "--bare"])
        .arg(&work)
        .arg(&bare));
    commit
}

fn config(data: &Path, mirror: &Path, api: &str, key: &Path) -> PathBuf {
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
app_port_start = 28000
app_port_end = 28499

[network]
service_port_start = 28500
service_port_end = 28999

[domains]
base = "apps.test"

[backups]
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
            mirror = mirror.display(),
            key = key.display(),
        ),
    )
    .unwrap();
    file
}

/// A page of the site through the proxy, in HTTPS with the root `ca`.
fn page(path: &str, ca: &Path) -> Option<String> {
    let out = Command::new("curl")
        .args(["-sS", "--fail", "--max-time", "10", "--noproxy", "*"])
        .args([
            "--resolve",
            &format!("hostrix.apps.test:{HTTPS_PORT}:127.0.0.1"),
        ])
        .arg("--cacert")
        .arg(ca)
        .arg(format!("https://hostrix.apps.test:{HTTPS_PORT}{path}"))
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether Rythme and Facile can be downloaded from here: asked again a few
/// times, for one answer that does not come is not the network missing.
fn downloads_reachable() -> bool {
    let url = format!(
        "{}/facile/latest/SHA256SUMS",
        hostrix_config::HostrixConfig::default()
            .runtimes
            .rythme_facile_url
    );
    Command::new("curl")
        .args(["-sSf", "-o", "/dev/null", "--max-time", "15"])
        .args(["--retry", "4", "--retry-delay", "2", "--retry-all-errors"])
        .arg(&url)
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn hostrix_hosts_its_own_site() {
    for tool in ["git", "curl", "openssl"] {
        if Command::new(tool).arg("--version").output().is_err() {
            panic!("{tool} is needed by this test");
        }
    }
    if !downloads_reachable() {
        assert!(
            std::env::var_os("HOME_SITE_REQUIRED").is_none(),
            "Rythme and Facile cannot be downloaded"
        );
        eprintln!("skipped: Rythme and Facile cannot be downloaded from here");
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
    let github = fake_github();
    let data = dir.path().join("server");
    let file = config(&data, &mirror, &github, &key);

    run(hostrixd(&file)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    // The server's own Rythme and Facile, if any, out of sight: HOSTRIX
    // installs them.
    let mut command = hostrixd(&file);
    command.env("PATH", "/usr/bin:/bin");
    let (server, address) = start_command(command);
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
    let (status, made) = api(
        &address,
        "POST",
        "/v1/apps",
        &auth,
        r#"{"name":"hostrix","repository":"maxlestage/HOSTRIX","branch":"master"}"#,
    );
    assert_eq!(status, 201, "{made}");
    let app: serde_json::Value = serde_json::from_str(&made).unwrap();
    let id = app["id"].as_str().unwrap().to_owned();

    // A push to master.
    let payload = serde_json::json!({
        "ref": "refs/heads/master",
        "before": "0".repeat(40),
        "after": commit,
        "deleted": false,
        "forced": false,
        "repository": { "full_name": "maxlestage/HOSTRIX" },
        "pusher": { "name": "site" },
        "head_commit": { "message": "The site" },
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
            ("x-github-delivery", "6f1c2a3e-0000-4000-8000-0000000000aa"),
            ("x-hub-signature-256", &signature),
        ],
        &payload,
    );
    assert!(status < 300, "{status} {answer}");

    let deployed = eventually("the deployment", Duration::from_secs(300), || {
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

    // Rythme and Facile were installed by HOSTRIX, at the version the site
    // pins for Facile.
    let pinned = std::fs::read_to_string(checkout().join("site/.facile-version")).unwrap();
    let facile = data.join("runtimes/facile").join(pinned.trim());
    assert!(facile.join("bin/facile").is_file(), "{}", facile.display());
    let rythme: Vec<_> = std::fs::read_dir(data.join("runtimes/rythme"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().join("bin/rythme").is_file())
        .collect();
    assert_eq!(rythme.len(), 1, "one Rythme installed");

    // The site, in HTTPS, in its three languages.
    let ca = data.join("ssl/local-authority.pem");
    let home = eventually("the site in HTTPS", Duration::from_secs(60), || {
        page("/", &ca)
    });
    assert!(home.contains(r#"<html lang="fr""#), "{home}");
    assert!(home.contains("HOSTRIX"), "{home}");
    for (path, lang) in [("/en", "en"), ("/es", "es")] {
        let text = page(path, &ca).unwrap_or_else(|| panic!("{path} does not answer"));
        assert!(
            text.contains(&format!(r#"<html lang="{lang}""#)),
            "{path}: {text}"
        );
    }
    let sitemap = page("/sitemap.xml", &ca).expect("the sitemap");
    assert!(sitemap.contains("<urlset"), "{sitemap}");
    stop(server);
}
