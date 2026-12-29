//! The dependency cache shared by builds, on two levels:
//!
//! 1. **Download caches** of the tools (`npm_config_cache`, `CARGO_HOME`,
//!    `PIP_CACHE_DIR`, `GOMODCACHE`, `GRADLE_USER_HOME`…): the tools store
//!    packages by their own checksums, so every build of every
//!    application shares them; [`DependencyCache::env`] gives the
//!    variables pointing at them.
//! 2. **Installed dependencies** (`node_modules`, `.python`, `vendor`,
//!    `target`), saved after a build under the fingerprint of the
//!    lockfiles, the runtime version and the platform, and restored into
//!    the next build whose fingerprint is the same: an unchanged lockfile
//!    installs nothing.
//!
//! Snapshots are written beside their place and renamed into it, so a
//! half written one is never restored; the least recently used go first
//! once the cache is over its size.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_core::tree;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A package manager whose work can be cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ecosystem {
    /// npm.
    Npm,
    /// pnpm.
    Pnpm,
    /// Yarn.
    Yarn,
    /// Bun.
    Bun,
    /// Cargo.
    Cargo,
    /// pip.
    Pip,
    /// uv.
    Uv,
    /// Poetry.
    Poetry,
    /// Pipenv.
    Pipenv,
    /// Go modules.
    Go,
    /// Composer.
    Composer,
    /// Bundler.
    Bundler,
    /// Maven.
    Maven,
    /// Gradle.
    Gradle,
    /// NuGet (.NET).
    Nuget,
}

/// Every ecosystem, in the order they are looked for.
pub const ECOSYSTEMS: [Ecosystem; 15] = [
    Ecosystem::Pnpm,
    Ecosystem::Yarn,
    Ecosystem::Bun,
    Ecosystem::Npm,
    Ecosystem::Cargo,
    Ecosystem::Uv,
    Ecosystem::Poetry,
    Ecosystem::Pipenv,
    Ecosystem::Pip,
    Ecosystem::Go,
    Ecosystem::Composer,
    Ecosystem::Bundler,
    Ecosystem::Maven,
    Ecosystem::Gradle,
    Ecosystem::Nuget,
];

