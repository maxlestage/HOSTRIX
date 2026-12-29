//! # Hostrix hostrix-dependency
//!
//! The runtimes a project needs, and the versions it asks for.
//!
//! [`requests`] reads what the project pins, in the files of each
//! ecosystem and in the version files shared by several tools
//! (`.tool-versions` of asdf, `mise.toml`):
//!
//! | Runtime | Files, the first found wins |
//! |---|---|
//! | Node.js | `.nvmrc`, `.node-version`, `engines.node`, `volta.node` |
//! | Bun | `packageManager: bun@…`, `engines.bun` |
//! | Python | `.python-version`, `runtime.txt`, `requires-python`, `Pipfile` |
//! | Rust | `rust-toolchain.toml`, `rust-toolchain`, `rust-version` (a minimum) |
//! | Go | the `toolchain` line of `go.mod`, else its `go` line (a minimum) |
//! | Elixir | `elixir_buildpack.config`, the `elixir:` line of `mix.exs` |
//! | Ruby | `.ruby-version`, the `ruby` line of the `Gemfile` |
//! | PHP | `config.platform.php`, `require.php` of `composer.json` |
//! | Java | `.java-version`, `system.properties`, `java.version` of `pom.xml` |
//! | Maven, Gradle | the `distributionUrl` of their wrapper |
//! | .NET | `global.json`, the `TargetFramework` of the project |
//!
//! [`choice::choose`] decides between a native process and a container
//! from what the server has.
//!
//! [`cache::DependencyCache`] shares the downloads of the package managers
//! and keeps installed dependencies by the fingerprint of the lockfiles.
//!
//! [`install::Installer`] then puts the version in place, its checksum
//! verified before anything is extracted.
//!
//! Without a pin, the newest stable version is used (the newest LTS for
//! Node.js, Java and .NET; for Python, the newest that is not brand new). [`version::Requirement`] reads the constraint
//! in the syntax of each ecosystem and chooses among the versions
//! available.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use hostrix_contracts::model::Stack;
use hostrix_contracts::prelude::HostrixResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod aged;
pub mod cache;
pub mod choice;
pub mod install;
pub mod provider;
pub mod signature;
pub mod version;

pub use cache::{CacheOwner, DependencyCache, Ecosystem};
pub use choice::{Capabilities, Decision, Probe, choose};
pub use install::lifecycle::{Action, HistoryEntry, Updated};
pub use install::{Installed, Installer};
pub use provider::{InstallReport, InstallRequest, InstallStatus, Isolation, RuntimeProvider};
pub use version::{Requirement, Version};

/// A runtime or toolchain a project is built or run with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runtime {
    /// Node.js.
    Node,
    /// Bun.
    Bun,
    /// Deno.
    Deno,
    /// Python.
    Python,
    /// Rust (rustup toolchain).
    Rust,
    /// Go.
    Go,
    /// Ruby.
    Ruby,
    /// Elixir, with its Erlang.
    Elixir,
    /// PHP.
    Php,
    /// Java (a JDK).
    Java,
    /// Maven, for a Java project without its wrapper.
    Maven,
    /// Gradle, for a Java project without its wrapper.
    Gradle,
    /// .NET (an SDK).
    Dotnet,
    /// Rythme.
    Rythme,
    /// Facile.
    Facile,
}

impl Runtime {
    /// Every runtime.
    pub const ALL: [Runtime; 15] = [
        Runtime::Node,
        Runtime::Bun,
        Runtime::Deno,
        Runtime::Python,
        Runtime::Rust,
        Runtime::Go,
        Runtime::Ruby,
        Runtime::Elixir,
        Runtime::Php,
        Runtime::Java,
        Runtime::Maven,
        Runtime::Gradle,
        Runtime::Dotnet,
        Runtime::Rythme,
        Runtime::Facile,
    ];

