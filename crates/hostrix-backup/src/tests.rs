use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Mutex;

use bytes::Bytes;
use hostrix_core::ErrorKind;
use hostrix_core::clock::{ManualClock, SystemClock};
use hostrix_core::id::AppId;
use hostrix_core::secret::Secret;
use hostrix_database::DatabaseOptions;
use hostrix_database::migrations;
use hostrix_database::stores::{NewApp, Stores};
use hostrix_events::{EventBus, Filter};
use hostrix_snapshot::NoFreezer;
use hostrix_storage::Storage;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use super::target::{SigningRequest, authorization, encode};
use super::*;

const MIB: usize = 1024 * 1024;

fn key() -> BackupKey {
    BackupKey::from_bytes([9; 32])
}

#[test]
fn backups_open_only_whole_and_with_their_key() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    let sealed = dir.path().join("sealed");
    let opened = dir.path().join("opened");
    for size in [0, 1, MIB - 1, MIB, MIB + 1, 2 * MIB + MIB / 2] {
        let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        std::fs::write(&plain, &data).unwrap();
        crypt::seal_file(&key(), "b.hxb", &plain, &sealed).unwrap();
        crypt::open_file(&key(), "b.hxb", &sealed, &opened).unwrap();
        assert_eq!(std::fs::read(&opened).unwrap(), data, "{size} bytes");
    }
    let sealed_bytes = std::fs::read(&sealed).unwrap();
    let refused = |bytes: &[u8], key: &BackupKey, name: &str| {
        std::fs::write(&sealed, bytes).unwrap();
        crypt::open_file(key, name, &sealed, &opened).unwrap_err()
    };
    // Another key: said by its id.
    let error = refused(&sealed_bytes, &BackupKey::from_bytes([1; 32]), "b.hxb");
    assert!(error.to_string().contains("made with the key"), "{error}");
    // Another backup's name, a flipped byte, cut short, bytes added.
    assert_eq!(
        refused(&sealed_bytes, &key(), "other.hxb").kind(),
        ErrorKind::Conflict
    );
    let mut flipped = sealed_bytes.clone();
    let at = flipped.len() / 2;
    flipped[at] ^= 1;
    assert_eq!(
        refused(&flipped, &key(), "b.hxb").kind(),
        ErrorKind::Conflict
    );
    // Without its last chunk: the chunk before is not marked last.
    let first_chunk = 36 + 4 + MIB + 16;
    assert!(
        refused(&sealed_bytes[..first_chunk], &key(), "b.hxb")
            .to_string()
            .contains("cut short")
    );
    let mut longer = sealed_bytes.clone();
    longer.push(0);
    assert!(
        refused(&longer, &key(), "b.hxb")
            .to_string()
            .contains("after its end")
    );
    assert!(
        refused(b"nope", &key(), "b.hxb")
            .to_string()
            .contains("not a backup")
    );
    assert!(
        !format!("{:?}", key()).contains("0909"),
        "no key in the journal"
    );
}

#[test]
fn a_backup_is_due_from_the_last_one_kept_not_from_the_start() {
    let now = Utc::now();
    let (hour, day) = (Duration::from_secs(3600), Duration::from_secs(86_400));
    let ago = |hours| Some(now - chrono::Duration::hours(hours));
    assert_eq!(until_due(ago(5), now, day), hour * 19);
    assert_eq!(until_due(ago(30), now, day), SOON);
    assert_eq!(until_due(None, now, day), SOON);
    // A clock put back.
    assert_eq!(until_due(ago(-2), now, day), day);
}

#[test]
fn the_backup_key_is_kept_in_a_private_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets/backup.key");
    let first = BackupKey::load_or_create(&file).unwrap();
    assert_eq!(BackupKey::load_or_create(&file).unwrap().id(), first.id());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::write(&file, "short").unwrap();
    assert_eq!(
        BackupKey::load_or_create(&file).unwrap_err().kind(),
        ErrorKind::Config
    );
}

