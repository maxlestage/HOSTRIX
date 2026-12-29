#![allow(clippy::unwrap_used)]

use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hostrix_contracts::prelude::*;
use serde_json::{Value, json};

use crate::advisories::{
    Advisories as _, Advisory, Found, Rating, Simulated, compare, cvss3, tidy,
};
use crate::bill::{Built, Signer, sbom, statement, verify};
use crate::osv::Osv;
use crate::parts::{Ecosystem, Part, Parts, read};

fn part(from: Ecosystem, name: &str, version: &str) -> Part {
    Part {
        from,
        name: name.into(),
        version: version.into(),
    }
}

/// The libraries of a project of one file.
fn of(name: &str, text: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(name), text).unwrap();
    let read = read(dir.path()).unwrap();
    assert_eq!(read.files, [name]);
    read.parts.iter().map(Part::purl).collect()
}

#[test]
fn the_lock_files_of_each_tool_are_read() {
    let npm = json!({ "lockfileVersion": 3, "packages": {
        "": { "name": "shop", "version": "1.0.0" },
        "node_modules/a": { "version": "1.2.3" },
        "node_modules/a/node_modules/@scope/b": { "version": "2.0.0-rc.1" },
        "node_modules/other": { "name": "real", "version": "3.0.0" },
        "node_modules/ours": { "link": true, "resolved": "packages/ours" },
        "packages/ours": { "version": "0.0.1" }
    } });
    let expected = [
        "pkg:npm/%40scope/b@2.0.0-rc.1",
        "pkg:npm/a@1.2.3",
        "pkg:npm/real@3.0.0",
    ];
    assert_eq!(of("package-lock.json", &npm.to_string()), expected);
    let first = json!({ "lockfileVersion": 1, "dependencies": {
        "a": { "version": "1.2.3", "dependencies": { "@scope/b": { "version": "2.0.0-rc.1" } } },
        "other": { "version": "npm:real@3.0.0" },
        "ours": { "version": "file:packages/ours" }
    } });
    assert_eq!(of("npm-shrinkwrap.json", &first.to_string()), expected);

    let pnpm = "lockfileVersion: '9.0'\n\nimporters:\n  .:\n    dependencies: {}\n\npackages:\n\n  \
                a@1.2.3:\n    resolution: {integrity: x}\n\n  '@scope/b@2.0.0-rc.1(a@1.2.3)':\n    \
                resolution: {}\n  /@my_own/c_d@4.0.0:\n    dev: true\n  /e/5.0.0_a@1.2.3:\n    dev: \
                true\n\nsnapshots:\n\n  z@9.9.9:\n    dependencies: {}\n";
    assert_eq!(
        of("pnpm-lock.yaml", pnpm),
        [
            "pkg:npm/%40my_own/c_d@4.0.0",
            "pkg:npm/%40scope/b@2.0.0-rc.1",
            "pkg:npm/a@1.2.3",
            "pkg:npm/e@5.0.0",
        ]
    );
    let yarn = "# yarn lockfile v1\n\na@^1.0.0, a@~1.2.0:\n  version \"1.2.3\"\n  dependencies:\n    \
                b \"^2.0.0\"\n\n\"@scope/b@npm:^2.0.0\":\n  version: 2.0.0-rc.1\n  resolution: \"x\"\n\n\
                \"other@npm:real@3\":\n  version \"3.0.0\"\n\n\"shop@workspace:.\":\n  version: \
                0.0.0-use.local\n";
    assert_eq!(of("yarn.lock", yarn), expected);

    let cargo = "version = 4\n[[package]]\nname = \"shop\"\nversion = \"0.1.0\"\n[[package]]\nname \
                 = \"serde\"\nversion = \"1.0.0\"\nsource = \
                 \"registry+https://github.com/rust-lang/crates.io-index\"\n";
    assert_eq!(of("Cargo.lock", cargo), ["pkg:cargo/serde@1.0.0"]);
    let go = "module shop\n\ngo 1.24\n\nrequire github.com/a/b v1.2.3\n\nrequire (\n\tgolang.org/x/net \
              v0.1.0 // indirect\n)\n\nreplace github.com/a/b => ../b\n";
    assert_eq!(
        of("go.mod", go),
        [
            "pkg:golang/github.com/a/b@1.2.3",
            "pkg:golang/golang.org/x/net@0.1.0"
        ]
    );
    let requirements = "# ours\nDjango==5.0.1 ; python_version > '3.8'\nzope.interface[test]==6.0 \
                        \\\n    --hash=sha256:00\nflask>=2\nany==1.*\n-r other.txt\n";
    let python = ["pkg:pypi/django@5.0.1", "pkg:pypi/zope-interface@6.0"];
    assert_eq!(of("requirements.txt", requirements), python);
    let uv = "[[package]]\nname = \"shop\"\nversion = \"0\"\nsource = { virtual = \".\" \
              }\n[[package]]\nname = \"django\"\nversion = \"5.0.1\"\nsource = { registry = \
              \"https://pypi.org/simple\" }\n[[package]]\nname = \"Zope_Interface\"\nversion = \
              \"6.0\"\n";
    assert_eq!(of("uv.lock", uv), python);
    let pipenv = json!({ "default": { "Django": { "version": "==5.0.1" } },
        "develop": { "zope.interface": { "version": "==6.0" }, "x": { "git": "y" } } });
    assert_eq!(of("Pipfile.lock", &pipenv.to_string()), python);
}

