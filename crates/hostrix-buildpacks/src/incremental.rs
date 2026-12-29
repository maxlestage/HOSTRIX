//! The incremental build cache, per application.
//!
//! - **Compiler caches** (`target/`, `.next/cache`, `.gradle/`, `obj/`…)
//!   are saved after every good build and put back before the next one,
//!   even when the lockfile changed: the compiler then redoes only what
//!   changed. A folder the project already has is never overwritten.
//! - **Unchanged sources**: [`source_key`] fingerprints the sources, the
//!   plan and the runtimes; [`BuildCache::lookup`] finds the build that
//!   already made an artifact from the same fingerprint, so the build can
//!   be skipped altogether.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use hostrix_build::{Step, StepContext, StepOutcome};
use hostrix_contracts::model::Stack;
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId};
use hostrix_dependency::{CacheOwner, RuntimeRequest};
use hostrix_manifest::Plan;
use sha2::{Digest, Sha256};

/// The folders a stack's compiler or bundler keeps its work in.
pub fn incremental_dirs(stack: Stack) -> &'static [&'static str] {
    match stack {
        Stack::Rust => &["target"],
        Stack::Node => &[
            ".next/cache",
            "node_modules/.cache",
            ".nuxt",
            ".astro",
            ".parcel-cache",
            ".turbo",
        ],
        Stack::Java => &[".gradle", "build", "target"],
        Stack::Dotnet => &["obj"],
        Stack::Ruby => &["tmp/cache"],
        Stack::Go
        | Stack::Python
        | Stack::Php
        | Stack::Elixir
        | Stack::Rythme
        | Stack::Static
        | Stack::Docker
        | Stack::Wasm => &[],
    }
}

/// The folders kept of a project of `stack`; those of `member` too, when it is
/// one of a workspace built from its root.
fn kept(stack: Stack, member: Option<&str>) -> Vec<String> {
    let dirs = incremental_dirs(stack);
    let own = member
        .into_iter()
        .flat_map(|member| dirs.iter().map(move |dir| format!("{member}/{dir}")));
    dirs.iter()
        .map(|dir| (*dir).to_owned())
        .chain(own)
        .collect()
}

/// The fingerprint of what a build would make: the files of the checkout
/// (before anything is installed in it), the plan, and the runtimes asked
/// for.
pub fn source_key(
    checkout: &Path,
    plan: &Plan,
    requests: &[RuntimeRequest],
) -> HostrixResult<String> {
    let mut hasher = Sha256::new();
    hasher.update(hostrix_artifacts::digest(checkout)?.as_bytes());
    let plan = serde_json::to_vec(plan).map_err(|e| HostrixError::other(e.to_string()))?;
    hasher.update(&plan);
    for request in requests {
        hasher.update(format!("{}={}", request.runtime, request.requirement).as_bytes());
        hasher.update([0]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The incremental cache, under one folder.
#[derive(Debug, Clone)]
pub struct BuildCache {
    root: PathBuf,
}

impl BuildCache {
    /// A cache under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        BuildCache { root: root.into() }
    }

    fn scope(&self, owner: &CacheOwner, stack: Stack) -> PathBuf {
        owner
            .folder(&self.root)
            .join(format!("{stack:?}").to_ascii_lowercase())
    }

    fn sources(&self, app: AppId) -> PathBuf {
        self.root.join(app.to_string()).join("sources")
    }

    /// The build of `app` that already made an artifact from `key`.
    pub fn lookup(&self, app: AppId, key: &str) -> Option<BuildId> {
        if !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        std::fs::read_to_string(self.sources(app).join(key))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// Remembers that `build` of `app` made its artifact from `key`.
    pub fn remember(&self, app: AppId, key: &str, build: BuildId) -> HostrixResult<()> {
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HostrixError::invalid(format!(
                "{key:?} is not a source key"
            )));
        }
        let dir = self.sources(app);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(key), build.to_string())?;
        Ok(())
    }

    /// Forgets the builds of `app` whose artifacts are gone.
    pub fn forget(&self, app: AppId, removed: &[BuildId]) -> HostrixResult<usize> {
        let mut forgotten = 0;
        for entry in std::fs::read_dir(self.sources(app))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
        {
            let build = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|t| t.trim().parse::<BuildId>().ok());
            if build.is_some_and(|b| removed.contains(&b)) {
                std::fs::remove_file(entry.path())?;
                forgotten += 1;
            }
        }
        Ok(forgotten)
    }

    /// Forgets all that is kept for `owner`; for its previews too, when it is
    /// the application itself.
    pub fn forget_all(&self, owner: &CacheOwner) -> HostrixResult<()> {
        Ok(hostrix_core::tree::remove(&owner.all_in(&self.root))?)
    }

    /// Puts the saved compiler caches of `owner` into `project`, where it
    /// has none; answers the folders restored.
    pub fn restore(
        &self,
        owner: &CacheOwner,
        stack: Stack,
        member: Option<&str>,
        project: &Path,
    ) -> HostrixResult<Vec<String>> {
        let scope = self.scope(owner, stack);
        let mut restored = Vec::new();
        for dir in kept(stack, member) {
            let saved = scope.join(&dir);
            if !saved.is_dir() {
                continue;
            }
            let target = hostrix_core::tree::place(project, &dir)?;
            if !target.exists() {
                hostrix_core::tree::copy(&saved, &target)?;
                restored.push(dir);
            }
        }
        Ok(restored)
    }

    /// Saves the compiler caches of `project` for the next build of `owner`,
    /// each replacing the one before; answers the folders saved.
    pub fn save(
        &self,
        owner: &CacheOwner,
        stack: Stack,
        member: Option<&str>,
        project: &Path,
    ) -> HostrixResult<Vec<String>> {
        let scope = self.scope(owner, stack);
        let mut saved = Vec::new();
        for dir in kept(stack, member) {
            let source = hostrix_core::tree::inside(project, &dir)?;
            let Some(source) = source.filter(|source| source.is_dir()) else {
                continue;
            };
            let target = scope.join(&dir);
            let partial = scope.join(format!(".{}.partial", dir.replace('/', "_")));
            if partial.exists() {
                hostrix_core::tree::remove(&partial)?;
            }
            hostrix_core::tree::copy(&source, &partial)?;
            if target.exists() {
                hostrix_core::tree::remove(&target)?;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&partial, &target)?;
            saved.push(dir);
        }
        Ok(saved)
    }
}

