use std::sync::Arc;

use hostrix_core::ErrorKind;
use hostrix_core::clock::ManualClock;
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions, migrations};

use super::*;

async fn world() -> (tempfile::TempDir, Stores, AppId, AppId) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let api = stores.apps().create(NewApp::new("api")).await.unwrap().id;
    let web = stores.apps().create(NewApp::new("web")).await.unwrap().id;
    (dir, stores, api, web)
}

fn secret(value: &str) -> Secret<String> {
    Secret::new(value.to_string())
}

#[test]
fn a_sealed_value_opens_only_where_it_was_sealed() {
    let keyring = Keyring::with_key(MasterKey::generate().unwrap());
    let app = AppId::new();
    let sealed = keyring.seal(app, "TOKEN", 1, "s3cr3t").unwrap();
    assert!(!sealed.ciphertext.contains("s3cr3t"));
    assert_eq!(sealed.key_id, keyring.active().id());
    assert_eq!(
        keyring
            .open_secret(app, "TOKEN", 1, &sealed)
            .unwrap()
            .expose(),
        "s3cr3t"
    );

    // Moved to another secret, another version or another application.
    assert!(keyring.open_secret(app, "OTHER", 1, &sealed).is_err());
    assert!(keyring.open_secret(app, "TOKEN", 2, &sealed).is_err());
    assert!(
        keyring
            .open_secret(AppId::new(), "TOKEN", 1, &sealed)
            .is_err()
    );

    // Altered.
    let mut altered = sealed.clone();
    let mut bytes = B64.decode(&altered.ciphertext).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    altered.ciphertext = B64.encode(bytes);
    assert_eq!(
        keyring
            .open_secret(app, "TOKEN", 1, &altered)
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );

    // Another master key.
    let other = Keyring::with_key(MasterKey::generate().unwrap());
    assert!(other.open_secret(app, "TOKEN", 1, &sealed).is_err());

    // Two seals of one value differ (random keys and nonces).
    let again = keyring.seal(app, "TOKEN", 1, "s3cr3t").unwrap();
    assert_ne!(again.ciphertext, sealed.ciphertext);
    assert_ne!(again.wrapped_key, sealed.wrapped_key);
}

