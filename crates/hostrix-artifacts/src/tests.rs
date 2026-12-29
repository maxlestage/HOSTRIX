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
async fn an_application_that_writes_in_its_folder_runs_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _) = store(tmp.path());
    let files = [("bin/api", "genuine"), ("db", "empty")];
    let dir = packaged(tmp.path(), "a", &files);
    let (app, build) = (AppId::new(), BuildId::new());
    let adopted = store.adopt(app, build, &dir, ExecutionMode::Native, None);
    let artifact = adopted.await.unwrap();
    assert!(store.verify_to_run(&artifact).await.unwrap().is_empty());

    let files = store.files(&artifact);
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let write = |name: &str, at: std::time::SystemTime| {
        std::fs::create_dir_all(files.join(name).parent().unwrap()).unwrap();
        std::fs::write(files.join(name), "something else").unwrap();
        let file = std::fs::File::options().write(true).open(files.join(name));
        file.unwrap().set_modified(at).unwrap();
    };
    write("db", later);
    write("cache/pages/1", later);
    let written = store.verify_to_run(&artifact).await.unwrap();
    assert_eq!(written, [Path::new("cache/pages/1"), Path::new("db")]);
    // What may only be read did not change by itself.
    let sealed = store.clone().sealed(true);
    let error = sealed.verify_to_run(&artifact).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);

    // Nobody wrote it: the disk goes bad.
    let long_ago = std::time::SystemTime::UNIX_EPOCH;
    std::fs::remove_dir_all(files.join("cache")).unwrap();
    write("db", long_ago);
    assert!(store.verify_to_run(&artifact).await.is_err());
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

#[tokio::test]
async fn what_an_application_left_goes_after_a_while() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _) = store(tmp.path());
    let apps = [AppId::new(), AppId::new(), AppId::new()];
    let hour = Duration::from_secs(3600);
    for app in apps {
        let made = packaged(tmp.path(), "made", &[("bin/api", "v1")]);
        store
            .adopt(app, BuildId::new(), &made, ExecutionMode::Native, None)
            .await
            .unwrap();
        let folder = std::fs::File::open(store.root().join(app.to_string())).unwrap();
        let long_ago = std::time::SystemTime::now() - 2 * hour;
        folder.set_modified(long_ago).unwrap();
    }
    std::fs::create_dir(store.root().join(".incoming")).unwrap();
    // One runs, one was just asked for again, one left.
    let [runs, asked, left] = apps;
    store.touch(asked).unwrap();
    let in_use = BTreeSet::from([runs]);
    assert_eq!(store.forget_idle(&in_use, hour).await.unwrap(), 1);
    assert!(store.list(left).await.unwrap().is_empty());
    assert_eq!(store.every().await.unwrap().len(), 2);
    assert!(store.root().join(".incoming").exists());

    store.forget(runs).await.unwrap();
    store.forget(runs).await.unwrap();
    assert_eq!(store.every().await.unwrap().len(), 1);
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

/// `count` artifacts of 10 bytes for `app`, a day apart; their builds,
/// the oldest first.
async fn stored(
    tmp: &Path,
    store: &ArtifactStore,
    clock: &ManualClock,
    app: AppId,
    count: usize,
) -> Vec<BuildId> {
    let mut builds = Vec::new();
    for n in 0..count {
        let dir = packaged(tmp, &format!("{app}-{n}"), &[("file", &format!("{n:010}"))]);
        let build = BuildId::new();
        store
            .adopt(app, build, &dir, ExecutionMode::Native, None)
            .await
            .unwrap();
        builds.push(build);
        clock.advance(Duration::from_secs(24 * 3600));
    }
    builds
}

async fn versions(store: &ArtifactStore, app: AppId) -> Vec<u64> {
    store
        .list(app)
        .await
        .unwrap()
        .iter()
        .map(|a| a.version)
        .collect()
}

