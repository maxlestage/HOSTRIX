//! `hostrix` as a program, against a real API listening on this machine.

#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use hostrix_api::ApiState;
use hostrix_contracts::prelude::*;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_hostrix");
const PASSWORD: &str = "a long enough password, 1!";

struct Served {
    address: String,
    stores: Stores,
    logs: hostrix_logs::LogStore,
    storage: hostrix_storage::Storage,
    dir: tempfile::TempDir,
}

/// A service of logs that takes everything.
#[derive(Debug)]
struct Takes(Stores);

#[async_trait::async_trait]
impl hostrix_logs::elsewhere::Sender for Takes {
    async fn send(
        &self,
        _: &hostrix_logs::elsewhere::Place,
        _: bool,
        _: Vec<u8>,
    ) -> Result<(), hostrix_logs::elsewhere::Refused> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl hostrix_logs::elsewhere::Named for Takes {
    async fn names(&self) -> HostrixResult<std::collections::HashMap<AppId, String>> {
        let apps = self.0.apps().list().await?;
        Ok(apps.into_iter().map(|app| (app.id, app.name)).collect())
    }
}

/// The backups of the applications, sent to the folder `near` of `dir`,
/// and the volumes they are of.
fn app_backups(
    dir: &std::path::Path,
    stores: &Stores,
    clock: SharedClock,
) -> (hostrix_backup::AppBackups, hostrix_storage::Storage) {
    let storage = hostrix_storage::Storage::new(dir.join("volumes"), 1 << 30);
    let near: Arc<dyn hostrix_backup::BackupTarget> =
        Arc::new(hostrix_backup::DirectoryTarget::new(dir.join("near")));
    let server = hostrix_backup::Backups::new(
        hostrix_snapshot::Snapshots::new(
            dir.join("snapshots"),
            storage.clone(),
            Arc::new(hostrix_snapshot::NoFreezer),
        ),
        vec![near.clone()],
        hostrix_backup::BackupKey::from_bytes([9; 32]),
        dir.join("work"),
        1,
        hostrix_events::EventBus::new(16, 16),
        clock,
    );
    let near = hostrix_backup::Destination {
        name: "near".into(),
        target: near,
    };
    (
        hostrix_backup::AppBackups::new(&server, vec![near], stores.clone()),
        storage,
    )
}

/// Costs nothing.
struct Free;

#[async_trait::async_trait]
impl hostrix_contracts::usage::Costing for Free {
    async fn price(
        &self,
        _: &str,
        _: hostrix_contracts::usage::Quantities,
    ) -> HostrixResult<Option<hostrix_contracts::usage::Cost>> {
        Ok(None)
    }

    async fn spent(
        &self,
        _: chrono::DateTime<chrono::Utc>,
    ) -> HostrixResult<Vec<hostrix_contracts::usage::Spent>> {
        Ok(Vec::new())
    }
}

async fn served() -> Served {
    served_with(|_, state| std::future::ready(state)).await
}

/// The same, its state changed by `with`, given its folder.
async fn served_with<F>(with: impl FnOnce(PathBuf, ApiState) -> F) -> Served
where
    F: std::future::Future<Output = ApiState>,
{
    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let stores = Stores::new(Arc::new(db), clock.clone());
    stores.resources().ensure_local().await.unwrap();
    let mut state = ApiState::new(stores.clone());
    state.rate_limit = (10_000, 10_000);
    state
        .auth
        .bootstrap_owner("owner@example.com", "Owner", PASSWORD)
        .await
        .unwrap();
    state.proxy = Some(hostrix_api::edge::Front(Arc::new(
        hostrix_testkit::MemoryProxy::default(),
    )));
    let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
    state.logs = Some(logs.clone());
    let takes = Arc::new(Takes(stores.clone()));
    let keys = dir.path().join("keys");
    let elsewhere =
        hostrix_logs::elsewhere::Elsewhere::open(logs.clone(), &keys, takes.clone(), takes);
    state.elsewhere = Some(Arc::new(elsewhere.unwrap()));
    let dns = hostrix_domains::MemoryResolver::new();
    dns.set("shop.example.com", &["203.0.113.7"]);
    state.domains = Some(
        hostrix_domains::Domains::new(
            stores.clone(),
            dns,
            vec!["203.0.113.7".parse().unwrap()],
            None,
        )
        .unwrap(),
    );
    let (own, storage) = app_backups(dir.path(), &stores, clock.clone());
    state.backups = Some(own);
    let bus = hostrix_events::EventBus::new(16, 16);
    let instances = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        bus.clone(),
        clock.clone(),
    );
    state.monitor = Some(Arc::new(hostrix_monitor::Monitor::new(
        stores.clone(),
        instances,
        bus,
        clock,
    )));
    let machine = Box::new(hostrix_metrics::SystemProbe::new().unwrap());
    let none = hostrix_runtime::Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(hostrix_core::clock::SystemClock),
    );
    let metrics = hostrix_metrics::Metrics::new(machine, none, None, None, dir.path());
    metrics.sample().await;
    state.advisor = Some(Arc::new(hostrix_healing::Advisor {
        stores: stores.clone(),
        metrics: Some(Arc::new(metrics)),
        instances: None,
        nodes: None,
        costs: Arc::new(Free),
        events: hostrix_events::EventBus::new(16, 16),
        valid: chrono::Duration::days(7),
        deciding: tokio::sync::Mutex::default(),
    }));
    let state = with(dir.path().to_owned(), state).await;
    let server = hostrix_api::bind(hostrix_api::app(state), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let address = format!("http://{}", server.local_addr());
    tokio::spawn(server.with_graceful_shutdown(std::future::pending::<()>()));
    Served {
        address,
        stores,
        logs,
        storage,
        dir,
    }
}

/// `hostrix` with the servers kept in `file`, and nothing of this shell.
fn hostrix(file: &Path) -> Command {
    let mut command = Command::new(BIN);
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("HOSTRIX_")) {
        command.env_remove(key);
    }
    command.arg("--config").arg(file).stdin(Stdio::null());
    command
}

/// What a command wrote, and how it ended.
struct Ran {
    code: i32,
    out: String,
    err: String,
}

