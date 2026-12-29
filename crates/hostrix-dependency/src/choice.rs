//! Native or container: what the server can do decides.
//!
//! A [`Probe`] says what the server has: a container engine (Docker or
//! Podman), cgroups v2, the runtimes already installed and their versions.
//! [`choose`] then decides, and says why:
//!
//! 1. a mode asked by `hostrix.toml` is kept, if the server can do it;
//! 2. a Dockerfile needs a container engine;
//! 3. otherwise **native** is preferred when every runtime is on the server
//!    in a fitting version, or can be installed by HOSTRIX;
//! 4. else a **container** from the official image of the runtime, when
//!    an engine is there;
//! 5. else the build cannot run, and what is missing is listed.
//!
//! [`SystemProbe`] asks the real server (it runs `docker version`,
//! `node --version`…); tests and the simulated platform use a fixed one.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::model::ExecutionMode;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use crate::{Runtime, RuntimeRequest, Version};

/// A container engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    /// `docker` or `podman`.
    pub name: String,
    /// Its version.
    pub version: Version,
}

/// What the server has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The container engine, when there is one.
    pub engine: Option<Engine>,
    /// Whether cgroups v2 can limit processes (CPU, memory).
    pub cgroups_v2: bool,
    /// The runtimes found on the server and their versions.
    pub runtimes: BTreeMap<Runtime, Version>,
}

/// Asks the server what it has.
#[async_trait]
pub trait Probe: Send + Sync + std::fmt::Debug {
    /// What the server has now.
    async fn capabilities(&self) -> HostrixResult<Capabilities>;

    /// Which of these packages of Debian or Ubuntu the server lacks.
    async fn lacking(&self, _packages: &[String]) -> HostrixResult<Vec<String>> {
        Ok(Vec::new())
    }
}

/// A server described in advance (tests, simulation).
#[derive(Debug, Clone, Default)]
pub struct FixedProbe(pub Capabilities);

#[async_trait]
impl Probe for FixedProbe {
    async fn capabilities(&self) -> HostrixResult<Capabilities> {
        Ok(self.0.clone())
    }
}

/// The decision, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// Native process or container.
    pub mode: ExecutionMode,
    /// The image to build in, for a container without its own Dockerfile.
    pub image: Option<String>,
    /// The runtimes HOSTRIX must install first (native).
    pub to_install: Vec<RuntimeRequest>,
    /// Why, in plain words.
    pub reasons: Vec<String>,
}

/// The image of FrankenPHP: PHP, and the server its foundation supports.
pub const FRANKENPHP: &str = "docker.io/dunglas/frankenphp";

/// The official image of `runtime` at `version` (or its newest).
pub fn image_for(runtime: Runtime, version: Option<&str>) -> Option<String> {
    // PHP with a server made to answer visitors, for the versions it has.
    if runtime == Runtime::Php {
        let asked: Option<Version> = version.and_then(|v| v.parse().ok());
        match asked.map(|v| (v.major, v.minor)) {
            None | Some((8, None)) => return Some(format!("{FRANKENPHP}:1-php8")),
            Some((8, Some(minor))) if minor >= 2 => {
                return Some(format!("{FRANKENPHP}:1-php8.{minor}"));
            }
            _ => {}
        }
    }
    let (name, variant) = match runtime {
        Runtime::Node => ("docker.io/library/node", "slim"),
        Runtime::Bun => ("docker.io/oven/bun", "slim"),
        Runtime::Deno => ("docker.io/denoland/deno", ""),
        // Whole, as for Rust and Ruby: libraries are compiled there, with a
        // compiler and those of the system (OpenSSL, PostgreSQL…).
        Runtime::Python => ("docker.io/library/python", ""),
        Runtime::Rust => ("docker.io/library/rust", ""),
        Runtime::Go => ("docker.io/library/golang", ""),
        Runtime::Ruby => ("docker.io/library/ruby", ""),
        Runtime::Elixir => ("docker.io/library/elixir", ""),
        Runtime::Php => ("docker.io/library/php", "cli"),
        Runtime::Java => ("docker.io/library/eclipse-temurin", "jdk"),
        Runtime::Dotnet => ("mcr.microsoft.com/dotnet/sdk", ""),
        // Added to the image of Java where a build calls them.
        Runtime::Maven | Runtime::Gradle | Runtime::Rythme | Runtime::Facile => return None,
    };
    // Java has no tag for a number less than whole (`21.0.5_11`), and .NET none
    // for a major version alone; Deno has whole ones only, the last of 1 being
    // known.
    let named = version.and_then(|v| v.parse::<Version>().ok());
    let said = match (runtime, &named) {
        (Runtime::Java, Some(v)) => Some(v.major.to_string()),
        (Runtime::Dotnet, Some(v)) if v.minor.is_none() => Some(format!("{}.0", v.major)),
        (Runtime::Deno, Some(v)) if v.patch.is_none() => Some(match v.major {
            1 => "1.46.3".to_owned(),
            _ => "latest".to_owned(),
        }),
        _ => None,
    };
    let version = said.as_deref().or(version);
    let tag = match (version, variant) {
        (Some(version), "") => version.to_owned(),
        (Some(version), variant) => format!("{version}-{variant}"),
        // The only one without a tag for its variant: its newest is a JDK of
        // the last LTS.
        (None, _) if runtime == Runtime::Java => "latest".to_owned(),
        (None, "") => "latest".to_owned(),
        (None, variant) => variant.to_owned(),
    };
    Some(format!("{name}:{tag}"))
}

