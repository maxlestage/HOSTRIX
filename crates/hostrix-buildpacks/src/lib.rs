//! # Hostrix hostrix-buildpacks
//!
//! One buildpack per detected language: from the final [`Plan`] of an
//! application, the steps of its native build.
//!
//! 1. **install the runtimes** the project asks for, their `bin/` first in
//!    `PATH`;
//! 2. **restore the dependencies** saved under the fingerprint of the
//!    lockfiles, and point the package managers at their shared caches;
//! 3. **build**, with the command of the plan and the variables of the
//!    language (no telemetry, no colors, unbuffered output…);
//! 4. **save the dependencies** for the next build;
//! 5. **package** the artifact: for compiled languages, what the build
//!    produced and the folders read at run time (`static/`, `templates/`,
//!    `migrations/`…); for interpreted ones, the project without `.git`;
//!    for static sites, the output folder. Its SHA-256 covers every path
//!    and every byte, so the same build gives the same digest.
//!
//! With a [`BuildCache`], the compiler caches of the previous build are
//! put back before building and saved after ([`incremental`]).

pub mod incremental;

pub use incremental::{BuildCache, source_key};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_build::{CommandStep, Pipeline, Step, StepContext, StepOutcome};
use hostrix_contracts::model::Stack;
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_dependency::{
    CacheOwner, DependencyCache, Ecosystem, InstallRequest, RuntimeProvider, RuntimeRequest,
};
use hostrix_manifest::Plan;

/// What goes into the artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Package {
    /// What the build produced (a file, a folder, or `dir/*.jar`), and the
    /// folders or files read at run time when they exist.
    Output {
        /// The output, relative to the project.
        output: String,
        /// Folders and files kept beside it.
        alongside: &'static [&'static str],
    },
    /// The whole project, but for these folders.
    Project {
        /// Folders left out (`.git` always is).
        without: &'static [&'static str],
    },
}

/// Folders a compiled application commonly reads at run time.
const RUNTIME_FOLDERS: &[&str] = &[
    "static",
    "public",
    "assets",
    "templates",
    "views",
    "migrations",
    "config",
    "locales",
    "i18n",
];

/// What says which addresses of a site lead elsewhere, beside its folder.
const SITE_RULES: &[&str] = &["netlify.toml", "vercel.json"];

/// How a language is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Buildpack {
    /// Its name.
    pub name: &'static str,
    /// The variables of its build.
    pub env: &'static [(&'static str, &'static str)],
    /// What its artifact holds.
    pub package: Package,
}

/// The buildpack of `plan`.
pub fn buildpack(plan: &Plan) -> Buildpack {
    let mut pack = by_stack(plan);
    // Of a function, the component is enough, whatever made it.
    if let Some(function) = &plan.function {
        pack.package = Package::Output {
            output: function.file.clone(),
            alongside: &[],
        };
    }
    pack
}

