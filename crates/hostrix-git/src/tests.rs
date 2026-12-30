use std::path::Path;
use std::sync::atomic::AtomicBool;

use hostrix_core::ErrorKind;

use super::*;
use crate::testing::{git, origin};

fn depth_of(repo: &Path, commit: &str) -> usize {
    git(repo, &["rev-list", "--count", commit]).parse().unwrap()
}

#[test]
fn fetches_the_tip_of_a_branch_one_commit_deep() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);

    let fetched = fetch(&repo, &FetchRequest::branch(&origin.url, "main"), &stop).unwrap();
    assert_eq!(fetched.commit, origin.commits[2]);
    assert_eq!(fetched.branch.as_deref(), Some("main"));
    assert_eq!(depth_of(&repo, &fetched.commit), 1, "a shallow fetch");

    let other = fetch(&repo, &FetchRequest::branch(&origin.url, "feature"), &stop).unwrap();
    assert_eq!(
        other.commit, origin.feature,
        "the same cache serves another branch"
    );
}

#[test]
fn the_depth_can_be_chosen() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let stop = AtomicBool::new(false);

    let two = cache.path().join("two.git");
    let request = FetchRequest::branch(&origin.url, "main").with_depth(2);
    fetch(&two, &request, &stop).unwrap();
    assert_eq!(depth_of(&two, &origin.commits[2]), 2);

    let all = cache.path().join("all.git");
    let request = FetchRequest::branch(&origin.url, "main").with_depth(0);
    fetch(&all, &request, &stop).unwrap();
    assert_eq!(
        depth_of(&all, &origin.commits[2]),
        3,
        "depth 0 is the whole history"
    );
}

#[test]
fn fetches_a_precise_commit_that_is_not_a_tip() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);

    let request = FetchRequest::commit(&origin.url, &origin.commits[0]).on_branch("main");
    let fetched = fetch(&repo, &request, &stop).unwrap();
    assert_eq!(fetched.commit, origin.commits[0]);
    assert_eq!(fetched.branch.as_deref(), Some("main"));

    let dest = cache.path().join("code");
    checkout(&repo, &fetched.commit, &dest, &stop).unwrap();
    assert_eq!(
        std::fs::read_to_string(dest.join("README.md")).unwrap(),
        "version 1\n"
    );
}

#[test]
fn a_repository_too_large_is_refused_before_it_is_written() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);
    let fetched = fetch(&repo, &FetchRequest::branch(&origin.url, "main"), &stop).unwrap();
    // README.md, src and src/main.rs.
    for (mut budget, why) in [
        (Budget::of(2, 1 << 20), "too many files"),
        (Budget::of(10, 12), "too large"),
    ] {
        let dest = cache.path().join("code");
        let refused = checkout_within(&repo, &fetched.commit, &dest, &stop, &mut budget);
        let error = refused.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert!(error.to_string().contains(why), "{error}");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    }
    // What one checkout wrote is no longer there for the next.
    let mut budget = Budget::of(5, 1 << 20);
    let dest = |name: &str| cache.path().join(name);
    checkout_within(&repo, &fetched.commit, &dest("a"), &stop, &mut budget).unwrap();
    let again = checkout_within(&repo, &fetched.commit, &dest("b"), &stop, &mut budget);
    assert!(again.is_err());
}

#[test]
fn a_fetch_interrupted_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let interrupt = AtomicBool::new(true);
    let endless = |stop: &AtomicBool| -> HostrixResult<()> {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(HostrixError::other("cut"))
    };
    let error = within(dir.path(), &interrupt, endless).unwrap_err();
    assert!(error.to_string().contains("interrupted"), "{error}");
}

#[test]
fn checks_out_the_files_without_git_metadata() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);
    let fetched = fetch(&repo, &FetchRequest::branch(&origin.url, "main"), &stop).unwrap();

    let dest = cache.path().join("code");
    let files = checkout(&repo, &fetched.commit, &dest, &stop).unwrap();
    assert_eq!(files, 2);
    assert_eq!(
        std::fs::read_to_string(dest.join("README.md")).unwrap(),
        "version 3\n"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("src/main.rs")).unwrap(),
        "fn main() { /* 3 */ }\n"
    );
    assert!(!dest.join(".git").exists());

    let error = checkout(&repo, &fetched.commit, &dest, &stop).unwrap_err();
    assert_eq!(
        error.kind(),
        ErrorKind::Conflict,
        "the destination must be empty"
    );
}

