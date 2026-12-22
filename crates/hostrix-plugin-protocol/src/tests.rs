#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use hostrix_core::prelude::{ErrorKind, HostrixError, HostrixResult};
use hostrix_update::{Keys, ReleaseKey, Signed, hex, sha256};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use super::*;
use crate::talk::talk_within;

/// The manifest of the plugin of these tests, holding `main.py`.
fn manifest() -> Value {
    json!({
        "format": 1, "protocol": 1, "name": "pushover", "version": "1.0.0", "kind": "channel",
        "summary": "Alerts on a phone, through Pushover", "run": "main.py",
        "permissions": {
            "alerts": true,
            "https": [{"host": "api.pushover.net", "methods": ["POST"]}],
            "secrets": [
                {"name": "token", "host": "api.pushover.net", "in": "form", "at": "token"},
                {"name": "user", "host": "api.pushover.net", "in": "form", "at": "user"}
            ],
            "system": true
        },
        "settings": [{"name": "priority", "about": "From -2 to 2", "required": false}],
        "files": [{"path": "main.py", "bytes": 4, "sha256": sha256(b"main")}]
    })
}

/// [`manifest`], the value at `pointer` replaced.
fn with(pointer: &str, value: Value) -> Value {
    let mut manifest = manifest();
    *manifest.pointer_mut(pointer).unwrap() = value;
    manifest
}

fn read(manifest: &Value) -> HostrixResult<Manifest> {
    Manifest::read(&serde_json::to_vec(manifest).unwrap())
}

/// Why `manifest` is refused.
fn refused(manifest: &Value) -> String {
    let error = read(manifest).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    error.to_string()
}

fn file(path: &str) -> Value {
    json!({"path": path, "bytes": 4, "sha256": sha256(b"main")})
}

fn keys(key: &ReleaseKey) -> Keys {
    Keys::parse(&[key.public()]).unwrap()
}

/// A package around `manifest`, whatever it says, properly signed.
fn package(manifest: &[u8], key: &ReleaseKey, files: &[&[u8]]) -> Vec<u8> {
    let length = u32::try_from(manifest.len()).unwrap();
    [
        b"HOSTRIX-PLUGIN 1\n",
        length.to_be_bytes().as_slice(),
        manifest,
        &key.sign_for(b"hostrix plugin\n", manifest),
        &files.concat(),
    ]
    .concat()
}

/// A plugin in a folder: its description and two files.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut description = manifest();
    description.as_object_mut().unwrap().remove("files");
    std::fs::write(
        dir.path().join(DESCRIPTION),
        serde_json::to_vec_pretty(&description).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.path().join("main.py"), "print('hello')\n").unwrap();
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(dir.path().join("lib/form.py"), "").unwrap();
    dir
}

fn pack_refused(dir: &Path, key: &ReleaseKey) -> String {
    let error = Package::pack(dir, key).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    error.to_string()
}

#[test]
fn a_manifest_reads_and_says_its_permissions() {
    let read = read(&manifest()).unwrap();
    assert_eq!(read.kind, Kind::Channel);
    assert_eq!(read.file_name(), "pushover-1.0.0.hostrix-plugin");
    assert_eq!(
        read.permissions(&BTreeMap::new()).unwrap(),
        [
            "alerts:read",
            "https:POST:api.pushover.net",
            "secret:token:api.pushover.net:form:token",
            "secret:user:api.pushover.net:form:user",
            "system:read",
        ]
    );
    // What it writes is what it reads.
    assert_eq!(serde_json::to_value(&read).unwrap(), manifest());
}

#[test]
fn every_place_of_a_secret_reads_and_writes() {
    let host = "api.example.org";
    let places = [
        (
            json!({"in": "header", "header": "authorization", "prefix": "Bearer "}),
            "header:authorization",
        ),
        (
            json!({"in": "path", "segment": 0, "prefix": "bot"}),
            "path:0",
        ),
        (
            json!({"in": "json", "at": "/auth/token"}),
            "json:/auth/token",
        ),
        (
            json!({"in": "form", "at": "user[token]"}),
            "form:user[token]",
        ),
    ];
    for (place, shown) in places {
        let mut secret = place;
        secret["name"] = json!("token");
        secret["host"] = json!(host);
        let mut manifest = with("/permissions/https/0/host", json!(host));
        manifest["permissions"]["secrets"] = json!([secret]);
        let read = read(&manifest).unwrap();
        assert_eq!(read.permissions.secrets[0].place.to_string(), shown);
        assert_eq!(serde_json::to_value(&read).unwrap(), manifest);
    }
}