/// Restores the compiler caches before the build.
pub(crate) struct RestoreIncremental {
    pub(crate) cache: Option<BuildCache>,
    pub(crate) owner: CacheOwner,
    pub(crate) stack: Stack,
    pub(crate) member: Option<String>,
}

#[async_trait]
impl Step for RestoreIncremental {
    fn name(&self) -> &str {
        "restore the build cache"
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        let Some(cache) = self.cache.clone() else {
            return Ok(StepOutcome::Skipped("no build cache".into()));
        };
        if incremental_dirs(self.stack).is_empty() {
            return Ok(StepOutcome::Skipped(
                "nothing to keep for this language".into(),
            ));
        }
        let (owner, stack, dir) = (self.owner.clone(), self.stack, ctx.dir.clone());
        let member = self.member.clone();
        let restored = tokio::task::spawn_blocking(move || {
            cache.restore(&owner, stack, member.as_deref(), &dir)
        })
        .await
        .map_err(|e| HostrixError::other(e.to_string()))??;
        if restored.is_empty() {
            return Ok(StepOutcome::Skipped("no build cache yet".into()));
        }
        ctx.log
            .line(&format!("   restored {}", restored.join(", ")));
        Ok(StepOutcome::Done)
    }
}

/// Saves the compiler caches after the build.
pub(crate) struct SaveIncremental {
    pub(crate) cache: Option<BuildCache>,
    pub(crate) owner: CacheOwner,
    pub(crate) stack: Stack,
    pub(crate) member: Option<String>,
}

#[async_trait]
impl Step for SaveIncremental {
    fn name(&self) -> &str {
        "save the build cache"
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        let Some(cache) = self.cache.clone() else {
            return Ok(StepOutcome::Skipped("no build cache".into()));
        };
        let (owner, stack, dir) = (self.owner.clone(), self.stack, ctx.dir.clone());
        let member = self.member.clone();
        let saved =
            tokio::task::spawn_blocking(move || cache.save(&owner, stack, member.as_deref(), &dir))
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??;
        if saved.is_empty() {
            return Ok(StepOutcome::Skipped("nothing to keep".into()));
        }
        ctx.log.line(&format!("   saved {}", saved.join(", ")));
        Ok(StepOutcome::Done)
    }
}
