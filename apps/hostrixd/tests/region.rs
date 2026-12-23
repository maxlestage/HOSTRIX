//! Two real hostrixd: a global one, and the one of a region that joins it.
//!
//! The region is registered, connects by itself, says what it has, and
//! deploys what it is asked to. The global one stopped, the region goes on;
//! once back, it learns what happened. Removed, the region is refused, and
//! what it runs goes on.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{api, eventually, fake_github, hostrixd, run, start, stop};
use serde_json::{Value, json};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const LISTEN: &str = "127.0.0.1:25744";
const SOON: Duration = Duration::from_secs(60);

/// A server, and who may do everything on it.
struct Server {
    api: String,
    bearer: String,
}

impl Server {
    fn new(address: String) -> Self {
        let body = json!({ "email": EMAIL, "password": PASSWORD }).to_string();
        let (status, signed) = api(&address, "POST", "/v1/auth/sign-in", &[], &body);
        assert_eq!(status, 201, "{signed}");
        let signed: Value = serde_json::from_str(&signed).unwrap();
        Self {
            api: address,
            bearer: format!("Bearer {}", signed["token"].as_str().unwrap()),
        }
    }

    fn call(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let auth = [("authorization", self.bearer.as_str())];
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let (status, answer) = api(&self.api, method, path, &auth, &body);
        (
            status,
            serde_json::from_str(&answer).unwrap_or(Value::String(answer)),
        )
    }

    fn get(&self, path: &str) -> Value {
        let (status, answer) = self.call("GET", path, &Value::Null);
        assert_eq!(status, 200, "{path}: {answer}");
        answer
    }

    /// The link of a region, once it is `state`.
    fn link(&self, state: &str) {
        eventually(&format!("a link {state}"), SOON, || {
            (self.get("/v1/uplink")["link"]["state"] == state).then_some(())
        });
    }

    /// Asks `work` of the region, and what became of it.
    fn order(&self, work: &Value) -> Value {
        let (status, order) = self.call("POST", "/v1/clusters/paris/orders", work);
        assert_eq!(status, 202, "{order}");
        eventually("the order", SOON, || {
            let detail = self.get("/v1/clusters/paris");
            let orders = detail["orders"].as_array().unwrap();
            let this = orders.iter().find(|o| o["id"] == order["id"]).unwrap();
            (this["state"] != "waiting").then(|| this.clone())
        })
    }
}

fn config(dir: &Path, name: &str, port: u16, more: &str) -> PathBuf {
    let file = dir.join(format!("{name}.toml"));
    let text = format!(
        r#"[paths]
data_dir = "{data}"

[api]
listen = "127.0.0.1:0"
rate_limit_per_second = 10000
rate_limit_burst = 10000

[proxy]
http_port = {port}
app_port_start = {start}
app_port_end = {end}

[network]
service_port_start = {services}
service_port_end = {last}

[log]
format = "json"

{more}"#,
        data = dir.join(name).display(),
        start = port + 1,
        end = port + 40,
        services = port + 41,
        last = port + 80,
    );
    std::fs::write(&file, text).unwrap();
    file
}

