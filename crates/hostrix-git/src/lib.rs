//! # Hostrix hostrix-git
//!
//! Fetching the code to build, in pure Rust with `gix`: no `git` binary is
//! needed on the server.
//!
//! - [`fetch`] brings a branch, or one precise commit, into a bare
//!   repository kept on disk, with an adjustable depth (`1` by default
//!   for builds: only the commit itself, not its history);
//! - [`checkout`] writes the files of a commit into an empty directory,
//!   without any `.git` inside: what the build sees is the code alone;
//! - [`Git`] does both from async code, on the blocking thread pool, and
//!   answers a [`Checkout`].
//!
//! Private repositories are read with a token (an installation token of
//! the GitHub App), given as HTTP credentials and never written to disk.
//! The repository is opened isolated: neither the user's git
//! configuration nor credential helpers of the machine are consulted.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use gix::remote::Direction;
use gix::remote::fetch::{Shallow, Tags};
use hostrix_contracts::model::Checkout;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::Secret;
use tokio::sync::Semaphore;

/// The user name GitHub expects with an installation token.
pub const TOKEN_USER: &str = "x-access-token";

/// What stands for a `/` in the name of a directory: no repository has one.
const DEEPER: &str = "+";

/// What to fetch.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    /// Where the repository is: `https://…`, or `file://…` in tests.
    pub url: String,
    /// The branch to follow. Without a commit, its tip is fetched.
    pub branch: Option<String>,
    /// One precise commit (its full hash). It wins over the branch tip.
    pub commit: Option<String>,
    /// How many commits of history to fetch; `None` for all of it.
    pub depth: Option<NonZeroU32>,
    /// A token for private repositories, sent as HTTP credentials.
    pub token: Option<Secret<String>>,
    /// Whether the submodules are fetched and written too (yes by default).
    pub submodules: bool,
    /// Whether Git LFS files are downloaded in place of their pointers
    /// (no by default).
    pub lfs: bool,
    /// Whether the server may send elsewhere (yes by default).
    pub redirects: bool,
}

impl FetchRequest {
    /// The tip of `branch`, one commit deep.
    pub fn branch(url: impl Into<String>, branch: impl Into<String>) -> Self {
        FetchRequest {
            url: url.into(),
            branch: Some(branch.into()),
            commit: None,
            depth: NonZeroU32::new(1),
            token: None,
            submodules: true,
            lfs: false,
            redirects: true,
        }
    }

    /// One precise commit, one commit deep.
    pub fn commit(url: impl Into<String>, commit: impl Into<String>) -> Self {
        FetchRequest {
            url: url.into(),
            branch: None,
            commit: Some(commit.into()),
            depth: NonZeroU32::new(1),
            token: None,
            submodules: true,
            lfs: false,
            redirects: true,
        }
    }

    /// The same request, remembering the branch the commit belongs to.
    pub fn on_branch(mut self, branch: impl Into<String>) -> Self {
        self.branch = Some(branch.into());
        self
    }

    /// The same request with `depth` commits of history (`0`: all of it).
    pub fn with_depth(mut self, depth: u32) -> Self {
        self.depth = NonZeroU32::new(depth);
        self
    }

    /// The same request, leaving the submodules out.
    pub fn without_submodules(mut self) -> Self {
        self.submodules = false;
        self
    }

    /// The same request, downloading the Git LFS files.
    pub fn with_lfs(mut self) -> Self {
        self.lfs = true;
        self
    }

    /// The same request, authenticated with `token`.
    pub fn with_token(mut self, token: Secret<String>) -> Self {
        self.token = Some(token);
        self
    }

    /// Checks the request before anything touches the network.
    pub fn validate(&self) -> HostrixResult<()> {
        if self.url.trim().is_empty() {
            return Err(HostrixError::invalid("the repository URL is empty"));
        }
        gix::url::parse(gix::bstr::BStr::new(self.url.as_str()))
            .map_err(|e| HostrixError::invalid(format!("the repository URL is not valid: {e}")))?;
        match (&self.branch, &self.commit) {
            (None, None) => {
                return Err(HostrixError::invalid("give a branch or a commit to fetch"));
            }
            (Some(branch), _) => check_branch(branch)?,
            _ => {}
        }
        if let Some(commit) = &self.commit {
            check_commit(commit)?;
        }
        Ok(())
    }
}

