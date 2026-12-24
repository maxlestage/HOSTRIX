//! # Hostrix hostrix-templates
//!
//! Projects ready to deploy (the `templates/` folder of the repository,
//! built into HOSTRIX): each listens on `$PORT`, answers `/health` and
//! stops cleanly when HOSTRIX stops it. [`write()`] puts one into a folder,
//! to push to a repository; `GET /v1/templates` lists them.
//!
//! [`service`] holds what is installed without a repository: the services of
//! the catalogue, and the infrastructures made of them; [`check`] reads a
//! service before it is.

use std::path::Path;

use hostrix_contracts::model::Stack;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::Serialize;

pub mod check;
pub mod service;

/// A project ready to deploy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Template {
    /// Its name (`rust-api`).
    pub name: &'static str,
    /// What it is, for people.
    pub title: &'static str,
    /// What HOSTRIX recognizes it as.
    pub stack: Stack,
    /// Its files: their path in the project, and their content.
    #[serde(skip)]
    pub files: &'static [(&'static str, &'static str)],
}

impl Template {
    /// The paths of its files.
    pub fn paths(&self) -> Vec<&'static str> {
        self.files.iter().map(|(path, _)| *path).collect()
    }
}

mod built {
    include!(concat!(env!("OUT_DIR"), "/templates.rs"));
}

/// The files of the template `name`, as built in.
const fn files_of(name: &str) -> &'static [(&'static str, &'static str)] {
    let mut at = 0;
    while at < built::FILES.len() {
        let (found, files) = built::FILES[at];
        if found.len() == name.len() && const_eq(found.as_bytes(), name.as_bytes()) {
            return files;
        }
        at += 1;
    }
    &[]
}

const fn const_eq(a: &[u8], b: &[u8]) -> bool {
    let mut at = 0;
    while at < a.len() {
        if a[at] != b[at] {
            return false;
        }
        at += 1;
    }
    true
}

/// Every template.
pub const TEMPLATES: &[Template] = &[
    Template {
        name: "rust-api",
        title: "An HTTP API in Rust (axum)",
        stack: Stack::Rust,
        files: files_of("rust-api"),
    },
    Template {
        name: "node-api",
        title: "An HTTP API in Node.js, without dependencies",
        stack: Stack::Node,
        files: files_of("node-api"),
    },
    Template {
        name: "python-api",
        title: "An HTTP API in Python (Flask, served by gunicorn)",
        stack: Stack::Python,
        files: files_of("python-api"),
    },
    Template {
        name: "go-api",
        title: "An HTTP API in Go, without dependencies",
        stack: Stack::Go,
        files: files_of("go-api"),
    },
    Template {
        name: "php-site",
        title: "A PHP site, served by PHP's own server",
        stack: Stack::Php,
        files: files_of("php-site"),
    },
    Template {
        name: "static-site",
        title: "Plain files, served as they are",
        stack: Stack::Static,
        files: files_of("static-site"),
    },
    Template {
        name: "rythme-app",
        title: "A Facile application, in Rythme",
        stack: Stack::Rythme,
        files: files_of("rythme-app"),
    },
    Template {
        name: "rust-function",
        title: "A function in Rust, compiled to WebAssembly",
        stack: Stack::Rust,
        files: files_of("rust-function"),
    },
];

/// The template named `name`.
pub fn get(name: &str) -> HostrixResult<&'static Template> {
    TEMPLATES
        .iter()
        .find(|t| t.name == name)
        .ok_or_else(|| HostrixError::not_found("template", name))
}

/// Writes the template `name` into `dir` (made when missing); refuses
/// rather than overwrite a file already there. Answers the paths written.
pub fn write(name: &str, dir: &Path) -> HostrixResult<Vec<&'static str>> {
    let template = get(name)?;
    for (path, _) in template.files {
        if dir.join(path).exists() {
            return Err(HostrixError::Conflict(format!(
                "{} is already there: write the template into an empty folder",
                dir.join(path).display()
            )));
        }
    }
    for (path, content) in template.files {
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(target, content)?;
    }
    Ok(template.paths())
}

#[cfg(test)]
mod tests;
