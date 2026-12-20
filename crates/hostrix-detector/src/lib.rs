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
//! - [`python`]: pip, Poetry, uv, Pipenv; Django, FastAPI, Flask….

use std::path::Path;

use hostrix_core::model::Detection;
use hostrix_core::ports::Detector;
use hostrix_core::prelude::HostrixResult;
use serde::{Deserialize, Serialize};

pub mod node;
pub mod python;
pub mod rust;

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
    /// The version of the runtime or toolchain the project asks for.
    pub runtime_version: Option<String>,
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

/// The Rust detector, through the port of the core.
#[derive(Debug, Clone, Copy, Default)]
pub struct RustDetector;

impl Detector for RustDetector {
    fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>> {
        Ok(rust::detect(dir)?.map(|finding| finding.detection))
    }
}

/// The Node.js detector, through the port of the core.
#[derive(Debug, Clone, Copy, Default)]
pub struct NodeDetector;

impl Detector for NodeDetector {
    fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>> {
        Ok(node::detect(dir)?.map(|finding| finding.detection))
    }
}

/// The Python detector, through the port of the core.
#[derive(Debug, Clone, Copy, Default)]
pub struct PythonDetector;

impl Detector for PythonDetector {
    fn detect(&self, dir: &Path) -> HostrixResult<Option<Detection>> {
        Ok(python::detect(dir)?.map(|finding| finding.detection))
    }
}

#[cfg(test)]
mod tests;