/// What a fetch brought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The full hash of the commit to build.
    pub commit: String,
    /// The branch, when one was asked for.
    pub branch: Option<String>,
}

fn check_branch(branch: &str) -> HostrixResult<()> {
    let refused = branch.is_empty()
        || branch.starts_with('-')
        || branch.starts_with("refs/")
        || gix::refs::FullName::try_from(format!("refs/heads/{branch}")).is_err();
    if refused {
        Err(HostrixError::invalid(format!(
            "{branch:?} is not a valid branch name"
        )))
    } else {
        Ok(())
    }
}

pub(crate) fn check_commit(commit: &str) -> HostrixResult<()> {
    let hex = commit
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if hex && (commit.len() == 40 || commit.len() == 64) {
        Ok(())
    } else {
        Err(HostrixError::invalid(format!(
            "{commit:?} is not a full commit hash (40 lowercase hexadecimal characters)"
        )))
    }
}

/// `what`, with why: what `e` says, then what made it.
pub(crate) fn failed(what: &str, e: impl std::error::Error) -> HostrixError {
    let mut why = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let cause_says = cause.to_string();
        if !why.contains(&cause_says) {
            why = format!("{why}: {cause_says}");
        }
        source = cause.source();
    }
    HostrixError::Unavailable(format!("{what}: {why}"))
}

/// Opens the bare repository at `dir`, creating it if needed.
fn open_or_init(dir: &Path) -> HostrixResult<gix::Repository> {
    let options = gix::open::Options::isolated();
    if dir.join("HEAD").exists() {
        gix::open_opts(dir, options).map_err(|e| failed("cannot open the repository", e))
    } else {
        std::fs::create_dir_all(dir)?;
        gix::ThreadSafeRepository::init_opts(
            dir,
            gix::create::Kind::Bare,
            gix::create::Options::default(),
            options,
        )
        .map(Into::into)
        .map_err(|e| failed("cannot create the repository", e))
    }
}

/// Whether the repository at `repo_dir` exists and opens: a copy left
/// broken by a crash does not.
pub fn opens(repo_dir: &Path) -> bool {
    repo_dir.join("HEAD").is_file()
        && gix::open_opts(repo_dir, gix::open::Options::isolated()).is_ok()
}

/// The local reference a fetched branch is kept under.
fn tracking_ref(branch: &str) -> String {
    format!("refs/remotes/origin/{branch}")
}

/// The id of the tree of `commit` in the repository at `repo_dir`: two
/// commits with the same files have the same tree.
pub fn tree_of(repo_dir: &Path, commit: &str) -> HostrixResult<String> {
    check_commit(commit)?;
    let repo = gix::open_opts(repo_dir, gix::open::Options::isolated())
        .map_err(|e| failed("cannot open the repository", e))?;
    let id = gix::ObjectId::from_hex(commit.as_bytes())
        .map_err(|_| HostrixError::invalid(format!("{commit:?} is not a commit hash")))?;
    let tree = repo
        .find_commit(id)
        .map_err(|_| HostrixError::not_found("commit", commit))?
        .tree_id()
        .map_err(|e| failed("cannot read the commit", e))?;
    Ok(tree.to_string())
}