#[tokio::test]
async fn a_retention_by_count_age_and_size() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, clock) = store(tmp.path());

    // By age: older than three days goes, but the one in use stays.
    let app = AppId::new();
    let builds = stored(tmp.path(), &store, &clock, app, 6).await;
    let by_age = Retention {
        keep: 10,
        max_age: Some(Duration::from_secs(3 * 24 * 3600 + 60)),
        max_bytes: None,
    };
    let report = store.cleanup_with(app, by_age, &[builds[0]]).await.unwrap();
    assert_eq!(report.removed.len(), 2, "{report:?}");
    assert_eq!(versions(&store, app).await, [6, 5, 4, 1]);

    // By size: 25 bytes for 10-byte artifacts, the oldest go first.
    let app = AppId::new();
    stored(tmp.path(), &store, &clock, app, 4).await;
    let by_size = Retention {
        keep: 10,
        max_age: None,
        max_bytes: Some(25),
    };
    let report = store.cleanup_with(app, by_size, &[]).await.unwrap();
    assert_eq!(report.freed_bytes, 20);
    assert_eq!(versions(&store, app).await, [4, 3]);

    // The newest one is kept whatever is said.
    let app = AppId::new();
    stored(tmp.path(), &store, &clock, app, 2).await;
    let nothing = Retention {
        keep: 0,
        max_age: Some(Duration::ZERO),
        max_bytes: Some(0),
    };
    store.cleanup_with(app, nothing, &[]).await.unwrap();
    assert_eq!(versions(&store, app).await, [2]);

    // The store's own retention.
    let app = AppId::new();
    let store = store.with_retention(Retention {
        keep: 2,
        ..Retention::default()
    });
    assert_eq!(store.retention().keep, 2);
    stored(tmp.path(), &store, &clock, app, 4).await;
    store.clean(app, &[]).await.unwrap();
    assert_eq!(versions(&store, app).await, [4, 3]);
}

mod sharing {
    use std::sync::Arc;

    use super::*;
    use crate::peer::{ArtifactPeer, LocalPeer};

    /// Two nodes, each its store; the first has an artifact with a link.
    async fn two_nodes(tmp: &Path) -> (ArtifactStore, ArtifactStore, StoredArtifact) {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::default());
        let first = ArtifactStore::new(tmp.join("first"), Arc::clone(&clock));
        let second = ArtifactStore::new(tmp.join("second"), clock);
        let dir = packaged(
            tmp,
            "built",
            &[
                ("bin/api", "#!/bin/sh\necho api\n"),
                ("static/app.css", "body{}"),
            ],
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink("../static/app.css", dir.join("bin/style")).unwrap();
        let artifact = first
            .adopt(
                AppId::new(),
                BuildId::new(),
                &dir,
                ExecutionMode::Native,
                Some("bin/api".into()),
            )
            .await
            .unwrap();
        (first, second, artifact)
    }

