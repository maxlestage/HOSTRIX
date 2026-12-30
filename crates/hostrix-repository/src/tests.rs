use std::sync::Arc;
use std::time::Duration;

use hostrix_core::clock::ManualClock;
use hostrix_git::testing::origin;

use super::*;

const DAY: Duration = Duration::from_secs(24 * 3600);

fn cache(dir: &Path) -> (RepositoryCache, ManualClock) {
    let clock = ManualClock::default();
    let cache = RepositoryCache::new(dir.join("repos"), Arc::new(clock.clone()));
    (cache, clock)
}

#[tokio::test]
async fn the_next_build_reuses_the_cached_repository() {
    let mut origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, clock) = cache(dir.path());

    let first = cache
        .checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "main"),
            dir.path().join("b1"),
        )
        .await
        .unwrap();
    assert_eq!(first.commit, origin.commits[2]);
    let listed = cache.list().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].repository, "acme/shop");
    assert_eq!(listed[0].last_used, clock.now());
    assert!(listed[0].bytes > 0);

    let new = origin.commit("CHANGELOG", "v2\n");
    clock.advance(DAY);
    let second = cache
        .checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "main"),
            dir.path().join("b2"),
        )
        .await
        .unwrap();
    assert_eq!(second.commit, new);
    assert!(dir.path().join("b2/CHANGELOG").exists());
    let listed = cache.list().await.unwrap();
    assert_eq!(listed[0].last_used, clock.now(), "the use is remembered");
}

#[tokio::test]
async fn a_broken_copy_is_fetched_again() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, _) = cache(dir.path());
    let repo_dir = cache.root().join("acme/shop.git");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::write(repo_dir.join("HEAD"), "garbage").unwrap();
    std::fs::write(repo_dir.join("config"), "[[[").unwrap();

    let checkout = cache
        .checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "main"),
            dir.path().join("b1"),
        )
        .await
        .unwrap();
    assert_eq!(checkout.commit, origin.commits[2]);
    assert!(hostrix_git::opens(&repo_dir));
}

#[tokio::test]
async fn a_missing_branch_does_not_drop_the_cache() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, _) = cache(dir.path());
    cache
        .checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "main"),
            dir.path().join("b1"),
        )
        .await
        .unwrap();

    let error = cache
        .checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "gone"),
            dir.path().join("b2"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
    assert!(hostrix_git::opens(&cache.root().join("acme/shop.git")));
}

#[tokio::test]
async fn builds_of_one_repository_wait_for_each_other() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, _) = cache(dir.path());

    let guard = cache.lock("acme/shop").await.unwrap();
    let waiting = {
        let cache = cache.clone();
        let request = FetchRequest::branch(&origin.url, "main");
        let dest = dir.path().join("b1");
        tokio::spawn(async move { cache.checkout("acme/shop", request, dest).await })
    };
    // Another repository is not held up.
    cache
        .checkout(
            "acme/blog",
            FetchRequest::branch(&origin.url, "main"),
            dir.path().join("b2"),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished(), "the build waits for the lock");
    assert!(!dir.path().join("b1").exists());

    drop(guard);
    let checkout = tokio::time::timeout(Duration::from_secs(30), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(checkout.commit, origin.commits[2]);
}

#[tokio::test]
async fn the_cleanup_forgets_what_was_not_used_for_a_while() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, clock) = cache(dir.path());
    let request = || FetchRequest::branch(&origin.url, "main");

    cache
        .checkout("acme/old", request(), dir.path().join("b1"))
        .await
        .unwrap();
    cache
        .checkout("acme/busy", request(), dir.path().join("b2"))
        .await
        .unwrap();
    clock.advance(10 * DAY);
    cache
        .checkout("other/new", request(), dir.path().join("b3"))
        .await
        .unwrap();
    clock.advance(5 * DAY);

    let busy = cache.lock("acme/busy").await.unwrap();
    let policy = CachePolicy {
        keep_unused: 14 * DAY,
        max_bytes: u64::MAX,
    };
    let report = cache.cleanup(policy).await.unwrap();
    assert_eq!(report.removed, ["acme/old"]);
    assert_eq!(report.busy, ["acme/busy"], "a repository in use stays");
    assert!(report.freed_bytes > 0);
    assert!(!cache.root().join("acme/old.git").exists());

    drop(busy);
    let report = cache.cleanup(policy).await.unwrap();
    assert_eq!(report.removed, ["acme/busy"]);
    assert!(
        !cache.root().join("acme").exists(),
        "the empty owner goes too"
    );
    let left: Vec<_> = cache
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.repository)
        .collect();
    assert_eq!(left, ["other/new"]);
    assert_eq!(report.remaining_bytes, cache.list().await.unwrap()[0].bytes);
}

