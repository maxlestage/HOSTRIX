#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use hostrix_api::ApiState;
use hostrix_contracts::prelude::*;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};
use serde_json::{Value, json};

use super::models::*;
use super::*;

const PASSWORD: &str = "a long enough password, 1!";

/// A real API, listening on this machine.
struct Served {
    address: String,
    stores: Stores,
    logs: hostrix_logs::LogStore,
    storage: hostrix_storage::Storage,
    _dir: tempfile::TempDir,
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

async fn served() -> Served {
    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    migrations::migrate(&db).await.unwrap();
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let stores = Stores::new(Arc::new(db), clock.clone());
    let mut state = ApiState::new(stores.clone());
    state.rate_limit = (10_000, 10_000);
    state
        .auth
        .bootstrap_owner("owner@example.com", "Owner", PASSWORD)
        .await
        .unwrap();
    let logs = hostrix_logs::LogStore::new(dir.path().join("logs"));
    state.logs = Some(logs.clone());
    // The DNS, made up: one domain points to the server.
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
    state.nodes = Some(
        hostrix_nodes::Registry::open(
            &dir.path().join("cluster"),
            stores.clone(),
            clock.clone(),
            state.events.clone(),
            std::time::Duration::from_secs(30),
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
        _dir: dir,
    }
}

fn refused(result: Result<impl std::fmt::Debug>) -> Problem {
    match result {
        Err(Error::Api(problem)) => problem,
        other => panic!("the API should have refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_caller_signs_in_and_holds_tokens() {
    let served = served().await;
    let mut hostrix = Client::new(&served.address).unwrap();
    // Without signing in: the server says how it is, and nothing else.
    assert_eq!(hostrix.health().await.unwrap().status, "ok");
    let info = hostrix.info().await.unwrap();
    assert_eq!(info.version, hostrix_core::version());
    assert!(info.api.supported.contains(&info.api.version));
    let nobody = refused(hostrix.me().await);
    assert_eq!(
        (nobody.status, nobody.code.as_str()),
        (401, "unauthenticated")
    );
    assert!(nobody.request_id.is_some(), "to find it in the journal");
    assert!(!nobody.retryable);

    let wrong = refused(hostrix.sign_in("owner@example.com", "not it", None).await);
    assert_eq!(wrong.status, 401);
    assert_eq!(hostrix.token(), None);
    let opened = hostrix
        .sign_in("owner@example.com", PASSWORD, None)
        .await
        .unwrap();
    assert_eq!(opened.user.role, "owner");
    assert_eq!(hostrix.token(), Some(opened.token.as_str()));
    assert!(
        !format!("{opened:?} {hostrix:?}").contains(&opened.token),
        "a token is not printed"
    );
    let me = hostrix.me().await.unwrap();
    assert_eq!(
        (me.user.email.as_str(), me.via.as_str()),
        ("owner@example.com", "session")
    );
    assert!(me.permissions.iter().any(|p| p == "deploy"));

    // A token for a program, and the same calls with it.
    let made = hostrix.create_token("ci", Some(30)).await.unwrap();
    assert_eq!(made.about.name, "ci");
    assert!(made.about.expires_at.is_some());
    assert!(made.token.starts_with(&made.about.prefix));
    assert!(!format!("{made:?}").contains(&made.token));
    let listed = hostrix.tokens().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], made.about);
    let program = Client::new(&served.address)
        .unwrap()
        .with_token(&made.token);
    assert_eq!(program.me().await.unwrap().via, "token");
    // One name, one token: a device of the same name gets one beside it.
    let taken = hostrix.create_token("ci", None).await.unwrap_err();
    assert!(taken.is_conflict() && !taken.needs_code(), "{taken}");
    let twin = hostrix.create_device_token("ci", Some(30)).await.unwrap();
    assert_eq!(twin.about.name, "ci (2)");
    hostrix.revoke_token(&twin.about.id).await.unwrap();
    hostrix.revoke_token(&made.about.id).await.unwrap();
    assert_eq!(refused(program.me().await).status, 401);
    assert!(hostrix.tokens().await.unwrap().is_empty());

    // Signed out: the session is over, here and on the server.
    let was = opened.token.clone();
    hostrix.sign_out().await.unwrap();
    assert_eq!(hostrix.token(), None);
    let again = Client::new(&served.address).unwrap().with_token(was);
    assert_eq!(refused(again.me().await).status, 401);
}

#[tokio::test]
async fn applications_are_made_deployed_read_and_deleted() {
    let served = served().await;
    let mut hostrix = Client::new(&served.address).unwrap();
    hostrix
        .sign_in("owner@example.com", PASSWORD, None)
        .await
        .unwrap();
    assert!(hostrix.apps().await.unwrap().is_empty());
    let shop = hostrix.create_app(&NewApp::named("shop")).await.unwrap();
    assert_eq!((shop.name.as_str(), shop.auto_deploy), ("shop", true));
    assert_eq!(hostrix.apps().await.unwrap(), vec![shop.clone()]);
    let twice = refused(hostrix.create_app(&NewApp::named("shop")).await);
    assert_eq!((twice.status, twice.code.as_str()), (409, "conflict"));
    let invalid = refused(hostrix.create_app(&NewApp::named("Not A Name")).await);
    assert_eq!(invalid.status, 400);
    assert!(invalid.detail.is_some());

    // By its name or by its id.
    let detail = hostrix.app("shop").await.unwrap();
    assert_eq!(detail.app, shop);
    assert_eq!(hostrix.app(&shop.id).await.unwrap(), detail);
    let production = &detail.environments[0];
    assert_eq!(
        (production.name.as_str(), &production.current_release),
        ("production", &None)
    );
    let changed = hostrix
        .update_app(
            "shop",
            &AppChange {
                branch: Some("release".into()),
                auto_deploy: Some(false),
                ..AppChange::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (changed.branch.as_str(), changed.auto_deploy),
        ("release", false)
    );
    let environments = hostrix.environments("shop").await.unwrap();
    assert_eq!(environments.len(), 1);
    assert_eq!(environments[0].id, production.id);
    assert!(environments[0].bounds["max_instances"].is_number());

    // Nothing deployed yet.
    assert!(
        hostrix
            .deployments("shop", Some(5))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(hostrix.releases("shop", None).await.unwrap().is_empty());
    let nothing_live = refused(hostrix.rollback("shop", None, false).await);
    assert_eq!(nothing_live.status, 409);
    // Two releases went live.
    let app_id: AppId = shop.id.parse().unwrap();
    let environment = served
        .stores
        .environments()
        .production(app_id)
        .await
        .unwrap();
    for n in 1..=2 {
        let commit = n.to_string().repeat(40);
        let build = served
            .stores
            .builds()
            .create(app_id, &commit)
            .await
            .unwrap();
        served.stores.builds().start(build.id).await.unwrap();
        let artifact = Artifact {
            build: build.id,
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        };
        served
            .stores
            .builds()
            .finish(build.id, Ok(&artifact))
            .await
            .unwrap();
        let config = json!({
            "schema": 1, "artifact": artifact, "mode": "native", "mode_decided_by": "server",
            "mode_reasons": [], "stack": "go", "framework": null, "port": null, "instances": 1,
            "health": null, "limits": {"cpu_millis": null, "memory_mib": null, "timeout_secs": null},
            "env": {}, "secrets": [], "volumes": [], "commit": commit, "branch": "main"
        });
        let release = served
            .stores
            .releases()
            .create(environment.id, build.id, &config)
            .await
            .unwrap();
        served
            .stores
            .environments()
            .set_current_release(environment.id, release.id)
            .await
            .unwrap();
    }
    let releases = hostrix.releases("shop", None).await.unwrap();
    assert_eq!(releases.len(), 2);
    assert_eq!((releases[0].version, releases[0].current), (2, true));
    assert_eq!((releases[1].version, releases[1].current), (1, false));
    assert_eq!(releases[0].config.as_ref().unwrap()["stack"], "go");
    assert_eq!(hostrix.releases("shop", Some(1)).await.unwrap().len(), 1);
    let back = hostrix.rollback("shop", None, false).await.unwrap();
    assert_eq!(
        (back.to_version, back.release.as_str()),
        (1, releases[1].id.as_str())
    );
    assert_eq!(back.commit, "1".repeat(40));
    let restarting = hostrix.restart("shop").await.unwrap();
    assert!(restarting.version >= 1);
    let scaled = hostrix
        .scale(
            "shop",
            "production",
            &Scale {
                instances: Some(3),
                ..Scale::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(scaled.instances, Some(3));
    let too_many = refused(
        hostrix
            .scale(
                "shop",
                "production",
                &Scale {
                    instances: Some(1000),
                    ..Scale::default()
                },
            )
            .await,
    );
    assert_eq!(too_many.status, 400);
    // Without a repository there is nothing to deploy from: said, not sent.
    let no_source = refused(hostrix.deploy("shop", "production", None, false).await);
    assert!(matches!(no_source.status, 400 | 409 | 503), "{no_source:?}");
    assert!(hostrix.deployments("shop", None).await.is_ok());

    // Backed up as it says, once it has a volume.
    let own = hostrix.app_backups("shop").await.unwrap();
    assert_eq!(
        (own.health.as_str(), own.destinations.as_slice()),
        ("off", ["near".to_owned()].as_slice())
    );
    assert_eq!(refused(hostrix.back_up_app("shop").await).status, 409);
    let volume = served.storage.ensure(app_id, "data").unwrap();
    std::fs::write(volume.join("orders"), "order 1").unwrap();
    let policy = BackupPolicy {
        enabled: true,
        every_hours: 6,
        destinations: vec!["near".into()],
        ..own.policy
    };
    let set = hostrix.set_backup_policy("shop", &policy).await.unwrap();
    assert_eq!((set.health.as_str(), &set.policy), ("waiting", &policy));
    assert!(set.next_at.is_some());
    assert!(hostrix.back_up_app("shop").await.unwrap().running);
    let made = loop {
        let now = hostrix.app_backups("shop").await.unwrap();
        if !now.running && !now.backups.is_empty() {
            break now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!((made.health.as_str(), made.error), ("fine", None));
    assert_eq!(made.backups[0].destinations, ["near"]);
    assert!(made.backups[0].bytes > 0);
    let goals = hostrix
        .set_app_recovery("shop", Some(4), None)
        .await
        .unwrap();
    assert_eq!(
        (goals.rpo.objective_hours, goals.rpo.met),
        (Some(4), Some(true))
    );
    assert!(hostrix.app_recovery("shop").await.unwrap().rpo.own);
    assert_eq!(hostrix.recovery().await.unwrap().apps, [goals]);
    let name = hostrix.check_app_backup("shop", None).await.unwrap();
    assert_eq!(name, made.backups[0].name);
    let check = loop {
        let now = hostrix.app_backups("shop").await.unwrap();
        if let Some(check) = now.checks.first() {
            break check.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!((check.outcome.as_str(), check.files), ("passed", 1));
    std::fs::write(volume.join("orders"), "order 2").unwrap();
    let from = hostrix.restorable("shop").await.unwrap();
    assert_eq!(
        (from[0].name.as_str(), from[0].server),
        (made.backups[0].name.as_str(), false)
    );
    let unsure = refused(
        hostrix
            .restore_app("shop", &from[0].name, None, "blog")
            .await,
    );
    assert_eq!(unsure.status, 400);
    hostrix
        .restore_app("shop", &from[0].name, Some("data"), "shop")
        .await
        .unwrap();
    let done = loop {
        let now = hostrix.app_backups("shop").await.unwrap();
        if let Some(restore) = now.restores.first() {
            break restore.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!((done.volumes, done.error), (vec!["data".to_owned()], None));
    assert_eq!(
        std::fs::read_to_string(volume.join("orders")).unwrap(),
        "order 1"
    );

    // What it wrote.
    served
        .logs
        .append(
            app_id,
            None,
            &["listening on 8080".to_owned(), "GET / 200".to_owned()],
        )
        .unwrap();
    let lines = hostrix.logs("shop", &LogQuery::default()).await.unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1].line, "GET / 200");
    let found = hostrix
        .logs(
            "shop",
            &LogQuery {
                contains: Some("LISTENING".into()),
                since: Some(lines[0].at - chrono::Duration::minutes(1)),
                until: Some(lines[1].at + chrono::Duration::minutes(1)),
                limit: Some(10),
                ..LogQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found, [lines[0].clone()]);
    let after = hostrix
        .logs(
            "shop",
            &LogQuery {
                after: Some(lines[0].seq),
                ..LogQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(after, [lines[1].clone()]);
    assert!(
        hostrix
            .follow_logs("shop", lines[1].seq, 0)
            .await
            .unwrap()
            .is_empty(),
        "nothing new"
    );

    // A name is one part of the address, whatever it holds: never another
    // route.
    for name in ["nothing", "a/b", "shop?x=1", "shop/logs", "shop#top"] {
        let error = hostrix.app(name).await.unwrap_err();
        assert!(error.is_not_found(), "{name}: {error}");
        assert_eq!(error.problem().unwrap().code, "not_found");
    }
    let climbing = refused(hostrix.app("../users").await);
    assert_eq!(climbing.status, 400, "the server refuses it as one name");
    for nothing in ["", ".", ".."] {
        assert!(
            matches!(hostrix.app(nothing).await, Err(Error::Address(_))),
            "`{nothing}` is not sent"
        );
        assert!(matches!(
            hostrix.delete_app(nothing, "shop").await,
            Err(Error::Address(_))
        ));
    }
    // Deleted only with its name said again.
    let unsure = refused(hostrix.delete_app("shop", "shap").await);
    assert_eq!(unsure.status, 400);
    hostrix.delete_app("shop", "shop").await.unwrap();
    assert!(hostrix.apps().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_server_is_watched_and_its_nodes_managed() {
    let served = served().await;
    let mut hostrix = Client::new(&served.address).unwrap();
    hostrix
        .sign_in("owner@example.com", PASSWORD, None)
        .await
        .unwrap();
    hostrix.create_app(&NewApp::named("shop")).await.unwrap();

    let status = hostrix.status().await.unwrap();
    assert!(matches!(
        status.level.as_str(),
        "ok" | "warning" | "critical"
    ));
    // No backup is configured here: the monitor says so, and the SDK finds it.
    let backups: Vec<&Check> = status.of("backup").collect();
    assert_eq!(backups.len(), 1, "{status:?}");
    assert_eq!(backups[0].subject, "backups");
    assert!(status.troubles().all(|check| check.level != "ok"));
    assert!(
        hostrix
            .incidents(&IncidentQuery::default())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        hostrix
            .incidents(&IncidentQuery {
                app: Some("shop".into()),
                open: true,
                limit: Some(5),
            })
            .await
            .unwrap()
            .is_empty()
    );
    let report = hostrix.report(Some(7)).await.unwrap();
    assert_eq!(report["days"], 7);
    assert_eq!(report["apps"][0]["app"], "shop");
    let table = hostrix
        .report_text(Some(7), "csv", Some("apps"))
        .await
        .unwrap();
    assert!(table.starts_with("app,hours,"), "{table}");
    assert!(
        hostrix
            .report_text(None, "markdown", None)
            .await
            .unwrap()
            .starts_with("# HOSTRIX report")
    );
    // What this server does not keep is said as such, and may come later.
    let unmeasured = refused(hostrix.metrics(Some("1h")).await);
    assert_eq!(
        (unmeasured.status, unmeasured.code.as_str()),
        (503, "unavailable")
    );
    for unmeasured in [
        hostrix.app_metrics("shop", None).await,
        hostrix.traffic("shop", Some("15m")).await,
        hostrix.usage("shop", Some(3)).await,
    ] {
        assert_eq!(refused(unmeasured).status, 503);
    }

    // Domains.
    assert!(hostrix.domains("shop").await.unwrap().is_empty());
    let added = hostrix
        .add_domain("shop", "shop.example.com", None, None)
        .await
        .unwrap();
    assert_eq!(added.domain.hostname, "shop.example.com");
    assert!(added.domain.verified, "it points to the server");
    let elsewhere = hostrix
        .add_domain("shop", "blog.example.com", Some("production"), None)
        .await
        .unwrap();
    let said = elsewhere.verification.unwrap();
    assert!(!said.verified && said.hint.is_some(), "{said:?}");
    let again = hostrix
        .verify_domain("shop", "blog.example.com")
        .await
        .unwrap();
    assert!(!again.domain.verified);
    hostrix
        .remove_domain("shop", "blog.example.com")
        .await
        .unwrap();
    assert_eq!(
        hostrix.domains("shop").await.unwrap(),
        vec![added.domain.clone()]
    );
    assert_eq!(hostrix.app("shop").await.unwrap().domains, [added.domain]);
    let taken = refused(
        hostrix
            .add_domain("shop", "shop.example.com", None, None)
            .await,
    );
    assert_eq!(taken.status, 409);
    hostrix
        .remove_domain("shop", "shop.example.com")
        .await
        .unwrap();
    assert!(hostrix.domains("shop").await.unwrap().is_empty());

    // Nodes.
    assert!(hostrix.nodes().await.unwrap().is_empty());
    let enrollment = hostrix.register_node("paris-1").await.unwrap();
    assert_eq!(enrollment.node, "paris-1");
    assert!(enrollment.cert_pem.contains("BEGIN CERTIFICATE"));
    let printed = format!("{enrollment:?}");
    assert!(
        !printed.contains(&enrollment.protocol_key) && !printed.contains("PRIVATE KEY"),
        "{printed}"
    );
    let nodes = hostrix.nodes().await.unwrap();
    assert_eq!((nodes.len(), nodes[0].state.as_str()), (1, "registered"));
    let labelled = hostrix
        .label_node("paris-1", [("zone", "a"), ("disk", "ssd")])
        .await
        .unwrap();
    assert_eq!(labelled.labels["zone"], "a");
    assert_eq!(labelled.labels.len(), 2);
    let drained = hostrix.drain_node("paris-1").await.unwrap();
    assert!(drained.held.is_some());
    let back = hostrix.reintegrate_node("paris-1").await.unwrap();
    assert_eq!(back.held, None);
    let gone = hostrix.revoke_node("paris-1").await.unwrap();
    assert_eq!(gone.state, "revoked");
    assert!(
        hostrix
            .revoke_node("nowhere")
            .await
            .unwrap_err()
            .is_not_found()
    );

    // Any other route, by hand.
    let roles: Value = hostrix
        .request("get", "/v1/roles", &[], None)
        .await
        .unwrap();
    assert!(roles.is_array() || roles.is_object());
    let invited: Value = hostrix
        .request(
            "POST",
            "/v1/users",
            &[],
            Some(&json!({ "email": "dev@example.com", "name": "Dev", "role": "developer", "password": PASSWORD })),
        )
        .await
        .unwrap();
    assert_eq!(invited["email"], "dev@example.com");
    let limited: Vec<Deployment> = hostrix
        .request("GET", "v1/apps/shop/deployments", &[("limit", "1")], None)
        .await
        .unwrap();
    assert!(limited.is_empty());
    assert!(matches!(
        hostrix
            .request::<Value>("no method", "/v1/me", &[], None)
            .await,
        Err(Error::Address(_))
    ));
    // Someone who may not: refused as such.
    let mut dev = Client::new(&served.address).unwrap();
    dev.sign_in("dev@example.com", PASSWORD, None)
        .await
        .unwrap();
    let forbidden = refused(dev.register_node("lyon-1").await);
    assert_eq!(
        (forbidden.status, forbidden.code.as_str()),
        (403, "permission_denied")
    );
    assert!(
        Error::Api(forbidden)
            .to_string()
            .contains("403 permission_denied"),
        "what is printed names the refusal"
    );
}

#[test]
fn an_address_is_checked_before_anything_is_sent() {
    let address = |a: &str| match Client::new(a) {
        Ok(client) => Ok(client.address().to_owned()),
        Err(Error::Address(why)) => Err(why),
        Err(other) => panic!("{other}"),
    };
    assert_eq!(
        address("https://hostrix.example.com").unwrap(),
        "https://hostrix.example.com/"
    );
    assert_eq!(
        address(" https://example.com/hostrix?x=1#top ").unwrap(),
        "https://example.com/hostrix/"
    );
    for local in [
        "http://localhost:7070",
        "http://127.0.0.1:7070/",
        "http://[::1]:7070",
    ] {
        assert!(address(local).is_ok(), "{local}");
    }
    // The token would travel in the clear.
    assert!(
        address("http://hostrix.example.com")
            .unwrap_err()
            .contains("without TLS")
    );
    assert!(
        address("http://10.0.0.5:7070")
            .unwrap_err()
            .contains("without TLS")
    );
    assert_eq!(
        Client::insecure("http://10.0.0.5:7070").unwrap().address(),
        "http://10.0.0.5:7070/"
    );
    assert!(
        address("ftp://example.com")
            .unwrap_err()
            .contains("not http or https")
    );
    assert!(address("hostrix.example.com").is_err());
    assert!(address("").is_err());
    assert!(
        address("https://me:secret@example.com")
            .unwrap_err()
            .contains("no user or password")
    );

    // Each part of a path stays one part; a query is written safely.
    let client = Client::new("https://example.com/hostrix")
        .unwrap()
        .with_token("tok_secret");
    assert_eq!(
        client
            .url(
                &["v1", "apps", "a/b c", "logs"],
                &[("q", "x y&z".to_owned())]
            )
            .as_str(),
        "https://example.com/hostrix/v1/apps/a%2Fb%20c/logs?q=x+y%26z"
    );
    let printed = format!("{client:?}");
    assert!(
        printed.contains("***") && !printed.contains("tok_secret"),
        "{printed}"
    );
    assert!(Error::Transport("down".into()).is_retryable());
    assert!(!Error::Decode("odd".into()).is_retryable());
}

#[tokio::test]
async fn the_token_follows_no_redirect_and_a_dead_server_is_said() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Somewhere else, that must hear nothing.
    let elsewhere = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let there = elsewhere.local_addr().unwrap();
    let heard = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = heard.clone();
    tokio::spawn(async move {
        while elsewhere.accept().await.is_ok() {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    // A server that sends whoever calls it there, then one that says
    // something that is not the API.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let answers = [
            format!("HTTP/1.1 307 Temporary Redirect\r\nlocation: http://{there}/v1/me\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"),
            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 6\r\nconnection: close\r\n\r\n<html>".to_owned(),
            "HTTP/1.1 502 Bad Gateway\r\ncontent-length: 3\r\nconnection: close\r\n\r\nbad".to_owned(),
        ];
        for answer in answers {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 2048];
            let _ = socket.read(&mut request).await;
            socket.write_all(answer.as_bytes()).await.unwrap();
            let _ = socket.shutdown().await;
        }
    });
    let hostrix = Client::new(&address).unwrap().with_token("tok_secret");
    let moved = refused(hostrix.me().await);
    assert_eq!((moved.status, moved.code.as_str()), (307, "unknown"));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(heard.load(std::sync::atomic::Ordering::SeqCst), 0);
    // Not the API: said, not guessed.
    assert!(matches!(hostrix.me().await, Err(Error::Decode(_))));
    // A refusal that is not from the API still has its status, and may pass later.
    let gateway = refused(hostrix.me().await);
    assert_eq!(
        (gateway.status, gateway.title.as_str()),
        (502, "Bad Gateway")
    );
    assert!(gateway.retryable);
    // Nobody listens there: a port held, so that no other test takes it.
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let address = format!("http://{}", held.local_addr().unwrap());
    let hostrix = Client::new(&address).unwrap().with_token("tok_secret");
    let down = hostrix.me().await.unwrap_err();
    assert!(matches!(down, Error::Transport(_)), "{down}");
    assert!(!down.to_string().contains("tok_secret"));
}

/// A value a schema of the reference allows: everything it may hold
/// (`full`), or the least (`!full`: nothing optional, null wherever null is
/// allowed, empty lists).
fn example(doc: &Value, schema: &Value, full: bool) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        let name = reference.rsplit('/').next().unwrap();
        return example(doc, &doc["components"]["schemas"][name], full);
    }
    if let Some(all) = schema["allOf"].as_array() {
        let mut merged = serde_json::Map::new();
        for part in all {
            merged.extend(example(doc, part, full).as_object().unwrap().clone());
        }
        return Value::Object(merged);
    }
    if let Some(one) = schema["oneOf"].as_array() {
        let null = one.iter().any(|s| s["type"] == "null");
        if null && !full {
            return Value::Null;
        }
        let first = one.iter().find(|s| s["type"] != "null").unwrap();
        return example(doc, first, full);
    }
    if let Some(value) = schema.get("const") {
        return value.clone();
    }
    if let Some(among) = schema["enum"].as_array() {
        if !full && among.contains(&Value::Null) {
            return Value::Null;
        }
        return among.iter().find(|v| !v.is_null()).unwrap().clone();
    }
    let kinds: Vec<&str> = match &schema["type"] {
        Value::String(kind) => vec![kind.as_str()],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => vec!["object"],
    };
    if kinds.contains(&"null") && !full {
        return Value::Null;
    }
    match *kinds.iter().find(|kind| **kind != "null").unwrap() {
        "string" if schema["format"] == "date-time" => json!("2026-01-02T03:04:05Z"),
        "string" => json!("text"),
        "integer" => json!(1),
        "number" => json!(1.5),
        "boolean" => json!(true),
        "array" if full => json!([example(doc, &schema["items"], full)]),
        "array" => json!([]),
        _ => {
            let required: Vec<&str> = schema["required"]
                .as_array()
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let mut object = serde_json::Map::new();
            if let Some(properties) = schema["properties"].as_object() {
                for (name, property) in properties {
                    if full || required.contains(&name.as_str()) {
                        object.insert(name.clone(), example(doc, property, full));
                    }
                }
            } else if full && schema["additionalProperties"].is_object() {
                object.insert(
                    "key".into(),
                    example(doc, &schema["additionalProperties"], full),
                );
            }
            Value::Object(object)
        }
    }
}

#[test]
fn every_model_reads_what_the_reference_promises() {
    let doc: Value = serde_json::from_str(include_str!("../../../docs/openapi.json")).unwrap();
    fn reads<T: serde::de::DeserializeOwned>(doc: &Value, what: &str, schema: &Value) {
        assert!(schema.is_object(), "{what} is in the reference");
        for full in [true, false] {
            let value = example(doc, schema, full);
            if let Err(error) = serde_json::from_value::<T>(value.clone()) {
                panic!("{what} (full: {full}) is not read: {error}\n{value:#}");
            }
        }
    }
    let named = |name: &str| doc["components"]["schemas"][name].clone();
    let answered = |method: &str, path: &str, status: &str| {
        doc["paths"][path][method]["responses"][status]["content"]["application/json"]["schema"]
            .clone()
    };
    reads::<Health>(&doc, "Health", &named("Health"));
    reads::<Info>(&doc, "Info", &named("Info"));
    reads::<User>(&doc, "User", &named("User"));
    reads::<SignedIn>(&doc, "SignedIn", &named("SignedIn"));
    reads::<Me>(&doc, "Me", &named("Me"));
    reads::<Given>(&doc, "Given", &named("Given"));
    reads::<Token>(&doc, "Token", &named("Token"));
    reads::<CreatedToken>(&doc, "CreatedToken", &named("CreatedToken"));
    reads::<App>(&doc, "App", &named("App"));
    reads::<AppDetail>(&doc, "AppDetail", &named("AppDetail"));
    reads::<Environment>(&doc, "Environment", &named("Environment"));
    reads::<EnvironmentDetail>(&doc, "EnvironmentDetail", &named("EnvironmentDetail"));
    reads::<Deployment>(&doc, "Deployment", &named("Deployment"));
    reads::<Release>(&doc, "ReleaseSummary", &named("ReleaseSummary"));
    reads::<Scale>(&doc, "Scale", &named("Scale"));
    reads::<RollingBack>(&doc, "RollingBack", &named("RollingBack"));
    reads::<Execution>(&doc, "Execution", &named("Execution"));
    reads::<WholeExecution>(&doc, "WholeExecution", &named("WholeExecution"));
    reads::<Catalog>(&doc, "Catalog", &named("Catalog"));
    reads::<CatalogEdition>(&doc, "CatalogEdition", &named("CatalogEdition"));
    reads::<Installation>(&doc, "Installation", &named("Installation"));
    reads::<Installed>(&doc, "Installed", &named("Installed"));
    reads::<WholeInstallation>(&doc, "WholeInstallation", &named("WholeInstallation"));
    reads::<PluginOffer>(&doc, "PluginOffer", &named("PluginOffer"));
    let brought = answered("post", "/v1/plugin-offers/{name}", "201");
    reads::<BroughtPlugin>(&doc, "BroughtPlugin", &brought);
    reads::<Triggers>(&doc, "Triggers", &named("Triggers"));
    reads::<LogLine>(&doc, "LogLine", &named("LogLine"));
    reads::<Domain>(&doc, "Domain", &named("Domain"));
    reads::<DomainChecked>(&doc, "DomainChecked", &named("DomainChecked"));
    reads::<DomainVerification>(&doc, "DomainVerification", &named("DomainVerification"));
    reads::<Status>(&doc, "Status", &named("Status"));
    reads::<Updates>(&doc, "Updates", &named("Updates"));
    reads::<Plugins>(&doc, "Plugins", &named("Plugins"));
    reads::<Plugin>(&doc, "Plugin", &named("Plugin"));
    reads::<PluginRevocation>(&doc, "PluginRevocation", &named("PluginRevocation"));
    reads::<Incident>(&doc, "Incident", &named("Incident"));
    reads::<Node>(&doc, "Node", &named("Node"));
    reads::<Region>(&doc, "Region", &named("Region"));
    reads::<Edge>(&doc, "Edge", &named("Edge"));
    reads::<AppEdge>(&doc, "AppEdge", &named("AppEdge"));
    let purged = answered("post", "/v1/apps/{id}/edge/purge", "200");
    reads::<Purged>(&doc, "Purged", &purged);
    reads::<Enrollment>(&doc, "Enrollment", &named("Enrollment"));
    reads::<Cluster>(&doc, "Cluster", &named("Cluster"));
    reads::<ClusterDetail>(&doc, "ClusterDetail", &named("ClusterDetail"));
    reads::<ClusterOrder>(&doc, "ClusterOrder", &named("ClusterOrder"));
    reads::<ClusterEnrollment>(&doc, "ClusterEnrollment", &named("ClusterEnrollment"));
    reads::<Uplink>(&doc, "Uplink", &named("Uplink"));
    reads::<Deploying>(
        &doc,
        "what a deployment answers",
        &answered("post", "/v1/apps/{id}/environments/{env}/deploy", "202"),
    );
    reads::<DeployHook>(
        &doc,
        "the address that deploys",
        &answered("put", "/v1/apps/{id}/environments/{env}/hook", "201"),
    );
    reads::<LogDestination>(&doc, "LogDestination", &named("LogDestination"));
    reads::<Download>(&doc, "Download", &named("Download"));
    reads::<Volumes>(&doc, "Volumes", &named("Volumes"));
    reads::<LogPlace>(&doc, "LogPlace", &named("LogPlace"));
    reads::<Restarting>(
        &doc,
        "what a restart answers",
        &answered("post", "/v1/apps/{id}/restart", "202"),
    );

    // Every route a method calls answers what the method reads.
    for (method, path, status, schema) in [
        ("get", "/health", "200", "Health"),
        ("get", "/v1/info", "200", "Info"),
        ("post", "/v1/auth/sign-in", "201", "SignedIn"),
        ("get", "/v1/me", "200", "Me"),
        ("post", "/v1/tokens", "201", "CreatedToken"),
        ("post", "/v1/apps", "201", "App"),
        ("get", "/v1/apps/{id}", "200", "AppDetail"),
        ("patch", "/v1/apps/{id}", "200", "App"),
        ("post", "/v1/apps/{id}/rollback", "202", "RollingBack"),
        (
            "post",
            "/v1/apps/{id}/environments/{env}/scale",
            "202",
            "Scale",
        ),
        ("post", "/v1/apps/{id}/domains", "201", "DomainChecked"),
        (
            "post",
            "/v1/apps/{id}/domains/{hostname}/verify",
            "200",
            "DomainChecked",
        ),
        ("get", "/v1/status", "200", "Status"),
        ("get", "/v1/updates", "200", "Updates"),
        ("get", "/v1/plugins", "200", "Plugins"),
        ("post", "/v1/plugins", "201", "Plugin"),
        ("post", "/v1/plugins/{name}/enable", "200", "Plugin"),
        ("post", "/v1/plugins/{name}/disable", "200", "Plugin"),
        ("post", "/v1/plugin-revocations", "201", "PluginRevocation"),
        ("post", "/v1/nodes", "201", "Enrollment"),
        ("post", "/v1/clusters", "201", "ClusterEnrollment"),
        ("get", "/v1/clusters/{cluster}", "200", "ClusterDetail"),
        (
            "post",
            "/v1/clusters/{cluster}/orders",
            "202",
            "ClusterOrder",
        ),
        (
            "delete",
            "/v1/clusters/{cluster}/orders/{order}",
            "200",
            "ClusterOrder",
        ),
        ("get", "/v1/uplink", "200", "Uplink"),
        (
            "post",
            "/v1/organizations/{org}/databases",
            "202",
            "ManagedDatabase",
        ),
        (
            "get",
            "/v1/organizations/{org}/databases/{database}",
            "200",
            "ManagedDatabase",
        ),
        (
            "put",
            "/v1/organizations/{org}/databases/{database}",
            "202",
            "ManagedDatabase",
        ),
        (
            "delete",
            "/v1/organizations/{org}/databases/{database}",
            "202",
            "ManagedDatabase",
        ),
        (
            "post",
            "/v1/organizations/{org}/databases/{database}/start",
            "202",
            "ManagedDatabase",
        ),
        (
            "post",
            "/v1/organizations/{org}/databases/{database}/stop",
            "202",
            "ManagedDatabase",
        ),
        (
            "post",
            "/v1/organizations/{org}/databases/{database}/restart",
            "202",
            "ManagedDatabase",
        ),
        (
            "post",
            "/v1/organizations/{org}/databases/{database}/retry",
            "202",
            "ManagedDatabase",
        ),
        (
            "post",
            "/v1/organizations/{org}/databases/{database}/password",
            "202",
            "ManagedDatabase",
        ),
        (
            "put",
            "/v1/organizations/{org}/databases/{database}/apps/{app}",
            "202",
            "ManagedDatabase",
        ),
        (
            "delete",
            "/v1/organizations/{org}/databases/{database}/apps/{app}",
            "202",
            "ManagedDatabase",
        ),
        (
            "get",
            "/v1/organizations/{org}/databases/{database}/usage",
            "200",
            "DatabaseUsage",
        ),
        ("get", "/v1/catalog", "200", "Catalog"),
        ("get", "/v1/catalog/{service}", "200", "CatalogEdition"),
        (
            "get",
            "/v1/organizations/{org}/installations/{installation}",
            "200",
            "WholeInstallation",
        ),
        (
            "post",
            "/v1/organizations/{org}/installations/{installation}/update",
            "202",
            "Installation",
        ),
        (
            "post",
            "/v1/organizations/{org}/installations/{installation}/rollback",
            "202",
            "Installation",
        ),
        (
            "post",
            "/v1/organizations/{org}/installations/{installation}/retry",
            "202",
            "Installation",
        ),
        ("get", "/v1/apps/{id}/triggers", "200", "Triggers"),
        (
            "get",
            "/v1/apps/{id}/executions/{execution}",
            "200",
            "WholeExecution",
        ),
        (
            "post",
            "/v1/apps/{id}/executions/{execution}",
            "200",
            "Execution",
        ),
        ("get", "/v1/quorum", "200", "Quorum"),
        (
            "post",
            "/v1/organizations/{org}/networks",
            "201",
            "PrivateNetwork",
        ),
        (
            "get",
            "/v1/organizations/{org}/networks/{network}",
            "200",
            "PrivateNetwork",
        ),
        (
            "put",
            "/v1/organizations/{org}/networks/{network}",
            "200",
            "PrivateNetwork",
        ),
        (
            "delete",
            "/v1/organizations/{org}/networks/{network}",
            "200",
            "PrivateNetwork",
        ),
        (
            "put",
            "/v1/organizations/{org}/networks/{network}/members/{machine}",
            "200",
            "PrivateNetwork",
        ),
        (
            "delete",
            "/v1/organizations/{org}/networks/{network}/members/{machine}",
            "200",
            "PrivateNetwork",
        ),
        ("post", "/v1/organizations/{org}/disks", "202", "Disk"),
        (
            "post",
            "/v1/organizations/{org}/copies/{copy}",
            "202",
            "Copy",
        ),
        (
            "post",
            "/v1/organizations/{org}/copies/{copy}/restore",
            "202",
            "Copy",
        ),
        ("get", "/v1/organizations/{org}/disks/{disk}", "200", "Disk"),
        ("put", "/v1/organizations/{org}/disks/{disk}", "202", "Disk"),
        (
            "delete",
            "/v1/organizations/{org}/disks/{disk}",
            "202",
            "Disk",
        ),
        (
            "post",
            "/v1/organizations/{org}/disks/{disk}/attach",
            "202",
            "Disk",
        ),
        (
            "post",
            "/v1/organizations/{org}/disks/{disk}/detach",
            "202",
            "Disk",
        ),
        (
            "post",
            "/v1/organizations/{org}/disks/{disk}/retry",
            "202",
            "Disk",
        ),
        (
            "post",
            "/v1/organizations/{org}/machines",
            "202",
            "VirtualMachine",
        ),
        (
            "get",
            "/v1/organizations/{org}/machines/{machine}",
            "200",
            "VirtualMachine",
        ),
        (
            "put",
            "/v1/organizations/{org}/machines/{machine}",
            "202",
            "VirtualMachine",
        ),
        (
            "delete",
            "/v1/organizations/{org}/machines/{machine}",
            "202",
            "VirtualMachine",
        ),
        (
            "post",
            "/v1/organizations/{org}/machines/{machine}/start",
            "202",
            "VirtualMachine",
        ),
        (
            "post",
            "/v1/organizations/{org}/machines/{machine}/stop",
            "202",
            "VirtualMachine",
        ),
        (
            "post",
            "/v1/organizations/{org}/machines/{machine}/restart",
            "202",
            "VirtualMachine",
        ),
        (
            "post",
            "/v1/organizations/{org}/machines/{machine}/retry",
            "202",
            "VirtualMachine",
        ),
        (
            "get",
            "/v1/organizations/{org}/machines/{machine}/usage",
            "200",
            "MachineUsage",
        ),
        (
            "get",
            "/v1/organizations/{org}/machines/{machine}/console",
            "200",
            "MachineConsole",
        ),
        (
            "get",
            "/v1/organizations/{org}/buckets/{bucket}",
            "200",
            "Bucket",
        ),
        ("post", "/v1/organizations/{org}/buckets", "201", "Bucket"),
        (
            "put",
            "/v1/organizations/{org}/buckets/{bucket}",
            "200",
            "Bucket",
        ),
        (
            "get",
            "/v1/organizations/{org}/buckets/{bucket}/objects",
            "200",
            "BucketListing",
        ),
        (
            "post",
            "/v1/organizations/{org}/buckets/{bucket}/links",
            "201",
            "ObjectLink",
        ),
        (
            "post",
            "/v1/organizations/{org}/object-keys",
            "201",
            "NewObjectKey",
        ),
        ("post", "/v1/quorum/servers", "201", "QuorumTicket"),
        ("delete", "/v1/nodes/{name}", "200", "Node"),
        ("get", "/v1/audit/collection", "200", "AuditCollection"),
        ("get", "/v1/apps/{id}/edge", "200", "AppEdge"),
        (
            "get",
            "/v1/apps/{id}/vulnerabilities",
            "200",
            "AppVulnerabilities",
        ),
        (
            "post",
            "/v1/apps/{id}/vulnerabilities/look",
            "200",
            "AppVulnerabilities",
        ),
        (
            "put",
            "/v1/apps/{id}/vulnerabilities/waivers/{advisory}",
            "200",
            "VulnerabilityWaiver",
        ),
        ("post", "/v1/service-accounts", "201", "ServiceAccount"),
        (
            "get",
            "/v1/service-accounts/{name}",
            "200",
            "ServiceAccount",
        ),
        (
            "patch",
            "/v1/service-accounts/{name}",
            "200",
            "ServiceAccount",
        ),
        (
            "post",
            "/v1/service-accounts/{name}/keys",
            "201",
            "CreatedToken",
        ),
        ("post", "/v1/service-accounts/{name}/trusts", "201", "Trust"),
        ("post", "/v1/auth/workload", "201", "Exchanged"),
        ("post", "/v1/keys/rotate", "200", "RotatedKey"),
        ("get", "/v1/consumption", "200", "Consumption"),
        ("get", "/v1/recommendations/{id}", "200", "Recommendation"),
        ("post", "/v1/recommendations/{id}", "202", "Recommendation"),
        ("post", "/v1/capacity/simulate", "200", "Simulated"),
        (
            "get",
            "/v1/apps/{id}/environments/{env}/estimate",
            "200",
            "Estimate",
        ),
        ("get", "/v1/billing/settings", "200", "BillingSettings"),
        ("put", "/v1/billing/settings", "200", "BillingSettings"),
        ("post", "/v1/billing/tariffs", "201", "Tariff"),
        ("put", "/v1/billing/plans/{plan}", "200", "Plan"),
        ("get", "/v1/billing/reconciliation", "200", "Reconciliation"),
        ("get", "/v1/organizations/{org}/billing", "200", "Billing"),
        ("get", "/v1/organizations/{org}/bill", "200", "Bill"),
        ("put", "/v1/organizations/{org}/plan", "200", "Billing"),
        ("put", "/v1/organizations/{org}/discount", "200", "Billing"),
        ("put", "/v1/organizations/{org}/budget", "200", "Billing"),
        ("post", "/v1/organizations/{org}/credits", "201", "Credit"),
        (
            "get",
            "/v1/organizations/{org}/consumption",
            "200",
            "Consumption",
        ),
        ("put", "/v1/access-rules/{name}", "200", "AccessRule"),
        ("post", "/v1/regions/{region}/drain", "200", "Region"),
        ("post", "/v1/regions/{region}/reintegrate", "200", "Region"),
        ("post", "/v1/nodes/{name}/drain", "200", "Node"),
        ("post", "/v1/nodes/{name}/reintegrate", "200", "Node"),
        ("put", "/v1/nodes/{name}/labels", "200", "Node"),
    ] {
        assert_eq!(
            answered(method, path, status)["$ref"],
            format!("#/components/schemas/{schema}"),
            "{method} {path}"
        );
    }
    for (path, schema) in [
        ("/v1/tokens", "Token"),
        ("/v1/apps", "App"),
        ("/v1/apps/{id}/environments", "EnvironmentDetail"),
        ("/v1/apps/{id}/deployments", "Deployment"),
        ("/v1/apps/{id}/releases", "ReleaseSummary"),
        ("/v1/apps/{id}/executions", "Execution"),
        ("/v1/apps/{id}/logs", "LogLine"),
        ("/v1/apps/{id}/logs/follow", "LogLine"),
        ("/v1/apps/{id}/domains", "Domain"),
        ("/v1/incidents", "Incident"),
        ("/v1/nodes", "Node"),
        ("/v1/regions", "Region"),
        ("/v1/edges", "Edge"),
        ("/v1/service-accounts", "ServiceAccount"),
        ("/v1/keys", "ServerKey"),
        ("/v1/vulnerabilities", "VulnerabilityCount"),
        ("/v1/compliance", "ComplianceRule"),
        ("/v1/anomalies", "Anomaly"),
        ("/v1/security-incidents", "SecurityIncident"),
        ("/v1/audit", "AuditEntry"),
        ("/v1/audit/regions", "CollectedEntry"),
        ("/v1/access-rules", "AccessRule"),
        ("/v1/billing/tariffs", "Tariff"),
        ("/v1/recommendations", "Recommendation"),
        ("/v1/apps/{id}/environments/{env}/forecast", "Outlook"),
        ("/v1/billing/plans", "Plan"),
        ("/v1/billing/invoices", "Invoice"),
        ("/v1/organizations/{org}/bills", "BillMonth"),
        ("/v1/organizations/{org}/machines", "VirtualMachine"),
        (
            "/v1/organizations/{org}/machines/{machine}/snapshots",
            "MachineSnapshot",
        ),
        ("/v1/organizations/{org}/buckets", "Bucket"),
        ("/v1/organizations/{org}/object-keys", "ObjectKey"),
        ("/v1/organizations/{org}/networks", "PrivateNetwork"),
        ("/v1/organizations/{org}/disks", "Disk"),
        ("/v1/organizations/{org}/copies", "Copy"),
        ("/v1/organizations/{org}/databases", "ManagedDatabase"),
        ("/v1/database-engines", "DatabaseEngine"),
        ("/v1/organizations/{org}/installations", "Installation"),
        ("/v1/plugin-offers", "PluginOffer"),
        (
            "/v1/organizations/{org}/disks/{disk}/snapshots",
            "MachineSnapshot",
        ),
        ("/v1/machine-images", "MachineImage"),
        ("/v1/machine-hosts", "MachineHost"),
        ("/v1/clusters", "Cluster"),
    ] {
        assert_eq!(
            answered("get", path, "200")["items"]["$ref"],
            format!("#/components/schemas/{schema}"),
            "get {path}"
        );
    }

    assert_eq!(
        answered("post", "/v1/apps/{id}/executions", "202")["items"]["$ref"],
        "#/components/schemas/Execution"
    );

    // What the SDK sends holds nothing the API would refuse.
    let accepted = |method: &str, path: &str| -> Vec<String> {
        doc["paths"][path][method]["requestBody"]["content"]["application/json"]["schema"]
            ["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{method} {path} takes a body"))
            .keys()
            .cloned()
            .collect()
    };
    let sent =
        |value: Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
    let new = NewApp {
        name: "shop".into(),
        repository: Some("me/shop".into()),
        branch: Some("main".into()),
        auto_deploy: Some(true),
        organization: Some("org".into()),
        project: Some("web".into()),
        image: Some(crate::models::AppImage::default()),
    };
    let known = accepted("post", "/v1/apps");
    assert!(
        sent(serde_json::to_value(&new).unwrap())
            .iter()
            .all(|k| known.contains(k))
    );
    assert_eq!(
        serde_json::to_value(NewApp::named("shop")).unwrap(),
        json!({ "name": "shop" }),
        "what is not said is not sent"
    );
    let change = AppChange {
        name: Some("store".into()),
        branch: Some("main".into()),
        auto_deploy: Some(false),
        mode: Some("container".into()),
    };
    let known = accepted("patch", "/v1/apps/{id}");
    assert!(
        sent(serde_json::to_value(&change).unwrap())
            .iter()
            .all(|k| known.contains(k))
    );
    assert_eq!(
        serde_json::to_value(AppChange::default()).unwrap(),
        json!({})
    );
    let known = accepted("put", "/v1/access-rules/{name}");
    let every = AccessAsked {
        on: Some(Thing::default()),
        hours: Some(Hours::default()),
        session_minutes: Some(5),
        ..AccessAsked::default()
    };
    for key in sent(serde_json::to_value(&every).unwrap()) {
        assert!(known.contains(&key), "a rule takes {key}");
    }
    let scale = Scale {
        instances: Some(2),
        memory_mib: Some(256),
        cpu_millis: Some(500),
    };
    let known = accepted("post", "/v1/apps/{id}/environments/{env}/scale");
    assert!(
        sent(serde_json::to_value(scale).unwrap())
            .iter()
            .all(|k| known.contains(k))
    );
    for (method, path, keys) in [
        (
            "post",
            "/v1/auth/sign-in",
            vec!["email", "password", "code"],
        ),
        (
            "post",
            "/v1/tokens",
            vec!["name", "valid_for_days", "role", "on"],
        ),
        (
            "post",
            "/v1/service-accounts",
            vec!["name", "description", "role"],
        ),
        (
            "patch",
            "/v1/service-accounts/{name}",
            vec!["description", "role", "disabled"],
        ),
        (
            "post",
            "/v1/service-accounts/{name}/keys",
            vec!["name", "valid_for_days", "role", "on"],
        ),
        (
            "post",
            "/v1/service-accounts/{name}/trusts",
            vec!["issuer", "subject", "audience"],
        ),
        (
            "post",
            "/v1/auth/workload",
            vec!["service_account", "token"],
        ),
        (
            "post",
            "/v1/apps/{id}/environments/{env}/deploy",
            vec!["commit"],
        ),
        ("post", "/v1/apps/{id}/rollback", vec!["version", "force"]),
        (
            "post",
            "/v1/apps/{id}/domains",
            vec!["hostname", "environment"],
        ),
        ("post", "/v1/apps/{id}/executions/{execution}", vec!["do"]),
        (
            "post",
            "/v1/apps/{id}/executions",
            vec![
                "path",
                "queue",
                "workflow",
                "event",
                "payload",
                "content_type",
                "delay_secs",
                "key",
                "attempts",
                "timeout_secs",
                "backoff_secs",
            ],
        ),
        ("post", "/v1/nodes", vec!["name"]),
        (
            "post",
            "/v1/plugins",
            vec!["digest", "permissions", "older"],
        ),
        ("post", "/v1/plugin-revocations", vec!["what", "reason"]),
        ("put", "/v1/nodes/{name}/labels", vec!["labels"]),
    ] {
        let known = accepted(method, path);
        for key in keys {
            assert!(
                known.iter().any(|k| k == key),
                "{method} {path} takes {key}"
            );
        }
    }
    // And every query it writes is one the route reads.
    for (path, names) in [
        (
            "/v1/apps/{id}/logs",
            vec!["q", "instance", "since", "until", "after", "limit"],
        ),
        ("/v1/apps/{id}/logs/follow", vec!["after", "wait"]),
        (
            "/v1/apps/{id}/executions",
            vec!["state", "source", "name", "before", "limit"],
        ),
        ("/v1/apps/{id}/deployments", vec!["limit"]),
        ("/v1/apps/{id}/releases", vec!["limit"]),
        ("/v1/apps/{id}/metrics", vec!["window"]),
        ("/v1/apps/{id}/traffic", vec!["window"]),
        ("/v1/apps/{id}/usage", vec!["days"]),
        ("/v1/metrics", vec!["window"]),
        ("/v1/incidents", vec!["app", "open", "limit"]),
        ("/v1/report", vec!["days", "format", "section"]),
    ] {
        let read: Vec<&str> = doc["paths"][path]["get"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["in"] == "query")
            .filter_map(|p| p["name"].as_str())
            .collect();
        for name in names {
            assert!(read.contains(&name), "get {path} reads {name}");
        }
    }
    assert!(
        doc["paths"]["/v1/apps/{id}"]["delete"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "confirm")
    );
}