fn by_stack(plan: &Plan) -> Buildpack {
    let output = |default: &str| plan.output.clone().unwrap_or_else(|| default.to_owned());
    let compiled = |name, env, default: &str| Buildpack {
        name,
        env,
        package: Package::Output {
            output: output(default),
            alongside: RUNTIME_FOLDERS,
        },
    };
    let interpreted = |name, env, without| Buildpack {
        name,
        env,
        package: Package::Project { without },
    };
    match plan.stack {
        Stack::Rust => compiled(
            "rust",
            &[("CARGO_TERM_COLOR", "never"), ("CARGO_INCREMENTAL", "0")],
            "target/release",
        ),
        Stack::Go => compiled(
            "go",
            &[("GOFLAGS", "-mod=readonly"), ("CGO_ENABLED", "0")],
            "bin",
        ),
        Stack::Dotnet => compiled(
            "dotnet",
            &[
                ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
                ("DOTNET_NOLOGO", "1"),
                ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1"),
            ],
            "out",
        ),
        Stack::Java => compiled(
            "java",
            &[
                ("MAVEN_ARGS", "-B --no-transfer-progress"),
                ("GRADLE_OPTS", "-Dorg.gradle.daemon=false"),
            ],
            "target",
        ),
        Stack::Node => interpreted(
            "node",
            &[
                ("NEXT_TELEMETRY_DISABLED", "1"),
                ("NUXT_TELEMETRY_DISABLED", "1"),
                ("ASTRO_TELEMETRY_DISABLED", "1"),
                ("NO_COLOR", "1"),
                ("CI", "1"),
            ],
            &["node_modules/.cache", ".cache", ".npm"],
        ),
        Stack::Python => interpreted(
            "python",
            &[
                ("PYTHONUNBUFFERED", "1"),
                ("PYTHONDONTWRITEBYTECODE", "1"),
                ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
                ("UV_NO_PROGRESS", "1"),
                // The Python of the server, or the one HOSTRIX installs.
                ("UV_PYTHON_DOWNLOADS", "never"),
                // Debian and others mark theirs as theirs alone, even for
                // what goes in a folder of the project.
                ("PIP_BREAK_SYSTEM_PACKAGES", "1"),
                ("PIP_NO_WARN_SCRIPT_LOCATION", "1"),
                ("PIP_ROOT_USER_ACTION", "ignore"),
            ],
            &[
                "__pycache__",
                ".pytest_cache",
                ".mypy_cache",
                hostrix_core::programs::TOOLS,
            ],
        ),
        Stack::Ruby => interpreted("ruby", &[], &["tmp", "log"]),
        Stack::Elixir => interpreted("elixir", &[], &["assets/node_modules"]),
        Stack::Php => interpreted(
            "php",
            &[("COMPOSER_NO_INTERACTION", "1"), ("COMPOSER_NO_AUDIT", "1")],
            &["storage/logs"],
        ),
        Stack::Rythme => interpreted("rythme", &[("NO_COLOR", "1")], &[".cache"]),
        Stack::Static => Buildpack {
            name: "static",
            env: &[
                ("NO_COLOR", "1"),
                // Hugo and MkDocs come with Python: see there.
                ("PIP_DISABLE_PIP_VERSION_CHECK", "1"),
                ("PIP_BREAK_SYSTEM_PACKAGES", "1"),
                ("PIP_NO_WARN_SCRIPT_LOCATION", "1"),
                ("PIP_ROOT_USER_ACTION", "ignore"),
            ],
            package: Package::Output {
                output: output("."),
                alongside: SITE_RULES,
            },
        },
        Stack::Wasm => Buildpack {
            name: "wasm",
            env: &[("NO_COLOR", "1")],
            package: Package::Output {
                output: output("."),
                alongside: &[],
            },
        },
        Stack::Docker => Buildpack {
            name: "docker",
            env: &[],
            package: Package::Project { without: &[] },
        },
    }
}

/// What the build steps use.
#[derive(Debug, Clone)]
pub struct Toolbox {
    /// Provides the runtimes; without it, those of the server are used.
    pub installer: Option<std::sync::Arc<dyn RuntimeProvider>>,
    /// Keeps the dependencies between builds.
    pub cache: Option<DependencyCache>,
    /// Where artifacts are written, one folder per build.
    pub artifacts: PathBuf,
    /// How long the build command may take.
    pub build_timeout: Duration,
    /// Keeps the compiler caches between builds of an application.
    pub build_cache: Option<BuildCache>,
    /// Builds from the start: what the compilers kept is not put back, and what
    /// they keep now replaces it.
    pub fresh: bool,
    /// Confines the commands of the build (bubblewrap, cgroups): none runs
    /// them as they are.
    pub confiner: Option<std::sync::Arc<dyn hostrix_build::Confiner>>,
}

/// Installs the runtimes and puts them first in `PATH`.
struct RuntimesStep {
    installer: Option<std::sync::Arc<dyn RuntimeProvider>>,
    requests: Vec<RuntimeRequest>,
}

#[async_trait]
impl Step for RuntimesStep {
    fn name(&self) -> &str {
        "install the runtimes"
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        let Some(installer) = &self.installer else {
            return Ok(StepOutcome::Skipped(
                "the runtimes of the server are used".into(),
            ));
        };
        if self.requests.is_empty() {
            return Ok(StepOutcome::Skipped("no runtime needed".into()));
        }
        let mut bins = Vec::new();
        for request in &self.requests {
            let installed = installer
                .install(&InstallRequest::for_this_server(request))
                .await?;
            ctx.log.line(&format!(
                "   {} ({} asks {})",
                installed.lines().join("\n   "),
                request.source,
                request.requirement
            ));
            ctx.values.insert(
                format!("runtime.{}", installed.runtime),
                installed.version.to_string(),
            );
            bins.push(installed.bin.display().to_string());
            for (name, value) in installed.env {
                ctx.env.entry(name).or_insert(value);
            }
        }
        let path = ctx
            .env
            .get("PATH")
            .cloned()
            .unwrap_or_else(|| hostrix_build::command::DEFAULT_PATH.to_owned());
        bins.push(path);
        ctx.env.insert("PATH".into(), bins.join(":"));
        Ok(StepOutcome::Done)
    }
}

