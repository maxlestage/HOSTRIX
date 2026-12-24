//! The libraries a project asks for, read in its lock files.
//!
//! A lock file is the only place where the versions are written before the
//! build, whatever the tool. A project without one says nothing here: its
//! list is empty, and [`Parts::files`] too, which tells it from a project
//! that asks for nothing.

use std::collections::BTreeSet;
use std::path::Path;

use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// The largest lock file read.
const MAX_FILE: u64 = 32 * 1024 * 1024;

/// The most libraries kept for one project.
pub const MAX_PARTS: usize = 20_000;

/// How deep in a project a lock file is looked for.
const DEPTH: usize = 4;

/// The folders nobody writes by hand: what is in them comes from elsewhere.
const NOT_OURS: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    "dist",
    "build",
    "venv",
    "__pycache__",
    "site-packages",
];

/// Where a library comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ecosystem {
    /// The registry of npm.
    Npm,
    /// crates.io.
    Cargo,
    /// The modules of Go.
    Golang,
    /// The Python Package Index.
    Pypi,
}

impl Ecosystem {
    /// Its name in OSV.
    pub fn osv(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Cargo => "crates.io",
            Self::Golang => "Go",
            Self::Pypi => "PyPI",
        }
    }

    /// Its name in a package URL.
    pub fn purl(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Cargo => "cargo",
            Self::Golang => "golang",
            Self::Pypi => "pypi",
        }
    }
}

/// A library, in one version.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Part {
    /// Where it comes from.
    pub from: Ecosystem,
    /// Its name there.
    pub name: String,
    /// Its version.
    pub version: String,
}

impl Part {
    fn new(from: Ecosystem, name: &str, version: &str) -> Option<Self> {
        let fits = |text: &str, most: usize| {
            !text.is_empty() && text.len() <= most && text.chars().all(|c| c.is_ascii_graphic())
        };
        let name = match from {
            // The same library, however it is written (PEP 503).
            Ecosystem::Pypi => python_name(name),
            _ => name.to_owned(),
        };
        let version = version.trim();
        (fits(&name, 214) && fits(version, 128)).then(|| Self {
            from,
            name,
            version: version.to_owned(),
        })
    }

    /// Its package URL (`pkg:npm/%40scope/name@1.2.3`).
    pub fn purl(&self) -> String {
        let escaped = |text: &str| -> String {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~/".contains(&b);
            text.bytes()
                .map(|b| match b {
                    b if plain(b) => char::from(b).to_string(),
                    b => format!("%{b:02X}"),
                })
                .collect()
        };
        let (name, version) = (escaped(&self.name), escaped(&self.version));
        format!("pkg:{}/{name}@{version}", self.from.purl())
    }
}

fn python_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_ascii_lowercase().chars() {
        let dash = matches!(c, '-' | '_' | '.');
        if !dash {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out
}

/// What a project is made of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parts {
    /// The lock files read, from the root of the project.
    pub files: Vec<String>,
    /// The libraries, in order, once each.
    pub parts: BTreeSet<Part>,
    /// Whether there were more than are kept.
    #[serde(default)]
    pub cut: bool,
}

