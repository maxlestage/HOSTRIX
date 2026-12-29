//! # Hostrix hostrix-repository
//!
//! The cache of repositories: each repository an application builds from
//! is kept on disk as a bare repository, so the next build only fetches
//! what changed.
//!
//! - [`RepositoryCache::checkout`] fetches and writes the code of a build,
//!   one fetch at a time per repository (two builds of the same repository
//!   wait for each other; builds of different repositories do not);
//! - a repository that cannot be opened any more (a crash in the middle of
//!   a fetch, a full disk) is dropped and fetched again, once;
//! - [`RepositoryCache::cleanup`] forgets the repositories no build has used
//!   for a while, then the least recently used ones while the cache is over
//!   its size. A repository being fetched is never removed.
//!
//! Private repositories are fetched with a token that [`Credentials`] hands
//! out per repository: with the GitHub App, a short-lived installation
//! token.
//!
//! The locks live in the process: one `hostrixd` owns the cache.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::model::Checkout;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::ErrorKind;
use hostrix_core::clock::{Clock, Timestamp};
use hostrix_core::secret::Secret;
use hostrix_git::{FetchRequest, Git, Seen};
use hostrix_github::GitHubApp;
use hostrix_manifest::Manifest;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

pub mod servers;

/// The file, inside a cached repository, holding when a build last used it.
pub const LAST_USED_FILE: &str = "hostrix-last-used";

/// The empty repository the others are looked at from.
const LOOK_DIR: &str = ".look";
/// How many repositories are fetched at once.
const FETCHES: usize = 4;
/// How long a server has to say what a repository has.
const LOOK_WITHIN: Duration = Duration::from_secs(30);

/// When to forget cached repositories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePolicy {
    /// A repository no build has used for this long is removed.
    pub keep_unused: Duration,
    /// Past this size, in bytes, the least recently used go first.
    pub max_bytes: u64,
}

impl Default for CachePolicy {
    fn default() -> Self {
        CachePolicy {
            keep_unused: Duration::from_secs(14 * 24 * 3600),
            max_bytes: 10 * 1024 * 1024 * 1024,
        }
    }
}

/// A repository in the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedRepository {
    /// `owner/name`.
    pub repository: String,
    /// Its size on disk, in bytes.
    pub bytes: u64,
    /// When a build last used it.
    pub last_used: Timestamp,
}

/// What a cleanup did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupReport {
    /// The repositories removed, as `owner/name`.
    pub removed: Vec<String>,
    /// The bytes given back.
    pub freed_bytes: u64,
    /// The repositories kept because a build was using them.
    pub busy: Vec<String>,
    /// What the cache holds now, in bytes.
    pub remaining_bytes: u64,
}

/// Hands out the token to fetch a repository with.
#[async_trait::async_trait]
pub trait Credentials: Send + Sync + std::fmt::Debug {
    /// The token for `repository` (`owner/name`), `None` to fetch without.
    async fn token_for(&self, repository: &str) -> HostrixResult<Option<Secret<String>>>;
}

/// The App's installation token, for the repositories where it is
/// installed.
#[async_trait::async_trait]
impl Credentials for GitHubApp {
    async fn token_for(&self, repository: &str) -> HostrixResult<Option<Secret<String>>> {
        self.clone_token(repository).await
    }
}

type Locks = Mutex<HashMap<String, Arc<AsyncMutex<()>>>>;

/// The repositories kept on disk, under one directory.
#[derive(Debug, Clone)]
pub struct RepositoryCache {
    git: Git,
    root: PathBuf,
    clock: Arc<dyn Clock>,
    locks: Arc<Locks>,
    credentials: Option<Arc<dyn Credentials>>,
    /// Each fetch holds what it receives in memory: only so many at once.
    fetches: Arc<Semaphore>,
}

impl RepositoryCache {
    /// A cache under `root` (created when needed).
    pub fn new(root: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        let root = root.into();
        RepositoryCache {
            git: Git::new(&root),
            root,
            clock,
            locks: Arc::default(),
            credentials: None,
            fetches: Arc::new(Semaphore::new(FETCHES)),
        }
    }

    /// Waits for its turn to fetch.
    async fn turn(&self) -> HostrixResult<OwnedSemaphorePermit> {
        let turn = Arc::clone(&self.fetches).acquire_owned().await;
        turn.map_err(|_| HostrixError::other("the fetches are closed"))
    }

