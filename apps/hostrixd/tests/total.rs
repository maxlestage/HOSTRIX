//! A server lost with all it had, and a region that follows it: brought back
//! elsewhere from its backup alone, it answers the same everywhere, its
//! region comes back to it by itself, and no file of it was forgotten.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{api, eventually, hostrixd, run, start, stop};
use serde_json::{Value, json};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const PASSPHRASE: &str = "a passphrase kept elsewhere";
const LISTEN: &str = "127.0.0.1:25944";
const OBJECTS: &str = "127.0.0.1:25945";
const SOON: Duration = Duration::from_secs(60);

/// What the data directory has, and how it comes back after a total loss.
/// Something new there fails the test until it is said here.
const FILES: &[(&str, &str)] = &[
    ("db", "in the backup"),
    ("volumes", "in the backup"),
    ("cluster", "in the backup"),
    ("region", "in the backup"),
    ("ssl", "in the backup"),
    ("network", "in the backup"),
    ("chosen.toml", "in the backup"),
    ("sent", "in the backup"),
    (
        "plugins",
        "in the backup, but for what waits to be approved",
    ),
    ("secrets", "sealed beside the backup"),
    ("objects", "copied apart"),
    ("databases", "copied apart"),
    ("machines", "copied apart"),
    ("artifacts", "built again"),
    ("builds", "built again"),
    ("repos", "fetched again"),
    ("runtimes", "fetched again"),
    ("run", "of the running server"),
    ("agent.token", "of the running server"),
    ("applications.domain", "written at the next start"),
    ("home.address", "written at the next start"),
    ("logs", "not kept"),
    ("installations", "not kept: what undoes the last update"),
    ("snapshots", "copies of this server"),
    ("backups", "copies of this server"),
    ("copies", "copies of this server"),
    ("quorum", "of the servers that hold it"),
    ("restored-hostrix.toml", "written by the restore"),
];

/// What is measured or told by the clock.
const MOVING: &[&str] = &[
    "at",
    "capacity",
    "counted_secs",
    "last_seen_at",
    "last_used_at",
    "now_secs",
    "reported_at",
    // What the server has for a service: its free disk moves.
    "room",
    "started_at",
    "uptime_secs",
    "worst_secs",
];

/// How this very server goes, and who signs in: read, not compared.
const ITS_OWN: &[&str] = &[
    "/v1/audit",
    "/v1/database",
    "/v1/keys",
    "/v1/me/devices",
    "/v1/metrics",
    "/v1/status",
];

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
        let answer = serde_json::from_str(&answer).unwrap_or(Value::String(answer));
        (status, answer)
    }

    fn get(&self, path: &str) -> Value {
        let (status, answer) = self.call("GET", path, &Value::Null);
        assert_eq!(status, 200, "{path}: {answer}");
        answer
    }

    fn make(&self, method: &str, path: &str, body: &Value) -> Value {
        let (status, answer) = self.call(method, path, body);
        assert!(status < 300, "{method} {path}: {status} {answer}");
        answer
    }

    /// Every answer of the API that can be read as it is, by its address:
    /// the parts of an address between braces are of `known`.
    fn everything(&self, known: &[(&str, &str)]) -> BTreeMap<String, Value> {
        let described = self.get("/v1/openapi.json");
        let paths = described["paths"].as_object().unwrap();
        let mut all = BTreeMap::new();
        for (path, methods) in paths {
            let runs = ["/live", "/follow", "/logs", "/console", "/me/sessions"];
            if methods.get("get").is_none() || runs.iter().any(|end| path.ends_with(end)) {
                continue;
            }
            let mut path = path.clone();
            for (what, value) in known {
                path = path.replace(what, value);
            }
            if path.contains('{') {
                continue;
            }
            let (status, mut answer) = self.call("GET", &path, &Value::Null);
            settle(&mut answer);
            all.insert(path, json!([status, answer]));
        }
        all
    }
}

/// Takes away what moves by itself.
fn settle(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|name, _| !MOVING.contains(&name.as_str()));
            // The hours looked at, up to this one: it may change in between.
            if fields.contains_key("since") && fields.contains_key("until") {
                fields.remove("since");
                fields.remove("until");
            }
            fields.values_mut().for_each(settle);
        }
        Value::Array(all) => all.iter_mut().for_each(settle),
        _ => {}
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