#[test]
fn a_project_is_read_whole_and_only_it() {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    assert_eq!(read(dir.path()).unwrap(), Parts::default());
    write("go.mod", "require a.b/c v1.0.0\n");
    write("web/requirements.txt", "flask==3.0.0\n");
    write("web/node_modules/x/requirements.txt", "hidden==1.0.0\n");
    write(".cache/requirements.txt", "hidden==1.0.0\n");
    // Not a lock file at all: said, and the rest is read.
    write("web/package-lock.json", "{ not json");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", dir.path().join("etc")).unwrap();
    let whole = read(dir.path()).unwrap();
    assert_eq!(whole.files, ["go.mod", "web/requirements.txt"]);
    assert_eq!(whole.parts.len(), 2);
    assert!(!whole.cut);
    let same = read(dir.path()).unwrap();
    assert_eq!(same.digest(), whole.digest());

    let many: String = (0..crate::parts::MAX_PARTS + 5)
        .map(|i| format!("p{i}==1\n"))
        .collect();
    write("web/requirements.txt", &many);
    let cut = read(dir.path()).unwrap();
    assert!(cut.cut && cut.parts.len() == crate::parts::MAX_PARTS);
    assert_ne!(cut.digest(), whole.digest());
}

#[test]
fn a_rating_is_the_one_of_its_vector() {
    // The examples of the specification of CVSS 3.1.
    for (vector, score) in [
        ("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H", 9.8),
        ("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:C/C:H/I:H/A:H", 10.0),
        ("CVSS:3.1/AV:N/AC:L/PR:N/UI:R/S:C/C:L/I:L/A:N", 6.1),
        ("CVSS:3.0/AV:N/AC:L/PR:L/UI:N/S:C/C:L/I:L/A:N", 6.4),
        ("CVSS:3.1/AV:L/AC:L/PR:L/UI:N/S:U/C:H/I:H/A:H", 7.8),
        ("CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:L/I:N/A:N", 3.1),
        ("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:N", 0.0),
    ] {
        assert_eq!(cvss3(vector), Some(score), "{vector}");
    }
    for bad in ["", "CVSS:4.0/AV:N", "CVSS:3.1/AV:N", "CVSS:3.1/AV:Z/S:U"] {
        assert_eq!(cvss3(bad), None, "{bad}");
    }
    assert_eq!(Rating::of_score(9.8), Rating::Critical);
    assert_eq!(Rating::named("MODERATE"), Some(Rating::Medium));
    for (less, more) in [
        ("1.2.3", "1.10.0"),
        ("1.0.0-rc.1", "1.0.0"),
        ("1.0", "1.0.1"),
        ("v0.9", "1"),
    ] {
        assert!(compare(less, more).is_lt(), "{less} {more}");
    }
    assert!(compare("1.0", "1.0.0+build").is_eq());
}

fn found(part: &Part, id: &str, aliases: &[&str], rating: Rating) -> Found {
    Found {
        part: part.clone(),
        advisory: Advisory {
            id: id.into(),
            aliases: aliases.iter().map(|a| (*a).into()).collect(),
            summary: String::new(),
            rating,
            url: String::new(),
        },
        fixed: None,
    }
}