    /// The same cache, fetching as anybody does: only what is public.
    pub fn as_anybody(&self) -> Self {
        RepositoryCache {
            credentials: None,
            ..self.clone()
        }
    }

    /// The same cache, fetching with the tokens of `credentials` when a
    /// request brings none.
    pub fn with_credentials(mut self, credentials: Arc<dyn Credentials>) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Where the repositories are.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn lock_of(&self, repository: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        // Forget the locks nobody holds or waits for.
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(locks.entry(repository.to_owned()).or_default())
    }

    /// Waits for the lock of `repository`: while it is held, nothing else
    /// fetches into it or removes it.
    pub async fn lock(&self, repository: &str) -> HostrixResult<OwnedMutexGuard<()>> {
        self.git.repo_dir(repository)?;
        Ok(self.lock_of(repository).lock_owned().await)
    }

    fn try_lock(&self, repository: &str) -> Option<OwnedMutexGuard<()>> {
        self.lock_of(repository).try_lock_owned().ok()
    }

    /// Fetches `request` for `repository` and writes its code into `dest`
    /// (missing or empty).
    pub async fn checkout(
        &self,
        repository: &str,
        request: FetchRequest,
        dest: impl Into<PathBuf>,
    ) -> HostrixResult<Checkout> {
        let dest = dest.into();
        let repo_dir = self.git.repo_dir(repository)?;
        let mut request = request;
        if request.token.is_none()
            && let Some(credentials) = &self.credentials
        {
            request.token = credentials.token_for(repository).await?;
        }
        outside(repository, &mut request).await?;
        let _guard = self.lock(repository).await?;
        let _turn = self.turn().await?;
        let checkout = match self.git.checkout(repository, request.clone(), &dest).await {
            Err(error)
                if error.kind() == ErrorKind::Unavailable
                    && repo_dir.exists()
                    && !hostrix_git::opens(&repo_dir) =>
            {
                // The cached copy is broken: drop it and fetch again from
                // nothing, once.
                tracing::warn!(%repository, %error, "fetching again from an empty repository");
                remove_dir(&repo_dir).await?;
                clear(&dest).await?;
                self.git.checkout(repository, request, &dest).await?
            }
            other => other?,
        };
        self.mark_used(&repo_dir).await?;
        Ok(checkout)
    }

    /// Fetches the tip of `branch` of `repository` (at `url`) into its
    /// cache, and answers its commit.
    pub async fn tip(&self, repository: &str, url: &str, branch: &str) -> HostrixResult<String> {
        self.fetch(repository, FetchRequest::branch(url, branch))
            .await
    }

