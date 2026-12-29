//! # Hostrix hostrix-detector
//!
//! Recognizes what a project is from its files, and says why, so that a
//! repository deploys without configuration.
//!
//! Each technology has its detector; a [`Finding`] carries the
//! [`Detection`] (stack, framework, confidence, reasons) and the
//! [`Hints`] for building and running it, which the manifest of the
//! application can still override.
//!
//! - [`rust`]: `Cargo.toml`, workspaces, the binary to launch;
//! - [`node`]: `package.json`, the package manager, the framework;
//! - [`python`]: pip, Poetry, uv, Pipenv; Django, FastAPI, Flask…;
//! - [`go`]: `go.mod`, the program under `cmd/`;
//! - [`php`]: Composer, Laravel, Symfony;
//! - [`ruby`]: Bundler, Rails, Rack;
//! - [`elixir`]: Mix, Phoenix, umbrellas;
//! - [`java`]: Maven, Gradle, Spring Boot, Quarkus, Micronaut;
//! - [`dotnet`]: `.csproj`, ASP.NET Core;
//! - [`rythme`]: Facile applications and Rythme programs;
//! - [`wasm`]: a WebAssembly component, hosted as a function;
//! - [`docker`]: a `Dockerfile`, its port and health check;
//! - [`static_site`]: plain files, Hugo, Zola, Jekyll, MkDocs.
//!
//! [`analysis::analyze`] runs them all on a repository, monorepos
//! included, chooses, and explains the choice; [`needs`] reads what the
//! chosen project expects around it (variables, storage, services,
//! resources), to be proposed, and [`packages`] what it needs of the system.

use std::path::Path;

use hostrix_contracts::model::Detection;
use hostrix_contracts::ports::Detector;
use hostrix_contracts::prelude::HostrixResult;
use serde::{Deserialize, Serialize};

pub use analysis::{Analysis, Candidate, analyze};

pub mod analysis;
pub mod beside;
pub mod compose;
pub mod deno;
pub mod docker;
pub mod dotnet;
pub mod elixir;
pub mod go;
pub mod hosts;
pub mod java;
pub mod migrations;
pub mod needs;
pub mod node;
pub(crate) mod nx;
pub mod packages;
pub mod php;
pub mod python;
pub mod ruby;
pub mod rust;
pub mod rythme;
pub mod static_site;
pub mod wasm;
pub mod workspace;

/// How to build and run what was detected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hints {
    /// The build command, run in the project directory.
    pub build: Option<String>,
    /// The command that starts the application.
    pub run: Option<String>,
    /// What the build produces, relative to the project.
    pub output: Option<String>,
    /// The port the application listens on, when it is fixed.
    pub port: Option<u16>,
    /// The HTTP path that answers when the application is well.
    pub health: Option<String>,
    /// The version of the runtime or toolchain the project asks for.
    pub runtime_version: Option<String>,
    /// The WebAssembly component to host as a function, relative to the
    /// project, when it is one.
    #[serde(default)]
    pub function: Option<String>,
    /// The Dockerfile that makes its image, when it is not at the root under
    /// its usual name.
    #[serde(default)]
    pub dockerfile: Option<String>,
    /// The stage of this Dockerfile that makes it, when it is not the last.
    #[serde(default)]
    pub target: Option<String>,
}

/// What a detector found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// The technology, the framework, how sure, and why.
    pub detection: Detection,
    /// How to build and run it.
    pub hints: Hints,
}

/// Reads a file of the project, `None` when it is missing; files larger
/// than 1 MiB are not read.
pub(crate) fn read_text(dir: &Path, name: &str) -> HostrixResult<Option<String>> {
    let path = dir.join(name);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return Ok(None);
    }
    Ok(String::from_utf8(std::fs::read(path)?).ok())
}

/// The files directly in `dir` whose name ends with `suffix`, sorted.
pub(crate) fn files_ending(dir: &Path, suffix: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(suffix))
        .collect();
    found.sort();
    found
}

/// The processes of a `Procfile`, in its order: their name and their command.
pub(crate) fn procfile(dir: &Path) -> HostrixResult<Vec<(String, String)>> {
    let text = read_text(dir, "Procfile")?.unwrap_or_default();
    Ok(text
        .lines()
        .filter_map(|line| line.trim().split_once(':'))
        .map(|(name, command)| (name.trim().to_owned(), command.trim().to_owned()))
        .filter(|(name, command)| {
            !command.is_empty() && hostrix_contracts::model::is_process_name(name)
        })
        .collect())
}

/// The command of the `web:` process of a `Procfile`.
pub(crate) fn procfile_web(dir: &Path) -> HostrixResult<Option<String>> {
    let web = procfile(dir)?.into_iter().find(|(name, _)| name == "web");
    Ok(web.map(|(_, command)| command))
}

/// Detectors usable through the port of the core.
macro_rules! detectors {
    ($($name:ident => $module:ident, $label:literal;)*) => {$(
        #[doc = concat!("The ", $label, " detector, through the port of the core.")]
        #[derive(Debug, Clone, Copy, Default)]
        pub struct $name;

        impl Detector for $name {
            fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>> {
                Ok($module::detect(dir)?.map(|finding| finding.detection))
            }
        }
    )*};
}

detectors! {
    RustDetector => rust, "Rust";
    NodeDetector => node, "Node.js";
    PythonDetector => python, "Python";
    GoDetector => go, "Go";
    PhpDetector => php, "PHP";
    RubyDetector => ruby, "Ruby";
    ElixirDetector => elixir, "Elixir";
    JavaDetector => java, "Java";
    DotnetDetector => dotnet, ".NET";
    RythmeDetector => rythme, "Rythme and Facile";
    DockerDetector => docker, "Dockerfile";
    WasmDetector => wasm, "WebAssembly";
    StaticDetector => static_site, "static site";
}

#[cfg(test)]
mod tests;
