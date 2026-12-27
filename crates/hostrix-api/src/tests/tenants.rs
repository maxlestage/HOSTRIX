//! Two organisations on one HOSTRIX. Ana has every right on hers, none on
//! the other: she calls every route there is with what is of the other one,
//! by its name and by its identifier, with her session and with a token of
//! hers. Nothing is given, nothing is said, nothing changes.

use hostrix_backup::{BackupKey, Copies, CopyPlan, Destination, DirectoryTarget, Retention};
use hostrix_compute::Compute;
use hostrix_compute::catalog::Catalog;
use hostrix_compute::simulated::SimulatedHost;
use hostrix_contracts::cloud::{Capacity, Hypervisor};
use hostrix_databases::simulated::SimulatedServer;
use hostrix_databases::{Databases, Parts};
use hostrix_network::private::Networks;
use hostrix_objects::Objects;
use serde_json::json;

use super::given_roles::{World, world_with};
use super::*;

const ROOM: Capacity = Capacity {
    cpu_millis: 16_000,
    memory_mib: 32_768,
    disk_mib: 400_000,
    gpus: 0,
};

/// What each organisation has, `x` in every name and value of it.
struct Tenant {
    /// The parts of an address, by name first, by identifier next.
    parts: Vec<(&'static str, Vec<String>)>,
}

impl Tenant {
    /// The values an address part may have.
    fn of(&self, part: &str) -> &[String] {
        let found = self.parts.iter().find(|(name, _)| *name == part);
        found.map_or(&[], |(_, values)| values)
    }
}

/// A server where no service runs.
#[derive(Debug)]
struct Still;

#[async_trait::async_trait]
impl hostrix_marketplace::Platform for Still {
    async fn back_up(&self, _: AppId) -> HostrixResult<Option<String>> {
        Ok(None)
    }

    async fn restore(&self, _: AppId, _: &str) -> HostrixResult<()> {
        Ok(())
    }

    fn running(&self, _: AppId) -> usize {
        0
    }