impl Ecosystem {
    /// Its name, used for directories.
    pub const fn name(self) -> &'static str {
        match self {
            Ecosystem::Npm => "npm",
            Ecosystem::Pnpm => "pnpm",
            Ecosystem::Yarn => "yarn",
            Ecosystem::Bun => "bun",
            Ecosystem::Cargo => "cargo",
            Ecosystem::Pip => "pip",
            Ecosystem::Uv => "uv",
            Ecosystem::Poetry => "poetry",
            Ecosystem::Pipenv => "pipenv",
            Ecosystem::Go => "go",
            Ecosystem::Composer => "composer",
            Ecosystem::Bundler => "bundler",
            Ecosystem::Maven => "maven",
            Ecosystem::Gradle => "gradle",
            Ecosystem::Nuget => "nuget",
        }
    }

    /// The files whose content decides what is installed.
    pub const fn lockfiles(self) -> &'static [&'static str] {
        match self {
            Ecosystem::Npm => &["package-lock.json", "npm-shrinkwrap.json"],
            Ecosystem::Pnpm => &["pnpm-lock.yaml"],
            Ecosystem::Yarn => &["yarn.lock"],
            Ecosystem::Bun => &["bun.lock", "bun.lockb"],
            Ecosystem::Cargo => &["Cargo.lock"],
            Ecosystem::Pip => &["requirements.txt"],
            Ecosystem::Uv => &["uv.lock"],
            Ecosystem::Poetry => &["poetry.lock"],
            Ecosystem::Pipenv => &["Pipfile.lock"],
            Ecosystem::Go => &["go.sum"],
            Ecosystem::Composer => &["composer.lock"],
            Ecosystem::Bundler => &["Gemfile.lock"],
            Ecosystem::Maven => &["pom.xml"],
            Ecosystem::Gradle => &[
                "gradle.lockfile",
                "build.gradle.kts",
                "build.gradle",
                "settings.gradle.kts",
                "settings.gradle",
            ],
            Ecosystem::Nuget => &["packages.lock.json"],
        }
    }

    /// The directory of the project the dependencies are installed into,
    /// when it is worth keeping.
    pub const fn installed_dir(self) -> Option<&'static str> {
        match self {
            Ecosystem::Npm | Ecosystem::Pnpm | Ecosystem::Yarn | Ecosystem::Bun => {
                Some("node_modules")
            }
            Ecosystem::Uv | Ecosystem::Poetry | Ecosystem::Pipenv => {
                Some(hostrix_core::programs::PYTHON)
            }
            Ecosystem::Composer => Some("vendor"),
            Ecosystem::Bundler => Some("vendor/bundle"),
            Ecosystem::Cargo => Some("target"),
            Ecosystem::Pip
            | Ecosystem::Go
            | Ecosystem::Maven
            | Ecosystem::Gradle
            | Ecosystem::Nuget => None,
        }
    }

    /// The variables pointing the tool at its download cache in
    /// `dir`.
    fn cache_variables(self, dir: &Path) -> Vec<(&'static str, PathBuf)> {
        match self {
            Ecosystem::Npm => vec![("npm_config_cache", dir.to_path_buf())],
            Ecosystem::Pnpm => vec![
                ("npm_config_store_dir", dir.join("store")),
                // pnpm itself, and Yarn below, come from npm.
                ("npm_config_cache", dir.join("npm")),
            ],
            Ecosystem::Yarn => vec![
                ("YARN_CACHE_FOLDER", dir.to_path_buf()),
                ("npm_config_cache", dir.join("npm")),
            ],
            Ecosystem::Bun => vec![("BUN_INSTALL_CACHE_DIR", dir.to_path_buf())],
            Ecosystem::Cargo => vec![("CARGO_HOME", dir.to_path_buf())],
            Ecosystem::Pip => vec![("PIP_CACHE_DIR", dir.to_path_buf())],
            Ecosystem::Uv => vec![("UV_CACHE_DIR", dir.to_path_buf())],
            Ecosystem::Poetry => vec![("POETRY_CACHE_DIR", dir.to_path_buf())],
            Ecosystem::Pipenv => vec![("PIPENV_CACHE_DIR", dir.to_path_buf())],
            Ecosystem::Go => vec![
                ("GOMODCACHE", dir.join("mod")),
                ("GOCACHE", dir.join("build")),
            ],
            Ecosystem::Composer => vec![("COMPOSER_CACHE_DIR", dir.to_path_buf())],
            Ecosystem::Bundler => vec![("BUNDLE_USER_CACHE", dir.to_path_buf())],
            Ecosystem::Maven => vec![(
                "MAVEN_OPTS",
                PathBuf::from(format!("-Dmaven.repo.local={}", dir.display())),
            )],
            Ecosystem::Gradle => vec![("GRADLE_USER_HOME", dir.to_path_buf())],
            Ecosystem::Nuget => vec![("NUGET_PACKAGES", dir.to_path_buf())],
        }
    }

    /// The ecosystems of the project in `dir`: one JavaScript package
    /// manager at most (its lockfile decides), and the others whose
    /// files are there.
    pub fn detect(dir: &Path) -> Vec<Ecosystem> {
        let has = |name: &str| dir.join(name).is_file();
        let mut found = Vec::new();
        let javascript = [
            Ecosystem::Pnpm,
            Ecosystem::Yarn,
            Ecosystem::Bun,
            Ecosystem::Npm,
        ]
        .into_iter()
        .find(|e| e.lockfiles().iter().any(|f| has(f)))
        .or_else(|| has("package.json").then_some(Ecosystem::Npm));
        found.extend(javascript);
        let python = [
            Ecosystem::Uv,
            Ecosystem::Poetry,
            Ecosystem::Pipenv,
            Ecosystem::Pip,
        ]
        .into_iter()
        .find(|e| e.lockfiles().iter().any(|f| has(f)));
        if has("Cargo.toml") {
            found.push(Ecosystem::Cargo);
        }
        found.extend(python);
        for (ecosystem, marker) in [
            (Ecosystem::Go, "go.mod"),
            (Ecosystem::Composer, "composer.json"),
            (Ecosystem::Bundler, "Gemfile"),
            (Ecosystem::Maven, "pom.xml"),
        ] {
            if has(marker) {
                found.push(ecosystem);
            }
        }
        if has("build.gradle") || has("build.gradle.kts") {
            found.push(Ecosystem::Gradle);
        }
        if has("packages.lock.json") || dotnet_projects(dir) {
            found.push(Ecosystem::Nuget);
        }
        found
    }
}

/// Whether `dir` holds a .NET project file.
fn dotnet_projects(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.ends_with(".csproj") || name.ends_with(".fsproj")
        })
}

/// What a cleanup did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheCleanup {
    /// The snapshots removed, as `ecosystem/key`.
    pub removed: Vec<String>,
    /// The bytes given back.
    pub freed_bytes: u64,
    /// What the snapshots hold now.
    pub remaining_bytes: u64,
}

