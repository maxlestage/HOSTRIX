//! The adapter of Hetzner Cloud, against a copy of its API: the paths, the
//! fields, the errors and the pages are those it publishes.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hostrix_compute::catalog::Catalog;
use hostrix_compute::hetzner::{HetznerHost, HetznerSettings};
use hostrix_compute::simulated::SimulatedHost;
use hostrix_compute::{Ask, Compute, NewMachine};
use hostrix_contracts::cloud::{
    Capacity, Hypervisor, MachinePlan, MachineSpec, MachineState, MachineStatus, Resource,
    ResourceState, ResourceStore,
};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_testkit::MemoryResources;
use serde_json::{Value, json};

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJq0dJ8bXb1V1k3o1qk0yQx0mD5m1h1uYw0bq2m1Zp3a me@laptop";
const TOKEN: &str = "a-token-of-the-tests";

/// The project of the tests.
#[derive(Default)]
struct Project {
    servers: BTreeMap<u64, Value>,
    /// What is being done: how many looks it still takes, and what it ends
    /// in (`off`, `running`, `gone`).
    doing: BTreeMap<u64, (u64, u32, &'static str)>,
    next: u64,
    /// What was asked, with its body.
    asked: Vec<(String, Value)>,
    /// Types nobody can have for now.
    sold_out: Vec<&'static str>,
    /// Its machines do not obey their power button.
    stubborn: bool,
    /// The next answers are lost, once what is asked is done.
    lose: u32,
    /// What the next making answers.
    refuse: Option<(u16, &'static str)>,
    /// Another control plane's server goes away between two pages.
    shrink: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Project>>);

fn size(id: u64, name: &str, cores: u64, memory: u64, disk: u64, price: &str) -> Value {
    let arch = if name.starts_with("cax") {
        "arm"
    } else {
        "x86"
    };
    let amount = json!({ "net": price, "gross": price });
    json!({
        "id": id, "name": name, "description": name, "cores": cores, "memory": memory,
        "disk": disk, "storage_type": "local", "cpu_type": "shared", "architecture": arch,
        "prices": [{
            "location": "fsn1", "price_hourly": amount, "price_monthly": amount,
            "included_traffic": 1, "price_per_tb_traffic": amount,
        }],
        "locations": [{
            "id": 1, "name": "fsn1", "deprecation": null, "recommended": true, "available": true,
        }],
    })
}

fn sizes() -> Vec<Value> {
    let mut old = size(1, "cx11", 1, 2, 20, "1.0000");
    old["locations"][0]["deprecation"] =
        json!({ "announced": "2026-01-01T00:00:00Z", "unavailable_after": "2026-06-01T00:00:00Z" });
    vec![
        old,
        size(2, "cx23", 2, 4, 40, "3.4900"),
        size(3, "cax11", 2, 4, 40, "3.2900"),
        size(4, "cx33", 4, 8, 80, "5.4900"),
        size(5, "cpx32", 4, 8, 160, "10.9900"),
    ]
}

fn error(status: u16, code: &str) -> (u16, Value) {
    let message = format!("the message of {code}");
    (
        status,
        json!({ "error": { "code": code, "message": message, "details": null } }),
    )
}

impl Project {
    /// Begins something, done after two looks.
    fn begin(&mut self, server: u64, command: &str, to: &'static str) -> Value {
        self.next += 1;
        self.doing.insert(self.next, (server, 2, to));
        self.action(self.next, command, "running")
    }

    fn action(&self, id: u64, command: &str, status: &str) -> Value {
        let ended = (status != "running").then_some("2026-12-23T00:00:01Z");
        json!({
            "id": id, "command": command, "status": status, "progress": 0, "error": null,
            "started": "2026-12-23T00:00:00Z", "finished": ended, "resources": [],
        })
    }

    /// Time goes on, by one look.
    fn look(&mut self) {
        for (server, looks, to) in self.doing.values_mut() {
            if *looks == 0 {
                continue;
            }
            *looks -= 1;
            if *looks == 0 {
                if *to == "gone" {
                    self.servers.remove(server);
                } else if let Some(server) = self.servers.get_mut(server) {
                    server["status"] = json!(*to);
                }
            }
        }
    }

    fn list(all: Vec<Value>, name: &str, query: &BTreeMap<String, String>) -> (u16, Value) {
        let number = |key: &str, or: usize| {
            let given = query.get(key).and_then(|n| n.parse().ok());
            given.unwrap_or(or)
        };
        let (page, per) = (number("page", 1), number("per_page", 25).min(50));
        let last = all.len().div_ceil(per).max(1);
        let shown: Vec<Value> = all
            .iter()
            .skip((page - 1) * per)
            .take(per)
            .cloned()
            .collect();
        let pages = json!({
            "page": page, "per_page": per, "last_page": last, "total_entries": all.len(),
            "previous_page": (page > 1).then(|| page - 1),
            "next_page": (page < last).then_some(page + 1),
        });
        (200, json!({ name: shown, "meta": { "pagination": pages } }))
    }

    fn answer(&mut self, method: &str, path: &str, query: &str, body: &Value) -> (u16, Value) {
        let query: BTreeMap<String, String> = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.replace("%3D", "=")))
            .collect();
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let id = parts.get(1).and_then(|id| id.parse::<u64>().ok());
        match (method, parts.as_slice()) {
            ("GET", ["server_types"]) => {
                let mut sizes = sizes();
                for size in &mut sizes {
                    if self.sold_out.iter().any(|s| size["name"] == *s) {
                        size["locations"][0]["available"] = json!(false);
                    }
                }
                Self::list(sizes, "server_types", &query)
            }
            ("GET", ["servers"]) => {
                self.look();
                let wanted = &query["label_selector"];
                let (key, value) = match wanted.split_once('=') {
                    Some((key, value)) => (key, Some(value)),
                    None => (wanted.as_str(), None),
                };
                if self.shrink && query["page"] == "2" {
                    let first = *self.servers.keys().next().unwrap();
                    self.servers.remove(&first);
                }
                let all = self.servers.values().filter(|s| {
                    let label = s["labels"][key].as_str();
                    label.is_some_and(|label| value.is_none_or(|value| label == value))
                });
                Self::list(all.cloned().collect(), "servers", &query)
            }
            ("POST", ["servers"]) => self.make(body),
            ("GET", ["actions", _]) => {
                self.look();
                let id = id.unwrap();
                let status = match self.doing[&id].1 {
                    0 => "success",
                    _ => "running",
                };
                (200, json!({ "action": self.action(id, "some", status) }))
            }
            (_, ["servers", _, ..]) if !self.servers.contains_key(&id.unwrap()) => {
                error(404, "not_found")
            }
            ("DELETE", ["servers", _]) => {
                let action = self.begin(id.unwrap(), "delete_server", "gone");
                self.servers.get_mut(&id.unwrap()).unwrap()["status"] = json!("deleting");
                (200, json!({ "action": action }))
            }
            ("PUT", ["servers", _]) => {
                let server = self.servers.get_mut(&id.unwrap()).unwrap();
                server["labels"] = body["labels"].clone();
                (200, json!({ "server": server }))
            }
            ("POST", ["servers", _, "actions", what]) => self.act(id.unwrap(), what, body),
            _ => panic!("{method} {path} is not asked"),
        }
    }

