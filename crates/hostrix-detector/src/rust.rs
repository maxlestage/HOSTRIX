//! Rust projects: a `Cargo.toml` at the root of the project.
//!
//! The detector reads the package or the workspace (its members, `dir/*`
//! patterns and `exclude` included), finds every binary (`[[bin]]`,
//! `src/main.rs`, `src/bin/`), and chooses the one to launch:
//!
//! 1. the only binary, when there is one;
//! 2. `workspace.metadata.hostrix.bin` or `package.metadata.hostrix.bin`,
//!    else the `default-run` of the root package;
//! 3. the binary named like the root package or the directory.
//!
//! Otherwise the choice is left to the manifest (`run.command`), and the
//! candidates are listed in the reasons. The framework comes from the
//! dependencies of the chosen package, the toolchain from
//! `rust-toolchain.toml`, `rust-toolchain` or `rust-version`.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, read_text};

/// Web frameworks, by the crate that gives them away, most specific first.
const FRAMEWORKS: &[(&str, &str)] = &[
    ("loco-rs", "loco"),
    ("leptos", "leptos"),
    ("dioxus", "dioxus"),
    ("paquets", "paquets"),
    ("vitesse", "vitesse"),
    ("axum", "axum"),
    ("actix-web", "actix-web"),
    ("rocket", "rocket"),
    ("poem", "poem"),
    ("salvo", "salvo"),
    ("warp", "warp"),
    ("tide", "tide"),
    ("hyper", "hyper"),
];

/// A package of the project.
#[derive(Debug, Clone)]
struct Package {
    name: String,
    /// Relative to the project, `.` for the root.
    dir: String,
    bins: Vec<String>,
    default_run: Option<String>,
    hostrix_bin: Option<String>,
    rust_version: Option<String>,
    dependencies: Vec<String>,
}

/// A binary, and the package it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Binary {
    name: String,
    package: String,
}

fn table<'a>(value: &'a toml::Value, key: &str) -> Option<&'a toml::Table> {
    value.get(key).and_then(toml::Value::as_table)
}

fn string(value: &toml::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
}

/// Reads the package of the `Cargo.toml` in `dir`, `None` without one.
fn package(project: &Path, dir: &str, manifest: &toml::Value) -> HostrixResult<Option<Package>> {
    let Some(pkg) = manifest.get("package") else {
        return Ok(None);
    };
    let Some(name) = string(pkg, "name") else {
        return Ok(None);
    };
    let root = project.join(dir);
    let mut bins = Vec::new();
    for bin in manifest
        .get("bin")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(bin_name) = string(bin, "name") {
            bins.push(bin_name);
        }
    }
    let autobins = pkg
        .get("autobins")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    if autobins {
        if root.join("src/main.rs").is_file() && !bins.contains(&name) {
            bins.push(name.clone());
        }
        if let Ok(entries) = std::fs::read_dir(root.join("src/bin")) {
            let mut found: Vec<String> = entries
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let path = entry.path();
                    let file_name = entry.file_name().to_string_lossy().into_owned();
                    if path.is_file() {
                        file_name.strip_suffix(".rs").map(str::to_owned)
                    } else if path.join("main.rs").is_file() {
                        Some(file_name)
                    } else {
                        None
                    }
                })
                .collect();
            found.sort();
            for bin in found {
                if !bins.contains(&bin) {
                    bins.push(bin);
                }
            }
        }
    }
    let mut dependencies = Vec::new();
    if let Some(deps) = table(manifest, "dependencies") {
        for (dep, spec) in deps {
            // `name = { package = "real-name" }` renames a crate.
            let real = spec
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(dep);
            dependencies.push(real.to_owned());
        }
    }
    let hostrix_bin = pkg
        .get("metadata")
        .and_then(|m| m.get("hostrix"))
        .and_then(|h| string(h, "bin"));
    Ok(Some(Package {
        name,
        dir: dir.to_owned(),
        bins,
        default_run: string(pkg, "default-run"),
        hostrix_bin,
        rust_version: string(pkg, "rust-version"),
        dependencies,
    }))
}

/// The member directories of a workspace, `dir/*` patterns expanded.
fn members(project: &Path, workspace: &toml::Value) -> Vec<String> {
    let list = |key: &str| -> Vec<String> {
        workspace
            .get(key)
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .map(|s| s.trim_end_matches('/').to_owned())
            .collect()
    };
    let excluded = list("exclude");
    let mut found = Vec::new();
    for member in list("members") {
        if member.contains("..") || member.starts_with('/') {
            continue;
        }
        if let Some(parent) = member.strip_suffix("/*") {
            let mut dirs: Vec<String> = std::fs::read_dir(project.join(parent))
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .filter(|e| e.path().join("Cargo.toml").is_file())
                .map(|e| format!("{parent}/{}", e.file_name().to_string_lossy()))
                .collect();
            dirs.sort();
            found.extend(dirs);
        } else if !member.contains(['*', '?', '[']) {
            found.push(member);
        }
    }
    found.retain(|m| !excluded.contains(m));
    found.dedup();
    found
}

