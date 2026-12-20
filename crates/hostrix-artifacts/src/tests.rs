use std::sync::Arc;
use std::time::Duration;

use hostrix_core::ErrorKind;
use hostrix_core::clock::ManualClock;

use super::*;

fn packaged(dir: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = dir.join(name);
    for (path, content) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn store(dir: &Path) -> (ArtifactStore, ManualClock) {
    let clock = ManualClock::default();
    (
        ArtifactStore::new(dir.join("store"), Arc::new(clock.clone())),
        clock,
    )
}

#[tokio::test]
async fn artifacts_are_numbered_per_application() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, clock) = store(tmp.path());
    let (shop, blog) = (AppId::new(), AppId::new());

    let a = packaged(
        tmp.path(),
        "a",
        &[("bin/api", "v1"), ("static/app.css", "body{}")],
    );
    let first = store
        .adopt(
            shop,
            BuildId::new(),
            &a,
            ExecutionMode::Native,
            Some("./bin/api".into()),
        )
        .await
        .unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(first.bytes, 8);
    assert_eq!(first.sha256.len(), 64);
    assert_eq!(first.created_at, clock.now());
    assert!(!a.exists(), "moved into the store");
    assert_eq!(
        std::fs::read_to_string(store.files(&first).join("bin/api")).unwrap(),
        "v1"
    );

    clock.advance(Duration::from_secs(60));
    let b = packaged(tmp.path(), "b", &[("bin/api", "v2")]);
    let second = store
        .adopt(shop, BuildId::new(), &b, ExecutionMode::Native, None)
        .await
        .unwrap();
    assert_eq!(second.version, 2);
    let c = packaged(tmp.path(), "c", &[("index.html", "")]);
    let other = store
        .adopt(blog, BuildId::new(), &c, ExecutionMode::Native, None)
        .await
        .unwrap();
    assert_eq!(other.version, 1, "each application counts its own");

    let listed = store.list(shop).await.unwrap();
    assert_eq!(listed.iter().map(|a| a.version).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(store.get(shop, first.build).await.unwrap(), first);
    assert_eq!(
        store.get(shop, other.build).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );

    let again = packaged(tmp.path(), "again", &[("x", "")]);
    let error = store
        .adopt(shop, first.build, &again, ExecutionMode::Native, None)
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        ErrorKind::Conflict,
        "a build has one artifact"
    );
}

#[tokio::test]
async fn an_altered_artifact_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _) = store(tmp.path());
    let dir = packaged(tmp.path(), "a", &[("bin/api", "genuine")]);
    let artifact = store
        .adopt(
            AppId::new(),
            BuildId::new(),
            &dir,
            ExecutionMode::Native,
            None,
        )
        .await
        .unwrap();
    store.verify(&artifact).await.unwrap();

    std::fs::write(store.files(&artifact).join("bin/api"), "tampered").unwrap();
    let error = store.verify(&artifact).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(
        error.to_string().contains("changed since it was built"),
        "{error}"
    );
}

#[tokio::test]
async fn the_cleanup_keeps_the_newest_and_those_in_use() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _) = store(tmp.path());
    let app = AppId::new();
    let mut builds = Vec::new();
    for n in 0..5 {
        let dir = packaged(tmp.path(), &format!("p{n}"), &[("file", &"x".repeat(10))]);
        let build = BuildId::new();
        store
            .adopt(app, build, &dir, ExecutionMode::Native, None)
            .await
            .unwrap();
        builds.push(build);
    }
    // A crash left a folder without its record.
    std::fs::create_dir_all(
        tmp.path()
            .join("store")
            .join(app.to_string())
            .join("leftover/files"),
    )
    .unwrap();

    // v1 is the release to roll back to.
    let report = store.cleanup(app, 2, &[builds[0]]).await.unwrap();
    assert_eq!(report.removed.len(), 2);
    assert!(report.removed.contains(&builds[1]) && report.removed.contains(&builds[2]));
    assert_eq!(report.freed_bytes, 20);
    let left: Vec<u64> = store
        .list(app)
        .await
        .unwrap()
        .iter()
        .map(|a| a.version)
        .collect();
    assert_eq!(left, [5, 4, 1]);
    assert!(
        !tmp.path()
            .join("store")
            .join(app.to_string())
            .join("leftover")
            .exists()
    );
    assert_eq!(
        store.cleanup(app, 2, &[builds[0]]).await.unwrap(),
        Cleanup::default()
    );
}

#[test]
fn the_digest_follows_every_path_and_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let a = packaged(tmp.path(), "a", &[("x/a.txt", "1"), ("b.txt", "2")]);
    let b = packaged(tmp.path(), "b", &[("b.txt", "2"), ("x/a.txt", "1")]);
    let c = packaged(tmp.path(), "c", &[("x/a.txt", "1"), ("b.txt", "3")]);
    let d = packaged(tmp.path(), "d", &[("y/a.txt", "1"), ("b.txt", "2")]);
    assert_eq!(digest(&a).unwrap(), digest(&b).unwrap());
    assert_ne!(digest(&a).unwrap(), digest(&c).unwrap());
    assert_ne!(digest(&a).unwrap(), digest(&d).unwrap());
    let big = packaged(tmp.path(), "big", &[("blob", &"z".repeat(200_000))]);
    assert_eq!(
        digest(&big).unwrap().len(),
        64,
        "files larger than the buffer"
    );
}