    fn make(&mut self, body: &Value) -> (u16, Value) {
        if let Some((status, code)) = self.refuse.take() {
            return error(status, code);
        }
        let name = body["name"].as_str().unwrap();
        if self.servers.values().any(|s| s["name"] == name) {
            return error(409, "uniqueness_error");
        }
        let sizes = sizes();
        let size = sizes.iter().find(|s| s["name"] == body["server_type"]);
        assert_eq!(body["start_after_create"], false);
        assert!(body["user_data"].as_str().unwrap().len() < 32 * 1024);
        self.next += 1;
        let id = self.next;
        let server = json!({
            "id": id, "name": name, "status": "initializing", "labels": body["labels"],
            "created": "2026-12-23T00:00:00Z",
            "public_net": {
                "ipv4": { "ip": format!("192.0.2.{id}"), "blocked": false, "dns_ptr": "a.example" },
                "ipv6": { "ip": "2001:db8::/64", "blocked": false, "dns_ptr": [] },
                "floating_ips": [],
            },
            "server_type": size.unwrap(), "primary_disk_size": size.unwrap()["disk"],
        });
        self.servers.insert(id, server.clone());
        let action = self.begin(id, "create_server", "off");
        (
            201,
            json!({ "server": server, "action": action, "next_actions": [], "root_password": "x" }),
        )
    }