#[test]
fn a_missing_branch_or_commit_is_not_found() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);

    let error = fetch(&repo, &FetchRequest::branch(&origin.url, "nope"), &stop).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");

    let unknown = "0123456789abcdef0123456789abcdef01234567";
    assert!(fetch(&repo, &FetchRequest::commit(&origin.url, unknown), &stop).is_err());
    fetch(&repo, &FetchRequest::branch(&origin.url, "main"), &stop).unwrap();
    let error = checkout(&repo, unknown, &cache.path().join("code"), &stop).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
}

#[test]
fn requests_are_checked_before_any_network_access() {
    let invalid = |request: FetchRequest| {
        let error = request.validate().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
    };
    let url = "https://github.com/acme/shop.git";
    invalid(FetchRequest::branch("", "main"));
    invalid(FetchRequest::branch(url, ""));
    invalid(FetchRequest::branch(url, "-upload-pack=evil"));
    invalid(FetchRequest::branch(url, "a..b"));
    invalid(FetchRequest::branch(url, "with space"));
    invalid(FetchRequest::commit(url, "abc123"));
    invalid(FetchRequest::commit(
        url,
        "ZZ23456789abcdef0123456789abcdef01234567",
    ));
    invalid(FetchRequest {
        branch: None,
        ..FetchRequest::branch(url, "main")
    });
    FetchRequest::branch(url, "release/2.0").validate().unwrap();
    FetchRequest::commit(url, "0123456789abcdef0123456789abcdef01234567")
        .validate()
        .unwrap();
}

#[test]
fn repository_names_cannot_escape_the_cache() {
    let git = Git::new("/var/lib/hostrix/repos");
    assert_eq!(
        git.repo_dir("acme/shop").unwrap(),
        Path::new("/var/lib/hostrix/repos/acme/shop.git")
    );
    let deeper = git.repo_dir("gitlab.com/acme/web/shop").unwrap();
    assert_eq!(
        deeper,
        Path::new("/var/lib/hostrix/repos/gitlab.com/acme+web+shop.git")
    );
    assert_eq!(
        Git::of_dir("gitlab.com", "acme+web+shop.git").unwrap(),
        "gitlab.com/acme/web/shop"
    );
    for name in [
        "acme",
        "acme/shop/x",
        "../etc",
        "acme/..",
        "/acme/shop",
        "acme/sh op",
    ] {
        assert!(git.repo_dir(name).is_err(), "{name}");
    }
}

#[test]
fn a_repository_is_looked_at_without_fetching_it() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let dir = cache.path().join("look");
    let mut request = FetchRequest::branch(&origin.url, "main");
    request.redirects = false;
    let seen = look(&dir, &request).unwrap();
    assert_eq!(seen.default_branch.as_deref(), Some("main"));
    let branches: Vec<_> = seen.branches.into_iter().collect();
    assert_eq!(
        branches,
        [
            ("feature".to_owned(), origin.feature.clone()),
            ("main".to_owned(), origin.commits[2].clone())
        ]
    );
    // It is there still, and nothing of it is here.
    look(&dir, &request).unwrap();
    assert!(tree_of(&dir, &origin.commits[2]).is_err());
    request.url = format!("{}-gone", origin.url);
    assert!(look(&dir, &request).is_err());
}

#[test]
fn the_token_is_not_shown() {
    let request = FetchRequest::branch("https://github.com/acme/shop.git", "main")
        .with_token(Secret::new("ghs_secret".to_owned()));
    assert!(!format!("{request:?}").contains("ghs_secret"));
}

