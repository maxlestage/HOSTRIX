use std::sync::Arc;

use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId, InstanceId, ReleaseId};
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{Database, DatabaseOptions, migrations};

use super::*;

fn plan(manifest: &str) -> Plan {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("hostrix.toml"), manifest).unwrap();
    hostrix_manifest::plan_for(dir.path()).unwrap()
}

const MANIFEST: &str = "[app]\nstack = \"go\"\n[build]\ncommand = \"go build -o server .\"\n[run]\ncommand = \"./server\"\nmemory_mib = 256\n[env]\nRUST_LOG = \"info\"\n[health]\npath = \"/up\"\n";

fn artifact(build: BuildId) -> Artifact {
    Artifact {
        build,
        location: "/var/lib/hostrix/artifacts/a/files".into(),
        sha256: "a".repeat(64),
        mode: ExecutionMode::Native,
        start_command: Some("./server".into()),
    }
}

fn origin(commit: &str) -> Origin {
    Origin {
        commit: commit.into(),
        branch: Some("main".into()),
        mode_decided_by: "server".into(),
        mode_reasons: vec!["go 1.25.3 is on the server".into()],
    }
}

#[test]
fn a_framework_is_told_that_it_serves_the_public() {
    let env = |manifest: &str| {
        ReleaseConfig::freeze(
            &plan(manifest),
            artifact(BuildId::new()),
            origin(&"1".repeat(40)),
            Vec::new(),
        )
        .env
    };
    let app = |stack: &str, env: &str| {
        format!("[app]\nstack = \"{stack}\"\n[run]\ncommand = \"x\"\n[env]\n{env}")
    };
    assert_eq!(env(&app("node", ""))["NODE_ENV"], "production");
    assert_eq!(env(&app("ruby", ""))["RAILS_ENV"], "production");
    assert!(env(&app("go", "")).is_empty());
    // The proxy is to be believed: beside a container, it is not 127.0.0.1.
    assert_eq!(
        env(&app("java", ""))["SERVER_FORWARD_HEADERS_STRATEGY"],
        "native"
    );
    assert!(env(&app("python", "")).is_empty());
    let contained = env(&app("python", "").replace("[run]", "mode = \"container\"\n[run]"));
    assert_eq!(contained["FORWARDED_ALLOW_IPS"], "*");
    let own = env(&app("node", "NODE_ENV = \"staging\"\n"));
    assert_eq!(own["NODE_ENV"], "staging", "what the project says wins");
}

#[test]
fn a_frozen_configuration_is_read_back_the_same() {
    let config = ReleaseConfig::freeze(
        &plan(MANIFEST),
        artifact(BuildId::new()),
        origin(&"1".repeat(40)),
        vec!["DATABASE_URL".into(), "API_KEY".into(), "API_KEY".into()],
    );
    assert_eq!(config.schema, SCHEMA);
    assert_eq!(config.mode, ExecutionMode::Native);
    assert_eq!(config.limits.memory_mib, Some(256));
    assert_eq!(config.secrets, ["API_KEY", "DATABASE_URL"], "sorted, once");
    let text = config.to_value().to_string();
    let back = ReleaseConfig::parse(&text).unwrap();
    assert_eq!(back, config);
    assert_eq!(back.digest(), config.digest());
    assert_eq!(config.digest().len(), 64);
    // That of what is kept, which a later version of HOSTRIX does not change.
    assert_eq!(config.digest(), digest_of(&text));
    assert!(
        text.contains("\"mode_decided_by\":\"server\""),
        "read by GET /v1/apps/:id/mode"
    );

    assert!(
        ReleaseConfig::parse("{\"mode\":\"native\"}")
            .unwrap_err()
            .to_string()
            .contains("before")
    );
    let future = text.replace("\"schema\":1", "\"schema\":9");
    assert!(
        ReleaseConfig::parse(&future)
            .unwrap_err()
            .to_string()
            .contains("shape 9")
    );
    assert!(ReleaseConfig::parse("not json").is_err());
}

#[test]
fn the_release_starts_exactly_as_it_was_frozen() {
    let config = ReleaseConfig::freeze(
        &plan(MANIFEST),
        artifact(BuildId::new()),
        origin(&"1".repeat(40)),
        vec!["API_KEY".into()],
    );
    let (app, release, instance) = (AppId::new(), ReleaseId::new(), InstanceId::new());
    let secrets = BTreeMap::from([
        ("API_KEY".to_owned(), "s3cr3t".to_owned()),
        ("OTHER".to_owned(), "x".to_owned()),
    ]);
    let spec = config
        .spec(app, release, 4, instance, 41500, &secrets)
        .unwrap();
    assert_eq!(spec.port, 41500);
    assert_eq!(spec.env["RUST_LOG"], "info");
    assert_eq!(spec.env["API_KEY"], "s3cr3t");
    assert_eq!(spec.env["HOSTRIX_RELEASE"], "v4");
    assert!(!spec.env.contains_key("OTHER"), "only the secrets it names");
    assert_eq!(spec.artifact, config.artifact);
    assert_eq!(spec.limits.memory_mib, Some(256));
    let error = config
        .spec(app, release, 4, instance, 41500, &BTreeMap::new())
        .unwrap_err();
    assert!(
        error.to_string().contains("API_KEY"),
        "a missing secret is said: {error}"
    );
}