/// Whether the commits `before` and `after` of the repository at `repo_dir`
/// have different files elsewhere than in the folders `aside`.
pub fn differ(repo_dir: &Path, before: &str, after: &str, aside: &[String]) -> HostrixResult<bool> {
    let repo = gix::open_opts(repo_dir, gix::open::Options::isolated())
        .map_err(|e| failed("cannot open the repository", e))?;
    let tree = |commit: &str| -> HostrixResult<gix::ObjectId> {
        gix::ObjectId::from_hex(tree_of(repo_dir, commit)?.as_bytes())
            .map_err(|e| failed("cannot read the commit", e))
    };
    let entries = |id: gix::ObjectId| -> HostrixResult<Entries> {
        let tree = repo
            .find_tree(id)
            .map_err(|e| failed("cannot read a folder", e))?;
        tree.iter()
            .map(|entry| {
                let entry = entry.map_err(|e| failed("cannot read a folder", e))?;
                let mode = entry.mode();
                let name = entry.filename().to_string();
                Ok((name, (mode.value(), mode.is_tree(), entry.object_id())))
            })
            .collect()
    };
    let mut left = vec![(String::new(), tree(before)?, tree(after)?)];
    while let Some((folder, before, after)) = left.pop() {
        if before == after {
            continue;
        }
        let (mut old, new) = (entries(before)?, entries(after)?);
        for (name, now) in new {
            let path = format!("{folder}{name}");
            let was = old.remove(&name);
            if was == Some(now) || aside.contains(&path) {
                continue;
            }
            let inside = format!("{path}/");
            match was {
                // One of those set aside may be all that changed in it.
                Some(was) if was.1 && now.1 && aside.iter().any(|a| a.starts_with(&inside)) => {
                    left.push((inside, was.2, now.2));
                }
                _ => return Ok(true),
            }
        }
        if (old.keys()).any(|name| !aside.contains(&format!("{folder}{name}"))) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The names of a folder: their mode, whether each is a folder, their object.
type Entries = std::collections::BTreeMap<String, (u16, bool, gix::ObjectId)>;

/// Makes `repo` follow no redirection.
fn stays(repo: &mut gix::Repository) -> HostrixResult<()> {
    repo.config_snapshot_mut()
        .set_raw_value("http.followRedirects", "false")
        .map(drop)
        .map_err(|e| failed("cannot set the repository up", e))
}

/// The repository at `url`, whose references `specs` are asked for.
fn remote<'r>(
    repo: &'r gix::Repository,
    url: &str,
    specs: &[String],
) -> HostrixResult<gix::Remote<'r>> {
    repo.remote_at(url)
        .map_err(|e| HostrixError::invalid(format!("the repository URL is not valid: {e}")))?
        .with_fetch_tags(Tags::None)
        .with_refspecs(specs.iter().map(String::as_str), Direction::Fetch)
        .map_err(|e| failed("invalid refspec", e))
}

/// What a server that asks who fetches is answered: `token`, or nobody.
fn credentials(
    token: Option<Secret<String>>,
) -> impl FnMut(
    gix::credentials::helper::Action,
) -> Result<Option<gix::credentials::protocol::Outcome>, gix::error::Error> {
    move |action| match action {
        gix::credentials::helper::Action::Get(context) => {
            Ok(token
                .as_ref()
                .map(|token| gix::credentials::protocol::Outcome {
                    credentials: gix::sec::identity::Credentials::UsernamePassword {
                        username: user_of(context.host.as_deref()).to_owned(),
                        password: token.expose().clone(),
                        oauth_refresh_token: None,
                    },
                    next: context.into(),
                }))
        }
        _ => Ok(None),
    }
}

/// The user name `host` expects with a token; most take any.
fn user_of(host: Option<&str>) -> &'static str {
    match host {
        Some("bitbucket.org") => "x-token-auth",
        _ => TOKEN_USER,
    }
}

/// Why the references of a repository cannot be read. A server that wants to
/// know who asks says no more: it is private, or not there.
fn unread(error: impl std::error::Error) -> HostrixError {
    let error = failed("cannot list the references of the repository", error);
    let text = error.to_string();
    if text.contains("credential") || text.contains("HTTP status 401") {
        return HostrixError::not_found("repository", "it is private, or not there");
    }
    error
}

/// What a repository has, seen without fetching it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// The branch it shows first; `None` when it is empty.
    pub default_branch: Option<String>,
    /// Its branches, by name, and the commit each is at.
    pub branches: std::collections::BTreeMap<String, String>,
}