#[test]
fn what_a_manifest_may_not_say() {
    let long = "x".repeat(201);
    for (pointer, value, why) in [
        ("/name", json!("Push Over"), "not the name of a plugin"),
        ("/version", json!("1.0"), "not a version"),
        ("/version", json!("1.0.0-rc.1"), "not a version"),
        ("/kind", json!("backup"), "unknown variant"),
        ("/summary", json!(long), "`summary`"),
        ("/summary", json!("safe\u{202E}gpj.exe"), "`summary`"),
        ("/summary", json!("two\nlines"), "`summary`"),
        ("/summary", json!("no\u{200B}space"), "`summary`"),
        ("/run", json!("other.py"), "not one of its files"),
        ("/permissions/alerts", json!(false), "takes the alerts"),
        (
            "/permissions/https/0/host",
            json!("127.0.0.1"),
            "not a host",
        ),
        (
            "/permissions/https/0/host",
            json!("localhost"),
            "not a host",
        ),
        ("/permissions/https/0/host", json!("$"), "not a host"),
        ("/permissions/https/0/host", json!("$a.b"), "not a host"),
        ("/permissions/https/0/methods", json!([]), "no method"),
        (
            "/permissions/https/0/methods",
            json!(["POST", "POST"]),
            "twice",
        ),
        (
            "/permissions/https/0/methods",
            json!(["DELETE"]),
            "unknown variant",
        ),
        (
            "/permissions/secrets/0/host",
            json!("evil.example.org"),
            "not one of the hosts",
        ),
        (
            "/permissions/secrets/0/name",
            json!("a b"),
            "not the name of a secret",
        ),
        ("/permissions/secrets/0/at", json!("a b"), "cannot be put"),
        ("/permissions/secrets/0/at", json!("user"), "the same place"),
        (
            "/permissions/secrets/0/in",
            json!("body"),
            "unknown variant",
        ),
        (
            "/permissions/secrets/0/in",
            json!("header"),
            "takes `header`",
        ),
        ("/settings/0/name", json!("A"), "the setting `A`"),
        ("/settings/0/about", json!(long), "the setting `priority`"),
        ("/files", json!([]), "1 to 16 files"),
        (
            "/files/0/bytes",
            json!(MAX_FILES_BYTES + 1),
            "at most, together",
        ),
        ("/files/0/bytes", json!(-1), "does not read"),
        (
            "/files/0/sha256",
            json!(sha256(b"main").to_uppercase()),
            "SHA-256",
        ),
        ("/files/0/sha256", json!("00"), "SHA-256"),
    ] {
        let error = refused(&with(pointer, value.clone()));
        assert!(error.contains(why), "{pointer} = {value}: {error}");
    }
}

#[test]
fn nothing_unknown_goes_unseen() {
    for place in [
        "",
        "/permissions",
        "/permissions/https/0",
        "/permissions/secrets/0",
        "/settings/0",
        "/files/0",
    ] {
        let mut manifest = manifest();
        let object = if place.is_empty() {
            &mut manifest
        } else {
            manifest.pointer_mut(place).unwrap()
        };
        object["network"] = json!(true);
        let error = refused(&manifest);
        assert!(
            error.contains("unknown field `network`"),
            "{place}: {error}"
        );
    }
    // A name made to reorder the message that quotes it does not.
    let mut manifest = manifest();
    manifest["\u{202E}"] = json!(1);
    assert!(!refused(&manifest).contains('\u{202E}'));
}

