use std::sync::Arc;

use super::*;
use crate::DatabaseOptions;
use hostrix_core::clock::ManualClock;

const COMMIT: &str = "0123456789abcdef0123456789ABCDEF01234567";

pub(super) async fn stores() -> (tempfile::TempDir, ManualClock, Stores) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    crate::migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    (dir, clock, stores)
}

fn artifact(build: BuildId) -> Artifact {
    Artifact {
        build,
        location: "/var/lib/hostrix/artifacts/x".into(),
        sha256: "ab".repeat(32),
        mode: ExecutionMode::Native,
        start_command: Some("./server".into()),
    }
}

#[test]
fn names_hosts_commits_and_emails_are_checked() {
    for good in ["shop", "a", "my-app-2", &"a".repeat(40)] {
        assert!(check_app_name(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "Shop",
        "-shop",
        "shop-",
        "sh op",
        "shop_1",
        &"a".repeat(41),
    ] {
        assert!(check_app_name(bad).is_err(), "{bad}");
    }
    assert!(check_repository("acme/shop.rs").is_ok());
    for bad in ["acme", "/shop", "acme/", "acme/..", "a/b/c", "acme/sh op"] {
        assert!(check_repository(bad).is_err(), "{bad}");
    }
    assert_eq!(
        normalize_hostname("Shop.Example.COM.").unwrap(),
        "shop.example.com"
    );
    for bad in [
        "localhost",
        "-a.com",
        "a..com",
        "a_b.com",
        "shop.example.com/x",
    ] {
        assert!(normalize_hostname(bad).is_err(), "{bad}");
    }
    assert_eq!(normalize_commit(COMMIT).unwrap(), COMMIT.to_lowercase());
    assert!(normalize_commit("abc123").is_err());
    assert_eq!(
        normalize_email(" Max@Example.com ").unwrap(),
        "max@example.com"
    );
    for bad in ["max", "max@local", "@example.com", "m ax@example.com"] {
        assert!(normalize_email(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn an_app_comes_with_its_production_environment() {
    let (_dir, _clock, s) = stores().await;
    let app = s
        .apps()
        .create(NewApp::new("shop").repository("acme/shop"))
        .await
        .unwrap();
    assert_eq!(s.apps().by_name("shop").await.unwrap(), app);
    assert_eq!(s.apps().get(app.id).await.unwrap().branch, "main");
    let envs = s.environments().of_app(app.id).await.unwrap();
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0].name, "production");
    assert_eq!(
        s.apps().by_repository("acme/shop").await.unwrap(),
        std::slice::from_ref(&app)
    );

    let dup = s.apps().create(NewApp::new("shop")).await.unwrap_err();
    assert_eq!(dup.kind(), ErrorKind::Conflict);
    // The failed creation left no environment behind.
    assert_eq!(s.apps().list().await.unwrap().len(), 1);
    let bad = s.apps().create(NewApp::new("Shop")).await.unwrap_err();
    assert_eq!(bad.kind(), ErrorKind::InvalidInput);
    let bad = s
        .apps()
        .create(NewApp::new("blog").repository("nope"))
        .await
        .unwrap_err();
    assert_eq!(bad.kind(), ErrorKind::InvalidInput);
    let missing = s.apps().by_name("blog").await.unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn apps_are_listed_updated_and_deleted() {
    let (_dir, clock, s) = stores().await;
    let blog = s.apps().create(NewApp::new("blog")).await.unwrap();
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap();
    let names: Vec<_> = s
        .apps()
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.name)
        .collect();
    assert_eq!(names, ["blog", "shop"]);

    clock.advance(std::time::Duration::from_secs(300));
    let mut renamed = shop.clone();
    renamed.name = "store".into();
    renamed.stack = Some(Stack::Rust);
    let renamed = s.apps().update(renamed).await.unwrap();
    assert!(renamed.updated_at > shop.updated_at);
    assert_eq!(
        s.apps().by_name("store").await.unwrap().stack,
        Some(Stack::Rust)
    );
    let mut taken = renamed.clone();
    taken.name = "blog".into();
    assert_eq!(
        s.apps().update(taken).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );

    let env = s.environments().production(blog.id).await.unwrap();
    s.domains().add(env.id, "blog.example.com").await.unwrap();
    s.apps().delete(blog.id).await.unwrap();
    assert_eq!(
        s.apps().get(blog.id).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert!(s.environments().of_app(blog.id).await.unwrap().is_empty());
    assert!(s.domains().of_app(blog.id).await.unwrap().is_empty());
    assert_eq!(
        s.apps().delete(blog.id).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn environments_are_named_once_per_app() {
    let (_dir, _clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let staging = s.environments().create(app.id, "staging").await.unwrap();
    assert_eq!(
        s.environments().named(app.id, "staging").await.unwrap(),
        staging
    );
    let dup = s
        .environments()
        .create(app.id, "staging")
        .await
        .unwrap_err();
    assert_eq!(dup.kind(), ErrorKind::Conflict);
    let bad = s
        .environments()
        .create(app.id, "Pre prod")
        .await
        .unwrap_err();
    assert_eq!(bad.kind(), ErrorKind::InvalidInput);
    let orphan = s
        .environments()
        .create(AppId::new(), "staging")
        .await
        .unwrap_err();
    assert_eq!(orphan.kind(), ErrorKind::NotFound);
    let names: Vec<_> = s
        .environments()
        .of_app(app.id)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["production", "staging"]);
}

#[tokio::test]
async fn a_deployment_goes_from_build_to_release() {
    let (_dir, clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let env = s.environments().production(app.id).await.unwrap();

    let d = s
        .deployments()
        .create(env.id, COMMIT, Trigger::Push, None)
        .await
        .unwrap();
    assert_eq!((d.status, d.step, d.app), (RunStatus::Queued, 0, app.id));
    assert_eq!(d.commit, COMMIT.to_lowercase());
    assert_eq!(
        s.deployments().unfinished().await.unwrap(),
        std::slice::from_ref(&d)
    );

    let build = s.builds().create(app.id, COMMIT).await.unwrap();
    s.deployments().set_build(d.id, build.id).await.unwrap();
    let running = s.deployments().step(d.id, 7).await.unwrap();
    assert_eq!((running.status, running.step), (RunStatus::Running, 7));
    assert_eq!(
        s.deployments().step(d.id, 20).await.unwrap_err().kind(),
        ErrorKind::InvalidInput
    );

    // No release from a build that did not succeed.
    let config = serde_json::json!({ "port": 8080 });
    let early = s
        .releases()
        .create(env.id, build.id, &config)
        .await
        .unwrap_err();
    assert_eq!(early.kind(), ErrorKind::Conflict);

    let started = s.builds().start(build.id).await.unwrap();
    assert_eq!(started.status, RunStatus::Running);
    assert_eq!(
        s.builds().start(build.id).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    clock.advance(std::time::Duration::from_secs(90));
    let built = s
        .builds()
        .finish(build.id, Ok(&artifact(build.id)))
        .await
        .unwrap();
    assert_eq!(built.status, RunStatus::Succeeded);
    assert_eq!(
        built.artifact_sha256.as_deref(),
        Some("ab".repeat(32).as_str())
    );
    assert!(built.finished_at > built.started_at);
    assert_eq!(
        s.builds()
            .succeeded_for(app.id, COMMIT)
            .await
            .unwrap()
            .map(|b| b.id),
        Some(build.id)
    );

    let v1 = s
        .releases()
        .create(env.id, build.id, &config)
        .await
        .unwrap();
    let v2 = s
        .releases()
        .create(env.id, build.id, &config)
        .await
        .unwrap();
    assert_eq!((v1.version, v2.version), (1, 2));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&v1.config).unwrap(),
        config
    );
    let staging = s.environments().create(app.id, "staging").await.unwrap();
    let other = s
        .releases()
        .create(staging.id, build.id, &config)
        .await
        .unwrap();
    assert_eq!(other.version, 1, "numbered per environment");
    let versions: Vec<_> = s
        .releases()
        .of_environment(env.id, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.version)
        .collect();
    assert_eq!(versions, [2, 1]);

    s.environments()
        .set_current_release(env.id, v2.id)
        .await
        .unwrap();
    assert_eq!(
        s.environments().get(env.id).await.unwrap().current_release,
        Some(v2.id)
    );
    let done = s
        .deployments()
        .finish(d.id, RunStatus::Succeeded, Some(v2.id), None)
        .await
        .unwrap();
    assert_eq!(
        (done.status, done.release, done.build),
        (RunStatus::Succeeded, Some(v2.id), Some(build.id))
    );
    assert!(done.finished_at.is_some());
    let again = s
        .deployments()
        .finish(d.id, RunStatus::Failed, None, Some("x"))
        .await;
    assert_eq!(again.unwrap_err().kind(), ErrorKind::Conflict);
    assert!(s.deployments().unfinished().await.unwrap().is_empty());
}

#[tokio::test]
async fn failed_builds_and_recent_deployments() {
    let (_dir, clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let env = s.environments().production(app.id).await.unwrap();
    let build = s.builds().create(app.id, COMMIT).await.unwrap();
    let failed = s
        .builds()
        .finish(build.id, Err("cargo: error[E0308]"))
        .await
        .unwrap();
    assert_eq!(
        (failed.status, failed.error.as_deref()),
        (RunStatus::Failed, Some("cargo: error[E0308]"))
    );
    assert!(
        s.builds()
            .succeeded_for(app.id, COMMIT)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        s.builds().create(app.id, "main").await.unwrap_err().kind(),
        ErrorKind::InvalidInput
    );

    let mut ids = Vec::new();
    for _ in 0..4 {
        clock.advance(std::time::Duration::from_secs(1));
        let d = s
            .deployments()
            .create(env.id, COMMIT, Trigger::Manual, None)
            .await
            .unwrap();
        ids.push(d.id);
    }
    let recent: Vec<_> = s
        .deployments()
        .recent(app.id, 3)
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(recent, [ids[3], ids[2], ids[1]]);
    let cancelled = s
        .deployments()
        .finish(ids[0], RunStatus::Cancelled, None, None)
        .await
        .unwrap();
    assert_eq!(cancelled.status, RunStatus::Cancelled);
    let not_an_end = s
        .deployments()
        .finish(ids[1], RunStatus::Running, None, None)
        .await;
    assert_eq!(not_an_end.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert_eq!(s.deployments().unfinished().await.unwrap().len(), 3);
}

#[tokio::test]
async fn domains_are_unique_and_case_insensitive() {
    let (_dir, clock, s) = stores().await;
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap();
    let blog = s.apps().create(NewApp::new("blog")).await.unwrap();
    let shop_env = s.environments().production(shop.id).await.unwrap();
    let blog_env = s.environments().production(blog.id).await.unwrap();

    let d = s
        .domains()
        .add(shop_env.id, "Shop.Example.com")
        .await
        .unwrap();
    assert_eq!(
        (d.hostname.as_str(), d.verified, d.tls),
        ("shop.example.com", false, TlsStatus::None)
    );
    let taken = s
        .domains()
        .add(blog_env.id, "SHOP.example.com")
        .await
        .unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::Conflict);
    assert_eq!(
        s.domains()
            .by_hostname("shop.EXAMPLE.com")
            .await
            .unwrap()
            .id,
        d.id
    );

    let expires = clock.now() + chrono::Duration::days(90);
    let active = s
        .domains()
        .set_status(d.id, true, TlsStatus::Active, Some(expires))
        .await
        .unwrap();
    assert_eq!(
        (active.verified, active.tls, active.tls_expires_at),
        (true, TlsStatus::Active, Some(expires))
    );
    assert_eq!(s.domains().of_app(shop.id).await.unwrap(), [active]);

    s.domains().remove(d.id).await.unwrap();
    assert_eq!(
        s.domains().remove(d.id).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    s.domains()
        .add(blog_env.id, "shop.example.com")
        .await
        .unwrap();
}

#[tokio::test]
async fn users_by_email_and_the_last_owner_is_kept() {
    let (_dir, _clock, s) = stores().await;
    let hash = || "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".to_string();
    let max = s
        .users()
        .create("Max@Example.com", " Max ", Role::Owner, hash())
        .await
        .unwrap();
    assert_eq!(
        (max.email.as_str(), max.name.as_str()),
        ("max@example.com", "Max")
    );
    assert_eq!(
        s.users().by_email("MAX@example.COM").await.unwrap().id,
        max.id
    );
    let dup = s
        .users()
        .create("max@example.com", "Other", Role::Viewer, hash())
        .await
        .unwrap_err();
    assert_eq!(dup.kind(), ErrorKind::Conflict);
    let plain = s
        .users()
        .create("eve@example.com", "Eve", Role::Viewer, "hunter2".into())
        .await;
    assert_eq!(plain.unwrap_err().kind(), ErrorKind::InvalidInput);

    let mut demoted = max.clone();
    demoted.role = Role::Admin;
    assert_eq!(
        s.users().update(demoted.clone()).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    let mut disabled = max.clone();
    disabled.disabled = true;
    assert_eq!(
        s.users().update(disabled).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );

    s.users()
        .create("ana@example.com", "Ana", Role::Owner, hash())
        .await
        .unwrap();
    assert_eq!(s.users().active_owners().await.unwrap(), 2);
    assert_eq!(s.users().update(demoted).await.unwrap().role, Role::Admin);
    assert_eq!(s.users().active_owners().await.unwrap(), 1);
    let emails: Vec<_> = s
        .users()
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|u| u.email)
        .collect();
    assert_eq!(emails, ["ana@example.com", "max@example.com"]);
}

#[tokio::test]
async fn concurrent_releases_get_distinct_versions() {
    let (_dir, _clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let env = s.environments().production(app.id).await.unwrap();
    let build = s.builds().create(app.id, COMMIT).await.unwrap();
    s.builds()
        .finish(build.id, Ok(&artifact(build.id)))
        .await
        .unwrap();
    let config = serde_json::json!({});
    let runs = (0..6).map(|_| {
        let s = s.clone();
        let config = config.clone();
        tokio::spawn(async move { s.releases().create(env.id, build.id, &config).await })
    });
    let mut versions = Vec::new();
    for run in runs.collect::<Vec<_>>() {
        versions.push(run.await.unwrap().unwrap().version);
    }
    versions.sort_unstable();
    assert_eq!(versions, [1, 2, 3, 4, 5, 6]);
}

#[tokio::test]
async fn a_webhook_delivery_is_received_once() {
    let (_dir, clock, s) = stores().await;
    let id = "72d3162e-cc78-11e3-81ab-4c9367dc0958";
    assert!(s.deliveries().record("github", id, "push").await.unwrap());
    assert!(!s.deliveries().record("github", id, "push").await.unwrap());
    let kept = s.deliveries().get(id).await.unwrap().unwrap();
    assert_eq!(
        (kept.source.as_str(), kept.event.as_str()),
        ("github", "push")
    );
    assert!(s.deliveries().get("other").await.unwrap().is_none());

    clock.advance(std::time::Duration::from_secs(3600));
    assert!(
        s.deliveries()
            .record("github", "second", "ping")
            .await
            .unwrap()
    );
    assert_eq!(
        s.deliveries()
            .purge(clock.now() - chrono::Duration::minutes(30))
            .await
            .unwrap(),
        1
    );
    assert!(s.deliveries().get(id).await.unwrap().is_none());
    assert!(s.deliveries().get("second").await.unwrap().is_some());
}

/// Many creating at once: each transaction collides with the others on the
/// same tables; none fails for it (tried again, after a pause).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn many_writing_at_once_all_succeed() {
    let (_dir, _clock, s) = stores().await;
    let writers: Vec<_> = (0..16)
        .map(|writer| {
            let s = s.clone();
            tokio::spawn(async move {
                for n in 0..15 {
                    let name = format!("w{writer}-{n}");
                    s.apps()
                        .create(NewApp::new(&name))
                        .await
                        .unwrap_or_else(|e| panic!("{name}: {e} ({})", e.kind()));
                }
            })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap();
    }
    assert_eq!(s.apps().list().await.unwrap().len(), 16 * 15);
}

#[tokio::test]
async fn proposals_and_decisions_are_kept_per_application() {
    let (_dir, clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let other = s.apps().create(NewApp::new("blog")).await.unwrap();
    let needs = s.needs();

    assert!(needs.proposal(app.id).await.unwrap().is_none());
    needs
        .propose(app.id, COMMIT, r#"{"items":[]}"#)
        .await
        .unwrap();
    clock.advance(std::time::Duration::from_secs(5));
    needs
        .propose(app.id, "abc", r#"{"items":[1]}"#)
        .await
        .unwrap();
    let latest = needs.proposal(app.id).await.unwrap().unwrap();
    assert_eq!(
        (latest.commit.as_str(), latest.body.as_str()),
        ("abc", r#"{"items":[1]}"#)
    );
    assert_eq!(
        ProposalRecord::query().all(s.db()).await.unwrap().len(),
        1,
        "only the latest is kept"
    );

    // Decided, decided again, forgotten.
    needs
        .decide(app.id, "env.LOG_LEVEL", "accepted", None, None)
        .await
        .unwrap();
    let changed = needs
        .decide(app.id, "env.LOG_LEVEL", "modified", Some("debug"), None)
        .await
        .unwrap();
    assert_eq!(changed.value.as_deref(), Some("debug"));
    needs
        .decide(app.id, "storage.data", "refused", None, None)
        .await
        .unwrap();
    needs
        .decide(other.id, "env.LOG_LEVEL", "refused", None, None)
        .await
        .unwrap();
    let keys: Vec<(String, String)> = needs
        .decisions(app.id)
        .await
        .unwrap()
        .into_iter()
        .map(|d| (d.key, d.choice))
        .collect();
    assert_eq!(
        keys,
        [
            ("env.LOG_LEVEL".to_owned(), "modified".to_owned()),
            ("storage.data".to_owned(), "refused".to_owned())
        ]
    );
    assert!(needs.forget(app.id, "storage.data").await.unwrap());
    assert!(!needs.forget(app.id, "storage.data").await.unwrap());
    assert_eq!(needs.decisions(app.id).await.unwrap().len(), 1);

    // What a decision is.
    for (choice, value) in [("maybe", None), ("modified", None), ("accepted", Some("x"))] {
        assert!(matches!(
            needs.decide(app.id, "env.A", choice, value, None).await,
            Err(HostrixError::InvalidInput(_))
        ));
    }
    assert!(matches!(
        needs
            .decide(AppId::new(), "env.A", "accepted", None, None)
            .await,
        Err(HostrixError::NotFound { .. })
    ));

    // They go with their application.
    s.apps().delete(app.id).await.unwrap();
    assert!(needs.proposal(app.id).await.unwrap().is_none());
    assert!(needs.decisions(app.id).await.unwrap().is_empty());
    assert_eq!(needs.decisions(other.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_build_is_found_again_by_what_it_was_made_from() {
    let (_dir, clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let other = s.apps().create(NewApp::new("blog")).await.unwrap();
    let builds = s.builds();
    let fingerprint = "f".repeat(64);

    // Succeeded, then a newer one succeeded, then one that failed.
    let mut made = Vec::new();
    for _ in 0..2 {
        let build = builds.create(app.id, COMMIT).await.unwrap();
        builds.start(build.id).await.unwrap();
        builds
            .finish(build.id, Ok(&artifact(build.id)))
            .await
            .unwrap();
        builds.fingerprint(&build, &fingerprint).await.unwrap();
        // Recorded twice: once is kept.
        builds.fingerprint(&build, &fingerprint).await.unwrap();
        made.push(build.id);
        clock.advance(std::time::Duration::from_secs(1));
    }
    let failed = builds.create(app.id, COMMIT).await.unwrap();
    builds.start(failed.id).await.unwrap();
    builds.finish(failed.id, Err("broken")).await.unwrap();
    builds.fingerprint(&failed, &fingerprint).await.unwrap();

    let found: Vec<BuildId> = builds
        .made_from(app.id, &fingerprint)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(
        found,
        [made[1], made[0]],
        "the newest first, failures left out"
    );
    assert!(builds.made_from(app.id, "other").await.unwrap().is_empty());
    assert!(
        builds
            .made_from(other.id, &fingerprint)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn environments_have_their_settings_and_can_go() {
    let (_dir, _clock, s) = stores().await;
    let app = s.apps().create(NewApp::new("shop")).await.unwrap();
    let envs = s.environments();
    for bad in ["", "Staging", "-x", "x-", "a_b", "1st", &"a".repeat(33)] {
        assert!(envs.create(app.id, bad).await.is_err(), "{bad:?}");
    }
    let staging = envs.create(app.id, "staging").await.unwrap();
    assert!(matches!(
        envs.create(app.id, "staging").await,
        Err(HostrixError::Conflict(_))
    ));

    // Nothing said: the defaults.
    let defaults = envs.settings(staging.id).await.unwrap();
    assert_eq!(
        (
            defaults.branch,
            defaults.auto_deploy,
            defaults.instances,
            defaults.env.as_str()
        ),
        (None, false, None, "{}")
    );

    let mut settings = envs.settings(staging.id).await.unwrap();
    settings.branch = Some("develop".into());
    settings.auto_deploy = true;
    settings.instances = Some(2);
    settings.memory_mib = Some(256);
    settings.env = r#"{"LOG_LEVEL":"debug"}"#.into();
    envs.set_settings(settings.clone()).await.unwrap();
    settings.instances = Some(1);
    envs.set_settings(settings).await.unwrap();
    let kept = envs.settings(staging.id).await.unwrap();
    assert_eq!(kept.branch.as_deref(), Some("develop"));
    assert_eq!(kept.instances, Some(1), "replaced, not added");
    assert_eq!(
        EnvironmentSettings::query()
            .all(s.db())
            .await
            .unwrap()
            .len(),
        1
    );

    // What does not fit is refused.
    let base = envs.settings(staging.id).await.unwrap();
    let wrong = |change: &dyn Fn(&mut EnvironmentSettings)| {
        let mut settings = base.clone();
        change(&mut settings);
        settings
    };
    for settings in [
        wrong(&|s| s.branch = Some("has space".into())),
        wrong(&|s| s.branch = Some("a..b".into())),
        wrong(&|s| s.instances = Some(0)),
        wrong(&|s| s.memory_mib = Some(8)),
        wrong(&|s| s.cpu_millis = Some(1)),
        wrong(&|s| s.env = "[1]".into()),
        wrong(&|s| s.env = r#"{"1A":"x"}"#.into()),
        wrong(&|s| s.env = r#"{"PORT":"80"}"#.into()),
        wrong(&|s| s.env = r#"{"A@staging":"x"}"#.into()),
    ] {
        assert!(envs.set_settings(settings).await.is_err());
    }

    // Deleted with its domains and settings; production stays.
    s.domains()
        .add(staging.id, "staging.shop.example.com")
        .await
        .unwrap();
    envs.delete(staging.id).await.unwrap();
    assert!(envs.get(staging.id).await.is_err());
    assert!(s.domains().of_app(app.id).await.unwrap().is_empty());
    assert!(
        EnvironmentSettings::query()
            .all(s.db())
            .await
            .unwrap()
            .is_empty()
    );
    let production = envs.production(app.id).await.unwrap();
    assert!(matches!(
        envs.delete(production.id).await,
        Err(HostrixError::Conflict(_))
    ));

    // An application deleted takes the settings of its environments.
    let preview = envs.create(app.id, "preview-1").await.unwrap();
    let mut settings = envs.settings(preview.id).await.unwrap();
    settings.auto_deploy = true;
    envs.set_settings(settings).await.unwrap();
    s.apps().delete(app.id).await.unwrap();
    assert!(
        EnvironmentSettings::query()
            .all(s.db())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn roles_given_on_one_thing_go_with_it() {
    let (_dir, _clock, s) = stores().await;
    let hash = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".to_owned();
    let ana = s
        .users()
        .create("ana@example.com", "Ana", Role::Guest, hash)
        .await
        .unwrap();
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap();
    let blog = s.apps().create(NewApp::new("blog")).await.unwrap();
    let staging = s.environments().create(shop.id, "staging").await.unwrap();

    let g = s.grants();
    g.give(ana.id, Role::Viewer, shop.id, None, None)
        .await
        .unwrap();
    // Given again: replaced, not added.
    let on_shop = g
        .give(ana.id, Role::Developer, shop.id, None, None)
        .await
        .unwrap();
    assert_eq!(
        (on_shop.scope.as_str(), on_shop.role),
        (scope::APP, Role::Developer)
    );
    g.give(ana.id, Role::Admin, shop.id, Some(staging.id), None)
        .await
        .unwrap();
    g.give(ana.id, Role::Viewer, blog.id, None, None)
        .await
        .unwrap();
    assert_eq!(g.of_user(ana.id).await.unwrap().len(), 3);
    assert_eq!(g.of_app(shop.id).await.unwrap().len(), 2);
    let nobody = g
        .give(UserId::new(), Role::Viewer, shop.id, None, None)
        .await;
    assert_eq!(nobody.unwrap_err().kind(), ErrorKind::NotFound);

    // The environment goes: so does what was given on it alone.
    s.environments().delete(staging.id).await.unwrap();
    assert_eq!(g.of_app(shop.id).await.unwrap().len(), 1);
    assert!(
        g.take(ana.id, shop.id, Some(staging.id))
            .await
            .unwrap()
            .is_none()
    );
    // The application goes: so does the rest.
    s.apps().delete(shop.id).await.unwrap();
    let left = g.of_user(ana.id).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].app, Some(blog.id));
    assert!(g.take(ana.id, blog.id, None).await.unwrap().is_some());
    assert!(g.of_user(ana.id).await.unwrap().is_empty());
}

const SOME_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA";

async fn person(s: &Stores, email: &str) -> UserId {
    let made = s
        .users()
        .create(email, "Someone", Role::Guest, SOME_HASH.to_owned())
        .await
        .unwrap();
    made.id
}

#[tokio::test]
async fn an_organisation_has_projects_and_applications_within_its_quotas() {
    let (_dir, _clock, s) = stores().await;
    let o = s.organizations();
    let acme = o.create("acme", "Acme Corp", None).await.unwrap();
    assert_eq!(o.find("acme").await.unwrap(), acme);
    assert_eq!(o.find(&acme.id.to_string()).await.unwrap(), acme);
    assert_eq!(
        o.create("acme", "", None).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert!(o.create("Acme Corp", "", None).await.is_err());
    // Without a name for people, the name in addresses is it.
    let other = o.create("other", " ", None).await.unwrap();
    assert_eq!(other.title, "other");

    // Its limits: one or more, never above what an environment may run.
    let mut limited = acme.clone();
    limited.name = "renamed".into();
    limited.max_apps = Some(1);
    limited.max_projects = Some(2);
    limited.max_instances = Some(3);
    let acme = o.update(limited.clone()).await.unwrap();
    assert_eq!(acme.name, "acme", "the name in addresses stays");
    assert_eq!((acme.max_apps, acme.max_instances), (Some(1), Some(3)));
    for wrong in [Some(0), Some(-1), Some(MAX_SCALE + 1)] {
        limited.max_instances = wrong;
        assert!(o.update(limited.clone()).await.is_err(), "{wrong:?}");
    }

    // Projects, named once in an organisation, counted.
    let web = o.create_project(acme.id, "web", None).await.unwrap();
    let api = o.create_project(acme.id, "api", None).await.unwrap();
    assert_eq!(
        o.create_project(acme.id, "web", None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
    let full = o.create_project(acme.id, "third", None).await.unwrap_err();
    assert!(full.to_string().contains("2 projects at most"), "{full}");
    let elsewhere = o.create_project(other.id, "web", None).await.unwrap();
    assert_eq!(o.project_of(acme.id, "web").await.unwrap(), web);
    assert_eq!(
        o.project_of(acme.id, &api.id.to_string()).await.unwrap(),
        api
    );
    // The project of another organisation is not found through this one.
    assert!(
        o.project_of(acme.id, &elsewhere.id.to_string())
            .await
            .is_err()
    );
    let names: Vec<_> = o.projects(acme.id).await.unwrap();
    assert_eq!(names, [api.clone(), web.clone()]);

    // Applications come in while the quota lets them, and move within.
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap().id;
    let blog = s.apps().create(NewApp::new("blog")).await.unwrap().id;
    assert_eq!(o.home_of(shop).await.unwrap(), None);
    let home = o.put(shop, Some(web.id)).await.unwrap().unwrap();
    assert_eq!((home.project, home.organization), (web.id, acme.id));
    let full = o.put(blog, Some(api.id)).await.unwrap_err();
    assert_eq!(full.kind(), ErrorKind::Conflict);
    let moved = o.put(shop, Some(api.id)).await.unwrap().unwrap();
    assert_eq!(moved.project, api.id, "between its projects: not counted");
    assert_eq!(o.apps_of(acme.id).await.unwrap().len(), 1);
    assert_eq!(
        o.usage(acme.id).await.unwrap(),
        Usage {
            apps: 1,
            projects: 2,
            members: 0
        }
    );

    // Its limit on instances bounds every environment of its applications,
    // whatever was said before.
    let production = s.environments().production(shop).await.unwrap().id;
    let bounds = s.environments().bounds(production).await.unwrap();
    assert_eq!((bounds.min_instances, bounds.max_instances), (1, 3));
    let mut wanted = bounds.clone();
    wanted.max_instances = 4;
    let refused = s.environments().set_bounds(wanted.clone()).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::Conflict);
    wanted.max_instances = 2;
    s.environments().set_bounds(wanted).await.unwrap();
    let free = s.environments().production(blog).await.unwrap().id;
    let bounds = s.environments().bounds(free).await.unwrap();
    assert_eq!(bounds.max_instances, MAX_SCALE);

    // Nothing with applications is deleted; out of it, they are free again.
    assert_eq!(
        o.delete_project(api.id).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert_eq!(
        o.delete(acme.id).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    o.delete_project(web.id).await.unwrap();
    assert_eq!(o.put(shop, None).await.unwrap(), None);
    let bounds = s.environments().bounds(production).await.unwrap();
    assert_eq!(bounds.max_instances, 2, "what was said stays");
    o.put(shop, Some(api.id)).await.unwrap();
    // An application deleted leaves its project.
    s.apps().delete(shop).await.unwrap();
    assert!(o.apps_of(acme.id).await.unwrap().is_empty());
    o.delete(acme.id).await.unwrap();
    assert!(o.find("acme").await.is_err());
    assert!(o.project(api.id).await.is_err());
    assert_eq!(o.list().await.unwrap(), [other]);
}

#[tokio::test]
async fn people_join_an_organisation_by_role_or_by_invitation() {
    let (_dir, clock, s) = stores().await;
    let o = s.organizations();
    let acme = o.create("acme", "", None).await.unwrap();
    let web = o.create_project(acme.id, "web", None).await.unwrap();
    let (ana, ben, cy) = (
        person(&s, "ana@example.com").await,
        person(&s, "ben@example.com").await,
        person(&s, "cy@example.com").await,
    );
    let mut limited = acme.clone();
    limited.max_members = Some(2);
    o.update(limited).await.unwrap();

    // A role on the organisation, a role on one of its projects: both are
    // people of the organisation, counted once.
    o.give(acme.id, ana, Role::Viewer, None).await.unwrap();
    let again = o.give(acme.id, ana, Role::Admin, None).await.unwrap();
    assert_eq!(again.role, Role::Admin, "replaced");
    o.give_on_project(web.id, ana, Role::Developer, None)
        .await
        .unwrap();
    o.give_on_project(web.id, ben, Role::Developer, None)
        .await
        .unwrap();
    assert_eq!(o.usage(acme.id).await.unwrap().members, 2);
    let full = o.give(acme.id, cy, Role::Viewer, None).await.unwrap_err();
    assert!(full.to_string().contains("2 members at most"), "{full}");
    assert!(
        o.give_on_project(web.id, cy, Role::Viewer, None)
            .await
            .is_err()
    );
    // Who is in already changes role freely.
    o.give(acme.id, ben, Role::Viewer, None).await.unwrap();
    assert_eq!(o.members(acme.id).await.unwrap().len(), 2);
    assert_eq!(o.project_members(web.id).await.unwrap().len(), 2);
    let read = s.grants().of_user(ben).await.unwrap();
    let scopes: Vec<_> = read.iter().map(|g| g.scope.as_str()).collect();
    assert_eq!(scopes, [scope::PROJECT, scope::ORGANIZATION]);
    assert!(read.iter().all(|g| g.app.is_none()));

    // Taken out of the organisation, nothing given in it is left: on it,
    // on its projects, on its applications; what is elsewhere stays.
    let dee = person(&s, "dee@example.com").await;
    let mut wider = o.get(acme.id).await.unwrap();
    wider.max_members = Some(3);
    o.update(wider).await.unwrap();
    let inside = s.apps().create(NewApp::new("inside")).await.unwrap().id;
    let outside = s.apps().create(NewApp::new("outside")).await.unwrap().id;
    o.put(inside, Some(web.id)).await.unwrap();
    o.give(acme.id, dee, Role::Viewer, None).await.unwrap();
    o.give_on_project(web.id, dee, Role::Developer, None)
        .await
        .unwrap();
    for app in [inside, outside] {
        s.grants()
            .give(dee, Role::Admin, app, None, None)
            .await
            .unwrap();
    }
    assert_eq!(o.remove(acme.id, dee).await.unwrap(), 3);
    let left = s.grants().of_user(dee).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].app, Some(outside));
    assert_eq!(o.remove(acme.id, dee).await.unwrap(), 0);
    s.apps().delete(inside).await.unwrap();
    let mut narrower = o.get(acme.id).await.unwrap();
    narrower.max_members = Some(2);
    o.update(narrower).await.unwrap();

    // An invitation waits a while, and is used once.
    let invite = |email: &str, hash: &str| NewInvitation {
        organization: acme.id,
        email: email.to_owned(),
        role: Role::Developer,
        token_hash: hash.to_owned(),
        expires_at: s.now() + chrono::Duration::days(7),
        by: Some(ana),
    };
    assert!(o.invite(invite("not an address", "h0")).await.is_err());
    let first = o.invite(invite("Cy@Example.com", "h1")).await.unwrap();
    assert_eq!(first.email, "cy@example.com");
    // Invited again: the first token works no more.
    let second = o.invite(invite("cy@example.com", "h2")).await.unwrap();
    assert_eq!(o.invitation("h1").await.unwrap(), None);
    assert_eq!(
        o.invitations(acme.id).await.unwrap(),
        std::slice::from_ref(&second)
    );
    // No room: nothing is given, and it still waits.
    assert!(o.accept(&second, cy).await.is_err());
    assert!(o.invitation("h2").await.unwrap().is_some());
    o.take_on_project(web.id, ben).await.unwrap();
    assert_eq!(
        o.take(acme.id, ben).await.unwrap().unwrap().role,
        Role::Viewer
    );
    assert_eq!(o.take(acme.id, ben).await.unwrap(), None);
    let given = o.accept(&second, cy).await.unwrap();
    assert_eq!((given.role, given.created_by), (Role::Developer, Some(ana)));
    assert_eq!(o.invitation("h2").await.unwrap(), None, "used");
    assert!(o.accept(&second, ben).await.is_err());
    assert!(o.invitations(acme.id).await.unwrap().is_empty());

    // One withdrawn, one left to expire.
    let third = o.invite(invite("ben@example.com", "h3")).await.unwrap();
    assert!(o.withdraw(acme.id, third.id + 100).await.is_err());
    o.withdraw(acme.id, third.id).await.unwrap();
    assert_eq!(o.invitation("h3").await.unwrap(), None);
    o.invite(invite("ben@example.com", "h4")).await.unwrap();
    clock.advance(std::time::Duration::from_secs(8 * 24 * 3600));
    assert_eq!(o.invitation("h4").await.unwrap(), None, "too late");
    assert_eq!(o.purge_invitations(s.now()).await.unwrap(), 2);

    // The organisation gone, so are the roles given in it.
    o.delete(acme.id).await.unwrap();
    assert!(s.grants().of_user(ana).await.unwrap().is_empty());
    assert!(s.grants().of_user(cy).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_application_reaches_another_only_when_allowed() {
    let (_dir, _clock, s) = stores().await;
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap().id;
    let api = s.apps().create(NewApp::new("api")).await.unwrap().id;
    let blog = s.apps().create(NewApp::new("blog")).await.unwrap().id;
    let links = s.links();
    // Nothing until someone says so; itself, always.
    assert!(!links.allowed(shop, api).await.unwrap());
    assert!(links.allowed(shop, shop).await.unwrap());
    assert!(links.allow(shop, api, None).await.unwrap());
    assert!(!links.allow(shop, api, None).await.unwrap(), "already");
    assert!(links.allow(blog, api, None).await.unwrap());
    // One way only.
    assert!(links.allowed(shop, api).await.unwrap());
    assert!(!links.allowed(api, shop).await.unwrap());
    let reached: Vec<AppId> = links
        .from(shop)
        .await
        .unwrap()
        .iter()
        .map(|l| l.to_app)
        .collect();
    assert_eq!(reached, [api]);
    let reaching: Vec<AppId> = links
        .to(api)
        .await
        .unwrap()
        .iter()
        .map(|l| l.from_app)
        .collect();
    assert_eq!(reaching, [shop, blog]);
    assert_eq!(links.all().await.unwrap().len(), 2);

    // Neither itself nor what does not exist.
    let itself = links.allow(shop, shop, None).await.unwrap_err();
    assert_eq!(itself.kind(), ErrorKind::InvalidInput);
    let nothing = links.allow(shop, AppId::new(), None).await.unwrap_err();
    assert_eq!(nothing.kind(), ErrorKind::NotFound);

    assert!(links.deny(shop, api).await.unwrap());
    assert!(!links.deny(shop, api).await.unwrap(), "already");
    assert!(!links.allowed(shop, api).await.unwrap());

    // An application deleted takes its links with it, both ways.
    links.allow(api, blog, None).await.unwrap();
    s.apps().delete(api).await.unwrap();
    assert!(links.all().await.unwrap().is_empty());
}

#[tokio::test]
async fn what_an_application_used_adds_up_hour_by_hour() {
    use crate::models::AppUsage;

    let (_dir, _clock, s) = stores().await;
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap().id;
    let api = s.apps().create(NewApp::new("api")).await.unwrap().id;
    let hour = |h: u32| {
        chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 20, h, 0, 0)
            .single()
            .unwrap()
    };
    let gathered = |app, h, samples: i64, cpu: i64, requests: i64, latency: &str| AppUsage {
        samples,
        instances_sum: samples * 2,
        instances_max: 2,
        cpu_milli_sum: samples * cpu,
        cpu_milli_max: cpu,
        memory_sum: samples * 1000,
        memory_max: 1000,
        disk_bytes: cpu,
        net_rx_bytes: 10,
        net_tx_bytes: 20,
        requests,
        errors: requests / 10,
        unanswered: 0,
        latency: latency.into(),
        ..AppUsage::nothing(app, hour(h))
    };
    let usage = s.usage();
    // What is gathered of the same hour adds to it; the highest is kept.
    usage
        .add(&gathered(shop, 10, 20, 5000, 100, "90,10"))
        .await
        .unwrap();
    let ten = usage
        .add(&gathered(shop, 10, 10, 9000, 50, "0,40,10"))
        .await
        .unwrap();
    assert_eq!(
        (ten.samples, ten.instances_sum, ten.instances_max),
        (30, 60, 2)
    );
    assert_eq!((ten.cpu_milli_sum, ten.cpu_milli_max), (190_000, 9000));
    assert_eq!(
        (ten.memory_sum, ten.memory_max, ten.disk_bytes),
        (30_000, 1000, 9000)
    );
    assert_eq!((ten.net_rx_bytes, ten.net_tx_bytes), (20, 40));
    assert_eq!((ten.requests, ten.errors), (150, 15));
    assert_eq!(ten.latency_counts(), [90, 50, 10]);
    // Requests alone (nothing ran) keep the volumes last measured.
    let ten = usage.add(&gathered(shop, 10, 0, 0, 7, "7")).await.unwrap();
    assert_eq!((ten.samples, ten.disk_bytes, ten.requests), (30, 9000, 157));

    usage.add(&gathered(shop, 11, 5, 1, 0, "")).await.unwrap();
    usage.add(&gathered(shop, 9, 5, 1, 0, "")).await.unwrap();
    usage.add(&gathered(api, 10, 5, 1, 0, "")).await.unwrap();
    // The oldest first, the end left out, each application its own.
    let hours = |rows: Vec<AppUsage>| rows.iter().map(|r| r.hour).collect::<Vec<_>>();
    assert_eq!(
        hours(usage.of(shop, hour(9), hour(11)).await.unwrap()),
        [hour(9), hour(10)]
    );
    assert_eq!(usage.of(api, hour(0), hour(23)).await.unwrap().len(), 1);
    assert_eq!(usage.of(shop, hour(10), hour(11)).await.unwrap(), [ten]);

    // The old hours go; an application deleted takes its own with it, and
    // nothing more is kept of it.
    assert_eq!(usage.prune(hour(10)).await.unwrap(), 1);
    assert_eq!(usage.of(shop, hour(0), hour(23)).await.unwrap().len(), 2);
    s.apps().delete(shop).await.unwrap();
    assert!(usage.of(shop, hour(0), hour(23)).await.unwrap().is_empty());
    assert_eq!(usage.of(api, hour(0), hour(23)).await.unwrap().len(), 1);
    assert_eq!(
        usage
            .add(&gathered(shop, 12, 1, 1, 0, ""))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn what_one_instance_took_is_kept_by_environment_and_hour() {
    use crate::models::InstancePeak;

    let (_dir, _clock, s) = stores().await;
    let shop = s.apps().create(NewApp::new("shop")).await.unwrap().id;
    let production = s.environments().production(shop).await.unwrap().id;
    let staging = s.environments().create(shop, "staging").await.unwrap().id;
    let hour = |h: u32| {
        chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 20, h, 0, 0)
            .single()
            .unwrap()
    };
    let measured = |environment, h, instances: i64, cpu: i64, memory: i64| InstancePeak {
        samples: 1,
        instance_samples: instances,
        instances_max: instances,
        cpu_milli_sum: cpu * instances,
        cpu_milli_peak: cpu,
        memory_sum: memory * instances,
        memory_peak: memory,
        ..InstancePeak::nothing(shop, environment, hour(h))
    };
    let peaks = s.peaks();
    peaks
        .add(&measured(production, 10, 2, 300, 1000))
        .await
        .unwrap();
    let ten = peaks
        .add(&measured(production, 10, 3, 200, 4000))
        .await
        .unwrap();
    assert_eq!(
        (ten.samples, ten.instance_samples, ten.instances_max),
        (2, 5, 3)
    );
    assert_eq!((ten.cpu_milli_sum, ten.cpu_milli_peak), (1200, 300));
    assert_eq!((ten.memory_sum, ten.memory_peak), (14_000, 4000));
    peaks.add(&measured(production, 11, 1, 1, 1)).await.unwrap();
    peaks
        .add(&measured(staging, 10, 1, 900, 9000))
        .await
        .unwrap();

    // Each environment its own hours, the oldest first, the end left out.
    assert_eq!(
        peaks.of(production, hour(10), hour(11)).await.unwrap(),
        [ten]
    );
    assert_eq!(
        peaks.of(production, hour(0), hour(23)).await.unwrap().len(),
        2
    );
    assert_eq!(peaks.of(staging, hour(0), hour(23)).await.unwrap().len(), 1);
    assert_eq!(peaks.prune(hour(11)).await.unwrap(), 2);
    peaks.add(&measured(staging, 12, 1, 1, 1)).await.unwrap();

    // Gone with their environment, and nothing more kept of it.
    s.environments().delete(staging).await.unwrap();
    assert!(
        peaks
            .of(staging, hour(0), hour(23))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        peaks
            .add(&measured(staging, 12, 1, 1, 1))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        peaks.of(production, hour(0), hour(23)).await.unwrap().len(),
        1
    );
    s.apps().delete(shop).await.unwrap();
    assert!(
        peaks
            .of(production, hour(0), hour(23))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_resources_follow_the_same_rules_as_their_simulator() {
    let (_dir, _clock, stores) = stores().await;
    hostrix_testkit::check_resource_store(&stores.resources()).await;
}

#[tokio::test]
async fn one_server_alone_has_its_region_from_its_first_start() {
    use hostrix_contracts::cloud::{Filter, LOCAL_REGION, ResourceStore};
    let (_dir, clock, stores) = stores().await;
    let resources = stores.resources();
    let region = resources.ensure_local().await.unwrap();
    assert_eq!(region.name, LOCAL_REGION);
    // The keys forgotten: still made once.
    assert_eq!(resources.forget_operations().await.unwrap(), 0);
    clock.advance(std::time::Duration::from_secs(8 * 86_400));
    assert_eq!(resources.forget_operations().await.unwrap(), 2);
    resources.ensure_local().await.unwrap();
    assert_eq!(resources.list(&Filter::default()).await.unwrap().len(), 2);
}

/// Ten at once on a quota of three: three, not four.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quota_holds_when_many_ask_at_once() {
    use hostrix_contracts::cloud::{Meter, NewResource, Operation, ResourceKind, ResourceStore};
    let (_dir, _clock, stores) = stores().await;
    let owner = OrganizationId::new();
    let mut quota = NewResource::new(ResourceKind::ResourceQuota, "quota").of(owner);
    quota.spec = serde_json::json!({ "networks": 3 });
    let resources = stores.resources();
    resources
        .apply(&Operation::create("q", quota))
        .await
        .unwrap();
    let asked: Vec<_> = (0..10)
        .map(|i| {
            let resources = resources.clone();
            tokio::spawn(async move {
                let new = NewResource::new(ResourceKind::Network, format!("n{i}")).of(owner);
                resources
                    .apply(&Operation::create(format!("n{i}"), new))
                    .await
            })
        })
        .collect();
    let mut made = 0;
    for one in asked {
        match one.await.unwrap() {
            Ok(_) => made += 1,
            Err(e) => assert_eq!(e.kind(), ErrorKind::LimitExceeded, "{e}"),
        }
    }
    assert_eq!(made, 3);
    let (_, used) = resources.quota(owner).await.unwrap();
    assert_eq!(used.get(Meter::Networks), 3);
}