/// Looks at the repository of `request`, whatever branch it names, from the
/// empty repository at `repo_dir` (created when missing): nothing is fetched.
pub fn look(repo_dir: &Path, request: &FetchRequest) -> HostrixResult<Seen> {
    let mut repo = open_or_init(repo_dir)?;
    if !request.redirects {
        stays(&mut repo)?;
    }
    let specs = [
        "HEAD:refs/hostrix/look/HEAD".to_owned(),
        "+refs/heads/*:refs/hostrix/look/heads/*".to_owned(),
    ];
    let remote = remote(&repo, &request.url, &specs)?;
    let (found, _) = remote
        .connect(Direction::Fetch)
        .map_err(|e| failed("cannot reach the repository", e))?
        .with_credentials(credentials(request.token.clone()))
        .ref_map(gix::progress::Discard, Default::default())
        .map_err(unread)?;
    let mut seen = Seen {
        default_branch: None,
        branches: std::collections::BTreeMap::new(),
    };
    let branch = |name: &gix::bstr::BString| {
        let name = name.to_string();
        name.strip_prefix("refs/heads/").map(str::to_owned)
    };
    for reference in found.remote_refs {
        use gix::protocol::handshake::Ref;
        match reference {
            Ref::Symbolic {
                full_ref_name,
                target,
                ..
            } if full_ref_name == "HEAD" => seen.default_branch = branch(&target),
            Ref::Direct {
                full_ref_name,
                object,
            }
            | Ref::Symbolic {
                full_ref_name,
                object,
                ..
            } => {
                if let Some(name) = branch(&full_ref_name) {
                    seen.branches.insert(name, object.to_string());
                }
            }
            _ => {}
        }
    }
    Ok(seen)
}

/// Fetches what `request` asks for into the bare repository at
/// `repo_dir` (created when missing), and answers the commit to build.
///
/// A commit asked for by hash is fetched by hash: servers such as
/// GitHub allow it, so a build of an old commit does not need the whole
/// history. Fetching again into the same directory reuses what is there.
pub fn fetch(
    repo_dir: &Path,
    request: &FetchRequest,
    interrupt: &AtomicBool,
) -> HostrixResult<Fetched> {
    request.validate()?;
    let mut repo = open_or_init(repo_dir)?;
    if !request.redirects {
        stays(&mut repo)?;
    }

    let mut specs = Vec::new();
    if let Some(branch) = &request.branch {
        specs.push(format!("+refs/heads/{branch}:{}", tracking_ref(branch)));
    }
    if let Some(commit) = &request.commit {
        specs.push(format!("{commit}:refs/hostrix/commits/{commit}"));
    }
    let remote = remote(&repo, &request.url, &specs)?;
    let connection = remote
        .connect(Direction::Fetch)
        .map_err(|e| failed("cannot reach the repository", e))?
        .with_credentials(credentials(request.token.clone()));

    let mut fetch = connection
        .prepare_fetch(gix::progress::Discard, Default::default())
        .map_err(unread)?;
    if let Some(branch) = &request.branch {
        let wanted = format!("refs/heads/{branch}");
        let advertised = fetch.ref_map().mappings.iter().any(|m| {
            m.remote
                .as_name()
                .is_some_and(|name| name == wanted.as_str())
        });
        if !advertised {
            return Err(HostrixError::not_found("branch", branch));
        }
    }
    if let Some(depth) = request.depth {
        fetch = fetch.with_shallow(Shallow::DepthAtRemote(depth));
    }
    within(repo_dir, interrupt, |interrupt| {
        fetch
            .receive(gix::progress::Discard, interrupt)
            .map_err(|e| failed("the fetch failed", e))
    })?;

    let commit = match (&request.commit, &request.branch) {
        (Some(commit), _) => commit.clone(),
        (None, Some(branch)) => {
            let mut reference = repo
                .find_reference(tracking_ref(branch).as_str())
                .map_err(|_| HostrixError::not_found("branch", branch))?;
            reference
                .peel_to_id()
                .map_err(|e| failed("cannot read the branch", e))?
                .to_string()
        }
        (None, None) => unreachable!("checked by validate"),
    };
    let id = gix::ObjectId::from_hex(commit.as_bytes())
        .map_err(|_| HostrixError::invalid(format!("{commit:?} is not a commit hash")))?;
    repo.find_commit(id)
        .map_err(|_| HostrixError::not_found("commit", &commit))?;
    tracing::debug!(url = %request.url, %commit, "fetched");
    Ok(Fetched {
        commit,
        branch: request.branch.clone(),
    })
}