/// The runtime version an ecosystem depends on, for its cache key.
fn runtime_of(ctx: &StepContext, ecosystem: Ecosystem) -> String {
    let runtime = match ecosystem {
        Ecosystem::Npm | Ecosystem::Pnpm | Ecosystem::Yarn => "node",
        Ecosystem::Bun => "bun",
        Ecosystem::Cargo => "rust",
        Ecosystem::Pip | Ecosystem::Uv | Ecosystem::Poetry | Ecosystem::Pipenv => "python",
        Ecosystem::Go => "go",
        Ecosystem::Composer => "php",
        Ecosystem::Bundler => "ruby",
        Ecosystem::Maven | Ecosystem::Gradle => "java",
        Ecosystem::Nuget => "dotnet",
    };
    ctx.values
        .get(&format!("runtime.{runtime}"))
        .cloned()
        .unwrap_or_else(|| "server".to_owned())
}

/// Restores the dependencies and points the tools at their caches.
struct RestoreStep {
    cache: Option<DependencyCache>,
    owner: CacheOwner,
}

#[async_trait]
impl Step for RestoreStep {
    fn name(&self) -> &str {
        "restore the dependencies"
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        let Some(cache) = &self.cache else {
            return Ok(StepOutcome::Skipped("no dependency cache".into()));
        };
        let ecosystems = Ecosystem::detect(&ctx.dir);
        if ecosystems.is_empty() {
            return Ok(StepOutcome::Skipped("no package manager".into()));
        }
        ctx.writable.push(cache.downloads(&self.owner));
        for (name, value) in cache.env(&self.owner, &ecosystems)? {
            ctx.env.entry(name).or_insert(value);
        }
        for ecosystem in ecosystems {
            let runtime = runtime_of(ctx, ecosystem);
            let Some(key) = cache.key(&ctx.dir, ecosystem, &runtime)? else {
                ctx.log.line(&format!(
                    "   {}: no lockfile, nothing to restore",
                    ecosystem.name()
                ));
                continue;
            };
            ctx.values
                .insert(format!("cache.{}", ecosystem.name()), key.clone());
            let restored = cache
                .restore(&self.owner, ecosystem, &key, &ctx.dir)
                .await?;
            ctx.log.line(&format!(
                "   {}: {}",
                ecosystem.name(),
                if restored {
                    "restored from the cache"
                } else {
                    "not in the cache yet"
                }
            ));
        }
        Ok(StepOutcome::Done)
    }
}

/// Saves the dependencies installed by the build.
struct SaveStep {
    cache: Option<DependencyCache>,
    owner: CacheOwner,
}

#[async_trait]
impl Step for SaveStep {
    fn name(&self) -> &str {
        "save the dependencies"
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        let Some(cache) = &self.cache else {
            return Ok(StepOutcome::Skipped("no dependency cache".into()));
        };
        let mut saved = 0;
        for ecosystem in Ecosystem::detect(&ctx.dir) {
            if let Some(key) = ctx
                .values
                .get(&format!("cache.{}", ecosystem.name()))
                .cloned()
                && cache.save(&self.owner, ecosystem, &key, &ctx.dir).await?
            {
                saved += 1;
                ctx.log.line(&format!("   {}: saved", ecosystem.name()));
            }
        }
        Ok(if saved == 0 {
            StepOutcome::Skipped("nothing new to save".into())
        } else {
            StepOutcome::Done
        })
    }
}

/// Copies the artifact into its folder and computes its digest.
struct PackageStep {
    package: Package,
    artifacts: PathBuf,
}

