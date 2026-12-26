//! The buckets of a HOSTRIX, copied in a bucket of another one.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use hostrix_backup::target::S3Target;
use hostrix_backup::{BackupKey, Copies, CopiesOf, CopyPlan, Destination, Restore, Retention};
use hostrix_contracts::events::{Event, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::{ManualClock, SystemClock};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_objects::{Bucket, NewBucket, NewKey, NewObject, Objects, Settings, s3};
use hostrix_secrets::{Keyring, MasterKey, Vault};

struct Silent;

impl EventSink for Silent {
    fn publish(&self, _event: Event) {}
}

/// The buckets of a server of its own.
async fn server(dir: &Path, clock: Arc<dyn hostrix_core::clock::Clock>) -> Objects {
    let mut options = DatabaseOptions::new(dir.join("db"), dir.join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), clock);
    let keyring = Keyring::with_key(MasterKey::generate().unwrap());
    let vault = Vault::new(stores.clone(), keyring);
    let resources = Arc::new(stores.resources());
    Objects::new(resources, stores, vault, dir.join("objects"))
}

async fn bucket(objects: &Objects, name: &str, settings: Settings) -> Bucket {
    let new = NewBucket {
        organization: OrganizationId::new(),
        name: name.to_owned(),
        limit_mib: 64,
        settings,
    };
    objects.create(name, None, new).await.unwrap();
    objects.bucket(name).await.unwrap()
}

async fn put(objects: &Objects, bucket: &Bucket, key: &str, body: &str) {
    let new = NewObject {
        key: key.to_owned(),
        size: body.len() as u64,
        ..NewObject::default()
    };
    let body = bytes::Bytes::copy_from_slice(body.as_bytes());
    let body = Box::pin(futures_util::stream::iter([Ok(body)]));
    objects.put(bucket, new, body).await.unwrap();
}

async fn read(objects: &Objects, bucket: &Bucket, key: &str) -> Option<String> {
    let object = objects.get(bucket, key, None).await.ok()?;
    let size = object.size.cast_unsigned();
    let mut body = objects.read(bucket, &object, 0, size).await.ok()?;
    let mut all = Vec::new();
    while let Some(bytes) = body.next().await {
        all.extend_from_slice(&bytes.ok()?);
    }
    Some(String::from_utf8(all).unwrap())
}

/// The files of the objects of a server.
fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files(&path)),
            false => found.push(path),
        }
    }
    found
}

async fn restored(copies: &Copies, of: &Bucket) -> CopiesOf {
    let id = of.resource.id;
    let asked = Restore {
        of: id,
        at: None,
        into: None,
    };
    copies.ask_restore(asked).unwrap();
    copies.round().await;
    copies.one(id).unwrap()
}

