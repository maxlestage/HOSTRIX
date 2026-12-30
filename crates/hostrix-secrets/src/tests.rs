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

    keyring.forget_retired(|_| true).unwrap();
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

    assert!(vault.delete(api, "API_KEY", None).await.unwrap());
    assert!(!vault.delete(api, "API_KEY", None).await.unwrap());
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
    let rotated = vault.rotate_master_key(Some(given)).await.unwrap();
    assert_eq!((rotated.wrapped, &rotated.id), (3, &new_id));
    assert_eq!(rotated.before, old_key);

    let after = stores.secrets().all().await.unwrap();
    for record in &after {
        assert_eq!(record.key_id, new_id);
        let old = before.iter().find(|r| r.id == record.id).unwrap();
        assert_eq!(record.ciphertext, old.ciphertext);
        assert_ne!(record.wrapped_key, old.wrapped_key);
    }
    assert_eq!(vault.get(api, "A").await.unwrap().expose(), "two");
    assert_eq!(vault.get(web, "B").await.unwrap().expose(), "three");

    // A restart finds the new key; the old one still opens a backup.
    let on_disk = || {
        let files = std::fs::read_dir(&keys).unwrap();
        files
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("retired-")
            })
            .count()
    };
    assert_eq!(on_disk(), 1);
    for record in before {
        stores.secrets().update(record).await.unwrap();
    }
    let restarted = Vault::new(stores.clone(), Keyring::open(&keys).unwrap());
    assert_eq!(restarted.get(api, "A").await.unwrap().expose(), "two");
    // What came back is wrapped with the key of now, at the start.
    assert_eq!(restarted.settle().await.unwrap(), 3);
    assert_eq!(restarted.settle().await.unwrap(), 0);
    let known = restarted.master_keys().await.unwrap();
    let seen: Vec<_> = known.iter().map(|k| (&*k.id, k.active, k.wraps)).collect();
    assert_eq!(seen, [(&*new_id, true, 3), (&*old_key, false, 0)]);

    // Forgotten when it is asked, or once it is old enough.
    let now = stores.now();
    let none = restarted.forget_retired(Some(now - chrono::Duration::days(1)));
    assert!(none.await.unwrap().is_empty());
    assert_eq!(restarted.forget_retired(None).await.unwrap(), [old_key]);
    assert_eq!(on_disk(), 0);

    // Rotating again with nothing to do.
    let again = restarted.rotate_master_key(None).await.unwrap();
    assert_eq!((again.wrapped, again.before), (3, new_id));
    assert_eq!(restarted.get(web, "B").await.unwrap().expose(), "three");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_written_while_the_master_key_turns_is_not_lost() {
    let (dir, stores, api, _) = world().await;
    let vault = Vault::new(stores, Keyring::open(&dir.path().join("secrets")).unwrap());
    let writer = tokio::spawn({
        let vault = vault.clone();
        async move {
            for n in 0..60 {
                let value = secret(&n.to_string());
                vault
                    .set(api, &format!("N{n}"), &value, None)
                    .await
                    .unwrap();
                vault.data_key(&format!("key {n}")).await.unwrap();
            }
        }
    });
    while !writer.is_finished() {
        vault.rotate_master_key(None).await.unwrap();
        vault.forget_retired(None).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    writer.await.unwrap();
    for n in 0..60 {
        let value = vault.get(api, &format!("N{n}")).await.unwrap();
        assert_eq!(value.expose(), &n.to_string());
        vault.data_key(&format!("key {n}")).await.unwrap();
    }
}

/// Read, then opened: the key it is wrapped with is not forgotten between.
#[tokio::test]
async fn what_is_read_waits_for_the_master_key_to_turn() {
    let (dir, stores, api, _) = world().await;
    let vault = Vault::new(stores, Keyring::open(&dir.path().join("secrets")).unwrap());
    vault.set(api, "A", &secret("one"), None).await.unwrap();
    vault.set(api, "A", &secret("two"), None).await.unwrap();
    vault.data_key("bucket").await.unwrap();
    let turning = vault.turning.write().await;
    let short = std::time::Duration::from_millis(50);
    let wait = |what: &'static str, done: bool| assert!(!done, "{what} does not wait");
    let read = tokio::time::timeout(short, vault.get(api, "A")).await;
    wait("get", read.is_ok());
    let read = tokio::time::timeout(short, vault.give(api, "production", Stage::Run)).await;
    wait("give", read.is_ok());
    let read = tokio::time::timeout(short, vault.data_key("bucket")).await;
    wait("data_key", read.is_ok());
    let read = tokio::time::timeout(short, vault.restore(api, "A", 1, None)).await;
    wait("restore", read.is_ok());
    drop(turning);
    vault.restore(api, "A", 1, None).await.unwrap();
    assert_eq!(vault.get(api, "A").await.unwrap().expose(), "one");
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

#[tokio::test]
async fn a_project_gives_its_secrets_to_its_applications_below_their_own() {
    let (_dir, stores, api, web) = world().await;
    let vault = vault(&stores);
    let organizations = stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap().id;
    let shop = organizations
        .create_project(acme, "shop", None)
        .await
        .unwrap()
        .id;
    let set = async |app: AppId, name: &str, value: &str| {
        vault.set(app, name, &secret(value), None).await.unwrap();
    };
    set(shop.vault(), "API_KEY", "of-the-project").await;
    set(shop.vault(), "MAIL_KEY", "mail").await;
    set(api, "API_KEY", "of-api").await;
    // In no project, nothing is given.
    assert_eq!(vault.values(web).await.unwrap(), BTreeMap::new());
    for app in [api, web] {
        organizations.put(app, Some(shop)).await.unwrap();
    }
    let value = |values: &BTreeMap<String, String>, name: &str| values[name].clone();
    let of_api = vault.values(api).await.unwrap();
    assert_eq!(value(&of_api, "API_KEY"), "of-api");
    assert_eq!(value(&of_api, "MAIL_KEY"), "mail");
    let of_web = vault.values_for(web, "staging").await.unwrap();
    assert_eq!(value(&of_web, "API_KEY"), "of-the-project");

    // Said by where it comes from; what the application writes plainly wins.
    let mut given = vault.give(web, "production", Stage::Run).await.unwrap();
    assert_eq!(given.names.given["API_KEY"], ("project:API_KEY".into(), 1));
    given.yield_to(&["API_KEY".to_owned()].into());
    assert_eq!(given.names.of_project(), ["MAIL_KEY".to_owned()].into());
    assert_eq!(given.values.len(), 1);
    let mut given = vault.give(api, "production", Stage::Run).await.unwrap();
    given.yield_to(&["API_KEY".to_owned()].into());
    assert_eq!(given.values.len(), 2, "a secret of its own stays");

    // They open with another master key, and go with the project.
    vault.rotate_master_key(None).await.unwrap();
    assert_eq!(vault.values(web).await.unwrap().len(), 2);
    for app in [api, web] {
        organizations.put(app, None).await.unwrap();
    }
    organizations.delete_project(shop).await.unwrap();
    assert!(vault.list(shop.vault()).await.unwrap().is_empty());
    assert_eq!(vault.list(api).await.unwrap().len(), 1);
}

fn vault(stores: &Stores) -> Vault {
    Vault::new(
        stores.clone(),
        Keyring::with_key(MasterKey::generate().unwrap()),
    )
}

#[tokio::test]
async fn a_secret_is_given_only_where_it_is_needed() {
    let (_dir, stores, api, _) = world().await;
    let vault = vault(&stores);
    for (name, value) in [
        ("DATABASE_URL", "postgres://live"),
        ("NPM_TOKEN", "npm-token-1"),
        ("SENTRY_DSN", "dsn-shared"),
        ("SENTRY_DSN@staging", "dsn-staging"),
    ] {
        vault.set(api, name, &secret(value), None).await.unwrap();
    }
    // To the instances, unless decided otherwise.
    let build = vault.names(api, "production", Stage::Build).await.unwrap();
    assert!(build.given.is_empty());
    let run = vault.give(api, "production", Stage::Run).await.unwrap();
    assert_eq!(run.values.len(), 3);

    vault
        .set_use(api, "NPM_TOKEN", Uses::of(&[Stage::Build]).unwrap(), None)
        .await
        .unwrap();
    vault
        .set_use(
            api,
            "SENTRY_DSN@staging",
            Uses::of(&[Stage::Build, Stage::Run]).unwrap(),
            None,
        )
        .await
        .unwrap();
    let build = vault.give(api, "production", Stage::Build).await.unwrap();
    assert_eq!(
        build.values,
        BTreeMap::from([("NPM_TOKEN".to_owned(), "npm-token-1".to_owned())])
    );
    let run = vault.give(api, "production", Stage::Run).await.unwrap();
    assert_eq!(
        run.names.variables().into_iter().collect::<Vec<_>>(),
        ["DATABASE_URL", "SENTRY_DSN"]
    );
    // Each environment has its own, given when its own says.
    let build = vault.give(api, "staging", Stage::Build).await.unwrap();
    assert_eq!(build.values["SENTRY_DSN"], "dsn-staging");
    assert_eq!(
        build.names.given["SENTRY_DSN"],
        ("SENTRY_DSN@staging".to_owned(), 1)
    );
    assert_eq!(build.values.len(), 2);
    // Names and versions are known without a value.
    let names = vault.names(api, "staging", Stage::Build).await.unwrap();
    assert_eq!(names, build.names);
    assert_eq!(
        names.versions(),
        [
            ("NPM_TOKEN".to_owned(), 1),
            ("SENTRY_DSN@staging".to_owned(), 1)
        ]
    );
    // What the instances are given is hidden in the lines they write;
    // what the builds are given is hidden by the build log itself.
    let masks = Masks::default();
    let telling = vault.clone().masking(masks.clone());
    telling.give(api, "production", Stage::Build).await.unwrap();
    assert_eq!(masks.mask(api, "npm-token-1"), "npm-token-1");
    telling.give(api, "production", Stage::Run).await.unwrap();
    assert_eq!(
        masks.mask(api, "using postgres://live and dsn-shared"),
        "using *** and ***"
    );
    stores.environments().create(api, "staging").await.unwrap();
    assert_eq!(masks.mask(api, "dsn-staging"), "dsn-staging");
    // A server that starts hides what runs: the environments with a
    // release (none here yet).
    assert_eq!(telling.mask_what_runs().await.unwrap(), 0);

    // What is given never shows when printed.
    let printed = format!("{build:?}");
    assert!(printed.contains("NPM_TOKEN") && !printed.contains("npm-token"));
    assert!(!printed.contains("dsn-"), "{printed}");

    let listed = vault.list(api).await.unwrap();
    let at: Vec<_> = listed
        .iter()
        .map(|s| (s.name.as_str(), s.at.clone()))
        .collect();
    assert_eq!(
        at,
        [
            ("DATABASE_URL", vec![Stage::Run]),
            ("NPM_TOKEN", vec![Stage::Build]),
            ("SENTRY_DSN", vec![Stage::Run]),
            ("SENTRY_DSN@staging", vec![Stage::Build, Stage::Run]),
        ]
    );
    // Nowhere is not a choice; nor is a secret that does not exist.
    assert_eq!(Uses::of(&[]).unwrap_err().kind(), ErrorKind::InvalidInput);
    let nothing = vault.set_use(api, "NOTHING", Uses::default(), None).await;
    assert_eq!(nothing.unwrap_err().kind(), ErrorKind::NotFound);
    // Deleted, a secret forgets where it went: set again, to the instances.
    vault.delete(api, "NPM_TOKEN", None).await.unwrap();
    vault
        .set(api, "NPM_TOKEN", &secret("npm-token-2"), None)
        .await
        .unwrap();
    let build = vault.names(api, "production", Stage::Build).await.unwrap();
    assert!(build.given.is_empty());
}

#[tokio::test]
async fn a_revoked_version_is_erased_and_given_to_nothing() {
    let (_dir, stores, api, _) = world().await;
    let vault = vault(&stores);
    for value in ["tok-first-1", "tok-second-2", "tok-third-3"] {
        vault.set(api, "TOKEN", &secret(value), None).await.unwrap();
    }
    vault
        .set(api, "OTHER", &secret("other-value"), None)
        .await
        .unwrap();
    // Production started with the second version, staging with the third.
    let mut names = vault.names(api, "production", Stage::Run).await.unwrap();
    names.given.insert("TOKEN".into(), ("TOKEN".into(), 2));
    vault
        .remember_given(api, "production", &names)
        .await
        .unwrap();
    stores.environments().create(api, "staging").await.unwrap();
    let names = vault.names(api, "staging", Stage::Run).await.unwrap();
    vault.remember_given(api, "staging", &names).await.unwrap();
    // An environment gone holds nothing.
    vault
        .remember_given(api, "preview-1", &names)
        .await
        .unwrap();

    let listed = vault.list(api).await.unwrap();
    assert!(listed.iter().any(|s| s.name == "TOKEN" && s.replaced == 2));
    // What was replaced is revoked: erased, the current value still given.
    let revoked = vault
        .revoke(api, "TOKEN", Revoke::Older, None)
        .await
        .unwrap();
    assert_eq!(revoked.versions, [2, 1]);
    assert_eq!(revoked.held_by, ["production"]);
    let listed = vault.list(api).await.unwrap();
    let one = listed.iter().find(|s| s.name == "TOKEN").unwrap();
    assert_eq!((one.versions, one.replaced, one.revoked), (3, 0, false));
    for record in stores.secrets().versions(api, "TOKEN").await.unwrap() {
        let erased = record.ciphertext.is_empty() && record.wrapped_key.is_empty();
        assert_eq!(erased, record.version < 3, "version {}", record.version);
    }
    assert_eq!(vault.values(api).await.unwrap()["TOKEN"], "tok-third-3");
    // Once more revokes nothing more.
    let again = vault
        .revoke(api, "TOKEN", Revoke::Older, None)
        .await
        .unwrap();
    assert!(again.versions.is_empty());
    assert_eq!(again.held_by, ["production"]);
    // A value gone is not restored.
    let gone = vault.restore(api, "TOKEN", 2, None).await.unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::Conflict);
    assert!(gone.to_string().contains("its value is gone"), "{gone}");

    // Started again with the current version, production holds nothing
    // revoked.
    let names = vault.names(api, "production", Stage::Run).await.unwrap();
    vault
        .remember_given(api, "production", &names)
        .await
        .unwrap();
    let again = vault
        .revoke(api, "TOKEN", Revoke::Older, None)
        .await
        .unwrap();
    assert!(again.held_by.is_empty());

    // The current one revoked: the secret is given to nothing, and says so.
    let revoked = vault
        .revoke(api, "TOKEN", Revoke::Version(3), None)
        .await
        .unwrap();
    assert_eq!(revoked.versions, [3]);
    assert_eq!(revoked.held_by, ["production", "staging"]);
    let given = vault.give(api, "production", Stage::Run).await.unwrap();
    assert_eq!(given.values.keys().collect::<Vec<_>>(), ["OTHER"]);
    assert_eq!(given.names.revoked.iter().collect::<Vec<_>>(), ["TOKEN"]);
    let refused = vault.get(api, "TOKEN").await.unwrap_err();
    assert!(refused.to_string().contains("was revoked"), "{refused}");
    let listed = vault.list(api).await.unwrap();
    assert!(listed.iter().any(|s| s.name == "TOKEN" && s.revoked));
    assert!(listed.iter().any(|s| s.name == "OTHER" && !s.revoked));

    // The master key rotates over what is left.
    assert_eq!(vault.rotate_master_key(None).await.unwrap().wrapped, 1);

    // Set again, it is given again, under a number never used.
    let version = vault.set(api, "TOKEN", &secret("tok-fourth-4"), None).await;
    assert_eq!(version.unwrap(), 4);
    assert_eq!(vault.values(api).await.unwrap()["TOKEN"], "tok-fourth-4");

    // What does not exist is not revoked.
    for (name, which) in [("TOKEN", Revoke::Version(9)), ("NOTHING", Revoke::All)] {
        let missing = vault.revoke(api, name, which, None).await.unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound, "{name}");
    }
    let all = vault.revoke(api, "OTHER", Revoke::All, None).await.unwrap();
    assert_eq!(all.versions, [1]);
}

