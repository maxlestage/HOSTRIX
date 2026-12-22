use std::sync::Arc;

use hostrix_contracts::model::{Artifact, ExecutionMode};
use hostrix_core::ErrorKind;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::BuildId;
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions, migrations};
use hostrix_release::Origin;

use super::*;

/// An application with releases v1 (made before configurations were
/// frozen), v2, v3, v4; `current` runs.
async fn releases(current: usize) -> (tempfile::TempDir, Stores, EnvironmentId, Vec<Release>) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let app = stores.apps().create(NewApp::new("api")).await.unwrap().id;
    let environment = stores.environments().production(app).await.unwrap().id;
    let manifest = tempfile::tempdir().unwrap();
    std::fs::write(
        manifest.path().join("hostrix.toml"),
        "[app]\nstack = \"go\"\n[run]\ncommand = \"./server\"\n",
    )
    .unwrap();
    let plan = hostrix_manifest::plan_for(manifest.path()).unwrap();
    let mut made = Vec::new();
    for n in 1..=4 {
        let commit = n.to_string().repeat(40);
        let build = stores.builds().create(app, &commit).await.unwrap();
        stores.builds().start(build.id).await.unwrap();
        let artifact = Artifact {
            build: build.id,
            location: "/a".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("./server".into()),
        };
        stores
            .builds()
            .finish(build.id, Ok(&artifact))
            .await
            .unwrap();
        let config = if n == 1 {
            serde_json::json!({ "start": "./server" })
        } else {
            let origin = Origin {
                commit,
                branch: None,
                mode_decided_by: "server".into(),
                mode_reasons: vec![],
            };
            ReleaseConfig::freeze(&plan, artifact, origin, vec![]).to_value()
        };
        made.push(
            stores
                .releases()
                .create(environment, build.id, &config)
                .await
                .unwrap(),
        );
    }
    if current > 0 {
        stores
            .environments()
            .set_current_release(environment, made[current - 1].id)
            .await
            .unwrap();
    }
    let _ = BuildId::new();
    (dir, stores, environment, made)
}

#[tokio::test]
async fn the_release_before_the_current_one() {
    let (_dir, stores, environment, made) = releases(4).await;
    let (release, config) = target(&stores, environment, None, false).await.unwrap();
    assert_eq!(release.id, made[2].id);
    assert_eq!(config.commit, "3".repeat(40));
}

#[tokio::test]
async fn a_version_given() {
    let (_dir, stores, environment, made) = releases(4).await;
    let (release, _) = target(&stores, environment, Some(2), false).await.unwrap();
    assert_eq!(release.id, made[1].id);
    // Forward again, after going back.
    let (_dir, stores, environment, made) = releases(2).await;
    assert_eq!(
        target(&stores, environment, Some(4), false)
            .await
            .unwrap()
            .0
            .id,
        made[3].id
    );
}

#[tokio::test]
async fn what_cannot_be_gone_back_to() {
    let (_dir, stores, environment, _) = releases(4).await;
    let error = target(&stores, environment, Some(4), false)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict, "the one running");
    assert_eq!(
        target(&stores, environment, Some(9), false)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    let error = target(&stores, environment, Some(1), false)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("cannot be started again"),
        "{error}"
    );

    let (_dir, stores, environment, _) = releases(2).await;
    let error = target(&stores, environment, None, false).await.unwrap_err();
    assert!(
        error.to_string().contains("no earlier release"),
        "v1 has no frozen configuration: {error}"
    );

    let (_dir, stores, environment, _) = releases(0).await;
    let error = target(&stores, environment, None, false).await.unwrap_err();
    assert!(error.to_string().contains("nothing runs yet"), "{error}");
}

/// Records that `release` went live (or failed to).
async fn deployed(stores: &Stores, environment: EnvironmentId, release: &Release, ok: bool) {
    let config = ReleaseConfig::parse(&release.config).ok();
    let commit = config.map_or("1".repeat(40), |c| c.commit);
    let d = stores
        .deployments()
        .create(
            environment,
            &commit,
            hostrix_database::models::Trigger::Push,
            None,
        )
        .await
        .unwrap();
    let (status, error) = if ok {
        (RunStatus::Succeeded, None)
    } else {
        (RunStatus::Failed, Some("unhealthy"))
    };
    stores
        .deployments()
        .finish(d.id, status, Some(release.id), error)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_last_healthy_release_went_live_and_is_older() {
    let (_dir, stores, environment, made) = releases(4).await;
    // v1 is too old to start again; v2 went live; v3 failed its checks.
    deployed(&stores, environment, &made[0], true).await;
    deployed(&stores, environment, &made[1], true).await;
    deployed(&stores, environment, &made[2], false).await;
    deployed(&stores, environment, &made[3], true).await;
    let (release, config) = last_healthy(&stores, environment).await.unwrap();
    assert_eq!(release.id, made[1].id, "v3 never went live");
    assert_eq!(config.commit, "2".repeat(40));

    // From v2, nothing healthy is older (v1 cannot start again exactly).
    stores
        .environments()
        .set_current_release(environment, made[1].id)
        .await
        .unwrap();
    let error = last_healthy(&stores, environment).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(error.to_string().contains("nothing healthy"), "{error}");

    // Nothing runs: nothing to go back from.
    let (_dir, stores, environment, _) = releases(0).await;
    assert_eq!(
        last_healthy(&stores, environment).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
}