    /// Its name in files such as `.tool-versions`.
    pub const fn name(self) -> &'static str {
        match self {
            Runtime::Node => "node",
            Runtime::Bun => "bun",
            Runtime::Deno => "deno",
            Runtime::Python => "python",
            Runtime::Rust => "rust",
            Runtime::Go => "go",
            Runtime::Ruby => "ruby",
            Runtime::Elixir => "elixir",
            Runtime::Php => "php",
            Runtime::Java => "java",
            Runtime::Maven => "maven",
            Runtime::Gradle => "gradle",
            Runtime::Dotnet => "dotnet",
            Runtime::Rythme => "rythme",
            Runtime::Facile => "facile",
        }
    }

    /// The runtime of a name used by asdf or mise.
    pub fn from_tool_name(name: &str) -> Option<Self> {
        Some(match name {
            "node" | "nodejs" => Runtime::Node,
            "bun" => Runtime::Bun,
            "deno" => Runtime::Deno,
            "python" => Runtime::Python,
            "rust" => Runtime::Rust,
            "go" | "golang" => Runtime::Go,
            "ruby" => Runtime::Ruby,
            "elixir" => Runtime::Elixir,
            "php" => Runtime::Php,
            "java" => Runtime::Java,
            "maven" => Runtime::Maven,
            "gradle" => Runtime::Gradle,
            "dotnet" | "dotnet-core" => Runtime::Dotnet,
            "rythme" => Runtime::Rythme,
            "facile" => Runtime::Facile,
            _ => return None,
        })
    }

    /// Whether `version` is a long-term support release. Runtimes without
    /// such releases count every stable one.
    pub fn is_lts(self, version: &Version) -> bool {
        match self {
            Runtime::Node | Runtime::Dotnet => version.major.is_multiple_of(2),
            Runtime::Java => {
                matches!(version.major, 8 | 11)
                    || (version.major >= 17 && (version.major - 17).is_multiple_of(4))
            }
            // Python has none: a version corrected a few times, that the
            // libraries have caught up with.
            Runtime::Python => version.is_stable() && version.patch.is_some_and(|patch| patch >= 4),
            _ => version.is_stable(),
        }
    }

    /// Whether, without a pin, the newest LTS is preferred to the newest.
    pub const fn prefers_lts(self) -> bool {
        matches!(
            self,
            Runtime::Node | Runtime::Java | Runtime::Dotnet | Runtime::Python
        )
    }
}

impl fmt::Display for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A runtime, the version asked for, and where that was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRequest {
    /// The runtime.
    pub runtime: Runtime,
    /// The versions accepted.
    pub requirement: Requirement,
    /// The file it was read from, or `default`.
    pub source: String,
}

impl RuntimeRequest {
    /// The version to install among `available`.
    pub fn resolve<'a>(&self, available: &'a [Version]) -> Option<&'a Version> {
        self.requirement
            .resolve(available, |v| self.runtime.is_lts(v))
    }
}