#[test]
fn a_later_format_is_said_so() {
    for field in ["format", "protocol"] {
        let mut manifest = manifest();
        manifest[field] = json!(2);
        manifest["something_new"] = json!(true);
        let error = refused(&manifest);
        assert!(error.contains(&format!("{field} 2")), "{error}");
    }
    let huge = vec![b' '; MAX_MANIFEST + 1];
    let error = Manifest::read(&huge).unwrap_err().to_string();
    assert!(error.contains("over 65536 bytes"), "{error}");
}

#[test]
fn a_version_is_written_in_one_way() {
    assert_eq!(version_numbers("1.0.0"), Some([1, 0, 0]));
    assert_eq!(
        version_numbers("0.10.999999999"),
        Some([0, 10, 999_999_999])
    );
    assert!(version_numbers("0.10.0") > version_numbers("0.9.9"));
    for bad in [
        "",
        "1",
        "1.0",
        "1.0.0.0",
        "1..0",
        "v1.0.0",
        "01.0.0",
        "1.00.0",
        "+1.0.0",
        "1.0.0 ",
        "1.0.0-a",
        "1.0.1000000000",
        "1.0.٣",
    ] {
        assert_eq!(version_numbers(bad), None, "{bad}");
    }
}

#[test]
fn the_files_stay_in_their_folder() {
    let with_file = |path: &str| {
        let mut manifest = manifest();
        manifest["files"].as_array_mut().unwrap().push(file(path));
        manifest
    };
    for good in ["lib/a.py", "a", "...", ".a", "main.pyc", "main"] {
        assert!(read(&with_file(good)).is_ok(), "{good}");
    }
    for bad in [
        "",
        "/etc/passwd",
        "..",
        "../a",
        "a/../b",
        "a/./b",
        "a//b",
        "a/",
        "é",
        "a b",
        "a\\b",
        "a\0",
        "a\n",
        &"x".repeat(129),
    ] {
        let error = refused(&with_file(bad));
        assert!(error.contains("not a path"), "{bad:?}: {error}");
    }
    assert!(refused(&with_file("main.py")).contains("there twice"));
    assert!(refused(&with_file("main.py/a")).contains("a file and a folder"));
    let files = |n: usize| {
        let more = (1..n).map(|i| file(&format!("f{i}")));
        with(
            "/files",
            [file("main.py")].into_iter().chain(more).collect(),
        )
    };
    assert!(read(&files(16)).is_ok());
    assert!(refused(&files(17)).contains("1 to 16 files, not 17"));
    // Sizes that would come back to nothing if they were only added up.
    let mut manifest = files(3);
    manifest["files"][1]["bytes"] = json!(u64::MAX);
    assert!(refused(&manifest).contains("at most, together"));
}

#[test]
fn a_secret_goes_to_one_place_only() {
    let secrets = |places: Value| {
        let list: Vec<Value> = places
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, place)| {
                let mut secret = place.clone();
                secret["name"] = json!(format!("s{i}"));
                secret["host"] = json!("api.pushover.net");
                secret
            })
            .collect();
        with("/permissions/secrets", json!(list))
    };
    let header = |name: &str| json!({"in": "header", "header": name});
    let at = |place: &str, at: &str| json!({"in": place, "at": at});
    for good in [
        json!([header("x-token"), header("x-user"), at("form", "token")]),
        json!([at("json", "/a/b"), at("json", "/a/c"), at("json", "/ab")]),
        json!([at("json", "/a~1b~0")]),
        json!([{"in": "path", "segment": 15}]),
    ] {
        assert!(read(&secrets(good.clone())).is_ok(), "{good}");
    }
    for bad in [
        json!([header("Authorization")]),
        json!([header("cookie")]),
        json!([header("host")]),
        json!([header("x-forwarded-for")]),
        json!([header("a b")]),
        json!([header("")]),
        json!([{"in": "header", "header": "x-token", "prefix": "a\r\nx: "}]),
        json!([{"in": "header", "header": "x-token", "at": "x"}]),
        json!([{"in": "path", "segment": 16}]),
        json!([{"in": "path", "segment": 0, "prefix": "a/../"}]),
        json!([{"in": "path", "prefix": "bot"}]),
        json!([at("json", "")]),
        json!([at("json", "token")]),
        json!([at("json", "/a~2")]),
        json!([at("json", "/a~")]),
        json!([at("form", "")]),
        json!([at("form", "tok\u{202E}en")]),
        json!([header("x-token"), header("x-token")]),
        json!([at("json", "/a"), at("json", "/a/b")]),
        json!([at("json", "/a/b"), at("json", "/a")]),
        json!([at("json", "/a"), at("form", "b")]),
        json!(
            (0..9)
                .map(|i| at("form", &format!("f{i}")))
                .collect::<Vec<_>>()
        ),
    ] {
        refused(&secrets(bad));
    }
}

