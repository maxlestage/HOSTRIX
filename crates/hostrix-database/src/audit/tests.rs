use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::ManualClock;

use super::*;
use crate::{Database, DatabaseOptions};

async fn stores() -> (tempfile::TempDir, ManualClock, Stores) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    crate::migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    (dir, clock, stores)
}

async fn fill(s: &Stores, clock: &ManualClock, n: usize) -> Vec<AuditEntry> {
    let mut entries = Vec::new();
    for i in 0..n {
        clock.advance(Duration::from_micros(1_500));
        let e = s
            .audit()
            .record(
                NewEntry::new(Actor::System("recovery".into()), "instance.restart")
                    .details(serde_json::json!({ "n": i })),
            )
            .await
            .unwrap();
        entries.push(e);
    }
    entries
}

#[test]
fn actions_are_dotted_lower_case_words() {
    for good in ["app.create", "user.sign_in", "app.domain.add"] {
        assert!(check_action(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "create",
        "App.create",
        "app.",
        ".app",
        "app create",
        "app.créer",
    ] {
        assert!(check_action(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn entries_are_numbered_and_chained() {
    let (_dir, clock, s) = stores().await;
    assert_eq!(
        s.audit().head().await.unwrap(),
        AuditHead {
            seq: 0,
            hash: GENESIS.into()
        }
    );
    let user = UserId::new();
    let app = AppId::new();
    let first = s
        .audit()
        .record(
            NewEntry::new(Actor::User(user), "app.create")
                .target("shop")
                .app(app)
                .ip("203.0.113.7")
                .details(serde_json::json!({ "repository": "acme/shop" })),
        )
        .await
        .unwrap();
    assert_eq!((first.seq, first.prev_hash.as_str()), (1, GENESIS));
    assert_eq!(first.hash.len(), 64);
    assert_eq!(first.actor(), Actor::User(user));
    assert_eq!(first.at, clock.now());

    let second = s
        .audit()
        .record(NewEntry::new(Actor::Webhook("github".into()), "deployment.start").app(app))
        .await
        .unwrap();
    assert_eq!((second.seq, &second.prev_hash), (2, &first.hash));
    assert_eq!(second.actor(), Actor::Webhook("github".into()));

    // What is read back hashes to what was written.
    let stored = AuditEntry::find(s.db(), 1).await.unwrap().unwrap();
    assert_eq!(stored, first);
    assert_eq!(stored.expected_hash(), stored.hash);

    let v = s.audit().verify().await.unwrap();
    assert_eq!(v.entries, 2);
    assert_eq!(v.head, s.audit().head().await.unwrap());
    assert_eq!(v.head.hash, second.hash);

    let bad = s
        .audit()
        .record(NewEntry::new(Actor::System(" ".into()), "app.create"))
        .await;
    assert_eq!(bad.unwrap_err().kind(), ErrorKind::InvalidInput);
    let bad = s
        .audit()
        .record(NewEntry::new(Actor::User(user), "create"))
        .await;
    assert_eq!(bad.unwrap_err().kind(), ErrorKind::InvalidInput);
}

#[tokio::test]
async fn the_log_is_searched_newest_first() {
    let (_dir, _clock, s) = stores().await;
    let (max, ana) = (UserId::new(), UserId::new());
    let (shop, blog) = (AppId::new(), AppId::new());
    for (user, app, action) in [
        (max, shop, "app.create"),
        (ana, blog, "app.create"),
        (max, shop, "secret.update"),
        (max, blog, "app.delete"),
    ] {
        s.audit()
            .record(NewEntry::new(Actor::User(user), action).app(app))
            .await
            .unwrap();
    }
    let seqs = |entries: Vec<AuditEntry>| entries.into_iter().map(|e| e.seq).collect::<Vec<_>>();
    let all = s.audit().list(&AuditQuery::default()).await.unwrap();
    assert_eq!(seqs(all), [4, 3, 2, 1]);
    let of_max = AuditQuery {
        user: Some(max),
        ..AuditQuery::default()
    };
    assert_eq!(seqs(s.audit().list(&of_max).await.unwrap()), [4, 3, 1]);
    let apps_of_shop = AuditQuery {
        app: Some(shop),
        action: Some("app.".into()),
        ..AuditQuery::default()
    };
    assert_eq!(seqs(s.audit().list(&apps_of_shop).await.unwrap()), [1]);
    let page = AuditQuery {
        before: Some(4),
        limit: 2,
        ..AuditQuery::default()
    };
    assert_eq!(seqs(s.audit().list(&page).await.unwrap()), [3, 2]);
}

#[tokio::test]
async fn a_changed_entry_breaks_the_chain() {
    let (_dir, clock, s) = stores().await;
    let entries = fill(&s, &clock, 5).await;
    let mut forged = entries[2].clone();
    forged.details = r#"{"n":42}"#.into();
    forged.update(s.db()).await.unwrap();
    let err = s.audit().verify().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Conflict);
    assert!(
        err.to_string().contains("entry 3: its content was changed"),
        "{err}"
    );

    // Recomputing its hash does not help: the next entry no longer follows.
    forged.hash = forged.expected_hash();
    forged.update(s.db()).await.unwrap();
    let err = s.audit().verify().await.unwrap_err();
    assert!(
        err.to_string().contains("entry 4: it does not follow"),
        "{err}"
    );
}

#[tokio::test]
async fn removed_entries_are_found() {
    let (_dir, clock, s) = stores().await;
    fill(&s, &clock, 5).await;
    let kept = s.audit().head().await.unwrap();
    assert_eq!(s.audit().verify_against(&kept).await.unwrap().entries, 5);

    AuditEntry::delete_by_key(s.db(), 2_i64).await.unwrap();
    let err = s.audit().verify().await.unwrap_err();
    assert!(
        err.to_string().contains("entry 2: entry 3 comes next"),
        "{err}"
    );

    // Removing the end leaves a valid chain, but not the one kept.
    let (_dir, clock, s) = stores().await;
    fill(&s, &clock, 5).await;
    let kept = s.audit().head().await.unwrap();
    AuditEntry::delete_by_key(s.db(), 5_i64).await.unwrap();
    assert_eq!(s.audit().verify().await.unwrap().entries, 4);
    let err = s.audit().verify_against(&kept).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("ends at entry 4 but had reached entry 5"),
        "{err}"
    );

    // And so does replacing the end with other entries.
    fill(&s, &clock, 1).await;
    let err = s.audit().verify_against(&kept).await.unwrap_err();
    assert!(err.to_string().contains("rewritten up to entry 5"), "{err}");
}

#[tokio::test]
async fn concurrent_entries_form_one_chain() {
    let (_dir, _clock, s) = stores().await;
    let runs: Vec<_> = (0..8)
        .map(|i| {
            let s = s.clone();
            tokio::spawn(async move {
                s.audit()
                    .record(NewEntry::new(
                        Actor::System(format!("worker{i}")),
                        "task.run",
                    ))
                    .await
            })
        })
        .collect();
    for run in runs {
        run.await.unwrap().unwrap();
    }
    assert_eq!(s.audit().verify().await.unwrap().entries, 8);
}

#[tokio::test]
async fn a_long_log_is_checked_in_chunks() {
    let (_dir, clock, s) = stores().await;
    fill(&s, &clock, 1_203).await;
    let v = s.audit().verify().await.unwrap();
    assert_eq!((v.entries, v.head.seq), (1_203, 1_203));
}
