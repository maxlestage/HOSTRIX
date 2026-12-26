#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::DateTime;
use hostrix_contracts::cloud::{
    Capacity, Change, DatabaseStandby, NewResource, Operation, ResourceId, ResourceKind,
    ResourceState, ResourceStore as _,
};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_database::models::{StoredObject, UsageDay};
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{Database, DatabaseOptions};

use crate::meter::{
    Carried, Carries, Consumption, Keeps, Kept, Measured, Measures, Meter, Quantities, Used, day_of,
};

const MIB: i64 = 1024 * 1024;

/// Applications whose use is said here.
#[derive(Debug, Default)]
struct Said(Mutex<Vec<Measured>>);

impl Measures for Said {
    fn take(&self, app: Option<AppId>) -> Vec<Measured> {
        let mut said = self.0.lock().unwrap();
        let of = |m: &mut Measured| app.is_none_or(|app| app == m.app);
        said.extract_if(.., of).collect()
    }

    fn put_back(&self, measured: Measured) {
        self.0.lock().unwrap().push(measured);
    }
}

const ONE: Quantities = Quantities {
    cpu_milli_secs: 500 * 3600,
    memory_mib_secs: 256 * 3600,
    disk_mib_secs: 1024 * 3600,
    rx_bytes: 10,
    tx_bytes: 20,
    requests: 30,
};

struct Place {
    _dir: tempfile::TempDir,
    clock: ManualClock,
    stores: Stores,
    meter: Meter,
    said: Arc<Said>,
}

async fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let meter = Meter::new(stores.clone());
    let said = Arc::new(Said::default());
    meter.measuring(said.clone());
    Place {
        _dir: dir,
        clock,
        stores,
        meter,
        said,
    }
}

impl Place {
    async fn made(&self, kind: ResourceKind, name: &str, spec: serde_json::Value) -> ResourceId {
        let organization = self.stores.organizations().create(name, "", None).await;
        let new = NewResource::new(kind, name)
            .of(organization.unwrap().id)
            .taking(Capacity {
                cpu_millis: 2000,
                memory_mib: 1024,
                disk_mib: 10_240,
                gpus: 0,
            })
            .spec(&spec)
            .unwrap();
        let store = self.stores.resources();
        let made = Operation::create(format!("make-{name}"), new);
        store.apply(&made).await.unwrap().resource.id
    }

    async fn goes(&self, id: ResourceId, to: ResourceState) {
        let key = format!("{id}-{to:?}-{}", self.stores.now());
        let change = Change::Move {
            id,
            expect: None,
            to,
        };
        let operation = Operation::new(key, change);
        self.stores.resources().apply(&operation).await.unwrap();
    }

    /// Goes on for `minutes`, counting every five.
    async fn lives(&self, minutes: u64) {
        for _ in 0..minutes / 5 {
            self.clock.advance(Duration::from_secs(300));
            self.meter.measure(false).await.unwrap();
        }
    }

    async fn all(&self) -> Consumption {
        let rows = self.rows(None).await;
        Consumption::of(DateTime::UNIX_EPOCH, self.stores.now(), &rows)
    }

    async fn rows(&self, of: Option<OrganizationId>) -> Vec<UsageDay> {
        let today = day_of(self.stores.now());
        let days = (0..9).map(|n| today - chrono::Duration::days(n)).collect();
        self.stores.ledger().of(days, of).await.unwrap()
    }

