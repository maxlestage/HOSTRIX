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

mod copied_apart {
    use super::archive::AuditArchive;
    use super::*;

    fn conflict(result: HostrixResult<impl std::fmt::Debug>) -> String {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict, "{error}");
        error.to_string()
    }

    #[tokio::test]
    async fn the_copy_follows_the_log_and_is_only_added_to() {
        let (dir, clock, s) = stores().await;
        let archive = AuditArchive::new(dir.path().join("audit"));
        // Nothing yet: nothing to copy, nothing to check against.
        let synced = archive.sync(s.audit()).await.unwrap();
        assert_eq!((synced.added, synced.head.seq), (0, 0));
        assert!(synced.files.is_empty());
        assert_eq!(archive.verify_log(s.audit()).await.unwrap().entries, 0);

        let entries = fill(&s, &clock, 5).await;
        let synced = archive.sync(s.audit()).await.unwrap();
        assert_eq!(synced.added, 5);
        assert_eq!(synced.head, s.audit().head().await.unwrap());
        assert_eq!(synced.files, archive.files().unwrap());
        assert_eq!(synced.files.len(), 1);
        let name = synced.files[0].file_name().unwrap().to_str().unwrap();
        assert_eq!(name, "audit-000000000001.jsonl");
        // One entry a line, as it is in the log; readable by its owner only.
        let text = std::fs::read_to_string(&synced.files[0]).unwrap();
        let lines: Vec<AuditEntry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines, entries);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&synced.files[0])
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Sent away, a file says which copy it is of.
        let away = archive.name_away(&synced.files[0]).unwrap();
        let lineage = archive.lineage().unwrap().unwrap();
        assert_eq!(away, format!("audit-{lineage}-000000000001.jsonl"));
        assert_eq!(archive.matches(s.audit()).await.unwrap().entries, 5);
        // Again: nothing new, nothing written.
        let again = archive.sync(s.audit()).await.unwrap();
        assert_eq!((again.added, again.files.len()), (0, 0));
        // More: added after what is there.
        fill(&s, &clock, 3).await;
        assert_eq!(archive.sync(s.audit()).await.unwrap().added, 3);
        assert_eq!(archive.verify().unwrap().entries, 8);
        assert_eq!(archive.verify_log(s.audit()).await.unwrap().entries, 8);
        // What the log has more than its copy is no fault.
        fill(&s, &clock, 2).await;
        assert_eq!(archive.verify_log(s.audit()).await.unwrap().entries, 10);
    }

    #[tokio::test]
    async fn a_log_rewritten_or_cut_no_longer_matches_its_copy() {
        let (dir, clock, s) = stores().await;
        let archive = AuditArchive::new(dir.path().join("audit"));
        fill(&s, &clock, 6).await;
        archive.sync(s.audit()).await.unwrap();

        // The end removed, and the chain still sound by itself: only the
        // copy knows.
        for seq in [5, 6] {
            AuditEntry::delete_by_key(s.db(), seq).await.unwrap();
        }
        assert_eq!(s.audit().verify().await.unwrap().entries, 4);
        let said = conflict(archive.verify_log(s.audit()).await);
        assert!(
            said.contains("ends at entry 4 but had reached entry 6"),
            "{said}"
        );
        let said = conflict(archive.sync(s.audit()).await);
        assert!(
            said.contains("ends at entry 4 but had reached entry 6"),
            "{said}"
        );
        // Other entries written in their place: a chain sound by itself,
        // and not the one that was copied.
        fill(&s, &clock, 3).await;
        assert_eq!(s.audit().verify().await.unwrap().entries, 7);
        let said = conflict(archive.verify_log(s.audit()).await);
        assert!(said.contains("rewritten up to entry 6"), "{said}");
        let said = conflict(archive.sync(s.audit()).await);
        assert!(said.contains("rewritten up to entry 6"), "{said}");
        // Nothing was added to the copy meanwhile.
        assert_eq!(archive.verify().unwrap().entries, 6);

        // The copy is never written over: set aside whole, it stays the
        // proof of what the log held; a new one starts, told apart.
        let before = archive.lineage().unwrap().unwrap();
        clock.advance(Duration::from_secs(90));
        let aside = archive.set_aside(s.now()).unwrap().unwrap();
        let kept = aside.file_name().unwrap().to_str().unwrap();
        assert!(kept.starts_with("audit-until-6-"), "{kept}");
        assert_eq!(AuditArchive::new(&aside).verify().unwrap().entries, 6);
        assert_eq!(archive.lineage().unwrap(), None);
        assert_eq!(archive.sync(s.audit()).await.unwrap().added, 7);
        assert_ne!(archive.lineage().unwrap().unwrap(), before);
        assert_eq!(archive.verify_log(s.audit()).await.unwrap().entries, 7);
        // Nothing to set aside where there is nothing.
        let nothing = AuditArchive::new(dir.path().join("nothing"));
        assert_eq!(nothing.set_aside(s.now()).unwrap(), None);
    }

    #[tokio::test]
    async fn the_copy_itself_is_checked() {
        let (dir, clock, s) = stores().await;
        let archive = AuditArchive::new(dir.path().join("audit"));
        fill(&s, &clock, 4).await;
        let file = archive.sync(s.audit()).await.unwrap().files[0].clone();
        let sound = std::fs::read_to_string(&file).unwrap();

        // A line changed, a line removed, a line that is not an entry.
        let changed = sound.replacen("instance.restart", "instance.nothing", 1);
        std::fs::write(&file, &changed).unwrap();
        let said = conflict(archive.verify());
        assert!(
            said.contains("at entry 1, its content was changed"),
            "{said}"
        );
        let without: String = sound.lines().skip(1).map(|l| format!("{l}\n")).collect();
        std::fs::write(&file, without).unwrap();
        let said = conflict(archive.verify_log(s.audit()).await);
        assert!(said.contains("entry 2 comes next instead"), "{said}");
        std::fs::write(&file, format!("{sound}not an entry\n")).unwrap();
        let said = conflict(archive.sync(s.audit()).await);
        assert!(said.contains("entry 5 cannot be read"), "{said}");

        // A last line cut short (the server stopped while writing): not an
        // entry, and written again whole.
        let cut = &sound[..sound.len() - 40];
        std::fs::write(&file, cut).unwrap();
        assert_eq!(archive.verify().unwrap().entries, 3);
        assert_eq!(archive.verify_log(s.audit()).await.unwrap().entries, 4);
        let synced = archive.sync(s.audit()).await.unwrap();
        assert_eq!((synced.added, synced.head.seq), (1, 4));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), sound);
    }

    #[tokio::test]
    async fn a_full_file_is_closed_and_the_next_one_opened() {
        let (dir, clock, s) = stores().await;
        let archive = AuditArchive::new(dir.path().join("audit")).with_segment(4);
        let n = 7;
        fill(&s, &clock, n).await;
        let synced = archive.sync(s.audit()).await.unwrap();
        assert_eq!(synced.added, n as u64);
        let names: Vec<String> = archive
            .files()
            .unwrap()
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            ["audit-000000000001.jsonl", "audit-000000000005.jsonl"]
        );
        let first = std::fs::read_to_string(&archive.files().unwrap()[0]).unwrap();
        assert_eq!(first.lines().count(), 4);
        assert_eq!(
            archive.verify_log(s.audit()).await.unwrap().entries,
            n as u64
        );
        // Only the open file changes from now on.
        fill(&s, &clock, 1).await;
        let synced = archive.sync(s.audit()).await.unwrap();
        assert_eq!(synced.files, [archive.files().unwrap()[1].clone()]);
        // An entry moved to the other file is not where it belongs.
        let files = archive.files().unwrap();
        let second = std::fs::read_to_string(&files[1]).unwrap();
        std::fs::write(&files[0], format!("{first}{second}")).unwrap();
        std::fs::remove_file(&files[1]).unwrap();
        let error = archive.verify().unwrap_err().to_string();
        assert!(error.contains("it is in the wrong file"), "{error}");
    }
}