#[test]
fn signatures_match_the_examples_of_aws() {
    let headers = BTreeMap::from([
        (
            "host".to_owned(),
            "examplebucket.s3.amazonaws.com".to_owned(),
        ),
        ("range".to_owned(), "bytes=0-9".to_owned()),
        (
            "x-amz-content-sha256".to_owned(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
        ),
        ("x-amz-date".to_owned(), "20130524T000000Z".to_owned()),
    ]);
    let auth = authorization(
        &SigningRequest {
            method: "GET",
            path: "/test.txt",
            query: &[],
            headers: &headers,
            payload_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            amz_date: "20130524T000000Z",
            region: "us-east-1",
        },
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    );
    assert!(auth.starts_with(
        "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, "
    ));
    assert!(
        auth.ends_with(
            "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        ),
        "{auth}"
    );

    // Listing, with a query.
    let headers = BTreeMap::from([
        (
            "host".to_owned(),
            "examplebucket.s3.amazonaws.com".to_owned(),
        ),
        (
            "x-amz-content-sha256".to_owned(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
        ),
        ("x-amz-date".to_owned(), "20130524T000000Z".to_owned()),
    ]);
    let auth = authorization(
        &SigningRequest {
            method: "GET",
            path: "/",
            query: &[
                ("max-keys".into(), "2".into()),
                ("prefix".into(), "J".into()),
            ],
            headers: &headers,
            payload_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            amz_date: "20130524T000000Z",
            region: "us-east-1",
        },
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    );
    assert!(
        auth.ends_with(
            "Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
        ),
        "{auth}"
    );
    assert_eq!(encode("a b/c~é", false), "a%20b%2Fc~%C3%A9");
    assert_eq!(encode("a b/c", true), "a%20b/c");
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// An S3 bucket that checks every signature with the secret it shares,
/// and lists two objects a page.
#[derive(Default)]
struct FakeS3 {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    refused: Mutex<u32>,
}

async fn fake_s3(secret: &'static str) -> (SocketAddr, Arc<FakeS3>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bucket = Arc::new(FakeS3::default());
    let shared = Arc::clone(&bucket);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let bucket = Arc::clone(&shared);
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |request: Request<Incoming>| {
                    let bucket = Arc::clone(&bucket);
                    async move { Ok::<_, Infallible>(answer(&bucket, secret, request).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (addr, bucket)
}

async fn answer(
    bucket: &FakeS3,
    secret: &str,
    request: Request<Incoming>,
) -> Response<Full<Bytes>> {
    let reply = |status: StatusCode, body: String| {
        let mut response = Response::new(Full::new(Bytes::from(body)));
        *response.status_mut() = status;
        response
    };
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let query: Vec<(String, String)> = request
        .uri()
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect();
    let path = decode(request.uri().path());
    let headers = BTreeMap::from([
        ("host".to_owned(), header("host")),
        (
            "x-amz-content-sha256".to_owned(),
            header("x-amz-content-sha256"),
        ),
        ("x-amz-date".to_owned(), header("x-amz-date")),
    ]);
    let expected = authorization(
        &SigningRequest {
            method: request.method().as_str(),
            path: &path,
            query: &query,
            headers: &headers,
            payload_hash: &header("x-amz-content-sha256"),
            amz_date: &header("x-amz-date"),
            region: "auto",
        },
        "KEYID",
        secret,
    );
    if header("authorization") != expected {
        *bucket.refused.lock().unwrap() += 1;
        return reply(
            StatusCode::FORBIDDEN,
            "<Error><Code>SignatureDoesNotMatch</Code></Error>".into(),
        );
    }
    let method = request.method().clone();
    let key = path.strip_prefix("/backups/").unwrap_or("").to_owned();
    match (method.as_str(), key.is_empty()) {
        ("PUT", false) => {
            let body = request.into_body().collect().await.unwrap().to_bytes();
            bucket.objects.lock().unwrap().insert(key, body.to_vec());
            reply(StatusCode::OK, String::new())
        }
        ("GET", false) => match bucket.objects.lock().unwrap().get(&key) {
            Some(body) => Response::new(Full::new(Bytes::from(body.clone()))),
            None => reply(
                StatusCode::NOT_FOUND,
                "<Error><Code>NoSuchKey</Code></Error>".into(),
            ),
        },
        ("DELETE", false) => {
            bucket.objects.lock().unwrap().remove(&key);
            reply(StatusCode::NO_CONTENT, String::new())
        }
        ("GET", true) => {
            let params: HashMap<String, String> = query.into_iter().collect();
            let prefix = params.get("prefix").cloned().unwrap_or_default();
            let after = params
                .get("continuation-token")
                .cloned()
                .unwrap_or_default();
            let objects = bucket.objects.lock().unwrap();
            let keys: Vec<(&String, usize)> = objects
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix) && **k > after)
                .map(|(k, v)| (k, v.len()))
                .collect();
            let page = &keys[..keys.len().min(2)];
            let mut xml = String::from("<ListBucketResult>");
            for (k, size) in page {
                xml.push_str(&format!(
                    "<Contents><Key>{k}</Key><Size>{size}</Size></Contents>"
                ));
            }
            if keys.len() > 2 {
                xml.push_str(&format!(
                    "<IsTruncated>true</IsTruncated><NextContinuationToken>{}</NextContinuationToken>",
                    page[1].0
                ));
            } else {
                xml.push_str("<IsTruncated>false</IsTruncated>");
            }
            xml.push_str("</ListBucketResult>");
            reply(StatusCode::OK, xml)
        }
        _ => reply(StatusCode::METHOD_NOT_ALLOWED, String::new()),
    }
}

#[tokio::test]
async fn a_bucket_receives_lists_returns_and_deletes() {
    let (addr, bucket) = fake_s3("s3cr3t").await;
    let target = S3Target::new(
        &format!("http://{addr}"),
        "backups",
        "server-1",
        "auto",
        "KEYID",
        Secret::new("s3cr3t".into()),
    )
    .unwrap();
    assert!(target.describe().contains("bucket backups"));
    assert!(!format!("{target:?}").contains("s3cr3t"));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    for n in 1..=5 {
        std::fs::write(&file, vec![n as u8; n * 10]).unwrap();
        target
            .put(&format!("hostrix-{n}.hxb"), &file)
            .await
            .unwrap();
    }
    assert!(
        bucket
            .objects
            .lock()
            .unwrap()
            .contains_key("server-1/hostrix-3.hxb")
    );
    // Five, over three pages.
    let listed = target.list().await.unwrap();
    assert_eq!(listed.len(), 5);
    assert_eq!(
        listed[2],
        Stored {
            name: "hostrix-3.hxb".into(),
            bytes: 30
        }
    );
    let back = dir.path().join("back");
    target.get("hostrix-4.hxb", &back).await.unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), vec![4u8; 40]);
    target.delete("hostrix-4.hxb").await.unwrap();
    target.delete("hostrix-4.hxb").await.unwrap();
    assert_eq!(
        target.get("hostrix-4.hxb", &back).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        *bucket.refused.lock().unwrap(),
        0,
        "every request was signed right"
    );

    // A wrong secret is refused by the bucket.
    let wrong = S3Target::new(
        &format!("http://{addr}"),
        "backups",
        "",
        "auto",
        "KEYID",
        Secret::new("nope".into()),
    )
    .unwrap();
    let error = wrong.list().await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    assert!(
        error.to_string().contains("SignatureDoesNotMatch"),
        "{error}"
    );
    assert!(S3Target::new("ftp://x", "b", "", "auto", "k", Secret::new("s".into())).is_err());
}

struct World {
    dir: tempfile::TempDir,
    database: Arc<Database>,
    storage: Storage,
    app: AppId,
    bus: Arc<EventBus>,
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let database = Arc::new(Database::open(o).unwrap());
    migrations::migrate(&database).await.unwrap();
    let stores = Stores::new(Arc::clone(&database), Arc::new(ManualClock::default()));
    let app = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30);
    let data = storage.ensure(app, "data").unwrap();
    std::fs::write(data.join("orders"), "order 1").unwrap();
    World {
        dir,
        database,
        storage,
        app,
        bus: EventBus::new(64, 100),
    }
}

fn backups(w: &World, targets: Vec<Arc<dyn BackupTarget>>, keep: usize) -> Backups {
    Backups::new(
        Snapshots::new(
            w.dir.path().join("snapshots"),
            w.storage.clone(),
            Arc::new(NoFreezer),
        ),
        targets,
        key(),
        w.dir.path().join("work"),
        keep,
        w.bus.clone(),
        Arc::new(SystemClock),
    )
}

#[tokio::test]
async fn backups_are_sent_kept_and_fetched_back() {
    let w = world().await;
    let (addr, _bucket) = fake_s3("s3cr3t").await;
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let r2: Arc<dyn BackupTarget> = Arc::new(
        S3Target::new(
            &format!("http://{addr}"),
            "backups",
            "",
            "auto",
            "KEYID",
            Secret::new("s3cr3t".into()),
        )
        .unwrap(),
    );
    let all = backups(&w, vec![folder.clone(), r2.clone()], 2);
    let mut names = Vec::new();
    for _ in 0..3 {
        let report = all.run(&w.database).await.unwrap();
        assert_eq!(report.sent_to.len(), 2);
        assert!(report.failed.is_empty());
        assert!(report.name.starts_with("hostrix-") && report.name.ends_with(".hxb"));
        assert_eq!(snapshot_of(&report.name).unwrap(), report.snapshot);
        names.push(report.name);
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }
    // The newest two on each destination, two snapshots on the server.
    for target in [&folder, &r2] {
        let kept: Vec<String> = target
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(kept, [names[1].clone(), names[2].clone()]);
    }
    assert_eq!(all.snapshots().list().unwrap().len(), 2);
    assert_eq!(all.list().await.unwrap()[0].name, names[2]);
    assert_eq!(
        w.bus.history(&Filter::all().kind("backup_completed")).len(),
        3
    );
    // Nothing readable in the backup itself.
    let raw = std::fs::read(w.dir.path().join("disk2").join(&names[2])).unwrap();
    assert!(!raw.windows(7).any(|w| w == b"order 1"));
    assert!(
        std::fs::read_dir(w.dir.path().join("work"))
            .unwrap()
            .next()
            .is_none(),
        "no file left"
    );

    // Fetched back from the bucket alone, then the volume restored.
    let snapshot = snapshot_of(&names[2]).unwrap();
    std::fs::remove_dir_all(all.snapshots().path(snapshot)).unwrap();
    let only_r2 = backups(&w, vec![r2.clone()], 2);
    assert_eq!(only_r2.fetch(&names[2]).await.unwrap(), snapshot);
    std::fs::write(
        w.storage.path(w.app, "data").unwrap().join("orders"),
        "changed",
    )
    .unwrap();
    only_r2
        .snapshots()
        .restore_volumes(snapshot, None)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(w.storage.path(w.app, "data").unwrap().join("orders")).unwrap(),
        "order 1"
    );
    assert_eq!(
        only_r2.fetch(&names[0]).await.unwrap_err().kind(),
        ErrorKind::NotFound,
        "pruned"
    );
    assert!(only_r2.fetch("not-a-backup").await.is_err());
}

#[tokio::test]
async fn a_file_is_kept_beside_the_backups_and_not_pruned_with_them() {
    let w = world().await;
    let (addr, _bucket) = fake_s3("s3cr3t").await;
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let r2: Arc<dyn BackupTarget> = Arc::new(
        S3Target::new(
            &format!("http://{addr}"),
            "backups",
            "",
            "auto",
            "KEYID",
            Secret::new("s3cr3t".into()),
        )
        .unwrap(),
    );
    let all = backups(&w, vec![folder.clone(), r2.clone()], 1);
    let copy = w.dir.path().join("audit-000000000001.jsonl");
    std::fs::write(&copy, "{\"seq\":1,\"action\":\"user.sign_in\"}\n").unwrap();
    let reached = all
        .send_aside("audit-000000000001.jsonl", &copy)
        .await
        .unwrap();
    assert_eq!(reached.len(), 2);
    // Encrypted there, as the backups are.
    let stored = w.dir.path().join("disk2/audit-000000000001.jsonl.hxa");
    let raw = std::fs::read(&stored).unwrap();
    assert!(!raw.windows(12).any(|w| w == b"user.sign_in"));

    // Backups come and go: it stays, and is no backup to restore.
    for _ in 0..2 {
        all.run(&w.database).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }
    for target in [&folder, &r2] {
        let kept: Vec<String> = target
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(kept.len(), 2, "one backup and the file: {kept:?}");
        assert!(kept.contains(&"audit-000000000001.jsonl.hxa".to_owned()));
    }
    assert_eq!(all.list().await.unwrap().len(), 1);
    let aside = all.list_aside().await.unwrap();
    assert_eq!(aside.len(), 1);
    assert_eq!(aside[0].name, "audit-000000000001.jsonl");

    // Sent again with more in it, it replaces what was there; fetched back
    // from the bucket alone, it is what was sent.
    std::fs::write(&copy, "{\"seq\":1}\n{\"seq\":2}\n").unwrap();
    all.send_aside("audit-000000000001.jsonl", &copy)
        .await
        .unwrap();
    let only_r2 = backups(&w, vec![r2.clone()], 1);
    let back = w.dir.path().join("back.jsonl");
    only_r2
        .fetch_aside("audit-000000000001.jsonl", &back)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&back).unwrap(),
        "{\"seq\":1}\n{\"seq\":2}\n"
    );
    // Altered where it is kept, it is refused.
    let mut raw = std::fs::read(&stored).unwrap();
    let last = raw.len() - 1;
    raw[last] ^= 1;
    std::fs::write(&stored, raw).unwrap();
    let only_folder = backups(&w, vec![folder.clone()], 1);
    let refused = only_folder
        .fetch_aside("audit-000000000001.jsonl", &back)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Conflict, "{refused}");
    // What was never sent is not found; with no destination, nothing goes.
    assert!(only_r2.fetch_aside("audit-9.jsonl", &back).await.is_err());
    let none = backups(&w, Vec::new(), 1);
    let error = none.send_aside("audit-9.jsonl", &copy).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Config);
    assert!(
        std::fs::read_dir(w.dir.path().join("work"))
            .unwrap()
            .next()
            .is_none(),
        "no file left"
    );
}