#[test]
fn a_host_of_the_configuration_is_shown_as_it_is() {
    let mut asked = with("/permissions/https/0/host", json!("$server"));
    asked["permissions"]["secrets"] =
        json!([{"name": "token", "host": "$server", "in": "header", "header": "authorization"}]);
    let plugin = read(&asked).unwrap();
    let given = |host: &str| BTreeMap::from([("server".to_owned(), host.to_owned())]);
    assert_eq!(plugin.permissions.https[0].given(), Some("server"));
    assert_eq!(
        plugin.permissions(&given("ntfy.example.org")).unwrap(),
        [
            "alerts:read",
            "https:POST:ntfy.example.org",
            "secret:token:ntfy.example.org:header:authorization",
            "system:read",
        ]
    );
    let error = plugin.permissions(&BTreeMap::new()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not give the host `server`")
    );
    for bad in ["127.0.0.1", "$server", "ntfy.example.org/x", ""] {
        assert!(plugin.permissions(&given(bad)).is_err(), "{bad}");
    }
    // Given as another of its hosts, it would mix what goes to each.
    asked["permissions"]["https"]
        .as_array_mut()
        .unwrap()
        .push(json!({"host": "ntfy.sh", "methods": ["GET"]}));
    let error = read(&asked)
        .unwrap()
        .permissions(&given("ntfy.sh"))
        .unwrap_err();
    assert!(error.to_string().contains("the same one, ntfy.sh"));
}

#[test]
fn a_folder_is_packed_then_opened_as_it_was() {
    let dir = folder();
    let (key, _) = ReleaseKey::generate().unwrap();
    let (bytes, digest) = Package::pack(dir.path(), &key).unwrap();
    let opened = Package::open(&bytes, &keys(&key)).unwrap();
    assert_eq!(opened.digest, digest);
    assert_eq!(opened.key, key.public());
    assert_eq!(
        opened.files,
        [
            ("lib/form.py".to_owned(), Vec::new()),
            ("main.py".to_owned(), b"print('hello')\n".to_vec()),
        ]
    );
    // The same folder, the same package: anybody may check what was built.
    assert_eq!(Package::pack(dir.path(), &key).unwrap().0, bytes);
    // The start is enough to say what it is.
    let mut start = &bytes[..bytes.len() - 15];
    assert_eq!(
        Package::head(&mut start, &keys(&key)).unwrap(),
        (opened.manifest.clone(), digest.clone(), key.public())
    );
    assert_eq!(
        Package::unverified(&mut bytes.as_slice()).unwrap(),
        (opened.manifest, digest)
    );
    // One of two keys, while it changes.
    let (new, _) = ReleaseKey::generate().unwrap();
    let both = Keys::parse(&[new.public(), key.public()]).unwrap();
    assert_eq!(Package::open(&bytes, &both).unwrap().key, key.public());
}

