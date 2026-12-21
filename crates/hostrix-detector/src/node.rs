//! Node.js projects: a `package.json` at the root of the project.
//!
//! - the package manager comes from `packageManager` (`pnpm@9.12.0`), else
//!   from the lockfile (`bun.lock(b)`, `pnpm-lock.yaml`, `yarn.lock`,
//!   `package-lock.json`), else npm;
//! - the framework from the dependencies, the most specific first (Next
//!   before React, Nuxt before Vue…);
//! - the build is the install of the dependencies, then the `build`
//!   script when there is one;
//! - the start is what the framework runs in production, else the `start`
//!   script, else `node` on `main` or on a usual entry file. A site built
//!   to plain files (Vite, Astro without a server adapter, Gatsby…) has no
//!   start: its output is served as it is;
//! - the Node.js version from `engines.node`, `.nvmrc` or `.node-version`.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::{Finding, Hints, read_text};

/// A package manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    /// npm.
    Npm,
    /// pnpm.
    Pnpm,
    /// Yarn (classic, or Berry with `.yarnrc.yml`).
    Yarn,
    /// Bun.
    Bun,
}

impl PackageManager {
    /// Its command.
    pub const fn command(self) -> &'static str {
        match self {
            PackageManager::Npm => "npm",
            PackageManager::Pnpm => "pnpm",
            PackageManager::Yarn => "yarn",
            PackageManager::Bun => "bun",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "npm" => Some(PackageManager::Npm),
            "pnpm" => Some(PackageManager::Pnpm),
            "yarn" => Some(PackageManager::Yarn),
            "bun" => Some(PackageManager::Bun),
            _ => None,
        }
    }

    /// Runs the script `name`.
    pub fn run(self, name: &str) -> String {
        match self {
            PackageManager::Yarn => format!("yarn {name}"),
            other => format!("{} run {name}", other.command()),
        }
    }
}

/// How a framework is built and started.
struct Framework {
    /// Its name.
    name: &'static str,
    /// The package that gives it away.
    package: &'static str,
    /// What the build produces.
    output: Option<&'static str>,
    /// How it starts in production; `None` when its output is plain files.
    start: Start,
}

#[derive(Clone, Copy)]
enum Start {
    /// The `start` script.
    Script,
    /// A fixed command.
    Command(&'static str),
    /// Plain files: nothing to start.
    Static,
}

/// The most specific first.
const FRAMEWORKS: &[Framework] = &[
    Framework {
        name: "next",
        package: "next",
        output: Some(".next"),
        start: Start::Script,
    },
    Framework {
        name: "nuxt",
        package: "nuxt",
        output: Some(".output"),
        start: Start::Command("node .output/server/index.mjs"),
    },
    Framework {
        name: "remix",
        package: "@remix-run/node",
        output: Some("build"),
        start: Start::Script,
    },
    Framework {
        name: "react-router",
        package: "@react-router/node",
        output: Some("build"),
        start: Start::Script,
    },
    Framework {
        name: "sveltekit",
        package: "@sveltejs/kit",
        output: Some("build"),
        start: Start::Command("node build"),
    },
    Framework {
        name: "astro",
        package: "astro",
        output: Some("dist"),
        start: Start::Static,
    },
    Framework {
        name: "nest",
        package: "@nestjs/core",
        output: Some("dist"),
        start: Start::Command("node dist/main.js"),
    },
    Framework {
        name: "gatsby",
        package: "gatsby",
        output: Some("public"),
        start: Start::Static,
    },
    Framework {
        name: "angular",
        package: "@angular/core",
        output: Some("dist"),
        start: Start::Static,
    },
    Framework {
        name: "create-react-app",
        package: "react-scripts",
        output: Some("build"),
        start: Start::Static,
    },
    Framework {
        name: "vite",
        package: "vite",
        output: Some("dist"),
        start: Start::Static,
    },
    Framework {
        name: "express",
        package: "express",
        output: None,
        start: Start::Script,
    },
    Framework {
        name: "fastify",
        package: "fastify",
        output: None,
        start: Start::Script,
    },
    Framework {
        name: "hono",
        package: "hono",
        output: None,
        start: Start::Script,
    },
    Framework {
        name: "koa",
        package: "koa",
        output: None,
        start: Start::Script,
    },
    Framework {
        name: "hapi",
        package: "@hapi/hapi",
        output: None,
        start: Start::Script,
    },
];

/// Usual entry files of a plain Node.js server.
const ENTRIES: &[&str] = &[
    "server.js",
    "index.js",
    "app.js",
    "main.js",
    "server.mjs",
    "index.mjs",
];

fn has_dependency(package: &Value, name: &str) -> bool {
    ["dependencies", "devDependencies"]
        .iter()
        .any(|key| package.get(key).and_then(|d| d.get(name)).is_some())
}

fn script<'a>(package: &'a Value, name: &str) -> Option<&'a str> {
    package
        .get("scripts")
        .and_then(|s| s.get(name))
        .and_then(Value::as_str)
}