#[tokio::test]
async fn the_audit_log_is_copied_apart_and_sent_away() {
    use hostrix_database::audit::archive::AuditArchive;
    use hostrix_database::audit::{Actor, AuditQuery, NewEntry};

    let w = world().await;
    let clock = ManualClock::default();
    let stores = Stores::new(Arc::clone(&w.database), Arc::new(clock.clone()));
    let act = async |action: &str| {
        clock.advance(std::time::Duration::from_secs(1));
        stores
            .audit()
            .record(NewEntry::new(Actor::System("test".into()), action))
            .await
            .unwrap()
    };
    let archive = AuditArchive::new(w.dir.path().join("backups/audit"));
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let down: Arc<dyn BackupTarget> = Arc::new(
        S3Target::new(
            "http://127.0.0.1:9",
            "backups",
            "",
            "auto",
            "KEYID",
            Secret::new("s".into()),
        )
        .unwrap(),
    );
    let copy = |targets: Vec<Arc<dyn BackupTarget>>| {
        AuditCopy::new(
            archive.clone(),
            stores.clone(),
            w.bus.clone(),
            Arc::new(clock.clone()),
        )
        .sent_with(backups(&w, targets, 1))
    };

    // Nothing was copied yet: nothing to find wrong at start.
    assert_eq!(audit::at_start(&archive, &stores).await.unwrap(), None);
    act("app.create").await;
    act("secret.set").await;
    let there = copy(vec![folder.clone()]);
    let copied = there.sync().await.unwrap();
    assert_eq!((copied.added, copied.sent, copied.waiting), (2, 1, 0));
    assert_eq!(copied.head, stores.audit().head().await.unwrap());
    let lineage = archive.lineage().unwrap().unwrap();
    let away = format!("audit-{lineage}-000000000001.jsonl");
    // Away, it is encrypted; fetched back, it is the copy.
    let raw = std::fs::read(w.dir.path().join("disk2").join(format!("{away}.hxa"))).unwrap();
    assert!(!raw.windows(10).any(|w| w == b"secret.set"));
    let back = w.dir.path().join("back.jsonl");
    let fetch = backups(&w, vec![folder.clone()], 1);
    fetch.fetch_aside(&away, &back).await.unwrap();
    assert_eq!(
        std::fs::read(&back).unwrap(),
        std::fs::read(&archive.files().unwrap()[0]).unwrap()
    );
    // Nothing new: nothing sent.
    let copied = there.sync().await.unwrap();
    assert_eq!((copied.added, copied.sent), (0, 0));

    // A destination that does not answer: the file waits, and goes at the
    // next sync that reaches one.
    act("user.sign_in").await;
    let nowhere = copy(vec![down]);
    let copied = nowhere.sync().await.unwrap();
    assert_eq!((copied.added, copied.sent, copied.waiting), (1, 0, 1));
    let copied = nowhere.sync().await.unwrap();
    assert_eq!((copied.added, copied.sent, copied.waiting), (0, 0, 1));
    // The copy on the server has it all the same.
    assert_eq!(archive.verify_log(stores.audit()).await.unwrap().entries, 3);
    assert_eq!(audit::at_start(&archive, &stores).await.unwrap(), None);

    // Another database put in the place of this one, with a log of its own
    // (rewritten, or of another server): nothing more is copied, and a
    // critical alert says so, once.
    let w2 = world().await;
    let other = Stores::new(Arc::clone(&w2.database), Arc::new(clock.clone()));
    for action in ["user.create", "app.create", "app.delete", "user.delete"] {
        clock.advance(std::time::Duration::from_secs(1));
        other
            .audit()
            .record(NewEntry::new(Actor::System("test".into()), action))
            .await
            .unwrap();
    }
    let replaced = AuditCopy::new(
        archive.clone(),
        other.clone(),
        w.bus.clone(),
        Arc::new(clock.clone()),
    )
    .sent_with(backups(&w, vec![folder.clone()], 1));
    for _ in 0..2 {
        let refused = replaced.sync().await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Conflict, "{refused}");
    }
    let alerts = w.bus.history(&Filter::all().kind("alert"));
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(matches!(
        &alerts[0].kind,
        EventKind::Alert { severity: Severity::Critical, message }
            if message.contains("the audit log is no longer copied")
                && message.contains("rewritten up to entry 3")
    ));
    assert_eq!(archive.verify().unwrap().entries, 3);

    // At the next start the copy is kept whole aside, the fact is written
    // in the log, and a new copy starts beside the old one away.
    clock.advance(std::time::Duration::from_secs(60));
    let aside = audit::at_start(&archive, &other).await.unwrap().unwrap();
    assert!(aside.reason.contains("rewritten up to entry 3"), "{aside}");
    let kept = aside.kept.clone().unwrap();
    assert_eq!(AuditArchive::new(&kept).verify().unwrap().entries, 3);
    assert!(aside.to_string().contains("the copy is kept in"), "{aside}");
    let last = &other.audit().list(&AuditQuery::default()).await.unwrap()[0];
    assert_eq!(last.action, "audit.copy.restart");
    assert!(last.details.contains("audit-until-3-"), "{}", last.details);
    let copied = replaced.sync().await.unwrap();
    assert_eq!((copied.added, copied.sent), (5, 1));
    let sent: Vec<String> = folder
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(sent.len(), 2, "the copy before stays away too: {sent:?}");
    assert_eq!(audit::at_start(&archive, &other).await.unwrap(), None);
}