/// The repository `acme/shop` under `mirror`: its commit.
fn repository(dir: &Path, mirror: &Path) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("public")).unwrap();
    std::fs::write(work.join("public/index.html"), "<h1>Shop</h1>\n").unwrap();
    std::fs::write(
        work.join("hostrix.toml"),
        "[app]\nstack = \"static\"\nmode = \"native\"\n\n[build]\noutput = \"public\"\n\n[health]\npath = \"/\"\n",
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

#[test]
fn a_region_joins_obeys_goes_on_alone_and_comes_back() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path();
    let mirror = dir.join("git");
    let commit = repository(dir, &mirror);
    let key = dir.join("github-app.pem");
    run(Command::new("openssl")
        .args(["genrsa", "-out"])
        .arg(&key)
        .arg("2048"));

    let global = config(
        dir,
        "global",
        25_750,
        &format!("[cluster]\nlisten = \"{LISTEN}\"\nheartbeat_timeout_secs = 30\n"),
    );
    let enrollment = dir.join("region.json");
    let region = config(
        dir,
        "region",
        25_850,
        &format!(
            "[region]\nenrollment = \"{}\"\ncontrol = \"{LISTEN}\"\n\n[github]\nurl = \"file://{}\"\napi_url = \"{}\"\napp_id = 42\nprivate_key_path = \"{}\"\nwebhook_secret = \"a webhook secret\"\n",
            enrollment.display(),
            mirror.display(),
            fake_github(),
            key.display(),
        ),
    );
    for server in [&global, &region] {
        run(hostrixd(server)
            .args(["--create-owner", EMAIL, "--name", "Owner"])
            .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    }

    let (running, address) = start(&global);
    let above = Server::new(address);
    let (status, made) = above.call("POST", "/v1/regions", &json!({ "name": "france" }));
    assert_eq!(status, 201, "{made}");
    let new = json!({ "name": "paris", "region": "france" });
    let (status, given) = above.call("POST", "/v1/clusters", &new);
    assert_eq!(status, 201, "{given}");
    std::fs::write(&enrollment, given.to_string()).unwrap();

    // It connects by itself, and what happens there is said here.
    let (_region, address) = start(&region);
    let there = Server::new(address);
    there.link("connected");
    let app = json!({ "name": "shop", "repository": "acme/shop", "branch": "main" });
    let (status, made) = there.call("POST", "/v1/apps", &app);
    assert_eq!(status, 201, "{made}");
    let seen = |kind: &str, app: &str| {
        eventually(&format!("{kind} of {app}"), SOON, || {
            let detail = above.get("/v1/clusters/paris");
            let mut events = detail["events"].as_array().unwrap().iter();
            events
                .any(|e| e["kind"] == kind && e["app"] == app)
                .then_some(())
        });
    };
    seen("app_created", "shop");

    // Asked from here, deployed there.
    let deploy = json!({ "do": "deploy", "app": "shop", "commit": commit });
    let order = above.order(&deploy);
    assert_eq!(order["state"], "done", "{order}");
    eventually(
        "the commit that serves there",
        Duration::from_secs(180),
        || {
            let detail = above.get("/v1/clusters/paris");
            assert!(
                !detail.to_string().contains("deployment_failed"),
                "{detail:#}"
            );
            (detail["apps"][0]["commit"] == commit.as_str()).then_some(())
        },
    );
    seen("deployment_succeeded", "shop");
    let state = above.get("/v1/regions");
    let france = state.as_array().unwrap().iter();
    let france = france.clone().find(|r| r["name"] == "france").unwrap();
    assert_eq!(france["state"], "active");
    // Decided on what no longer serves: refused there.
    let late = json!({ "do": "restart", "app": "shop", "expect": "1".repeat(40) });
    let order = above.order(&late);
    assert_eq!(order["state"], "conflict", "{order}");

    // Cut off, the region goes on, and is worked on.
    stop(running);
    there.link("alone");
    let (status, made) = there.call("POST", "/v1/apps", &json!({ "name": "later" }));
    assert_eq!(status, 201, "{made}");

    let (_running, address) = start(&global);
    let above = Server::new(address);
    there.link("connected");
    eventually("what happened meanwhile", SOON, || {
        let detail = above.get("/v1/clusters/paris");
        let apps = detail["apps"].as_array().unwrap();
        let events = detail["events"].as_array().unwrap();
        let said = events.iter().filter(|e| e["app"] == "later").count();
        assert!(said <= 1, "said once: {detail:#}");
        (said == 1 && apps.iter().any(|a| a["name"] == "later")).then_some(())
    });

    // Removed: cut, refused, and it still serves.
    let (status, _) = above.call("DELETE", "/v1/clusters/paris", &Value::Null);
    assert_eq!(status, 204);
    there.link("refused");
    assert_eq!(there.get("/v1/apps").as_array().unwrap().len(), 2);

    // The key of the link is for hostrixd alone.
    let folder = std::fs::metadata(dir.join("region/region")).unwrap();
    assert_eq!(folder.permissions().mode() & 0o077, 0);
}