#[test]
fn the_difference_between_two_releases_is_said() {
    let before = ReleaseConfig::freeze(
        &plan(MANIFEST),
        artifact(BuildId::new()),
        origin(&"1".repeat(40)),
        vec![],
    );
    let changed = MANIFEST
        .replace("RUST_LOG = \"info\"", "RUST_LOG = \"debug\"\nNEW = \"1\"")
        .replace("memory_mib = 256", "memory_mib = 512");
    let after = ReleaseConfig::freeze(
        &plan(&changed),
        artifact(BuildId::new()),
        origin(&"2".repeat(40)),
        vec![],
    );
    let changes = after.diff(&before);
    let fields: Vec<&str> = changes.iter().map(|c| c.field.as_str()).collect();
    assert_eq!(
        fields,
        ["commit", "env.NEW", "env.RUST_LOG", "limits.memory_mib"],
        "{changes:?}"
    );
    let log = changes.iter().find(|c| c.field == "env.RUST_LOG").unwrap();
    assert_eq!(
        (log.before.as_deref(), log.after.as_deref()),
        (Some("info"), Some("debug"))
    );
    let new = changes.iter().find(|c| c.field == "env.NEW").unwrap();
    assert_eq!(new.before, None);
    assert!(before.diff(&before).is_empty());
}

#[tokio::test]
async fn the_history_marks_the_current_release() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let app = stores.apps().create(NewApp::new("api")).await.unwrap().id;
    let environment = stores.environments().production(app).await.unwrap();
    let mut releases = Vec::new();
    for (n, legacy) in [(1, true), (2, false), (3, false)] {
        let commit = n.to_string().repeat(40);
        let build = stores.builds().create(app, &commit).await.unwrap();
        stores.builds().start(build.id).await.unwrap();
        stores
            .builds()
            .finish(build.id, Ok(&artifact(build.id)))
            .await
            .unwrap();
        let config = if legacy {
            serde_json::json!({ "start": "./server" })
        } else {
            ReleaseConfig::freeze(&plan(MANIFEST), artifact(build.id), origin(&commit), vec![])
                .to_value()
        };
        releases.push(
            stores
                .releases()
                .create(environment.id, build.id, &config)
                .await
                .unwrap(),
        );
    }
    stores
        .environments()
        .set_current_release(environment.id, releases[1].id)
        .await
        .unwrap();

    let listed = history(&stores, environment.id, 10).await.unwrap();
    assert_eq!(
        listed.iter().map(|r| r.version).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert_eq!(
        listed.iter().map(|r| r.current).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert!(listed[0].config.is_some() && listed[0].digest.is_some());
    assert!(
        listed[2].config.is_none(),
        "made before configurations were frozen"
    );
    assert_eq!(history(&stores, environment.id, 1).await.unwrap().len(), 1);
}

#[test]
fn the_routing_and_strategy_are_frozen_and_older_releases_still_read() {
    use hostrix_contracts::model::{Balance, Strategy};

    let manifest = format!(
        "{MANIFEST}[deploy]\nstrategy = \"blue_green\"\n[routing]\nbalance = \"least_connections\"\nsticky = true\n[edge]\ncache = true\nnodes = true\n[placement]\ncountries = [\"FR\"]\n"
    );
    let config = ReleaseConfig::freeze(
        &plan(&manifest),
        artifact(BuildId::new()),
        origin(&"1".repeat(40)),
        Vec::new(),
    );
    assert_eq!(config.strategy, Strategy::BlueGreen);
    assert_eq!(config.routing.balance, Balance::LeastConnections);
    assert!(config.routing.sticky);
    assert!(config.edge.cache && config.edge.nodes);
    // Its data stays in its countries, at the edges too.
    assert_eq!(config.edge.countries, ["FR"]);
    // A release frozen before these existed: the defaults.
    let mut older = config.to_value();
    let object = older.as_object_mut().unwrap();
    object.remove("strategy");
    object.remove("routing");
    object.remove("edge");
    let back = ReleaseConfig::parse(&older.to_string()).unwrap();
    assert_eq!(back.strategy, Strategy::ZeroDowntime);
    assert_eq!(back.routing, Default::default());
    assert!(back.edge.is_empty());
}