/// The paths of `dir` matching `pattern` (a path whose last part may hold
/// one `*`).
fn matching(dir: &Path, pattern: &str) -> Vec<String> {
    let (parent, last) = pattern.rsplit_once('/').unwrap_or(("", pattern));
    if !last.contains('*') {
        return dir
            .join(pattern)
            .exists()
            .then(|| pattern.to_owned())
            .into_iter()
            .collect();
    }
    let (prefix, suffix) = last.split_once('*').unwrap_or((last, ""));
    let base = if parent.is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(parent)
    };
    let mut found: Vec<String> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with(prefix)
                && name.ends_with(suffix)
                && name.len() >= prefix.len() + suffix.len()
        })
        .map(|name| {
            if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            }
        })
        .collect();
    found.sort();
    found
}

/// Copies `from` to `to`, a file or a folder, links kept, `skip` (relative
/// paths) left out.
fn copy(from: &Path, to: &Path, skip: &[PathBuf], root: &Path) -> HostrixResult<()> {
    let relative = from.strip_prefix(root).unwrap_or(from);
    if skip.iter().any(|s| relative == s) {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::symlink_metadata(from)?.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()), skip, root)?;
        }
    } else {
        hostrix_core::tree::copy_one(from, to)?;
    }
    Ok(())
}

/// Where the folder that holds `path` really is, inside `project`: a link left
/// there by the build does not lead HOSTRIX, that copies, somewhere else.
fn held(project: &Path, path: &str) -> HostrixResult<PathBuf> {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let parent = hostrix_core::tree::inside(project, parent)?
        .ok_or_else(|| HostrixError::not_found("folder of the build", parent))?;
    Ok(parent.join(name))
}

/// Makes the programs installed by Python in the project at `target` start
/// with the Python found in the `PATH`: they name the one of the build by its
/// folder, which is another on another server.
fn movable(target: &Path) -> HostrixResult<()> {
    let programs = format!("{}/bin", hostrix_core::programs::PYTHON);
    let Some(programs) = hostrix_core::tree::inside(target, programs)? else {
        return Ok(());
    };
    if !programs.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(programs)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        // A program, and not a library's binary (uv, ruff…).
        if !entry.file_type()?.is_file() || meta.len() > 1024 * 1024 {
            continue;
        }
        let Ok(text) = String::from_utf8(std::fs::read(entry.path())?) else {
            continue;
        };
        if let Some(text) = started_from_path(&text) {
            std::fs::write(entry.path(), text)?;
        }
    }
    Ok(())
}

/// `script` with `#!/usr/bin/env python3` in the place of the Python it
/// names: on its first line or, when its path is long, in a shell line after
/// it (`'''exec' "/…/python3" "$0" "$@"`).
fn started_from_path(script: &str) -> Option<String> {
    let first = script.lines().next()?;
    let interpreter = first.strip_prefix("#!")?;
    let after = if interpreter.contains("python") {
        1
    } else {
        let mut lines = script.lines();
        let long = lines.nth(1)?.starts_with("'''exec' ") && lines.next()?.starts_with("' '''");
        if !long {
            return None;
        }
        3
    };
    let rest: String = script.split_inclusive('\n').skip(after).collect();
    Some(format!("#!/usr/bin/env python3\n{rest}"))
}

pub use hostrix_artifacts::digest;

#[async_trait]
impl Step for PackageStep {
    fn name(&self) -> &str {
        "package the artifact"
    }

    async fn run(&self, ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        let target = self.artifacts.join(ctx.build.to_string());
        let project = ctx.dir.clone();
        let package = self.package.clone();
        let (summary, sha256) = tokio::task::spawn_blocking({
            let target = target.clone();
            move || -> HostrixResult<(String, String)> {
                if target.exists() {
                    std::fs::remove_dir_all(&target)?;
                }
                std::fs::create_dir_all(&target)?;
                let summary = match &package {
                    Package::Output { output, alongside } => {
                        let found = matching(&project, output);
                        if found.is_empty() {
                            return Err(HostrixError::invalid(format!(
                                "the build did not produce {output}: set build.output in hostrix.toml"
                            )));
                        }
                        let mut kept = found.clone();
                        for folder in *alongside {
                            if output != "." && project.join(folder).exists() {
                                kept.push((*folder).to_owned());
                            }
                        }
                        for path in &kept {
                            if path == "." {
                                copy(&project, &target, &[PathBuf::from(".git")], &project)?;
                            } else {
                                copy(&held(&project, path)?, &target.join(path), &[], &project)?;
                            }
                        }
                        kept.join(", ")
                    }
                    Package::Project { without } => {
                        let mut skip: Vec<PathBuf> = without.iter().map(PathBuf::from).collect();
                        skip.push(PathBuf::from(".git"));
                        copy(&project, &target, &skip, &project)?;
                        movable(&target)?;
                        "the project".to_owned()
                    }
                };
                Ok((summary, digest(&target)?))
            }
        })
        .await
        .map_err(|e| HostrixError::other(format!("the packaging failed: {e}")))??;
        ctx.log.line(&format!("   {summary}"));
        ctx.log.line(&format!("   sha256 {sha256}"));
        ctx.values
            .insert("artifact".into(), target.display().to_string());
        ctx.values.insert("artifact.sha256".into(), sha256);
        Ok(StepOutcome::Done)
    }
}