async fn ran(mut command: Command, input: Option<&str>) -> Ran {
    let input = input.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let output: Output = match input {
            Some(input) => {
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(input.as_bytes())
                    .unwrap();
                child.wait_with_output().unwrap()
            }
            None => command.output().unwrap(),
        };
        Ran {
            code: output.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_works_on_a_server_from_a_terminal() {
    let served = served().await;
    let file: PathBuf = served.dir.path().join("home/hostrix/config.toml");
    let run = |args: &[&str]| {
        let mut command = hostrix(&file);
        command.args(args);
        ran(command, None)
    };
    let mut said = String::new();
    macro_rules! ok {
        ($($arg:expr),+) => {{
            let ran = run(&[$($arg),+]).await;
            assert_eq!(ran.code, 0, "{:?}: {}{}", [$($arg),+], ran.out, ran.err);
            said.push_str(&ran.out);
            said.push_str(&ran.err);
            ran
        }};
    }

    // Before signing in.
    let nobody = run(&["apps"]).await;
    assert_eq!(nobody.code, 3);
    assert!(
        nobody.err.contains("not signed in to any server"),
        "{}",
        nobody.err
    );
    assert!(
        nobody.out.is_empty(),
        "the output holds only what was asked for"
    );

    // Signing in: the password is not on the command line.
    let mut login = hostrix(&file);
    login
        .args([
            "login",
            &served.address,
            "--name",
            "lab",
            "--email",
            "owner@example.com",
        ])
        .env("HOSTRIX_PASSWORD", "not the password");
    let wrong = ran(login, None).await;
    assert_eq!(wrong.code, 3, "{}", wrong.err);
    assert!(!file.exists(), "nothing is kept of a sign-in that failed");
    let mut login = hostrix(&file);
    login
        .args([
            "login",
            &served.address,
            "--name",
            "lab",
            "--email",
            "owner@example.com",
        ])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    let signed = ran(login, None).await;
    assert_eq!(signed.code, 0, "{}", signed.err);
    assert!(
        signed
            .err
            .contains("as owner@example.com (owner); kept as `lab`"),
        "{}",
        signed.err
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let kept: toml::Table = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    let first = kept["servers"]["lab"]["token_id"].clone();
    assert_eq!(kept["current"].as_str(), Some("lab"));
    assert!(first.is_str());
    // Signed in again from the same computer: the token is a new one, and
    // the one before is revoked.
    let mut login = hostrix(&file);
    login
        .args([
            "login",
            &served.address,
            "--name",
            "lab",
            "--email",
            "owner@example.com",
        ])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    let again = ran(login, None).await;
    assert_eq!(again.code, 0, "{}", again.err);
    let kept: toml::Table = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    let token = kept["servers"]["lab"]["token"].as_str().unwrap().to_owned();
    assert_ne!(kept["servers"]["lab"]["token_id"], first);
    let tokens: Value = serde_json::from_str(&ok!("api", "GET", "/v1/tokens").out).unwrap();
    assert_eq!(tokens.as_array().unwrap().len(), 1, "{tokens}");
    said.push_str(&signed.out);
    said.push_str(&signed.err);

    assert_eq!(
        ok!("whoami").out,
        "Owner <owner@example.com>, owner (by token)\n"
    );
    // Applications.
    assert!(ok!("apps").out.starts_with("No application yet"));
    assert!(
        ok!("create", "shop", "--branch", "main")
            .out
            .starts_with("shop is made (app_")
    );
    let listed = ok!("apps").out;
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines[0], "NAME  REPOSITORY  BRANCH  MODE  STACK");
    assert_eq!(lines[1], "shop  -           main    -     -");
    let json: Value = serde_json::from_str(&ok!("apps", "--json").out).unwrap();
    assert_eq!(json[0]["name"], "shop");
    assert!(json[0]["id"].as_str().unwrap().starts_with("app_"));
    let twice = run(&["create", "shop"]).await;
    assert_eq!(twice.code, 5, "a conflict: {}", twice.err);
    assert!(twice.err.starts_with("hostrix: ") && twice.out.is_empty());
    assert_eq!(run(&["app", "nothing"]).await.code, 4);
    assert_eq!(
        ok!(
            "set",
            "shop",
            "--branch",
            "release",
            "--auto-deploy",
            "false"
        )
        .out,
        "shop is changed\n"
    );
    let shown = ok!("app", "shop").out;
    assert!(shown.contains("  branch      release\n"), "{shown}");
    assert!(
        shown.contains("  production  nothing deployed\n"),
        "{shown}"
    );
    assert_eq!(run(&["set", "shop"]).await.code, 2, "nothing to change");

    // Deployments: nothing to build from here, and it is said.
    assert_eq!(
        ok!("deployments", "shop", "--limit", "5")
            .out
            .lines()
            .count(),
        1
    );
    assert_eq!(ok!("releases", "shop").out.lines().count(), 1);
    let undeployable = run(&["deploy", "shop", "--wait", "--timeout", "5"]).await;
    assert_ne!(undeployable.code, 0);
    assert!(!undeployable.err.is_empty());
    assert_eq!(
        run(&["rollback", "shop"]).await.code,
        5,
        "nothing to go back to"
    );
    assert_eq!(run(&["scale", "shop"]).await.code, 2);

    // Closed for works, then open.
    let said = ok!("close", "shop", "--message", "Back at noon.").out;
    assert!(said.contains("closed for works"), "{said}");
    let shut = ok!("open", "shop").out;
    assert_eq!(shut, "shop (production) is open\n");
    assert_ne!(run(&["close", "shop", "--env", "nowhere"]).await.code, 0);
    assert!(ok!("unlock", "shop").out.contains("no password"));

    // The address that deploys it, then none.
    let hook = ok!("hook", "shop").out;
    assert!(
        hook.starts_with("http") && hook.contains("/v1/hooks/hxd_"),
        "{hook}"
    );
    assert!(ok!("hook", "shop", "--remove").out.contains("any more"));

    // Logs, read and followed.
    let app: AppId = json[0]["id"].as_str().unwrap().parse().unwrap();
    served
        .logs
        .append(
            app,
            None,
            &["listening on 8080".to_owned(), "GET / 200".to_owned()],
        )
        .unwrap();

    // Sent elsewhere: its own, then those of all.
    let says = |out: String, what: &str| assert!(out.contains(what), "{what}: {out}");
    says(ok!("logs-to", "--app", "shop").out, "nowhere");
    let otlp = "https://otlp.example.com/otlp";
    let key = "dd-api-key=hidden-1";
    let to = ok!("logs-to", otlp, "--app", "shop", "--header", key).out;
    assert!(!to.contains("hidden-1"));
    says(to, "of shop go to https://otlp.example.com/otlp/v1/logs");
    ok!("logs-to", "https://all.example.com");
    says(ok!("logs-to", "--app", "shop").out, "go to all.example.com");
    says(ok!("logs-to", "--app", "shop", "--remove").out, "nowhere");
    says(ok!("logs-to").out, "all the applications go to https://all");

    // Its own backups.
    assert!(ok!("backups", "shop").out.starts_with("off: "));
    let volume = served.storage.ensure(app, "data").unwrap();
    std::fs::write(volume.join("orders"), "order 1").unwrap();
    let set = ok!(
        "backups", "shop", "policy", "--every", "6", "--last", "3", "--to", "near"
    );
    assert!(
        set.out.starts_with(
            "waiting: every 6 h to near; kept: the 3 newest, 7 day(s), 4 week(s), 3 month(s)\n"
        ),
        "{}",
        set.out
    );
    let nowhere = run(&["backups", "shop", "policy", "--to", "moon"]).await;
    assert_eq!(nowhere.code, 5);
    assert!(nowhere.err.contains("moon"), "{}", nowhere.err);
    ok!("backups", "shop", "now");
    let made = loop {
        let seen = ok!("backups", "shop").out;
        if seen.contains(".hxb") {
            break seen;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(made.starts_with("fine: "), "{made}");
    // What may be lost of it, one objective after the other.
    ok!("recovery", "shop", "--rpo", "4");
    let goals = ok!("recovery", "shop", "--rto", "15").out;
    assert!(
        goals.contains("4 h ") && goals.contains("15 min"),
        "{goals}"
    );
    let all = ok!("recovery").out;
    assert!(
        all.contains("(the server)") && all.contains("shop"),
        "{all}"
    );
    let forgotten = ok!("recovery", "shop", "--as-server").out;
    assert!(!forgotten.contains("4 h"), "{forgotten}");
    // Restored aside: it can be.
    ok!("backups", "shop", "check");
    while !ok!("backups", "shop").out.contains("restores (1 files") {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Brought back from it.
    std::fs::write(volume.join("orders"), "order 2").unwrap();
    let from = ok!("backups", "shop", "restorable").out;
    let name = from.split_whitespace().last().unwrap().to_owned();
    assert!(name.ends_with(".hxb"), "{from}");
    let unsure = run(&["backups", "shop", "restore", &name, "--confirm", "blog"]).await;
    assert_eq!(unsure.code, 5);
    ok!(
        "backups",
        "shop",
        "restore",
        &name,
        "--volume",
        "data",
        "--confirm",
        "shop"
    );
    loop {
        let seen = ok!("backups", "shop").out;
        if seen.contains("done; what was there is in app_") {
            break;
        }
        assert!(!seen.contains("failed"), "{seen}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        std::fs::read_to_string(volume.join("orders")).unwrap(),
        "order 1"
    );
    ok!("backups", "shop", "off");
    // What was not said stayed as it was.
    let again = ok!("backups", "shop", "policy", "--to", "all");
    assert!(
        again.out.contains("every 6 h to near; kept: the 3 newest"),
        "{}",
        again.out
    );
    let read = ok!("logs", "shop").out;
    assert_eq!(read.lines().count(), 2);
    assert!(
        read.lines().next().unwrap().ends_with(" listening on 8080"),
        "{read}"
    );
    let found: Value =
        serde_json::from_str(&ok!("logs", "shop", "--grep", "get", "--json").out).unwrap();
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["line"], "GET / 200");
    let mut following = hostrix(&file);
    following
        .args(["logs", "shop", "--follow"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = following.spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let logs = served.logs.clone();
    let seen = tokio::task::spawn_blocking(move || {
        let mut seen = Vec::new();
        for n in 0..3 {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            seen.push(line);
            // Once what was there is read, something new is written.
            if n == 1 {
                logs.append(app, None, &["a new line".to_owned()]).unwrap();
            }
        }
        seen
    })
    .await
    .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(seen[2].ends_with(" a new line\n"), "{seen:?}");

    // Domains.
    assert!(ok!("domains", "shop").out.starts_with("No domain"));
    assert_eq!(
        ok!("domains", "shop", "add", "shop.example.com").out,
        "shop.example.com leads to shop\n"
    );
    let pending = ok!(
        "domains",
        "shop",
        "add",
        "blog.example.com",
        "--env",
        "production"
    )
    .out;
    assert!(
        pending.starts_with("blog.example.com is added, not verified yet: "),
        "{pending}"
    );
    let domains = ok!("domains", "shop").out;
    assert!(
        domains
            .lines()
            .any(|l| l.starts_with("shop.example.com  verified")),
        "{domains}"
    );
    assert!(
        ok!("domains", "shop", "verify", "blog.example.com")
            .out
            .contains("not verified yet")
    );
    let sent = ok!(
        "domains",
        "shop",
        "forward",
        "blog.example.com",
        "shop.example.com"
    )
    .out;
    assert_eq!(
        sent,
        "blog.example.com sends its visitors to shop.example.com\n"
    );
    let domains = ok!("domains", "shop").out;
    assert!(domains.contains("SENDS TO") && domains.contains("  shop.example.com\n"));
    ok!("domains", "shop", "forward", "blog.example.com");
    ok!("domains", "shop", "remove", "blog.example.com");
    assert_eq!(
        run(&["domains", "shop", "remove", "blog.example.com"])
            .await
            .code,
        4
    );

    // The server.
    let status = ok!("status").out;
    assert!(
        status.starts_with("warning\nLEVEL"),
        "no backup is configured: {status}"
    );
    assert!(status.lines().any(|l| l.contains("backups")), "{status}");
    let status: Value = serde_json::from_str(&ok!("status", "--json").out).unwrap();
    assert_eq!(status["level"], "warning");
    assert_eq!(ok!("incidents", "--open").out, "No incident.\n");
    let updates = run(&["updates"]).await;
    assert_eq!(updates.code, 6, "this server does not prepare any");
    let regions = ok!("regions").out;
    assert!(
        regions.lines().nth(1).unwrap().starts_with("local"),
        "{regions}"
    );
    let drained = run(&["regions", "--drain", "local"]).await;
    assert_ne!(drained.code, 0, "that of this server stays");
    assert!(ok!("edges").out.starts_with("No edge"));
    let log = ok!("audit", "--action", "app.create", "--limit", "5").out;
    assert!(log.contains("app.create"), "{log}");
    assert!(
        ok!("audit", "--region")
            .out
            .starts_with("Nothing collected")
    );
    let collection = ok!("audit", "--collection").out;
    assert!(collection.starts_with("Sent nowhere"), "{collection}");
    assert_eq!(ok!("security-incidents").out, "No security incident.\n");
    let made = ok!("security-incidents", "open", "a laptop was lost").out;
    assert!(made.starts_with("1 (open): a laptop was lost"), "{made}");
    assert!(ok!("security-incidents").out.contains("a laptop was lost"));
    let over = ok!("security-incidents", "close", "1", "found again").out;
    assert!(over.contains("It was: found again"), "{over}");
    assert_eq!(ok!("security-incidents").out, "No security incident.\n");
    assert!(
        ok!("security-incidents", "1")
            .out
            .contains("closed: found again")
    );
    assert_eq!(ok!("anomalies").out, "Nothing unusual.\n");
    assert!(ok!("compliance").out.starts_with("Nothing is asked"));
    // What could be better, and what would happen if.
    assert_eq!(ok!("recommendations").out, "Nothing is recommended.\n");
    let now = chrono::Utc::now();
    let found = hostrix_database::models::RecommendationRecord {
        id: 0,
        key: "unused:vol_1".into(),
        kind: "unused".into(),
        subject: "volume old".into(),
        app: None,
        environment: None,
        organization: None,
        project: None,
        cause: "nothing has it, for more than two weeks".into(),
        evidence: r#"["1000 MiB of disk kept"]"#.into(),
        confidence: 80,
        action: r#"{"do":"look"}"#.into(),
        conditions: "it's detached".into(),
        risk: "safe".into(),
        cost: Some(-3_200_000),
        currency: Some("EUR".into()),
        rollback: "nothing to undo".into(),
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
    };
    let store = served.stores.recommendations();
    let id = store.create(found).await.unwrap().id.to_string();
    let listed = ok!("recommendations").out;
    assert!(listed.contains("-3.20 EUR a month"), "{listed}");
    let read = ok!("recommendations", &id).out;
    let how = format!("recommendations approve {id} --as 'it'\\''s detached'\n");
    assert!(
        read.contains("- 1000 MiB of disk kept\n") && read.ends_with(&how),
        "{read}"
    );
    // Not what it holds for: nothing is done.
    let other = run(&["recommendations", "approve", &id, "--as", "another"]).await;
    assert_eq!(other.code, 5, "{}", other.err);
    let no = ok!(
        "recommendations",
        "refuse",
        &id,
        "--note",
        "kept for the audit"
    )
    .out;
    assert!(
        no.contains(", refused)") && no.contains(": kept for the audit\n"),
        "{no}"
    );
    assert_eq!(ok!("recommendations").out, "Nothing is recommended.\n");
    assert!(ok!("recommendations", "--all").out.contains("volume old"));
    let made = ok!(
        "estimate",
        "shop",
        "--instances",
        "2",
        "--memory-mib",
        "256"
    )
    .out;
    assert!(
        made.starts_with("Then: 2 instance(s), 256 MiB and no limit each\nNo price"),
        "{made}"
    );
    let nothing = run(&["simulate"]).await;
    assert_eq!(nothing.code, 2, "{}", nothing.err);
    let after = ok!("simulate", "--add", "2x4096/4000", "--place", "3x2048/500").out;
    assert!(after.starts_with("Room: "), "{after}");
    let full = run(&[
        "simulate",
        "--add",
        "1x1024/4000",
        "--place",
        "3x99999999/500",
    ])
    .await;
    assert_eq!(full.code, 1, "{}", full.err);
    assert!(full.out.starts_with("No room: "), "{}", full.out);
    let used = ok!("consumption", "--month", "2026-11").out;
    assert_eq!(
        used,
        "From 2026-11-01 to 2026-11-30 (UTC)\nNothing was used.\n"
    );
    let who = ok!("billing", "settings", "--seller", "Host", "--tax", "5.5").out;
    assert!(
        who.contains("Seller: Host\n") && who.contains("5.50 %"),
        "{who}"
    );
    assert!(ok!("billing", "prices").out.starts_with("No price"));
    ok!("billing", "set-prices", "--cpu", "0.02", "--disk", "0.1");
    // What is not said stays; what has its own starts from the others.
    let both = ok!(
        "billing",
        "set-prices",
        "--kind",
        "database",
        "--cpu",
        "0.03"
    )
    .out;
    let line = |kind: &str| both.lines().find(|l| l.contains(kind)).unwrap().to_owned();
    assert!(
        line(" all ").contains("0.02") && line(" all ").contains("0.10"),
        "{both}"
    );
    let own = line(" database ");
    assert!(own.contains("0.03") && own.contains("0.10"), "{both}");
    ok!(
        "billing",
        "set-plan",
        "small",
        "--monthly",
        "20",
        "--included",
        "25.50"
    );
    let plans = ok!("billing", "plans").out;
    assert!(
        plans.contains("small") && plans.contains("25.50"),
        "{plans}"
    );
    // A day is a day, however it is written; what is not one is refused.
    ok!(
        "billing",
        "set-prices",
        "--since",
        "2099-10-01",
        "--memory",
        "7"
    );
    let near = ok!(
        "billing",
        "set-prices",
        "--since",
        "2099-2-1",
        "--cpu",
        "0.03"
    )
    .out;
    assert!(near.contains("0.10") && !near.contains("7.00"), "{near}");
    let odd = run(&["billing", "set-prices", "--since", "spring"]).await;
    assert!(
        odd.code != 0 && odd.err.contains("not a day"),
        "{}",
        odd.err
    );
    let team = "billed";
    let new = r#"{"name":"billed"}"#;
    ok!("api", "POST", "/v1/organizations", "--data", new);
    let on = ok!("billing", "subscribe", team, "small").out;
    assert!(on.contains("20.00 EUR a month, 25.50 included"), "{on}");
    ok!("billing", "credit", team, "4.50", "--reason", "an outage");
    let of = ok!("billing", "discount", team, "10", "--reason", "friends").out;
    assert!(
        of.contains("Discount of 10 %") && of.contains("4.50 left"),
        "{of}"
    );
    let of = ok!("billing", "budget", team, "50").out;
    assert!(of.contains("Budget: 50.00 EUR a month"), "{of}");
    assert!(
        ok!("billing", "budget", team, "none")
            .out
            .contains("No budget")
    );
    // 20, less 2, less 4.50: 13.50, and the taxes.
    let bill = ok!("billing", "bill", team).out;
    assert!(bill.contains("To pay: 14.24 EUR"), "{bill}");
    let bills = ok!("billing", "bills", team, "--months", "2").out;
    assert!(bills.contains("not closed"), "{bills}");
    ok!("billing", "take-credit", team, "1");
    assert!(ok!("billing", "show", team).out.contains("0.00 left"));
    assert!(ok!("billing", "check").out.contains("all add up"));
    let early = run(&["billing", "close", "2999-01"]).await;
    assert_ne!(early.code, 0, "{}", early.out);
    assert!(
        ok!("billing", "close", "2026-01")
            .out
            .contains("nothing to close")
    );
    assert_eq!(ok!("billing", "invoices").out.lines().count(), 1);
    assert_ne!(run(&["billing", "invoice", "2026-00001"]).await.code, 0);
    ok!("billing", "drop-plan", "small");
    let known = ok!("vulnerabilities", "shop").out;
    assert!(known.starts_with("Nobody is asked"), "{known}");
    let all = ok!("vulnerabilities").out;
    assert!(all.starts_with("APP"), "{all}");
    let look = run(&["vulnerabilities", "look", "shop"]).await;
    assert_eq!(look.code, 6, "nobody to ask: {}", look.err);
    let why = "never reached";
    let accepted = ok!(
        "vulnerabilities",
        "accept",
        "shop",
        "CVE-1",
        "--reason",
        why
    )
    .out;
    assert!(
        accepted.starts_with("shop lives with CVE-1 until"),
        "{accepted}"
    );
    let refused = ok!("vulnerabilities", "refuse", "shop", "CVE-1").out;
    assert_eq!(refused, "shop no longer lives with CVE-1\n");
    let twice = run(&["vulnerabilities", "refuse", "shop", "CVE-1"]).await;
    assert_ne!(twice.code, 0);
    let edge = ok!("edge", "shop").out;
    assert!(edge.starts_with("Nothing asked for"), "{edge}");
    assert!(edge.contains("This server: 0 from the cache"), "{edge}");
    let purged = ok!("purge", "shop", "--path", "/news?page=2").out;
    assert_eq!(purged, "shop: 0 answers no longer kept here\n");
    assert_eq!(ok!("purge", "shop").out, purged);
    let nodes = run(&["nodes"]).await;
    assert_eq!(nodes.code, 6, "a server without a cluster cannot answer");
    assert!(
        nodes.err.contains("this server takes no node yet"),
        "{}",
        nodes.err
    );
    assert!(
        ok!("report", "--days", "7")
            .out
            .starts_with("# HOSTRIX report")
    );
    assert!(
        ok!("report", "--format", "csv", "--section", "apps")
            .out
            .starts_with("app,hours,")
    );
    let report: Value = serde_json::from_str(&ok!("report", "--json").out).unwrap();
    assert_eq!(report["apps"][0]["app"], "shop");
    let doctor = ok!("doctor").out;
    for expected in [
        "ok       file: ",
        "warning  address: http://127.0.0.1",
        "ok       server: answers",
        "ok       versions: hostrix and hostrixd ",
        "ok       signed in: as owner@example.com (owner), by token",
        "ok       token: ends in 89 day(s)",
        "warning  status: backups (warning)",
        "hostrixd --doctor",
    ] {
        assert!(doctor.contains(expected), "{expected}\n{doctor}");
    }
    let doctor: Value = serde_json::from_str(&ok!("doctor", "--json").out).unwrap();
    assert!(
        doctor
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["verdict"] != "problem")
    );

    // Any route.
    let me: Value = serde_json::from_str(&ok!("api", "get", "/v1/me").out).unwrap();
    assert_eq!(me["user"]["email"], "owner@example.com");
    let none: Value =
        serde_json::from_str(&ok!("api", "GET", "/v1/apps/shop/deployments", "-q", "limit=1").out)
            .unwrap();
    assert_eq!(none, serde_json::json!([]));
    let made: Value = serde_json::from_str(
        &ok!(
            "api",
            "POST",
            "/v1/tokens",
            "--data",
            r#"{"name":"by hand"}"#
        )
        .out,
    )
    .unwrap();
    let by_hand = made["token"].as_str().unwrap().to_owned();
    assert_eq!(
        run(&["api", "POST", "/v1/tokens", "--data", "{not json"])
            .await
            .code,
        2
    );
    assert_eq!(run(&["api", "GET", "/v1/me", "-q", "odd"]).await.code, 2);

    // A second server, signed in to with a token read on the input.
    let mut login = hostrix(&file);
    login.args(["login", &served.address, "--name", "other", "--token-stdin"]);
    let second = ran(login, Some(&format!("{by_hand}\n"))).await;
    assert_eq!(second.code, 0, "{}", second.err);
    let servers = ok!("servers").out;
    let lines: Vec<&str> = servers.lines().collect();
    assert!(
        lines[1].starts_with("   lab  ") && lines[2].starts_with("*  other"),
        "{servers}"
    );
    let listed = ok!("servers", "--json").out;
    assert!(
        !listed.contains(&token) && !listed.contains(&by_hand),
        "never the tokens"
    );
    assert!(ok!("use", "lab").err.contains("go to `lab`"));
    assert!(
        ok!("servers")
            .out
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("*  lab")
    );
    assert!(
        ok!("--server", "other", "whoami")
            .out
            .contains("owner@example.com")
    );
    let unknown = run(&["--server", "nowhere", "apps"]).await;
    assert_eq!(unknown.code, 3);
    assert!(unknown.err.contains("known: lab, other"), "{}", unknown.err);
    assert_eq!(run(&["use", "nowhere"]).await.code, 2);

    // Without a file: the server of the environment, as in CI.
    let empty = served.dir.path().join("none.toml");
    let mut ci = hostrix(&empty);
    ci.arg("apps")
        .env("HOSTRIX_API_URL", &served.address)
        .env("HOSTRIX_API_TOKEN", &by_hand);
    let ci = ran(ci, None).await;
    assert_eq!(ci.code, 0, "{}", ci.err);
    assert!(ci.out.contains("shop"));
    assert!(!empty.exists());

    // Deleting asks for the name again.
    assert_eq!(run(&["delete", "shop", "--confirm", "shap"]).await.code, 5);
    assert_eq!(
        ok!("delete", "shop", "--confirm", "shop").out,
        "shop is deleted\n"
    );

    // Signing out revokes the token made at sign-in, and forgets the server.
    assert!(ok!("logout").err.contains("`lab` is forgotten"));
    let user = served
        .stores
        .users()
        .by_email("owner@example.com")
        .await
        .unwrap();
    let left = served.stores.tokens().of_user(user.id).await.unwrap();
    assert_eq!(left.len(), 1, "only the one made by hand is left");
    assert_eq!(left[0].name, "by hand");
    assert!(ok!("servers").out.lines().nth(1).unwrap().contains("other"));
    ok!("logout", "--server", "other");
    assert_eq!(run(&["whoami"]).await.code, 3);

    // A token is never written where a person or a journal reads.
    assert!(
        !said.contains(&token),
        "the token of the sign-in was written"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_cannot_be_done_is_said_with_its_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let run = |args: Vec<String>| {
        let mut command = hostrix(&file);
        command.args(args);
        ran(command, None)
    };
    let args = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    // A command that does not exist, and help that does.
    assert_eq!(run(args(&["fly"])).await.code, 2);
    let help = run(args(&["--help"])).await;
    assert_eq!(help.code, 0);
    for command in [
        "login",
        "deploy",
        "rollback",
        "logs",
        "status",
        "doctor",
        "completions",
    ] {
        assert!(help.out.contains(command), "{command}: {}", help.out);
    }
    assert!(run(args(&["--version"])).await.out.starts_with("hostrix "));
    // Completion, for the shells.
    for shell in ["bash", "zsh", "fish"] {
        let script = run(args(&["completions", shell])).await;
        assert_eq!(script.code, 0, "{shell}");
        assert!(
            script.out.contains("hostrix") && script.out.contains("rollback"),
            "{shell}"
        );
    }
    assert_eq!(run(args(&["completions", "cmd.exe"])).await.code, 2);

    // A server reached without TLS is refused unless asked.
    let mut plain = hostrix(&file);
    plain
        .args([
            "login",
            "http://hostrix.example.com",
            "--email",
            "a@example.com",
        ])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    let plain = ran(plain, None).await;
    assert_eq!(plain.code, 2);
    assert!(plain.err.contains("without TLS"), "{}", plain.err);
    // Nobody listens there.
    let free = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut down = hostrix(&file);
    down.args([
        "login",
        &format!("http://127.0.0.1:{free}"),
        "--email",
        "a@example.com",
    ])
    .env("HOSTRIX_PASSWORD", PASSWORD);
    let down = ran(down, None).await;
    assert_eq!(down.code, 6, "{}", down.err);
    assert!(down.err.contains("was not reached"), "{}", down.err);
    // No password given, and none to read.
    let mut silent = hostrix(&file);
    silent.args([
        "login",
        &format!("http://127.0.0.1:{free}"),
        "--email",
        "a@example.com",
    ]);
    let silent = ran(silent, None).await;
    assert_eq!(silent.code, 2);
    assert!(
        silent.err.contains("Password: nothing was given"),
        "{}",
        silent.err
    );
    assert!(!file.exists());
    // A file that is not one.
    std::fs::write(&file, "servers = 3").unwrap();
    let broken = run(args(&["apps"])).await;
    assert_eq!(broken.code, 2);
    assert!(broken.err.contains("config.toml"), "{}", broken.err);
}

/// A plugin in `dir`: a shell script that sends one request for an alert.
fn plugin(dir: &Path, version: &str, https: bool) {
    let mut permissions = serde_json::json!({ "alerts": true });
    if https {
        permissions["https"] =
            serde_json::json!([{ "host": "api.example.com", "methods": ["POST"] }]);
    }
    let manifest = serde_json::json!({
        "format": 1, "protocol": 1, "name": "horn", "version": version, "kind": "channel",
        "summary": "Alerts, loudly", "run": "horn.sh", "permissions": permissions,
        "settings": [{ "name": "tone", "about": "high or low", "required": true }]
    });
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    std::fs::write(
        dir.join("horn.sh"),
        r#"#!/bin/sh
read -r call
case "$call" in
  *'"op":"trial"'*) echo '{"op":"done"}'; exit ;;
esac
echo '{"op":"https","method":"POST","host":"api.example.com","path":"/horn","body":"loud"}'
read -r answer
case "$answer" in
  *'"status":200'*) echo '{"op":"done"}' ;;
  *) echo '{"op":"failed","message":"no horn"}' ;;
esac
"#,
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_is_written_then_approved_then_revoked() {
    use hostrix_config::{GivenSettings, PluginsSettings, PublisherSettings};
    use hostrix_plugins::Plugins;
    use hostrix_plugins::testing::{RecordedWeb, Scripted};

    let work = tempfile::tempdir().unwrap();
    let file = work.path().join("config.toml");
    let at = |name: &str| work.path().join(name).display().to_string();
    let run = async |args: &[&str], key: Option<&str>| {
        let mut command = hostrix(&file);
        command.args(args).current_dir(work.path());
        if let Some(key) = key {
            command.env("PLUGIN_KEY", key);
        }
        ran(command, None).await
    };

    // The author, with no server at all.
    let made = run(&["--json", "plugin", "key", "author.key"], None).await;
    assert_eq!(made.code, 0, "{}", made.err);
    let public = serde_json::from_str::<Value>(&made.out).unwrap()["public"]
        .as_str()
        .unwrap()
        .to_owned();
    let secret = std::fs::read_to_string(at("author.key")).unwrap();
    assert!(!made.out.contains(secret.trim()) && !made.err.contains(secret.trim()));
    let mode = std::fs::metadata(at("author.key")).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
    let twice = run(&["plugin", "key", "author.key"], None).await;
    assert_eq!(twice.code, 2, "a key is never written over");
    assert_eq!(std::fs::read_to_string(at("author.key")).unwrap(), secret);

    plugin(&work.path().join("horn"), "1.0.0", true);
    let untold = run(&["plugin", "try", "horn"], None).await;
    assert_eq!(untold.code, 2);
    assert!(untold.err.contains("--setting tone="), "{}", untold.err);
    let tried = run(&["plugin", "try", "horn", "--setting", "tone=low"], None).await;
    assert_eq!(tried.code, 0, "{}", tried.err);
    for said in [
        "WITHOUT the sandbox",
        "POST https://api.example.com/horn",
        "nothing was sent",
    ] {
        assert!(tried.err.contains(said), "{said}: {}", tried.err);
    }
    // A request that plugin.json does not declare.
    plugin(&work.path().join("sly"), "1.0.0", false);
    let sly = run(&["plugin", "try", "sly", "--setting", "tone=low"], None).await;
    assert_eq!(sly.code, 1);
    assert!(sly.err.contains("does not declare"), "{}", sly.err);

    assert_eq!(run(&["plugin", "pack", "horn"], None).await.code, 2);
    let bad = run(&["plugin", "pack", "horn"], Some("not a key")).await;
    assert_eq!(bad.code, 2);
    assert!(!bad.err.contains("not a key"), "{}", bad.err);
    let packed = run(&["plugin", "pack", "horn"], Some(&secret)).await;
    assert_eq!(packed.code, 0, "{}", packed.err);
    let package = "horn-1.0.0.hostrix-plugin";
    let read = run(&["plugin", "read", package], None).await;
    assert!(read.out.contains("NOT checked"), "{}", read.out);
    let read = run(&["plugin", "read", package, "--key", &public], None).await;
    assert_eq!(read.code, 0, "{}", read.err);
    assert!(
        read.out
            .contains("make POST requests to api.example.com, by HOSTRIX"),
        "{}",
        read.out
    );
    let other = "11".repeat(32);
    let read = run(&["plugin", "read", package, "--key", &other], None).await;
    assert_eq!(read.code, 5);

    // The server of who trusts them.
    let settings = PluginsSettings {
        enabled: true,
        publishers: vec![PublisherSettings {
            name: "acme".into(),
            keys: vec![public.clone()],
            plugins: vec!["horn".into()],
            services: Vec::new(),
            url: None,
        }],
        given: [(
            "horn".to_owned(),
            GivenSettings {
                settings: [("tone".to_owned(), "low".to_owned())].into(),
                ..GivenSettings::default()
            },
        )]
        .into(),
        ..PluginsSettings::default()
    };
    let served = served_with(async |dir, mut state| {
        let plugins = Plugins::open(
            dir.join("plugins"),
            settings,
            Arc::<Scripted>::default(),
            Arc::<RecordedWeb>::default(),
            state.stores.clone(),
        );
        state.plugins = Some(Arc::new(plugins.await.unwrap()));
        state
    })
    .await;
    let incoming = served.dir.path().join("plugins/incoming");
    std::fs::copy(at(package), incoming.join(package)).unwrap();
    let mut login = hostrix(&file);
    login
        .args(["login", &served.address, "--email", "owner@example.com"])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    assert_eq!(ran(login, None).await.code, 0);

    let all = run(&["plugins"], None).await;
    assert_eq!(all.code, 0, "{}", all.err);
    assert!(
        all.out.contains(package) && all.out.contains("webhook"),
        "{}",
        all.out
    );
    assert_eq!(run(&["plugins", "install", "bell"], None).await.code, 4);
    let asked = run(&["plugins", "install", "horn"], None).await;
    assert_eq!(asked.code, 2, "nothing is installed without a digest read");
    assert!(
        asked.out.contains("signed by acme") && asked.out.contains(&public),
        "{}",
        asked.out
    );
    let digest = asked.err.trim().rsplit(' ').next().unwrap().to_owned();
    assert_eq!(digest.len(), 64, "{}", asked.err);
    let wrong = run(&["plugins", "install", "horn", "--accept", &other], None).await;
    assert_eq!(wrong.code, 4, "{}", wrong.err);
    let done = run(&["plugins", "install", "horn", "--accept", &digest], None).await;
    assert_eq!(done.code, 0, "{}", done.err);
    assert_eq!(done.out, "horn 1.0.0 is installed: enabled\n");

    // A version that asks for more says so.
    plugin(&work.path().join("horn"), "1.1.0", true);
    let manifest = at("horn/plugin.json");
    let more = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace(r#"["POST"]"#, r#"["GET","POST"]"#);
    std::fs::write(&manifest, more).unwrap();
    assert_eq!(
        run(&["plugin", "pack", "horn"], Some(&secret)).await.code,
        0
    );
    let next = "horn-1.1.0.hostrix-plugin";
    std::fs::copy(at(next), incoming.join(next)).unwrap();
    let asked = run(&["plugins", "install", "horn"], None).await;
    assert!(asked.out.contains("instead of 1.0.0"), "{}", asked.out);
    let new: Vec<&str> = asked.out.lines().filter(|l| l.contains("NEW")).collect();
    assert_eq!(new.len(), 1, "{}", asked.out);
    assert!(new[0].contains("GET"), "{}", asked.out);

    let off = run(&["plugins", "disable", "horn"], None).await;
    assert_eq!(off.out, "horn 1.0.0: disabled\n", "{}", off.err);
    let on = run(&["plugins", "enable", "horn"], None).await;
    assert_eq!(on.out, "horn 1.0.0: enabled\n", "{}", on.err);
    let what = "version:horn@1.0.0";
    let revoke = async |confirm: &str| {
        run(
            &[
                "plugins",
                "revoke",
                what,
                "--reason",
                "leaks",
                "--confirm",
                confirm,
            ],
            None,
        )
        .await
    };
    assert_eq!(revoke("horn").await.code, 2);
    assert_eq!(revoke(what).await.code, 0);
    let all = run(&["plugins"], None).await;
    assert!(
        all.out.contains("revoked") && all.out.contains("leaks"),
        "{}",
        all.out
    );
    assert_eq!(run(&["plugins", "enable", "horn"], None).await.code, 5);
    let kept = run(&["plugins", "remove", "horn", "--confirm", "bell"], None).await;
    assert_eq!(kept.code, 2);
    let gone = run(&["plugins", "remove", "horn", "--confirm", "horn"], None).await;
    assert_eq!(gone.code, 0, "{}", gone.err);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_example_plugin_works() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/ntfy");
    let work = tempfile::tempdir().unwrap();
    let mut command = hostrix(&work.path().join("config.toml"));
    command
        .args(["plugin", "try", dir.to_str().unwrap()])
        .args(["--setting", "topic=alerts"]);
    let tried = ran(command, None).await;
    assert_eq!(tried.code, 0, "{}", tried.err);
    for said in [
        "POST https://$server/",
        r#""topic": "alerts""#,
        "would add the secret `token`",
    ] {
        assert!(tried.err.contains(said), "{said}: {}", tried.err);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn variables_are_written_from_a_terminal() {
    let served = served_with(|dir, mut state| async move {
        let keys = hostrix_secrets::Keyring::open(&dir.join("vault")).unwrap();
        state.secrets = Some(hostrix_secrets::Vault::new(state.stores.clone(), keys));
        state
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let mut login = hostrix(&file);
    login
        .args(["login", &served.address, "--email", "owner@example.com"])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    assert_eq!(ran(login, None).await.code, 0);
    let run = async |args: &[&str], input: Option<&str>| {
        let mut command = hostrix(&file);
        command.args(args);
        ran(command, input).await
    };
    assert_eq!(run(&["create", "shop"], None).await.code, 0);
    let empty = run(&["env", "shop"], None).await;
    assert!(empty.out.contains("No variable"), "{}", empty.out);

    // On the line, on the input, then a whole file.
    let set = run(&["env", "shop", "set", "LOG_LEVEL=debug", "Q=a=b c"], None).await;
    assert_eq!(set.code, 0, "{}", set.err);
    assert!(set.out.starts_with("set: LOG_LEVEL, Q\n"), "{}", set.out);
    let typed = run(&["env", "shop", "set", "API_TOKEN"], Some("tok-1234\n")).await;
    assert_eq!(typed.code, 0, "{}", typed.err);
    let dotenv = dir.path().join(".env");
    std::fs::write(&dotenv, "PORT=1\nREGION=eu\nPEM=\"two\nlines\"\n").unwrap();
    let dotenv = dotenv.to_str().unwrap().to_owned();
    let imported = run(&["env", "shop", "import", &dotenv], None).await;
    assert_eq!(imported.code, 0, "{}", imported.err);
    assert!(imported.out.contains("left aside") && imported.out.contains("PORT"));
    let listed = run(&["env", "shop"], None).await.out;
    let rows: Vec<Vec<&str>> = listed
        .lines()
        .skip(1)
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert_eq!(rows[0], ["API_TOKEN", "(secret)"]);
    assert_eq!(rows[1], ["LOG_LEVEL", "debug"]);
    assert_eq!(rows[2], ["PEM", "two\\nlines"]);
    assert_eq!(rows[3], ["Q", "a=b", "c"]);
    assert_eq!(rows[4], ["REGION", "eu"]);

    let json = run(&["env", "shop", "unset", "Q", "PEM", "--json"], None).await;
    let json: serde_json::Value = serde_json::from_str(&json.out).unwrap();
    assert_eq!(json["unset"], serde_json::json!(["PEM", "Q"]));
    assert_eq!(json["variables"].as_array().unwrap().len(), 3);

    // Said with their exit codes.
    let none = run(&["env", "shop", "set", "A=1", "B"], None).await;
    assert_eq!(none.code, 2, "{}", none.err);
    assert_eq!(run(&["env", "shop", "unset", "NOPE"], None).await.code, 4);
    let elsewhere = run(&["env", "shop", "--env", "nope"], None).await;
    assert_eq!(elsewhere.code, 4, "{}", elsewhere.err);
    let apply = run(&["env", "shop", "apply"], None).await;
    assert!(apply.err.contains("no repository"), "{}", apply.err);

    // Those of its project, once it is in one.
    let alone = run(&["env", "shop", "--project"], None).await;
    assert_eq!(alone.code, 2, "{}", alone.err);
    assert!(alone.err.contains("in no project"), "{}", alone.err);
    let organizations = served.stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap();
    let project = organizations.create_project(acme.id, "web", None).await;
    let shop = served.stores.apps().by_name("shop").await.unwrap().id;
    let project = project.unwrap().id;
    organizations.put(shop, Some(project)).await.unwrap();
    let shared = run(
        &["env", "shop", "--project", "set", "REGION=us", "TEAM=blue"],
        None,
    )
    .await;
    assert_eq!(shared.code, 0, "{}", shared.err);
    assert!(shared.out.contains("(shop)"), "{}", shared.out);
    let theirs = run(&["env", "shop", "--project"], None).await.out;
    assert!(theirs.contains("REGION  us\n"), "{theirs}");
    assert!(theirs.contains("Given to: shop\n"), "{theirs}");
    let listed = run(&["env", "shop"], None).await.out;
    assert!(listed.contains("TEAM") && listed.contains("the project"));
    assert!(!listed.contains("us"), "its own first: {listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_goes_to_a_bucket_and_comes_back() {
    use hostrix_objects::{Objects, s3};
    use hostrix_secrets::{Keyring, MasterKey, Vault};

    let served = served_with(|dir, mut state| async move {
        let keyring = Keyring::with_key(MasterKey::generate().unwrap());
        let vault = Vault::new(state.stores.clone(), keyring);
        let resources = Arc::new(state.stores.resources());
        let objects = Objects::new(resources, state.stores.clone(), vault, dir.join("objects"));
        let listen = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
        let server = s3::app(objects.clone()).bind(listen).await.unwrap();
        let url = format!("http://{}", server.local_addr());
        tokio::spawn(server.run());
        state.buckets = Some(hostrix_api::buckets::Buckets { objects, url });
        state
    })
    .await;
    let organizations = served.stores.organizations();
    organizations.create("acme", "Acme", None).await.unwrap();
    let config = served.dir.path().join("cli.toml");
    let mut login = hostrix(&config);
    login
        .args(["login", &served.address, "--email", "owner@example.com"])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    assert_eq!(ran(login, None).await.code, 0);
    let file = |name: &str| served.dir.path().join(name);
    let run = async |args: &[&str]| {
        let mut command = hostrix(&config);
        command.arg("buckets").args(args);
        ran(command, None).await
    };
    let done = async |args: &[&str]| {
        let ran = run(args).await;
        assert_eq!(ran.code, 0, "{args:?}: {}", ran.err);
        ran.out
    };

    let made = done(&["create", "photos", "--versions", "true"]).await;
    assert!(made.contains("versions"), "{made}");
    let bytes: Vec<u8> = (0..1_000_000_u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(file("a b.bin"), &bytes).unwrap();
    let sent = file("a b.bin").display().to_string();
    done(&["put", &sent, "photos", "été/"]).await;
    let list = done(&["list", "photos", "été/"]).await;
    assert!(
        list.contains("été/a b.bin") && list.contains("976.6 KiB"),
        "{list}"
    );
    let back = file("back").display().to_string();
    done(&["get", "photos", "été/a b.bin", &back]).await;
    assert_eq!(std::fs::read(&back).unwrap(), bytes);
    // Whole or not at all: nothing is written of what is not there.
    let none = file("none").display().to_string();
    let missing = run(&["get", "photos", "nothing", &none]).await;
    assert_eq!(missing.code, 4, "{}", missing.err);
    assert!(!Path::new(&none).exists() && !missing.err.contains("X-Amz"));
    // Deleted, an older version is still there; and it is not empty.
    done(&["delete", "photos", "été/a b.bin"]).await;
    let list = done(&["list", "photos", "--all", "--versions"]).await;
    assert!(
        list.contains("deleted") && list.lines().count() == 3,
        "{list}"
    );
    assert_eq!(
        run(&["remove", "photos", "--confirm", "other"]).await.code,
        2
    );
    assert_eq!(
        run(&["remove", "photos", "--confirm", "photos"]).await.code,
        5
    );
    let key = done(&["add-key", "site", "--bucket", "photos"]).await;
    assert!(key.contains("Secret access key: "), "{key}");
    let keys = done(&["keys"]).await;
    assert!(keys.contains("site") && !keys.contains("writes"), "{keys}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_sent_without_a_repository() {
    use hostrix_artifacts::{ArtifactStore, sent::Sent};

    let served = served_with(|dir, mut state| async move {
        let clock = state.stores.clock().clone();
        state.sent = Some(Sent::new(ArtifactStore::new(dir.join("sent"), clock)));
        state
    })
    .await;
    let kept = Sent::new(ArtifactStore::new(
        served.dir.path().join("sent"),
        served.stores.clock().clone(),
    ));
    let config = served.dir.path().join("cli.toml");
    let mut login = hostrix(&config);
    login
        .args(["login", &served.address, "--email", "owner@example.com"])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    assert_eq!(ran(login, None).await.code, 0);
    let project = served.dir.path().join("my shop");
    std::fs::create_dir_all(project.join("src")).unwrap();
    for (file, text) in [
        ("package.json", "{}"),
        ("src/index.js", "1"),
        (".env", "KEY=1"),
    ] {
        std::fs::write(project.join(file), text).unwrap();
    }
    let run = async |args: &[&str]| {
        let mut command = hostrix(&config);
        command.current_dir(&project).args(args);
        ran(command, None).await
    };

    // There is no application of this name, then one.
    let none = run(&["send", "shop", "--no-deploy"]).await;
    assert_eq!(none.code, 4, "{}", none.err);
    let done = run(&["send", "shop", "--create", "--no-deploy"]).await;
    assert_eq!(done.code, 0, "{}", done.err);
    assert!(done.err.contains("shop is made"), "{}", done.err);
    assert!(done.out.contains("2 file(s)"), "{}", done.out);
    let app = served.stores.apps().by_name("shop").await.unwrap();
    let app = app.id;
    assert_eq!(kept.store().list(app).await.unwrap().len(), 1);

    // Then deployed: a page alone.
    let page = project.join("page.html");
    std::fs::write(&page, "<h1>Hello</h1>").unwrap();
    let done = run(&["send", "shop", "page.html"]).await;
    assert!(done.err.contains("sent, 1 file(s)"), "{}", done.err);
    assert_eq!(done.code, 0, "{}", done.err);
    assert_eq!(kept.store().list(app).await.unwrap().len(), 2);
    let sent = served.stores.installations().files_of(app).await.unwrap();
    assert_eq!(sent.unwrap().name, "page.html");
    assert_eq!(run(&["send", "shop", "nothing.zip"]).await.code, 2);
}

/// Nobody there.
struct Away;

#[async_trait::async_trait]
impl hostrix_executions::Caller for Away {
    async fn call(
        &self,
        _execution: &hostrix_database::models::Execution,
    ) -> hostrix_core::error::HostrixResult<hostrix_executions::Answer> {
        Err(hostrix_core::error::HostrixError::Unavailable(
            "nobody there".into(),
        ))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_application_is_called_from_a_terminal() {
    let served = served_with(|_, mut state| async move {
        state.executions = Some(hostrix_executions::Executions::new(
            state.stores.clone(),
            Arc::new(hostrix_contracts::events::NoEvents),
            Arc::new(Away),
        ));
        state
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let mut login = hostrix(&file);
    login
        .args(["login", &served.address, "--email", "owner@example.com"])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    assert_eq!(ran(login, None).await.code, 0);
    let run = async |args: &[&str], input: Option<&str>| {
        let mut command = hostrix(&file);
        command.args(args);
        ran(command, input).await
    };
    assert_eq!(run(&["create", "shop"], None).await.code, 0);
    let none = run(&["executions", "shop"], None).await;
    assert_eq!(none.out, "No execution.\n", "{}", none.err);
    let none = run(&["triggers", "shop"], None).await;
    assert!(
        none.out.contains("[[triggers]]"),
        "{}{}",
        none.out,
        none.err
    );

    let args = [
        "call", "shop", "/report", "--data", "-", "--delay", "60", "--key", "r",
    ];
    let called = run(&args, Some("{\"day\": 1}")).await;
    assert_eq!(called.code, 0, "{}", called.err);
    let (id, state) = called.out.trim().split_once(' ').unwrap();
    assert_eq!(state, "waiting");
    assert_eq!(run(&args, Some("{\"day\": 1}")).await.out, called.out);
    let listed = run(&["executions", "shop", "--source", "asked"], None)
        .await
        .out;
    assert!(
        listed.contains(id) && listed.contains("/report"),
        "{listed}"
    );
    let shown = run(&["executions", "shop", "show", id], None).await.out;
    assert!(
        shown.contains("application/json") && shown.contains("{\"day\":1}"),
        "{shown}"
    );
    let stopped = run(&["executions", "shop", "cancel", id], None).await;
    assert_eq!(stopped.out, format!("{id} cancelled\n"), "{}", stopped.err);
    let again = run(&["executions", "shop", "retry", id], None).await;
    assert_eq!(again.out, format!("{id} waiting\n"), "{}", again.err);

    let text = run(&["call", "shop", "/say", "--data", "hello"], None).await;
    let id = text.out.split(' ').next().unwrap().to_owned();
    let shown = run(&["executions", "shop", "show", &id], None).await.out;
    assert!(
        shown.contains("text/plain") && shown.contains("\nhello\n"),
        "{shown}"
    );
    assert_eq!(run(&["call", "shop"], None).await.code, 2);
    assert_eq!(
        run(&["call", "shop", "/a", "--queue", "q"], None)
            .await
            .code,
        2
    );
    assert_eq!(run(&["call", "shop", "--queue", "q"], None).await.code, 4);

    // A command, run once: its words, as a shell gives them back.
    let args = ["run", "shop", "--detach", "rake", "greet[it's me]", "-v"];
    let started = run(&args, None).await;
    assert_eq!(started.code, 0, "{}", started.err);
    let listed = run(&["executions", "shop", "--source", "asked"], None)
        .await
        .out;
    assert!(listed.contains(r"rake 'greet[it'\''s me]' -v"), "{listed}");
    let id = started.out.split(' ').next().unwrap().to_owned();
    let waited = async { run(&["run", "shop", "rake db:seed"], None).await };
    let stopped = async {
        loop {
            let all = run(&["executions", "shop", "--state", "waiting"], None)
                .await
                .out;
            if let Some(line) = all.lines().find(|line| line.contains("rake db:seed")) {
                let id = line.split(' ').next().unwrap().to_owned();
                break run(&["executions", "shop", "cancel", &id], None).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    let (waited, _) = tokio::join!(waited, stopped);
    assert_eq!(waited.code, 1, "{}{}", waited.out, waited.err);
    assert!(waited.err.contains("cancelled"), "{}", waited.err);
    assert_eq!(run(&["run", "shop"], None).await.code, 2);
    assert!(id.starts_with("exe_"));
}

/// A server where nothing runs, and that has nothing to copy.
#[derive(Debug)]
struct Quiet;

#[async_trait::async_trait]
impl hostrix_marketplace::Platform for Quiet {
    async fn back_up(
        &self,
        _: hostrix_core::id::AppId,
    ) -> hostrix_core::error::HostrixResult<Option<String>> {
        Ok(None)
    }

    async fn restore(
        &self,
        _: hostrix_core::id::AppId,
        _: &str,
    ) -> hostrix_core::error::HostrixResult<()> {
        Ok(())
    }

    fn running(&self, _: hostrix_core::id::AppId) -> usize {
        0
    }

    async fn forget(&self, _: hostrix_core::id::AppId) -> hostrix_core::error::HostrixResult<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_is_published_then_installed_from_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("config.toml");
    // Who makes one.
    let made = root.join("notes");
    std::fs::create_dir_all(&made).unwrap();
    let words = |text: &str| format!(r#"{{"en":"{text}","fr":"{text}","es":"{text}"}}"#);
    let description = format!(
        r#"{{"format":1,"name":"notes","version":"1.0.0","title":"Notes","category":"notes",
        "about":{},"site":"https://example.org","licence":"MIT","first":{},
        "settings":[{{"name":"THEME","about":{},"default":"dark"}},
            {{"name":"ADMIN_PASSWORD","about":{},"generate":24,"told":true}}]}}"#,
        words("Keeps notes"),
        words("Open it"),
        words("Its colours"),
        words("Its password")
    );
    std::fs::write(made.join("service.json"), description).unwrap();
    let manifest = "[app]\nmode = \"container\"\n[run]\nmemory_mib = 128\n";
    std::fs::write(made.join("hostrix.toml"), manifest).unwrap();
    let image = format!("docker.io/acme/notes:1.0.0@sha256:{}", "a".repeat(64));
    let recipe = made.join("Dockerfile");
    std::fs::write(&recipe, "FROM docker.io/acme/notes:latest\n").unwrap();
    let (folder, offers) = (made.display().to_string(), root.join("offers"));
    let to = offers.display().to_string();
    let author = async |args: &[&str], key: &str| {
        let mut command = hostrix(&file);
        command.args(args).env("PLUGIN_KEY", key);
        ran(command, None).await
    };
    let (key, secret) = hostrix_update::ReleaseKey::generate().unwrap();
    // An image that may become another one is refused before it is signed.
    let wrong = author(&["service", "publish", &folder, "--to", &to], &secret).await;
    assert_eq!(wrong.code, 5, "{}{}", wrong.out, wrong.err);
    assert!(!offers.exists());
    std::fs::write(&recipe, format!("FROM {image}\n")).unwrap();
    let fine = author(&["service", "check", &folder], "").await;
    assert_eq!(fine.code, 0, "{}{}", fine.out, fine.err);
    assert!(fine.out.contains(&image), "{}", fine.out);
    let done = author(&["service", "publish", &folder, "--to", &to], &secret).await;
    assert_eq!(done.code, 0, "{}", done.err);

    // Who installs it.
    let from = hostrix_update::DirReleases(offers);
    let keys = hostrix_update::Keys::parse(&[key.public()]).unwrap();
    let served = served_with(|dir, mut state| async move {
        let secrets = dir.join("keys");
        std::fs::create_dir_all(&secrets).unwrap();
        let keyring = hostrix_secrets::Keyring::open(&secrets).unwrap();
        let vault = hostrix_secrets::Vault::new(state.stores.clone(), keyring);
        let parts = hostrix_marketplace::Parts {
            stores: state.stores.clone(),
            vault,
            databases: None,
            domains: None,
            storage: None,
            platform: Arc::new(Quiet),
            events: Arc::new(hostrix_contracts::events::NoEvents),
            publishers: vec![hostrix_marketplace::Publisher {
                name: "acme".into(),
                keys,
                services: vec!["notes".into()],
                plugins: Vec::new(),
                from: Arc::new(from),
            }],
        };
        state.marketplace = hostrix_marketplace::Marketplace::new(parts).ok();
        state
    })
    .await;
    let mut login = hostrix(&file);
    login
        .args(["login", &served.address, "--email", "owner@example.com"])
        .env("HOSTRIX_PASSWORD", PASSWORD);
    assert_eq!(ran(login, None).await.code, 0);
    let run = async |args: &[&str]| {
        let mut command = hostrix(&file);
        command.args(args);
        ran(command, None).await
    };
    let organizations = served.stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap();
    let project = organizations.create_project(acme.id, "tools", None).await;
    assert_eq!(project.unwrap().name, "tools");
    let all = run(&["services", "catalog"]).await.out;
    assert!(
        all.contains("notes") && all.contains("vaultwarden"),
        "{all}"
    );
    let read = run(&["services", "install", "notes", "mine"]).await;
    assert_eq!(read.code, 2, "{}", read.err);
    assert!(read.out.contains(&image), "{}", read.out);
    let digest = read.err.split("--accept ").nth(1).unwrap().trim();
    let done = run(&[
        "services",
        "install",
        "notes",
        "mine",
        "--set",
        "THEME=light",
        "--accept",
        digest,
    ])
    .await;
    assert_eq!(done.code, 0, "{}", done.err);
    assert!(done.out.contains("preparing"), "{}", done.out);
    // The password made for it is said this once.
    let told = done.out.split("mine, ADMIN_PASSWORD: ").nth(1).unwrap();
    let password = told.lines().next().unwrap();
    assert_eq!(password.len(), 24, "{}", done.out);
    let shown = run(&["services", "show", "mine"]).await.out;
    assert!(shown.contains("takes with it"), "{shown}");
    // One of HOSTRIX, at once.
    let done = run(&["services", "install", "ntfy"]).await;
    assert_eq!(done.code, 0, "{}", done.err);
    let gone = run(&["services", "remove", "mine", "--confirm", "other"]).await;
    assert_eq!(gone.code, 2);
    let gone = run(&["services", "remove", "mine", "--confirm", "mine"]).await;
    assert_eq!(gone.code, 0, "{}", gone.err);
    let left = run(&["services"]).await.out;
    assert!(left.contains("ntfy"), "{left}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_has_an_account_and_rules_ask_more_than_a_role() {
    let served = served().await;
    let owner = served.stores.users().by_email("owner@example.com").await;
    let auth = hostrix_auth::Auth::new(served.stores.clone());
    let made = auth.create_token(owner.unwrap().id, "test", None).await;
    let token = made.unwrap().token.expose().clone();
    let run = |args: &[&str], envs: &[(&str, &str)]| {
        let mut command = Command::new(BIN);
        command
            .env_clear()
            .env("HOME", served.dir.path())
            .env("HOSTRIX_API_URL", &served.address)
            .env("HOSTRIX_API_TOKEN", &token)
            .envs(envs.iter().copied())
            .args(args);
        async move {
            let output = tokio::task::spawn_blocking(move || command.output().unwrap());
            let output = output.await.unwrap();
            (
                output.status.code().unwrap(),
                String::from_utf8(output.stdout).unwrap(),
                String::from_utf8(output.stderr).unwrap(),
            )
        }
    };
    macro_rules! ok {
        ($($arg:expr),*) => {{
            let (code, out, err) = run(&[$($arg),*], &[]).await;
            assert_eq!(code, 0, "{err}");
            out
        }};
    }
    ok!("create", "shop");
    assert!(ok!("service-accounts").starts_with("No service account"));
    let made = ok!(
        "service-accounts",
        "create",
        "ci",
        "--description",
        "The CI"
    );
    assert!(made.contains("ci@services.hostrix.internal"), "{made}");
    let key = ok!(
        "service-accounts",
        "add-key",
        "ci",
        "main",
        "--days",
        "30",
        "--role",
        "developer",
        "--app",
        "shop",
        "--env",
        "production"
    );
    let key = key.trim();
    let shown = ok!("service-accounts", "show", "ci");
    assert!(shown.contains("developer on shop/production"), "{shown}");
    let (code, out, _) = run(&["whoami"], &[("HOSTRIX_API_TOKEN", key)]).await;
    assert_eq!(code, 0);
    assert!(out.contains("ci@services"), "{out}");
    let list = ok!("service-accounts");
    assert!(list.lines().nth(1).unwrap().starts_with("ci "), "{list}");
    let (code, ..) = run(&["service-accounts", "set", "ci"], &[]).await;
    assert_eq!(code, 2, "nothing to change");
    ok!("service-accounts", "set", "ci", "--disabled", "true");
    let (code, ..) = run(&["whoami"], &[("HOSTRIX_API_TOKEN", key)]).await;
    assert_eq!(code, 3);

    let trusted = ok!("service-accounts", "trust", "ci", "--github", "acme/shop");
    assert!(
        trusted.contains("repo:acme/shop:ref:refs/heads/main"),
        "{trusted}"
    );
    let (code, ..) = run(&["service-accounts", "trust", "ci"], &[]).await;
    assert_eq!(code, 2, "whom?");
    let (code, _, err) = run(&["exchange", "ci"], &[]).await;
    assert_eq!(code, 2);
    assert!(err.contains("HOSTRIX_ID_TOKEN"), "{err}");
    let (code, _, err) = run(&["exchange", "ci"], &[("HOSTRIX_ID_TOKEN", "a.b.c")]).await;
    assert_eq!(code, 5, "{err}");
    let shown = ok!("service-accounts", "show", "ci", "--json");
    let shown: Value = serde_json::from_str(&shown).unwrap();
    let trust = shown["trusts"][0]["id"].to_string();
    ok!("service-accounts", "distrust", "ci", &trust);
    let (code, ..) = run(&["service-accounts", "delete", "ci", "--confirm", "c"], &[]).await;
    assert_eq!(code, 2);
    ok!("service-accounts", "delete", "ci", "--confirm", "ci");

    assert!(ok!("access-rules").starts_with("No rule"));
    let rule = ok!(
        "access-rules",
        "set",
        "office",
        "--of",
        "developer",
        "--to-do",
        "delete_apps",
        "--network",
        "203.0.113.0/24",
        "--from",
        "08:00",
        "--to",
        "19:00",
        "--days",
        "mon,tue",
        "--zone",
        "Europe/Paris"
    );
    assert_eq!(
        rule,
        "office: developer, delete_apps: from 203.0.113.0/24, mon|tue 08:00-19:00 Europe/Paris\n"
    );
    assert_eq!(
        ok!("access-rules", "enable", "office", "--off"),
        "office is off\n"
    );
    let whole = ok!("access-rules", "--json");
    let whole: Value = serde_json::from_str(&whole).unwrap();
    assert_eq!(whole[0]["enabled"], false);
    let file = served.dir.path().join("rule.json");
    std::fs::write(&file, r#"{ "roles": ["viewer"], "two_factor": true }"#).unwrap();
    let file = file.to_str().unwrap();
    let rule = ok!("access-rules", "set", "second", "--file", file);
    assert_eq!(rule, "second: viewer: two-factor\n");
    let mine = "would refuse you to change it back";
    let (code, _, err) = run(&["access-rules", "set", "me", "--never"], &[]).await;
    assert_eq!(code, 5);
    assert!(err.contains(mine), "{err}");
    ok!("access-rules", "delete", "office");

    let made = ok!(
        "tokens", "create", "phone", "--role", "viewer", "--days", "7"
    );
    let (_, out, _) = run(&["whoami"], &[("HOSTRIX_API_TOKEN", made.trim())]).await;
    assert!(out.contains("owner@example.com"), "{out}");
    let list: Value = serde_json::from_str(&ok!("tokens", "--json")).unwrap();
    let phone = list
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "phone");
    ok!("tokens", "revoke", phone.unwrap()["id"].as_str().unwrap());
    let (code, ..) = run(&["whoami"], &[("HOSTRIX_API_TOKEN", made.trim())]).await;
    assert_eq!(code, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_keys_of_the_server_are_replaced() {
    let served = served_with(|dir, mut state| async move {
        let keyring = hostrix_secrets::Keyring::open(&dir.join("vault")).unwrap();
        let vault = hostrix_secrets::Vault::new(state.stores.clone(), keyring);
        vault.settle().await.unwrap();
        state.secrets = Some(vault);
        state
    })
    .await;
    let owner = served.stores.users().by_email("owner@example.com").await;
    let auth = hostrix_auth::Auth::new(served.stores.clone());
    let made = auth.create_token(owner.unwrap().id, "test", None).await;
    let token = made.unwrap().token.expose().clone();
    let run = async |args: &[&str]| {
        let mut command = Command::new(BIN);
        command
            .env_clear()
            .env("HOME", served.dir.path())
            .env("HOSTRIX_API_URL", &served.address)
            .env("HOSTRIX_API_TOKEN", &token)
            .args(args);
        let output = tokio::task::spawn_blocking(move || command.output().unwrap());
        let output = output.await.unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        (output.status.success(), text)
    };
    let (_, first) = run(&["keys"]).await;
    assert!(
        first.contains("secrets") && first.contains("active"),
        "{first}"
    );
    let (done, said) = run(&["keys", "rotate", "secrets"]).await;
    assert!(done && said.contains("takes the place of"), "{said}");
    assert!(run(&["keys"]).await.1.contains("retired"));
    assert!(!run(&["keys", "rotate", "database"]).await.0);
    assert!(!run(&["keys", "rotate", "secrets", "--leave"]).await.0);
    assert!(!run(&["keys", "forget"]).await.0, "without --yes");
    let (done, said) = run(&["keys", "forget", "--yes"]).await;
    assert!(done && said.starts_with("1 forgotten"), "{said}");
    assert!(!run(&["keys"]).await.1.contains("retired"));
}