#[tokio::test]
async fn the_cleanup_keeps_the_cache_under_its_size() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, clock) = cache(dir.path());
    for name in ["acme/a", "acme/b", "acme/c"] {
        let request = FetchRequest::branch(&origin.url, "main");
        cache
            .checkout(name, request, dir.path().join(name))
            .await
            .unwrap();
        clock.advance(Duration::from_secs(60));
    }
    let sizes: Vec<u64> = cache
        .list()
        .await
        .unwrap()
        .iter()
        .map(|r| r.bytes)
        .collect();

    let policy = CachePolicy {
        keep_unused: 14 * DAY,
        max_bytes: sizes[1] + sizes[2],
    };
    let report = cache.cleanup(policy).await.unwrap();
    assert_eq!(
        report.removed,
        ["acme/a"],
        "the least recently used goes first"
    );
    assert_eq!(report.remaining_bytes, sizes[1] + sizes[2]);
    assert_eq!(
        cache.cleanup(policy).await.unwrap(),
        CleanupReport {
            remaining_bytes: sizes[1] + sizes[2],
            ..CleanupReport::default()
        }
    );
}

#[tokio::test]
async fn repositories_can_be_removed_and_listed() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let (cache, _) = cache(dir.path());
    assert!(cache.list().await.unwrap().is_empty(), "no directory yet");

    let request = FetchRequest::branch(&origin.url, "main");
    cache
        .checkout("acme/shop", request, dir.path().join("b1"))
        .await
        .unwrap();
    std::fs::write(cache.root().join("acme/notes.txt"), "not a repository").unwrap();
    std::fs::create_dir_all(cache.root().join("acme/scratch")).unwrap();
    assert_eq!(
        cache.list().await.unwrap().len(),
        1,
        "only owner/name.git counts"
    );

    assert!(cache.remove("acme/shop").await.unwrap());
    assert!(!cache.remove("acme/shop").await.unwrap());
    assert!(cache.remove("../etc").await.is_err());
    assert!(cache.list().await.unwrap().is_empty());
}

/// Hands out `ghs_<repository>` and remembers who asked.
#[derive(Debug, Default)]
struct Tokens(std::sync::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl Credentials for Tokens {
    async fn token_for(&self, repository: &str) -> HostrixResult<Option<Secret<String>>> {
        self.0.lock().unwrap().push(repository.to_owned());
        Ok(Some(Secret::new(format!("ghs_{repository}"))))
    }
}

#[tokio::test]
async fn private_repositories_are_fetched_with_a_token() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let tokens = Arc::new(Tokens::default());
    let (cache, _) = cache(dir.path());
    let cache = cache.with_credentials(tokens.clone());

    // A file:// remote ignores credentials; what matters is who was asked.
    let request = FetchRequest::branch(&origin.url, "main");
    cache
        .checkout("acme/private", request, dir.path().join("b1"))
        .await
        .unwrap();
    let own = FetchRequest::branch(&origin.url, "main").with_token(Secret::new("mine".into()));
    cache
        .checkout("acme/other", own, dir.path().join("b2"))
        .await
        .unwrap();
    assert_eq!(
        *tokens.0.lock().unwrap(),
        ["acme/private"],
        "a request with its own token keeps it"
    );
}