#[tokio::test]
async fn checks_out_from_async_code() {
    let origin = origin();
    let cache = tempfile::tempdir().unwrap();
    let git = Git::new(cache.path().join("repos"));
    let dest = cache.path().join("build-1");

    let checkout = git
        .checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "main"),
            &dest,
        )
        .await
        .unwrap();
    assert_eq!(checkout.repository, "acme/shop");
    assert_eq!(checkout.commit, origin.commits[2]);
    assert_eq!(checkout.branch.as_deref(), Some("main"));
    assert_eq!(checkout.path, dest);
    assert!(dest.join("README.md").exists());
    assert!(cache.path().join("repos/acme/shop.git/HEAD").exists());
}

mod submodules {
    use super::*;
    use crate::submodules::{module_dir, resolve_url, submodules};
    use crate::testing::superproject;

    #[test]
    fn urls_are_resolved_like_git_does() {
        let parent = "https://github.com/acme/shop.git";
        let ok = |url: &str| resolve_url(parent, url).unwrap();
        assert_eq!(ok("../lib.git"), "https://github.com/acme/lib.git");
        assert_eq!(ok("../../other/lib"), "https://github.com/other/lib");
        assert_eq!(ok("./sub"), "https://github.com/acme/shop.git/sub");
        assert_eq!(
            ok("git@github.com:acme/lib.git"),
            "https://github.com/acme/lib.git"
        );
        assert_eq!(
            ok("ssh://git@github.com/acme/lib"),
            "https://github.com/acme/lib"
        );
        assert_eq!(
            ok("https://gitlab.com/x/y.git"),
            "https://gitlab.com/x/y.git"
        );
        for refused in [
            "../../../too/high",
            "http://example.com/plain.git",
            "file:///etc",
            "/srv/git/lib",
            "git@gitlab.com:x/y.git",
            "ext::sh -c touch% /tmp/pwned",
        ] {
            let error = resolve_url(parent, refused).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{refused}");
        }
        assert_eq!(
            resolve_url("file:///srv/app", "../lib").unwrap(),
            "file:///srv/lib"
        );
    }

    #[test]
    fn the_token_only_goes_to_the_same_host() {
        use crate::submodules::host;
        assert_eq!(host("https://github.com/acme/lib.git"), Some("github.com"));
        // What a client may read another way has none: the token goes nowhere.
        for odd in [
            "https://evil.example?@github.com/a/b",
            "https://evil.example#@github.com/a/b",
            "https://evil.example\\@github.com/a/b",
            "https://x-access-token:t@github.com/a/b",
            "http://github.com/a/b",
        ] {
            assert_eq!(host(odd), None, "{odd}");
        }
        assert_ne!(
            host("https://gitlab.com/a/b"),
            host("https://github.com/a/b")
        );
        assert_eq!(host("not a url"), None);
    }

    #[test]
    fn each_submodule_has_its_own_cache_directory() {
        let root = Path::new("/cache/acme/shop.git");
        let a = module_dir(root, "https://github.com/acme/lib.git");
        assert_eq!(
            a,
            Path::new("/cache/acme/shop.git/hostrix-modules/github.com_acme_lib.git")
        );
        assert_ne!(a, module_dir(root, "https://github.com/acme/lib2.git"));
        assert!(module_dir(root, "https://x/../../etc").starts_with(root.join("hostrix-modules")));
    }

    #[tokio::test]
    async fn submodules_are_written_at_their_pinned_commit() {
        let project = superproject();
        let cache = tempfile::tempdir().unwrap();
        let git = Git::new(cache.path().join("repos"));
        let dest = cache.path().join("build");

        let request = FetchRequest::commit(&project.url, &project.commit);
        let checkout = git.checkout("acme/app", request, &dest).await.unwrap();
        assert_eq!(checkout.commit, project.commit);
        assert_eq!(std::fs::read_to_string(dest.join("APP")).unwrap(), "app\n");
        assert_eq!(
            std::fs::read_to_string(dest.join("vendor/lib/LIB")).unwrap(),
            "lib\n",
            "the pinned commit, not the tip"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("vendor/lib/deep/DEEP")).unwrap(),
            "deep\n",
            "nested submodules too"
        );
        assert!(!dest.join("vendor/lib/.git").exists());
        assert!(
            cache
                .path()
                .join("repos/acme/app.git/hostrix-modules")
                .is_dir()
        );