/// Says that there is nothing to build.
struct NothingToBuild;

#[async_trait]
impl Step for NothingToBuild {
    fn name(&self) -> &str {
        "build"
    }

    async fn run(&self, _ctx: &mut StepContext) -> HostrixResult<StepOutcome> {
        Ok(StepOutcome::Skipped("no build command".into()))
    }
}

/// The variables of the build of `plan`: those of its language, then those
/// of `hostrix.toml` (`env`, then `build.env`), which win.
pub fn build_env(plan: &Plan) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = buildpack(plan)
        .env
        .iter()
        .chain(plan.production_build())
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    env.extend(plan.env.clone());
    env.extend(plan.build_env.clone());
    env
}

/// The pipeline of the native build of `plan`, with the caches of `owner`.
pub fn pipeline(
    owner: impl Into<CacheOwner>,
    plan: &Plan,
    requests: Vec<RuntimeRequest>,
    toolbox: &Toolbox,
) -> HostrixResult<Pipeline> {
    if plan.stack == Stack::Docker {
        return Err(HostrixError::invalid(
            "an image is built from its Dockerfile, not by a buildpack",
        ));
    }
    let owner = owner.into();
    let pack = buildpack(plan);
    let mut pipeline = Pipeline::new()
        .then(RuntimesStep {
            installer: toolbox.installer.clone(),
            requests,
        })
        .then(incremental::RestoreIncremental {
            cache: toolbox.build_cache.clone().filter(|_| !toolbox.fresh),
            owner: owner.clone(),
            stack: plan.stack,
            member: plan.member.clone(),
        })
        .then(RestoreStep {
            cache: toolbox.cache.clone(),
            owner: owner.clone(),
        });
    let (timeout, confiner) = toolbox.limits_of(plan);
    pipeline = match &plan.build {
        Some(command) => {
            pipeline.then(CommandStep::new("build", command.clone(), timeout).confined(confiner))
        }
        None => pipeline.then(NothingToBuild),
    };
    Ok(pipeline
        .then(SaveStep {
            cache: toolbox.cache.clone(),
            owner: owner.clone(),
        })
        .then(incremental::SaveIncremental {
            cache: toolbox.build_cache.clone(),
            owner,
            stack: plan.stack,
            member: plan.member.clone(),
        })
        .then(PackageStep {
            package: pack.package,
            artifacts: toolbox.artifacts.clone(),
        }))
}

impl Toolbox {
    /// How long each command of the build of `plan` lasts at most, and what
    /// confines it: what the project asks for, within what the server
    /// allows.
    pub fn limits_of(
        &self,
        plan: &Plan,
    ) -> (
        Duration,
        Option<std::sync::Arc<dyn hostrix_build::Confiner>>,
    ) {
        let asked = plan.build_limits;
        let timeout = asked.timeout_secs.map_or(self.build_timeout, |secs| {
            self.build_timeout.min(Duration::from_secs(secs.into()))
        });
        let confiner = self.confiner.clone().map(|confiner| {
            let less = asked.memory_mib.and_then(|mib| confiner.within(mib));
            less.unwrap_or(confiner)
        });
        (timeout, confiner)
    }

    /// A toolbox without runtimes nor cache: the server's tools are used.
    pub fn bare(artifacts: impl Into<PathBuf>) -> Self {
        Toolbox {
            installer: None,
            cache: None,
            artifacts: artifacts.into(),
            build_timeout: Duration::from_secs(1800),
            build_cache: None,
            fresh: false,
            confiner: None,
        }
    }
}

#[cfg(test)]
mod tests;
