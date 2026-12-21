//! The dependency cache shared by builds, on two levels:
//!
//! 1. **Download caches** of the tools (`npm_config_cache`, `CARGO_HOME`,
//!    `PIP_CACHE_DIR`, `GOMODCACHE`, `GRADLE_USER_HOME`…): the tools store
//!    packages by their own checksums, so every build of every
//!    application shares them; [`DependencyCache::env`] gives the
//!    variables pointing at them.
//! 2. **Installed dependencies** (`node_modules`, `.venv`, `vendor`,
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

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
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
            Ecosystem::Uv | Ecosystem::Poetry | Ecosystem::Pipenv => Some(".venv"),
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

    /// The variables pointing the tool at its shared download cache in
    /// `dir`.
    fn cache_variables(self, dir: &Path) -> Vec<(&'static str, PathBuf)> {
        match self {
            Ecosystem::Npm => vec![("npm_config_cache", dir.to_path_buf())],
            Ecosystem::Pnpm => vec![("npm_config_store_dir", dir.join("store"))],
            Ecosystem::Yarn => vec![("YARN_CACHE_FOLDER", dir.to_path_buf())],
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

/// The cache under one directory: `<root>/tools/<ecosystem>` for the
/// download caches, `<root>/snapshots/<ecosystem>/<key>` for installed
/// dependencies.
#[derive(Debug, Clone)]
pub struct DependencyCache {
    root: PathBuf,
}

/// The marker of a complete snapshot; its date is the last use.
const USED: &str = ".hostrix-used";

impl DependencyCache {
    /// A cache under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DependencyCache { root: root.into() }
    }

    /// The variables giving `ecosystems` their shared download caches
    /// (created when missing).
    pub fn env(&self, ecosystems: &[Ecosystem]) -> HostrixResult<BTreeMap<String, String>> {
        let mut env = BTreeMap::new();
        for ecosystem in ecosystems {
            let dir = self.root.join("tools").join(ecosystem.name());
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

    fn snapshot(&self, ecosystem: Ecosystem, key: &str) -> HostrixResult<PathBuf> {
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HostrixError::invalid(format!("{key:?} is not a cache key")));
        }
        Ok(self.root.join("snapshots").join(ecosystem.name()).join(key))
    }

    /// Puts the saved dependencies of `key` into the project at `dir`
    /// (replacing what is there); answers whether there were any.
    pub async fn restore(
        &self,
        ecosystem: Ecosystem,
        key: &str,
        dir: &Path,
    ) -> HostrixResult<bool> {
        let Some(installed) = ecosystem.installed_dir() else {
            return Ok(false);
        };
        let snapshot = self.snapshot(ecosystem, key)?;
        let target = dir.join(installed);
        tokio::task::spawn_blocking(move || -> HostrixResult<bool> {
            if !snapshot.join(USED).is_file() {
                return Ok(false);
            }
            if target.exists() {
                std::fs::remove_dir_all(&target)?;
            }
            copy_tree(&snapshot.join("files"), &target)?;
            std::fs::write(snapshot.join(USED), "")?;
            Ok(true)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the restore failed: {e}")))?
    }

    /// Saves the dependencies installed in the project at `dir` under
    /// `key`; answers whether anything was saved (not when the key is
    /// already there, nor when nothing was installed).
    pub async fn save(&self, ecosystem: Ecosystem, key: &str, dir: &Path) -> HostrixResult<bool> {
        let Some(installed) = ecosystem.installed_dir() else {
            return Ok(false);
        };
        let snapshot = self.snapshot(ecosystem, key)?;
        let source = dir.join(installed);
        tokio::task::spawn_blocking(move || -> HostrixResult<bool> {
            if snapshot.join(USED).is_file() || !source.is_dir() {
                return Ok(false);
            }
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
                std::fs::remove_dir_all(&partial)?;
            }
            let written = copy_tree(&source, &partial.join("files"))
                .and_then(|()| Ok(std::fs::write(partial.join(USED), "")?));
            if let Err(error) = written {
                let _ = std::fs::remove_dir_all(&partial);
                return Err(error);
            }
            if snapshot.exists() {
                std::fs::remove_dir_all(&snapshot)?;
            }
            std::fs::rename(&partial, &snapshot)?;
            Ok(true)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the save failed: {e}")))?
    }

    /// Removes the least recently used snapshots until they hold at most
    /// `max_bytes`.
    pub async fn cleanup(&self, max_bytes: u64) -> HostrixResult<CacheCleanup> {
        let root = self.root.join("snapshots");
        tokio::task::spawn_blocking(move || -> HostrixResult<CacheCleanup> {
            let mut snapshots = Vec::new();
            for ecosystem in std::fs::read_dir(&root)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
            {
                for entry in std::fs::read_dir(ecosystem.path())?.filter_map(Result::ok) {
                    let path = entry.path();
                    let Ok(meta) = std::fs::metadata(path.join(USED)) else {
                        continue;
                    };
                    let name = format!(
                        "{}/{}",
                        ecosystem.file_name().to_string_lossy(),
                        entry.file_name().to_string_lossy()
                    );
                    snapshots.push((meta.modified()?, name, size_of(&path)?, path));
                }
            }
            snapshots.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut total: u64 = snapshots.iter().map(|s| s.2).sum();
            let mut report = CacheCleanup::default();
            for (_, name, bytes, path) in snapshots {
                if total <= max_bytes {
                    break;
                }
                std::fs::remove_dir_all(&path)?;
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
}

/// Copies `from` into `to` (created), links kept as links.
fn copy_tree(from: &Path, to: &Path) -> HostrixResult<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            let link = std::fs::read_link(entry.path())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&link, &target)?;
            #[cfg(not(unix))]
            {
                let _ = link;
                std::fs::copy(entry.path(), &target)?;
            }
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn size_of(dir: &Path) -> HostrixResult<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            total += size_of(&entry.path())?;
        } else if kind.is_file() {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}
