//! The S3 server, asked by the client of the backups and by requests signed
//! here, one by one.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use hostrix_backup::target::{BackupTarget as _, S3Target, SigningRequest, authorization, encode};
use hostrix_contracts::prelude::*;
use hostrix_contracts::usage::Carries as _;
use hostrix_core::clock::SystemClock;
use hostrix_core::secret::Secret;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_objects::{NewBucket, NewKey, Objects, Settings, s3};
use hostrix_secrets::{Keyring, MasterKey, Vault};
use reqwest::{Method, Response, StatusCode};
use sha2::{Digest as _, Sha256};

struct World {
    _dir: tempfile::TempDir,
    objects: Objects,
    organization: OrganizationId,
    host: String,
}

struct Key {
    id: String,
    secret: Secret<String>,
}

fn hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

async fn world() -> (World, Key) {
    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    hostrix_database::migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
    let keyring = Keyring::with_key(MasterKey::generate().unwrap());
    let vault = Vault::new(stores.clone(), keyring);
    let resources = Arc::new(stores.resources());
    let objects = Objects::new(resources, stores, vault, dir.path().join("objects"));
    let listening = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
    let server = s3::app(objects.clone()).bind(listening).await.unwrap();
    let host = server.local_addr().to_string();
    tokio::spawn(server.run());
    let world = World {
        _dir: dir,
        objects,
        organization: OrganizationId::new(),
        host,
    };
    world.bucket("photos", Settings::default()).await;
    let key = world.key(None, true).await;
    (world, key)
}

impl World {
    async fn bucket(&self, name: &str, settings: Settings) {
        let new = NewBucket {
            organization: self.organization,
            name: name.to_owned(),
            limit_mib: 64,
            settings,
        };
        self.objects.create(name, None, new).await.unwrap();
    }

    async fn key(&self, bucket: Option<&str>, write: bool) -> Key {
        let new = NewKey {
            organization: self.organization,
            name: "test".into(),
            bucket: bucket.map(str::to_owned),
            write,
        };
        let (key, secret) = self.objects.add_key(None, new).await.unwrap();
        Key { id: key.id, secret }
    }

    /// A signed request; `path` and `query` in clear, `more` signed too.
    async fn ask(
        &self,
        key: &Key,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        more: &[(&str, &str)],
        body: &[u8],
    ) -> Response {
        let query: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let mut headers = BTreeMap::from([
            ("host".to_owned(), self.host.clone()),
            ("x-amz-content-sha256".to_owned(), hash(body)),
            ("x-amz-date".to_owned(), date.clone()),
        ]);
        headers.extend(more.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        let payload = headers["x-amz-content-sha256"].clone();
        let signed = SigningRequest {
            method: method.as_str(),
            path,
            query: &query,
            headers: &headers,
            payload_hash: &payload,
            amz_date: &date,
            region: "eu-west-3",
        };
        let authorization = authorization(&signed, &key.id, key.secret.expose());
        let said: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k, false), encode(v, false)))
            .collect();
        let url = format!(
            "http://{}{}?{}",
            self.host,
            encode(path, true),
            said.join("&")
        );
        let mut request = reqwest::Client::new().request(method, url);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let request = request.header("authorization", authorization);
        request.body(body.to_vec()).send().await.unwrap()
    }
}

async fn code(response: Response) -> (u16, String) {
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    let code = text.split("<Code>").nth(1).unwrap_or("");
    (status, code.split('<').next().unwrap().to_owned())
}