fn read(dir: &Path, name: &str) -> HostrixResult<Option<String>> {
    let path = dir.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() <= 1024 * 1024 => {
            Ok(String::from_utf8(std::fs::read(path)?).ok())
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn first_line(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    Some(line.to_owned())
}

/// What `.tool-versions` and `mise.toml` pin, by runtime.
fn shared_pins(dir: &Path) -> HostrixResult<BTreeMap<Runtime, (String, String)>> {
    let mut pins = BTreeMap::new();
    if let Some(text) = read(dir, ".tool-versions")? {
        for line in text.lines() {
            let mut words = line
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace();
            if let (Some(tool), Some(version)) = (words.next(), words.next())
                && let Some(runtime) = Runtime::from_tool_name(tool)
            {
                pins.entry(runtime)
                    .or_insert((clean(runtime, version), ".tool-versions".to_owned()));
            }
        }
    }
    for file in ["mise.toml", ".mise.toml"] {
        if let Some(text) = read(dir, file)?
            && let Ok(table) = text.parse::<toml::Table>()
            && let Some(tools) = table.get("tools").and_then(toml::Value::as_table)
        {
            for (tool, value) in tools {
                let version = match value {
                    toml::Value::String(s) => Some(s.clone()),
                    toml::Value::Array(list) => {
                        list.first().and_then(|v| v.as_str()).map(str::to_owned)
                    }
                    toml::Value::Table(t) => {
                        t.get("version").and_then(|v| v.as_str()).map(str::to_owned)
                    }
                    _ => None,
                };
                if let (Some(runtime), Some(version)) = (Runtime::from_tool_name(tool), version) {
                    pins.entry(runtime)
                        .or_insert((clean(runtime, &version), file.to_owned()));
                }
            }
        }
    }
    Ok(pins)
}

/// `temurin-21.0.5` → `21.0.5`, `1.18.4-otp-27` → `1.18.4`, `go1.25.3` → `1.25.3`, `ruby-3.4.1` → `3.4.1`.
fn clean(runtime: Runtime, version: &str) -> String {
    let version = version.trim();
    let version = match runtime {
        Runtime::Java => version.rsplit_once('-').map_or(version, |(_, v)| v),
        Runtime::Go => version.strip_prefix("go").unwrap_or(version),
        Runtime::Ruby => version.strip_prefix("ruby-").unwrap_or(version),
        Runtime::Elixir => version.split("-otp-").next().unwrap_or(version),
        Runtime::Python => version.strip_prefix("python-").unwrap_or(version),
        _ => version,
    };
    version.to_owned()
}

/// The pin of `runtime` in its own files: `(constraint, file)`.
fn own_pin(dir: &Path, runtime: Runtime) -> HostrixResult<Option<(String, String)>> {
    let package = || -> HostrixResult<Value> {
        Ok(read(dir, "package.json")?
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null))
    };
    let found = match runtime {
        Runtime::Node => {
            for file in [".nvmrc", ".node-version"] {
                if let Some(version) = read(dir, file)?.as_deref().and_then(first_line) {
                    return Ok(Some((
                        version.trim_start_matches('v').to_owned(),
                        file.to_owned(),
                    )));
                }
            }
            let package = package()?;
            let engines = package.pointer("/engines/node").and_then(Value::as_str);
            let volta = package.pointer("/volta/node").and_then(Value::as_str);
            engines
                .map(|v| (v.to_owned(), "package.json engines.node".to_owned()))
                .or_else(|| volta.map(|v| (v.to_owned(), "package.json volta.node".to_owned())))
        }
        Runtime::Bun => {
            let package = package()?;
            let manager = package
                .get("packageManager")
                .and_then(Value::as_str)
                .and_then(|pm| pm.strip_prefix("bun@"))
                .map(|v| v.split('+').next().unwrap_or(v));
            let engines = package.pointer("/engines/bun").and_then(Value::as_str);
            manager
                .map(|v| (v.to_owned(), "package.json packageManager".to_owned()))
                .or_else(|| engines.map(|v| (v.to_owned(), "package.json engines.bun".to_owned())))
        }
        Runtime::Python => {
            if let Some(version) = read(dir, ".python-version")?
                .as_deref()
                .and_then(first_line)
            {
                return Ok(Some((version, ".python-version".to_owned())));
            }
            if let Some(version) = read(dir, "runtime.txt")?
                .as_deref()
                .and_then(first_line)
                .and_then(|l| l.strip_prefix("python-").map(str::to_owned))
            {
                return Ok(Some((version, "runtime.txt".to_owned())));
            }
            let pyproject =
                read(dir, "pyproject.toml")?.and_then(|t| t.parse::<toml::Table>().ok());
            let requires = pyproject.as_ref().and_then(|p| {
                p.get("project")?
                    .get("requires-python")?
                    .as_str()
                    .map(str::to_owned)
            });
            let poetry = pyproject.as_ref().and_then(|p| {
                p.get("tool")?
                    .get("poetry")?
                    .get("dependencies")?
                    .get("python")?
                    .as_str()
                    .map(str::to_owned)
            });
            let pipfile = read(dir, "Pipfile")?
                .and_then(|t| t.parse::<toml::Table>().ok())
                .and_then(|p| {
                    p.get("requires")?
                        .get("python_version")?
                        .as_str()
                        .map(str::to_owned)
                });
            requires
                .map(|v| (v, "pyproject.toml requires-python".to_owned()))
                .or_else(|| poetry.map(|v| (v, "pyproject.toml tool.poetry".to_owned())))
                .or_else(|| pipfile.map(|v| (v, "Pipfile".to_owned())))
        }
        Runtime::Rust => {
            let toolchain = read(dir, "rust-toolchain.toml")?
                .and_then(|t| t.parse::<toml::Table>().ok())
                .and_then(|t| {
                    t.get("toolchain")?
                        .get("channel")?
                        .as_str()
                        .map(str::to_owned)
                });
            if let Some(channel) = toolchain {
                return Ok(Some((channel, "rust-toolchain.toml".to_owned())));
            }
            if let Some(channel) = read(dir, "rust-toolchain")?.as_deref().and_then(first_line) {
                return Ok(Some((channel, "rust-toolchain".to_owned())));
            }
            let cargo = read(dir, "Cargo.toml")?.and_then(|t| t.parse::<toml::Table>().ok());
            cargo
                .as_ref()
                .and_then(|c| {
                    c.get("package")
                        .and_then(|p| p.get("rust-version"))
                        .or_else(|| c.get("workspace")?.get("package")?.get("rust-version"))
                        .and_then(toml::Value::as_str)
                })
                .map(|v| (format!(">={v}"), "Cargo.toml rust-version".to_owned()))
        }
        Runtime::Go => {
            let go_mod = read(dir, "go.mod")?.unwrap_or_default();
            let directive = |name: &str| {
                go_mod.lines().map(str::trim).find_map(|l| {
                    l.strip_prefix(name)
                        .filter(|r| r.starts_with(' '))
                        .map(|r| r.trim().to_owned())
                })
            };
            directive("toolchain")
                .map(|t| (clean(Runtime::Go, &t), "go.mod toolchain".to_owned()))
                .or_else(|| directive("go").map(|v| (format!(">={v}"), "go.mod go".to_owned())))
        }
        Runtime::Ruby => {
            if let Some(version) = read(dir, ".ruby-version")?.as_deref().and_then(first_line) {
                return Ok(Some((
                    clean(Runtime::Ruby, &version),
                    ".ruby-version".to_owned(),
                )));
            }
            read(dir, "Gemfile")?.and_then(|text| {
                text.lines()
                    .map(str::trim)
                    .find_map(|l| l.strip_prefix("ruby "))
                    .and_then(|rest| rest.split(['\'', '"']).nth(1))
                    .map(|v| (v.to_owned(), "Gemfile".to_owned()))
            })
        }
        Runtime::Elixir => {
            // That of Heroku, then what Mix checks.
            let given = read(dir, "elixir_buildpack.config")?.and_then(|text| {
                text.lines()
                    .find_map(|line| line.trim().strip_prefix("elixir_version="))
                    .map(|v| v.trim().trim_matches(['"', '\'']).to_owned())
                    .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
            });
            match given {
                Some(version) => Some((
                    clean(Runtime::Elixir, &version),
                    "elixir_buildpack.config".to_owned(),
                )),
                None => {
                    read(dir, "mix.exs")?.and_then(|text| mix(&text).map(|v| (v, "mix.exs".into())))
                }
            }
        }
        Runtime::Php => {
            let composer: Value = read(dir, "composer.json")?
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(Value::Null);
            let platform = composer
                .pointer("/config/platform/php")
                .and_then(Value::as_str);
            let required = composer.pointer("/require/php").and_then(Value::as_str);
            platform
                .map(|v| (v.to_owned(), "composer.json config.platform.php".to_owned()))
                .or_else(|| {
                    required.map(|v| (v.to_owned(), "composer.json require.php".to_owned()))
                })
        }
        Runtime::Java => {
            if let Some(version) = read(dir, ".java-version")?.as_deref().and_then(first_line) {
                return Ok(Some((version, ".java-version".to_owned())));
            }
            let properties = read(dir, "system.properties")?.and_then(|t| {
                t.lines().find_map(|l| {
                    l.trim()
                        .strip_prefix("java.runtime.version=")
                        .map(|v| v.trim().to_owned())
                })
            });
            let pom = read(dir, "pom.xml")?.and_then(|pom| {
                ["java.version", "maven.compiler.release"]
                    .iter()
                    .find_map(|tag| {
                        let start = pom.find(&format!("<{tag}>"))? + tag.len() + 2;
                        let end = pom[start..].find('<')? + start;
                        Some(pom[start..end].trim().to_owned())
                    })
            });
            properties
                .map(|v| (v, "system.properties".to_owned()))
                .or_else(|| pom.map(|v| (v, "pom.xml".to_owned())))
        }
        Runtime::Maven => wrapped(dir, ".mvn/wrapper/maven-wrapper.properties")?,
        Runtime::Gradle => wrapped(dir, "gradle/wrapper/gradle-wrapper.properties")?,
        Runtime::Dotnet => read(dir, "global.json")?
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|json| {
                json.pointer("/sdk/version")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .map(|v| (v, "global.json".to_owned())),
        Runtime::Rythme => read(dir, ".rythme-version")?
            .as_deref()
            .and_then(first_line)
            .map(|v| (v, ".rythme-version".to_owned())),
        Runtime::Facile => read(dir, ".facile-version")?
            .as_deref()
            .and_then(first_line)
            .map(|v| (v, ".facile-version".to_owned())),
        Runtime::Deno => match read(dir, ".deno-version")? {
            Some(text) => first_line(&text).map(|v| (v, ".deno-version".to_owned())),
            None => read(dir, ".dvmrc")?
                .as_deref()
                .and_then(first_line)
                .map(|v| (v, ".dvmrc".to_owned())),
        },
    };
    Ok(found)
}

/// The version that a wrapper of Maven or Gradle downloads, as `file` says:
/// `distributionUrl=…/gradle-9.2-bin.zip`.
fn wrapped(dir: &Path, file: &str) -> HostrixResult<Option<(String, String)>> {
    let said = read(dir, file)?.and_then(|text| {
        let url = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("distributionUrl"))?;
        let name = url.trim_end().rsplit('/').next()?;
        name.split('-')
            .find(|part| part.starts_with(|c: char| c.is_ascii_digit()))
            .map(str::to_owned)
    });
    Ok(said.map(|version| (version, file.to_owned())))
}

/// The versions of Elixir that the `mix.exs` of `text` accepts, as the others
/// say it: `~> 1.14 or ~> 1.15`. There is one major version: `~> 1.17` is any
/// from there.
fn mix(text: &str) -> Option<String> {
    let (_, rest) = text.split_once("elixir:")?;
    let asked = rest.trim_start().strip_prefix('"')?.split('"').next()?;
    let said: Vec<String> = asked
        .split(" or ")
        .map(|part| {
            let part = part.replace(" and ", ", ");
            match part.trim().strip_prefix("~>") {
                Some(version) if version.matches('.').count() == 1 && !version.contains(',') => {
                    format!(">={}", version.trim())
                }
                _ => part,
            }
        })
        .collect();
    let said = said.join(" || ");
    // Mix says what it does not accept: it is not for here to stop.
    said.parse::<Requirement>().ok().map(|_| said)
}

/// The last Node.js that the tools of the project in `dir` run on, or those of
/// its assets.
fn aged(dir: &Path) -> HostrixResult<Option<(u64, String)>> {
    if dir.join("package.json").is_file() {
        return aged::last_node(dir);
    }
    let mut last = aged::last_node(&dir.join("assets"))?;
    // An umbrella of Elixir.
    for app in std::fs::read_dir(dir.join("apps")).into_iter().flatten() {
        let found = aged::last_node(&app?.path().join("assets"))?;
        last = match (last, found) {
            (Some(one), Some(other)) => Some(if other.0 < one.0 { other } else { one }),
            (one, other) => one.or(other),
        };
    }
    Ok(last)
}

/// Whether the Elixir project in `dir`, or an application of its umbrella,
/// has its assets made by npm.
fn elixir_assets(dir: &Path) -> HostrixResult<bool> {
    const PACKAGE: &str = "assets/package.json";
    if dir.join(PACKAGE).is_file() {
        return Ok(true);
    }
    match std::fs::read_dir(dir.join("apps")) {
        Ok(found) => Ok(found
            .filter_map(Result::ok)
            .any(|app| app.path().join(PACKAGE).is_file())),
        Err(_) => Ok(false),
    }
}

/// The runtimes a project of `stack` needs, before what the files add.
fn needed(dir: &Path, stack: Stack) -> HostrixResult<Vec<Runtime>> {
    let has = |name: &str| dir.join(name).is_file();
    let package = read(dir, "package.json")?.unwrap_or_default();
    let bun = has("bun.lock") || has("bun.lockb") || package.contains("\"bun@");
    let frontend = has("package.json");
    let hugo = ["hugo.toml", "hugo.yaml", "hugo.yml", "hugo.json"]
        .into_iter()
        .any(has)
        || read(dir, "config.toml")?.is_some_and(|text| text.contains("baseURL"));
    // Python and Go have no use of Node.js but to build their assets.
    let assets = serde_json::from_str::<serde_json::Value>(&package)
        .is_ok_and(|package| package.pointer("/scripts/build").is_some());
    Ok(match stack {
        // Many tools of its projects start with `node` all the same.
        Stack::Node if bun => vec![Runtime::Bun, Runtime::Node],
        Stack::Node if !frontend && (has("deno.json") || has("deno.jsonc")) => {
            vec![Runtime::Deno]
        }
        Stack::Node => vec![Runtime::Node],
        Stack::Python if assets => vec![Runtime::Python, Runtime::Node],
        Stack::Python => vec![Runtime::Python],
        Stack::Rust => vec![Runtime::Rust],
        Stack::Go if assets => vec![Runtime::Go, Runtime::Node],
        Stack::Go => vec![Runtime::Go],
        Stack::Php if frontend => vec![Runtime::Php, Runtime::Node],
        Stack::Php => vec![Runtime::Php],
        Stack::Ruby if frontend => vec![Runtime::Ruby, Runtime::Node],
        Stack::Ruby => vec![Runtime::Ruby],
        Stack::Elixir if elixir_assets(dir)? => vec![Runtime::Elixir, Runtime::Node],
        Stack::Elixir => vec![Runtime::Elixir],
        // Their wrapper, when it is there, brings them.
        Stack::Java if has("pom.xml") && !has("mvnw") => vec![Runtime::Java, Runtime::Maven],
        Stack::Java if !has("pom.xml") && !has("gradlew") => {
            vec![Runtime::Java, Runtime::Gradle]
        }
        Stack::Java => vec![Runtime::Java],
        Stack::Dotnet => vec![Runtime::Dotnet],
        Stack::Rythme if has("app.ry") => vec![Runtime::Rythme, Runtime::Facile],
        Stack::Rythme => vec![Runtime::Rythme],
        // MkDocs, Pelican and Sphinx are made with Python.
        Stack::Static
            if ["mkdocs.yml", "mkdocs.yaml", "pelicanconf.py", "conf.py"]
                .into_iter()
                .any(has) =>
        {
            vec![Runtime::Python]
        }
        // Hugo comes with it where the server has none.
        Stack::Static if hugo => vec![Runtime::Python],
        // Jekyll, Middleman, nanoc.
        Stack::Static
            if has("Gemfile")
                && ["_config.yml", "config.rb", "nanoc.yaml", "nanoc.yml"]
                    .into_iter()
                    .any(has) =>
        {
            vec![Runtime::Ruby]
        }
        Stack::Static | Stack::Docker | Stack::Wasm => Vec::new(),
    })
}

/// As [`requests`], with the version `detected` in the build file of a .NET
/// or Gradle project when no other file says one.
pub fn requests_of(
    dir: &Path,
    stack: Stack,
    detected: Option<&str>,
) -> HostrixResult<Vec<RuntimeRequest>> {
    let mut found = requests(dir, stack)?;
    if let (Some(first), Some(version)) = (found.first_mut(), detected)
        && matches!(first.runtime, Runtime::Dotnet | Runtime::Java)
        && first.source == "default"
        && let Ok(requirement) = clean(first.runtime, version).parse()
    {
        first.requirement = requirement;
        first.source = "the build file".to_owned();
    }
    // The newest Gradle runs on Java 17 at least.
    let old = found.iter().any(|request| {
        request.runtime == Runtime::Java
            && (request.requirement.line()).is_some_and(|version| version.major < 17)
    });
    for request in &mut found {
        if old && request.runtime == Runtime::Gradle && request.source == "default" {
            request.requirement = "8".parse()?;
        }
    }
    Ok(found)
}

/// The runtimes the project in `dir` (of `stack`) needs, with the versions
/// it asks for.
pub fn requests(dir: &Path, stack: Stack) -> HostrixResult<Vec<RuntimeRequest>> {
    let shared = shared_pins(dir)?;
    let mut runtimes = needed(dir, stack)?;
    for runtime in shared.keys() {
        if !runtimes.contains(runtime) {
            runtimes.push(*runtime);
        }
    }
    let mut found = Vec::new();
    for runtime in runtimes {
        let (text, source) = match own_pin(dir, runtime)? {
            Some(pin) => pin,
            None => match shared.get(&runtime) {
                Some(pin) => pin.clone(),
                None if runtime.prefers_lts() => ("lts".to_owned(), "default".to_owned()),
                None => ("stable".to_owned(), "default".to_owned()),
            },
        };
        // Java 8 is called 1.8 too.
        let text = match text.strip_prefix("1.") {
            Some(rest) if runtime == Runtime::Java => rest.to_owned(),
            _ => text,
        };
        let mut requirement: Requirement =
            text.parse()
                .map_err(|e: hostrix_contracts::prelude::HostrixError| {
                    e.context(format!("the {runtime} version in {source}"))
                })?;
        let mut source = source;
        // Any version is accepted (`>=12`), and the newest would not do.
        if runtime == Runtime::Node
            && (source == "default" || requirement.line().is_none())
            && requirement.channel().is_none()
            && let Some((last, why)) = aged(dir)?
            && (source == "default" || requirement.matches(&Version::new(last, 99, 0)))
        {
            requirement = last.to_string().parse()?;
            source = why;
        }
        found.push(RuntimeRequest {
            runtime,
            requirement,
            source,
        });
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