    fn act(&mut self, id: u64, what: &str, body: &Value) -> (u16, Value) {
        let stubborn = self.stubborn;
        let server = self.servers.get_mut(&id).unwrap();
        let off = server["status"] == "off";
        let to = match what {
            "poweron" => "running",
            "poweroff" => "off",
            // Sent is not obeyed.
            "shutdown" if stubborn => "running",
            "shutdown" => "off",
            "change_type" if !off => return error(422, "server_not_stopped"),
            "change_type" => {
                let sizes = sizes();
                let size = sizes.iter().find(|s| s["name"] == body["server_type"]);
                let size = size.unwrap();
                assert!(size["disk"].as_u64() >= server["primary_disk_size"].as_u64());
                if body["upgrade_disk"].as_bool().unwrap() {
                    server["primary_disk_size"] = size["disk"].clone();
                }
                server["server_type"] = size.clone();
                "running"
            }
            _ => panic!("{what} is not asked"),
        };
        let action = self.begin(id, what, to);
        (201, json!({ "action": action }))
    }
}

impl Fake {
    fn now(&self) -> MutexGuard<'_, Project> {
        self.0.lock().unwrap()
    }

    /// What was asked to be changed, since the last time.
    fn changes(&self) -> Vec<String> {
        let asked = std::mem::take(&mut self.now().asked);
        let asked = asked.into_iter().map(|(what, _)| what);
        asked.filter(|what| !what.starts_with("GET")).collect()
    }

    async fn serve(&self) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let this = self.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let this = this.clone();
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |request| {
                        let this = this.clone();
                        async move { Ok::<_, Infallible>(this.answered(request).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        format!("http://{address}/v1")
    }

    async fn answered(
        &self,
        request: http::Request<hyper::body::Incoming>,
    ) -> http::Response<http_body_util::Full<bytes::Bytes>> {
        use http_body_util::BodyExt as _;
        let given = request.headers().get("authorization");
        let known = given.is_some_and(|a| a.to_str().unwrap() == format!("Bearer {TOKEN}"));
        let method = request.method().to_string();
        let path = request.uri().path().trim_start_matches("/v1").to_owned();
        let query = request.uri().query().unwrap_or_default().to_owned();
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let mut project = self.now();
        let (mut status, mut answer) = if known {
            project
                .asked
                .push((format!("{method} {path}"), body.clone()));
            project.answer(&method, &path, &query, &body)
        } else {
            error(401, "unauthorized")
        };
        if method != "GET" && project.lose > 0 {
            project.lose -= 1;
            (status, answer) = (504, Value::Null);
        }
        if let Ok(file) = std::env::var("HOSTRIX_HETZNER_SAID") {
            // To compare what is said here with what the provider publishes.
            use std::io::Write as _;
            let line = json!([method, path, body, status, answer]);
            let file = std::fs::File::options()
                .create(true)
                .append(true)
                .open(file);
            writeln!(file.unwrap(), "{line}").unwrap();
        }
        http::Response::builder()
            .status(status)
            .body(answer.to_string().into_bytes().into())
            .unwrap()
    }
}

fn capacity(cpus: u64, memory_gib: u64, disk_gib: u64) -> Capacity {
    Capacity {
        cpu_millis: cpus * 1000,
        memory_mib: memory_gib * 1024,
        disk_mib: disk_gib * 1024,
        gpus: 0,
    }
}

fn host_with(api: &str, token: &str) -> HetznerHost {
    let settings = HetznerSettings {
        token: Secret::new(token.into()),
        location: "fsn1".into(),
        arch: "x86_64".into(),
        offers: capacity(8, 16, 200),
    };
    HetznerHost::at(settings, api, Duration::from_millis(1)).unwrap()
}

async fn world() -> (Fake, HetznerHost) {
    let fake = Fake::default();
    let host = host_with(&fake.serve().await, TOKEN);
    (fake, host)
}

fn plan(name: &str) -> MachinePlan {
    MachinePlan {
        id: InstanceId::new(),
        name: name.into(),
        image: Catalog::default()
            .find("almalinux-10", "x86_64")
            .unwrap()
            .clone(),
        capacity: capacity(1, 2, 10),
        keys: vec![KEY.into()],
        setup: "#!/bin/sh\necho été\n".into(),
    }
}

async fn status(host: &dyn Hypervisor, id: InstanceId) -> Option<MachineStatus> {
    let all = host.machines().await.unwrap();
    all.into_iter().find(|m| m.id == id)
}

/// What HOSTRIX relies on, whatever runs the machines.
async fn is_as_agreed(host: &dyn Hypervisor) {
    let plan = plan("web");
    let id = plan.id;
    host.prepare(&plan).await.unwrap();
    // Asked again, there is still one, as it was.
    host.prepare(&plan).await.unwrap();
    let all = host.machines().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].id, &all[0].state), (id, &MachineState::Stopped));
    assert_eq!(all[0].capacity, plan.capacity);

    for _ in 0..2 {
        host.start(id).await.unwrap();
        let now = status(host, id).await.unwrap();
        assert_eq!(now.state, MachineState::Running);
        assert!(now.ssh.is_some());
    }
    for _ in 0..2 {
        host.stop(id, 5).await.unwrap();
        assert_eq!(status(host, id).await.unwrap().state, MachineState::Stopped);
    }
    let larger = capacity(3, 6, 60);
    for _ in 0..2 {
        host.stop(id, 5).await.unwrap();
        host.resize(id, &larger).await.unwrap();
        assert_eq!(status(host, id).await.unwrap().capacity, larger);
    }
    let smaller = host.resize(id, &capacity(1, 2, 10)).await.unwrap_err();
    assert!(smaller.to_string().contains("only grows"), "{smaller}");
    host.start(id).await.unwrap();
    for _ in 0..2 {
        host.remove(id).await.unwrap();
        assert!(status(host, id).await.is_none());
    }
    assert!(host.start(id).await.is_err());
}