/// The official image that gives what `request` asks for.
pub fn image_of(request: &RuntimeRequest) -> Option<String> {
    let version = match request.requirement.line() {
        Some(version) => Some(version.to_string()),
        // The only one whose images say it.
        None if request.runtime == Runtime::Node && request.requirement.wants_lts() => {
            Some("lts".to_owned())
        }
        None => None,
    };
    image_for(request.runtime, version.as_deref())
}

/// Decides how a project of `requests` runs on a server of `capabilities`.
/// `asked` is the mode of `hostrix.toml`, `dockerfile` whether the project
/// brings its own image, `installable` whether HOSTRIX can install what a
/// request asks for by itself, or else why it cannot, when there is more to
/// say.
pub fn choose(
    requests: &[RuntimeRequest],
    capabilities: &Capabilities,
    asked: Option<ExecutionMode>,
    dockerfile: bool,
    installable: impl Fn(&RuntimeRequest) -> Result<(), Option<String>>,
) -> HostrixResult<Decision> {
    let mut reasons = Vec::new();
    let engine = capabilities.engine.as_ref();
    if let Some(engine) = engine {
        reasons.push(format!("{} {} is installed", engine.name, engine.version));
    }

    // What native needs: each runtime on the server in a fitting version,
    // or installable.
    let mut to_install = Vec::new();
    let mut missing = Vec::new();
    for request in requests {
        let present = capabilities
            .runtimes
            .get(&request.runtime)
            .filter(|version| request.requirement.matches(version));
        if let Some(version) = present {
            reasons.push(format!(
                "{} {version} is on the server ({} asks {})",
                request.runtime, request.source, request.requirement
            ));
            continue;
        }
        let asked = format!("{} {}", request.runtime, request.requirement);
        match installable(request) {
            Ok(()) => {
                reasons.push(format!("{asked} will be installed"));
                to_install.push(request.clone());
            }
            Err(None) => missing.push(asked),
            Err(Some(why)) => missing.push(format!("{asked} ({why})")),
        }
    }
    let native_possible = missing.is_empty() && !dockerfile;
    let image = || requests.first().and_then(image_of);
    let container = |mut reasons: Vec<String>, why: String| -> HostrixResult<Decision> {
        if engine.is_none() {
            return Err(HostrixError::Unavailable(format!(
                "{why}, but no container engine (Docker or Podman) is installed on the server"
            )));
        }
        reasons.push(why);
        Ok(Decision {
            mode: ExecutionMode::Container,
            image: if dockerfile { None } else { image() },
            to_install: Vec::new(),
            reasons,
        })
    };

    match asked {
        Some(ExecutionMode::Container) => {
            return container(reasons, "hostrix.toml asks for a container".to_owned());
        }
        Some(ExecutionMode::Native) if !missing.is_empty() => {
            return Err(HostrixError::Unavailable(format!(
                "hostrix.toml asks for a native process, but HOSTRIX cannot provide {}",
                missing.join(", ")
            )));
        }
        Some(ExecutionMode::Native) => {
            reasons.push("hostrix.toml asks for a native process".to_owned());
            return Ok(Decision {
                mode: ExecutionMode::Native,
                image: None,
                to_install,
                reasons,
            });
        }
        None => {}
    }
    if dockerfile {
        return container(reasons, "the project brings its Dockerfile".to_owned());
    }
    if native_possible {
        if !capabilities.cgroups_v2 {
            reasons.push("no cgroups v2: the limits of CPU and memory will not apply".to_owned());
        }
        reasons.push("every runtime is available: a native process, the lightest".to_owned());
        return Ok(Decision {
            mode: ExecutionMode::Native,
            image: None,
            to_install,
            reasons,
        });
    }
    container(
        reasons,
        format!("HOSTRIX cannot install {}: a container", missing.join(", ")),
    )
}