        let repo = cache.path().join("repos/acme/app.git");
        let found = submodules(&repo, &project.commit, &project.url).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "vendor/lib");
        assert_eq!(found[0].commit, project.lib_commit);
    }

    #[tokio::test]
    async fn submodules_can_be_left_out() {
        let project = superproject();
        let cache = tempfile::tempdir().unwrap();
        let git = Git::new(cache.path().join("repos"));
        let dest = cache.path().join("build");

        let request = FetchRequest::commit(&project.url, &project.commit).without_submodules();
        git.checkout("acme/app", request, &dest).await.unwrap();
        assert!(dest.join("APP").exists());
        assert!(!dest.join("vendor/lib/LIB").exists());
    }

    #[test]
    fn dangerous_paths_are_refused() {
        use crate::submodules::check_path;
        for path in ["vendor/lib", "deep/a/b", "lib.git.d"] {
            check_path(path).unwrap();
        }
        for path in [
            "",
            ".git/hooks",
            "vendor/.GIT/x",
            "../outside",
            "a/../../b",
            "/etc",
            "./lib",
            "a\\..\\b",
        ] {
            let error = check_path(path).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{path}");
        }
    }
}

mod lfs {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use paquets::vitesse::{App, Request, Response};
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::lfs::{endpoint, pointer, pointers};

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn pointer_text(content: &[u8]) -> String {
        format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {}\n",
            sha256(content),
            content.len()
        )
    }

    #[test]
    fn pointers_are_recognized() {
        let text = pointer_text(b"hello");
        let found = pointer(text.as_bytes()).unwrap();
        assert_eq!(found.size, 5);
        assert_eq!(found.oid, sha256(b"hello"));
        assert!(pointer(b"just a file").is_none());
        assert!(pointer(b"version https://git-lfs.github.com/spec/v1\nsize 5\n").is_none());
        let bad_oid = "version https://git-lfs.github.com/spec/v1\noid sha256:xyz\nsize 5\n";
        assert!(pointer(bad_oid.as_bytes()).is_none());
        let big = format!("{text}{}", "x".repeat(2000));
        assert!(pointer(big.as_bytes()).is_none(), "pointers are small");
    }

    #[test]
    fn the_endpoint_follows_the_url_or_lfsconfig() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            endpoint("https://github.com/acme/shop.git", dir.path()).unwrap(),
            "https://github.com/acme/shop.git/info/lfs"
        );
        assert_eq!(
            endpoint("https://github.com/acme/shop", dir.path()).unwrap(),
            "https://github.com/acme/shop.git/info/lfs"
        );
        std::fs::write(
            dir.path().join(".lfsconfig"),
            "[lfs]\n\turl = https://lfs.example.com/x/\n",
        )
        .unwrap();
        assert_eq!(
            endpoint("https://github.com/acme/shop.git", dir.path()).unwrap(),
            "https://lfs.example.com/x"
        );
        std::fs::write(
            dir.path().join(".lfsconfig"),
            "[lfs]\n\turl = http://evil.example.com/\n",
        )
        .unwrap();
        let error = endpoint("https://github.com/acme/shop.git", dir.path()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    /// An LFS server holding `objects`, on a free port; what it was asked.
    async fn lfs_server(objects: Vec<(String, Vec<u8>)>) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let objects = Arc::new(objects);
        // Bound to port 0 at once (taking a free port and binding later
        // races with the other tests); the links learn the address after.
        let bound: Arc<std::sync::OnceLock<SocketAddr>> = Arc::default();
        let mut app = App::new();
        let seen = Arc::clone(&asked);
        let known = Arc::clone(&bound);
        app.post("/lfs/objects/batch", move |req: Request| {
            let seen = Arc::clone(&seen);
            let addr = *known.get().expect("bound before any request");
            async move {
                assert_eq!(req.header("accept"), Some("application/vnd.git-lfs+json"));
                let body: serde_json::Value =
                    serde_json::from_slice(&req.bytes().await.unwrap()).unwrap();
                let mut answers = Vec::new();
                for object in body["objects"].as_array().unwrap() {
                    let oid = object["oid"].as_str().unwrap().to_owned();
                    seen.lock().unwrap().push(oid.clone());
                    answers.push(if oid.starts_with("00") {
                        serde_json::json!({ "oid": oid, "error": { "code": 404, "message": "gone" } })
                    } else {
                        serde_json::json!({ "oid": oid, "size": object["size"], "actions": { "download": {
                            "href": format!("http://{addr}/objects/{oid}"),
                            "header": { "x-signed": "yes" }
                        } } })
                    });
                }
                Response::new()
                    .content_type("application/vnd.git-lfs+json")
                    .send(serde_json::to_vec(&serde_json::json!({ "objects": answers })).unwrap())
            }
        });
        app.get("/objects/:oid", move |req: Request| {
            let objects = Arc::clone(&objects);
            async move {
                if req.header("x-signed") != Some("yes") {
                    return Response::new().status(403);
                }
                let oid = req.param("oid").unwrap_or_default().to_owned();
                match objects.iter().find(|(o, _)| *o == oid) {
                    Some((_, content)) => Response::new().send(content.clone()),
                    None => Response::new().status(404),
                }
            }
        });
        let server = app
            .bind("127.0.0.1:0".parse::<SocketAddr>().unwrap())
            .await
            .unwrap();
        let addr = server.local_addr();
        bound.set(addr).unwrap();
        tokio::spawn(server.with_graceful_shutdown(std::future::pending::<()>()));
        (addr, asked)
    }

    #[tokio::test]
    async fn lfs_files_replace_their_pointers() {
        let model = b"a large model, pretend".to_vec();
        let (addr, asked) = lfs_server(vec![(sha256(&model), model.clone())]).await;
        let mut origin = origin();
        origin.commit(".lfsconfig", &format!("[lfs]\n\turl = http://{addr}/lfs\n"));
        std::fs::create_dir_all(origin.work.join("assets")).unwrap();
        origin.commit("assets/model.bin", &pointer_text(&model));
        origin.commit("copy.bin", &pointer_text(&model));

        let cache = tempfile::tempdir().unwrap();
        let git = Git::new(cache.path().join("repos"));
        let plain = cache.path().join("plain");
        git.checkout(
            "acme/shop",
            FetchRequest::branch(&origin.url, "main"),
            &plain,
        )
        .await
        .unwrap();
        assert_eq!(
            pointers(&plain).unwrap().len(),
            2,
            "without LFS the pointers stay"
        );

        let dest = cache.path().join("with-lfs");
        let request = FetchRequest::branch(&origin.url, "main").with_lfs();
        git.checkout("acme/shop", request, &dest).await.unwrap();
        assert_eq!(std::fs::read(dest.join("assets/model.bin")).unwrap(), model);
        assert_eq!(std::fs::read(dest.join("copy.bin")).unwrap(), model);
        assert_eq!(
            *asked.lock().unwrap(),
            [sha256(&model)],
            "one object, asked once"
        );
        assert!(pointers(&dest).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_file_that_does_not_match_its_pointer_is_refused() {
        let model = b"the real content".to_vec();
        let (addr, _) = lfs_server(vec![(sha256(&model), b"tampered content".to_vec())]).await;
        let mut origin = origin();
        origin.commit(".lfsconfig", &format!("[lfs]\n\turl = http://{addr}/lfs\n"));
        origin.commit("model.bin", &pointer_text(&model));

        let cache = tempfile::tempdir().unwrap();
        let git = Git::new(cache.path().join("repos"));
        let dest = cache.path().join("build");
        let request = FetchRequest::branch(&origin.url, "main").with_lfs();
        let error = git.checkout("acme/shop", request, &dest).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable, "{error}");
        assert!(pointer(&std::fs::read(dest.join("model.bin")).unwrap()).is_some());
        let leftovers: Vec<_> = std::fs::read_dir(&dest)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".hostrix-lfs"))
            .collect();
        assert!(leftovers.is_empty(), "no partial file left behind");
    }

    #[tokio::test]
    async fn a_missing_lfs_object_is_not_found() {
        let (addr, _) = lfs_server(Vec::new()).await;
        let mut origin = origin();
        origin.commit(".lfsconfig", &format!("[lfs]\n\turl = http://{addr}/lfs\n"));
        let text = format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:00{}\nsize 3\n",
            "a".repeat(62)
        );
        origin.commit("gone.bin", &text);

        let cache = tempfile::tempdir().unwrap();
        let git = Git::new(cache.path().join("repos"));
        let request = FetchRequest::branch(&origin.url, "main").with_lfs();
        let error = git
            .checkout("acme/shop", request, cache.path().join("build"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
    }
}

