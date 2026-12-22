#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};

use hostrix_core::ErrorKind;
use hostrix_core::clock::{Clock, ManualClock};
use hostrix_database::migrations;
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_events::{EventBus, Filter};
use hostrix_snapshot::NoFreezer;
use hostrix_storage::Storage;

use super::*;
use crate::{BackupKey, DirectoryTarget, Stored};

/// A folder that can be made unreachable.
#[derive(Debug)]
struct Flaky {
    folder: DirectoryTarget,
    down: AtomicBool,
}

#[async_trait::async_trait]
impl BackupTarget for Flaky {
    fn describe(&self) -> String {
        "a disk that comes and goes".into()
    }

    async fn put(&self, name: &str, from: &Path) -> HostrixResult<()> {
        if self.down.load(Ordering::SeqCst) {
            return Err(HostrixError::Unavailable("not mounted".into()));
        }
        self.folder.put(name, from).await
    }

    async fn get(&self, name: &str, to: &Path) -> HostrixResult<()> {
        self.folder.get(name, to).await
    }

    async fn list(&self) -> HostrixResult<Vec<Stored>> {
        self.folder.list().await
    }

    async fn delete(&self, name: &str) -> HostrixResult<()> {
        self.folder.delete(name).await
    }
}

struct World {
    dir: tempfile::TempDir,
    database: Arc<Database>,
    stores: Stores,
    storage: Storage,
    clock: Arc<ManualClock>,
    bus: Arc<EventBus>,
    near: Arc<Flaky>,
    server: Backups,
    apps: AppBackups,
    shop: AppId,
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let database = Arc::new(Database::open(o).unwrap());
    migrations::migrate(&database).await.unwrap();
    let clock = Arc::new(ManualClock::at("2026-12-20T00:00:00Z".parse().unwrap()));
    let stores = Stores::new(Arc::clone(&database), clock.clone());
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30);
    std::fs::write(
        storage.ensure(shop, "data").unwrap().join("orders"),
        "order 1",
    )
    .unwrap();
    let bus = EventBus::new(256, 256);
    let near = Arc::new(Flaky {
        folder: DirectoryTarget::new(dir.path().join("near")),
        down: AtomicBool::new(false),
    });
    let far = Arc::new(DirectoryTarget::new(dir.path().join("far")));
    let server = Backups::new(
        Snapshots::new(
            dir.path().join("snapshots"),
            storage.clone(),
            Arc::new(NoFreezer),
        ),
        vec![near.clone(), far.clone()],
        BackupKey::from_bytes([9; 32]),
        dir.path().join("work"),
        1,
        bus.clone(),
        clock.clone(),
    );
    let apps = AppBackups::new(
        &server,
        vec![
            Destination {
                name: "near".into(),
                target: near.clone(),
            },
            Destination {
                name: "far".into(),
                target: far,
            },
        ],
        stores.clone(),
    );
    World {
        dir,
        database,
        stores,
        storage,
        clock,
        bus,
        near,
        server,
        apps,
        shop,
    }
}

impl World {
    async fn follow(&self, every_hours: i64, keep_last: i64, destinations: &[&str]) {
        let names: Vec<String> = destinations.iter().map(ToString::to_string).collect();
        let mut policy = self.stores.backups().policy(self.shop).await.unwrap();
        policy.enabled = true;
        policy.every_hours = every_hours;
        policy.keep_last = keep_last;
        policy.keep_daily = 0;
        policy.keep_weekly = 0;
        policy.keep_monthly = 0;
        policy.destinations = self.apps.choose(&names).unwrap();
        self.stores.backups().set_policy(policy).await.unwrap();
    }

    fn pass(&self, hours: u64) {
        self.clock.advance(Duration::from_secs(hours * 3600));
    }

    /// The backups of applications in a folder, the oldest first.
    fn files(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.path().join(folder))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("app_"))
            .collect();
        names.sort();
        names
    }
}