    /// Fetches `request` for `repository` into its cache, and answers its
    /// commit.
    pub async fn fetch(
        &self,
        repository: &str,
        mut request: FetchRequest,
    ) -> HostrixResult<String> {
        let repo_dir = self.git.repo_dir(repository)?;
        if let Some(credentials) = &self.credentials {
            request.token = credentials.token_for(repository).await?;
        }
        outside(repository, &mut request).await?;
        let _guard = self.lock(repository).await?;
        let turn = self.turn().await?;
        let fetched = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            hostrix_git::fetch(
                &repo_dir,
                &request,
                &std::sync::atomic::AtomicBool::new(false),
            )
        })
        .await
        .map_err(|e| HostrixError::other(format!("the git task failed: {e}")))??;
        Ok(fetched.commit)
    }

    /// What `read` finds in the cache of `repository`, fetched before.
    async fn cached<T: Send + 'static>(
        &self,
        repository: &str,
        read: impl FnOnce(PathBuf) -> HostrixResult<T> + Send + 'static,
    ) -> HostrixResult<T> {
        let repo_dir = self.git.repo_dir(repository)?;
        let _guard = self.lock(repository).await?;
        if !repo_dir.exists() {
            return Err(HostrixError::not_found("cached repository", repository));
        }
        tokio::task::spawn_blocking(move || read(repo_dir))
            .await
            .map_err(|e| HostrixError::other(format!("reading the repository failed: {e}")))?
    }

    /// The `hostrix.toml` of `commit`, fetched before into the cache of
    /// `repository`, for the application in `folder`: that of the folder, else
    /// that of the root unless it is about another; `None` when there is none.
    pub async fn manifest(
        &self,
        repository: &str,
        commit: &str,
        folder: Option<&str>,
    ) -> HostrixResult<Option<Manifest>> {
        let commit = commit.to_owned();
        let tidy = |folder: &str| match folder.trim_start_matches("./").trim_matches('/') {
            "" | "." => None,
            folder => Some(folder.to_owned()),
        };
        let folder = folder.map(tidy);
        self.cached(repository, move |repo_dir| {
            let read = |path: &str| {
                hostrix_git::read_file(&repo_dir, &commit, path, hostrix_manifest::MAX_BYTES)?
                    .map(|bytes| Manifest::from_bytes(&bytes))
                    .transpose()
            };
            let root = hostrix_manifest::FILE_NAME;
            let whole = read(root)?;
            let said = (whole.as_ref())
                .and_then(|manifest| manifest.app.root.as_deref())
                .map(tidy);
            let asked = folder.clone().or(said.clone()).flatten();
            if let Some(asked) = asked
                && let Some(own) = read(&format!("{asked}/{root}"))?
            {
                return Ok(Some(own));
            }
            let another = folder.is_some() && said.is_some() && folder != said;
            Ok(whole.filter(|_| !another))
        })
        .await
    }

    /// Whether the commits `before` and `after` of `repository`, fetched
    /// before, have different files elsewhere than in the folders `aside`.
    pub async fn differ(
        &self,
        repository: &str,
        before: &str,
        after: &str,
        aside: Vec<String>,
    ) -> HostrixResult<bool> {
        let (before, after) = (before.to_owned(), after.to_owned());
        self.cached(repository, move |repo_dir| {
            hostrix_git::differ(&repo_dir, &before, &after, &aside)
        })
        .await
    }

    async fn mark_used(&self, repo_dir: &Path) -> HostrixResult<()> {
        let at = self.clock.now().to_rfc3339();
        tokio::fs::write(repo_dir.join(LAST_USED_FILE), at).await?;
        Ok(())
    }

    /// The branches of `repository`, at `url`, and the one it shows first:
    /// asked now, nothing is fetched.
    pub async fn look(&self, repository: &str, url: &str) -> HostrixResult<Seen> {
        hostrix_core::repository::check(repository)?;
        let mut request = FetchRequest::branch(url, "main");
        if let Some(credentials) = &self.credentials {
            request.token = credentials.token_for(repository).await?;
        }
        outside(repository, &mut request).await?;
        let dir = self.root.join(LOOK_DIR);
        // One at a time makes it; then they only read it.
        let _guard = match dir.join("HEAD").exists() {
            true => None,
            false => Some(self.lock_of(LOOK_DIR).lock_owned().await),
        };
        let looking = tokio::task::spawn_blocking(move || hostrix_git::look(&dir, &request));
        match tokio::time::timeout(LOOK_WITHIN, looking).await {
            Ok(seen) => {
                seen.map_err(|e| HostrixError::other(format!("the git task failed: {e}")))?
            }
            Err(_) => Err(HostrixError::Unavailable(format!(
                "{repository} does not answer"
            ))),
        }
    }

    /// Every repository in the cache, the least recently used first.
    pub async fn list(&self) -> HostrixResult<Vec<CachedRepository>> {
        let root = self.root.clone();
        let mut found = tokio::task::spawn_blocking(move || scan(&root))
            .await
            .map_err(|e| HostrixError::other(format!("the cache scan failed: {e}")))??;
        found.sort_by(|a, b| (a.last_used, &a.repository).cmp(&(b.last_used, &b.repository)));
        Ok(found)
    }

    /// Removes `repository` from the cache, waiting for a build using it.
    /// Answers whether it was there.
    pub async fn remove(&self, repository: &str) -> HostrixResult<bool> {
        let repo_dir = self.git.repo_dir(repository)?;
        let _guard = self.lock(repository).await?;
        if !repo_dir.exists() {
            return Ok(false);
        }
        remove_dir(&repo_dir).await?;
        remove_empty_parent(&repo_dir).await;
        tracing::info!(%repository, "removed from the cache");
        Ok(true)
    }

    /// Forgets what `policy` says to forget.
    pub async fn cleanup(&self, policy: CachePolicy) -> HostrixResult<CleanupReport> {
        let now = self.clock.now();
        let keep = chrono::Duration::from_std(policy.keep_unused)
            .map_err(|_| HostrixError::invalid("keep_unused is too long"))?;
        let cached = self.list().await?;
        let mut total: u64 = cached.iter().map(|r| r.bytes).sum();
        let mut report = CleanupReport::default();
        // Least recently used first: the stale ones, then as many as needed
        // to fit the size.
        for repository in cached {
            let stale = now - repository.last_used > keep;
            if !stale && total <= policy.max_bytes {
                continue;
            }
            let Some(_guard) = self.try_lock(&repository.repository) else {
                report.busy.push(repository.repository);
                continue;
            };
            let repo_dir = self.git.repo_dir(&repository.repository)?;
            remove_dir(&repo_dir).await?;
            remove_empty_parent(&repo_dir).await;
            total = total.saturating_sub(repository.bytes);
            report.freed_bytes += repository.bytes;
            report.removed.push(repository.repository);
        }
        report.remaining_bytes = total;
        tracing::info!(
            removed = report.removed.len(),
            freed_bytes = report.freed_bytes,
            remaining_bytes = report.remaining_bytes,
            "repository cache cleaned"
        );
        Ok(report)
    }
}