fn all(text: &str, tag: &str) -> Vec<String> {
    text.split(&format!("<{tag}>"))
        .skip(1)
        .map(|rest| rest.split("</").next().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn hostrix_backs_up_to_itself() {
    let (world, key) = world().await;
    let target = S3Target::new(
        &format!("http://{}", world.host),
        "photos",
        "server one",
        "auto",
        &key.id,
        key.secret.clone(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from");
    let data: Vec<u8> = (0..3_000_000_u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&from, &data).unwrap();
    target.put("hostrix-1.backup", &from).await.unwrap();
    target.put("hostrix-2.backup", &from).await.unwrap();
    let names: Vec<_> = target.list().await.unwrap();
    assert_eq!(names.len(), 2);
    assert_eq!(names[0].bytes, 3_000_000);
    let to = dir.path().join("to");
    target.get("hostrix-1.backup", &to).await.unwrap();
    assert!(std::fs::read(&to).unwrap() == data);
    target.delete("hostrix-1.backup").await.unwrap();
    let gone = target.get("hostrix-1.backup", &to).await.unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn an_object_comes_back_as_it_was_sent() {
    let (world, key) = world().await;
    let path = "/photos/été/a b+c&d=é?.txt";
    let headers = [
        ("content-type", "text/plain; charset=utf-8"),
        ("cache-control", "max-age=60"),
        ("x-amz-meta-author", "someone"),
    ];
    let put = world.ask(&key, Method::PUT, path, &[], &headers, b"0123456789");
    let put = put.await;
    assert_eq!(put.status(), 200);
    let etag = put.headers()["etag"].to_str().unwrap().to_owned();
    assert_eq!(etag, "\"781e5e245d69b566979b86e28d23f2c7\"");
    let got = world.ask(&key, Method::GET, path, &[], &[], b"").await;
    assert_eq!(got.status(), 200);
    for (name, value) in headers {
        assert_eq!(got.headers()[name], value);
    }
    assert_eq!(got.headers()["content-length"], "10");
    let written = got.headers()["last-modified"].to_str().unwrap().to_owned();
    assert_eq!(got.text().await.unwrap(), "0123456789");
    // What went through is counted, and said once.
    let [went] = &world.objects.take()[..] else {
        panic!("one bucket");
    };
    assert_eq!((went.rx_bytes, went.tx_bytes, went.requests), (10, 10, 2));
    assert!(world.objects.take().is_empty());
    let head = world.ask(&key, Method::HEAD, path, &[], &[], b"").await;
    assert_eq!(head.headers()["content-length"], "10");
    // A part of it.
    for (range, part, said) in [
        ("bytes=2-4", "234", "bytes 2-4/10"),
        ("bytes=7-", "789", "bytes 7-9/10"),
        ("bytes=-2", "89", "bytes 8-9/10"),
        ("bytes=8-900", "89", "bytes 8-9/10"),
    ] {
        let range = [("range", range)];
        let got = world.ask(&key, Method::GET, path, &[], &range, b"").await;
        assert_eq!(got.status(), 206);
        assert_eq!(got.headers()["content-range"], said);
        assert_eq!(got.text().await.unwrap(), part);
    }
    let beyond = [("range", "bytes=10-")];
    let got = world.ask(&key, Method::GET, path, &[], &beyond, b"").await;
    assert_eq!(code(got).await, (416, "InvalidRange".into()));
    // Only if it changed, or did not.
    for (name, value, status) in [
        ("if-none-match", etag.as_str(), 304),
        ("if-none-match", "\"other\"", 200),
        ("if-match", etag.as_str(), 200),
        ("if-match", "\"other\"", 412),
        ("if-modified-since", written.as_str(), 304),
        ("if-unmodified-since", written.as_str(), 200),
    ] {
        let said = [(name, value)];
        let got = world.ask(&key, Method::GET, path, &[], &said, b"");
        assert_eq!(got.await.status(), status, "{name}: {value}");
    }
    let new = [("if-none-match", "*")];
    let put = world.ask(&key, Method::PUT, path, &[], &new, b"x").await;
    assert_eq!(code(put).await, (412, "PreconditionFailed".into()));
    // Copied, then replaced by itself with other headers.
    let source = format!("/{}", encode("photos/été/a b+c&d=é?.txt", true));
    let from = [("x-amz-copy-source", source.as_str())];
    let copy = world.ask(&key, Method::PUT, "/photos/copy", &[], &from, b"");
    let copy = copy.await;
    assert_eq!(copy.status(), 200);
    assert!(copy.text().await.unwrap().contains("CopyObjectResult"));
    let got = world.ask(&key, Method::GET, "/photos/copy", &[], &[], b"");
    let got = got.await;
    assert_eq!(got.headers()["x-amz-meta-author"], "someone");
    assert_eq!(got.text().await.unwrap(), "0123456789");
    let itself = [
        ("x-amz-copy-source", "photos/copy"),
        ("x-amz-metadata-directive", "REPLACE"),
        ("content-type", "text/html"),
    ];
    let copy = world.ask(&key, Method::PUT, "/photos/copy", &[], &itself, b"");
    assert_eq!(copy.await.status(), 200);
    let got = world.ask(&key, Method::GET, "/photos/copy", &[], &[], b"");
    let got = got.await;
    assert_eq!(got.headers()["content-type"], "text/html");
    assert!(!got.headers().contains_key("x-amz-meta-author"));
    // Copied only if it is the one that was said: what boto3 does by parts.
    for (tag, status) in [("\"other\"", 412), ("*", 200)] {
        let from = [
            ("x-amz-copy-source", "photos/copy"),
            ("x-amz-copy-source-if-match", tag),
        ];
        let copy = world.ask(&key, Method::PUT, "/photos/again", &[], &from, b"");
        assert_eq!(copy.await.status(), status, "{tag}");
    }
    let from = [
        ("x-amz-copy-source", "photos/copy"),
        ("x-amz-copy-source-if-none-match", "*"),
    ];
    let copy = world.ask(&key, Method::PUT, "/photos/again", &[], &from, b"");
    assert_eq!(code(copy.await).await, (412, "PreconditionFailed".into()));
    // An address signed the old way: said, for whoever has to change it.
    let old = [
        ("AWSAccessKeyId", "HXK"),
        ("Signature", "x"),
        ("Expires", "9"),
    ];
    let url = reqwest::Url::parse_with_params(&format!("http://{}/photos/copy", world.host), old);
    let old = reqwest::get(url.unwrap()).await.unwrap();
    assert_eq!(old.status(), 400);
    let said = old.text().await.unwrap();
    assert!(said.contains("s3v4"), "{said}");
    // Programs read an error of no namespace only.
    assert!(said.contains("<Error><Code>"), "{said}");
    // What is not there is said, not believed.
    let acl = [("x-amz-acl", "public-read")];
    let put = world.ask(&key, Method::PUT, "/photos/p", &[], &acl, b"x");
    assert_eq!(code(put.await).await, (501, "NotImplemented".into()));
    let tags = world.ask(
        &key,
        Method::GET,
        "/photos/copy",
        &[("tagging", "")],
        &[],
        b"",
    );
    assert_eq!(code(tags.await).await, (501, "NotImplemented".into()));
}

#[tokio::test]
async fn what_is_not_signed_as_it_is_is_refused() {
    let (world, key) = world().await;
    let get = async |key: &Key, path: &str| {
        code(world.ask(key, Method::GET, path, &[], &[], b"").await).await
    };
    let put = async |key: &Key, path: &str| {
        code(world.ask(key, Method::PUT, path, &[], &[], b"data").await).await
    };
    assert_eq!(put(&key, "/photos/a").await.0, 200);
    let wrong = Key {
        id: key.id.clone(),
        secret: Secret::new("wrong".into()),
    };
    assert_eq!(get(&wrong, "/photos/a").await.1, "SignatureDoesNotMatch");
    let nobody = Key {
        id: "HXKNOBODY".into(),
        secret: key.secret.clone(),
    };
    assert_eq!(get(&nobody, "/photos/a").await.1, "InvalidAccessKeyId");
    // A body that is not the one signed, in whole or by its MD5.
    let other = hash(b"other");
    for (name, value) in [
        ("x-amz-content-sha256", other.as_str()),
        ("content-md5", "1B2M2Y8AsgTpgAmY7PhCfg=="),
    ] {
        let said = [(name, value)];
        let sent = world.ask(&key, Method::PUT, "/photos/b", &[], &said, b"data");
        assert_eq!(code(sent.await).await, (400, "BadDigest".into()));
    }
    assert_eq!(get(&key, "/photos/b").await, (404, "NoSuchKey".into()));
    // Without a key; without what is asked being signed.
    let url = format!("http://{}/photos/a", world.host);
    let bare = reqwest::get(&url).await.unwrap();
    assert_eq!(code(bare).await, (403, "AccessDenied".into()));
    let date = [("x-amz-date", "20200101T000000Z")];
    let old = world.ask(&key, Method::GET, "/photos/a", &[], &date, b"");
    assert_ne!(old.await.status(), 200);
    // A key that only reads, and only one bucket.
    world.bucket("others", Settings::default()).await;
    let reader = world.key(Some("photos"), false).await;
    assert_eq!(get(&reader, "/photos/a").await.0, 200);
    assert_eq!(
        put(&reader, "/photos/a").await,
        (403, "AccessDenied".into())
    );
    assert_eq!(
        get(&reader, "/others/a").await,
        (403, "AccessDenied".into())
    );
    let from = [("x-amz-copy-source", "photos/a")];
    let only = world.key(Some("others"), true).await;
    let copy = world.ask(&only, Method::PUT, "/others/a", &[], &from, b"");
    assert_eq!(code(copy.await).await, (403, "AccessDenied".into()));
    let list = world.ask(&reader, Method::GET, "/", &[], &[], b"").await;
    assert_eq!(all(&list.text().await.unwrap(), "Name"), ["photos"]);
    assert_eq!(put(&only, "/another").await, (403, "AccessDenied".into()));
    // Someone else's.
    let stranger = World {
        organization: OrganizationId::new(),
        _dir: tempfile::tempdir().unwrap(),
        objects: world.objects.clone(),
        host: world.host.clone(),
    };
    let theirs = stranger.key(None, true).await;
    assert_eq!(
        get(&theirs, "/photos/a").await,
        (403, "AccessDenied".into())
    );
    assert_eq!(
        put(&theirs, "/photos").await,
        (409, "BucketAlreadyExists".into())
    );
    // Revoked, it reads nothing.
    let revoke = world.objects.revoke_key(world.organization, &reader.id);
    revoke.await.unwrap();
    assert_eq!(get(&reader, "/photos/a").await.1, "InvalidAccessKeyId");
}

#[tokio::test]
async fn a_public_bucket_is_read_by_anyone_and_nothing_more() {
    let (world, key) = world().await;
    let settings = Settings {
        public: true,
        ..Settings::default()
    };
    world.bucket("site", settings).await;
    let put = world.ask(&key, Method::PUT, "/site/index.html", &[], &[], b"hello");
    assert_eq!(put.await.status(), 200);
    let url = format!("http://{}/site", world.host);
    let client = reqwest::Client::new();
    let get = client.get(format!("{url}/index.html"));
    let got = get.header("origin", "https://a.example").send().await;
    let got = got.unwrap();
    assert_eq!(got.headers()["access-control-allow-origin"], "*");
    assert_eq!(got.text().await.unwrap(), "hello");
    for request in [
        client.get(&url),
        client.get(format!("{url}/index.html?uploads")),
        client.put(format!("{url}/index.html")).body("x"),
        client.delete(format!("{url}/index.html")),
    ] {
        let refused = code(request.send().await.unwrap()).await;
        assert_eq!(refused, (403, "AccessDenied".into()));
    }
    let asks = client
        .request(Method::OPTIONS, format!("{url}/new"))
        .header("origin", "https://a.example")
        .header(
            "access-control-request-headers",
            "authorization, x-amz-date",
        )
        .send();
    let asks = asks.await.unwrap();
    assert_eq!(asks.status(), 200);
    let allowed = &asks.headers()["access-control-allow-headers"];
    assert_eq!(allowed, "authorization, x-amz-date");
}

#[tokio::test]
async fn an_address_signed_by_the_server_does_one_thing_for_a_while() {
    let (world, _) = world().await;
    world.bucket("others", Settings::default()).await;
    let bucket = world.objects.bucket("photos").await.unwrap();
    let sign = async |method: &str, seconds| {
        let signed = world
            .objects
            .sign(&bucket, method, "a b/é.txt", &world.host, seconds);
        format!("http://{}{}", world.host, signed.await.unwrap().path)
    };
    let client = reqwest::Client::new();
    let put = sign("PUT", 60).await;
    let sent = client.put(&put).body("hello").send().await.unwrap();
    assert_eq!(sent.status(), 200);
    let get = sign("GET", 60).await;
    assert_eq!(
        reqwest::get(&get).await.unwrap().text().await.unwrap(),
        "hello"
    );
    // Nothing else with it.
    for url in [
        get.replace("%C3%A9", "e"),
        get.replace("/photos/", "/others/"),
        get.replace("Expires=60", "Expires=600"),
        format!("{get}&versionId=null"),
        put.clone(),
    ] {
        assert_eq!(reqwest::get(&url).await.unwrap().status(), 403, "{url}");
    }
    assert_eq!(client.delete(&get).send().await.unwrap().status(), 403);
    let short = sign("GET", 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let late = reqwest::get(&short).await.unwrap();
    assert_eq!(code(late).await, (403, "AccessDenied".into()));
}

#[tokio::test]
async fn an_object_is_sent_in_parts() {
    let (world, key) = world().await;
    let begin = [("uploads", "")];
    let headers = [("content-type", "video/mp4")];
    let path = "/photos/film.mp4";
    let begun = world.ask(&key, Method::POST, path, &begin, &headers, b"");
    let upload = all(&begun.await.text().await.unwrap(), "UploadId").remove(0);
    let mut parts = String::new();
    let whole: Vec<u8> = (0..700_000_u32).map(|i| (i % 249) as u8).collect();
    for (number, data) in whole.chunks(300_000).enumerate() {
        let number = (number + 1).to_string();
        let query = [("partNumber", number.as_str()), ("uploadId", &upload)];
        let sent = world.ask(&key, Method::PUT, path, &query, &[], data).await;
        let etag = sent.headers()["etag"].to_str().unwrap().to_owned();
        parts.push_str(&format!(
            "<Part><PartNumber>{number}</PartNumber><ETag>{etag}</ETag></Part>"
        ));
    }
    let query = [("uploadId", upload.as_str())];
    let list = world.ask(&key, Method::GET, path, &query, &[], b"").await;
    let list = list.text().await.unwrap();
    assert_eq!(all(&list, "Size"), ["300000", "300000", "100000"]);
    let wrong = parts.replacen("<PartNumber>1<", "<PartNumber>9<", 1);
    for (said, why) in [
        (&wrong, "InvalidPartOrder"),
        (&"<x/>".to_owned(), "InvalidPartOrder"),
    ] {
        let said = format!("<CompleteMultipartUpload>{said}</CompleteMultipartUpload>");
        let end = world.ask(&key, Method::POST, path, &query, &[], said.as_bytes());
        assert_eq!(code(end.await).await, (400, why.into()));
    }
    let said = format!("<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>");
    let end = world.ask(&key, Method::POST, path, &query, &[], said.as_bytes());
    let end = end.await.text().await.unwrap();
    assert!(all(&end, "ETag")[0].contains("-3"), "{end}");
    let got = world.ask(&key, Method::GET, path, &[], &[], b"").await;
    assert_eq!(got.headers()["content-type"], "video/mp4");
    assert!(got.bytes().await.unwrap() == whole);
    // Across two of its files.
    let range = [("range", "bytes=299999-300001")];
    let got = world.ask(&key, Method::GET, path, &[], &range, b"").await;
    assert_eq!(got.bytes().await.unwrap(), whole[299_999..300_002]);
    let end = world
        .ask(&key, Method::DELETE, path, &query, &[], b"")
        .await;
    assert_eq!(code(end).await, (404, "NoSuchUpload".into()));
}

#[tokio::test]
async fn versions_are_listed_read_and_deleted() {
    let (world, key) = world().await;
    let on = b"<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>";
    let versioning = [("versioning", "")];
    let set = world.ask(&key, Method::PUT, "/photos", &versioning, &[], on);
    assert_eq!(set.await.status(), 200);
    let is = world.ask(&key, Method::GET, "/photos", &versioning, &[], b"");
    assert_eq!(all(&is.await.text().await.unwrap(), "Status"), ["Enabled"]);
    let mut versions = Vec::new();
    for data in ["one", "two"] {
        let put = world.ask(&key, Method::PUT, "/photos/a", &[], &[], data.as_bytes());
        let version = put.await.headers()["x-amz-version-id"]
            .to_str()
            .unwrap()
            .to_owned();
        versions.push(version);
    }
    let gone = world
        .ask(&key, Method::DELETE, "/photos/a", &[], &[], b"")
        .await;
    assert_eq!(gone.headers()["x-amz-delete-marker"], "true");
    let marker = gone.headers()["x-amz-version-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let got = world
        .ask(&key, Method::GET, "/photos/a", &[], &[], b"")
        .await;
    assert_eq!(got.status(), 404);
    assert_eq!(got.headers()["x-amz-delete-marker"], "true");
    let old = [("versionId", versions[0].as_str())];
    let got = world
        .ask(&key, Method::GET, "/photos/a", &old, &[], b"")
        .await;
    assert_eq!(got.text().await.unwrap(), "one");
    let list = world.ask(&key, Method::GET, "/photos", &[("versions", "")], &[], b"");
    let list = list.await.text().await.unwrap();
    assert_eq!(
        all(&list, "VersionId"),
        [marker.as_str(), &versions[1], &versions[0]]
    );
    assert_eq!(all(&list, "IsLatest"), ["true", "false", "false"]);
    let said = format!(
        "<Delete><Object><Key>a</Key><VersionId>{marker}</VersionId></Object>\
         <Object><Key>b</Key></Object></Delete>"
    );
    let delete = [("delete", "")];
    let done = world.ask(&key, Method::POST, "/photos", &delete, &[], said.as_bytes());
    let done = done.await.text().await.unwrap();
    assert_eq!(all(&done, "Key"), ["a", "b"]);
    let got = world
        .ask(&key, Method::GET, "/photos/a", &[], &[], b"")
        .await;
    assert_eq!(got.text().await.unwrap(), "two");
}

#[tokio::test]
async fn buckets_are_made_and_objects_listed_page_by_page() {
    let (world, key) = world().await;
    let ask = async |method, path: &str, query: &[(&str, &str)]| {
        let response = world.ask(&key, method, path, query, &[], b"").await;
        (response.status(), response.text().await.unwrap())
    };
    assert_eq!(ask(Method::PUT, "/tree", &[]).await.0, StatusCode::OK);
    let again = ask(Method::PUT, "/tree", &[]).await;
    assert!(again.1.contains("BucketAlreadyOwnedByYou"));
    let bad = ask(Method::PUT, "/Not_A_Name", &[]).await;
    assert!(bad.1.contains("InvalidBucketName"));
    for name in ["a/1", "a/2", "b & c", "d"] {
        let path = format!("/tree/{name}");
        assert_eq!(ask(Method::PUT, &path, &[]).await.0, 200);
    }
    let first = [("list-type", "2"), ("max-keys", "2"), ("delimiter", "/")];
    let (_, page) = ask(Method::GET, "/tree", &first).await;
    assert_eq!(all(&page, "Key"), ["b &amp; c"]);
    assert_eq!(all(&page, "Prefix"), ["", "a/"]);
    let token = all(&page, "NextContinuationToken").remove(0);
    let next = [first.as_slice(), &[("continuation-token", token.as_str())]].concat();
    let (_, page) = ask(Method::GET, "/tree", &next).await;
    assert_eq!(all(&page, "Key"), ["d"]);
    assert_eq!(all(&page, "IsTruncated"), ["false"]);
    let old = [("marker", "a/1"), ("encoding-type", "url")];
    let (_, page) = ask(Method::GET, "/tree", &old).await;
    assert_eq!(all(&page, "Key"), ["a/2", "b%20%26%20c", "d"]);
    let full = ask(Method::DELETE, "/tree", &[]).await;
    assert!(full.1.contains("BucketNotEmpty"));
    for name in ["a/1", "a/2", "b & c", "d"] {
        let path = format!("/tree/{name}");
        assert_eq!(ask(Method::DELETE, &path, &[]).await.0, 204);
    }
    assert_eq!(ask(Method::DELETE, "/tree", &[]).await.0, 204);
    let none = ask(Method::GET, "/tree", &[]).await;
    assert!(none.1.contains("NoSuchBucket"));
}

#[tokio::test]
async fn a_body_by_chunks_is_checked_chunk_by_chunk() {
    use hmac::{Hmac, KeyInit as _, Mac as _};
    let (world, key) = world().await;
    let sign = |key: &[u8], text: &str| {
        let mut mac = <Hmac<Sha256>>::new_from_slice(key).unwrap();
        mac.update(text.as_bytes());
        mac.finalize().into_bytes().to_vec()
    };
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    let data = [vec![b'a'; 65536], vec![b'b'; 1000]].concat();
    let length = data.len().to_string();
    for altered in [false, true] {
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let scope = format!("{}/auto/s3/aws4_request", &date[..8]);
        let payload = "STREAMING-AWS4-HMAC-SHA256-PAYLOAD";
        let headers = BTreeMap::from([
            ("host".to_owned(), world.host.clone()),
            ("x-amz-content-sha256".to_owned(), payload.to_owned()),
            ("x-amz-date".to_owned(), date.clone()),
            ("x-amz-decoded-content-length".to_owned(), length.clone()),
        ]);
        let request = SigningRequest {
            method: "PUT",
            path: "/photos/chunks",
            query: &[],
            headers: &headers,
            payload_hash: payload,
            amz_date: &date,
            region: "auto",
        };
        let authorization = authorization(&request, &key.id, key.secret.expose());
        let mut signature = authorization.split("Signature=").nth(1).unwrap().to_owned();
        let mut signing = format!("AWS4{}", key.secret.expose()).into_bytes();
        for part in scope.split('/') {
            signing = sign(&signing, part);
        }
        let mut body = Vec::new();
        for chunk in data.chunks(65536).chain([&[][..]]) {
            let text = format!(
                "AWS4-HMAC-SHA256-PAYLOAD\n{date}\n{scope}\n{signature}\n{}\n{}",
                hash(b""),
                hash(chunk)
            );
            signature = hex(&sign(&signing, &text));
            let head = format!("{:x};chunk-signature={signature}\r\n", chunk.len());
            body.extend_from_slice(head.as_bytes());
            body.extend_from_slice(chunk);
            body.extend_from_slice(b"\r\n");
        }
        if altered {
            body[66_000] ^= 1;
        }
        let mut put = reqwest::Client::new()
            .put(format!("http://{}/photos/chunks", world.host))
            .header("content-encoding", "aws-chunked")
            .header("authorization", authorization);
        for (name, value) in &headers {
            put = put.header(name, value);
        }
        let (status, why) = code(put.body(body).send().await.unwrap()).await;
        if altered {
            assert_eq!((status, why.as_str()), (403, "AccessDenied"));
            continue;
        }
        assert_eq!((status, why.as_str()), (200, ""));
        let got = world.ask(&key, Method::GET, "/photos/chunks", &[], &[], b"");
        let got = got.await;
        assert!(!got.headers().contains_key("content-encoding"));
        assert!(got.bytes().await.unwrap() == data);
    }
}
