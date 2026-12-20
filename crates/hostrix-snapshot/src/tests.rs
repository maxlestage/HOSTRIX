use std::sync::Mutex;
use std::time::Duration;

use hostrix_core::ErrorKind;
use hostrix_core::clock::ManualClock;
use hostrix_database::stores::{NewApp, Stores};
use hostrix_database::{DatabaseOptions, migrations};

use super::*;

/// Remembers what it froze and thawed; can refuse.
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<String>>,
    refuse: bool,
}

#[async_trait]
impl Freezer for Recorder {
    async fn freeze(&self, app: AppId) -> HostrixResult<()> {
        if self.refuse {
            return Err(HostrixError::Unavailable(
                "the engine does not answer".into(),
            ));
        }
        self.calls.lock().unwrap().push(format!("freeze {app}"));
        Ok(())
    }

    async fn thaw(&self, app: AppId) -> HostrixResult<()> {
        self.calls.lock().unwrap().push(format!("thaw {app}"));
        Ok(())
    }
}

struct World {
    dir: tempfile::TempDir,
    database: Arc<Database>,
    stores: Stores,
    storage: Storage,
    a: AppId,
    b: AppId,
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let database = Arc::new(Database::open(o).unwrap());
    migrations::migrate(&database).await.unwrap();
    let stores = Stores::new(Arc::clone(&database), Arc::new(ManualClock::default()));
    let a = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let b = stores.apps().create(NewApp::new("blog")).await.unwrap().id;
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30);
    let data = storage.ensure(a, "data").unwrap();
    std::fs::write(data.join("orders.db"), "order 1\n").unwrap();
    std::fs::create_dir_all(data.join("sub")).unwrap();
    std::fs::write(data.join("sub/notes"), "kept").unwrap();
    let uploads = storage.ensure(b, "uploads").unwrap();
    std::fs::write(uploads.join("cat.png"), vec![7u8; 5000]).unwrap();
    World {
        dir,
        database,
        stores,
        storage,
        a,
        b,
    }
}

#[tokio::test]
async fn a_snapshot_holds_the_database_and_every_volume() {
    let w = world().await;
    let recorder = Arc::new(Recorder::default());
    let snapshots = Snapshots::new(
        w.dir.path().join("snapshots"),
        w.storage.clone(),
        recorder.clone(),
    );
    let manifest = snapshots.take(&w.database).await.unwrap();
    assert!(manifest.database_lsn > 0);
    assert_eq!(manifest.volumes.len(), 2);
    assert!(
        manifest
            .volumes
            .iter()
            .all(|v| v.sha256.len() == 64 && v.bytes > 0)
    );
    assert!(manifest.bytes > 0);
    // Each application frozen while its volumes were archived, then thawed.
    let calls = recorder.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 4);
    for app in [w.a, w.b] {
        let freeze = calls
            .iter()
            .position(|c| *c == format!("freeze {app}"))
            .unwrap();
        let thaw = calls
            .iter()
            .position(|c| *c == format!("thaw {app}"))
            .unwrap();
        assert!(freeze < thaw);
    }
    assert_eq!(snapshots.list().unwrap(), std::slice::from_ref(&manifest));
    assert_eq!(snapshots.verify(manifest.id).unwrap(), manifest);

    // The volumes change, then come back as they were.
    let data = w.storage.path(w.a, "data").unwrap();
    std::fs::write(data.join("orders.db"), "order 1\norder 2 (lost)\n").unwrap();
    std::fs::write(data.join("new"), "after").unwrap();
    assert_eq!(
        snapshots
            .restore_volumes(manifest.id, Some(w.a))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(data.join("orders.db")).unwrap(),
        "order 1\n"
    );
    assert_eq!(
        std::fs::read_to_string(data.join("sub/notes")).unwrap(),
        "kept"
    );
    assert!(!data.join("new").exists());

    // The database copy restores by itself.
    w.stores.apps().create(NewApp::new("later")).await.unwrap();
    let restored_dir = w.dir.path().join("restored");
    Database::restore(
        &snapshots.path(manifest.id).join("database"),
        DatabaseOptions::new(&restored_dir, w.dir.path().join("key")),
    )
    .unwrap();
    let mut o = DatabaseOptions::new(&restored_dir, w.dir.path().join("key"));
    o.sync = false;
    let restored = Stores::new(
        Arc::new(Database::open(o).unwrap()),
        Arc::new(ManualClock::default()),
    );
    let names: Vec<String> = restored
        .apps()
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.name)
        .collect();
    assert_eq!(names, ["blog", "shop"], "as at the snapshot");
}