#[tokio::test]
async fn an_application_is_backed_up_as_its_policy_says() {
    let w = world().await;
    // Nothing said: nothing made.
    assert_eq!(w.apps.standing(w.shop).await.unwrap().health, Health::Off);
    assert_eq!(w.apps.run_due().await.unwrap(), 0);

    w.follow(6, 2, &["near"]).await;
    let standing = w.apps.standing(w.shop).await.unwrap();
    assert_eq!(standing.health, Health::Waiting);
    assert_eq!(standing.next_at, Some(w.clock.now()));
    // The first one at once, the next ones when their time has come.
    assert_eq!(w.apps.run_due().await.unwrap(), 1);
    assert_eq!(w.apps.run_due().await.unwrap(), 0);
    w.pass(5);
    assert_eq!(w.apps.run_due().await.unwrap(), 0);
    w.pass(1);
    assert_eq!(w.apps.run_due().await.unwrap(), 1);
    let first = w.files("near");
    assert_eq!(first.len(), 2);
    // Two kept: the third one takes the place of the first.
    w.pass(6);
    assert_eq!(w.apps.run_due().await.unwrap(), 1);
    let kept = w.files("near");
    assert_eq!(kept.len(), 2);
    assert!(!kept.contains(&first[0]) && kept.contains(&first[1]));
    // Never where the policy does not say.
    assert!(w.files("far").is_empty());

    let standing = w.apps.standing(w.shop).await.unwrap();
    assert_eq!(standing.health, Health::Fine);
    assert_eq!(
        standing.next_at,
        Some(w.clock.now() + chrono::Duration::hours(6))
    );
    let names: Vec<&String> = standing.backups.iter().map(|b| &b.name).collect();
    assert_eq!(names, [&kept[1], &kept[0]]);
    assert!(standing.backups.iter().all(|b| b.kept_on == "near"));
    assert_eq!(
        w.bus.history(&Filter::all().kind("backup_completed")).len(),
        3
    );
    // Nothing is left on the server, readable or not.
    assert_eq!(
        std::fs::read_dir(w.dir.path().join("work/apps"))
            .unwrap()
            .count(),
        0
    );
    let raw = std::fs::read(w.dir.path().join("near").join(&kept[1])).unwrap();
    assert!(!raw.windows(7).any(|w| w == b"order 1"));

    // Late once twice its time has passed.
    w.pass(13);
    assert_eq!(w.apps.standing(w.shop).await.unwrap().health, Health::Late);
}

