use hostrix_contracts::prelude::UserId;

use crate::state::{Installed, Revocation, State, Store, revocable};

#[test]
fn what_is_revoked_is_written_in_one_way() {
    let key = "0A".repeat(32);
    assert_eq!(
        revocable(&format!(" key:{key} ")).unwrap(),
        format!("key:{}", key.to_lowercase())
    );
    for good in ["plugin:pushover", "version:pushover@1.0.0"] {
        assert_eq!(revocable(good).unwrap(), good);
    }
    for bad in [
        "",
        "pushover",
        "key:",
        "key:0a",
        "plugin:",
        "plugin:Push Over",
        "plugin:pushover@1.0.0",
        "version:pushover",
        "version:pushover@1.0",
        "version:pushover@1.00.0",
        "version:@1.0.0",
        "publisher:acme",
    ] {
        assert!(revocable(bad).is_err(), "{bad}");
    }
}

fn installed(by: UserId) -> Installed {
    Installed {
        version: "1.0.0".into(),
        digest: "0a".repeat(32),
        key: "0b".repeat(32),
        publisher: "acme".into(),
        permissions: vec!["alerts:read".into()],
        enabled: true,
        by,
        at: "2026-12-22T08:30:00Z".parse().unwrap(),
    }
}

/// The person who stops a plugin has the last word, even over a right given
/// at the same moment.
#[tokio::test]
async fn what_is_stopped_while_a_right_is_given_stays_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path());
    let by = UserId::new();
    let give = |state: &mut State| {
        state.installed.insert("pushover".into(), installed(by));
    };
    let disable = |state: &mut State| {
        if let Some(installed) = state.installed.get_mut("pushover") {
            installed.enabled = false;
        }
    };
    store.grant(|_| Ok(()), give).await.unwrap();
    for _ in 0..50 {
        store.stop(&disable);
        let (given, kept) = tokio::join!(store.grant(|_| Ok(()), give), store.keep(&disable));
        given.unwrap();
        kept.unwrap();
        assert!(!store.now().installed["pushover"].enabled);
        assert_eq!(Store::open(dir.path()).now(), store.now());
    }
}

/// A revocation in memory while a right is written is not lost by it.
#[tokio::test]
async fn a_right_given_does_not_undo_a_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path());
    let by = UserId::new();
    let revocation = Revocation {
        what: "plugin:pushover".into(),
        reason: "leaked".into(),
        by,
        at: "2026-12-22T08:30:00Z".parse().unwrap(),
    };
    let revoke = |state: &mut State| state.add(&revocation);
    store
        .grant(
            |_| {
                // Between the check and the end of the writing.
                store.stop(&revoke);
                Ok(())
            },
            |state| {
                state.installed.insert("pushover".into(), installed(by));
            },
        )
        .await
        .unwrap();
    let id = installed(by).id("pushover");
    assert!(store.now().refuses(&id).is_some());
    store.keep(&revoke).await.unwrap();
    assert!(Store::open(dir.path()).now().refuses(&id).is_some());
}

#[test]
fn a_state_that_is_not_ours_stops_everything() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.json");
    assert!(Store::open(dir.path()).unreadable().is_none(), "none yet");
    let one = |digest: &str, version: &str| {
        format!(
            r#"{{"format":1,"installed":{{"pushover":{{"version":"{version}","digest":"{digest}","key":"{}","publisher":"acme","permissions":[],"enabled":true,"by":"{}","at":"2026-12-22T08:30:00Z"}}}},"highest":{{}},"revoked":[]}}"#,
            "0b".repeat(32),
            UserId::new()
        )
    };
    let good = one(&"0a".repeat(32), "1.0.0");
    std::fs::write(&file, &good).unwrap();
    assert!(Store::open(dir.path()).unreadable().is_none());
    for bad in [
        String::new(),
        good[..good.len() - 1].to_owned(),
        good.replace("\"format\":1", "\"format\":2"),
        good.replace("\"revoked\":[]", "\"revoked\":[],\"more\":1"),
        good.replace(",\"revoked\":[]", ""),
        // A digest names a file.
        one("../../../etc/passwd", "1.0.0"),
        one(&"0a".repeat(32), "1.0"),
    ] {
        std::fs::write(&file, &bad).unwrap();
        let store = Store::open(dir.path());
        assert!(store.unreadable().is_some(), "{bad}");
        assert!(store.now().installed.is_empty());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            bad,
            "left as it is"
        );
    }
}