/// The most one fetch may bring, in bytes, and for how long.
const FETCHED: u64 = 4 << 30;
const FETCH_WITHIN: Duration = Duration::from_secs(30 * 60);

/// Does `fetching` into `repo_dir`, interrupted when `interrupt` says so, or
/// when what it brings passes any reason.
fn within<T>(
    repo_dir: &Path,
    interrupt: &AtomicBool,
    fetching: impl FnOnce(&AtomicBool) -> HostrixResult<T>,
) -> HostrixResult<T> {
    let stop = AtomicBool::new(false);
    let (done, over) = std::sync::mpsc::channel::<()>();
    let before = hostrix_core::tree::size(repo_dir);
    let began = Instant::now();
    std::thread::scope(|scope| {
        let stop = &stop;
        let watching = scope.spawn(move || {
            let mut looks = 0u32;
            loop {
                match over.recv_timeout(Duration::from_millis(200)) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => return None,
                }
                looks += 1;
                let why = if interrupt.load(Ordering::Relaxed) {
                    "it was interrupted".to_owned()
                } else if began.elapsed() > FETCH_WITHIN {
                    format!("it takes more than {} minutes", FETCH_WITHIN.as_secs() / 60)
                } else if looks.is_multiple_of(5)
                    && hostrix_core::tree::size(repo_dir).saturating_sub(before) > FETCHED
                {
                    format!("it brings more than {} GiB", FETCHED >> 30)
                } else {
                    continue;
                };
                stop.store(true, Ordering::Relaxed);
                return Some(why);
            }
        });
        let fetched = fetching(stop);
        drop(done);
        match (fetched, watching.join().ok().flatten()) {
            (Err(_), Some(why)) => Err(HostrixError::invalid(format!(
                "the repository is not fetched: {why}"
            ))),
            (fetched, _) => fetched,
        }
    })
}

/// What a checkout may still write, its submodules included: a few kilobytes
/// of a repository can say billions of files.
#[derive(Debug, Clone)]
pub struct Budget {
    files: u64,
    bytes: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Budget::of(500_000, 8 << 30)
    }
}

impl Budget {
    /// So many files and folders, and so many bytes.
    pub fn of(files: u64, bytes: u64) -> Self {
        Budget { files, bytes }
    }

    /// Counts the folder `tree` of `repo`, before any of it is written.
    fn count(&mut self, repo: &gix::Repository, tree: gix::ObjectId) -> HostrixResult<()> {
        fn unreadable(e: impl std::fmt::Display) -> HostrixError {
            HostrixError::invalid(format!("cannot read the tree: {e}"))
        }
        let mut folders = vec![tree];
        while let Some(folder) = folders.pop() {
            let folder = repo.find_tree(folder).map_err(unreadable)?;
            for entry in folder.iter() {
                let entry = entry.map_err(unreadable)?;
                self.files = self.files.checked_sub(1).ok_or_else(|| {
                    HostrixError::invalid("the repository has too many files to be deployed")
                })?;
                let mode = entry.mode();
                if mode.is_tree() {
                    folders.push(entry.object_id());
                } else if !mode.is_commit() {
                    let header = repo.find_header(entry.object_id()).map_err(unreadable)?;
                    self.bytes = self.bytes.checked_sub(header.size()).ok_or_else(|| {
                        HostrixError::invalid("the files of the repository are too large")
                    })?;
                }
            }
        }
        Ok(())
    }
}