#[test]
fn what_is_not_packed() {
    let (key, secret) = ReleaseKey::generate().unwrap();
    let dir = folder();
    std::fs::write(dir.path().join("key.txt"), format!("{secret}\n")).unwrap();
    let error = pack_refused(dir.path(), &key);
    assert!(error.contains("key.txt holds the secret key") && !error.contains(&secret));

    let dir = folder();
    std::fs::write(dir.path().join("lib/.env"), "TOKEN=x").unwrap();
    assert!(pack_refused(dir.path(), &key).contains("lib/.env is hidden"));

    // Neither a link to a file, nor to a folder.
    let outside = folder();
    for target in [outside.path().join("main.py"), outside.path().to_owned()] {
        let dir = folder();
        std::os::unix::fs::symlink(target, dir.path().join("linked")).unwrap();
        assert!(pack_refused(dir.path(), &key).contains("linked is not a file"));
    }

    let dir = folder();
    for i in 0..15 {
        std::fs::write(dir.path().join(format!("f{i}")), "").unwrap();
    }
    assert!(pack_refused(dir.path(), &key).contains("16 files at most"));

    let dir = folder();
    std::fs::write(
        dir.path().join(DESCRIPTION),
        serde_json::to_vec(&manifest()).unwrap(),
    )
    .unwrap();
    assert!(pack_refused(dir.path(), &key).contains("take it out of plugin.json"));

    let dir = folder();
    std::fs::remove_file(dir.path().join("main.py")).unwrap();
    assert!(pack_refused(dir.path(), &key).contains("not one of its files"));

    let empty = tempfile::tempdir().unwrap();
    let error = Package::pack(empty.path(), &key).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

#[test]
fn only_what_a_known_key_signed_is_a_package() {
    let (key, _) = ReleaseKey::generate().unwrap();
    let (other, _) = ReleaseKey::generate().unwrap();
    let text = serde_json::to_vec(&manifest()).unwrap();
    let good = package(&text, &key, &[b"main"]);
    Package::open(&good, &keys(&key)).unwrap();

    let refused = |bytes: &[u8], keys: &Keys| {
        let error = Package::open(bytes, keys).unwrap_err();
        // Never `Unauthenticated`: the person who asks is not at fault.
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        error.to_string()
    };
    assert!(refused(&good, &keys(&other)).contains("no key known here"));
    assert!(refused(&good, &Keys::default()).contains("no key to check"));
    // Any byte changed, wherever it is.
    for at in 0..good.len() {
        let mut changed = good.clone();
        changed[at] ^= 1;
        refused(&changed, &keys(&key));
    }
    // The signature comes first: what nobody known wrote is not even read.
    assert!(refused(&package(b"garbage", &other, &[]), &keys(&key)).contains("no key known here"));
    assert!(refused(&package(b"garbage", &key, &[]), &keys(&key)).contains("does not read"));
}

#[test]
fn a_release_is_not_a_plugin_nor_the_reverse() {
    let (key, _) = ReleaseKey::generate().unwrap();
    // One text that is both, so that only what was signed tells them apart.
    let text = json!({
        "version": "9.0.0", "programs": {}, "protocols": [1], "updates_from": "0.1.0"
    })
    .to_string();
    let release = key.sign(&text);
    assert!(release.verify(&keys(&key)).is_ok());
    let as_plugin = Signed {
        manifest: text.clone(),
        signature: hex(&key.sign_for(b"hostrix plugin\n", text.as_bytes())),
    };
    assert!(as_plugin.verify(&keys(&key)).is_err());

    let text = serde_json::to_string(&manifest()).unwrap();
    let mut bytes = package(text.as_bytes(), &key, &[b"main"]);
    let of_release = key.sign(&text).signature;
    let at = bytes.len() - 4 - 64;
    for (i, byte) in bytes[at..at + 64].iter_mut().enumerate() {
        *byte = u8::from_str_radix(&of_release[2 * i..2 * i + 2], 16).unwrap();
    }
    let error = Package::open(&bytes, &keys(&key)).unwrap_err();
    assert!(error.to_string().contains("no key known here"), "{error}");
}

#[test]
fn a_package_is_whole_and_nothing_more() {
    let (key, _) = ReleaseKey::generate().unwrap();
    let text = serde_json::to_vec(&manifest()).unwrap();
    let good = package(&text, &key, &[b"main"]);
    let why = |bytes: &[u8]| {
        let error = Package::open(bytes, &keys(&key)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        error.to_string()
    };
    for end in 0..good.len() {
        why(&good[..end]);
    }
    assert!(why(&good[..40]).contains("cut short"));
    assert!(why(&[good.as_slice(), b"\0"].concat()).contains("weigh 5 bytes"));
    assert!(why(&package(&text, &key, &[b"mail"])).contains("not the file that was signed"));
    assert!(why(b"PK\x03\x04 something else, long enough").contains("not the package"));
    // A length nobody could mean: refused before anything is kept for it.
    let huge = [b"HOSTRIX-PLUGIN 1\n", [0xFF; 4].as_slice(), &[0; 64]].concat();
    assert!(why(&huge).contains("over 65536 bytes"));
}

/// The requests a plugin asked for, answered in turn.
#[derive(Default)]
struct Answers {
    asked: Vec<Ask>,
    answers: Vec<HostrixResult<Answer>>,
}

#[async_trait]
impl Broker for Answers {
    async fn https(&mut self, ask: Ask) -> HostrixResult<Answer> {
        self.asked.push(ask);
        if self.answers.is_empty() {
            Ok(Answer {
                status: 200,
                ..Answer::default()
            })
        } else {
            self.answers.remove(0)
        }
    }
}

/// One that never answers.
struct Silent;

#[async_trait]
impl Broker for Silent {
    async fn https(&mut self, _: Ask) -> HostrixResult<Answer> {
        std::future::pending().await
    }
}

fn trial() -> Call {
    Call::Trial {
        settings: BTreeMap::new(),
    }
}

/// How a run ends for a plugin that says `said` whatever it reads, and what
/// it was told, line by line.
async fn run(said: &[u8], broker: &mut dyn Broker) -> (HostrixResult<()>, Vec<Value>) {
    let mut told = Vec::new();
    let mut said = said;
    let ended = talk_within(
        Duration::from_millis(50),
        &mut told,
        &mut said,
        &trial(),
        broker,
    )
    .await;
    let lines = told
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    (ended, lines)
}

/// Why the plugin that says `said` is at fault.
async fn fault(said: &[u8]) -> String {
    let error = run(said, &mut Answers::default()).await.0.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable, "{error}");
    error.to_string()
}

const ASK: &str = r#"{"op":"https","method":"GET","host":"api.example.org","path":"/"}"#;

#[tokio::test]
async fn a_plugin_that_says_anything_else_is_stopped() {
    for bad in [
        "Traceback (most recent call last):\n",
        "\n",
        "{}\n",
        "[]\n",
        "{\"op\":\"exec\"}\n",
        "{\"op\":\"done\",\"why\":\"x\"}\n",
        "{\"op\":\"failed\"}\n",
        "{\"op\":\"https\",\"method\":\"GET\",\"host\":\"a.example.org\"}\n",
        "{\"op\":\"https\",\"method\":\"TRACE\",\"host\":\"a.example.org\",\"path\":\"/\"}\n",
        "{\"op\":\"https\",\"method\":\"GET\",\"host\":\"a.example.org\",\"path\":\"/\",\"port\":22}\n",
        "{\"op\":\"done\"} {\"op\":\"done\"}\n",
    ] {
        let why = fault(bad.as_bytes()).await;
        assert!(why.contains("not a message"), "{bad:?}: {why}");
        assert!(why.contains("standard error for people"), "{why}");
    }
    assert!(fault(b"\xff\xfe\n").await.contains("not a message"));
    // What it wrote is quoted, never as it is.
    let why = fault(b"\x1b[2Jhello\n").await;
    assert!(why.contains("[2Jhello") && !why.contains('\x1b'), "{why}");
}

#[tokio::test]
async fn a_run_ends_with_a_last_word() {
    let mut broker = Answers::default();
    // What follows `done` is not looked at; the last line may have no end.
    for done in [
        "{\"op\":\"done\"}\nbye\n",
        "{\"op\":\"done\"}",
        "{\"op\":\"done\"}\r\n",
    ] {
        let (ended, told) = run(done.as_bytes(), &mut broker).await;
        ended.unwrap();
        assert_eq!(told, [json!({"hostrix": 1, "op": "trial", "settings": {}})]);
    }
    for silent in [String::new(), format!("{ASK}\n")] {
        let why = fault(silent.as_bytes()).await;
        assert!(why.contains("stopped before it said it was done"), "{why}");
    }
    let why =
        fault(b"{\"op\":\"failed\",\"message\":\"the token\\nwas \xe2\x80\xaerefused\"}\n").await;
    assert!(why.ends_with("failed: the token was refused"), "{why}");
}

#[tokio::test]
async fn a_plugin_that_reads_nothing_may_still_be_done() {
    // Its input closed: writing to it fails.
    let (mut input, other) = tokio::io::duplex(16);
    drop(other);
    let mut said: &[u8] = b"{\"op\":\"done\"}\n";
    talk(&mut input, &mut said, &trial(), &mut Answers::default())
        .await
        .unwrap();
}

#[tokio::test]
async fn what_a_plugin_writes_is_bounded_while_it_is_read() {
    let padded = |length: usize| {
        let mut line = b"{\"op\":\"done\"}".to_vec();
        line.resize(length, b' ');
        line
    };
    let mut broker = Answers::default();
    let longest = [padded(MAX_LINE), b"\n".to_vec()].concat();
    run(&longest, &mut broker).await.0.unwrap();
    let why = fault(&[padded(MAX_LINE + 1), b"\n".to_vec()].concat()).await;
    assert!(why.contains("a line of more than 1 MiB"), "{why}");

    // A line that never ends is not waited for.
    let mut endless = tokio::io::repeat(b'x');
    let error = talk(&mut Vec::new(), &mut endless, &trial(), &mut broker)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("a line of more than 1 MiB"));

    // Lines that are each short enough, but too much together.
    let mut line = ASK.as_bytes().to_vec();
    line.resize(MAX_LINE - 1, b' ');
    line.push(b'\n');
    let mut broker = Answers::default();
    let (ended, _) = run(&line.repeat(5), &mut broker).await;
    let why = ended.unwrap_err().to_string();
    assert!(why.contains("wrote more than 4 MiB"), "{why}");
    assert_eq!(broker.asked.len(), 4);
}