    async fn only(&self) -> Used {
        let mut all = self.all().await.resources;
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    /// `app` was measured for an hour.
    fn measured(&self, app: AppId) {
        self.said.put_back(Measured {
            app,
            day: day_of(self.stores.now()),
            secs: 3600,
            quantities: ONE,
        });
    }

    /// What is wanted of `id`, or was seen of it, becomes `spec`.
    async fn becomes(&self, id: ResourceId, spec: serde_json::Value) {
        let change = Change::Update {
            id,
            expect: None,
            spec: Some(spec),
            capacity: None,
        };
        let operation = Operation::new(format!("{id}-{}", TaskId::new()), change);
        self.stores.resources().apply(&operation).await.unwrap();
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[tokio::test]
async fn a_machine_counts_for_what_it_was_given_and_its_disk_once_stopped() {
    let p = place().await;
    let on = serde_json::json!({ "power": "on" });
    let id = p.made(ResourceKind::Instance, "web", on).await;
    p.lives(60).await;
    let used = p.only().await;
    assert_eq!((used.kind.as_str(), used.counted_secs), ("machine", 3600));
    assert!(used.organization.is_some());
    assert!((used.quantities.cpu_hours() - 2.0).abs() < 1e-9);
    assert!((used.quantities.memory_gib_hours() - 1.0).abs() < 1e-9);
    assert!((used.quantities.disk_gib_hours() - 10.0).abs() < 1e-9);

    // Asked again at the same instant: counted once.
    p.meter.measure(false).await.unwrap();
    assert_eq!(p.only().await, used);

    p.becomes(id, serde_json::json!({ "power": "off" })).await;
    p.lives(60).await;
    let stopped = p.only().await.quantities;
    assert!((stopped.cpu_hours() - 2.0).abs() < 1e-9);
    assert!((stopped.disk_gib_hours() - 20.0).abs() < 1e-9);
}

#[tokio::test]
async fn what_was_not_seen_or_does_not_work_is_not_counted() {
    let p = place().await;
    let id = p
        .made(ResourceKind::Volume, "data", serde_json::json!({}))
        .await;
    p.lives(10).await;
    // This server was down for a night.
    p.clock.advance(Duration::from_secs(8 * 3600));
    p.meter.measure(false).await.unwrap();
    assert_eq!(p.only().await.counted_secs, 600 + 900);

    p.goes(id, ResourceState::Failed).await;
    p.lives(60).await;
    assert_eq!(p.only().await.counted_secs, 1500);
}

#[tokio::test]
async fn what_is_removed_stays_counted_and_days_are_apart() {
    let p = place().await;
    p.clock.advance(Duration::from_secs(23 * 3600 + 1800));
    let id = p
        .made(ResourceKind::Volume, "data", serde_json::json!({}))
        .await;
    p.lives(60).await;
    p.goes(id, ResourceState::Deleting).await;
    let gone = Operation::new("gone", Change::Remove { id, expect: None });
    p.stores.resources().apply(&gone).await.unwrap();
    p.lives(60).await;
    let all = p.all().await;
    assert_eq!(all.resources.len(), 1);
    assert_eq!(all.days.len(), 2);
    for day in &all.days {
        assert!((day.quantities.disk_gib_hours() - 5.0).abs() < 1e-9);
    }
    assert!((all.total.disk_gib_hours() - 10.0).abs() < 1e-9);
}

#[tokio::test]
async fn what_came_back_does_not_count_for_when_it_was_away() {
    let p = place().await;
    let id = p
        .made(ResourceKind::Volume, "data", serde_json::json!({}))
        .await;
    p.lives(10).await;
    p.goes(id, ResourceState::Unreachable).await;
    p.lives(5).await;
    p.goes(id, ResourceState::Active).await;
    p.lives(5).await;
    assert_eq!(p.only().await.counted_secs, 600 + 300);
}

#[tokio::test]
async fn a_clock_that_was_ahead_stops_nothing_for_long() {
    let p = place().await;
    let id = p
        .made(ResourceKind::Volume, "data", serde_json::json!({}))
        .await;
    p.lives(10).await;
    let ahead = p.stores.now() + chrono::Duration::days(300);
    let wrong = UsageDay::nothing(&id.to_string(), "disk", "data", day_of(ahead), ahead);
    p.stores.ledger().add(wrong).await.unwrap();
    p.lives(10).await;
    assert_eq!(p.only().await.counted_secs, 1200);
}

#[tokio::test]
async fn what_it_was_given_counts_not_what_was_asked() {
    let p = place().await;
    let given = serde_json::json!({
        "power": "on",
        "seen": { "running": true, "given": {
            "cpu_millis": 1000, "memory_mib": 512, "disk_mib": 5120, "gpus": 0,
        } },
    });
    let id = p.made(ResourceKind::Instance, "web", given).await;
    p.goes(id, ResourceState::Degraded).await;
    p.lives(60).await;
    let used = p.only().await.quantities;
    assert!(near(used.cpu_hours(), 1.0));
    assert!(near(used.disk_gib_hours(), 5.0));

    // It cannot start: its disk is still there.
    let down = serde_json::json!({ "power": "on", "seen": { "down": true } });
    p.becomes(id, down).await;
    p.lives(60).await;
    let used = p.only().await.quantities;
    assert!(near(used.cpu_hours(), 1.0));
    assert!(near(used.disk_gib_hours(), 15.0));
}

#[tokio::test]
async fn each_copy_of_a_database_counts_once_it_is_there() {
    let p = place().await;
    let spec = |seen: serde_json::Value| {
        serde_json::json!({
            "engine": "postgresql", "version": "18.7", "standbys": 2, "seen": seen,
        })
    };
    let id = p
        .made(ResourceKind::Database, "main", spec(serde_json::json!({})))
        .await;
    p.lives(60).await;
    let used = p.only().await;
    assert_eq!(used.kind, "database");
    assert!(near(used.quantities.cpu_hours(), 2.0));

    let copy = serde_json::to_value(DatabaseStandby::default()).unwrap();
    let seen = serde_json::json!({ "standbys": { "a": copy, "b": copy } });
    p.becomes(id, spec(seen)).await;
    p.lives(60).await;
    let used = p.only().await.quantities;
    assert!(near(used.cpu_hours(), 2.0 + 6.0));
    assert!(near(used.disk_gib_hours(), 10.0 + 30.0));
}

#[tokio::test]
async fn a_bucket_counts_for_what_it_holds() {
    let p = place().await;
    let id = p
        .made(ResourceKind::Bucket, "files", serde_json::json!({}))
        .await;
    p.meter.measure(false).await.unwrap();
    let object = StoredObject {
        id: 0,
        bucket: id.to_string(),
        key: "a".into(),
        version: "null".into(),
        latest: true,
        deleted: false,
        size: 512 * MIB,
        etag: "e".into(),
        content_type: None,
        headers: "{}".into(),
        parts: "[]".into(),
        written_at: p.stores.now(),
        replaced_at: None,
        checked_at: None,
        broken: None,
    };
    p.stores.objects().bring(object).await.unwrap();
    // Looked at once an hour: what is not counted yet is the next time.
    p.lives(120).await;
    assert_eq!(p.only().await.counted_secs, 3900);
    p.lives(5).await;
    let used = p.only().await;
    assert_eq!(used.counted_secs, 7500);
    assert_eq!(used.quantities.cpu_milli_secs, 0);
    assert_eq!(used.quantities.disk_mib_secs, 512 * 7500);

    // This server stops: the last minutes count, and not the time it was down.
    p.clock.advance(Duration::from_secs(600));
    p.meter.measure(true).await.unwrap();
    assert_eq!(p.only().await.counted_secs, 8100);
    let again = Meter::new(p.stores.clone());
    p.clock.advance(Duration::from_secs(5 * 3600));
    again.measure(false).await.unwrap();
    assert_eq!(p.only().await.counted_secs, 8100 + 900);
}

#[tokio::test]
async fn an_application_counts_for_what_was_measured_where_it_was() {
    let p = place().await;
    let app = p.stores.apps().create(NewApp::new("shop")).await.unwrap();
    let other = p.stores.apps().create(NewApp::new("blog")).await.unwrap();
    p.measured(app.id);
    p.measured(other.id);

    // It goes to an organisation: what it used until then stays where it was.
    p.meter.leaves(app.id).await.unwrap();
    assert_eq!(p.only().await.name, "shop");
    let organizations = p.stores.organizations();
    let acme = organizations.create("acme", "", None).await.unwrap();
    let web = organizations.create_project(acme.id, "web", None);
    let web = web.await.unwrap();
    organizations.put(app.id, Some(web.id)).await.unwrap();
    p.measured(app.id);
    p.measured(app.id);
    p.lives(5).await;
    p.stores.apps().delete(app.id).await.unwrap();
    // Measured once more, and deleted: it keeps nothing from being counted.
    p.measured(app.id);
    p.lives(10).await;

    let all = p.all().await;
    assert_eq!(all.total, ONE.plus(ONE).plus(ONE).plus(ONE));
    let theirs = p.rows(Some(acme.id)).await;
    assert_eq!(theirs.len(), 1);
    assert_eq!(theirs[0].project, Some(web.id));
    assert_eq!(theirs[0].counted_secs, 7200);
    assert_eq!(theirs[0].requests, 60);
}

#[tokio::test]
async fn what_goes_through_a_bucket_counts_and_moves_no_time() {
    #[derive(Debug, Default)]
    struct Through(Mutex<Vec<Carried>>);
    impl Carries for Through {
        fn take(&self) -> Vec<Carried> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
        fn put_back(&self, carried: Carried) {
            self.0.lock().unwrap().push(carried);
        }
    }
    let p = place().await;
    let id = p
        .made(ResourceKind::Bucket, "files", serde_json::json!({}))
        .await;
    let through = Arc::new(Through::default());
    p.meter.carrying(through.clone());
    for of in [id.to_string(), "gone".to_owned()] {
        through.put_back(Carried {
            of,
            rx_bytes: 5,
            tx_bytes: 7,
            requests: 2,
        });
    }
    p.lives(60).await;
    let used = p.only().await;
    let q = used.quantities;
    assert_eq!((q.rx_bytes, q.tx_bytes, q.requests), (5, 7, 2));
    // Looked at after five minutes, then an hour later.
    assert_eq!(used.counted_secs, 300);
    p.lives(5).await;
    assert_eq!(p.only().await.counted_secs, 3900);
}

#[tokio::test]
async fn backups_count_for_as_long_as_they_are_there() {
    #[derive(Debug, Default)]
    struct Shelf(Mutex<Vec<Kept>>);
    #[async_trait::async_trait]
    impl Keeps for Shelf {
        async fn kept(&self) -> Vec<Kept> {
            self.0.lock().unwrap().clone()
        }
    }
    let p = place().await;
    let app = p.stores.apps().create(NewApp::new("shop")).await.unwrap();
    // Two hours of a backup of 512 MiB held in two places.
    let backup = hostrix_database::models::AppBackup {
        id: 0,
        app: app.id,
        name: "one".into(),
        taken_at: p.stores.now(),
        took_secs: 1,
        bytes: 512 * MIB,
        kept_on: "disk,far".into(),
        error: None,
    };
    p.stores.backups().note(backup).await.unwrap();
    p.meter.measure(false).await.unwrap();
    p.lives(120).await;
    let used = p.only().await;
    assert_eq!(
        (used.kind.as_str(), used.name.as_str()),
        ("backups", "shop")
    );
    assert!(near(used.quantities.disk_gib_hours(), 2.0));
    p.stores.backups().held(app.id, "disk", &[]).await.unwrap();
    p.stores.backups().held(app.id, "far", &[]).await.unwrap();

    // Kept by two, one of which does not answer for an hour.
    let organizations = p.stores.organizations();
    let acme = organizations.create("acme", "", None).await.unwrap();
    let organization = Some(acme.id);
    let kept = |bytes| Kept {
        of: "db".into(),
        name: "main".into(),
        organization,
        bytes,
    };
    let (near_by, far) = (Arc::new(Shelf::default()), Arc::new(Shelf::default()));
    for shelf in [&near_by, &far] {
        *shelf.0.lock().unwrap() = vec![kept(Some(1 << 30))];
        p.meter.keeping(shelf.clone());
    }
    p.lives(60).await;
    *far.0.lock().unwrap() = vec![kept(None)];
    p.lives(60).await;
    *far.0.lock().unwrap() = vec![kept(Some(1 << 30))];
    p.lives(60).await;
    let rows = p.rows(organization).await;
    let theirs = Consumption::of(DateTime::UNIX_EPOCH, p.stores.now(), &rows);
    assert!(theirs.total.disk_gib_hours() <= 4.0);
    assert!(theirs.total.disk_gib_hours() >= 2.0);
    let before = theirs.total;

    // Removed, then there again: not for the time between.
    near_by.0.lock().unwrap().clear();
    far.0.lock().unwrap().clear();
    p.lives(180).await;
    far.0.lock().unwrap().push(kept(Some(1 << 30)));
    p.lives(60).await;
    let rows = p.rows(organization).await;
    let theirs = Consumption::of(DateTime::UNIX_EPOCH, p.stores.now(), &rows);
    assert_eq!(theirs.total, before);
}