#[tokio::test]
async fn the_backups_of_the_server_and_of_an_application_leave_each_other_alone() {
    let w = world().await;
    let blog = w
        .stores
        .apps()
        .create(NewApp::new("blog"))
        .await
        .unwrap()
        .id;
    std::fs::write(
        w.storage.ensure(blog, "posts").unwrap().join("one"),
        "post 1",
    )
    .unwrap();
    w.follow(1, 1, &[]).await;
    let whole = w.server.run(&w.database).await.unwrap();
    let mine = w.apps.run(w.shop).await.unwrap();
    assert_eq!(mine.sent_to, ["near", "far"]);
    assert_eq!(mine.volumes, 1);
    let of_blog = w.apps.run(blog).await.unwrap();
    w.pass(1);
    let mine = {
        assert_ne!(mine.name, of_blog.name);
        w.apps.run(w.shop).await.unwrap()
    };
    assert_eq!(mine.pruned, 2, "the one before, on both destinations");
    // One kept of each: none of another.
    let mut expected = vec![mine.name.clone(), of_blog.name.clone()];
    expected.sort();
    assert_eq!(w.files("far"), expected);
    let listed: Vec<String> = w
        .server
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(listed, [whole.name.as_str()]);

    // It holds its volumes alone, and says what it is; it is not a server.
    let id = w.server.fetch(&mine.name).await.unwrap();
    let folder = w.server.snapshots().path(id);
    let manifest = w.server.snapshots().get(id).unwrap();
    assert_eq!(manifest.volumes.len(), 1);
    assert_eq!(manifest.volumes[0].app, w.shop);
    assert!(!folder.join("database").exists());
    let app: serde_json::Value =
        serde_json::from_slice(&std::fs::read(folder.join("app.json")).unwrap()).unwrap();
    assert_eq!(app["name"], "shop");
    let refused = w
        .server
        .restore_full(
            &mine.name,
            DatabaseOptions::new(w.dir.path().join("db2"), w.dir.path().join("key")),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
}

#[tokio::test]
async fn a_destination_that_fails_is_said_and_tried_again() {
    let w = world().await;
    w.follow(24, 3, &[]).await;
    w.near.down.store(true, Ordering::SeqCst);
    // One of two: made, with a warning.
    let report = w.apps.run(w.shop).await.unwrap();
    assert_eq!(report.sent_to, ["far"]);
    let standing = w.apps.standing(w.shop).await.unwrap();
    assert_eq!(standing.health, Health::Partial);
    assert_eq!(
        standing.error.as_deref(),
        Some("near: unavailable: not mounted")
    );

    // The only one: failed, tried again within the hour, not each minute.
    w.follow(24, 3, &["near"]).await;
    w.pass(24);
    assert_eq!(w.apps.run_due().await.unwrap(), 1);
    let standing = w.apps.standing(w.shop).await.unwrap();
    assert_eq!(standing.health, Health::Failed);
    assert_eq!(
        standing.backups.len(),
        1,
        "the one made before is still there"
    );
    assert_eq!(w.apps.run_due().await.unwrap(), 0);
    w.pass(1);
    assert_eq!(w.apps.run_due().await.unwrap(), 1);
    w.near.down.store(false, Ordering::SeqCst);
    w.pass(1);
    assert_eq!(w.apps.run_due().await.unwrap(), 1);
    let standing = w.apps.standing(w.shop).await.unwrap();
    assert_eq!(standing.health, Health::Fine);
    assert_eq!(standing.error, None);
    assert_eq!(w.bus.history(&Filter::all().kind("alert")).len(), 3);
}

#[tokio::test]
async fn what_the_destinations_hold_is_the_truth() {
    let w = world().await;
    w.follow(1, 5, &[]).await;
    let one = w.apps.run(w.shop).await.unwrap().name;
    w.pass(1);
    let two = w.apps.run(w.shop).await.unwrap().name;
    // Deleted by hand on one, then on both; and one this database never
    // heard of (it was restored from an older backup).
    std::fs::remove_file(w.dir.path().join("near").join(&two)).unwrap();
    for folder in ["near", "far"] {
        std::fs::remove_file(w.dir.path().join(folder).join(&one)).unwrap();
    }
    let forgotten = name_of(
        &w.shop.to_string(),
        "2026-12-19T00:00:00Z".parse().unwrap(),
        hostrix_core::id::SnapshotId::new(),
    );
    std::fs::write(w.dir.path().join("far").join(&forgotten), "sealed").unwrap();
    w.pass(1);
    let three = w.apps.run(w.shop).await.unwrap().name;
    let standing = w.apps.standing(w.shop).await.unwrap();
    let found: Vec<(&str, &str)> = standing
        .backups
        .iter()
        .map(|b| (b.name.as_str(), b.kept_on.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (three.as_str(), "near,far"),
            (two.as_str(), "far"),
            (forgotten.as_str(), "far")
        ]
    );
}

#[tokio::test]
async fn what_cannot_be_backed_up_is_refused() {
    let w = world().await;
    let blog = w
        .stores
        .apps()
        .create(NewApp::new("blog"))
        .await
        .unwrap()
        .id;
    let mut policy = w.stores.backups().policy(blog).await.unwrap();
    policy.enabled = true;
    policy.every_hours = 0;
    let refused = w.stores.backups().set_policy(policy.clone()).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput);
    policy.every_hours = 1;
    w.stores.backups().set_policy(policy).await.unwrap();
    // No volume yet: not late, not failed, and not made by hand either.
    w.pass(100);
    let standing = w.apps.standing(blog).await.unwrap();
    assert_eq!(standing.health, Health::Empty);
    assert_eq!(standing.next_at, None);
    assert_eq!(w.apps.run_due().await.unwrap(), 0);
    assert_eq!(
        w.apps.run(blog).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    // A destination this server has not.
    let refused = w.apps.choose(&["moon".into()]).unwrap_err().to_string();
    assert!(refused.contains("near, far"), "{refused}");
    assert_eq!(w.apps.choose(&["far".into(), "far".into()]).unwrap(), "far");
    // One at a time for an application.
    let running = w.apps.start(w.shop).unwrap();
    assert!(w.apps.standing(w.shop).await.unwrap().running);
    assert_eq!(
        w.apps.run(w.shop).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    drop(running);
    w.apps.run(w.shop).await.unwrap();
    // Nothing is kept of a deleted application but its files.
    w.stores.apps().delete(w.shop).await.unwrap();
    assert!(w.stores.backups().of(w.shop).await.unwrap().is_empty());
    assert_eq!(w.files("far").len(), 1);
}

/// Counts the restarts asked for; refuses them once `broken`.
#[derive(Default)]
struct Restarts {
    asked: Mutex<Vec<AppId>>,
    broken: AtomicBool,
}

#[async_trait::async_trait]
impl Restarter for Restarts {
    async fn restart(&self, app: AppId) -> HostrixResult<usize> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(HostrixError::Unavailable("it does not answer".into()));
        }
        self.asked.lock().unwrap().push(app);
        Ok(1)
    }
}