impl Parts {
    /// The SHA-256 of the list: two builds of the same libraries share it.
    pub fn digest(&self) -> String {
        let text = serde_json::to_vec(self).unwrap_or_default();
        let digest = Sha256::digest(text);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}

type Reader = fn(&str) -> HostrixResult<Vec<Option<Part>>>;

/// The lock files known, by name.
const READERS: &[(&str, Reader)] = &[
    ("package-lock.json", npm),
    ("npm-shrinkwrap.json", npm),
    ("pnpm-lock.yaml", pnpm),
    ("yarn.lock", yarn),
    ("Cargo.lock", cargo),
    ("go.mod", go),
    ("requirements.txt", requirements),
    ("poetry.lock", python_lock),
    ("uv.lock", python_lock),
    ("Pipfile.lock", pipenv),
];

/// Reads the lock files of the project in `dir`. One that cannot be read is
/// left out, and said in the journal: it never stops a build.
pub fn read(dir: &Path) -> HostrixResult<Parts> {
    let mut found = Parts::default();
    walk(dir, dir, DEPTH, &mut found)?;
    found.files.sort();
    Ok(found)
}

fn walk(root: &Path, dir: &Path, deeper: usize, found: &mut Parts) -> HostrixResult<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // A link is not followed: it may leave the project.
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if deeper > 0 && !name.starts_with('.') && !NOT_OURS.contains(&name) {
                walk(root, &entry.path(), deeper - 1, found)?;
            }
            continue;
        }
        let reader = READERS.iter().find(|(known, _)| *known == name);
        let (true, Some((_, reader))) = (kind.is_file(), reader) else {
            continue;
        };
        let path = entry.path();
        let shown = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if entry.metadata()?.len() > MAX_FILE {
            tracing::warn!(file = shown, "a lock file too large is not read");
            continue;
        }
        let parts = std::fs::read_to_string(&path).map_err(HostrixError::from);
        match parts.and_then(|text| reader(&text)) {
            Ok(parts) => {
                found.files.push(shown);
                for part in parts.into_iter().flatten() {
                    if found.parts.len() >= MAX_PARTS && !found.parts.contains(&part) {
                        found.cut = true;
                        break;
                    }
                    found.parts.insert(part);
                }
            }
            Err(error) => tracing::warn!(file = shown, %error, "a lock file is not read"),
        }
    }
    Ok(())
}

fn unread(error: impl std::fmt::Display) -> HostrixError {
    HostrixError::invalid(format!("not a lock file: {error}"))
}

fn npm(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    fn first(all: &Value, out: &mut Vec<Option<Part>>, deeper: usize) {
        for (name, one) in all.as_object().into_iter().flatten() {
            let version = one["version"].as_str().unwrap_or_default();
            // An address, or an alias (`npm:other@1.0.0`).
            let (name, version) = match version.strip_prefix("npm:") {
                Some(other) => other.rsplit_once('@').unwrap_or((other, "")),
                None => (name.as_str(), version),
            };
            if version.starts_with(|c: char| c.is_ascii_digit()) {
                out.push(Part::new(Ecosystem::Npm, name, version));
            }
            if deeper > 0 {
                first(&one["dependencies"], out, deeper - 1);
            }
        }
    }
    let lock: Value = serde_json::from_str(text).map_err(unread)?;
    let mut out = Vec::new();
    let Some(packages) = lock["packages"].as_object() else {
        first(&lock["dependencies"], &mut out, 50);
        return Ok(out);
    };
    for (path, one) in packages {
        // The project itself, and those linked from it.
        let Some((_, installed)) = path.rsplit_once("node_modules/") else {
            continue;
        };
        if one["link"] == true {
            continue;
        }
        let name = one["name"].as_str().unwrap_or(installed);
        let version = one["version"].as_str().unwrap_or_default();
        out.push(Part::new(Ecosystem::Npm, name, version));
    }
    Ok(out)
}

/// `name@1.2.3(peer@1)`, `/name@1.2.3`, `/name/1.2.3_peer@1`.
fn pnpm(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            inside = line.trim_end() == "packages:";
            continue;
        }
        // Two spaces: the keys of `packages`.
        let key = line
            .strip_prefix("  ")
            .filter(|rest| !rest.starts_with(' '));
        let (true, Some(key)) = (inside, key) else {
            continue;
        };
        let Some((key, _)) = key.trim_end().rsplit_once(':') else {
            continue;
        };
        let key = key.trim_matches(['\'', '"']).trim_start_matches('/');
        let key = key.split('(').next().unwrap_or(key);
        // The first `@` may be the one of a scope.
        let at = key.get(1..).and_then(|rest| rest.find('@')).map(|i| i + 1);
        // Before pnpm 8, a slash; the `@` may then be the one of a peer.
        let of_peer = |before: &str| {
            before.rsplit_once('/').is_some_and(|(_, last)| {
                last.starts_with(|c: char| c.is_ascii_digit()) && last.contains('_')
            })
        };
        let split = match at {
            Some(at) if !of_peer(&key[..at]) => Some((&key[..at], &key[at + 1..])),
            _ => key
                .rsplit_once('/')
                .map(|(name, version)| (name, version.split('_').next().unwrap_or(version))),
        };
        if let Some((name, version)) = split
            && version.starts_with(|c: char| c.is_ascii_digit())
        {
            out.push(Part::new(Ecosystem::Npm, name, version));
        }
    }
    Ok(out)
}

