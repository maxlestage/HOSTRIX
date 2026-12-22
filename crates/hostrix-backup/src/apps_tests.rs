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
use crate::recovery::{MeasuredBy, Objectives};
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

/// The world, each backup being checked again every week; `free` says how
/// many bytes the disk has left.
fn checked(world: &World, free: Arc<std::sync::atomic::AtomicU64>) -> AppBackups {
    let key = world.dir.path().join("key");
    let server = world.server.clone().with_drill(Arc::new(move |dir: &Path| {
        let mut options = DatabaseOptions::new(dir, &key);
        options.sync = false;
        options
    }));
    AppBackups::new(
        &server,
        world.apps.destinations.clone(),
        world.stores.clone(),
    )
    .with_checks(
        Duration::from_secs(7 * 24 * 3600),
        Arc::new(move || Some(free.load(Ordering::SeqCst))),
    )
}

/// What was checked, in order: the backup, where, how it ended.
async fn history(world: &World, app: Option<AppId>) -> Vec<(String, String, String)> {
    let mut checks = world.stores.backups().checks(app).await.unwrap();
    checks.reverse();
    checks
        .into_iter()
        .map(|c| (c.backup, c.destination, c.outcome))
        .collect()
}

#[tokio::test]
async fn what_is_kept_is_restored_aside_in_turn_on_each_destination() {
    let world = world().await;
    let free = Arc::new(std::sync::atomic::AtomicU64::new(100 << 30));
    let apps = checked(&world, free);
    assert_eq!(apps.check_due().await.unwrap(), 0, "nothing to check yet");
    world.follow(24, 7, &[]).await;
    let first = apps.run(world.shop).await.unwrap().name;
    world.pass(1);
    let second = apps.run(world.shop).await.unwrap().name;
    let whole = world.server.run(&world.database).await.unwrap().name;
    let before = std::fs::read_dir(world.dir.path().join("volumes"))
        .unwrap()
        .count();

    // The newest of each, of each destination.
    assert_eq!(apps.check_due().await.unwrap(), 4);
    let row = |name: &str, on: &str| (name.to_owned(), on.to_owned(), "passed".to_owned());
    let mut of_shop = history(&world, Some(world.shop)).await;
    of_shop.sort();
    assert_eq!(of_shop, [row(&second, "far"), row(&second, "near")]);
    let mut of_server = history(&world, None).await;
    of_server.sort();
    assert_eq!(of_server, [row(&whole, "far"), row(&whole, "near")]);
    let check = &world.stores.backups().checks(None).await.unwrap()[0];
    assert_eq!((check.volumes, check.files, check.held), (1, 1, true));

    // Nothing of the production moved, nothing is left aside.
    assert_eq!(
        std::fs::read_dir(world.dir.path().join("volumes"))
            .unwrap()
            .count(),
        before
    );
    let left: Vec<_> = std::fs::read_dir(world.dir.path().join("work"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with("check-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // Not before a week; then the one never checked, then in turn.
    world.pass(6 * 24);
    assert_eq!(apps.check_due().await.unwrap(), 0);
    world.pass(24);
    apps.check_due().await.unwrap();
    world.pass(7 * 24);
    apps.check_due().await.unwrap();
    let near: Vec<String> = history(&world, Some(world.shop))
        .await
        .into_iter()
        .filter(|(_, on, _)| on == "near")
        .map(|(name, _, _)| name)
        .collect();
    assert_eq!(near, [second.clone(), first, second]);
}

#[tokio::test]
async fn a_backup_damaged_since_is_found_before_it_is_needed() {
    let world = world().await;
    let free = Arc::new(std::sync::atomic::AtomicU64::new(100 << 30));
    let apps = checked(&world, free.clone());
    world.follow(24 * 30, 7, &["near"]).await;
    let name = apps.run(world.shop).await.unwrap().name;
    let mut told = world.bus.subscribe(Filter::default());
    let health = || async { apps.standing(world.shop).await.unwrap().health };

    // A full disk says nothing of the backup: tried again at the next look.
    free.store(1 << 20, Ordering::SeqCst);
    apps.check_due().await.unwrap();
    let skipped = &world
        .stores
        .backups()
        .checks(Some(world.shop))
        .await
        .unwrap()[0];
    assert_eq!(skipped.outcome, "skipped");
    assert!(skipped.error.as_ref().unwrap().contains("not enough room"));
    assert_eq!(health().await, Health::Fine);

    // One bit of it, months later.
    free.store(100 << 30, Ordering::SeqCst);
    let file = world.dir.path().join("near").join(&name);
    let whole = std::fs::read(&file).unwrap();
    let mut damaged = whole.clone();
    let at = damaged.len() / 2;
    damaged[at] ^= 1;
    std::fs::write(&file, damaged).unwrap();
    assert_eq!(apps.check_due().await.unwrap(), 1);
    let ends: Vec<String> = history(&world, Some(world.shop))
        .await
        .into_iter()
        .map(|(_, _, end)| end)
        .collect();
    assert_eq!(ends, ["failed"], "what was skipped is forgotten");
    let standing = apps.standing(world.shop).await.unwrap();
    assert_eq!(standing.health, Health::Broken);
    let why = standing.error.unwrap();
    assert!(
        why.starts_with(&format!("{name} of `near` does not restore: ")),
        "{why}"
    );
    let alert = loop {
        let event = told.next().await.unwrap();
        if let EventKind::Alert { severity, message } = &event.kind {
            break (severity.to_owned(), message.clone(), event.app);
        }
    };
    assert_eq!((alert.0, alert.2), (Severity::Critical, Some(world.shop)));
    assert!(alert.1.contains("does not restore"), "{}", alert.1);

    // Checked again the next day, not the next week: mended, it is fine.
    std::fs::write(&file, whole).unwrap();
    assert_eq!(apps.check_due().await.unwrap(), 0);
    world.pass(24);
    assert_eq!(apps.check_due().await.unwrap(), 1);
    assert_eq!(health().await, Health::Fine);

    // Asked for: at once, of its own backups only.
    assert_eq!(apps.check_now(world.shop, None).await.unwrap(), name);
    let error = apps.check_now(world.shop, None).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    drop(apps.checking.turn.lock().await);
    let error = apps
        .check_now(world.shop, Some("hostrix-x.hxb"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_eq!(history(&world, Some(world.shop)).await.len(), 3);
    assert!(apps.check("notes.txt", "near").await.is_err());
    assert!(apps.check(&name, "moon").await.is_err());

    // One no longer kept is not a danger any more.
    std::fs::write(&file, b"gone bad").unwrap();
    apps.check(&name, "near").await.unwrap();
    assert_eq!(health().await, Health::Broken);
    std::fs::remove_file(&file).unwrap();
    world.pass(24);
    apps.check_due().await.unwrap();
    assert_eq!(health().await, Health::Fine);

    // What a power cut left is cleared at the start.
    let work = world.dir.path().join("work");
    std::fs::create_dir_all(work.join("check-1/volumes")).unwrap();
    std::fs::create_dir_all(work.join("apps")).unwrap();
    apps.clear_scratch();
    assert!(!work.join("check-1").exists() && work.join("apps").exists());
}

#[tokio::test]
async fn what_would_be_lost_and_how_long_it_takes_are_measured() {
    let world = world().await;
    let apps = world.apps.clone().with_objectives(Objectives {
        rpo_hours: 30,
        rto_minutes: 10,
    });
    let of_shop = async || apps.recovery(Some(world.shop), 30).await.unwrap();
    const HOUR: i64 = 3600;

    // Never backed up: all of it would be lost since it exists.
    world.pass(20);
    let now = of_shop().await;
    assert_eq!(now.last, None);
    assert_eq!(
        (now.rpo.now_secs, now.rpo.met, now.rpo.own),
        (Some(20 * HOUR), Some(true), false)
    );
    assert_eq!((now.rto.last_secs, now.rto.met), (None, None), "not known");
    world.pass(11);
    assert_eq!(of_shop().await.rpo.met, Some(false));
    let server = apps.recovery(None, 30).await.unwrap();
    assert_eq!(
        (server.app, server.rpo.met),
        (None, None),
        "no backup known"
    );

    // One of the server holds it; then one of its own, more recent.
    let whole = world.server.run(&world.database).await.unwrap().name;
    world.pass(2);
    let now = of_shop().await;
    assert_eq!(
        now.last.map(|l| (l.backup, l.server)),
        Some((whole.clone(), true))
    );
    assert_eq!(
        (now.rpo.now_secs, now.rpo.worst_secs, now.rpo.met),
        (Some(2 * HOUR), Some(31 * HOUR), Some(true))
    );
    world.follow(6, 1, &["near"]).await;
    let own = apps.run(world.shop).await.unwrap().name;
    world.pass(1);
    let now = of_shop().await;
    assert_eq!(now.last.map(|l| (l.backup, l.server)), Some((own, false)));
    assert_eq!((now.rpo.now_secs, now.rpo.every_hours), (Some(HOUR), 6));
    let server = apps.recovery(None, 30).await.unwrap();
    assert_eq!(server.rpo.now_secs, Some(3 * HOUR));

    // The worst is over the period, a backup pruned since counted.
    for _ in 0..3 {
        world.pass(5 * 24);
        apps.run(world.shop).await.unwrap();
    }
    let worst = async |days| {
        let found = apps.recovery(Some(world.shop), days).await.unwrap();
        found.rpo.worst_secs.unwrap()
    };
    world.pass(1);
    assert_eq!(worst(30).await, (5 * 24 + 1) * HOUR);
    assert_eq!(worst(0).await, HOUR);
    assert_eq!(
        world.stores.backups().of(world.shop).await.unwrap().len(),
        1
    );

    // The time of a restore: of the server's, else its own.
    let rto = async || {
        let rto = of_shop().await.rto;
        (rto.by, rto.last_secs, rto.met)
    };
    apps.check(&whole, "far").await.unwrap();
    assert_eq!(rto().await.0, Some(MeasuredBy::ServerCheck));
    let last = world.stores.backups().of(world.shop).await.unwrap()[0]
        .name
        .clone();
    let check = apps.check(&last, "near").await.unwrap();
    assert_eq!(rto().await.0, Some(MeasuredBy::Check));
    world.pass(1);
    apps.restore(world.shop, &last, None).await.unwrap();
    let (by, _, met) = rto().await;
    assert_eq!((by, met), (Some(MeasuredBy::Restore), Some(true)));
    world.pass(1);
    let slow = hostrix_database::models::BackupCheck {
        took_secs: 601,
        checked_at: world.clock.now(),
        ..check
    };
    world.stores.backups().note_check(slow).await.unwrap();
    assert_eq!(
        rto().await,
        (Some(MeasuredBy::Check), Some(601), Some(false))
    );

    // Its own objectives; 0 is none.
    let backups = world.stores.backups();
    backups
        .set_objective(world.shop, Some(1), Some(0))
        .await
        .unwrap();
    let now = of_shop().await;
    assert_eq!((now.rpo.objective_hours, now.rpo.own), (Some(1), true));
    assert_eq!((now.rto.objective_minutes, now.rto.met), (None, None));
    backups.set_objective(world.shop, None, None).await.unwrap();
    assert_eq!(of_shop().await.rpo.objective_hours, Some(30));
    for (rpo, rto) in [(Some(-1), None), (None, Some(50_000))] {
        assert!(backups.set_objective(world.shop, rpo, rto).await.is_err());
    }
}

#[tokio::test]
async fn backups_made_before_the_database_came_back_are_remembered() {
    let world = world().await;
    let whole = world.server.run(&world.database).await.unwrap().name;
    let at = world.clock.now();
    // As a new server finds it: a folder with a backup, nothing noted.
    let lost = name_of(
        "hostrix",
        at + chrono::Duration::hours(5),
        SnapshotId::new(),
    );
    std::fs::copy(
        world.dir.path().join("near").join(&whole),
        world.dir.path().join("near").join(&lost),
    )
    .unwrap();
    // One of an application this server does not have is left out.
    let other = name_of(&AppId::new().to_string(), at, SnapshotId::new());
    std::fs::write(world.dir.path().join("near").join(&other), "x").unwrap();
    world.pass(6);
    assert_eq!(
        world.apps.check_due().await.unwrap(),
        0,
        "no check asked for"
    );
    let found = world.apps.recovery(None, 30).await.unwrap();
    assert_eq!(found.last.map(|l| l.backup), Some(lost));
    assert_eq!(found.rpo.now_secs, Some(3600));
    let unknown = world
        .stores
        .backups()
        .unknown_points(std::slice::from_ref(&other))
        .await;
    assert_eq!(unknown.unwrap(), [other]);
}