#[tokio::test]
async fn a_sixth_request_is_not_made() {
    let mut broker = Answers::default();
    let asks = format!("{ASK}\n");
    let done = "{\"op\":\"done\"}\n";
    let (ended, told) = run((asks.repeat(5) + done).as_bytes(), &mut broker).await;
    ended.unwrap();
    assert_eq!((broker.asked.len(), told.len()), (5, 6));

    let mut broker = Answers::default();
    let (ended, _) = run((asks.repeat(6) + done).as_bytes(), &mut broker).await;
    let why = ended.unwrap_err().to_string();
    assert!(why.contains("more than 5 requests"), "{why}");
    assert_eq!(broker.asked.len(), 5);
}

#[tokio::test]
async fn a_request_outside_its_permissions_ends_the_run() {
    let refused = || HostrixError::Permission("asked for a host it did not declare".into());
    for error in [refused(), refused().context("preparing the request")] {
        let mut broker = Answers {
            answers: vec![Err(error)],
            ..Answers::default()
        };
        let said = format!("{ASK}\n{ASK}\n{{\"op\":\"done\"}}\n");
        let (ended, told) = run(said.as_bytes(), &mut broker).await;
        assert_eq!(ended.unwrap_err().kind(), ErrorKind::PermissionDenied);
        // Neither told, nor given another try.
        assert_eq!((broker.asked.len(), told.len()), (1, 1));
    }
}