#[tokio::test]
async fn every_host_does_as_agreed() {
    is_as_agreed(&SimulatedHost::new(capacity(8, 16, 200))).await;
    let (fake, host) = world().await;
    is_as_agreed(&host).await;
    assert!(fake.now().servers.is_empty());
}

#[tokio::test]
async fn a_server_is_made_once_and_the_cheapest() {
    let (fake, host) = world().await;
    let web = plan("web");
    // It is made, and the answer lost: the next try finds it.
    fake.now().lose = 1;
    let lost = host.prepare(&web).await.unwrap_err();
    assert_eq!(lost.kind(), ErrorKind::Unavailable, "tried again: {lost}");
    host.prepare(&web).await.unwrap();
    assert_eq!(fake.now().servers.len(), 1);
    assert_eq!(fake.changes(), ["POST /servers"]);
    let made = fake.now().servers.values().next().unwrap().clone();
    // Not the old one, nor the one of another processor.
    assert_eq!(made["server_type"]["name"], "cx23");
    let end = web.id.to_string();
    let name = format!("web-{}", &end[end.len() - 8..]);
    assert_eq!(made["name"], name.as_str());

    // Sold out, a larger one is taken; nothing left, it waits.
    fake.now().sold_out = vec!["cx23"];
    let second = plan("web");
    host.prepare(&second).await.unwrap();
    let sizes: Vec<Value> = {
        let project = fake.now();
        let sizes = project.servers.values();
        sizes.map(|s| s["server_type"]["name"].clone()).collect()
    };
    assert_eq!(sizes, ["cx23", "cx33"]);
    fake.now().sold_out = vec!["cx23", "cx33", "cpx32"];
    let none = host.prepare(&plan("api")).await.unwrap_err();
    assert_eq!(none.kind(), ErrorKind::Unavailable, "{none}");
    // Larger than any of them: it never will be.
    let mut huge = plan("huge");
    huge.capacity = capacity(64, 8, 40);
    let never = host.prepare(&huge).await.unwrap_err();
    assert_eq!(never.kind(), ErrorKind::InvalidInput, "{never}");
}