/// Reads the version in the output of `<tool> --version`.
pub fn version_in(output: &str) -> Option<Version> {
    output
        .split(|c: char| c.is_whitespace() || c == '"' || c == ',' || c == '(')
        .map(|word| word.trim_start_matches("go").trim_start_matches('v'))
        .find_map(|word| {
            // Java adds a fourth number, some days: `25.0.5.1`.
            let word = match word.match_indices('.').nth(2) {
                Some((third, _)) if word.starts_with(|c: char| c.is_ascii_digit()) => {
                    &word[..third]
                }
                _ => word,
            };
            let version: Version = word.parse().ok()?;
            version.minor.is_some().then_some(version)
        })
}

/// Asks the server itself, running its programs.
#[derive(Debug, Clone, Default)]
pub struct SystemProbe;

/// Runs `program args`, answering its output (both streams) when it
/// succeeds within five seconds.
pub(crate) async fn output_of(program: &str, args: &[&str]) -> Option<String> {
    said(tokio::process::Command::new(program).args(args)).await
}

/// The same, where the builds look for their programs, and without a home
/// folder: what one user installed for themself (rustup, nvm…) is not there
/// for them.
async fn for_builds(program: &str, args: &[&str]) -> Option<String> {
    let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    let found = path
        .split(':')
        .map(|folder| std::path::Path::new(folder).join(program))
        .find(|file| file.is_file())?;
    let mut command = tokio::process::Command::new(found);
    command.args(args).env("PATH", path).env("HOME", "/");
    for kept in ["RUSTUP_HOME", "CARGO_HOME", "RUSTUP_TOOLCHAIN"] {
        command.env_remove(kept);
    }
    said(&mut command).await
}

async fn said(command: &mut tokio::process::Command) -> Option<String> {
    let run = command
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .ok()?
        .ok()?;
    output.status.success().then(|| {
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        text
    })
}