/// The package manager, and why.
fn package_manager(dir: &Path, package: &Value) -> (PackageManager, String) {
    if let Some(field) = package.get("packageManager").and_then(Value::as_str) {
        let name = field.split('@').next().unwrap_or_default();
        if let Some(pm) = PackageManager::from_name(name) {
            let shown = field.split('+').next().unwrap_or(field);
            return (pm, format!("packageManager {shown}"));
        }
    }
    for (file, pm) in [
        ("bun.lock", PackageManager::Bun),
        ("bun.lockb", PackageManager::Bun),
        ("pnpm-lock.yaml", PackageManager::Pnpm),
        ("yarn.lock", PackageManager::Yarn),
        ("package-lock.json", PackageManager::Npm),
        ("npm-shrinkwrap.json", PackageManager::Npm),
    ] {
        if dir.join(file).is_file() {
            return (pm, file.to_owned());
        }
    }
    (PackageManager::Npm, "no lockfile: npm".to_owned())
}

/// The command installing the dependencies exactly as locked.
fn install(dir: &Path, pm: PackageManager) -> String {
    let locked = |file: &str| dir.join(file).is_file();
    match pm {
        PackageManager::Npm if locked("package-lock.json") || locked("npm-shrinkwrap.json") => {
            "npm ci".to_owned()
        }
        PackageManager::Npm => "npm install".to_owned(),
        PackageManager::Pnpm => "pnpm install --frozen-lockfile".to_owned(),
        PackageManager::Yarn if dir.join(".yarnrc.yml").is_file() => {
            "yarn install --immutable".to_owned()
        }
        PackageManager::Yarn => "yarn install --frozen-lockfile".to_owned(),
        PackageManager::Bun => "bun install --frozen-lockfile".to_owned(),
    }
}

/// The Node.js version the project asks for.
fn node_version(dir: &Path, package: &Value) -> HostrixResult<Option<(String, String)>> {
    if let Some(engines) = package
        .get("engines")
        .and_then(|e| e.get("node"))
        .and_then(Value::as_str)
    {
        return Ok(Some((
            engines.to_owned(),
            format!("engines.node {engines}"),
        )));
    }
    for file in [".nvmrc", ".node-version"] {
        if let Some(text) = read_text(dir, file)? {
            let version = text.lines().next().unwrap_or_default().trim();
            if !version.is_empty() {
                let version = version.trim_start_matches('v').to_owned();
                return Ok(Some((version.clone(), format!("{file} {version}"))));
            }
        }
    }
    Ok(None)
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let Some(text) = read_text(dir, "package.json")? else {
        return Ok(None);
    };
    let mut reasons = vec!["package.json".to_owned()];
    let package: Value = match serde_json::from_str(&text) {
        Ok(value @ Value::Object(_)) => value,
        Ok(_) | Err(_) => {
            reasons.push("package.json cannot be read".to_owned());
            return Ok(Some(Finding {
                detection: Detection {
                    stack: Stack::Node,
                    framework: None,
                    confidence: 40,
                    reasons,
                },
                hints: Hints::default(),
            }));
        }
    };

    let (pm, why) = package_manager(dir, &package);
    reasons.push(format!("{}: {why}", pm.command()));
    if package.get("workspaces").is_some() || dir.join("pnpm-workspace.yaml").is_file() {
        reasons.push("a workspace of several packages".to_owned());
    }

    let framework = FRAMEWORKS
        .iter()
        .find(|f| has_dependency(&package, f.package));
    let mut start = framework.map(|f| f.start);
    if let Some(f) = framework {
        reasons.push(format!("depends on {}", f.package));
        // A server adapter turns a static framework into a server.
        if f.name == "astro" && has_dependency(&package, "@astrojs/node") {
            start = Some(Start::Command("node ./dist/server/entry.mjs"));
            reasons.push("depends on @astrojs/node: served by Node.js".to_owned());
        }
        if f.name == "sveltekit" && !has_dependency(&package, "@sveltejs/adapter-node") {
            start = Some(Start::Script);
        }
    }

    let mut hints = Hints::default();
    let install = install(dir, pm);
    hints.build = Some(match script(&package, "build") {
        Some(_) => {
            reasons.push("a build script".to_owned());
            format!("{install} && {}", pm.run("build"))
        }
        None => install,
    });
    hints.output = framework.and_then(|f| f.output).map(str::to_owned);
    let start_script = script(&package, "start").is_some();
    let main = package
        .get("main")
        .and_then(Value::as_str)
        .filter(|m| dir.join(m).is_file());
    let entry = ENTRIES.iter().find(|e| dir.join(e).is_file());
    hints.run = match start {
        Some(Start::Static) => {
            reasons.push("built to plain files: nothing to start".to_owned());
            None
        }
        Some(Start::Command(command)) => Some(command.to_owned()),
        Some(Start::Script) | None if start_script => {
            reasons.push("a start script".to_owned());
            Some(pm.run("start"))
        }
        _ => match (main, entry) {
            (Some(main), _) => {
                reasons.push(format!("main {main}"));
                Some(format!("node {main}"))
            }
            (None, Some(entry)) => {
                reasons.push(format!("an entry file {entry}"));
                Some(format!("node {entry}"))
            }
            (None, None) => {
                reasons.push("nothing to start found: set run.command in hostrix.toml".to_owned());
                None
            }
        },
    };
    if let Some((version, why)) = node_version(dir, &package)? {
        reasons.push(why);
        hints.runtime_version = Some(version);
    }

    let confidence = match (
        framework.is_some(),
        hints.run.is_some() || hints.output.is_some(),
    ) {
        (true, true) => 90,
        (false, true) => 80,
        (true, false) => 70,
        (false, false) => 55,
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Node,
            framework: framework.map(|f| f.name.to_owned()),
            confidence,
            reasons,
        },
        hints,
    }))
}