#[tokio::test]
async fn a_bucket_lost_or_damaged_comes_back_from_another_server() {
    // The other server, and a key to a bucket of it.
    let there = tempfile::tempdir().unwrap();
    let other = server(there.path(), Arc::new(SystemClock)).await;
    let kept = bucket(&other, "kept", Settings::default()).await;
    let new = NewKey {
        organization: kept.organization,
        name: "copies".into(),
        bucket: Some("kept".into()),
        write: true,
    };
    let (key, secret) = other.add_key(None, new).await.unwrap();
    let listening = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
    let served = s3::app(other.clone()).bind(listening).await.unwrap();
    let url = format!("http://{}", served.local_addr());
    tokio::spawn(served.run());
    let target = S3Target::new(&url, "kept", "server-1", "auto", &key.id, secret).unwrap();

    let here = tempfile::tempdir().unwrap();
    let clock = ManualClock::at(chrono::Utc::now());
    let objects = server(here.path(), Arc::new(clock.clone())).await;
    let photos = bucket(&objects, "photos", Settings::default()).await;
    let versions = Settings {
        versions: true,
        ..Settings::default()
    };
    let papers = bucket(&objects, "papers", versions).await;
    let every = Duration::from_secs(900);
    let copies = Copies::open(
        vec![Arc::new(objects.clone())],
        vec![Destination {
            name: "other".into(),
            target: Arc::new(target),
        }],
        BackupKey::from_bytes([7; 32]),
        here.path().join("copies"),
        CopyPlan {
            buckets_every: every,
            disks_every: every,
            keep: Retention::newest(3),
            keep_removed_days: 30,
            check_every: None,
        },
        Arc::new(Silent),
        Arc::new(clock.clone()),
    )
    .unwrap();

    for n in 0..5 {
        put(
            &objects,
            &photos,
            &format!("p{n}.jpg"),
            &format!("photo {n}"),
        )
        .await;
    }
    put(&objects, &papers, "deed", "first").await;
    put(&objects, &papers, "deed", "second").await;
    objects.delete(&papers, "deed", None).await.unwrap();
    copies.round().await;
    let of = copies.one(photos.resource.id).unwrap();
    assert_eq!((of.name.as_str(), of.error), ("photos", None));
    let sent = other.held(&kept).await.unwrap().objects;

    // A quarter of an hour later: the new one alone is sent.
    put(&objects, &photos, "p5.jpg", "photo 5").await;
    objects.delete(&photos, "p0.jpg", None).await.unwrap();
    clock.advance(every);
    copies.round().await;
    // It, what is said of them all, and the index.
    assert_eq!(other.held(&kept).await.unwrap().objects, sent + 3);
    assert_eq!(copies.one(photos.resource.id).unwrap().copies.len(), 2);
    assert_eq!(copies.one(papers.resource.id).unwrap().copies.len(), 1);
    // They count for the bytes of the last one, on the one destination.
    let kept = hostrix_contracts::usage::Keeps::kept(&copies).await;
    let theirs = kept.iter().find(|k| k.name == "photos").unwrap();
    let last = copies.one(photos.resource.id).unwrap().bytes;
    assert!(last > 0 && theirs.bytes == Some(last), "{theirs:?}");

    // One is damaged on the disk: it is mended from there.
    let damaged = objects.get(&photos, "p3.jpg", None).await.unwrap();
    let name = objects.files(&damaged).unwrap().remove(0);
    let all = files(&here.path().join("objects"));
    let file = all.iter().find(|file| file.ends_with(&name)).unwrap();
    std::fs::write(file, "nothing").unwrap();
    let now = chrono::Utc::now() + chrono::Duration::days(1);
    let (_, broken) = objects.check(now, 100).await.unwrap();
    assert_eq!(broken.len(), 1);
    let from = copies.files(photos.resource.id, &[name]).await.unwrap();
    objects.mend(&broken[0], &from).await.unwrap();
    assert!(objects.broken(&photos).await.unwrap().is_empty());
    assert_eq!(read(&objects, &photos, "p3.jpg").await.unwrap(), "photo 3");

    // Deleted by mistake, then written since: what is missing comes back,
    // what is there stays.
    let before = objects.held(&photos).await.unwrap();
    for n in 1..5 {
        objects
            .delete(&photos, &format!("p{n}.jpg"), None)
            .await
            .unwrap();
    }
    put(&objects, &photos, "p1.jpg", "a newer one").await;
    assert_eq!(restored(&copies, &photos).await.restore_error, None);
    assert_eq!(read(&objects, &photos, "p0.jpg").await, None);
    assert_eq!(
        read(&objects, &photos, "p1.jpg").await.unwrap(),
        "a newer one"
    );
    for n in 2..6 {
        let back = read(&objects, &photos, &format!("p{n}.jpg")).await;
        assert_eq!(back.unwrap(), format!("photo {n}"));
    }
    let held = objects.held(&photos).await.unwrap();
    assert_eq!(
        (held.objects, held.bytes),
        (before.objects, before.bytes + 4)
    );

    // On a new server the database is back, and no file: they all are again.
    for file in files(&here.path().join("objects")) {
        std::fs::remove_file(file).unwrap();
    }
    assert_eq!(read(&objects, &photos, "p2.jpg").await, None);
    assert_eq!(restored(&copies, &photos).await.restore_error, None);
    for n in 2..6 {
        let back = read(&objects, &photos, &format!("p{n}.jpg")).await;
        assert_eq!(back.unwrap(), format!("photo {n}"));
    }
    assert_eq!(objects.held(&photos).await.unwrap(), held);

    // The versions, in their order, and what says that it was deleted.
    let wanted = hostrix_objects::Wanted {
        versions: true,
        limit: 10,
        ..Default::default()
    };
    let listed = objects.list(&papers, &wanted).await.unwrap().objects;
    let said = |all: &[hostrix_objects::StoredObject]| -> Vec<(String, bool, bool)> {
        let of = all.iter();
        of.map(|o| (o.version.clone(), o.latest, o.deleted))
            .collect()
    };
    let before = said(&listed);
    assert_eq!(before.len(), 3);
    for object in &listed {
        objects
            .delete(&papers, "deed", Some(&object.version))
            .await
            .unwrap();
    }
    assert_eq!(restored(&copies, &papers).await.restore_error, None);
    let listed = objects.list(&papers, &wanted).await.unwrap().objects;
    assert_eq!(said(&listed), before);
    let first = &listed[2];
    let mut body = objects.read(&papers, first, 0, 5).await.unwrap();
    assert_eq!(body.next().await.unwrap().unwrap(), "first");
}