#[tokio::test]
async fn a_damaged_archive_changes_nothing() {
    let w = world().await;
    let snapshots = Snapshots::new(
        w.dir.path().join("snapshots"),
        w.storage.clone(),
        Arc::new(NoFreezer),
    );
    let manifest = snapshots.take(&w.database).await.unwrap();
    let archive = snapshots
        .path(manifest.id)
        .join(format!("volumes/{}/uploads.tar.gz", w.b));
    let mut bytes = std::fs::read(&archive).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    std::fs::write(&archive, bytes).unwrap();
    let data = w.storage.path(w.a, "data").unwrap();
    std::fs::write(data.join("orders.db"), "changed").unwrap();
    let error = snapshots
        .restore_volumes(manifest.id, None)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(error.to_string().contains("damaged"), "{error}");
    assert_eq!(
        std::fs::read_to_string(data.join("orders.db")).unwrap(),
        "changed",
        "untouched"
    );
}

#[tokio::test]
async fn old_and_unfinished_snapshots_go() {
    let w = world().await;
    let snapshots = Snapshots::new(
        w.dir.path().join("snapshots"),
        w.storage.clone(),
        Arc::new(NoFreezer),
    );
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(snapshots.take(&w.database).await.unwrap().id);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let deleted = snapshots.prune(2).unwrap();
    assert_eq!(deleted, [ids[0]]);
    let kept: Vec<SnapshotId> = snapshots.list().unwrap().iter().map(|m| m.id).collect();
    assert_eq!(kept, [ids[2], ids[1]], "the newest first");
    assert_eq!(
        snapshots.get(ids[0]).unwrap_err().kind(),
        ErrorKind::NotFound
    );

    // A freezer that fails: no snapshot, no folder left.
    let refusing = Snapshots::new(
        w.dir.path().join("snapshots"),
        w.storage.clone(),
        Arc::new(Recorder {
            refuse: true,
            ..Recorder::default()
        }),
    );
    assert_eq!(
        refusing.take(&w.database).await.unwrap_err().kind(),
        ErrorKind::Unavailable
    );
    // A folder left by a crash is never listed, and goes at the next one.
    let crashed = w
        .dir
        .path()
        .join("snapshots")
        .join(SnapshotId::new().to_string());
    std::fs::create_dir_all(&crashed).unwrap();
    assert_eq!(snapshots.list().unwrap().len(), 2);
    snapshots.take(&w.database).await.unwrap();
    assert!(!crashed.exists());
    assert_eq!(
        std::fs::read_dir(w.dir.path().join("snapshots"))
            .unwrap()
            .count(),
        3
    );
}

#[tokio::test]
async fn containers_are_paused_then_let_go() {
    use hostrix_container::{ContainerEngine, ContainerSpec, LABEL_APP, MemoryEngine};

    let engine = MemoryEngine::new();
    engine.add_image("shop");
    let app = AppId::new();
    let mut ids = Vec::new();
    for n in 0..3 {
        let id = engine
            .create(&ContainerSpec {
                name: format!("shop-{n}"),
                image: "shop".into(),
                labels: std::collections::BTreeMap::from([(LABEL_APP.to_owned(), app.to_string())]),
                ..ContainerSpec::default()
            })
            .await
            .unwrap();
        ids.push(id);
    }
    // Two run, one is stopped.
    engine.start(&ids[0]).await.unwrap();
    engine.start(&ids[1]).await.unwrap();
    let freezer = ContainerFreezer::new(engine.clone());
    freezer.freeze(app).await.unwrap();
    assert!(engine.is_paused(&ids[0]) && engine.is_paused(&ids[1]));
    assert!(!engine.is_paused(&ids[2]));
    freezer.thaw(app).await.unwrap();
    assert!(ids.iter().all(|id| !engine.is_paused(id)));
    // Thawing what was not frozen does nothing.
    freezer.thaw(app).await.unwrap();
    freezer.thaw(AppId::new()).await.unwrap();
}