#[tokio::test]
async fn the_history_of_a_secret_outlives_its_versions() {
    let (_dir, stores, api, web) = world().await;
    let vault = vault(&stores);
    let ana = stores
        .users()
        .create(
            "ana@example.com",
            "Ana",
            hostrix_database::models::Role::Developer,
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".to_owned(),
        )
        .await
        .unwrap()
        .id;
    vault
        .set(api, "TOKEN", &secret("tok-first-1"), Some(ana))
        .await
        .unwrap();
    vault
        .set(api, "TOKEN", &secret("tok-second-2"), None)
        .await
        .unwrap();
    // The first value again, as a third version: it never left the vault.
    assert_eq!(vault.restore(api, "TOKEN", 1, Some(ana)).await.unwrap(), 3);
    assert_eq!(
        vault.get(api, "TOKEN").await.unwrap().expose(),
        "tok-first-1"
    );
    let current = vault.restore(api, "TOKEN", 3, None).await.unwrap_err();
    assert_eq!(current.kind(), ErrorKind::Conflict);
    let unknown = vault.restore(api, "TOKEN", 8, None).await.unwrap_err();
    assert_eq!(unknown.kind(), ErrorKind::NotFound);
    vault
        .set_use(
            api,
            "TOKEN",
            Uses::of(&[Stage::Build, Stage::Run]).unwrap(),
            Some(ana),
        )
        .await
        .unwrap();
    // The same choice again is not an event.
    vault
        .set_use(
            api,
            "TOKEN",
            Uses::of(&[Stage::Build, Stage::Run]).unwrap(),
            Some(ana),
        )
        .await
        .unwrap();
    vault
        .revoke(api, "TOKEN", Revoke::Version(2), Some(ana))
        .await
        .unwrap();
    let names = vault.names(api, "production", Stage::Run).await.unwrap();
    vault
        .remember_given(api, "production", &names)
        .await
        .unwrap();

    let known = vault.history(api, "TOKEN").await.unwrap();
    assert_eq!(known.at, [Stage::Build, Stage::Run]);
    let versions: Vec<_> = known
        .versions
        .iter()
        .map(|v| (v.version, v.revoked))
        .collect();
    assert_eq!(versions, [(3, false), (2, true), (1, false)]);
    assert_eq!(known.versions[2].set_by, Some(ana));
    assert_eq!(known.held.len(), 1);
    assert_eq!(
        (
            known.held[0].environment.as_str(),
            known.held[0].version,
            known.held[0].revoked
        ),
        ("production", 3, false)
    );
    let told: Vec<_> = known
        .history
        .iter()
        .map(|e| {
            (
                e.action.as_str(),
                e.version,
                e.note.as_str(),
                e.by.is_some(),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            ("revoke", Some(2), "", true),
            ("use", None, "build, run", true),
            ("restore", Some(3), "from version 1", true),
            ("set", Some(2), "", false),
            ("set", Some(1), "", true),
        ]
    );
    let shown = serde_json::to_string(&known).unwrap();
    assert!(!shown.contains("tok-"), "{shown}");

    // Deleted, its history stays, and its numbers are not used again.
    assert!(vault.delete(api, "TOKEN", Some(ana)).await.unwrap());
    let known = vault.history(api, "TOKEN").await.unwrap();
    assert!(known.versions.is_empty() && known.held.is_empty());
    assert_eq!(known.history[0].action, "delete");
    assert_eq!(known.history.len(), 6);
    assert_eq!(
        vault
            .set(api, "TOKEN", &secret("tok-new"), None)
            .await
            .unwrap(),
        4
    );
    // Each application has its own.
    let other = vault.history(web, "TOKEN").await.unwrap_err();
    assert_eq!(other.kind(), ErrorKind::NotFound);
    // With its application, everything goes.
    stores.apps().delete(api).await.unwrap();
    assert!(stores.secrets().all().await.unwrap().is_empty());
    assert!(
        stores
            .secrets()
            .history(api, "TOKEN")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(stores.secrets().given(api).await.unwrap().is_empty());
    assert!(stores.secrets().uses(api).await.unwrap().is_empty());
}

#[test]
fn a_key_is_drawn_at_random() {
    let one = made("JWT_SECRET").unwrap();
    assert_eq!(one.expose().len(), 64);
    assert!(one.expose().chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(one.expose(), made("JWT_SECRET").unwrap().expose());
    // As `php artisan key:generate` writes it.
    let laravel = made("APP_KEY").unwrap();
    let bytes = B64.decode(laravel.expose().strip_prefix("base64:").unwrap());
    assert_eq!(bytes.unwrap().len(), 32);
}
