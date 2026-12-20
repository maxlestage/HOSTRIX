//! Repositories to fetch from, for the tests of HOSTRIX (feature
//! `testing`). They are made with the `git` command.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// Runs `git` in `dir` with a fixed identity, answering its output.
pub fn git(dir: &Path, args: &[&str]) -> String {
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
pub struct Origin {
    _dir: tempfile::TempDir,
    /// The working copy the commits are made in.
    pub work: PathBuf,
    /// Where to fetch it: a `file://` URL.
    pub url: String,
    /// The commits of `main`, oldest first.
    pub commits: Vec<String>,
    /// The tip of `feature`.
    pub feature: String,
}

/// Makes an [`Origin`] in a temporary directory.
pub fn origin() -> Origin {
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
        work,
        url,
        commits,
        feature,
    }
}

impl Origin {
    /// Commits `content` as `file` on `main`, answering the new commit.
    pub fn commit(&mut self, file: &str, content: &str) -> String {
        std::fs::write(self.work.join(file), content).unwrap();
        git(&self.work, &["add", "."]);
        git(&self.work, &["commit", "-q", "-m", file]);
        let commit = git(&self.work, &["rev-parse", "HEAD"]);
        self.commits.push(commit.clone());
        commit
    }
}