#[test]
fn the_keyring_is_kept_in_private_files() {
    let dir = tempfile::tempdir().unwrap();
    let keys = dir.path().join("secrets");
    let first = Keyring::open(&keys).unwrap();
    let id = first.active().id().to_string();
    assert_eq!(id.len(), 16);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(keys.join("master.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Opened again: the same key.
    assert_eq!(Keyring::open(&keys).unwrap().active().id(), id);

    // Rotated: the old key retires, still opens, then is forgotten.
    let app = AppId::new();
    let sealed = first.seal(app, "A", 1, "value").unwrap();
    let mut keyring = Keyring::open(&keys).unwrap();
    keyring.rotate(None).unwrap();
    assert_ne!(keyring.active().id(), id);
    let reopened = Keyring::open(&keys).unwrap();
    assert_eq!(reopened.active().id(), keyring.active().id());
    assert_eq!(
        reopened.open_secret(app, "A", 1, &sealed).unwrap().expose(),
        "value"
    );
    let rewrapped = reopened.rewrap(&sealed).unwrap();
    assert_eq!(rewrapped.key_id, keyring.active().id());
    assert_eq!(rewrapped.ciphertext, sealed.ciphertext);

    keyring.forget_retired().unwrap();
    let last = Keyring::open(&keys).unwrap();
    assert!(last.open_secret(app, "A", 1, &sealed).is_err());
    assert_eq!(
        last.open_secret(app, "A", 1, &rewrapped).unwrap().expose(),
        "value"
    );

    // A damaged key file is refused.
    std::fs::write(keys.join("master.key"), "not a key").unwrap();
    assert_eq!(Keyring::open(&keys).unwrap_err().kind(), ErrorKind::Config);
}

#[tokio::test]
async fn set_get_list_values_delete() {
    let (_dir, stores, api, web) = world().await;
    let vault = Vault::new(
        stores.clone(),
        Keyring::with_key(MasterKey::generate().unwrap()),
    );

    assert_eq!(
        vault
            .set(api, "DATABASE_URL", &secret("postgres://a"), None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        vault
            .set(api, "API_KEY", &secret("key-one"), None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        vault
            .set(api, "API_KEY", &secret("key-two"), None)
            .await
            .unwrap(),
        2
    );
    vault
        .set(web, "API_KEY", &secret("web-key"), None)
        .await
        .unwrap();

    assert_eq!(vault.get(api, "API_KEY").await.unwrap().expose(), "key-two");
    assert_eq!(vault.get(web, "API_KEY").await.unwrap().expose(), "web-key");
    assert_eq!(
        vault.get(api, "NONE").await.unwrap_err().kind(),
        ErrorKind::NotFound
    );

    // Nothing in the database is the value.
    for record in stores.secrets().all().await.unwrap() {
        for text in [&record.ciphertext, &record.wrapped_key] {
            assert!(!text.contains("key-") && !text.contains("postgres:"));
        }
    }

    let list = vault.list(api).await.unwrap();
    let names: Vec<_> = list
        .iter()
        .map(|i| (i.name.as_str(), i.version, i.versions))
        .collect();
    assert_eq!(names, [("API_KEY", 2, 2), ("DATABASE_URL", 1, 1)]);
    let shown = serde_json::to_string(&list).unwrap();
    assert!(!shown.contains("key-") && !shown.contains("postgres:"));

    let values = vault.values(api).await.unwrap();
    assert_eq!(values.len(), 2);
    assert_eq!(values["API_KEY"], "key-two");
    assert_eq!(values["DATABASE_URL"], "postgres://a");

    assert!(vault.delete(api, "API_KEY").await.unwrap());
    assert!(!vault.delete(api, "API_KEY").await.unwrap());
    assert_eq!(vault.values(api).await.unwrap().len(), 1);
    assert_eq!(vault.get(web, "API_KEY").await.unwrap().expose(), "web-key");
}

#[tokio::test]
async fn what_is_refused() {
    let (_dir, stores, api, _) = world().await;
    let vault = Vault::new(stores, Keyring::with_key(MasterKey::generate().unwrap()));
    for name in ["", "1ABC", "A-B", "A B", &"A".repeat(200)] {
        assert_eq!(
            vault
                .set(api, name, &secret("v"), None)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput,
            "{name:?}"
        );
    }
    let big = "x".repeat(MAX_VALUE + 1);
    assert_eq!(
        vault
            .set(api, "BIG", &secret(&big), None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
}

#[tokio::test]
async fn old_versions_are_pruned() {
    let (_dir, stores, api, _) = world().await;
    let vault = Vault::new(
        stores.clone(),
        Keyring::with_key(MasterKey::generate().unwrap()),
    );
    for i in 1..=8 {
        vault
            .set(api, "TOKEN", &secret(&format!("v{i}")), None)
            .await
            .unwrap();
    }
    let versions: Vec<i64> = stores
        .secrets()
        .of_app(api)
        .await
        .unwrap()
        .iter()
        .map(|r| r.version)
        .collect();
    assert_eq!(versions, [8, 7, 6, 5, 4]);
    assert_eq!(vault.get(api, "TOKEN").await.unwrap().expose(), "v8");
    // Numbering goes on after pruning.
    assert_eq!(
        vault.set(api, "TOKEN", &secret("v9"), None).await.unwrap(),
        9
    );
}

#[tokio::test]
async fn rotating_the_master_key_wraps_again_without_touching_values() {
    let (dir, stores, api, web) = world().await;
    let keys = dir.path().join("secrets");
    let vault = Vault::new(stores.clone(), Keyring::open(&keys).unwrap());
    vault.set(api, "A", &secret("one"), None).await.unwrap();
    vault.set(api, "A", &secret("two"), None).await.unwrap();
    vault.set(web, "B", &secret("three"), None).await.unwrap();
    let before = stores.secrets().all().await.unwrap();
    let old_key = before[0].key_id.clone();

    let given = MasterKey::generate().unwrap();
    let new_id = given.id().to_string();
    assert_eq!(vault.rotate_master_key(Some(given)).await.unwrap(), 3);

    let after = stores.secrets().all().await.unwrap();
    for record in &after {
        assert_eq!(record.key_id, new_id);
        let old = before.iter().find(|r| r.id == record.id).unwrap();
        assert_eq!(record.ciphertext, old.ciphertext);
        assert_ne!(record.wrapped_key, old.wrapped_key);
    }
    assert_eq!(vault.get(api, "A").await.unwrap().expose(), "two");
    assert_eq!(vault.get(web, "B").await.unwrap().expose(), "three");

    // A restart finds the new key, and the old one is gone.
    let restarted = Vault::new(stores.clone(), Keyring::open(&keys).unwrap());
    assert_eq!(restarted.get(api, "A").await.unwrap().expose(), "two");
    assert!(
        !std::fs::read_dir(&keys)
            .unwrap()
            .any(|e| { e.unwrap().file_name().to_string_lossy().contains(&old_key) })
    );

    // Rotating again with nothing to do.
    assert_eq!(restarted.rotate_master_key(None).await.unwrap(), 3);
    assert_eq!(restarted.rotate_master_key(None).await.unwrap(), 3);
    assert_eq!(restarted.get(web, "B").await.unwrap().expose(), "three");
}

#[test]
fn a_master_key_never_shows() {
    let key = MasterKey::from_bytes([7; 32]);
    let shown = format!("{key:?} {:?}", Keyring::with_key(key.clone()));
    assert!(!shown.contains(&"07".repeat(32)));
    assert!(shown.contains(key.id()));
}

#[tokio::test]
async fn an_environment_has_its_own_values_over_the_shared_ones() {
    let (dir, stores, api, _) = world().await;
    let vault = Vault::new(stores, Keyring::open(&dir.path().join("keys")).unwrap());
    vault
        .set(api, "API_KEY", &secret("shared"), None)
        .await
        .unwrap();
    vault
        .set(api, "ONLY_SHARED", &secret("both"), None)
        .await
        .unwrap();
    vault
        .set(api, "API_KEY@staging", &secret("staging-key"), None)
        .await
        .unwrap();
    vault
        .set(api, "DEBUG_TOKEN@staging", &secret("dbg"), None)
        .await
        .unwrap();
    vault
        .set(api, "API_KEY@preview-1", &secret("preview"), None)
        .await
        .unwrap();

    let production = vault.values(api).await.unwrap();
    assert_eq!(
        production,
        [
            ("API_KEY".to_owned(), "shared".to_owned()),
            ("ONLY_SHARED".to_owned(), "both".to_owned())
        ]
        .into()
    );
    let staging = vault.values_for(api, "staging").await.unwrap();
    assert_eq!(staging.get("API_KEY").unwrap(), "staging-key");
    assert_eq!(staging.get("DEBUG_TOKEN").unwrap(), "dbg");
    assert_eq!(staging.get("ONLY_SHARED").unwrap(), "both");
    assert_eq!(staging.len(), 3);
    assert_eq!(
        vault
            .values_for(api, "preview-1")
            .await
            .unwrap()
            .get("API_KEY")
            .unwrap(),
        "preview"
    );

    // What a scoped name may be.
    for bad in [
        "API_KEY@",
        "API_KEY@Staging",
        "@staging",
        "API_KEY@stag@ing",
        "A@-x",
    ] {
        assert!(
            vault.set(api, bad, &secret("x"), None).await.is_err(),
            "{bad}"
        );
    }
}