    #[tokio::test]
    async fn a_node_obtains_from_another_what_it_lacks() {
        let tmp = tempfile::tempdir().unwrap();
        let (first, second, artifact) = two_nodes(tmp.path()).await;
        let peers: Vec<Arc<dyn ArtifactPeer>> =
            vec![Arc::new(LocalPeer::new("first", first.clone()))];

        let got = second
            .obtain(artifact.app, artifact.build, Some(&artifact.sha256), &peers)
            .await
            .unwrap();
        assert_eq!(got, artifact);
        second.verify(&got).await.unwrap();
        let files = second.files(&got);
        assert_eq!(
            std::fs::read_to_string(files.join("bin/api")).unwrap(),
            "#!/bin/sh\necho api\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::read_link(files.join("bin/style")).unwrap(),
                Path::new("../static/app.css")
            );
            let mode = std::fs::metadata(first.files(&artifact).join("bin/api"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(
                std::fs::metadata(files.join("bin/api"))
                    .unwrap()
                    .permissions()
                    .mode(),
                mode
            );
        }
        // Nothing left of the transfer.
        assert!(
            std::fs::read_dir(tmp.path().join("second/.incoming"))
                .unwrap()
                .next()
                .is_none()
        );
        // Asked again: its own, without asking.
        let again = second
            .obtain(artifact.app, artifact.build, None, &[])
            .await
            .unwrap();
        assert_eq!(again, artifact);
    }

    #[tokio::test]
    async fn what_no_node_has_or_has_wrong_is_not_obtained() {
        let tmp = tempfile::tempdir().unwrap();
        let (first, second, artifact) = two_nodes(tmp.path()).await;
        let peers: Vec<Arc<dyn ArtifactPeer>> =
            vec![Arc::new(LocalPeer::new("first", first.clone()))];

        // Not asked of anyone.
        let error = second
            .obtain(artifact.app, artifact.build, None, &[])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert!(error.to_string().contains("no peer to ask"), "{error}");

        // Another digest than the one recorded: refused before downloading.
        let error = second
            .obtain(artifact.app, artifact.build, Some(&"0".repeat(64)), &peers)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("first: invalid input"),
            "{error}"
        );

        // Altered on the first node: it does not even send it.
        std::fs::write(first.files(&artifact).join("bin/api"), "evil").unwrap();
        let error = second
            .obtain(artifact.app, artifact.build, Some(&artifact.sha256), &peers)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("changed since it was built"),
            "{error}"
        );
        assert!(second.get(artifact.app, artifact.build).await.is_err());
    }

    /// A peer that sends what it was given, whatever it describes.
    #[derive(Debug)]
    struct Forger {
        describes: StoredArtifact,
        sends: PathBuf,
    }

    #[async_trait::async_trait]
    impl ArtifactPeer for Forger {
        fn name(&self) -> String {
            "forger".into()
        }

        async fn describe(&self, _: AppId, _: BuildId) -> HostrixResult<Option<StoredArtifact>> {
            Ok(Some(self.describes.clone()))
        }

        async fn download(&self, _: AppId, _: BuildId, dest: &Path) -> HostrixResult<()> {
            std::fs::copy(&self.sends, dest)?;
            Ok(())
        }
    }

    /// An entry of a bundle: its path, its content, the target of a link.
    type Entry<'a> = (&'a str, &'a str, Option<&'a str>);

    /// A bundle of `entries`, `record` first.
    fn forged(dir: &Path, record: &StoredArtifact, entries: &[Entry<'_>]) -> PathBuf {
        let path = dir.join(format!("forged-{}.bundle", entries.len()));
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut append = |name: &str, content: &[u8], link: Option<&str>| {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            match link {
                Some(target) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_size(0);
                    tar.append_link(&mut header, name, target).unwrap();
                }
                None => {
                    header.set_size(content.len() as u64);
                    // Written by hand: `set_path` refuses what a forger would send.
                    let bytes = name.as_bytes();
                    header.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
                    header.set_cksum();
                    tar.append(&header, content).unwrap();
                }
            }
        };
        append(RECORD, &serde_json::to_vec(record).unwrap(), None);
        for (name, content, link) in entries {
            append(name, content.as_bytes(), *link);
        }
        tar.into_inner().unwrap().finish().unwrap();
        path
    }

    #[tokio::test]
    async fn a_forged_bundle_is_refused_and_nothing_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, second, artifact) = two_nodes(tmp.path()).await;
        let mut other = artifact.clone();
        other.sha256 = "1".repeat(64);
        let big = "z".repeat(10_000);
        /// What the forger says it sends, what it sends, and why it is refused.
        type Case<'a> = (StoredArtifact, Vec<Entry<'a>>, &'a str);
        let cases: Vec<Case<'_>> = vec![
            (
                artifact.clone(),
                vec![("files/bin/api", "evil", None)],
                "digest",
            ),
            (
                other,
                vec![("files/bin/api", "x", None)],
                "not the artifact expected",
            ),
            (
                artifact.clone(),
                vec![("files/../../escape", "x", None)],
                "leaves its folder",
            ),
            (
                artifact.clone(),
                vec![("elsewhere/x", "x", None)],
                "not one of its files",
            ),
            (
                artifact.clone(),
                vec![("files/link", "", Some("../../etc/passwd"))],
                "points outside",
            ),
            (
                artifact.clone(),
                vec![("files/link", "", Some("/etc/passwd"))],
                "points outside",
            ),
            (
                artifact.clone(),
                vec![("files/big", big.as_str(), None)],
                "more than the",
            ),
        ];
        for (n, (record, entries, why)) in cases.into_iter().enumerate() {
            let dir = tmp.path().join(format!("case-{n}"));
            std::fs::create_dir_all(&dir).unwrap();
            let forger = Forger {
                describes: artifact.clone(),
                sends: forged(&dir, &record, &entries),
            };
            let peers: Vec<Arc<dyn ArtifactPeer>> = vec![Arc::new(forger)];
            let error = second
                .obtain(artifact.app, artifact.build, Some(&artifact.sha256), &peers)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(why), "case {n}: {error}");
            assert!(
                second.get(artifact.app, artifact.build).await.is_err(),
                "case {n}"
            );
            assert!(!tmp.path().join("escape").exists());
        }
    }
}