fn yarn(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let mut out = Vec::new();
    let mut name = None;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            // `"@scope/a@^1.0.0", "@scope/a@npm:^1.1.0":`; the first says it.
            let first = line.trim_end_matches(':').split(',').next();
            let first = first.unwrap_or_default().trim().trim_matches('"');
            let at = first.get(1..).and_then(|rest| rest.find('@'));
            name = at.map(|at| {
                let (name, asked) = (&first[..=at], &first[at + 2..]);
                // An alias: the library it stands for.
                let other = asked.strip_prefix("npm:").and_then(|o| {
                    let at = o.get(1..)?.find('@')?;
                    Some(&o[..=at])
                });
                (other.unwrap_or(name).to_owned(), asked.to_owned())
            });
            continue;
        }
        let Some(version) = line.strip_prefix("  version") else {
            continue;
        };
        let version = version.trim_start_matches(':').trim().trim_matches('"');
        if let Some((name, asked)) = name.take() {
            // The project itself, and what is beside it.
            let ours = ["workspace:", "link:", "portal:", "file:"];
            if !ours.iter().any(|kind| asked.starts_with(kind)) {
                out.push(Part::new(Ecosystem::Npm, &name, version));
            }
        }
    }
    Ok(out)
}

fn packages(text: &str) -> HostrixResult<Vec<toml::Value>> {
    let mut lock: toml::Table = toml::from_str(text).map_err(unread)?;
    match lock.remove("package") {
        Some(toml::Value::Array(all)) => Ok(all),
        _ => Ok(Vec::new()),
    }
}

fn text_of<'a>(package: &'a toml::Value, key: &str) -> &'a str {
    let text = package.get(key).and_then(toml::Value::as_str);
    text.unwrap_or_default()
}

fn cargo(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let all = packages(text)?;
    // Without a source, it is in the project.
    let from = all
        .iter()
        .filter(|p| text_of(p, "source").starts_with("registry+"));
    Ok(from
        .map(|p| Part::new(Ecosystem::Cargo, text_of(p, "name"), text_of(p, "version")))
        .collect())
}

fn python_lock(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let all = packages(text)?;
    let ours = |package: &&toml::Value| {
        let source = package.get("source");
        let local = |kind| source.is_some_and(|s| s.get(kind).is_some());
        !["virtual", "editable", "directory", "path"]
            .into_iter()
            .any(local)
    };
    Ok(all
        .iter()
        .filter(ours)
        .map(|p| Part::new(Ecosystem::Pypi, text_of(p, "name"), text_of(p, "version")))
        .collect())
}

fn pipenv(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let lock: Value = serde_json::from_str(text).map_err(unread)?;
    let sections = ["default", "develop"].map(|section| &lock[section]);
    let all = sections.into_iter().filter_map(Value::as_object).flatten();
    Ok(all
        .map(|(name, one)| {
            let version = one["version"].as_str()?.strip_prefix("==")?;
            Part::new(Ecosystem::Pypi, name, version)
        })
        .collect())
}

/// The versions asked for exactly: nothing says what the others will be.
fn requirements(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let part = |line: &str| {
        let line = line.split(['#', ';']).next()?.trim();
        let (name, version) = line.split_once("==")?;
        let name = name.split('[').next()?;
        let version = version.trim_start_matches('=').split([' ', '\\', ',']);
        let version = version.map(str::trim).find(|v| !v.is_empty())?;
        (!version.contains('*'))
            .then(|| Part::new(Ecosystem::Pypi, name, version))
            .flatten()
    };
    Ok(text.lines().map(part).collect())
}

/// What `go.mod` asks for: since Go 1.17, everything that is linked.
fn go(text: &str) -> HostrixResult<Vec<Option<Part>>> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or_default().trim();
        let asked = match line.strip_prefix("require") {
            Some(rest) if rest.trim() == "(" => {
                inside = true;
                continue;
            }
            Some(rest) if rest.starts_with([' ', '\t']) => rest.trim(),
            _ if inside && line == ")" => {
                inside = false;
                continue;
            }
            _ if inside => line,
            _ => continue,
        };
        if let Some((name, version)) = asked.split_once(char::is_whitespace) {
            let version = version.trim().trim_start_matches('v');
            out.push(Part::new(Ecosystem::Golang, name, version));
        }
    }
    Ok(out)
}