#[tokio::test]
async fn a_request_that_fails_is_told_to_the_plugin() {
    let said = format!("{ASK}\n{{\"op\":\"done\"}}\n");
    let mut broker = Answers {
        answers: vec![Err(HostrixError::Unavailable(
            "api.example.org did not answer".into(),
        ))],
        ..Answers::default()
    };
    let (ended, told) = run(said.as_bytes(), &mut broker).await;
    ended.unwrap();
    assert_eq!(
        told[1],
        json!({"op": "answer", "error": {"code": "unavailable", "message": "api.example.org did not answer"}})
    );
    // One that never answers holds the run for its time, no more.
    let (ended, told) = run(said.as_bytes(), &mut Silent).await;
    ended.unwrap();
    assert_eq!(told[1]["error"]["code"], "timeout");
}

#[tokio::test]
async fn a_body_is_bounded_each_way() {
    let ask = |length: usize| {
        let mut ask: Value = serde_json::from_str(ASK).unwrap();
        ask["body"] = json!("x".repeat(length));
        format!("{ask}\n{{\"op\":\"done\"}}\n")
    };
    let mut broker = Answers::default();
    let (ended, told) = run(ask(MAX_BODY).as_bytes(), &mut broker).await;
    ended.unwrap();
    assert_eq!((broker.asked.len(), &told[1]["status"]), (1, &json!(200)));
    let mut broker = Answers::default();
    let (ended, told) = run(ask(MAX_BODY + 1).as_bytes(), &mut broker).await;
    ended.unwrap();
    assert!(broker.asked.is_empty());
    assert_eq!(told[1]["error"]["code"], "limit_exceeded");

    // An answer is cut between two characters: `é` would be cut in two.
    let mut broker = Answers {
        answers: vec![Ok(Answer {
            status: 200,
            body: format!("x{}", "é".repeat(MAX_BODY)),
            ..Answer::default()
        })],
        ..Answers::default()
    };
    let (_, told) = run(ask(0).as_bytes(), &mut broker).await;
    assert_eq!(told[1]["cut"], true);
    assert_eq!(told[1]["body"].as_str().unwrap().len(), MAX_BODY - 1);
}

