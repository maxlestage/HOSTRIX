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
use hostrix_dependency::RuntimeRequest;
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
        | Stack::Rythme
        | Stack::Static
        | Stack::Docker
        | Stack::Wasm => &[],
    }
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

fn copy_tree(from: &Path, to: &Path) -> HostrixResult<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

impl BuildCache {
    /// A cache under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        BuildCache { root: root.into() }
    }

    fn scope(&self, app: AppId, stack: Stack) -> PathBuf {
        self.root
            .join(app.to_string())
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

    /// Puts the saved compiler caches of `app` into `project`, where it
    /// has none; answers the folders restored.
    pub fn restore(
        &self,
        app: AppId,
        stack: Stack,
        project: &Path,
    ) -> HostrixResult<Vec<&'static str>> {
        let scope = self.scope(app, stack);
        let mut restored = Vec::new();
        for dir in incremental_dirs(stack) {
            let saved = scope.join(dir);
            let target = project.join(dir);
            if saved.is_dir() && !target.exists() {
                copy_tree(&saved, &target)?;
                restored.push(*dir);
            }
        }
        Ok(restored)
    }

    /// Saves the compiler caches of `project` for the next build of `app`,
    /// each replacing the one before; answers the folders saved.
    pub fn save(
        &self,
        app: AppId,
        stack: Stack,
        project: &Path,
    ) -> HostrixResult<Vec<&'static str>> {
        let scope = self.scope(app, stack);
        let mut saved = Vec::new();
        for dir in incremental_dirs(stack) {
            let source = project.join(dir);
            if !source.is_dir() {
                continue;
            }
            let target = scope.join(dir);
            let partial = scope.join(format!(".{}.partial", dir.replace('/', "_")));
            if partial.exists() {
                std::fs::remove_dir_all(&partial)?;
            }
            copy_tree(&source, &partial)?;
            if target.exists() {
                std::fs::remove_dir_all(&target)?;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&partial, &target)?;
            saved.push(*dir);
        }
        Ok(saved)
    }
}

/// Restores the compiler caches before the build.
pub(crate) struct RestoreIncremental {
    pub(crate) cache: Option<BuildCache>,
    pub(crate) app: AppId,
    pub(crate) stack: Stack,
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
        let (app, stack, dir) = (self.app, self.stack, ctx.dir.clone());
        let restored = tokio::task::spawn_blocking(move || cache.restore(app, stack, &dir))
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
    pub(crate) app: AppId,
    pub(crate) stack: Stack,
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
        let (app, stack, dir) = (self.app, self.stack, ctx.dir.clone());
        let saved = tokio::task::spawn_blocking(move || cache.save(app, stack, &dir))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??;
        if saved.is_empty() {
            return Ok(StepOutcome::Skipped("nothing to keep".into()));
        }
        ctx.log.line(&format!("   saved {}", saved.join(", ")));
        Ok(StepOutcome::Done)
    }
}
