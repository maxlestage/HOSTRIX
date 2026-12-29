//! Three real hostrixd that go on for each other.
//!
//! One is there first, with its data. Two others join it with the ticket it
//! gives. It is killed: another leads by itself, with the applications, the
//! accounts and the keys. Started again, the first one waits, then is given
//! the lead back, and gives it up when it is stopped. Alone at last, one
//! goes on because it is told to.

#![cfg(unix)]
// The helpers stop the test on any surprise, as the test itself does.
#![allow(clippy::unwrap_used)]
// Every hostrixd is held by a `Guard`, which kills and waits for it.
#![allow(clippy::zombie_processes)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use common::{Guard, api, eventually, fake_github, hostrixd, repository, run, stop};
use serde_json::{Value, json};

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const SOON: Duration = Duration::from_secs(60);

struct Server {
    name: &'static str,
    config: PathBuf,
    api: String,
    running: Option<Guard>,
}

impl Server {
    fn new(dir: &Path, name: &'static str, port: u16, ticket: bool) -> Self {
        let config = dir.join(format!("{name}.toml"));
        let api = format!("127.0.0.1:{port}");
        let ticket = if ticket {
            format!(
                "ticket = \"{}\"",
                dir.join(format!("{name}.json")).display()
            )
        } else {
            String::new()
        };
        let text = format!(
            r#"[paths]
data_dir = "{data}"

[api]
listen = "{api}"
rate_limit_per_second = 10000
rate_limit_burst = 10000

[database]
backup_dir = "{backup}"

[proxy]
http_port = {proxy}
app_port_start = {start}
app_port_end = {end}

[network]
service_port_start = {services}
service_port_end = {last}

[log]
format = "json"

[cluster]
listen = "{nodes}"

[quorum]
listen = "{address}"
name = "{name}"
address = "{address}"
{ticket}
"#,
            data = dir.join(name).display(),
            backup = dir.join(format!("{name}-backup")).display(),
            address = Self::address(port),
            nodes = Self::nodes(port),
            proxy = port + 2,
            start = port + 3,
            end = port + 40,
            services = port + 41,
            last = port + 80,
        );
        std::fs::write(&config, text).unwrap();
        Self {
            name,
            config,
            api,
            running: None,
        }
    }

    /// The same, with `more` in its configuration.
    fn with(self, more: &str) -> Self {
        let text = std::fs::read_to_string(&self.config).unwrap();
        std::fs::write(&self.config, format!("{text}\n{more}")).unwrap();
        self
    }

    /// Adds `other` to the quorum that this server leads, and starts it.
    fn takes(&self, bearer: &str, other: &mut Self, port: u16) {
        let new = json!({ "name": other.name, "address": Self::address(port) });
        let (status, ticket) = self.call(bearer, "POST", "/v1/quorum/servers", &new);
        assert_eq!(status, 201, "{ticket}");
        let (status, twice) = self.call(bearer, "POST", "/v1/quorum/servers", &new);
        assert_eq!(status, 409, "{twice}");
        let file = other.config.with_extension("json");
        std::fs::write(file, ticket.to_string()).unwrap();
        other.start();
    }

    fn address(port: u16) -> String {
        format!("127.0.0.1:{}", port + 1)
    }

    /// Where its nodes and its regions connect.
    fn nodes(port: u16) -> String {
        format!("127.0.0.1:{}", port + 81)
    }

    /// The server of a region of those of `ports`.
    fn region(dir: &Path, port: u16, ports: &[u16]) -> Self {
        let mut region = Self::new(dir, "paris", port, false);
        let text = std::fs::read_to_string(&region.config).unwrap();
        let (text, _) = text.split_once("[cluster]").unwrap();
        let above: Vec<String> = ports.iter().map(|port| Self::nodes(*port)).collect();
        let text = format!(
            "{text}[region]\nenrollment = \"{}\"\ncontrol = \"{}\"\n",
            dir.join("paris.json").display(),
            above.join(","),
        );
        std::fs::write(&region.config, text).unwrap();
        region.name = "paris";
        region
    }

    fn start(&mut self) {
        let shown = || match std::env::var_os("JOURNEY_VERBOSE") {
            Some(_) => Stdio::inherit(),
            None => Stdio::null(),
        };
        let mut command = hostrixd(&self.config);
        let child = command.stdout(shown()).stderr(shown()).spawn().unwrap();
        self.running = Some(Guard(child));
    }