/// The two sides at once, each waiting for the other, in tasks of their own
/// as in `hostrixd`.
#[tokio::test]
async fn a_plugin_reads_its_answer_before_it_goes_on() {
    let (mut input, plugin_input) = tokio::io::duplex(64);
    let (mut plugin_output, mut output) = tokio::io::duplex(64);
    let plugin = tokio::spawn(async move {
        let mut lines = BufReader::new(plugin_input).lines();
        let call: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let text = call["notification"]["title"].as_str().unwrap().to_owned();
        let mut ask: Value = serde_json::from_str(ASK).unwrap();
        ask["body"] = json!(text);
        plugin_output
            .write_all(format!("{ask}\n").as_bytes())
            .await
            .unwrap();
        let answer: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let last = json!({"op": "failed", "message": format!("status {}", answer["status"])});
        plugin_output
            .write_all(format!("{last}\n").as_bytes())
            .await
            .unwrap();
        // Then its input ends, as it does for a program that is over.
        lines
            .into_inner()
            .read_to_end(&mut Vec::new())
            .await
            .unwrap();
    });
    let told = Told {
        at: chrono::DateTime::UNIX_EPOCH,
        severity: Severity::Warning,
        title: "Two\nlines, and \u{2028} \"quotes\"".into(),
        message: String::new(),
        app: None,
        server: "paris".into(),
    };
    let run = tokio::spawn(async move {
        let mut broker = Answers::default();
        let call = Call::Notify {
            settings: BTreeMap::new(),
            notification: told,
        };
        let ended = talk(&mut input, &mut output, &call, &mut broker).await;
        (ended, broker.asked)
    });
    let (ended, asked) = run.await.unwrap();
    plugin.await.unwrap();
    assert!(
        ended
            .unwrap_err()
            .to_string()
            .ends_with("failed: status 200")
    );
    assert_eq!(asked[0].body, "Two\nlines, and \u{2028} \"quotes\"");
}

#[test]
fn text_is_shown_without_what_is_not_seen() {
    assert_eq!(
        clean("  two\nlines\t\u{1b}[31mred  ", 100),
        "two lines [31mred"
    );
    assert_eq!(
        clean("a\u{202E}b\u{200B}c\u{FEFF}d\u{E0041}e", 100),
        "abcde"
    );
    assert_eq!(clean("ééé", 2), "éé");
    assert_eq!(clean("\u{200B}\u{200B}ab", 1), "a");
    assert_eq!(clean("Déjà vu, 日本 🚀", 100), "Déjà vu, 日本 🚀");
}

#[test]
fn headers_a_plugin_never_sets() {
    for name in [
        "Host",
        "cookie",
        "TE",
        "Proxy-Authorization",
        "x-forwarded-for",
    ] {
        assert!(is_forbidden_header(name), "{name}");
    }
    for name in ["authorization", "content-type", "x-token", "team"] {
        assert!(!is_forbidden_header(name), "{name}");
    }
}