/// What a package is there for: a server may have it from elsewhere, or under
/// another name.
enum Gives {
    /// A program of the `PATH`.
    Program(&'static str),
    /// This file.
    File(&'static str),
    /// A library that `pkg-config` knows.
    Library(&'static str),
}

const GIVES: &[(&str, Gives)] = &[
    ("chromium", Gives::File("/usr/bin/chromium")),
    ("chromium-driver", Gives::Program("chromedriver")),
    ("ffmpeg", Gives::Program("ffmpeg")),
    ("git", Gives::Program("git")),
    ("graphicsmagick", Gives::Program("gm")),
    ("ghostscript", Gives::Program("gs")),
    ("graphviz", Gives::Program("dot")),
    ("imagemagick", Gives::Program("convert")),
    ("pandoc", Gives::Program("pandoc")),
    ("poppler-utils", Gives::Program("pdftotext")),
    ("tesseract-ocr", Gives::Program("tesseract")),
    ("build-essential", Gives::Program("g++")),
    ("gcc", Gives::Program("gcc")),
    ("libc6-dev", Gives::File("/usr/include/stdio.h")),
    ("pkg-config", Gives::Program("pkg-config")),
    ("protobuf-compiler", Gives::Program("protoc")),
    ("python3", Gives::Program("python3")),
    ("default-libmysqlclient-dev", Gives::Library("libmariadb")),
    ("libmagickwand-dev", Gives::Library("MagickWand")),
    ("libpq-dev", Gives::Library("libpq")),
    ("libssl-dev", Gives::Library("openssl")),
    ("libvips-dev", Gives::Library("vips")),
];

/// The name of a package, without the version or the architecture asked for.
fn bare(package: &str) -> &str {
    package.split([':', '=']).next().unwrap_or(package)
}

/// Those of `packages` that `listing` does not have: a line for each package
/// installed, its state, its name and what it provides, between tabs.
pub(crate) fn not_in(listing: &str, packages: &[String]) -> Vec<String> {
    let mut there = std::collections::BTreeSet::new();
    for line in listing.lines() {
        let mut fields = line.split('\t');
        if !fields.next().is_some_and(|state| state.starts_with("ii")) {
            continue;
        }
        there.extend(fields.next());
        // `libvips (= 8.16), libvips42 (= 8.16)`.
        let provided = fields.next().unwrap_or_default().split(',');
        there.extend(provided.filter_map(|one| one.split_whitespace().next()));
    }
    packages
        .iter()
        .filter(|package| !there.contains(bare(package)))
        .cloned()
        .collect()
}

#[async_trait]
impl Probe for SystemProbe {
    async fn lacking(&self, packages: &[String]) -> HostrixResult<Vec<String>> {
        if packages.is_empty() {
            return Ok(Vec::new());
        }
        let format = "${db:Status-Abbrev}\t${Package}\t${Provides}\n";
        let listing = output_of("dpkg-query", &["-W", "-f", format]).await;
        let mut lacking = Vec::new();
        for package in not_in(&listing.unwrap_or_default(), packages) {
            let gives = GIVES.iter().find(|(name, _)| *name == bare(&package));
            let there = match gives {
                Some((_, Gives::File(path))) => std::path::Path::new(path).exists(),
                Some((_, Gives::Program(name))) => {
                    let path = std::env::var_os("PATH").unwrap_or_default();
                    std::env::split_paths(&path).any(|folder| folder.join(name).is_file())
                }
                Some((_, Gives::Library(name))) => {
                    output_of("pkg-config", &["--exists", name]).await.is_some()
                }
                None => false,
            };
            if !there {
                lacking.push(package);
            }
        }
        Ok(lacking)
    }

    async fn capabilities(&self) -> HostrixResult<Capabilities> {
        let mut capabilities = Capabilities {
            cgroups_v2: std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").is_file(),
            ..Capabilities::default()
        };
        for engine in ["docker", "podman"] {
            if let Some(version) = output_of(engine, &["--version"])
                .await
                .as_deref()
                .and_then(version_in)
            {
                capabilities.engine = Some(Engine {
                    name: engine.to_owned(),
                    version,
                });
                break;
            }
        }
        let tools: [(Runtime, &str, &[&str]); 15] = [
            (Runtime::Node, "node", &["--version"]),
            (Runtime::Bun, "bun", &["--version"]),
            (Runtime::Deno, "deno", &["--version"]),
            // Debian and others split it: without these, nothing installs.
            (
                Runtime::Python,
                "python",
                &[
                    "-c",
                    "import ensurepip, pip, venv, sys; print(sys.version.split()[0])",
                ],
            ),
            (Runtime::Rust, "rustc", &["--version"]),
            (Runtime::Go, "go", &["version"]),
            (Runtime::Ruby, "ruby", &["--version"]),
            (Runtime::Elixir, "elixir", &["--short-version"]),
            (Runtime::Php, "php", &["--version"]),
            // The compiler: `java` alone may be there without it.
            (Runtime::Java, "javac", &["-version"]),
            (Runtime::Maven, "mvn", &["--version"]),
            (Runtime::Gradle, "gradle", &["--version"]),
            (Runtime::Dotnet, "dotnet", &["--version"]),
            (Runtime::Rythme, "rythme", &["--version"]),
            (Runtime::Facile, "facile", &["version"]),
        ];
        for (runtime, program, args) in tools {
            if let Some(version) = for_builds(program, args)
                .await
                .as_deref()
                .and_then(version_in)
            {
                capabilities.runtimes.insert(runtime, version);
            }
        }
        Ok(capabilities)
    }
}
