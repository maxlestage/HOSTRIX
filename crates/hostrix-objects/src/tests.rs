#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use hostrix_core::clock::ManualClock;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_secrets::{Keyring, MasterKey};

use super::*;

struct World {
    dir: tempfile::TempDir,
    clock: ManualClock,
    vault: Vault,
    stores: Stores,
    objects: Objects,
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let clock = ManualClock::at(Utc::now());
    let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
    let keyring = Keyring::with_key(MasterKey::generate().unwrap());
    let vault = Vault::new(stores.clone(), keyring);
    let mut world = World {
        objects: again(&stores, &vault, dir.path()),
        dir,
        clock,
        vault,
        stores,
    };
    world.restart();
    world
}

fn again(stores: &Stores, vault: &Vault, dir: &Path) -> Objects {
    let resources = Arc::new(stores.resources());
    Objects::new(
        resources,
        stores.clone(),
        vault.clone(),
        dir.join("objects"),
    )
}

impl World {
    /// As a server that starts again: nothing is known but what is kept.
    fn restart(&mut self) {
        self.objects = again(&self.stores, &self.vault, self.dir.path());
    }

    async fn bucket(&self, name: &str, settings: Settings) -> Bucket {
        let new = NewBucket {
            organization: OrganizationId::new(),
            name: name.to_owned(),
            limit_mib: 1,
            settings,
        };
        self.objects.create(name, None, new).await.unwrap();
        self.objects.bucket(name).await.unwrap()
    }

    fn files(&self) -> usize {
        fn count(dir: &Path) -> usize {
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            entries
                .map(|e| match e.path() {
                    path if path.is_dir() => count(&path),
                    path if path.extension().is_some() => 0,
                    _ => 1,
                })
                .sum()
        }
        count(&self.dir.path().join("objects"))
    }

    async fn put(&self, bucket: &Bucket, key: &str, data: &[u8]) -> HostrixResult<StoredObject> {
        let new = NewObject {
            key: key.to_owned(),
            size: data.len() as u64,
            ..NewObject::default()
        };
        self.objects.put(bucket, new, stream(data)).await
    }

    async fn text(&self, bucket: &Bucket, key: &str, version: Option<&str>) -> Vec<u8> {
        let object = self.objects.get(bucket, key, version).await.unwrap();
        let size = object.size.cast_unsigned();
        let body = self.objects.read(bucket, &object, 0, size).await.unwrap();
        let read: Vec<Bytes> = body.map(Result::unwrap).collect().await;
        read.concat()
    }

    fn pass(&self, days: u64) {
        self.clock.advance(Duration::from_secs(days * 24 * 3600));
    }
}

fn stream(data: &[u8]) -> Bytestream {
    let chunks: Vec<HostrixResult<Bytes>> = data
        .chunks(1000)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect();
    Box::pin(futures_util::stream::iter(chunks))
}

fn keeping() -> Settings {
    Settings {
        versions: true,
        ..Settings::default()
    }
}

#[tokio::test]
async fn what_is_written_is_read_and_never_in_clear_on_the_disk() {
    let mut world = world().await;
    let bucket = world.bucket("photos", Settings::default()).await;
    let data = b"a secret said in clear".repeat(10_000);
    let made = world.put(&bucket, "a/b.txt", &data).await.unwrap();
    assert_eq!(made.version, NULL_VERSION);
    assert_eq!(world.text(&bucket, "a/b.txt", None).await, data);
    // Any part of it.
    let part = world.objects.read(&bucket, &made, 131_000, 131_100).await;
    let part: Vec<Bytes> = part.unwrap().map(Result::unwrap).collect().await;
    assert_eq!(part.concat(), data[131_000..131_100]);
    // Written again: the file before is gone.
    world.put(&bucket, "a/b.txt", b"short").await.unwrap();
    assert_eq!(world.files(), 1);
    world.restart();
    assert_eq!(world.text(&bucket, "a/b.txt", None).await, b"short");
    let held = world.objects.held(&bucket).await.unwrap();
    assert_eq!((held.objects, held.bytes, held.arriving), (1, 5, 0));
    let mut files = vec![world.dir.path().join("objects")];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
        } else {
            let bytes = std::fs::read(path).unwrap();
            assert!(!bytes.windows(5).any(|w| w == b"short"));
        }
    }
    // The master key replaced, it is read all the same.
    world.vault.rotate_master_key(None).await.unwrap();
    world.restart();
    assert_eq!(world.text(&bucket, "a/b.txt", None).await, b"short");
}