#[tokio::test]
async fn one_vulnerability_with_two_names_is_said_once() {
    let a = part(Ecosystem::Npm, "a", "1.0.0");
    let b = part(Ecosystem::Npm, "b", "1.0.0");
    let kept = tidy(vec![
        found(&a, "GHSA-1", &["CVE-1"], Rating::Unknown),
        found(&b, "GHSA-1", &["CVE-1"], Rating::High),
        found(&a, "PYSEC-1", &["CVE-1"], Rating::Critical),
        found(&a, "GHSA-2", &[], Rating::Low),
    ]);
    let said: Vec<_> = kept
        .iter()
        .map(|f| {
            (
                f.part.name.as_str(),
                f.advisory.id.as_str(),
                f.advisory.rating,
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("a", "GHSA-1", Rating::Critical),
            ("b", "GHSA-1", Rating::High),
            ("a", "GHSA-2", Rating::Low),
        ]
    );
    assert_eq!(kept[0].advisory.aliases, ["CVE-1", "PYSEC-1"]);

    let simulated = Simulated::default();
    simulated.learn(found(&a, "GHSA-1", &[], Rating::High));
    assert_eq!(simulated.known(&[a]).await.unwrap().len(), 1);
    assert!(simulated.known(&[b]).await.unwrap().is_empty());
    simulated.answers(false);
    assert!(simulated.known(&[]).await.is_err());
}

/// A server that answers as OSV does; how many requests it had.
fn osv(
    answer: impl Fn(&str, &Value) -> Option<Value> + Send + 'static,
) -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let mut all = Vec::new();
            let mut buffer = [0u8; 4096];
            let (head, body) = loop {
                let n = stream.read(&mut buffer).unwrap();
                all.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&all).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                });
                if body.len() >= length.unwrap_or(0) {
                    break (head.to_owned(), body.to_owned());
                }
            };
            let path = head.split(' ').nth(1).unwrap().to_owned();
            let body = serde_json::from_str(&body).unwrap_or(Value::Null);
            let (status, text) = match answer(&path, &body) {
                Some(answer) => ("200 OK", answer.to_string()),
                None => ("500 Internal Server Error", String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (url, asked)
}

#[tokio::test]
async fn osv_is_asked_about_libraries_and_nothing_else() {
    let (url, asked) = osv(|path, body| {
        if path == "/v1/querybatch" {
            let queries = body["queries"].as_array().unwrap();
            let results = queries.iter().map(|query| {
                let keys: Vec<_> = query.as_object().unwrap().keys().collect();
                assert!(
                    keys.iter()
                        .all(|k| ["package", "page_token", "version"].contains(&k.as_str()))
                );
                match (
                    query["package"]["name"].as_str().unwrap(),
                    &query["page_token"],
                ) {
                    ("minimist", Value::Null) => json!({
                        "vulns": [{ "id": "GHSA-1", "modified": "1" }], "next_page_token": "p2"
                    }),
                    ("minimist", _) => json!({ "vulns": [
                        { "id": "GHSA-gone", "modified": "1" }, { "id": "GHSA-3", "modified": "1" }
                    ] }),
                    _ => json!({}),
                }
            });
            return Some(json!({ "results": results.collect::<Vec<_>>() }));
        }
        let affected = json!([
            { "package": { "ecosystem": "npm", "name": "other" },
              "ranges": [{ "type": "SEMVER", "events": [{ "fixed": "0.0.9" }] }] },
            { "package": { "ecosystem": "npm", "name": "minimist" }, "ranges": [
                { "type": "SEMVER", "events": [{ "introduced": "1.0.0" }, { "fixed": "1.2.6" }] },
                { "type": "SEMVER", "events": [{ "introduced": "0" }, { "fixed": "0.2.4" }] },
                { "type": "GIT", "events": [{ "fixed": "0000" }] }
            ] }
        ]);
        Some(match path {
            "/v1/vulns/GHSA-1" => json!({
                "id": "GHSA-1", "aliases": ["CVE-2021-44906"], "affected": affected,
                "summary": "Prototype pollution\nmore",
                "database_specific": { "severity": "CRITICAL" }
            }),
            "/v1/vulns/GHSA-3" => json!({
                "id": "GHSA-3", "details": "# Slow\n\nIt is slow.",
                "severity": [{ "type": "CVSS_V3",
                    "score": "CVSS:3.1/AV:N/AC:L/PR:N/UI:R/S:C/C:L/I:L/A:N" }]
            }),
            "/v1/vulns/GHSA-gone" => {
                json!({ "id": "GHSA-gone", "withdrawn": "2026-01-01T00:00:00Z" })
            }
            _ => return None,
        })
    });
    let osv = Osv::new(&url).unwrap();
    let minimist = part(Ecosystem::Npm, "minimist", "1.2.0");
    let clean = part(Ecosystem::Cargo, "serde", "1.0.0");
    let all = [minimist.clone(), clean, minimist.clone()];
    let known = osv.known(&all).await.unwrap();
    assert_eq!(known.len(), 2, "{known:?}");
    let first = &known[0];
    assert_eq!(
        (&first.part, first.advisory.rating),
        (&minimist, Rating::Critical)
    );
    assert_eq!(first.advisory.summary, "Prototype pollution");
    assert_eq!(first.advisory.aliases, ["CVE-2021-44906"]);
    assert_eq!(first.fixed.as_deref(), Some("1.2.6"));
    assert_eq!(known[1].advisory.rating, Rating::Medium);
    assert_eq!(
        (known[1].advisory.summary.as_str(), &known[1].fixed),
        ("Slow", &None)
    );
    // What was read is remembered: only the two pages are asked again.
    let before = asked.load(Ordering::SeqCst);
    assert_eq!(osv.known(&all).await.unwrap(), known);
    assert_eq!(asked.load(Ordering::SeqCst), before + 2);

    // A server that does not answer is not one that knows nothing.
    let (url, _) = osv_down();
    let error = Osv::new(&url).unwrap().known(&all).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
}

fn osv_down() -> (String, Arc<AtomicUsize>) {
    osv(|_, _| None)
}

#[test]
fn a_build_says_what_it_is_made_of_and_what_made_it() {
    let built = Built {
        app: "shop".into(),
        build: "bld_1".into(),
        source: Some("https://github.com/acme/shop".into()),
        commit: "1".repeat(40),
        sha256: "a".repeat(64),
        started: "2026-12-24T10:00:00Z".into(),
        finished: Some("2026-12-24T10:01:00Z".into()),
        builder: "https://hostrix.example.com".into(),
    };
    let parts = Parts {
        files: vec!["Cargo.lock".into()],
        parts: [part(Ecosystem::Cargo, "serde", "1.0.0")].into(),
        cut: false,
    };
    let bill = sbom(&built, &parts);
    assert_eq!(bill["components"][0]["purl"], "pkg:cargo/serde@1.0.0");
    assert_eq!(bill["compositions"][0]["aggregate"], "unknown");
    let serial = bill["serialNumber"].as_str().unwrap();
    assert_eq!((serial.len(), &serial[23..24]), (45, "8"));
    assert_eq!(sbom(&built, &parts), bill, "the same each time");
    let nothing = sbom(&built, &Parts::default());
    assert_eq!(nothing["compositions"][0]["aggregate"], "incomplete");
    assert_ne!(nothing["serialNumber"], bill["serialNumber"]);

    let signer = Signer::new(&[7; 32]).unwrap();
    let said = statement(&built, &parts);
    assert_eq!(said["subject"][0]["digest"]["sha256"], built.sha256);
    let envelope = signer.sign(&said);
    assert_eq!(verify(&envelope, &signer.public_pem()).unwrap(), said);
    let other = Signer::new(&[8; 32]).unwrap();
    assert!(verify(&envelope, &other.public_pem()).is_err());
    let mut altered = envelope.clone();
    altered["payload"] = other.sign(&json!({}))["payload"].clone();
    assert!(verify(&altered, &signer.public_pem()).is_err());
    assert!(verify(&envelope, "not a key").is_err());
}

/// Asks osv.dev itself: `cargo test -p hostrix-security -- --ignored`.
#[tokio::test]
#[ignore = "asks osv.dev"]
async fn the_real_osv_knows_an_old_library() {
    let asked = [
        part(Ecosystem::Npm, "minimist", "1.2.5"),
        part(Ecosystem::Cargo, "time", "0.1.43"),
        part(Ecosystem::Golang, "golang.org/x/text", "v0.3.5"),
        part(Ecosystem::Pypi, "requests", "2.19.1"),
        part(Ecosystem::Npm, "minimist", "1.2.8"),
    ];
    let known = Osv::new(crate::osv::URL)
        .unwrap()
        .known(&asked)
        .await
        .unwrap();
    for one in &known {
        println!("{one:?}");
    }
    for part in &asked[..4] {
        assert!(known.iter().any(|one| one.part == *part), "{part:?}");
    }
    assert!(known.iter().all(|one| one.part != asked[4]));
}

#[tokio::test]
async fn the_audit_log_goes_by_http_with_its_signature() {
    use crate::bill::signed;
    use crate::forward::{Collector as _, Http, Part as Sent};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/logs", listener.local_addr().unwrap());
    // It answers 204, then 500.
    let place = std::thread::spawn(move || {
        let mut heard = Vec::new();
        for status in ["204 No Content", "500 Oops"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut text = String::new();
            let mut buffer = [0; 4096];
            while !text.ends_with("}\n") {
                let read = stream.read(&mut buffer).unwrap();
                text.push_str(std::str::from_utf8(&buffer[..read]).unwrap());
            }
            let answer =
                format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            stream.write_all(answer.as_bytes()).unwrap();
            heard.push(text);
        }
        heard
    });
    let signer = Signer::new(&[3; 32]).unwrap();
    let body = "{\"seq\":1}\n".to_owned();
    let sent = Sent {
        key: signer.id(),
        signature: signer.signature(body.as_bytes()),
        body,
    };
    let token = hostrix_core::secret::Secret::new("Bearer abc".to_owned());
    let http = Http::new(&url, Some(token)).unwrap();
    http.send(&sent).await.unwrap();
    let refused = http.send(&sent).await.unwrap_err();
    assert!(refused.to_string().contains("500"), "{refused}");
    let heard = place.join().unwrap();
    let (head, body) = heard[0].split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /logs "), "{head}");
    assert!(head.contains("authorization: Bearer abc"), "{head}");
    let signature = head.lines().find_map(|line| {
        let line = line.strip_prefix("x-hostrix-signature: ")?;
        line.strip_prefix("ed25519=")
    });
    assert!(signed(
        body.as_bytes(),
        signature.unwrap(),
        &signer.public_pem()
    ));
    // As `openssl` reads them, where there is one.
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    std::fs::write(path("key.pem"), signer.public_pem()).unwrap();
    std::fs::write(path("body"), body).unwrap();
    use base64::Engine as _;
    let raw = base64::engine::general_purpose::STANDARD.decode(signature.unwrap());
    std::fs::write(path("sig"), raw.unwrap()).unwrap();
    let checked = std::process::Command::new("openssl")
        .args(["pkeyutl", "-verify", "-pubin", "-rawin", "-inkey"])
        .arg(path("key.pem"))
        .arg("-in")
        .arg(path("body"))
        .arg("-sigfile")
        .arg(path("sig"))
        .output();
    if let Ok(checked) = checked {
        assert!(checked.status.success(), "{checked:?}");
    }
}

mod unusual {
    use std::time::Duration;

    use hostrix_core::clock::ManualClock;
    use hostrix_database::audit::{Actor, NewEntry};
    use hostrix_database::migrations::migrate;
    use hostrix_database::models::Role;
    use hostrix_database::stores::Stores;
    use hostrix_database::{Database, DatabaseOptions};

    use super::*;
    use crate::anomalies::Anomalies;

    /// Keeps what is told.
    #[derive(Default)]
    struct Told(std::sync::Mutex<Vec<String>>);

    impl EventSink for Told {
        fn publish(&self, event: Event) {
            if let EventKind::Alert { message, .. } = event.kind {
                self.0.lock().unwrap().push(message);
            }
        }
    }

    struct World {
        _dir: tempfile::TempDir,
        stores: Stores,
        clock: ManualClock,
        told: Arc<Told>,
        anomalies: Anomalies,
    }

    const HOUR: Duration = Duration::from_secs(3600);

    impl World {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
            options.sync = false;
            let db = Database::open(options).unwrap();
            migrate(&db).await.unwrap();
            let clock = ManualClock::default();
            let stores = Stores::new(Arc::new(db), Arc::new(clock.clone()));
            let told = Arc::new(Told::default());
            let anomalies = Anomalies::new(stores.clone(), told.clone());
            Self {
                _dir: dir,
                stores,
                clock,
                told,
                anomalies,
            }
        }

        async fn person(&self, name: &str) -> UserId {
            let email = format!("{name}@example.com");
            let users = self.stores.users();
            let user = users
                .create(&email, name, Role::Admin, "$argon2id$x".into())
                .await;
            user.unwrap().id
        }

        async fn does(&self, who: UserId, action: &str) {
            let entry = NewEntry::new(Actor::User(who), action);
            self.stores.audit().record(entry).await.unwrap();
        }

        async fn comes(&self, who: UserId, ip: &str, new_device: bool) {
            let entry = NewEntry::new(Actor::User(who), "user.sign_in")
                .ip(ip)
                .details(json!({ "new_device": new_device }));
            self.stores.audit().record(entry).await.unwrap();
        }

        async fn fails(&self, whom: &str, ip: &str) {
            let entry = NewEntry::new(Actor::System("auth".into()), "user.sign_in_failed");
            let entry = entry.target(whom).ip(ip);
            self.stores.audit().record(entry).await.unwrap();
        }

        /// What was unusual since the last time.
        async fn seen(&self) -> Vec<String> {
            let seen = self.anomalies.look().await.unwrap();
            seen.into_iter().map(|one| one.kind).collect()
        }
    }

    #[tokio::test]
    async fn a_stolen_account_is_seen_from_its_arrival_to_what_it_takes() {
        let w = World::new().await;
        let ada = w.person("ada").await;
        // What was there before is what is usual.
        for day in 0..6 {
            w.comes(ada, &format!("192.0.2.{day}"), day == 0).await;
            w.clock.advance(24 * HOUR);
        }
        assert!(w.seen().await.is_empty());
        // A new telephone at home, the laptop elsewhere: people do that.
        w.comes(ada, "192.0.2.77", true).await;
        w.comes(ada, "198.51.100.9", false).await;
        assert!(w.seen().await.is_empty());
        w.does(ada, "token.create").await;
        assert!(w.seen().await.is_empty(), "nothing came before it");

        w.comes(ada, "203.0.113.4", true).await;
        assert_eq!(w.seen().await, ["new_place"]);
        w.does(ada, "app.update").await;
        assert!(w.seen().await.is_empty());
        w.does(ada, "token.create").await;
        let taken = w.anomalies.look().await.unwrap();
        assert_eq!(taken.len(), 1);
        assert_eq!(
            (taken[0].kind.as_str(), taken[0].level.as_str()),
            ("takeover", "critical")
        );
        assert_eq!(taken[0].user, Some(ada));
        let entries: Vec<i64> = serde_json::from_str(&taken[0].entries).unwrap();
        assert_eq!(entries.len(), 2, "what was done, and the sign-in");
        // Told once a day.
        w.does(ada, "token.create").await;
        w.comes(ada, "203.0.113.5", true).await;
        assert!(w.seen().await.is_empty());
        let told = w.told.0.lock().unwrap().clone();
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[1].contains("other hands"), "{told:?}");

        // Someone says it was expected: what follows is as any other day.
        let store = w.stores.security();
        for one in store.anomalies(true, 10).await.unwrap() {
            store.answer_anomaly(one.id, true, ada).await.unwrap();
        }
        assert!(store.anomalies(true, 10).await.unwrap().is_empty());
        assert_eq!(store.anomalies(false, 10).await.unwrap().len(), 2);
        assert!(store.answer_anomaly(99, true, ada).await.is_err());
        w.clock.advance(HOUR / 2);
        w.does(ada, "user.create").await;
        assert!(w.seen().await.is_empty());
    }

    #[tokio::test]
    async fn guesses_are_seen_and_the_one_that_opens() {
        let w = World::new().await;
        let ada = w.person("ada").await;
        assert!(w.seen().await.is_empty());
        for who in ["a", "b", "c", "d"] {
            w.fails(who, "203.0.113.4").await;
            w.fails(who, "203.0.113.4").await;
            w.fails(who, "198.51.100.9").await;
        }
        assert!(w.seen().await.is_empty(), "four accounts");
        // Too long after.
        w.clock.advance(HOUR);
        w.fails("e", "203.0.113.4").await;
        assert!(w.seen().await.is_empty());
        for who in ["a", "b", "c", "ada"] {
            w.fails(who, "203.0.113.4").await;
        }
        assert_eq!(w.seen().await, ["guessing"]);
        w.comes(ada, "198.51.100.9", false).await;
        assert!(w.seen().await.is_empty(), "nobody failed there lately");
        w.comes(ada, "203.0.113.4", true).await;
        assert_eq!(w.seen().await, ["guessed"]);
        w.does(ada, "service.key_create").await;
        assert_eq!(w.seen().await, ["takeover"]);
    }

    #[tokio::test]
    async fn an_hour_that_is_not_theirs_and_many_things_removed() {
        let w = World::new().await;
        let ada = w.person("ada").await;
        assert!(w.seen().await.is_empty());
        // Each day at ten or at eleven at night: midnight is near, noon is not.
        w.clock.advance(22 * HOUR);
        for day in 0..30 {
            w.comes(ada, "192.0.2.1", false).await;
            w.clock
                .advance(if day % 2 == 0 { 25 * HOUR } else { 23 * HOUR });
        }
        assert!(w.seen().await.is_empty());
        w.clock.advance(2 * HOUR);
        w.comes(ada, "192.0.2.1", true).await;
        assert!(w.seen().await.is_empty(), "midnight");
        w.clock.advance(12 * HOUR);
        w.comes(ada, "192.0.2.1", false).await;
        assert!(w.seen().await.is_empty(), "a device known");
        w.clock.advance(4 * HOUR);
        w.comes(ada, "192.0.2.1", true).await;
        assert_eq!(w.seen().await, ["odd_hour"]);
        assert!(w.told.0.lock().unwrap().is_empty(), "shown, not told");

        for _ in 0..9 {
            w.does(ada, "app.delete").await;
        }
        w.does(ada, "app.update").await;
        assert!(w.seen().await.is_empty());
        w.does(ada, "machine.snapshot_delete").await;
        assert_eq!(w.seen().await, ["many_removed"]);
        w.does(ada, "app.delete").await;
        assert!(w.seen().await.is_empty());
    }

    #[tokio::test]
    async fn a_program_that_does_something_new_and_a_log_read_once() {
        let w = World::new().await;
        let services = w.stores.services();
        let (_, ci) = services
            .create("ci", "", Role::Developer, None)
            .await
            .unwrap();
        assert!(w.seen().await.is_empty());
        for _ in 0..29 {
            w.does(ci.id, "app.update").await;
            w.clock.advance(8 * HOUR);
        }
        w.does(ci.id, "domain.add").await;
        assert!(w.seen().await.is_empty(), "too little is known of it");
        w.does(ci.id, "secret.set").await;
        w.does(ci.id, "domain.add").await;
        assert_eq!(w.seen().await, ["new_action"]);
        w.does(ci.id, "secret.set").await;
        assert!(w.seen().await.is_empty(), "it did it once");
        let kept = w.stores.security().anomalies(true, 10).await.unwrap();
        assert!(kept[0].message.contains("the program ci did secret.set"));

        // Read again from the same place: nothing twice.
        let again = Anomalies::new(w.stores.clone(), w.told.clone());
        assert!(again.look().await.unwrap().is_empty());
        let head = w.stores.audit().head().await.unwrap().seq;
        let cursor = w.stores.collected().cursor("anomalies").await.unwrap();
        assert_eq!(cursor.seq, head);
    }

    #[tokio::test]
    async fn an_incident_is_opened_contained_by_someone_and_closed() {
        use hostrix_database::models::ApiToken;

        use crate::incidents::{Decision, timeline};

        let w = World::new().await;
        let ada = w.person("ada").await;
        let max = w.person("max").await;
        assert!(w.seen().await.is_empty());
        let token = ApiToken {
            id: ApiTokenId::new(),
            user: ada,
            name: "laptop".into(),
            token_hash: "a".repeat(64),
            prefix: "hxt_a".into(),
            created_at: w.stores.now(),
            last_used_at: None,
            expires_at: None,
            revoked_at: None,
        };
        w.stores.tokens().create(&token).await.unwrap();
        for _ in 0..5 {
            w.fails("ada@example.com", "203.0.113.4").await;
        }
        w.comes(ada, "203.0.113.4", true).await;
        assert_eq!(w.seen().await, ["guessed"]);
        assert!(w.told.0.lock().unwrap()[0].contains("security incident 1"));
        // What follows goes to the same one, and proposes nothing twice.
        w.does(ada, "token.create").await;
        assert_eq!(w.seen().await, ["takeover"]);
        let store = w.stores.security();
        let open = store.incidents(true, 10).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!((open[0].user, open[0].confidence), (Some(ada), Some(80)));
        assert_eq!(timeline(&open[0]).len(), 2);
        assert!(store.anomalies(true, 10).await.unwrap().is_empty());
        let asked = store.containments(1).await.unwrap();
        let measures: Vec<_> = asked.iter().map(|a| a.measure.as_str()).collect();
        assert_eq!(
            measures,
            ["revoke_tokens", "lock_account"],
            "no session is open"
        );
        assert!(asked[0].why.contains("laptop"));

        let incidents = w.anomalies.incidents();
        let (revoke, lock) = (asked[0].id, asked[1].id);
        // Not one's own, not of another incident.
        assert!(
            incidents
                .answer(1, lock, Decision::Approve, ada)
                .await
                .is_err()
        );
        assert!(
            incidents
                .answer(2, lock, Decision::Approve, max)
                .await
                .is_err()
        );
        // Two at once: done once.
        let (one, two) = tokio::join!(
            incidents.answer(1, revoke, Decision::Approve, max),
            incidents.answer(1, revoke, Decision::Approve, max),
        );
        assert_ne!(one.is_ok(), two.is_ok());
        let done = one.or(two).unwrap();
        assert_eq!(done.outcome.as_deref(), Some("1 token(s) revoked"));
        assert!(w.stores.tokens().of_user(ada).await.unwrap().is_empty());
        let undo = incidents.answer(1, revoke, Decision::Undo, max).await;
        assert!(undo.unwrap_err().to_string().contains("cannot be undone"));

        // Too late: proposed anew, with a number of its own.
        w.clock.advance(25 * HOUR);
        let late = incidents.answer(1, lock, Decision::Approve, max).await;
        assert!(late.unwrap_err().to_string().contains("too late"));
        let disabled = async || w.stores.users().get(ada).await.unwrap().disabled;
        assert!(!disabled().await);
        let asked = store.containments(1).await.unwrap();
        assert_eq!(asked.len(), 3);
        let lock = asked[2].id;
        incidents
            .answer(1, lock, Decision::Approve, max)
            .await
            .unwrap();
        assert!(disabled().await);
        incidents
            .answer(1, lock, Decision::Undo, max)
            .await
            .unwrap();
        assert!(!disabled().await);
        assert!(
            incidents
                .answer(1, lock, Decision::Undo, max)
                .await
                .is_err()
        );

        assert!(incidents.close(1, " ", max).await.is_err());
        let over = incidents
            .close(1, "a password used elsewhere", max)
            .await
            .unwrap();
        assert_eq!(over.state, "closed");
        assert_eq!(timeline(&over).last().unwrap().by, Some(max));
        assert!(incidents.close(1, "again", max).await.is_err());

        // One that someone opens; the last owner is not locked out.
        let users = w.stores.users();
        let owner = users.create("eve@example.com", "Eve", Role::Owner, "$argon2id$x".into());
        let owner = owner.await.unwrap().id;
        let made = incidents
            .open("a laptop was lost", Some(owner), max)
            .await
            .unwrap();
        assert!(store.containments(made.id).await.unwrap().is_empty());
        assert!(incidents.open("again", Some(owner), max).await.is_err());
        let about_ada = incidents.open("another one", Some(ada), max).await.unwrap();
        let asked = store.containments(about_ada.id).await.unwrap();
        assert_eq!(asked.len(), 1);
        // Locked by someone meanwhile: nothing left to do.
        let mut user = users.get(ada).await.unwrap();
        user.disabled = true;
        users.update(user).await.unwrap();
        let gone = incidents
            .answer(about_ada.id, asked[0].id, Decision::Approve, max)
            .await;
        assert!(gone.unwrap_err().to_string().contains("nothing left"));
        assert_eq!(
            store.containments(about_ada.id).await.unwrap()[0].state,
            "obsolete"
        );
        assert!(incidents.open("the whole server", None, max).await.is_ok());
    }
}