    /// As when the machine is gone.
    fn kill(&mut self) {
        self.running = None;
    }

    /// Its status, when it answers.
    fn status(&self, path: &str) -> Option<(u16, String)> {
        std::net::TcpStream::connect(&self.api).ok()?;
        // It may stop between the two.
        std::panic::catch_unwind(|| api(&self.api, "GET", path, &[], "")).ok()
    }

    fn leads(&self) -> bool {
        self.status("/health/leader").is_some_and(|(s, _)| s == 200)
    }

    fn waits(&self) -> bool {
        self.status("/health")
            .is_some_and(|(s, body)| s == 200 && body.contains("standby"))
    }

    fn call(&self, bearer: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let bearer = format!("Bearer {bearer}");
        let body = match body {
            Value::Null => String::new(),
            body => body.to_string(),
        };
        let headers = [("authorization", bearer.as_str())];
        let (status, answer) = api(&self.api, method, path, &headers, &body);
        (
            status,
            serde_json::from_str(&answer).unwrap_or(Value::String(answer)),
        )
    }

    fn sign_in(&self) -> String {
        let body = json!({ "email": EMAIL, "password": PASSWORD }).to_string();
        let (status, signed) = api(&self.api, "POST", "/v1/auth/sign-in", &[], &body);
        assert_eq!(status, 201, "{signed}");
        let signed: Value = serde_json::from_str(&signed).unwrap();
        signed["token"].as_str().unwrap().to_owned()
    }

    /// Waits until the loss of one server is stood, from this leader.
    fn whole(&self, bearer: &str) -> Value {
        eventually("every server has everything", SOON, || {
            let (status, seen) = self.call(bearer, "GET", "/v1/quorum", &Value::Null);
            assert_eq!(status, 200, "{seen}");
            let quorum = &seen["quorum"];
            let members = quorum["members"].as_array().unwrap();
            let follow = members
                .iter()
                .all(|m| m["votes"] == true && m["behind"].as_u64().is_some_and(|b| b < 64));
            (members.len() == 3 && follow && quorum["spare"] == 1).then(|| quorum.clone())
        })
    }
}

/// The one of `servers` that leads.
fn leader(servers: &[Server], among: &[usize]) -> usize {
    eventually("a leader", SOON, || {
        among.iter().copied().find(|&i| servers[i].leads())
    })
}