/// Whose caches a build uses. What a build leaves there is run by the next
/// one: an application never sees those of another, nor what ships those of
/// its previews, whose code nobody has accepted yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheOwner {
    app: AppId,
    preview: Option<String>,
}

impl From<AppId> for CacheOwner {
    fn from(app: AppId) -> Self {
        CacheOwner { app, preview: None }
    }
}

impl CacheOwner {
    /// The preview `name` of `app`.
    pub fn preview(app: AppId, name: impl Into<String>) -> Self {
        CacheOwner {
            app,
            preview: Some(name.into()),
        }
    }

    /// Its folder under `root`.
    pub fn folder(&self, root: &Path) -> PathBuf {
        let mut safe = String::from("main");
        if let Some(name) = &self.preview {
            safe = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            safe.insert_str(0, "of-");
        }
        root.join(self.app.to_string()).join(safe)
    }

    /// All that goes with it under `root`.
    pub fn all_in(&self, root: &Path) -> PathBuf {
        match self.preview {
            Some(_) => self.folder(root),
            None => root.join(self.app.to_string()),
        }
    }
}

/// The caches under one directory, those of each [`CacheOwner`] in a folder
/// of its own: `tools/<ecosystem>` for the downloads,
/// `snapshots/<ecosystem>/<key>` for installed dependencies.
#[derive(Debug, Clone)]
pub struct DependencyCache {
    root: PathBuf,
    most: Option<u64>,
}

/// The marker of a complete snapshot, and of the downloads of an owner; its
/// date is the last use. Never where a build may write.
const USED: &str = ".hostrix-used";

/// For how long the downloads used last may be those of a build that runs.
const STILL_BUILDING: Duration = Duration::from_secs(6 * 3600);