/// A little of everything, and what the parts of an address are.
fn fill(server: &Server) -> Vec<(&'static str, String)> {
    let made = |method: &str, path: &str, body: Value| server.make(method, path, &body);
    made(
        "POST",
        "/v1/organizations",
        json!({ "name": "acme", "title": "Acme" }),
    );
    made(
        "POST",
        "/v1/organizations/acme/projects",
        json!({ "name": "web" }),
    );
    let app = made(
        "POST",
        "/v1/apps",
        json!({ "name": "shop", "organization": "acme", "project": "web" }),
    );
    let app = app["id"].as_str().unwrap().to_owned();
    let user = made(
        "POST",
        "/v1/users",
        json!({ "email": "ada@example.com", "name": "Ada", "password": "a long password of Ada", "role": "viewer" }),
    );
    let user = user["id"].as_str().unwrap().to_owned();
    let of = |rest: &str| format!("/v1/apps/{app}{rest}");
    made(
        "PUT",
        &of(&format!("/access/{user}")),
        json!({ "role": "developer" }),
    );
    made(
        "PUT",
        &of("/secrets/KEY"),
        json!({ "value": "the first value" }),
    );
    made(
        "PUT",
        &of("/secrets/KEY"),
        json!({ "value": "the second value" }),
    );
    made(
        "PUT",
        &of("/environments/production"),
        json!({ "env": { "MODE": "shop" }, "instances": 2, "memory_mib": 256 }),
    );
    made("POST", &of("/environments"), json!({ "name": "staging" }));
    made(
        "POST",
        &of("/domains"),
        json!({ "hostname": "shop.example.com" }),
    );
    made(
        "PUT",
        &of("/recovery"),
        json!({ "rpo_hours": 24, "rto_minutes": 60 }),
    );
    made(
        "PUT",
        &of("/backups"),
        json!({ "enabled": false, "every_hours": 6, "keep_last": 3, "keep_daily": 7, "keep_weekly": 4, "keep_monthly": 2 }),
    );
    made(
        "PUT",
        "/v1/organizations/acme/quotas",
        json!({ "max_apps": 10, "max_members": 20 }),
    );
    made(
        "PUT",
        &format!("/v1/organizations/acme/members/{user}"),
        json!({ "role": "developer" }),
    );
    made(
        "POST",
        "/v1/organizations/acme/invitations",
        json!({ "email": "bob@example.com", "role": "viewer" }),
    );
    made(
        "PUT",
        "/v1/organizations/acme/budget",
        json!({ "amount": 5_000 }),
    );
    made(
        "POST",
        "/v1/organizations/acme/buckets",
        json!({ "name": "photos", "settings": { "public": false, "versions": true } }),
    );
    made(
        "PUT",
        "/v1/billing/settings",
        json!({ "currency": "EUR", "seller": "HOSTRIX", "tax_bps": 2_000 }),
    );
    made(
        "POST",
        "/v1/billing/tariffs",
        json!({ "rates": { "cpu_hour": 10_000, "memory_gib_hour": 5_000 } }),
    );
    made(
        "PUT",
        "/v1/billing/plans/team",
        json!({ "description": "For a team", "monthly": 20_000_000, "included": 1_000_000 }),
    );
    made(
        "PUT",
        "/v1/organizations/acme/plan",
        json!({ "plan": "team" }),
    );
    made(
        "PUT",
        "/v1/access-rules/office",
        json!({ "description": "From the office", "roles": ["viewer"], "networks": ["192.0.2.0/24"] }),
    );
    made(
        "POST",
        "/v1/service-accounts",
        json!({ "name": "robot", "description": "Deploys" }),
    );
    made("POST", "/v1/tokens", json!({ "name": "phone" }));
    made("POST", "/v1/nodes", json!({ "name": "second" }));
    let incident = made(
        "POST",
        "/v1/security-incidents",
        json!({ "title": "A phone was lost" }),
    );
    vec![
        ("/v1/apps/{id}", format!("/v1/apps/{app}")),
        ("/v1/users/{id}", format!("/v1/users/{user}")),
        (
            "/v1/security-incidents/{id}",
            format!("/v1/security-incidents/{}", incident["id"]),
        ),
        ("{org}", "acme".into()),
        ("{project}", "web".into()),
        ("{env}", "production".into()),
        ("{bucket}", "photos".into()),
        ("{cluster}", "paris".into()),
        ("/secrets/{name}", "/secrets/KEY".into()),
        ("/service-accounts/{name}", "/service-accounts/robot".into()),
    ]
}

/// `curl` with `args`: what it says.
fn curl(args: &[&str]) -> String {
    run(Command::new("curl").args(["-sS", "--fail"]).args(args))
}