/// Writes the files of `commit`, already in the repository at
/// `repo_dir`, into `dest`, which must be missing or empty. No `.git` is
/// written. Answers how many files were written.
pub fn checkout(
    repo_dir: &Path,
    commit: &str,
    dest: &Path,
    interrupt: &AtomicBool,
) -> HostrixResult<usize> {
    checkout_within(repo_dir, commit, dest, interrupt, &mut Budget::default())
}

/// The same as [`checkout`], refused before anything is written when it does
/// not fit in `budget`.
pub fn checkout_within(
    repo_dir: &Path,
    commit: &str,
    dest: &Path,
    interrupt: &AtomicBool,
    budget: &mut Budget,
) -> HostrixResult<usize> {
    check_commit(commit)?;
    if dest.exists() && std::fs::read_dir(dest)?.next().is_some() {
        return Err(HostrixError::Conflict(format!(
            "{} is not empty",
            dest.display()
        )));
    }
    std::fs::create_dir_all(dest)?;
    let repo = gix::open_opts(repo_dir, gix::open::Options::isolated())
        .map_err(|e| failed("cannot open the repository", e))?;
    let id = gix::ObjectId::from_hex(commit.as_bytes())
        .map_err(|_| HostrixError::invalid(format!("{commit:?} is not a commit hash")))?;
    let tree = repo
        .find_commit(id)
        .map_err(|_| HostrixError::not_found("commit", commit))?
        .tree_id()
        .map_err(|e| failed("cannot read the commit", e))?;
    budget.count(&repo, tree.detach())?;
    let mut index = repo
        .index_from_tree(&tree)
        .map_err(|e| failed("cannot read the tree", e))?;
    let mut options = repo
        .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)
        .map_err(|e| failed("cannot prepare the checkout", e))?;
    options.destination_is_initially_empty = true;
    let objects = repo
        .objects
        .clone()
        .into_arc()
        .map_err(|e| failed("cannot share the object database", e))?;
    let outcome = gix::worktree::state::checkout(
        &mut index,
        dest,
        objects,
        &gix::progress::Discard,
        &gix::progress::Discard,
        interrupt,
        options,
    )
    .map_err(|e| failed("the checkout failed", e))?;
    if interrupt.load(Ordering::Relaxed) {
        return Err(HostrixError::Cancelled(
            "the checkout was interrupted".into(),
        ));
    }
    if let Some(error) = outcome.errors.first() {
        return Err(failed(
            &format!("cannot write {}", error.path),
            &error.error,
        ));
    }
    if let Some(collision) = outcome.collisions.first() {
        return Err(HostrixError::Conflict(format!(
            "{} collides with another file",
            collision.path
        )));
    }
    Ok(outcome.files_updated)
}

/// Reads the file at `path` (relative, `/` separated) in `commit`, already
/// in the repository at `repo_dir`, without writing anything; `None` when
/// the commit has no such plain file (a link is not followed).
pub fn read_file(
    repo_dir: &Path,
    commit: &str,
    path: &str,
    max_bytes: usize,
) -> HostrixResult<Option<Vec<u8>>> {
    check_commit(commit)?;
    let repo = gix::open_opts(repo_dir, gix::open::Options::isolated())
        .map_err(|e| failed("cannot open the repository", e))?;
    let id = gix::ObjectId::from_hex(commit.as_bytes())
        .map_err(|_| HostrixError::invalid(format!("{commit:?} is not a commit hash")))?;
    let tree = repo
        .find_commit(id)
        .map_err(|_| HostrixError::not_found("commit", commit))?
        .tree()
        .map_err(|e| failed("cannot read the commit", e))?;
    let Some(entry) = tree
        .lookup_entry_by_path(path)
        .map_err(|e| failed("cannot read the tree", e))?
    else {
        return Ok(None);
    };
    if !entry.mode().is_blob() {
        return Ok(None);
    }
    let object = entry
        .object()
        .map_err(|e| failed(&format!("cannot read {path}"), e))?;
    if object.data.len() > max_bytes {
        return Err(HostrixError::invalid(format!(
            "{path} is larger than {max_bytes} bytes"
        )));
    }
    Ok(Some(object.data.clone()))
}