/// Prepares `request` for a repository that is not on GitHub: anybody may
/// name one, so that its server is on the Internet, and sends nowhere else.
async fn outside(repository: &str, request: &mut FetchRequest) -> HostrixResult<()> {
    let Some(host) = hostrix_core::repository::host(repository) else {
        return Ok(());
    };
    request.redirects = false;
    // A copy of it on this server, in the tests.
    if !request.url.starts_with("http") {
        return Ok(());
    }
    let found = tokio::net::lookup_host((host, 443)).await;
    let mut found = found
        .map_err(|_| HostrixError::Unavailable(format!("{host} is not found")))?
        .peekable();
    if found.peek().is_none() || !found.all(|at| hostrix_core::net::public(at.ip())) {
        return Err(HostrixError::invalid(format!(
            "{host} is not a server on the Internet"
        )));
    }
    Ok(())
}

async fn remove_dir(dir: &Path) -> HostrixResult<()> {
    match tokio::fs::remove_dir_all(dir).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Empties `dir`, keeping it.
async fn clear(dir: &Path) -> HostrixResult<()> {
    if dir.exists() {
        remove_dir(dir).await?;
        tokio::fs::create_dir_all(dir).await?;
    }
    Ok(())
}

/// Removes the owner's directory once its last repository is gone.
async fn remove_empty_parent(repo_dir: &Path) {
    if let Some(owner) = repo_dir.parent() {
        // Fails, as it should, while the directory still holds something.
        let _ = tokio::fs::remove_dir(owner).await;
    }
}

/// Finds `owner/name.git` directories under `root`.
fn scan(root: &Path) -> HostrixResult<Vec<CachedRepository>> {
    let mut found = Vec::new();
    let owners = match std::fs::read_dir(root) {
        Ok(owners) => owners,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(e) => return Err(e.into()),
    };
    for owner in owners {
        let owner = owner?;
        if !owner.file_type()?.is_dir() {
            continue;
        }
        for repo in std::fs::read_dir(owner.path())? {
            let repo = repo?;
            let first = owner.file_name().to_string_lossy().into_owned();
            let name = repo.file_name().to_string_lossy().into_owned();
            let Some(repository) = Git::of_dir(&first, &name) else {
                continue;
            };
            if !repo.file_type()?.is_dir() {
                continue;
            }
            let path = repo.path();
            found.push(CachedRepository {
                repository,
                bytes: size_of(&path)?,
                last_used: last_used(&path)?,
            });
        }
    }
    Ok(found)
}

/// When a build last used the repository at `dir`: the marker, else when
/// the directory last changed.
fn last_used(dir: &Path) -> HostrixResult<Timestamp> {
    if let Ok(text) = std::fs::read_to_string(dir.join(LAST_USED_FILE))
        && let Ok(at) = chrono::DateTime::parse_from_rfc3339(text.trim())
    {
        return Ok(at.to_utc());
    }
    Ok(std::fs::metadata(dir)?.modified()?.into())
}

/// The size of the files under `dir`, links not followed.
fn size_of(dir: &Path) -> HostrixResult<u64> {
    let mut total = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata()?.len();
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests;