#[tokio::test]
async fn what_the_provider_refuses_is_said_and_the_token_never() {
    let (fake, host) = world().await;
    for (status, code, kind) in [
        (403, "resource_limit_exceeded", ErrorKind::Unavailable),
        (409, "uniqueness_error", ErrorKind::Unavailable),
        (412, "resource_unavailable", ErrorKind::Unavailable),
        (422, "invalid_input", ErrorKind::InvalidInput),
        (429, "rate_limit_exceeded", ErrorKind::Unavailable),
    ] {
        fake.now().refuse = Some((status, code));
        let error = host.prepare(&plan("web")).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
        assert!(error.to_string().contains(code), "{error}");
    }
    assert!(fake.now().servers.is_empty());
    let stranger = host_with(&fake.serve().await, "another-token");
    let error = stranger.machines().await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    assert!(error.to_string().contains("unauthorized"), "{error}");
    assert!(!format!("{error} {stranger:?}").contains("another-token"));
    let nobody = host_with("http://127.0.0.1:9/v1", TOKEN);
    let error = nobody.machines().await.unwrap_err();
    assert!(error.to_string().contains("does not answer"), "{error}");
}

#[tokio::test]
async fn a_machine_that_does_not_obey_is_cut_and_one_turned_off_is_seen() {
    let (fake, host) = world().await;
    let web = plan("web");
    host.prepare(&web).await.unwrap();
    host.start(web.id).await.unwrap();
    // From inside, or in the console of the provider.
    let id = *fake.now().servers.keys().next().unwrap();
    fake.now().servers.get_mut(&id).unwrap()["status"] = json!("off");
    let seen = status(&host, web.id).await.unwrap();
    assert_eq!(seen.state, MachineState::TurnedOff);
    host.start(web.id).await.unwrap();
    // The labels of someone else are left as they are.
    fake.now().servers.get_mut(&id).unwrap()["labels"]["theirs"] = json!("kept");
    fake.now().stubborn = true;
    fake.changes();
    host.stop(web.id, 0).await.unwrap();
    let to = |what: &str| format!("POST /servers/{id}/actions/{what}");
    assert_eq!(
        fake.changes(),
        [format!("PUT /servers/{id}"), to("shutdown"), to("poweroff")]
    );
    assert_eq!(fake.now().servers[&id]["labels"]["theirs"], "kept");
    // Without IPv4, it is reached by IPv6.
    fake.now().servers.get_mut(&id).unwrap()["public_net"]["ipv4"] = Value::Null;
    let ssh = status(&host, web.id).await.unwrap().ssh;
    assert_eq!(ssh.as_deref(), Some("[2001:db8::1]:22"));
}

#[tokio::test]
async fn a_list_of_several_pages_is_whole_or_refused() {
    let (fake, host) = world().await;
    let web = plan("web");
    host.prepare(&web).await.unwrap();
    let one = fake.now().servers.values().next().unwrap().clone();
    for id in 1000..1070_u64 {
        let mut other = one.clone();
        other["id"] = json!(id);
        other["labels"]["hostrix-machine"] = json!(InstanceId::new().to_string());
        fake.now().servers.insert(id, other);
    }
    assert_eq!(host.machines().await.unwrap().len(), 71);
    fake.now().shrink = true;
    let changed = host.machines().await.unwrap_err();
    assert_eq!(changed.kind(), ErrorKind::Unavailable, "{changed}");
}

async fn settled(
    compute: &Compute,
    store: &MemoryResources,
    of: &Resource,
) -> (Resource, MachineSpec) {
    compute.settle().await.unwrap();
    let now = store.get(of.id).await.unwrap();
    let spec = now.spec().unwrap();
    (now, spec)
}