#[test]
fn a_file_is_read_without_a_checkout() {
    let mut origin = origin();
    let first = origin.commits[0].clone();
    let latest = origin.commit("hostrix.toml", "[run]\nport = 3000\n");
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);
    fetch(
        &repo,
        &FetchRequest::branch(&origin.url, "main").with_depth(0),
        &stop,
    )
    .unwrap();

    let text = read_file(&repo, &latest, "hostrix.toml", 1024)
        .unwrap()
        .unwrap();
    assert_eq!(text, b"[run]\nport = 3000\n");
    assert_eq!(
        read_file(&repo, &latest, "src/main.rs", 1024)
            .unwrap()
            .unwrap(),
        b"fn main() { /* 3 */ }\n"
    );
    assert_eq!(
        read_file(&repo, &first, "hostrix.toml", 1024).unwrap(),
        None
    );
    assert_eq!(
        read_file(&repo, &latest, "src", 1024).unwrap(),
        None,
        "a directory"
    );
    assert!(
        read_file(&repo, &latest, "hostrix.toml", 4).is_err(),
        "too large"
    );
}

#[test]
fn the_same_files_have_the_same_tree_whatever_the_commit() {
    let mut origin = origin();
    let first = origin.commit("CHANGING", "a\n");
    let second = origin.commit("CHANGING", "b\n");
    let back = origin.commit("CHANGING", "a\n");
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let stop = AtomicBool::new(false);
    fetch(
        &repo,
        &FetchRequest::branch(&origin.url, "main").with_depth(0),
        &stop,
    )
    .unwrap();
    let tree = |commit: &str| tree_of(&repo, commit).unwrap();
    assert_eq!(tree(&first), tree(&back));
    assert_ne!(tree(&first), tree(&second));
    assert_eq!(tree(&first).len(), 40);
    assert_eq!(
        tree(&first),
        git(&repo, &["rev-parse", &format!("{first}^{{tree}}")])
    );
    assert!(tree_of(&repo, &"0".repeat(40)).is_err());
}