#[tokio::test]
async fn the_github_app_hands_out_the_tokens() {
    use hostrix_github::testing::{FakeGitHub, answer, app, issuing};

    let clock = ManualClock::default();
    let issued = issuing(clock.clone());
    let github = FakeGitHub::new(move |req, n| match req.path.as_str() {
        "/repos/acme/private/installation" => answer(200, serde_json::json!({ "id": 9 })),
        p if p.ends_with("/access_tokens") => issued.answer_to(req, n),
        _ => answer(404, serde_json::json!({ "message": "Not Found" })),
    });
    let credentials: Arc<dyn Credentials> = Arc::new(app(github, &clock));
    let token = credentials.token_for("acme/private").await.unwrap();
    assert!(token.unwrap().expose().starts_with("ghs_"));
    assert!(
        credentials
            .token_for("acme/public")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_manifest_is_read_from_the_cached_repository() {
    let mut origin = origin();
    let plain = origin.commits[2].clone();
    let with = origin.commit(
        "hostrix.toml",
        "[run]\nport = 3000\n[deploy]\nbranch = \"main\"\n",
    );
    let port = |port: u16| format!("[run]\nport = {port}\n");
    let whole = format!("[app]\nroot = \"api\"\n{}", port(3001));
    let root = origin.commit("hostrix.toml", &whole);
    let own = origin.commit("api/hostrix.toml", &port(3002));
    let broken = origin.commit("hostrix.toml", "[run]\nprot = 3000\n");
    let dir = tempfile::tempdir().unwrap();
    let (cache, _) = cache(dir.path());
    assert_eq!(
        cache
            .manifest("acme/shop", &with, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound,
        "nothing fetched yet"
    );

    let request = FetchRequest::branch(&origin.url, "main").with_depth(0);
    cache
        .checkout("acme/shop", request, dir.path().join("b1"))
        .await
        .unwrap();
    // That of the folder of the application comes first.
    for (commit, folder, port) in [
        (&root, None, Some(3001)),
        (&root, Some("./api/"), Some(3001)),
        (&root, Some("web"), None),
        (&own, None, Some(3002)),
        (&own, Some("api"), Some(3002)),
        (&own, Some("web"), None),
        (&with, Some("web"), Some(3000)),
    ] {
        let read = cache.manifest("acme/shop", commit, folder).await.unwrap();
        assert_eq!(read.and_then(|read| read.run.port), port, "{folder:?}");
    }
    let manifest = cache
        .manifest("acme/shop", &with, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(manifest.run.port, Some(3000));
    assert_eq!(manifest.deploy.branch.as_deref(), Some("main"));
    assert_eq!(
        cache.manifest("acme/shop", &plain, None).await.unwrap(),
        None
    );
    let error = cache
        .manifest("acme/shop", &broken, None)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert!(error.to_string().contains("prot"), "{error}");
}

#[tokio::test]
async fn a_repository_that_is_not_on_github_is_kept_and_forgotten_too() {
    let origin = origin();
    let dir = tempfile::tempdir().unwrap();
    let cache = RepositoryCache::new(dir.path(), Arc::new(ManualClock::default()));
    let name = "gitlab.com/acme/web/shop";

    let seen = cache.look(name, &origin.url).await.unwrap();
    assert_eq!(seen.default_branch.as_deref(), Some("main"));
    assert_eq!(seen.branches["main"], origin.commits[2]);
    assert!(cache.list().await.unwrap().is_empty(), "only looked at");

    let tip = cache.tip(name, &origin.url, "main").await.unwrap();
    assert_eq!(tip, origin.commits[2]);
    let kept = cache.list().await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].repository, name);
    assert!(cache.remove(name).await.unwrap());
    assert!(cache.list().await.unwrap().is_empty());

    // A name that leads inside is not asked anything.
    for inside in ["localhost.localdomain/a/b", "nobody.invalid/a/b"] {
        let refused = cache.look(inside, &format!("https://{inside}.git")).await;
        assert!(refused.is_err(), "{inside}");
    }
}

#[tokio::test]
async fn the_token_of_a_server_is_for_its_repositories_alone() {
    use crate::servers::{Readers, TOKENS_FILE};

    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::default();
    let open = || {
        let github = hostrix_github::testing::issuing(clock.clone());
        let github = GitHubApp::waiting(github, Arc::new(clock.clone()));
        Readers::open(github, dir.path()).unwrap()
    };
    let token = Secret::new("glpat-secret".to_owned());
    let readers = open();
    assert!(!readers.keep("gitlab.com", Some(&token)).unwrap());
    assert!(readers.keep("gitlab.com", Some(&token)).unwrap());
    assert!(!format!("{readers:?}").contains("glpat"));
    let two = Secret::new("two words".to_owned());
    assert!(readers.keep("gitlab.com", Some(&two)).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = std::fs::metadata(dir.path().join(TOKENS_FILE)).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    // There after a restart.
    let readers = open();
    assert_eq!(readers.servers(), ["gitlab.com"]);
    for (name, given) in [
        ("gitlab.com/acme/shop", true),
        ("gitlab.com.evil.example/acme/shop", false),
        ("codeberg.org/acme/shop", false),
        ("acme/shop", false),
    ] {
        let found = readers.token_for(name).await.unwrap();
        assert_eq!(found.is_some(), given, "{name}");
    }
    assert!(readers.keep("gitlab.com", None).unwrap());
    assert!(!readers.keep("gitlab.com", None).unwrap());
    assert!(open().servers().is_empty());
}