#[tokio::test]
async fn a_bucket_holds_no_more_than_it_may_even_at_once() {
    let world = world().await;
    let bucket = world.bucket("small", Settings::default()).await;
    let data = vec![1; 300 * 1024];
    let keys: Vec<String> = (0..8).map(|i| format!("k{i}")).collect();
    let puts = keys.iter().map(|key| world.put(&bucket, key, &data));
    let done = futures_util::future::join_all(puts).await;
    let refused: Vec<_> = done.iter().filter_map(|d| d.as_ref().err()).collect();
    assert_eq!(refused.len(), 5, "{refused:?}");
    assert!(refused.iter().all(|e| e.kind() == ErrorKind::LimitExceeded));
    assert_eq!(world.files(), 3);
    // One that lies on its size leaves nothing, and gives the room back.
    let held = world.objects.held(&bucket).await.unwrap();
    for size in [10, 2000] {
        let new = NewObject {
            key: "liar".into(),
            size,
            ..NewObject::default()
        };
        let put = world.objects.put(&bucket, new, stream(&[0; 1000])).await;
        assert_eq!(put.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    assert_eq!(world.objects.held(&bucket).await.unwrap(), held);
    assert_eq!(world.files(), 3);
    // Not empty, it stays; emptied, it goes with its key.
    let gone = world.objects.remove("r1", None, &bucket).await;
    assert_eq!(gone.unwrap_err().kind(), ErrorKind::Conflict);
    for key in &keys {
        world.objects.delete(&bucket, key, None).await.unwrap();
    }
    world.objects.remove("r2", None, &bucket).await.unwrap();
    assert_eq!(world.files(), 0);
    let left = world.stores.objects().data_keys().await.unwrap();
    assert!(left.is_empty());
}

#[tokio::test]
async fn the_name_of_a_bucket_is_taken_once_for_everyone() {
    let world = world().await;
    let bucket = world.bucket("photos", Settings::default()).await;
    let new = |name: &str, organization| NewBucket {
        organization,
        name: name.to_owned(),
        limit_mib: 1,
        settings: Settings::default(),
    };
    let other = world
        .objects
        .create("k", None, new("photos", OrganizationId::new()))
        .await;
    assert_eq!(other.unwrap_err().kind(), ErrorKind::Conflict);
    let again = new("photos", bucket.organization);
    let again = world.objects.create("photos", None, again).await.unwrap();
    assert!(again.again);
    for bad in ["ab", "-a-b", "A-B-C", "a.b.c", "a_b"] {
        let made = world
            .objects
            .create(bad, None, new(bad, bucket.organization));
        let refused = made.await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput, "{bad}");
    }
}

#[tokio::test]
async fn versions_are_kept_for_as_long_as_it_was_said() {
    let world = world().await;
    let settings = Settings {
        keep_days: Some(10),
        old_days: Some(20),
        expire_days: Some(100),
        ..keeping()
    };
    let bucket = world.bucket("kept", settings.clone()).await;
    let first = world.put(&bucket, "a", b"one").await.unwrap();
    world.pass(5);
    world.put(&bucket, "a", b"two").await.unwrap();
    assert_eq!(world.text(&bucket, "a", None).await, b"two");
    assert_eq!(world.text(&bucket, "a", Some(&first.version)).await, b"one");
    // Kept, whoever asks; and nobody shortens it.
    let delete = world.objects.delete(&bucket, "a", Some(&first.version));
    assert_eq!(
        delete.await.unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    let shorter = Settings {
        keep_days: Some(1),
        ..settings
    };
    let change = world
        .objects
        .change("c", None, &bucket, None, shorter, None);
    assert_eq!(change.await.unwrap_err().kind(), ErrorKind::Conflict);
    // Deleted: only said to be.
    let marker = world.objects.delete(&bucket, "a", None).await.unwrap();
    let marker = marker.unwrap();
    assert!(marker.deleted);
    assert!(world.objects.get(&bucket, "a", None).await.unwrap().deleted);
    // The marker taken away, it is there again.
    let version = Some(marker.version.as_str());
    world.objects.delete(&bucket, "a", version).await.unwrap();
    assert_eq!(world.text(&bucket, "a", None).await, b"two");
    // Twenty days after it was replaced, not after it was written.
    world.pass(19);
    assert_eq!(world.objects.sweep().await.unwrap().objects, 0);
    world.pass(2);
    assert_eq!(world.objects.sweep().await.unwrap().objects, 1);
    assert_eq!(world.files(), 1);
    // Its time comes, then that of its last version, and nothing is left.
    world.pass(80);
    assert_eq!(world.objects.sweep().await.unwrap().objects, 1);
    assert_eq!(world.objects.held(&bucket).await.unwrap().objects, 2);
    world.pass(21);
    assert_eq!(world.objects.sweep().await.unwrap().objects, 1);
    let held = world.objects.held(&bucket).await.unwrap();
    assert_eq!(held, Held::default());
    assert_eq!(world.files(), 0);
}

#[test]
fn settings_hold_together() {
    let bad = [
        Settings {
            keep_days: Some(1),
            ..Settings::default()
        },
        Settings {
            keep_days: Some(9),
            old_days: Some(3),
            ..keeping()
        },
        Settings {
            expire_days: Some(0),
            ..Settings::default()
        },
    ];
    for settings in bad {
        assert!(settings.check().is_err(), "{settings:?}");
    }
}

#[tokio::test]
async fn folders_are_told_once_and_a_list_goes_on_where_it_stopped() {
    let world = world().await;
    let bucket = world.bucket("tree", keeping()).await;
    let mut keys: Vec<String> = (0..5).map(|i| format!("a/{i}")).collect();
    keys.extend(["a", "a.txt", "b/x/1", "b/y", "c"].map(String::from));
    for key in &keys {
        world.put(&bucket, key, b"1").await.unwrap();
        world.put(&bucket, key, b"2").await.unwrap();
    }
    keys.sort();
    for limit in [1, 2, 3, 100] {
        let mut wanted = Wanted {
            delimiter: "/".into(),
            limit,
            ..Wanted::default()
        };
        let (mut objects, mut folders) = (Vec::new(), Vec::new());
        loop {
            let found = world.objects.list(&bucket, &wanted).await.unwrap();
            assert!((found.objects.len() + found.folders.len()) as u64 <= limit);
            objects.extend(found.objects.into_iter().map(|o| o.key));
            folders.extend(found.folders);
            let Some((next, _)) = found.next else {
                break;
            };
            wanted.after = Some(next);
        }
        assert_eq!(objects, ["a", "a.txt", "c"], "{limit}");
        assert_eq!(folders, ["a/", "b/"], "{limit}");
        // Every version, across the same key.
        let mut wanted = Wanted {
            versions: true,
            limit,
            ..Wanted::default()
        };
        let mut all = Vec::new();
        loop {
            let found = world.objects.list(&bucket, &wanted).await.unwrap();
            all.extend(found.objects.into_iter().map(|o| (o.key, o.latest)));
            let Some((next, version)) = found.next else {
                break;
            };
            (wanted.after, wanted.after_version) = (Some(next), version);
        }
        let wished: Vec<(String, bool)> = keys
            .iter()
            .flat_map(|k| [(k.clone(), true), (k.clone(), false)])
            .collect();
        assert_eq!(all, wished, "{limit}");
    }
}

#[tokio::test]
async fn an_object_sent_in_parts_is_one_whatever_stops() {
    let mut world = world().await;
    let bucket = world.bucket("parts", Settings::default()).await;
    let new = NewObject {
        key: "big".into(),
        ..NewObject::default()
    };
    let upload = world.objects.begin(&bucket, new.clone()).await.unwrap();
    let to = ("big", upload.as_str());
    let mut sent = Vec::new();
    for (number, byte) in [(3, b'c'), (1, b'x'), (1, b'a'), (7, b'z')] {
        let data = [byte; 5000];
        let part = world
            .objects
            .send(&bucket, to, number, 5000, None, stream(&data));
        sent.push(part.await.unwrap());
    }
    assert_eq!(world.files(), 3, "the part sent again took its place");
    world.restart();
    let held = world.objects.held(&bucket).await.unwrap();
    assert_eq!((held.objects, held.arriving), (0, 15_000));
    let not = [(1, sent[1].etag.clone()), (3, sent[0].etag.clone())];
    let refused = world.objects.complete(&bucket, "big", &upload, &not, false);
    assert!(refused.await.is_err(), "the digest of the part replaced");
    let wanted = [(1, sent[2].etag.clone()), (3, sent[0].etag.clone())];
    // Stopped once written, before the upload ends: asked again, it is the
    // same object, whole.
    let dir = world.objects.dir(bucket.resource.id).join("uploads");
    let copy = world.dir.path().join("copy");
    std::fs::create_dir(&copy).unwrap();
    for entry in std::fs::read_dir(dir.join(&upload)).unwrap().flatten() {
        std::fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
    }
    let complete = async |world: &World| {
        let done = &world.objects;
        done.complete(&bucket, "big", &upload, &wanted, false).await
    };
    let made = complete(&world).await.unwrap();
    assert!(made.etag.ends_with("-2"), "{}", made.etag);
    std::fs::rename(&copy, dir.join(&upload)).unwrap();
    // The part not used went at the first time.
    std::fs::remove_file(dir.join(&upload).join("7.json")).unwrap();
    world.restart();
    complete(&world).await.unwrap();
    let whole = [vec![b'a'; 5000], vec![b'c'; 5000]].concat();
    assert_eq!(world.text(&bucket, "big", None).await, whole);
    assert_eq!(world.files(), 2);
    let held = world.objects.held(&bucket).await.unwrap();
    assert_eq!((held.objects, held.bytes, held.arriving), (1, 10_000, 0));
    // One nobody goes on with ends by itself, one given up at once.
    let left = world.objects.begin(&bucket, new.clone()).await.unwrap();
    let to = ("big", left.as_str());
    let part = world.objects.send(&bucket, to, 1, 3, None, stream(b"abc"));
    part.await.unwrap();
    let given_up = world.objects.begin(&bucket, new).await.unwrap();
    let abort = world.objects.abort(&bucket, "big", &given_up);
    abort.await.unwrap();
    assert_eq!(world.objects.uploads(&bucket).await.unwrap().len(), 1);
    world.pass(8);
    assert_eq!(world.objects.sweep().await.unwrap().uploads, 1);
    assert_eq!(world.files(), 2);
    assert_eq!(world.text(&bucket, "big", None).await, whole);
    let nowhere = world.objects.abort(&bucket, "big", "../../secrets").await;
    assert_eq!(nowhere.unwrap_err().kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn files_nothing_refers_to_go_and_no_other() {
    let world = world().await;
    let bucket = world.bucket("swept", Settings::default()).await;
    world.put(&bucket, "a", b"kept").await.unwrap();
    let dir = world.objects.dir(bucket.resource.id).join("files");
    let (old, new) = (dir.join("ff").join("ff01"), dir.join("ff").join("ff02"));
    std::fs::create_dir_all(dir.join("ff")).unwrap();
    std::fs::write(&old, "lost").unwrap();
    std::fs::write(&new, "being written").unwrap();
    // All but the last one are old.
    let before = std::time::SystemTime::now() - 2 * ORPHAN;
    for path in old_files(&dir, Duration::ZERO).await.unwrap() {
        if path != new {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(before).unwrap();
        }
    }
    assert_eq!(world.objects.sweep().await.unwrap().files, 1);
    assert!(!old.exists() && new.exists());
    assert_eq!(world.text(&bucket, "a", None).await, b"kept");
}

#[tokio::test]
async fn an_object_altered_on_the_disk_is_found_and_never_given() {
    let world = world().await;
    let bucket = world.bucket("checked", Settings::default()).await;
    world.put(&bucket, "good", b"good").await.unwrap();
    let bad = world.put(&bucket, "bad", b"bad").await.unwrap();
    let file = &parts(&bad).unwrap()[0].file;
    let path = blob::path(&world.objects.dir(bucket.resource.id), file);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[25] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    let now = world.clock.now();
    let (read, broken) = world.objects.check(now, 10).await.unwrap();
    assert_eq!((read, broken.len()), (2, 1));
    assert!(broken[0].broken.as_ref().unwrap().contains("altered"));
    assert!(world.objects.read(&bucket, &bad, 0, 3).await.is_err());
    assert_eq!(world.objects.broken(&bucket).await.unwrap().len(), 1);
    // Read already, they wait their turn; written again, it is right.
    assert_eq!(world.objects.check(now, 10).await.unwrap().0, 0);
    world.put(&bucket, "bad", b"new").await.unwrap();
    assert!(world.objects.broken(&bucket).await.unwrap().is_empty());
    assert_eq!(world.objects.check(now, 10).await.unwrap().0, 1);
}

#[tokio::test]
async fn a_key_is_shown_once_and_its_secret_kept_nowhere() {
    let mut world = world().await;
    let bucket = world.bucket("keys", Settings::default()).await;
    let new = NewKey {
        organization: bucket.organization,
        name: "backup".into(),
        bucket: Some("keys".into()),
        write: true,
    };
    let (key, secret) = world.objects.add_key(None, new.clone()).await.unwrap();
    assert_eq!((key.id.len(), &key.id[..3]), (20, "HXK"));
    world.vault.rotate_master_key(None).await.unwrap();
    world.restart();
    let (_, known) = world.objects.known(&key.id).await.unwrap().unwrap();
    assert_eq!(known.expose(), secret.expose());
    // The bucket of someone else is not there.
    let other = NewKey {
        organization: OrganizationId::new(),
        ..new
    };
    let refused = world.objects.add_key(None, other).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotFound);
    let revoke = world.objects.revoke_key(OrganizationId::new(), &key.id);
    assert_eq!(revoke.await.unwrap_err().kind(), ErrorKind::NotFound);
    let revoke = world.objects.revoke_key(bucket.organization, &key.id);
    revoke.await.unwrap();
    assert!(world.objects.known(&key.id).await.unwrap().is_none());
}