#[tokio::test]
async fn nobody_pays_without_having_said_so() {
    let (fake, host) = world().await;
    let store = Arc::new(MemoryResources::new(Arc::new(ManualClock::default())));
    let here = SimulatedHost::new(capacity(2, 2, 40));
    let hosts: [(String, Arc<dyn Hypervisor>); 2] = [
        ("here".into(), Arc::new(here)),
        ("cloud".into(), Arc::new(host)),
    ];
    let compute = Compute::new(store.clone(), hosts, Catalog::default());
    let new = |name: &str, on: Option<&str>| NewMachine {
        name: name.into(),
        image: "debian-13".into(),
        capacity: capacity(1, 2, 10),
        keys: vec![KEY.into()],
        host: on.map(str::to_owned),
        ..NewMachine::default()
    };
    let one = compute.create("1", None, new("one", None)).await.unwrap();
    let two = compute.create("2", None, new("two", None)).await.unwrap();
    let (_, spec) = settled(&compute, &store, &one.resource).await;
    assert_eq!(spec.seen.host.as_deref(), Some("here"));
    // Here is full, the provider is not: it waits all the same.
    let (now, spec) = settled(&compute, &store, &two.resource).await;
    assert_eq!((now.state, spec.seen.host), (ResourceState::Pending, None));
    // Nobody is there: the provider is not even asked.
    assert!(fake.now().asked.is_empty());
    let large = NewMachine {
        capacity: capacity(4, 8, 40),
        ..new("large", None)
    };
    let refused = compute.create("3", None, large.clone()).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::LimitExceeded);

    let large = NewMachine {
        host: Some("cloud".into()),
        ..large
    };
    let large = compute.create("4", None, large).await.unwrap().resource;
    let (now, spec) = settled(&compute, &store, &large).await;
    assert_eq!(now.state, ResourceState::Active, "{:?}", spec.seen.note);
    assert_eq!(spec.seen.host.as_deref(), Some("cloud"));
    assert!(spec.seen.running && spec.seen.ssh.unwrap().ends_with(":22"));
    let body = {
        let project = fake.now();
        let made = project
            .asked
            .iter()
            .find(|(what, _)| what == "POST /servers");
        made.unwrap().1.clone()
    };
    assert_eq!(
        (&body["image"], &body["location"]),
        (&json!("debian-13"), &json!("fsn1"))
    );

    // Not more than the installation allows, nor what it does not have.
    let over = NewMachine {
        capacity: capacity(16, 2, 10),
        ..new("over", Some("cloud"))
    };
    let over = compute.create("5", None, over).await.unwrap_err();
    assert_eq!(over.kind(), ErrorKind::LimitExceeded);
    let arch = NewMachine {
        image: "arch".into(),
        capacity: capacity(1, 2, 40),
        ..new("arch", Some("cloud"))
    };
    let arch = compute.create("6", None, arch).await.unwrap_err();
    assert!(arch.to_string().contains("does not make arch"), "{arch}");
    let nowhere = compute.create("7", None, new("x", Some("moon"))).await;
    assert_eq!(nowhere.unwrap_err().kind(), ErrorKind::NotFound);

    // Grown, stopped, removed, as one of here.
    let ask = async |ask: Ask, key: &str| {
        let now = store.get(large.id).await.unwrap();
        compute.ask(key, None, &now, None, ask).await.unwrap();
        settled(&compute, &store, &large).await
    };
    let grow = Ask::Resize(capacity(4, 8, 100));
    let (now, spec) = ask(grow, "grow").await;
    assert_eq!(
        (now.state, spec.seen.running),
        (ResourceState::Active, true)
    );
    let server = fake.now().servers.values().next().unwrap().clone();
    assert_eq!(server["server_type"]["name"], "cpx32");
    assert_eq!(server["primary_disk_size"], 160);
    let (_, spec) = ask(Ask::Stop, "stop").await;
    assert!(!spec.seen.running);
    let now = store.get(large.id).await.unwrap();
    compute
        .ask("end", None, &now, None, Ask::Remove)
        .await
        .unwrap();
    compute.settle().await.unwrap();
    assert!(fake.now().servers.is_empty());
    assert!(store.get(large.id).await.is_err());
}