fn app_names(server: &Server, bearer: &str) -> Vec<String> {
    let (status, apps) = server.call(bearer, "GET", "/v1/apps", &Value::Null);
    assert_eq!(status, 200, "{apps}");
    let apps = apps.as_array().unwrap().iter();
    apps.map(|app| app["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn another_server_goes_on_when_the_one_that_leads_is_lost() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path();
    let ports = [26_100, 26_200, 26_300];
    let mut servers = vec![
        Server::new(dir, "cloud-1", ports[0], false),
        Server::new(dir, "cloud-2", ports[1], true),
        Server::new(dir, "cloud-3", ports[2], true),
    ];
    // A server that was there before the others, with its data.
    run(hostrixd(&servers[0].config)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    servers[0].start();
    assert_eq!(leader(&servers, &[0]), 0);
    let bearer = servers[0].sign_in();

    let (one, others) = servers.split_at_mut(1);
    for (other, port) in others.iter_mut().zip(&ports[1..]) {
        one[0].takes(&bearer, other, *port);
    }
    let first = servers[0].whole(&bearer);

    // The others say that they wait, and where to go.
    for waiting in &servers[1..] {
        eventually("it says that it waits", SOON, || {
            waiting.waits().then_some(())
        });
    }
    assert!(!servers[1].leads());
    let (status, said) = servers[1].status("/v1/apps").unwrap();
    assert_eq!(status, 503);
    assert!(said.contains("cloud-1 leads"), "{said}");

    // The server of a region, joined to the three.
    let (status, made) =
        servers[0].call(&bearer, "POST", "/v1/regions", &json!({ "name": "france" }));
    assert_eq!(status, 201, "{made}");
    let new = json!({ "name": "paris", "region": "france" });
    let (status, given) = servers[0].call(&bearer, "POST", "/v1/clusters", &new);
    assert_eq!(status, 201, "{given}");
    std::fs::write(dir.join("paris.json"), given.to_string()).unwrap();
    let mut region = Server::region(dir, 26_400, &ports);
    region.start();
    let joined = |server: &Server, bearer: &str| {
        eventually("the region is joined to the one that leads", SOON, || {
            let (status, paris) = server.call(bearer, "GET", "/v1/clusters/paris", &Value::Null);
            assert_eq!(status, 200, "{paris}");
            let paris = &paris["cluster"];
            let seen = paris["last_seen_at"].as_str()?.to_owned();
            (paris["state"] == "online").then_some(seen)
        })
    };
    let before = joined(&servers[0], &bearer);

    // Answered, then gone at once: it was kept.
    let shop = json!({ "name": "shop" });
    let (status, made) = servers[0].call(&bearer, "POST", "/v1/apps", &shop);
    assert_eq!(status, 201, "{made}");
    let secret = json!({ "value": "s3cr3t-of-the-shop" });
    let path = "/v1/apps/shop/secrets/API_KEY";
    let (status, set) = servers[0].call(&bearer, "PUT", path, &secret);
    assert!((200..300).contains(&status), "{status} {set}");
    servers[0].kill();
    let second = leader(&servers, &[1, 2]);

    // The session of before goes on, and so does the password.
    assert_eq!(app_names(&servers[second], &bearer), ["shop"]);
    let bearer = servers[second].sign_in();
    let (status, secrets) =
        servers[second].call(&bearer, "GET", "/v1/apps/shop/secrets", &Value::Null);
    assert_eq!(status, 200, "{secrets}");
    assert!(secrets.to_string().contains("API_KEY"), "{secrets}");
    let (_, seen) = servers[second].call(&bearer, "GET", "/v1/quorum", &Value::Null);
    let fence = |quorum: &Value| quorum["fence"].as_u64().unwrap();
    assert!(fence(&seen["quorum"]) > fence(&first), "{seen}");
    // Its copy of the audit log is a sound one.
    let (status, audit) = servers[second].call(&bearer, "GET", "/v1/audit/integrity", &Value::Null);
    assert_eq!(status, 200, "{audit}");

    // The region found the one that leads by itself.
    eventually("the region is heard again", SOON, || {
        (joined(&servers[second], &bearer) > before).then_some(())
    });

    // What is done without the first one is there when it is back.
    let blog = json!({ "name": "blog" });
    let (status, made) = servers[second].call(&bearer, "POST", "/v1/apps", &blog);
    assert_eq!(status, 201, "{made}");
    servers[0].start();
    eventually("the first one waits", SOON, || {
        servers[0].waits().then_some(())
    });
    servers[second].whole(&bearer);

    // Given the lead, the one that had it stops; the system starts it again.
    let path = "/v1/quorum/servers/cloud-1/lead";
    let (status, given) = servers[second].call(&bearer, "POST", path, &Value::Null);
    assert_eq!(status, 202, "{given}");
    let mut stopped = servers[second].running.take().unwrap();
    assert_eq!(stopped.0.wait().unwrap().code(), Some(75));
    servers[second].start();
    assert_eq!(leader(&servers, &[0, 1, 2]), 0);
    let mut names = app_names(&servers[0], &bearer);
    names.sort();
    assert_eq!(names, ["blog", "shop"]);
    servers[0].whole(&bearer);

    // Stopped as the system does, another leads.
    stop(servers[0].running.take().unwrap());
    let third = leader(&servers, &[1, 2]);
    let other = 3 - third;

    // One left: nothing is done, until it is told to go on alone.
    servers[third].kill();
    std::thread::sleep(Duration::from_secs(10));
    assert!(!servers[other].leads());
    stop(servers[other].running.take().unwrap());
    run(hostrixd(&servers[other].config).arg("--quorum-alone"));
    // The ticket it had is not one of the quorum that begins.
    servers[other].start();
    assert_eq!(leader(&servers, &[other]), other);
    let mut names = app_names(&servers[other], &bearer);
    names.sort();
    assert_eq!(names, ["blog", "shop"]);
    let (_, alone) = servers[other].call(&bearer, "GET", "/v1/quorum", &Value::Null);
    let alone = &alone["quorum"];
    assert_eq!(alone["members"].as_array().unwrap().len(), 1);
    assert!(fence(alone) > fence(&seen["quorum"]), "{alone}");
}

/// The node `node-1`, on a machine of its own, that looks for the server that
/// leads among those `control` says: what it runs.
fn node(dir: &Path, given: &Value, control: &str) -> Arc<dyn hostrix_contracts::node::DataPlane> {
    use hostrix_agent_protocol::{Capacity, tls};
    use hostrix_nodes::agent::{FixedCapacity, NodeAgent};
    use hostrix_nodes::controls::Controls;
    use hostrix_nodes::outpost::{Dialer, Outpost};
    let given: hostrix_nodes::Enrollment = serde_json::from_value(given.clone()).unwrap();
    let clock: hostrix_core::clock::SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let journal = hostrix_nodes::journal::Journal::open(&dir.join("state")).unwrap();
    let journal = Arc::new(journal);
    let machine = hostrix_deploy::node::this_machine(
        &dir.join("logs"),
        26_800..=26_819,
        None,
        Arc::clone(&journal) as Arc<dyn hostrix_contracts::events::EventSink>,
        Arc::clone(&clock),
        None,
        Default::default(),
    )
    .unwrap();
    let control = Controls::parse(control).unwrap();
    let agent = NodeAgent {
        name: given.node.clone(),
        key: given.protocol_key().unwrap(),
        node: Arc::new(machine.node),
        capacity: Arc::new(FixedCapacity(Capacity {
            cpu_millis: 4000,
            memory_mib: 4096,
            disk_mib: 4096,
            ports: 20,
        })),
        clock: Arc::clone(&clock),
        heartbeat: Duration::from_secs(1),
        quiet: hostrix_nodes::agent::QUIET,
        software: env!("CARGO_PKG_VERSION").to_owned(),
        journal,
        updates: None,
        credentials: given.credentials(),
        databases: None,
        edge: None,
        outpost: Some(Arc::new(Outpost::new(
            hostrix_artifacts::ArtifactStore::new(dir.join("artifacts"), clock),
            dir.join("runtimes"),
            dir.join("logs"),
            Dialer::new(control.clone(), given.credentials()),
        ))),
    };
    let running = Arc::clone(&agent.node);
    let config = tls::client_config(&given.ca_pem, &given.identity()).unwrap();
    std::thread::spawn(move || {
        let connector = tokio_rustls::TlsConnector::from(config);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            loop {
                if let Ok(socket) = tokio::net::TcpStream::connect(control.current()).await
                    && let Ok(stream) = connector.connect(tls::control_server_name(), socket).await
                {
                    let _ = agent.run(stream).await;
                }
                control.advance();
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
    });
    running
}

/// Stops what a node runs when the test ends, even on a failure: left
/// behind, it would hold a port of the next run.
struct Emptied(Arc<dyn hostrix_contracts::node::DataPlane>);

impl Drop for Emptied {
    fn drop(&mut self) {
        let Ok(runtime) = tokio::runtime::Runtime::new() else {
            return;
        };
        for instance in self.0.all_instances() {
            runtime.block_on(self.0.retire(instance.id, Duration::ZERO));
        }
    }
}

#[test]
fn the_applications_of_the_nodes_run_again_from_the_next_server() {
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path();
    let mirror = dir.join("git");
    // Its node is this very program, that serves no site as HOSTRIX does.
    let manifest = "[placement]\nnodes = true\n[run]\n\
        command = 'exec python3 -m http.server \"$PORT\" --bind 127.0.0.1 --directory public'\n";
    let commit = repository(dir, &mirror, manifest);
    let key = dir.join("github-app.pem");
    run(std::process::Command::new("openssl")
        .args(["genrsa", "-out"])
        .arg(&key)
        .arg("2048"));
    let github = format!(
        "[github]\nurl = \"file://{}\"\napi_url = \"{}\"\napp_id = 42\nprivate_key_path = \"{}\"\nwebhook_secret = \"a webhook secret\"\n",
        mirror.display(),
        fake_github(),
        key.display(),
    );
    let ports = [26_500, 26_600, 26_700];
    let mut servers = [
        Server::new(dir, "cloud-1", ports[0], false).with(&github),
        Server::new(dir, "cloud-2", ports[1], true).with(&github),
        Server::new(dir, "cloud-3", ports[2], true).with(&github),
    ];
    run(hostrixd(&servers[0].config)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    servers[0].start();
    leader(&servers, &[0]);
    let bearer = servers[0].sign_in();
    let (one, others) = servers.split_at_mut(1);
    for (other, port) in others.iter_mut().zip(&ports[1..]) {
        one[0].takes(&bearer, other, *port);
    }
    let (status, given) =
        servers[0].call(&bearer, "POST", "/v1/nodes", &json!({ "name": "node-1" }));
    assert_eq!(status, 201, "{given}");
    let control: Vec<String> = ports.iter().map(|port| Server::nodes(*port)).collect();
    let node = node(&dir.join("node-1"), &given, &control.join(","));
    let _emptied = Emptied(Arc::clone(&node));
    servers[0].whole(&bearer);

    let app = json!({ "name": "shop", "repository": "acme/shop", "branch": "main" });
    let (status, made) = servers[0].call(&bearer, "POST", "/v1/apps", &app);
    assert_eq!(status, 201, "{made}");
    let path = "/v1/apps/shop/deployments";
    let deploy = json!({ "commit": commit });
    let asked = "/v1/apps/shop/environments/production/deploy";
    let (status, asked) = servers[0].call(&bearer, "POST", asked, &deploy);
    assert_eq!(status, 202, "{asked}");
    let deployed = |server: &Server| {
        let (status, all) = server.call(&bearer, "GET", path, &Value::Null);
        assert_eq!(status, 200, "{all}");
        all[0].clone()
    };
    eventually("the deployment", Duration::from_secs(180), || {
        let last = deployed(&servers[0]);
        assert_ne!(last["status"], "failed", "{last:#}");
        (last["status"] == "succeeded").then_some(())
    });
    let page = |port: u16| {
        let (status, page) = api(&format!("127.0.0.1:{port}"), "GET", "/", &[], "");
        status == 200 && page.contains("Shop")
    };
    let alive = || {
        let mut all = node.all_instances().into_iter();
        all.find(|instance| instance.status.state.is_alive())
    };
    let first = alive().expect("it runs on the node");
    assert!(page(first.port));
    // The others copy what was built.
    let copied = |server: &Server| {
        let apps = dir.join(server.name).join("artifacts");
        let apps = std::fs::read_dir(apps).into_iter().flatten().flatten();
        let mut builds = apps.flat_map(|app| std::fs::read_dir(app.path()).into_iter().flatten());
        builds.any(|build| build.unwrap().path().join("artifact.json").is_file())
    };
    eventually("the artifact on each server", SOON, || {
        servers[1..].iter().all(copied).then_some(())
    });

    // Answered once a majority has it, and all that came before.
    let (status, made) = servers[0].call(&bearer, "POST", "/v1/apps", &json!({ "name": "later" }));
    assert_eq!(status, 201, "{made}");
    servers[0].kill();
    // Nobody leads: it goes on serving where it is.
    std::thread::sleep(Duration::from_secs(1));
    assert!(page(first.port));
    let second = leader(&servers, &[1, 2]);
    // Nothing is built again: the artifact is there.
    let again = eventually("the application runs again", SOON, || {
        alive().filter(|instance| instance.id != first.id && page(instance.port))
    });
    assert_eq!(again.release, first.release);
    eventually("the one of before is stopped", SOON, || {
        let mut all = node.all_instances().into_iter();
        all.all(|i| i.id != first.id || !i.status.state.is_alive())
            .then_some(())
    });
    assert_eq!(deployed(&servers[second])["commit"], commit.as_str());
}

/// Asks the server at `address` for the application `name`, for `patience`
/// at most: whether it answered that it is made.
fn makes(address: &str, bearer: &str, name: &str, patience: Duration) -> bool {
    use std::io::{Read as _, Write as _};
    let Ok(mut stream) = std::net::TcpStream::connect(address) else {
        return false;
    };
    stream.set_read_timeout(Some(patience)).unwrap();
    let body = json!({ "name": name }).to_string();
    let request = format!(
        "POST /v1/apps HTTP/1.1\r\nHost: {address}\r\nauthorization: Bearer {bearer}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut answer = [0; 12];
    stream.write_all(request.as_bytes()).is_ok()
        && stream.read_exact(&mut answer).is_ok()
        && &answer == b"HTTP/1.1 201"
}

/// Applications made without a pause, wherever they are taken, while the one
/// that leads is killed, or frozen then let go with a request it had not read
/// yet: each one answered is there at the end, whoever answered.
#[test]
fn what_was_answered_outlives_every_leader() {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    let temporary = tempfile::tempdir().unwrap();
    let dir = temporary.path();
    let ports = [23_100, 23_200, 23_300];
    let mut servers = vec![
        Server::new(dir, "cloud-1", ports[0], false),
        Server::new(dir, "cloud-2", ports[1], true),
        Server::new(dir, "cloud-3", ports[2], true),
    ];
    run(hostrixd(&servers[0].config)
        .args(["--create-owner", EMAIL, "--name", "Owner"])
        .env("HOSTRIX_OWNER_PASSWORD", PASSWORD));
    servers[0].start();
    assert_eq!(leader(&servers, &[0]), 0);
    let bearer = servers[0].sign_in();
    let (one, others) = servers.split_at_mut(1);
    for (other, port) in others.iter_mut().zip(&ports[1..]) {
        one[0].takes(&bearer, other, *port);
    }
    servers[0].whole(&bearer);

    let answered = Mutex::new(Vec::new());
    let over = AtomicBool::new(false);
    let addresses: Vec<String> = servers.iter().map(|server| server.api.clone()).collect();
    let mut last = 0;
    std::thread::scope(|scope| {
        // Whatever ends this block, the writers stop.
        struct Over<'a>(&'a AtomicBool);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _over = Over(&over);
        for writer in 0..3 {
            let (answered, over, addresses, bearer) = (&answered, &over, &addresses, &bearer);
            scope.spawn(move || {
                for n in 0.. {
                    if over.load(Ordering::Relaxed) {
                        return;
                    }
                    let name = format!("app-{writer}-{n}");
                    let address = &addresses[(writer + n) % addresses.len()];
                    if makes(address, bearer, &name, Duration::from_secs(2)) {
                        answered.lock().unwrap().push(name);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
        }
        for round in 0..4 {
            let now = leader(&servers, &[0, 1, 2]);
            let before = answered.lock().unwrap().len();
            eventually("applications made by this leader", SOON, || {
                (answered.lock().unwrap().len() >= before + 10).then_some(())
            });
            let among: Vec<usize> = (0..3).filter(|&other| other != now).collect();
            if round % 2 == 0 {
                servers[now].kill();
                last = leader(&servers, &among);
            } else {
                let pid = servers[now].running.as_ref().unwrap().0.id().to_string();
                let signal =
                    |signal: &str| run(std::process::Command::new("kill").args([signal, &pid]));
                signal("-STOP");
                // Sent to it while it is frozen, read once another leads.
                let (late, address, bearer) = (&answered, &addresses[now], &bearer);
                scope.spawn(move || {
                    let name = format!("late-{round}");
                    if makes(address, bearer, &name, SOON) {
                        late.lock().unwrap().push(name);
                    }
                });
                last = leader(&servers, &among);
                signal("-CONT");
                // It sees that it does not lead any more, and stops.
                let mut frozen = servers[now].running.take().unwrap();
                eventually("the one that was frozen stops", SOON, || {
                    frozen.0.try_wait().unwrap()
                });
            }
            servers[now].start();
            eventually("it follows again", SOON, || {
                servers[now].waits().then_some(())
            });
            servers[last].whole(&bearer);
        }
    });
    let answered = answered.into_inner().unwrap();
    assert!(answered.len() >= 40, "{}", answered.len());

    // On the one that leads, then on another once this one is gone.
    for _ in 0..2 {
        let there = app_names(&servers[last], &bearer);
        let lost: Vec<&String> = answered
            .iter()
            .filter(|name| !there.contains(name))
            .collect();
        assert!(lost.is_empty(), "of {}: {lost:?}", answered.len());
        servers[last].kill();
        let others: Vec<usize> = (0..3).filter(|&other| other != last).collect();
        if servers[others[0]].running.is_none() || servers[others[1]].running.is_none() {
            break;
        }
        last = leader(&servers, &others);
    }
}