#[test]
fn what_changed_in_the_folders_set_aside_is_left() {
    let mut origin = origin();
    origin.commit("api/main.py", "a\n");
    let first = origin.commit("apps/web/index.html", "a\n");
    let web = origin.commit("apps/web/index.html", "b\n");
    let new = origin.commit("apps/web/deep/style.css", "b\n");
    let shared = origin.commit("apps/shared.css", "b\n");
    let gone = {
        git(&origin.work, &["rm", "-q", "-r", "apps/web"]);
        git(&origin.work, &["commit", "-q", "-m", "no site"]);
        git(&origin.work, &["rev-parse", "HEAD"])
    };
    let api = origin.commit("api/main.py", "b\n");
    let cache = tempfile::tempdir().unwrap();
    let repo = cache.path().join("app.git");
    let whole = FetchRequest::branch(&origin.url, "main").with_depth(0);
    fetch(&repo, &whole, &AtomicBool::new(false)).unwrap();
    let web_aside = ["apps/web".to_owned()];
    let api_aside = ["api".to_owned()];
    for (before, after, but_web, but_api) in [
        (&first, &first, false, false),
        (&first, &web, false, true),
        (&first, &new, false, true),
        (&first, &shared, true, true),
        (&shared, &gone, false, true),
        (&gone, &api, true, false),
    ] {
        let one = differ(&repo, before, after, &web_aside).unwrap();
        let other = differ(&repo, before, after, &api_aside).unwrap();
        assert_eq!((one, other), (but_web, but_api), "{before} {after}");
    }
    assert!(differ(&repo, &first, &first, &[]).is_ok_and(|differ| !differ));
    assert!(differ(&repo, &"0".repeat(40), &first, &[]).is_err());
}