    async fn forget(&self, _: AppId) -> HostrixResult<()> {
        Ok(())
    }
}

/// Every service there is, simulated.
async fn two_organizations() -> (World, Tenant, Tenant) {
    let mut settled = None;
    let w = world_with(|state, dir| {
        let keys = dir.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let keyring = hostrix_secrets::Keyring::open(&keys).unwrap();
        let vault = hostrix_secrets::Vault::new(state.stores.clone(), keyring);
        let store = Arc::new(state.stores.resources());
        let host = Arc::new(SimulatedHost::new(ROOM));
        let hosts = || -> [(String, Arc<dyn Hypervisor>); 1] { [("server".into(), host.clone())] };
        let compute = Compute::new(store.clone(), hosts(), Catalog::default());
        let networks = Networks::asking(
            store.clone(),
            hosts(),
            vec![],
            vec!["127.0.0.1".parse().unwrap()],
        );
        let databases = Databases::new(Parts {
            store,
            hosts: std::collections::BTreeMap::from([(
                "server".to_owned(),
                Arc::new(SimulatedServer::new(ROOM)) as _,
            )]),
            others: None,
            vault: vault.clone(),
            network: None,
            keep_days: 7,
            events: Arc::clone(&state.events) as _,
            clock: Arc::clone(state.stores.clock()),
        });
        state.buckets = Some(crate::buckets::Buckets {
            objects: Objects::new(
                Arc::new(state.stores.resources()),
                state.stores.clone(),
                vault.clone(),
                dir.join("objects"),
            ),
            url: "http://s3.example".into(),
        });
        state.domains = hostrix_domains::Domains::new(
            state.stores.clone(),
            hostrix_domains::MemoryResolver::new(),
            vec!["203.0.113.7".parse().unwrap()],
            None,
        )
        .ok();
        state.storage = Some(hostrix_storage::Storage::new(dir.join("volumes"), 1000));
        state.logs = Some(hostrix_logs::LogStore::new(dir.join("logs")));
        state.marketplace = hostrix_marketplace::Marketplace::new(hostrix_marketplace::Parts {
            stores: state.stores.clone(),
            vault: vault.clone(),
            databases: None,
            domains: None,
            storage: None,
            platform: Arc::new(Still),
            events: Arc::clone(&state.events) as _,
            publishers: Vec::new(),
        })
        .ok();
        let day = Duration::from_secs(86_400);
        state.copies = Copies::open(
            vec![Arc::new(compute.clone())],
            vec![Destination {
                name: "offsite".into(),
                target: Arc::new(DirectoryTarget::new(dir.join("offsite"))),
            }],
            BackupKey::from_bytes([3; 32]),
            dir.join("copies"),
            CopyPlan {
                buckets_every: day,
                disks_every: day,
                keep: Retention::newest(3),
                keep_removed_days: 30,
                check_every: None,
            },
            Arc::clone(&state.events) as _,
            Arc::new(ManualClock::default()),
        )
        .ok();
        let github = hostrix_github::testing::issuing(ManualClock::default());
        state.github = Some(hostrix_github::testing::app(
            github,
            &ManualClock::default(),
        ));
        state.executions = Some(hostrix_executions::Executions::new(
            state.stores.clone(),
            Arc::new(hostrix_contracts::events::NoEvents),
            Arc::new(Busy),
        ));
        state.secrets = Some(vault);
        state.compute = Some(compute.clone());
        state.networks = Some(networks);
        state.databases = Some(databases.clone());
        settled = Some((compute, databases));
    })
    .await;
    let (compute, databases) = settled.unwrap();
    let mut tenants = Vec::new();
    for name in ["acme", "rival"] {
        tenants.push(fill(&w, name, &compute, &databases).await);
    }
    let rival = tenants.pop().unwrap();
    (w, tenants.pop().unwrap(), rival)
}

async fn fill(w: &World, x: &str, compute: &Compute, databases: &Databases) -> Tenant {
    let admin = w.of(Role::Admin);
    let made = async |path: String, body: Value| {
        let (status, made) = w.call("POST", &path, admin, body).await;
        assert!((200..300).contains(&status), "{path}: {status} {made}");
        made
    };
    let put = async |path: String, body: Value| {
        let (status, made) = w.call("PUT", &path, admin, body).await;
        assert!((200..300).contains(&status), "{path}: {status} {made}");
        made
    };
    let id = |of: &Value| match &of["id"] {
        Value::String(id) => id.clone(),
        other => other.to_string(),
    };
    let org = made("/v1/organizations".into(), json!({ "name": x })).await;
    let of = |rest: &str| format!("/v1/organizations/{x}{rest}");
    let project = made(of("/projects"), json!({ "name": format!("{x}-web") })).await;
    let app = made(
        "/v1/apps".into(),
        json!({ "name": format!("{x}-app"), "organization": x, "project": format!("{x}-web") }),
    )
    .await;
    let on = |rest: &str| format!("/v1/apps/{x}-app{rest}");
    let secret = format!("{}_KEY", x.to_uppercase());
    let value = json!({ "value": format!("{x} secret value") });
    put(on(&format!("/secrets/{secret}")), value).await;
    let hostname = format!("{x}.example.com");
    made(on("/domains"), json!({ "hostname": hostname })).await;
    let staging = json!({ "name": format!("{x}-staging") });
    made(on("/environments"), staging).await;
    let person = format!("{x}@example.com");
    let new = json!({
        "email": person, "name": format!("Someone of {x}"), "role": "guest", "password": PASSWORD
    });
    let user = made("/v1/users".into(), new).await;
    let role = json!({ "role": "developer" });
    put(of(&format!("/members/{person}")), role).await;
    let invited = json!({ "email": format!("new@{x}.example"), "role": "viewer" });
    let invitation = made(of("/invitations"), invited).await;
    put(of("/budget"), json!({ "amount": 5_000 })).await;

    let bucket = made(of("/buckets"), json!({ "name": format!("{x}-photos") })).await;
    let key = made(
        of("/object-keys"),
        json!({ "name": format!("{x}-key"), "write": true }),
    )
    .await;
    let machine = made(
        of("/machines"),
        json!({
            "name": format!("{x}-machine"), "image": "debian-13", "setup": "#!/bin/sh",
            "size": { "cpus": 1, "memory_mib": 1024, "disk_mib": 10_240 },
        }),
    )
    .await;
    let disk = json!({ "name": format!("{x}-disk"), "size_mib": 2048 });
    let disk = made(of("/disks"), disk).await;
    let database = made(
        of("/databases"),
        json!({
            "name": format!("{x}-db"), "engine": "postgresql",
            "size": { "cpu_millis": 500, "memory_mib": 512, "disk_mib": 2048 },
        }),
    )
    .await;
    for _ in 0..4 {
        compute.settle().await.unwrap();
        databases.settle().await.unwrap();
    }
    let range = if x == "acme" {
        "10.1.0.0/16"
    } else {
        "10.2.0.0/16"
    };
    let network = json!({ "name": format!("{x}-net"), "range": range });
    let network = made(of("/networks"), network).await;
    put(
        of(&format!("/networks/{x}-net/members/{x}-machine")),
        Value::Null,
    )
    .await;
    let snapshot = made(
        of(&format!("/machines/{x}-machine/snapshots")),
        json!({ "name": format!("{x}-snapshot") }),
    )
    .await;

    // What a deployment leaves.
    let app_id = id(&app);
    let app_key: AppId = app_id.parse().unwrap();
    let builds = w.stores.builds();
    let commit = if x == "acme" { "a" } else { "b" }.repeat(40);
    let build = builds.create(app_key, &commit).await.unwrap();
    let incident = w
        .stores
        .incidents()
        .create(hostrix_database::models::IncidentRecord {
            id: 0,
            subject: format!("{x} subject"),
            app: Some(app_key),
            node: "this server".into(),
            fault: "process".into(),
            symptom: "stopped".into(),
            level: "critical".into(),
            message: format!("{x} is down"),
            confidence: 90,
            suggested: "[]".into(),
            timeline: "[]".into(),
            metrics: "null".into(),
            logs: "[]".into(),
            times: 1,
            started_at: w.stores.clock().now(),
            ended_at: None,
            how: None,
            outcome: None,
        })
        .await
        .unwrap();

    let now = w.stores.clock().now();
    let repair = w
        .stores
        .repairs()
        .create(hostrix_database::models::RepairRecord {
            id: 0,
            subject: format!("{x} subject"),
            app: Some(app_key),
            fault: "process".into(),
            symptom: "stopped".into(),
            since: now,
            confidence: 90,
            evidence: "[]".into(),
            action: "restart".into(),
            state: "asked".into(),
            created_at: now,
            decided_by: None,
            started_at: None,
            ended_at: None,
            outcome: None,
        })
        .await
        .unwrap();
    let advised = w
        .stores
        .recommendations()
        .create(hostrix_database::models::RecommendationRecord {
            id: 0,
            key: format!("size:{x}"),
            kind: "oversized".into(),
            subject: format!("{x} subject"),
            app: Some(app_key),
            environment: None,
            organization: Some(id(&org).parse().unwrap()),
            project: Some(id(&project).parse().unwrap()),
            cause: format!("{x} is down to nothing"),
            evidence: "[]".into(),
            confidence: 90,
            action: "null".into(),
            conditions: "{}".into(),
            risk: "safe".into(),
            cost: None,
            currency: None,
            rollback: String::new(),
            state: "open".into(),
            created_at: now,
            updated_at: now,
            expires_at: now + chrono::Duration::days(7),
            decided_by: None,
            decided_at: None,
            note: None,
            ended_at: None,
            outcome: None,
            result: None,
            result_note: None,
            judged_at: None,
        })
        .await
        .unwrap();
    let execution = hostrix_database::models::Execution {
        id: hostrix_core::id::ExecutionId::new(),
        app: app_key,
        source: hostrix_contracts::execution::Source::Asked,
        name: "/work".into(),
        parent: None,
        step: None,
        path: "/work".into(),
        content_type: "text/plain".into(),
        payload: format!("{x} is down"),
        definition: None,
        state: hostrix_contracts::execution::ExecutionState::Waiting,
        attempts: 0,
        max_attempts: 1,
        timeout_secs: 30,
        backoff_secs: 1,
        lane: String::new(),
        lane_width: 1,
        dedup: None,
        due_at: now,
        status: None,
        answer: None,
        error: None,
        created_at: now,
        started_at: None,
        finished_at: None,
    };
    let (execution, _) = w.stores.executions().add(execution).await.unwrap();
    let service = made(
        of("/installations"),
        json!({ "service": "vaultwarden", "name": format!("{x}-vault"), "project": format!("{x}-web") }),
    )
    .await;

    let both = |name: String, of: &Value| vec![name, id(of)];
    Tenant {
        parts: vec![
            ("org", both(x.into(), &org)),
            ("project", both(format!("{x}-web"), &project)),
            ("app", both(format!("{x}-app"), &app)),
            ("user", both(person, &user)),
            ("env", vec![format!("{x}-staging")]),
            ("secret", vec![secret]),
            ("hostname", vec![hostname]),
            ("invitation", vec![id(&invitation)]),
            ("bucket", both(format!("{x}-photos"), &bucket)),
            ("key", vec![id(&key)]),
            ("machine", both(format!("{x}-machine"), &machine)),
            ("disk", both(format!("{x}-disk"), &disk)),
            ("database", both(format!("{x}-db"), &database)),
            ("network", both(format!("{x}-net"), &network)),
            ("snapshot", vec![format!("{x}-snapshot"), id(&snapshot)]),
            ("build", vec![build.id.to_string()]),
            ("incident", vec![incident.id.to_string()]),
            ("execution", vec![execution.id.to_string()]),
            ("repair", vec![repair.id.to_string()]),
            ("recommendation", vec![advised.id.to_string()]),
            ("installation", both(format!("{x}-vault"), &service)),
            ("copy", both(format!("{x}-disk"), &disk)),
        ],
    }
}

/// The parts of the address of `route`, each with what it names here.
fn names_of(route: &str) -> Vec<(&str, &str)> {
    let parts: Vec<&str> = route.split('/').collect();
    let mut found = Vec::new();
    for pair in parts.windows(2) {
        let Some(name) = pair[1].strip_prefix(':') else {
            continue;
        };
        let what = match (pair[0], name) {
            ("apps", _) | (_, "other") => "app",
            ("users", _) => "user",
            ("secrets", _) => "secret",
            ("repairs", _) => "repair",
            ("recommendations", _) => "recommendation",
            ("incidents", _) if route.starts_with("/v1/incidents") => "incident",
            _ => name,
        };
        found.push((pair[1], what));
    }
    found
}

/// `route` with what is of `whose` for each part, `inner` for what is under
/// the first one: every way to say it.
fn addresses(route: &str, whose: &Tenant, inner: &Tenant) -> Vec<String> {
    let names = names_of(route);
    let ways = if names.is_empty() { 1 } else { 2 };
    let mut all: Vec<String> = (0..ways)
        .map(|way| {
            let mut address = route.to_owned();
            for (nth, (part, what)) in names.iter().enumerate() {
                let values = if nth == 0 { whose } else { inner }.of(what);
                let value = values.get(way).or(values.first());
                let value = value.map_or("1", String::as_str);
                address = address.replacen(part, value, 1);
            }
            address
        })
        .collect();
    all.dedup();
    all
}

/// A body that names what is of the other one, for the routes that take one.
fn body(method: &str, route: &str, x: &Tenant) -> Value {
    match method {
        "GET" => return Value::Null,
        "DELETE" => return json!({}),
        _ => {}
    }
    let one = |what: &str| x.of(what)[0].clone();
    match route {
        "/v1/apps" => {
            json!({ "name": "new", "organization": one("org"), "project": one("project") })
        }
        "/v1/apps/:id/project" => {
            json!({ "organization": one("org"), "project": one("project") })
        }
        route if route.ends_with("/attach") => json!({ "machine": one("machine") }),
        "/v1/organizations/:org/disks" => {
            json!({ "name": "new", "size_mib": 1024, "machine": one("machine") })
        }
        "/v1/organizations/:org/object-keys" => json!({ "name": "new", "bucket": one("bucket") }),
        "/v1/organizations/:org/installations" => {
            json!({ "service": "vaultwarden", "name": "new", "project": one("project") })
        }
        "/v1/tokens" => {
            json!({ "name": "new", "role": "admin", "on": { "organization": one("org") } })
        }
        "/v1/repairs/:id" => json!({ "decision": "approve" }),
        "/v1/recommendations/:id" => json!({ "decision": "approve", "conditions": "{}" }),
        "/v1/incidents/:id" => json!({ "action": "note", "text": "seen" }),
        "/v1/apps/:id/repository" => json!({ "repository": "acme/shop" }),
        _ => json!({}),
    }
}

/// What the installation has of `tenant`, as its admin reads it.
async fn held(w: &World, tenant: &Tenant) -> Vec<(String, Value)> {
    let mut all = Vec::new();
    for spec in ROUTES.iter().filter(|spec| spec.method == "GET") {
        let own = ["/v1/organizations/:org", "/v1/apps/:id"];
        let live = ["/live", "/follow", "/usage", "/metrics", "/traffic"];
        if !own.iter().any(|start| spec.path.starts_with(start))
            || live.iter().any(|end| spec.path.ends_with(end))
        {
            continue;
        }
        let address = addresses(spec.path, tenant, tenant).remove(0);
        let (_, answer) = w.get(&address, w.of(Role::Owner)).await;
        all.push((address, answer));
    }
    all
}

/// Everything asked by `auth` of what is of `rival`: what was wrong with it.
async fn everything_asked(w: &World, auth: &str, acme: &Tenant, rival: &Tenant) -> Vec<String> {
    let mut wrong = Vec::new();
    for spec in ROUTES {
        // Those take no name of anything, or end the session itself.
        if spec.access == Access::Public
            || spec.path.starts_with("/v1/me/")
            || spec.path == "/v1/auth/sign-out"
            || spec.path.ends_with("/live")
            || spec.path.ends_with("/follow")
        {
            continue;
        }
        let names = names_of(spec.path);
        let direct = addresses(spec.path, rival, rival);
        let sent = body(spec.method, spec.path, rival);
        // Through what is hers, to what is not.
        let through = match names.len() {
            0 => Vec::new(),
            1 if !sent.to_string().contains("rival") => Vec::new(),
            _ => addresses(spec.path, acme, rival),
        };
        for (nth, address) in direct.iter().chain(&through).enumerate() {
            let (status, answer) = w.call(spec.method, address, auth, sent.clone()).await;
            let said = answer.to_string().to_lowercase();
            let asked = format!("{} {address} {sent}: {status}", spec.method);
            let refused = status == 403 || status == 404;
            let aimed = !names.is_empty() || sent.to_string().contains("rival");
            // Hers, where only the body names the other one, may be refused
            // for what the body lacks.
            let through = nth >= direct.len();
            if aimed && !refused && !(through && (400..500).contains(&status)) {
                wrong.push(format!("{asked} {said:.300}"));
            }
            // What she wrote herself may be said again when it is refused.
            let given = (200..300).contains(&status);
            let theirs = ["rival is down", "rival secret", "someone of rival"];
            let ids = rival.parts.iter().flat_map(|(_, values)| values);
            let ids = ids.filter(|value| value.contains('_') && !address.contains(*value));
            if (given && said.contains("rival"))
                || theirs.iter().any(|words| said.contains(words))
                || ids
                    .into_iter()
                    .any(|id| answer.to_string().contains(id.as_str()))
            {
                wrong.push(format!("{asked} says {said:.300}"));
            }
        }
    }
    wrong
}

#[tokio::test]
async fn an_organisation_has_nothing_of_another_by_any_route() {
    let (w, acme, rival) = two_organizations().await;
    let ana = w.ana.1.as_str();
    let role = json!({ "role": "admin" });
    let hers = "/v1/organizations/acme/members/ana@example.com";
    assert_eq!(w.status("PUT", hers, w.of(Role::Admin), role).await, 200);
    let new = json!({ "name": "hers", "role": "admin", "on": { "organization": "acme" } });
    let (status, token) = w.call("POST", "/v1/tokens", ana, new).await;
    assert_eq!(status, 201, "{token}");
    let token = format!("Bearer {}", token["token"].as_str().unwrap());

    // The addresses are right: whoever has the right on both reads them.
    let before = held(&w, &rival).await;
    let read = before
        .iter()
        .filter(|(_, answer)| answer.get("code").is_none());
    let read: Vec<&String> = read.map(|(address, _)| address).collect();
    assert!(read.len() >= 40, "{read:#?}");

    for auth in [ana, &token] {
        let wrong = everything_asked(&w, auth, &acme, &rival).await;
        assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
    }
    for (was, is) in before.iter().zip(held(&w, &rival).await) {
        assert_eq!(*was, is);
    }
}
