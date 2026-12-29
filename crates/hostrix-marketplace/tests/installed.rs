//! What is installed, on a server that only pretends.
#![allow(missing_docs, clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use hostrix_contracts::cloud::{Capacity, DatabaseHost, DatabaseSpec, Engine};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::installation::InstallationState as State;
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::models::{Installation, RunStatus, Trigger, User};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_databases::simulated::SimulatedServer;
use hostrix_databases::{Databases, Parts as DatabaseParts};
use hostrix_marketplace::{Home, Marketplace, Order, Parts, Platform, Publisher, databases_of};
use hostrix_secrets::{Keyring, MasterKey, Vault};
use hostrix_storage::Storage;
use hostrix_templates::service::Edition;
use hostrix_update::listing::{Item, Offered, publish};
use hostrix_update::{DirReleases, Keys, ReleaseKey};

/// What a server does, written down.
#[derive(Debug, Default)]
struct Server {
    did: Mutex<Vec<String>>,
    runs: Mutex<BTreeSet<AppId>>,
    /// Why nothing is copied.
    full: Mutex<Option<String>>,
}

impl Server {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.did.lock().unwrap())
    }

    fn did(&self, what: impl Into<String>) {
        self.did.lock().unwrap().push(what.into());
    }
}

#[async_trait::async_trait]
impl Platform for Server {
    async fn back_up(&self, _: AppId) -> HostrixResult<Option<String>> {
        if let Some(why) = self.full.lock().unwrap().clone() {
            return Err(HostrixError::Unavailable(why));
        }
        self.did("backup");
        Ok(Some("copy-1".into()))
    }

    async fn restore(&self, _: AppId, backup: &str) -> HostrixResult<()> {
        self.did(format!("restore {backup}"));
        Ok(())
    }

    fn running(&self, app: AppId) -> usize {
        usize::from(self.runs.lock().unwrap().contains(&app))
    }

    async fn forget(&self, _: AppId) -> HostrixResult<()> {
        self.did("images forgotten");
        Ok(())
    }
}

/// The deployments asked for: made by the test.
#[derive(Default)]
struct Bus(Mutex<Vec<(AppId, String)>>);

impl EventSink for Bus {
    fn publish(&self, event: Event) {
        if let EventKind::DeployRequested { commit, .. } = event.kind {
            let asked = (event.app.unwrap(), commit.unwrap());
            self.0.lock().unwrap().push(asked);
        }
    }
}

struct World {
    marketplace: Marketplace,
    stores: Stores,
    vault: Vault,
    databases: Databases,
    engines: SimulatedServer,
    server: Arc<Server>,
    bus: Arc<Bus>,
    storage: Storage,
    home: Home,
    key: ReleaseKey,
    _dir: tempfile::TempDir,
}

/// A service of a publisher, `notes`, at `version`.
fn notes(version: &str, more: &str) -> Edition {
    let digest = "a".repeat(64);
    let files = BTreeMap::from([
        (
            "service.json".to_owned(),
            format!(
                r#"{{"format":1,"name":"notes","version":"{version}","title":"Notes","category":"notes",
                "about":{{"en":"Notes","fr":"Notes","es":"Notas"}},"site":"https://example.org","licence":"MIT",
                "databases":[{{"engine":"postgresql","secret":"DATABASE_URL"}}],
                "settings":[{{"name":"ADMIN_PASSWORD","about":{{"en":"a","fr":"a","es":"a"}},"generate":24,"told":true}}{more}],
                "first":{{"en":"Open it","fr":"Ouvre-le","es":"Ábrelo"}}}}"#
            ),
        ),
        (
            "hostrix.toml".to_owned(),
            "[app]\nmode = \"container\"\n[run]\nmemory_mib = 128\nvolumes = { data = \"/data\" }\n".to_owned(),
        ),
        (
            "Dockerfile".to_owned(),
            format!("FROM docker.io/acme/notes:{version}@sha256:{digest}\n"),
        ),
    ]);
    files.try_into().unwrap()
}