#[test]
fn a_server_lost_with_all_it_had_is_the_same_elsewhere() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path();
    let more = format!(
        "[cluster]\nlisten = \"{LISTEN}\"\n\n[objects]\nenabled = true\nlisten = \"{OBJECTS}\"\n\n[backups]\ndir = \"{}\"\nevery_hours = 1000\n",
        dir.join("backups").display()
    );
    let first = config(dir, "first", 25_950, &more);
    let enrollment = dir.join("region.json");
    let region = config(
        dir,
        "paris",
        26_050,
        &format!(
            "[region]\nenrollment = \"{}\"\ncontrol = \"{LISTEN}\"\n",
            enrollment.display()
        ),
    );
    for server in [&first, &region] {
        run(hostrixd(server)
            .args(["--create-owner", EMAIL, "--name", "Owner"])
            .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    }

    // A server with a little of everything, and a region that follows it.
    let (running, address) = start(&first);
    let server = Server::new(address);
    server.make("POST", "/v1/regions", &json!({ "name": "france" }));
    let given = server.make(
        "POST",
        "/v1/clusters",
        &json!({ "name": "paris", "region": "france" }),
    );
    std::fs::write(&enrollment, given.to_string()).unwrap();
    let (_region, address) = start(&region);
    let there = Server::new(address);
    let link = |state: &str| {
        eventually(&format!("a link {state}"), SOON, || {
            (there.get("/v1/uplink")["link"]["state"] == state).then_some(())
        });
    };
    link("connected");
    let known = fill(&server);
    let known: Vec<(&str, &str)> = known
        .iter()
        .map(|(what, is)| (*what, is.as_str()))
        .collect();
    let to = |server: &Server, does: &str| {
        let link = server.make(
            "POST",
            "/v1/organizations/acme/buckets/photos/links",
            &json!({ "key": "cat.txt", "does": does }),
        );
        link["url"].as_str().unwrap().to_owned()
    };
    curl(&["-X", "PUT", "--data-binary", "a cat", &to(&server, "write")]);
    stop(running);

    let app = known[0].1.rsplit('/').next().unwrap();
    let volume = dir.join("first/volumes").join(app).join("data");
    std::fs::create_dir_all(&volume).unwrap();
    std::fs::write(volume.join("orders.csv"), "1,a cat\n").unwrap();

    // As it is once started again: what a start does is not the restore.
    let (running, address) = start(&first);
    link("connected");
    let server = Server::new(address);
    let before = server.everything(&known);
    let said = server.get("/v1/audit");
    stop(running);

    // Nothing in its folder that nobody thought of.
    let there_is = std::fs::read_dir(dir.join("first")).unwrap();
    let there_is: BTreeSet<String> = there_is
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    let forgotten: Vec<&String> = there_is
        .iter()
        .filter(|name| !FILES.iter().any(|(known, _)| known == name))
        .collect();
    assert!(
        forgotten.is_empty(),
        "how does it come back after a total loss? Say it in FILES: {forgotten:?}"
    );

    // A copy of it, and it is lost: only the copy and the passphrase remain.
    let copy = dir.join("copy");
    let moved = |config: &Path, what: &str| {
        run(hostrixd(config)
            .args([what, copy.to_str().unwrap()])
            .env("HOSTRIX_MOVE_PASSPHRASE", PASSPHRASE))
    };
    moved(&first, "--move-out");
    let authority = std::fs::read(dir.join("first/cluster/ca.pem")).unwrap();
    std::fs::remove_dir_all(dir.join("first")).unwrap();

    // Elsewhere, on a server that was started once: with an authority of its
    // own, that its region would not know.
    let second = config(dir, "second", 25_950, &more);
    let (running, _) = start(&second);
    stop(running);
    for part in ["db", "secrets"] {
        std::fs::remove_dir_all(dir.join("second").join(part)).unwrap();
    }
    moved(&second, "--move-in");
    assert_eq!(
        std::fs::read(dir.join("second/cluster/ca.pem")).unwrap(),
        authority
    );
    let kept = dir.join("second/volumes").join(app).join("data/orders.csv");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "1,a cat\n");

    // Its region comes back to it, and it answers the same everywhere.
    let (_running, address) = start(&second);
    link("connected");
    let server = Server::new(address);
    assert_eq!(curl(&[&to(&server, "read")]), "a cat");
    let after = server.everything(&known);
    let read = before.values().filter(|answer| answer[0] == 200).count();
    assert!(read >= 90, "only {read} of {} answers", before.len());
    let differs: Vec<String> = before
        .iter()
        .filter(|(path, was)| {
            !ITS_OWN.iter().any(|own| path.starts_with(own)) && after.get(*path) != Some(was)
        })
        .map(|(path, was)| format!("{path}\n  was {was}\n  is  {}", after[path]))
        .collect();
    assert!(differs.is_empty(), "{}", differs.join("\n"));

    // The keys of the first one; its log, whole, and what is new after it.
    let ids = |all: &BTreeMap<String, Value>| {
        let keys = all["/v1/keys"][1].as_array().unwrap().iter();
        keys.map(|key| key["id"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(ids(&before), ids(&after));
    let says = server.get("/v1/audit");
    let entries = |log: &Value| log.as_array().unwrap().clone();
    let (said, says) = (entries(&said), entries(&says));
    assert!(
        says.len() > said.len() && says.ends_with(&said),
        "{says:#?}"
    );
    assert_eq!(after["/v1/audit/integrity"][1]["intact"], true);
    // Its database is copied again as it goes.
    let copied = eventually("the copy of the database", SOON, || {
        let backup = server.get("/v1/database")["backup"].clone();
        (!backup["last_at"].is_null() || !backup["last_error"].is_null()).then_some(backup)
    });
    assert_eq!(copied["last_error"], Value::Null, "{copied}");

    // It does its work there: an order reaches the region.
    there.make("POST", "/v1/apps", &json!({ "name": "later" }));
    eventually("what happens in the region", SOON, || {
        let detail = server.get("/v1/clusters/paris");
        let apps = detail["apps"].as_array().unwrap();
        apps.iter().any(|app| app["name"] == "later").then_some(())
    });
}