#[tokio::test]
async fn a_destination_that_fails_is_said() {
    let w = world().await;
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let down: Arc<dyn BackupTarget> = Arc::new(
        S3Target::new(
            "http://127.0.0.1:9",
            "backups",
            "",
            "auto",
            "KEYID",
            Secret::new("s".into()),
        )
        .unwrap(),
    );
    let report = backups(&w, vec![down.clone(), folder], 3)
        .run(&w.database)
        .await
        .unwrap();
    assert_eq!(report.sent_to.len(), 1);
    assert_eq!(report.failed.len(), 1);
    let alerts = w.bus.history(&Filter::all().kind("alert"));
    assert!(matches!(
        &alerts[0].kind,
        EventKind::Alert {
            severity: Severity::Warning,
            ..
        }
    ));

    // None reached: an error, and a critical alert.
    let error = backups(&w, vec![down], 3)
        .run(&w.database)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    let alerts = w.bus.history(&Filter::all().kind("alert"));
    assert!(alerts.iter().any(|e| matches!(
        &e.kind,
        EventKind::Alert {
            severity: Severity::Critical,
            ..
        }
    )));
    assert_eq!(
        backups(&w, vec![], 3)
            .run(&w.database)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Config
    );
}

#[tokio::test]
async fn a_server_that_lost_everything_comes_back_from_a_backup() {
    let w = world().await;
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let all = backups(&w, vec![folder.clone()], 3);
    let report = all.run(&w.database).await.unwrap();

    // The disk is lost: database, volumes, snapshots.
    w.database.close().unwrap();
    for gone in ["db", "volumes", "snapshots"] {
        std::fs::remove_dir_all(w.dir.path().join(gone)).unwrap();
    }
    let fresh = backups(&w, vec![folder], 3);
    let mut options = DatabaseOptions::new(w.dir.path().join("db"), w.dir.path().join("key"));
    options.sync = false;
    let restored = fresh.restore_full(&report.name, options).await.unwrap();
    assert_eq!(restored.volumes, 1);
    assert_eq!(
        std::fs::read_to_string(w.storage.path(w.app, "data").unwrap().join("orders")).unwrap(),
        "order 1"
    );
    let mut o = DatabaseOptions::new(w.dir.path().join("db"), w.dir.path().join("key"));
    o.sync = false;
    let stores = Stores::new(
        Arc::new(Database::open(o).unwrap()),
        Arc::new(ManualClock::default()),
    );
    assert_eq!(stores.apps().get(w.app).await.unwrap().name, "shop");

    // Into a database that is not empty: refused.
    let mut o = DatabaseOptions::new(w.dir.path().join("db"), w.dir.path().join("key"));
    o.sync = false;
    assert_eq!(
        fresh
            .restore_full(&report.name, o)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
}

#[tokio::test]
async fn each_backup_is_proved_to_restore() {
    let w = world().await;
    let second = w.storage.ensure(w.app, "uploads").unwrap();
    std::fs::write(second.join("a"), "1").unwrap();
    std::fs::write(second.join("b"), "2").unwrap();
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let key_file = w.dir.path().join("key");
    let options: DrillOptions = Arc::new(move |dir: &Path| DatabaseOptions::new(dir, &key_file));
    let all = backups(&w, vec![folder], 3).with_drill(Arc::clone(&options));
    let report = all.run(&w.database).await.unwrap();
    let drill = all.drill(&report.name, options.as_ref()).await.unwrap();
    assert_eq!(drill.apps, 1);
    assert!(drill.tables >= 5, "{drill:?}");
    assert_eq!(drill.volumes, 2);
    assert_eq!(drill.files, 3);
    // Nothing left behind, nothing of the server touched.
    assert!(
        std::fs::read_dir(w.dir.path().join("work"))
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(std::fs::read_to_string(second.join("a")).unwrap(), "1");

    // A backup damaged at its destination fails its drill.
    let stored = w.dir.path().join("disk2").join(&report.name);
    let mut bytes = std::fs::read(&stored).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    std::fs::write(&stored, bytes).unwrap();
    let error = all.drill(&report.name, options.as_ref()).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict, "{error}");
    // With the wrong database key: the database does not open.
    let wrong: DrillOptions =
        Arc::new(|dir: &Path| DatabaseOptions::new(dir, dir.with_extension("other-key")));
    let fine = all.run(&w.database).await.unwrap();
    assert!(all.drill(&fine.name, wrong.as_ref()).await.is_err());
    assert!(all.drill(&fine.name, options.as_ref()).await.is_ok());
}

#[tokio::test]
async fn the_last_backups_are_remembered() {
    let w = world().await;
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let all = backups(&w, vec![folder], 3).with_every(std::time::Duration::from_secs(3600));
    assert_eq!(all.state(), BackupState::default());
    assert_eq!(all.every(), std::time::Duration::from_secs(3600));
    let report = all.run(&w.database).await.unwrap();
    let key_file = w.dir.path().join("key");
    all.drill(&report.name, &move |dir: &Path| {
        DatabaseOptions::new(dir, &key_file)
    })
    .await
    .unwrap();
    let state = all.clone().state();
    assert!(state.last_success_at.is_some());
    assert_eq!(state.last_name.as_deref(), Some(report.name.as_str()));
    assert_eq!(state.last_drill, Some(Ok(report.name.clone())));
    // A failure is remembered, the last success kept.
    let down: Arc<dyn BackupTarget> = Arc::new(
        S3Target::new(
            "http://127.0.0.1:9",
            "b",
            "",
            "auto",
            "K",
            Secret::new("s".into()),
        )
        .unwrap(),
    );
    let failing = Backups {
        targets: vec![down],
        ..all.clone()
    };
    assert!(failing.run(&w.database).await.is_err());
    let state = all.state();
    assert!(state.last_error.is_some());
    assert_eq!(state.last_name.as_deref(), Some(report.name.as_str()));
}

#[tokio::test]
async fn a_backup_holds_the_configuration_and_its_keys_under_a_passphrase() {
    let w = world().await;
    let folder: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(w.dir.path().join("disk2")));
    let secrets = w.dir.path().join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    for (file, content) in [
        ("backup.key", "B"),
        ("database.key", "D"),
        ("master.key", "M"),
        ("retired-0a1b.key", "R"),
        ("retired-x.key", "not one"),
        ("other.txt", "O"),
    ] {
        std::fs::write(secrets.join(file), content).unwrap();
    }
    let config = w.dir.path().join("hostrix.toml");
    std::fs::write(&config, "[api]\nlisten = \"127.0.0.1:7070\"\n").unwrap();
    let beside = w.dir.path().join("hostrix.env");
    std::fs::write(&beside, "HOSTRIX_OIDC__CLIENT_SECRET=of-the-provider\n").unwrap();
    let passphrase = "correct horse battery staple";
    let all = backups(&w, vec![folder.clone()], 1)
        .with_file("hostrix.toml", &config)
        .with_file(SETTINGS_ENV, &beside)
        .with_sealed_keys(Secret::new(passphrase.to_owned()), &secrets);
    let report = all.run(&w.database).await.unwrap();

    // Beside the backup, its keys: sealed, never in clear.
    let keys_file = w
        .dir
        .path()
        .join("disk2")
        .join(format!("{}{KEYS_SUFFIX}", report.name));
    let sealed = std::fs::read(&keys_file).unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("database.key"));
    let work = w.dir.path().join("elsewhere");
    let opened = Backups::fetch_keys(
        std::slice::from_ref(&folder),
        &work,
        &report.name,
        passphrase,
    )
    .await
    .unwrap();
    assert_eq!(
        opened.keys().collect::<Vec<_>>(),
        [
            "backup.key",
            "database.key",
            "master.key",
            "retired-0a1b.key"
        ]
    );
    assert_eq!(opened["master.key"], b"M");
    assert!(
        Backups::fetch_keys(
            std::slice::from_ref(&folder),
            &work,
            &report.name,
            "not the passphrase at all"
        )
        .await
        .is_err()
    );

    // The configuration comes back with the restore.
    w.database.close().unwrap();
    for gone in ["db", "volumes", "snapshots"] {
        std::fs::remove_dir_all(w.dir.path().join(gone)).unwrap();
    }
    let mut options = DatabaseOptions::new(w.dir.path().join("db"), w.dir.path().join("key"));
    options.sync = false;
    let restored = backups(&w, vec![folder.clone()], 1)
        .restore_full(&report.name, options)
        .await
        .unwrap();
    let [(name, file)] = restored.settings.as_slice() else {
        panic!("{:?}", restored.settings);
    };
    assert_eq!(name, SETTINGS_ENV);
    assert!(
        std::fs::read_to_string(file)
            .unwrap()
            .contains("of-the-provider")
    );
    let configuration = restored.configuration.unwrap();
    assert!(
        std::fs::read_to_string(configuration)
            .unwrap()
            .contains("127.0.0.1:7070")
    );

    // Pruned with its backup.
    let next = all.run(&Arc::new(reopened(&w))).await.unwrap();
    assert!(
        !keys_file.exists(),
        "the keys of a pruned backup go with it"
    );
    assert!(
        w.dir
            .path()
            .join("disk2")
            .join(format!("{}{KEYS_SUFFIX}", next.name))
            .exists()
    );
}