fn offer(dir: &Path, key: &ReleaseKey, edition: &Edition) {
    let service = edition.service().unwrap();
    let item = Item {
        kind: Offered::Service,
        name: service.name.clone(),
        version: service.version.clone(),
        about: service.about.en.clone(),
        file: format!("{}-{}.hostrix-service", service.name, service.version),
        sha256: String::new(),
        bytes: 0,
    };
    publish(dir, vec![(item, edition.pack(key).unwrap())], key).unwrap();
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut options = DatabaseOptions::new(root.join("db"), root.join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let clock: SharedClock = Arc::new(SystemClock);
    let stores = Stores::new(Arc::new(db), Arc::clone(&clock));
    let user: User = stores
        .users()
        .create(
            "ada@example.org",
            "Ada",
            hostrix_database::models::Role::Owner,
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".into(),
        )
        .await
        .unwrap();
    let organizations = stores.organizations();
    let acme = organizations.create("acme", "Acme", None).await.unwrap();
    let project = organizations
        .create_project(acme.id, "tools", None)
        .await
        .unwrap();
    let vault = Vault::new(
        stores.clone(),
        Keyring::with_key(MasterKey::generate().unwrap()),
    );
    let engines = SimulatedServer::new(Capacity {
        cpu_millis: 8000,
        memory_mib: 8192,
        disk_mib: 100_000,
        gpus: 0,
    });
    let bus = Arc::new(Bus::default());
    let databases = Databases::new(DatabaseParts {
        store: Arc::new(stores.resources()),
        hosts: BTreeMap::from([(
            "server".to_owned(),
            Arc::new(engines.clone()) as Arc<dyn DatabaseHost>,
        )]),
        others: None,
        vault: vault.clone(),
        network: None,
        keep_days: 7,
        events: Arc::clone(&bus) as Arc<dyn EventSink>,
        clock,
    });
    let (key, _) = ReleaseKey::generate().unwrap();
    offer(&root.join("offers"), &key, &notes("1.0.0", ""));
    let server = Arc::new(Server::default());
    let storage = Storage::new(root.join("volumes"), 1 << 30);
    let marketplace = Marketplace::new(Parts {
        stores: stores.clone(),
        vault: vault.clone(),
        databases: Some(databases.clone()),
        domains: None,
        storage: Some(storage.clone()),
        platform: Arc::clone(&server) as Arc<dyn Platform>,
        events: Arc::clone(&bus) as Arc<dyn EventSink>,
        publishers: vec![Publisher {
            name: "acme".into(),
            keys: Keys::parse(&[key.public()]).unwrap(),
            services: vec!["notes".into()],
            plugins: Vec::new(),
            from: Arc::new(DirReleases(root.join("offers"))),
        }],
    })
    .unwrap();
    World {
        marketplace,
        stores,
        vault,
        databases,
        engines,
        server,
        bus,
        storage,
        home: Home {
            organization: acme.id,
            project: project.id,
            by: user.id,
        },
        key,
        _dir: dir,
    }
}

impl World {
    fn order(&self, service: &str, name: &str) -> Order {
        Order {
            service: service.into(),
            name: name.into(),
            ..Order::default()
        }
    }

    async fn now(&self, id: InstallationId) -> Installation {
        self.stores.installations().get(id).await.unwrap()
    }

    /// Goes on until nothing moves any more.
    async fn settle(&self) {
        for _ in 0..6 {
            self.databases.settle().await.unwrap();
            self.marketplace.settle().await.unwrap();
        }
    }

    /// Makes the deployment asked for, or fails it.
    async fn deploy(&self, error: Option<&str>) -> String {
        let asked = std::mem::take(&mut *self.bus.0.lock().unwrap());
        assert_eq!(asked.len(), 1, "one deployment: {asked:?}");
        let (app, commit) = asked.into_iter().next().unwrap();
        let production = self.stores.environments().production(app).await.unwrap();
        let deployments = self.stores.deployments();
        let made = deployments
            .create(production.id, &commit, Trigger::Manual, None)
            .await
            .unwrap();
        // While it is made, nothing else is asked.
        self.marketplace.settle().await.unwrap();
        assert!(self.bus.0.lock().unwrap().is_empty());
        let status = match error {
            Some(_) => RunStatus::Failed,
            None => RunStatus::Succeeded,
        };
        if error.is_none() {
            let builds = self.stores.builds();
            let build = builds.create(app, &commit).await.unwrap();
            let artifact = hostrix_contracts::model::Artifact {
                build: build.id,
                location: "hostrix/notes".into(),
                sha256: "0".repeat(64),
                mode: hostrix_contracts::model::ExecutionMode::Container,
                start_command: None,
            };
            builds.finish(build.id, Ok(&artifact)).await.unwrap();
            let release = self
                .stores
                .releases()
                .create(production.id, build.id, &serde_json::json!({}))
                .await
                .unwrap();
            let environments = self.stores.environments();
            environments
                .set_current_release(production.id, release.id)
                .await
                .unwrap();
            self.server.runs.lock().unwrap().insert(app);
        }
        deployments
            .finish(made.id, status, None, error)
            .await
            .unwrap();
        self.settle().await;
        commit
    }

    async fn install_notes(&self) -> Installation {
        let mut order = self.order("notes", "my-notes");
        let read = self.marketplace.choose("notes", None).await.unwrap();
        order.digest = Some(read.edition.digest());
        let made = self.marketplace.install(self.home, order).await.unwrap();
        // The password made is said once: that of the secret.
        let made = {
            let kept = self.vault.get(made.installation.app, "ADMIN_PASSWORD");
            assert_eq!(
                made.told["ADMIN_PASSWORD"].expose(),
                kept.await.unwrap().expose()
            );
            assert!(!format!("{made:?}").contains(made.told["ADMIN_PASSWORD"].expose()));
            made.installation
        };
        self.settle().await;
        self.deploy(None).await;
        let made = self.now(made.id).await;
        assert_eq!((made.state, made.error.clone()), (State::Running, None));
        made
    }
}

#[tokio::test]
async fn a_service_is_installed_with_its_database_then_taken_away_whole() {
    let world = world().await;
    let made = world.install_notes().await;
    assert_eq!(made.publisher.as_deref(), Some("acme"));

    // Its secrets are there, its password one nobody chose.
    let secret = world.vault.get(made.app, "ADMIN_PASSWORD").await.unwrap();
    assert_eq!(secret.expose().len(), 24);
    let address = world.vault.get(made.app, "DATABASE_URL").await.unwrap();
    assert!(address.expose().starts_with("postgresql://"));
    let database = databases_of(&made).unwrap().remove(0);
    assert_eq!(
        (database.engine, database.name.as_str()),
        (Engine::Postgresql, "my-notes-db")
    );

    // What would go is said before.
    let volume = world.storage.ensure(made.app, "data").unwrap();
    std::fs::write(volume.join("note"), "hello").unwrap();
    let goes = world.marketplace.removal(&made).await.unwrap();
    assert_eq!(goes.volumes.len(), 1);
    assert_eq!(goes.databases, [database]);

    world.marketplace.remove(made.id, false).await.unwrap();
    world.settle().await;
    // Something of it runs still: its data is not pulled from under it.
    assert!(volume.is_dir());
    assert_eq!(world.now(made.id).await.state, State::Removing);
    world.server.runs.lock().unwrap().clear();
    world.settle().await;
    assert!(!volume.exists());
    assert!(world.databases.list(None).await.unwrap().is_empty());
    assert!(world.stores.installations().get(made.id).await.is_err());
    assert!(world.stores.apps().by_name("my-notes").await.is_err());
    assert_eq!(world.server.take(), ["images forgotten"]);
    // The name is free again.
    world.install_notes().await;
}

#[tokio::test]
async fn its_data_may_stay() {
    let world = world().await;
    let made = world.install_notes().await;
    let volume = world.storage.ensure(made.app, "data").unwrap();
    std::fs::write(volume.join("note"), "hello").unwrap();
    world.marketplace.remove(made.id, true).await.unwrap();
    world.server.runs.lock().unwrap().clear();
    world.settle().await;
    let aside = world.storage.deleted().unwrap();
    assert_eq!((aside[0].app, aside[0].until), (made.app, None));
    let left = world.databases.list(None).await.unwrap();
    let spec: DatabaseSpec = left[0].spec().unwrap();
    assert!(spec.apps.is_empty(), "nobody has its address any more");
    assert!(world.stores.installations().get(made.id).await.is_err());
}

#[tokio::test]
async fn an_update_copies_the_data_first_and_goes_back_with_it() {
    let world = world().await;
    let made = world.install_notes().await;
    let offers = world._dir.path().join("offers");
    let hint = r#",{"name":"THEME","about":{"en":"a","fr":"a","es":"a"},"default":"dark"}"#;
    offer(&offers, &world.key, &notes("1.1.0", hint));
    // Known at once by who asks again.
    let all = world.marketplace.catalogue(true).await.unwrap();
    assert!(all.troubles.is_empty(), "{:?}", all.troubles);
    assert_eq!(world.marketplace.versions("notes"), ["1.1.0", "1.0.0"]);

    let update = async |version| {
        let read = world.marketplace.choose("notes", version).await.unwrap();
        let digest = read.edition.digest();
        let marketplace = &world.marketplace;
        marketplace.update(made.id, version, Some(&digest)).await
    };
    // Not without a copy.
    *world.server.full.lock().unwrap() = Some("the disk is full".into());
    update(None).await.unwrap();
    world.settle().await;
    let now = world.now(made.id).await;
    assert_eq!((now.state, now.version.as_str()), (State::Running, "1.0.0"));
    assert!(now.error.unwrap().contains("the disk is full"));
    assert!(world.bus.0.lock().unwrap().is_empty());
    *world.server.full.lock().unwrap() = None;

    // One that does not start: the version before stays.
    update(None).await.unwrap();
    world.settle().await;
    assert_eq!(world.now(made.id).await.state, State::Updating);
    // Nothing else is asked of it meanwhile.
    assert!(world.marketplace.go_back(made.id, false).await.is_err());
    world.deploy(Some("it does not answer")).await;
    let now = world.now(made.id).await;
    assert_eq!((now.state, now.version.as_str()), (State::Running, "1.0.0"));
    assert!(now.error.unwrap().contains("1.1.0 did not start"));

    // One that does; the setting it adds has its value.
    update(None).await.unwrap();
    world.settle().await;
    let new = world.deploy(None).await;
    let now = world.now(made.id).await;
    assert_eq!((now.state, now.version.as_str()), (State::Running, "1.1.0"));
    assert_eq!(now.error, None);
    let production = world
        .stores
        .environments()
        .production(made.app)
        .await
        .unwrap();
    let settings = world
        .stores
        .environments()
        .settings(production.id)
        .await
        .unwrap();
    assert!(settings.env.contains("dark"));
    assert_eq!(world.server.take(), ["backup", "backup"]);
    assert!(update(Some("1.0.0")).await.is_err(), "that is going back");

    // Back, with the data as it was.
    let back = world.marketplace.go_back(made.id, true).await.unwrap();
    assert_eq!(back.state, State::Restoring);
    world.settle().await;
    let id = databases_of(&back).unwrap()[0].id;
    assert_eq!(world.engines.restored(id).len(), 1, "once");
    assert_eq!(world.server.take(), ["restore copy-1"]);
    let old = world.deploy(None).await;
    assert_ne!(old, new);
    let now = world.now(made.id).await;
    assert_eq!((now.state, now.version.as_str()), (State::Running, "1.0.0"));
    assert!(
        world.marketplace.go_back(made.id, false).await.is_err(),
        "once"
    );
}

#[tokio::test]
async fn what_was_not_read_is_not_installed() {
    let world = world().await;
    let install = async |order| world.marketplace.install(world.home, order).await;
    // Not from HOSTRIX: only with the digest of what was read.
    let error = install(world.order("notes", "a")).await.unwrap_err();
    assert!(error.to_string().contains("digest"), "{error}");
    let mut order = world.order("notes", "a");
    order.digest = Some("0".repeat(64));
    assert!(install(order).await.is_err());
    // Nor a setting it does not have, nor a name that is not one.
    let mut order = world.order("ntfy", "alerts");
    order
        .settings
        .insert("PATH".into(), Secret::new("x".into()));
    assert!(install(order).await.is_err());
    assert!(install(world.order("ntfy", "Alerts!")).await.is_err());
    assert!(install(world.order("ntfy", &"a".repeat(29))).await.is_err());
    assert!(install(world.order("nothing", "a")).await.is_err());
    // Nothing is left of any of them.
    assert!(world.stores.apps().list().await.unwrap().is_empty());
    assert!(world.databases.list(None).await.unwrap().is_empty());

    // From HOSTRIX, one click.
    install(world.order("ntfy", "alerts")).await.unwrap();
    assert!(
        install(world.order("ntfy", "alerts")).await.is_err(),
        "its name is taken"
    );
}

#[tokio::test]
async fn an_infrastructure_is_installed_whole_or_not_at_all() {
    let world = world().await;
    let what = hostrix_templates::service::infrastructure("web-app").unwrap();
    let marketplace = &world.marketplace;
    let made = marketplace
        .install_all(world.home, &what, "shop")
        .await
        .unwrap();
    let made: Vec<_> = made.into_iter().map(|one| one.installation).collect();
    let names: Vec<_> = made.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["shop-web"]);
    world.settle().await;
    let databases = databases_of(&made[0]).unwrap();
    assert_eq!(databases.len(), 2);
    let cache = world.vault.get(made[0].app, "REDIS_URL").await.unwrap();
    assert!(cache.expose().starts_with("redis://"));
    world.deploy(None).await;
    assert_eq!(world.now(made[0].id).await.state, State::Running);

    // The second part cannot be made: the first is taken away.
    let what = hostrix_templates::service::infrastructure("watch").unwrap();
    let taken = hostrix_database::stores::NewApp::new("home-alerts");
    world.stores.apps().create(taken).await.unwrap();
    assert!(
        marketplace
            .install_all(world.home, &what, "home")
            .await
            .is_err()
    );
    world.settle().await;
    let left: Vec<_> = world.stores.apps().list().await.unwrap();
    assert_eq!(left.len(), 2, "{left:?}");
}

#[tokio::test]
async fn an_application_deleted_by_itself_is_forgotten() {
    let world = world().await;
    let made = world.install_notes().await;
    world.stores.apps().delete(made.app).await.unwrap();
    world.settle().await;
    assert!(world.stores.installations().get(made.id).await.is_err());
    // Nobody asked for its data to go.
    assert_eq!(world.databases.list(None).await.unwrap().len(), 1);
}