/// The toolchain the project pins.
fn toolchain(dir: &Path) -> HostrixResult<Option<String>> {
    if let Some(text) = read_text(dir, "rust-toolchain.toml")?
        && let Ok(value) = text.parse::<toml::Table>()
        && let Some(channel) = value
            .get("toolchain")
            .and_then(|t| t.get("channel"))
            .and_then(toml::Value::as_str)
    {
        return Ok(Some(channel.to_owned()));
    }
    if let Some(text) = read_text(dir, "rust-toolchain")? {
        let line = text.lines().next().unwrap_or_default().trim();
        if !line.is_empty() && !line.starts_with('[') {
            return Ok(Some(line.to_owned()));
        }
    }
    Ok(None)
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let Some(text) = read_text(dir, "Cargo.toml")? else {
        return Ok(None);
    };
    let mut reasons = vec!["Cargo.toml".to_owned()];
    let manifest: toml::Value = match text.parse::<toml::Table>() {
        Ok(table) => toml::Value::Table(table),
        Err(e) => {
            reasons.push(format!(
                "Cargo.toml cannot be read: {}",
                first_line(&e.to_string())
            ));
            return Ok(Some(Finding {
                detection: Detection {
                    stack: Stack::Rust,
                    framework: None,
                    confidence: 40,
                    reasons,
                },
                hints: Hints::default(),
            }));
        }
    };

    let mut packages = Vec::new();
    if let Some(root) = package(dir, ".", &manifest)? {
        packages.push(root);
    }
    if let Some(workspace) = manifest.get("workspace") {
        let members = members(dir, workspace);
        reasons.push(format!("a workspace of {} members", members.len()));
        for member in members {
            if member == "." {
                continue;
            }
            let Some(text) = read_text(&dir.join(&member), "Cargo.toml")? else {
                continue;
            };
            if let Ok(table) = text.parse::<toml::Table>()
                && let Some(pkg) = package(dir, &member, &toml::Value::Table(table))?
            {
                packages.push(pkg);
            }
        }
    }

    let binaries: Vec<Binary> = packages
        .iter()
        .flat_map(|p| {
            p.bins.iter().map(|b| Binary {
                name: b.clone(),
                package: p.name.clone(),
            })
        })
        .collect();
    let root = packages.iter().find(|p| p.dir == ".");
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let named = |name: &str| binaries.iter().find(|b| b.name == name).cloned();
    let workspace_bin = manifest
        .get("workspace")
        .and_then(|w| w.get("metadata"))
        .and_then(|m| m.get("hostrix"))
        .and_then(|h| string(h, "bin"));
    let (chosen, why, confidence) = if binaries.len() == 1 {
        (Some(binaries[0].clone()), "the only binary".to_owned(), 95)
    } else if let Some(bin) = workspace_bin.as_deref().and_then(named) {
        (Some(bin), "workspace.metadata.hostrix.bin".to_owned(), 95)
    } else if let Some(bin) = packages
        .iter()
        .find_map(|p| p.hostrix_bin.as_deref().and_then(named))
    {
        (Some(bin), "package.metadata.hostrix.bin".to_owned(), 95)
    } else if let Some(bin) = root.and_then(|r| r.default_run.as_deref()).and_then(named) {
        (Some(bin), "the default-run of the package".to_owned(), 90)
    } else if let Some(bin) = root.map(|r| r.name.as_str()).and_then(named) {
        (Some(bin), "named like the package".to_owned(), 75)
    } else if let Some(bin) = named(&dir_name) {
        (Some(bin), "named like the directory".to_owned(), 70)
    } else if binaries.is_empty() {
        (None, String::new(), 30)
    } else {
        (None, String::new(), 50)
    };

    let mut hints = Hints::default();
    let lock = dir.join("Cargo.lock").is_file();
    match &chosen {
        Some(bin) => {
            reasons.push(format!("binary `{}`: {why}", bin.name));
            let mut build = String::from("cargo build --release");
            if lock {
                build.push_str(" --locked");
            }
            if packages.len() > 1 {
                build.push_str(&format!(" -p {}", bin.package));
            }
            build.push_str(&format!(" --bin {}", bin.name));
            hints.build = Some(build);
            hints.output = Some(format!("target/release/{}", bin.name));
            hints.run = Some(format!("./target/release/{}", bin.name));
        }
        None if binaries.is_empty() => {
            reasons.push("no binary: a library has nothing to run".to_owned());
        }
        None => {
            let names: Vec<_> = binaries.iter().map(|b| format!("`{}`", b.name)).collect();
            reasons.push(format!(
                "several binaries ({}): choose one with run.command in hostrix.toml or [workspace.metadata.hostrix] bin",
                names.join(", ")
            ));
        }
    }
    if lock {
        reasons.push("Cargo.lock: the versions are pinned".to_owned());
    }

    let package_of_choice = chosen
        .as_ref()
        .and_then(|bin| packages.iter().find(|p| p.name == bin.package))
        .or(root);
    let framework = package_of_choice.and_then(|p| {
        FRAMEWORKS
            .iter()
            .find(|(krate, _)| p.dependencies.iter().any(|d| d == krate))
            .map(|(krate, name)| (krate, name.to_string()))
    });
    if let Some((krate, _)) = &framework {
        reasons.push(format!("depends on {krate}"));
    }

    hints.runtime_version = match toolchain(dir)? {
        Some(channel) => {
            reasons.push(format!("toolchain {channel} (rust-toolchain)"));
            Some(channel)
        }
        None => package_of_choice
            .and_then(|p| p.rust_version.clone())
            .inspect(|version| reasons.push(format!("rust-version {version}"))),
    };

    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Rust,
            framework: framework.map(|(_, name)| name),
            confidence,
            reasons,
        },
        hints,
    }))
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}