/// The database of `w`, opened again after a restore.
fn reopened(w: &World) -> Database {
    let mut o = DatabaseOptions::new(w.dir.path().join("db"), w.dir.path().join("key"));
    o.sync = false;
    Database::open(o).unwrap()
}

#[tokio::test]
async fn a_backup_whose_files_do_not_match_its_manifest_is_refused() {
    let w = world().await;
    let folder = w.dir.path().join("disk2");
    let target: Arc<dyn BackupTarget> = Arc::new(DirectoryTarget::new(&folder));
    let report = backups(&w, vec![target.clone()], 3)
        .run(&w.database)
        .await
        .unwrap();

    // Made again by someone with the key: the same files, one changed, the
    // manifest left as it was. The encryption is whole; the manifest says no.
    let sealed = folder.join(&report.name);
    let unpacked = w.dir.path().join("unpacked");
    let tar = w.dir.path().join("plain.tar");
    crypt::open_file(&key(), &report.name, &sealed, &tar).unwrap();
    std::fs::create_dir_all(&unpacked).unwrap();
    tar::Archive::new(std::fs::File::open(&tar).unwrap())
        .unpack(&unpacked)
        .unwrap();
    let manifest: Manifest =
        serde_json::from_slice(&std::fs::read(unpacked.join(MANIFEST)).unwrap()).unwrap();
    let victim = manifest
        .files
        .iter()
        .find(|f| f.path.starts_with("database/"))
        .unwrap();
    std::fs::write(unpacked.join(&victim.path), b"forged").unwrap();
    let mut forged = tar::Builder::new(std::fs::File::create(&tar).unwrap());
    forged.append_dir_all(".", &unpacked).unwrap();
    forged.into_inner().unwrap();
    crypt::seal_file(&key(), &report.name, &tar, &sealed).unwrap();

    let error = backups(&w, vec![target], 3)
        .fetch(&report.name)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&format!("{} was changed", victim.path)),
        "{error}"
    );
    assert!(
        !w.dir
            .path()
            .join("snapshots")
            .join(report.snapshot.to_string())
            .join("server")
            .exists()
    );
}