impl World {
    fn write(&self, app: AppId, volume: &str, text: &str) {
        std::fs::write(self.storage.ensure(app, volume).unwrap().join("data"), text).unwrap();
    }

    fn read(&self, app: AppId, volume: &str) -> Option<String> {
        std::fs::read_to_string(self.storage.path(app, volume).unwrap().join("data")).ok()
    }
}

#[tokio::test]
async fn one_application_or_one_volume_is_brought_back_alone() {
    let mut w = world().await;
    let restarts = Arc::new(Restarts::default());
    w.apps = w.apps.clone().with_restarter(restarts.clone());
    let blog = w
        .stores
        .apps()
        .create(NewApp::new("blog"))
        .await
        .unwrap()
        .id;
    let write_all = |w: &World, text: &str| {
        w.write(w.shop, "data", text);
        w.write(w.shop, "media", text);
        w.write(blog, "posts", text);
    };
    write_all(&w, "one");
    let server = w.server.run(&w.database).await.unwrap().name;
    w.follow(24, 5, &[]).await;
    w.pass(1);
    write_all(&w, "two");
    let own = w.apps.run(w.shop).await.unwrap().name;
    let of_blog = w.apps.run(blog).await.unwrap().name;
    write_all(&w, "three");
    w.write(w.shop, "added", "since");
    w.pass(1);

    // Its own and those of the server, never those of another.
    let from: Vec<(String, bool)> = w
        .apps
        .restorable(w.shop)
        .await
        .unwrap()
        .into_iter()
        .map(|r| (r.name, r.server))
        .collect();
    assert!(from.contains(&(own.clone(), false)) && from.contains(&(server.clone(), true)));
    assert_eq!(from.len(), 2);

    // One volume, from its own.
    let done = w.apps.restore(w.shop, &own, Some("media")).await.unwrap();
    assert_eq!(
        (done.volumes, done.restarted),
        (vec!["media".to_owned()], 1)
    );
    assert_eq!(w.read(w.shop, "media").unwrap(), "two");
    assert_eq!(w.read(w.shop, "data").unwrap(), "three");
    let before = done.before.unwrap();
    // All of it, from the server: what is not in it stays.
    w.pass(1);
    let done = w.apps.restore(w.shop, &server, None).await.unwrap();
    assert_eq!(done.volumes, ["data", "media"]);
    assert_eq!(w.read(w.shop, "data").unwrap(), "one");
    assert_eq!(w.read(w.shop, "added").unwrap(), "since");
    assert_eq!(w.read(blog, "posts").unwrap(), "three", "left alone");
    // Changed one's mind: what was there before is back.
    w.pass(1);
    w.apps.restore(w.shop, &before, None).await.unwrap();
    assert_eq!(w.read(w.shop, "media").unwrap(), "three");
    assert_eq!(restarts.asked.lock().unwrap().as_slice(), [w.shop; 3]);
    let noted = w.apps.standing(w.shop).await.unwrap().restores;
    let noted: Vec<&str> = noted.iter().map(|r| r.volumes.as_str()).collect();
    assert_eq!(noted, ["added,data,media", "data,media", "media"]);

    // Not from another, not what is not there, not from nothing.
    for (name, volume, kind) in [
        (of_blog.as_str(), None, ErrorKind::InvalidInput),
        ("../../etc/passwd", None, ErrorKind::InvalidInput),
        (own.as_str(), Some("moon"), ErrorKind::NotFound),
    ] {
        let refused = w.apps.restore(w.shop, name, volume).await.unwrap_err();
        assert_eq!(refused.kind(), kind, "{name}: {refused}");
    }
    // For who runs the server: another application, from its backup.
    w.stores.apps().delete(blog).await.unwrap();
    w.storage.remove_app(blog).unwrap();
    let again = w
        .stores
        .apps()
        .create(NewApp::new("blog"))
        .await
        .unwrap()
        .id;
    let done = w
        .apps
        .restore_from(blog, again, &of_blog, None)
        .await
        .unwrap();
    assert_eq!(done.before, None, "there was nothing to keep");
    assert_eq!(w.read(again, "posts").unwrap(), "two");
    // Nothing fetched stays.
    let left: Vec<_> = std::fs::read_dir(w.dir.path().join("work"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|name| name != "apps")
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_restore_that_cannot_be_undone_changes_nothing() {
    let mut w = world().await;
    let restarts = Arc::new(Restarts::default());
    w.apps = w.apps.clone().with_restarter(restarts.clone());
    w.write(w.shop, "data", "one");
    w.follow(24, 5, &["near"]).await;
    let own = w.apps.run(w.shop).await.unwrap().name;
    w.write(w.shop, "data", "two");
    w.pass(1);
    // What is there cannot be backed up.
    w.near.down.store(true, Ordering::SeqCst);
    let refused = w.apps.restore(w.shop, &own, None).await.unwrap_err();
    assert!(
        refused.to_string().contains("nothing was changed"),
        "{refused}"
    );
    assert_eq!(w.read(w.shop, "data").unwrap(), "two");
    w.near.down.store(false, Ordering::SeqCst);
    // A damaged backup.
    let file = w.dir.path().join("near").join(&own);
    let sound = std::fs::read(&file).unwrap();
    let mut damaged = sound.clone();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    std::fs::write(&file, damaged).unwrap();
    w.apps.restore(w.shop, &own, None).await.unwrap_err();
    assert_eq!(w.read(w.shop, "data").unwrap(), "two");
    std::fs::write(&file, sound).unwrap();
    // Back, but not started again: said.
    restarts.broken.store(true, Ordering::SeqCst);
    let half = w.apps.restore(w.shop, &own, None).await.unwrap_err();
    assert!(half.to_string().contains("the volumes are back"), "{half}");
    assert_eq!(w.read(w.shop, "data").unwrap(), "one");
    let standing = w.apps.standing(w.shop).await.unwrap();
    assert_eq!(standing.restores.len(), 3);
    assert!(standing.restores.iter().all(|r| r.error.is_some()));
    assert!(standing.restores[0].before.is_some());
    assert!(!standing.running);
}
