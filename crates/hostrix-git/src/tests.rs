use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use hostrix_core::ErrorKind;

use super::*;

/// Runs `git` in `dir` with a fixed identity, answering its output.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A repository with three commits on `main` and one on `feature`.
struct Origin {
    _dir: tempfile::TempDir,
    url: String,
    commits: Vec<String>,
    feature: String,
}

fn origin() -> Origin {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    git(&work, &["init", "-q"]);
    let mut commits = Vec::new();
    for n in 1..=3 {
        std::fs::write(work.join("README.md"), format!("version {n}\n")).unwrap();
        std::fs::create_dir_all(work.join("src")).unwrap();
        std::fs::write(
            work.join("src/main.rs"),
            format!("fn main() {{ /* {n} */ }}\n"),
        )
        .unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", &format!("commit {n}")]);
        commits.push(git(&work, &["rev-parse", "HEAD"]));
    }
    git(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("FEATURE"), "yes\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "feature"]);
    let feature = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["checkout", "-q", "main"]);
    let url = format!("file://{}", work.display());
    Origin {
        _dir: dir,
        url,
        commits,
        feature,
    }
}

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