impl DependencyCache {
    /// A cache under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DependencyCache {
            root: root.into(),
            most: None,
        }
    }

    /// The same, the downloads of an owner starting again from nothing once
    /// they hold more than `bytes`.
    pub fn with_downloads(mut self, bytes: u64) -> Self {
        self.most = Some(bytes);
        self
    }

    /// Where the downloads of `owner` are.
    pub fn downloads(&self, owner: &CacheOwner) -> PathBuf {
        owner.folder(&self.root).join("tools")
    }

    /// The variables giving `ecosystems` the download caches of `owner`
    /// (created when missing).
    pub fn env(
        &self,
        owner: &CacheOwner,
        ecosystems: &[Ecosystem],
    ) -> HostrixResult<BTreeMap<String, String>> {
        let tools = self.downloads(owner);
        if self.most.is_some_and(|most| tree::size(&tools) > most) {
            tree::remove(&tools)?;
        }
        std::fs::create_dir_all(&tools)?;
        std::fs::write(owner.folder(&self.root).join(USED), "")?;
        let mut env = BTreeMap::new();
        for ecosystem in ecosystems {
            let dir = tree::place(&tools, ecosystem.name())?;
            std::fs::create_dir_all(&dir)?;
            for (name, value) in ecosystem.cache_variables(&dir) {
                env.insert(name.to_owned(), value.display().to_string());
            }
        }
        Ok(env)
    }

    /// The fingerprint of what `ecosystem` installs in the project at
    /// `dir`: its lockfiles, the runtime version and the platform. `None`
    /// without a lockfile (nothing pins what would be installed).
    pub fn key(
        &self,
        dir: &Path,
        ecosystem: Ecosystem,
        runtime: &str,
    ) -> HostrixResult<Option<String>> {
        let mut hasher = Sha256::new();
        let mut any = false;
        for name in ecosystem.lockfiles() {
            let path = dir.join(name);
            if path.is_file() {
                any = true;
                hasher.update(name.as_bytes());
                hasher.update([0]);
                hasher.update(std::fs::read(path)?);
                hasher.update([0]);
            }
        }
        if !any {
            return Ok(None);
        }
        hasher.update(runtime.as_bytes());
        hasher.update([0]);
        hasher.update(std::env::consts::OS.as_bytes());
        hasher.update(std::env::consts::ARCH.as_bytes());
        let hex: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Some(hex[..32].to_owned()))
    }

    fn snapshot(
        &self,
        owner: &CacheOwner,
        ecosystem: Ecosystem,
        key: &str,
    ) -> HostrixResult<PathBuf> {
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HostrixError::invalid(format!("{key:?} is not a cache key")));
        }
        let snapshots = owner.folder(&self.root).join("snapshots");
        Ok(snapshots.join(ecosystem.name()).join(key))
    }

    /// Puts the saved dependencies of `key` into the project at `dir`
    /// (replacing what is there); answers whether there were any.
    pub async fn restore(
        &self,
        owner: &CacheOwner,
        ecosystem: Ecosystem,
        key: &str,
        dir: &Path,
    ) -> HostrixResult<bool> {
        let Some(installed) = ecosystem.installed_dir() else {
            return Ok(false);
        };
        let snapshot = self.snapshot(owner, ecosystem, key)?;
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || -> HostrixResult<bool> {
            if !snapshot.join(USED).is_file() {
                return Ok(false);
            }
            let target = tree::place(&dir, installed)?;
            if target.exists() {
                tree::remove(&target)?;
            }
            tree::copy(&snapshot.join("files"), &target)?;
            std::fs::write(snapshot.join(USED), "")?;
            Ok(true)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the restore failed: {e}")))?
    }

    /// Saves the dependencies installed in the project at `dir` under
    /// `key`; answers whether anything was saved (not when the key is
    /// already there, nor when nothing was installed).
    pub async fn save(
        &self,
        owner: &CacheOwner,
        ecosystem: Ecosystem,
        key: &str,
        dir: &Path,
    ) -> HostrixResult<bool> {
        let Some(installed) = ecosystem.installed_dir() else {
            return Ok(false);
        };
        let snapshot = self.snapshot(owner, ecosystem, key)?;
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || -> HostrixResult<bool> {
            if snapshot.join(USED).is_file() {
                return Ok(false);
            }
            let source = tree::inside(&dir, installed)?;
            let Some(source) = source.filter(|source| source.is_dir()) else {
                return Ok(false);
            };
            let parent = snapshot
                .parent()
                .ok_or_else(|| HostrixError::other("no parent"))?;
            std::fs::create_dir_all(parent)?;
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let name = snapshot
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let partial = parent.join(format!(".{name}.{nanos}.partial"));
            if partial.exists() {
                tree::remove(&partial)?;
            }
            let written = tree::copy(&source, &partial.join("files"))
                .map_err(HostrixError::from)
                .and_then(|()| Ok(std::fs::write(partial.join(USED), "")?));
            if let Err(error) = written {
                let _ = tree::remove(&partial);
                return Err(error);
            }
            if snapshot.exists() {
                tree::remove(&snapshot)?;
            }
            std::fs::rename(&partial, &snapshot)?;
            Ok(true)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the save failed: {e}")))?
    }

    /// Removes what was used the longest ago, of every application, until the
    /// caches hold at most `max_bytes`. The downloads of a build that may
    /// still run stay.
    pub async fn cleanup(&self, max_bytes: u64) -> HostrixResult<CacheCleanup> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || -> HostrixResult<CacheCleanup> {
            let mut kept = Vec::new();
            for app in folders(&root) {
                for owner in folders(&app) {
                    let used = |marker: &Path| std::fs::metadata(marker).and_then(|m| m.modified());
                    let name = |path: &Path| {
                        let path = path.strip_prefix(&root).unwrap_or(path);
                        path.display().to_string()
                    };
                    let tools = owner.join("tools");
                    if let Ok(at) = used(&owner.join(USED)) {
                        let busy = at.elapsed().is_ok_and(|age| age < STILL_BUILDING);
                        kept.push((at, name(&tools), tree::size(&tools), tools, busy));
                    }
                    for ecosystem in folders(&owner.join("snapshots")) {
                        for snapshot in folders(&ecosystem) {
                            if let Ok(at) = used(&snapshot.join(USED)) {
                                let size = tree::size(&snapshot);
                                kept.push((at, name(&snapshot), size, snapshot, false));
                            }
                        }
                    }
                }
            }
            kept.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut total: u64 = kept.iter().map(|k| k.2).sum();
            let mut report = CacheCleanup::default();
            for (_, name, bytes, path, busy) in kept {
                if total <= max_bytes {
                    break;
                }
                if busy || bytes == 0 {
                    continue;
                }
                tree::remove(&path)?;
                total -= bytes;
                report.freed_bytes += bytes;
                report.removed.push(name);
            }
            report.remaining_bytes = total;
            Ok(report)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the cleanup failed: {e}")))?
    }

    /// Forgets the caches of `owner`; those of its previews too, when it is
    /// the application itself.
    pub fn forget(&self, owner: &CacheOwner) -> HostrixResult<()> {
        Ok(tree::remove(&owner.all_in(&self.root))?)
    }
}

/// The folders in `dir`, links left out.
fn folders(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}