/// Checkouts at once: each holds buffers of its own, and a hundred pushes may
/// come together. The next ones wait for their turn.
const AT_ONCE: usize = 16;

/// Fetching and checking out from async code.
#[derive(Debug, Clone)]
pub struct Git {
    repos: PathBuf,
    turns: Arc<Semaphore>,
    /// How long one may take, all of it.
    most: Duration,
}

impl Git {
    /// Repositories are kept under `repos`, one directory per repository.
    pub fn new(repos: impl Into<PathBuf>) -> Self {
        Git {
            repos: repos.into(),
            turns: Arc::new(Semaphore::new(AT_ONCE)),
            most: 2 * FETCH_WITHIN,
        }
    }

    /// The directory holding `repository`: `owner/name` on GitHub, or its
    /// address elsewhere, in the folder of its server.
    pub fn repo_dir(&self, repository: &str) -> HostrixResult<PathBuf> {
        hostrix_core::repository::check(repository)?;
        let (first, rest) = repository.split_once('/').unwrap_or((repository, ""));
        let name = rest.replace('/', DEEPER);
        Ok(self.repos.join(first).join(format!("{name}.git")))
    }

    /// The repository whose directory is `name`, in the folder `first`.
    pub fn of_dir(first: &str, name: &str) -> Option<String> {
        let name = name.strip_suffix(".git")?.replace(DEEPER, "/");
        Some(format!("{first}/{name}"))
    }

    /// Fetches `request` for `repository` and writes its files into
    /// `dest`.
    pub async fn checkout(
        &self,
        repository: &str,
        request: FetchRequest,
        dest: impl Into<PathBuf>,
    ) -> HostrixResult<Checkout> {
        let repo_dir = self.repo_dir(repository)?;
        let dest = dest.into();
        let repository = repository.to_owned();
        let (url, token, lfs) = (request.url.clone(), request.token.clone(), request.lfs);
        let turn = Arc::clone(&self.turns)
            .acquire_owned()
            .await
            .map_err(|e| HostrixError::other(e.to_string()))?;
        // Held to its end, even when nobody waits for it any more; but not for
        // ever: a server that gives its references one by one is not
        // interrupted, and would keep every other checkout waiting.
        let turn = Arc::new(std::sync::Mutex::new(Some(turn)));
        let interrupt = Arc::new(AtomicBool::new(false));
        let (held, stopped) = (Arc::downgrade(&turn), Arc::clone(&interrupt));
        let most = self.most;
        tokio::spawn(async move {
            tokio::time::sleep(most).await;
            if let Some(turn) = held.upgrade() {
                stopped.store(true, std::sync::atomic::Ordering::Relaxed);
                let mut turn = turn.lock().unwrap_or_else(|held| held.into_inner());
                drop(turn.take());
            }
        });
        let checkout = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let interrupt = interrupt.as_ref();
            let fetched = fetch(&repo_dir, &request, interrupt)?;
            let files = if request.submodules {
                submodules::checkout_recursive(
                    &repo_dir,
                    &request,
                    &fetched.commit,
                    &dest,
                    interrupt,
                )?
            } else {
                checkout(&repo_dir, &fetched.commit, &dest, interrupt)?
            };
            let tree = tree_of(&repo_dir, &fetched.commit)?;
            tracing::info!(%repository, commit = %fetched.commit, files, "checked out");
            HostrixResult::Ok(Checkout {
                path: dest,
                repository,
                commit: fetched.commit,
                branch: fetched.branch,
                tree,
            })
        })
        .await
        .map_err(|e| HostrixError::other(format!("the git task failed: {e}")))??;
        if lfs {
            let client = reqwest::Client::builder()
                .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|e| HostrixError::other(format!("cannot make the HTTP client: {e}")))?;
            let files = lfs::download(&client, &url, token.as_ref(), &checkout.path).await?;
            tracing::info!(repository = %checkout.repository, files, "LFS files downloaded");
        }
        Ok(checkout)
    }
}

pub mod lfs;
pub mod submodules;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(test)]
mod tests;
