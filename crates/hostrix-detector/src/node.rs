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
}

/// How the package manager of the project in `dir` is called. npm comes with
/// Node.js, Bun is a runtime; the others are asked of npm, at the version of
/// the project: no server has them.
fn called(dir: &Path, package: &Value, pm: PackageManager) -> String {
    let asked = package
        .get("packageManager")
        .and_then(Value::as_str)
        .and_then(|field| field.split_once('@'))
        .filter(|(name, _)| PackageManager::from_name(name) == Some(pm))
        .map(|(_, version)| version.split('+').next().unwrap_or(version))
        .filter(|version| {
            version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        });
    match pm {
        PackageManager::Npm | PackageManager::Bun => pm.command().to_owned(),
        PackageManager::Pnpm => {
            format!("npx --yes pnpm@{}", asked.unwrap_or_else(|| pnpm_of(dir)))
        }
        PackageManager::Yarn => match asked {
            // Berry is another package; it is not there for the first ones.
            Some(version) if !version.starts_with("1.") => {
                format!("npx --yes --package=@yarnpkg/cli-dist@{version} yarn")
            }
            Some(version) => format!("npx --yes yarn@{version}"),
            None if dir.join(".yarnrc.yml").is_file() && !brings_yarn(dir) => {
                "npx --yes --package=@yarnpkg/cli-dist yarn".to_owned()
            }
            // The first one runs the one the project brings.
            None => "npx --yes yarn@1".to_owned(),
        },
    }
}

/// The pnpm that reads the lock file of the project in `dir`: the newest
/// refuses those of the ones before.
fn pnpm_of(dir: &Path) -> &'static str {
    use std::io::Read as _;
    // Its first line, or nearly: the file may be larger than is read.
    let mut start = String::new();
    if let Ok(file) = std::fs::File::open(dir.join("pnpm-lock.yaml")) {
        let _ = file.take(1024).read_to_string(&mut start);
    }
    let version = start
        .lines()
        .find_map(|line| line.strip_prefix("lockfileVersion:"))
        .map(|version| version.trim().trim_matches(['\'', '"']));
    match version.and_then(|version| version.split('.').next()) {
        Some("5") => "7",
        Some("6") => "8",
        _ => "latest",
    }
}

/// Whether the project has its packages without a `node_modules`, as the
/// newer versions of Yarn do unless they are told otherwise.
fn plug_and_play(dir: &Path) -> bool {
    matches!(read_text(dir, ".yarnrc.yml"), Ok(Some(text))
        if !text.lines().any(|line| line.trim_start().starts_with("nodeLinker:")))
}

/// Whether the project keeps its own Yarn (`yarnPath`).
fn brings_yarn(dir: &Path) -> bool {
    matches!(read_text(dir, ".yarnrc.yml"), Ok(Some(text)) if text.contains("yarnPath"))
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
        name: "docusaurus",
        package: "@docusaurus/core",
        output: Some("build"),
        start: Start::Static,
    },
    Framework {
        name: "vitepress",
        package: "vitepress",
        output: Some(".vitepress/dist"),
        start: Start::Static,
    },
    Framework {
        name: "vuepress",
        package: "vuepress",
        output: Some(".vuepress/dist"),
        start: Start::Static,
    },
    Framework {
        name: "eleventy",
        package: "@11ty/eleventy",
        output: Some("_site"),
        start: Start::Static,
    },
    Framework {
        name: "hexo",
        package: "hexo",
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
        name: "vue-cli",
        package: "@vue/cli-service",
        output: Some("dist"),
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

/// What makes a page, or serves it to the developer alone: a `start` script
/// that calls one of them starts no server for the public.
const FOR_DEVELOPERS: &[&str] = &[
    "vite",
    "ng serve",
    "react-scripts start",
    "vue-cli-service serve",
    "astro dev",
    "webpack serve",
    "webpack-dev-server",
    "vuepress dev",
    "vuepress serve",
    "parcel",
];

/// Whether `start` runs for the developer alone.
fn for_developers(start: &str) -> bool {
    FOR_DEVELOPERS.iter().any(|tool| start.contains(tool))
}

/// Where webpack puts what it makes, in the project in `dir`: the folder its
/// configuration says plainly, else `dist`.
fn webpack_output(dir: &Path) -> HostrixResult<String> {
    for kind in ["js", "cjs", "mjs", "ts"] {
        let Some(text) = read_text(dir, &format!("webpack.config.{kind}"))? else {
            continue;
        };
        // `path: path.resolve(__dirname, './build'),`
        let said = text
            .split_once("output:")
            .and_then(|(_, after)| after.split_once("path:"))
            .and_then(|(_, after)| after.lines().next())
            .and_then(|line| line.rsplit(['\'', '"']).nth(1))
            .map(|folder| folder.trim_start_matches("./").trim_matches('/'))
            .filter(|folder| {
                !folder.is_empty()
                    && !folder.contains("..")
                    && folder
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
            });
        if let Some(folder) = said {
            return Ok(folder.to_owned());
        }
    }
    Ok("dist".to_owned())
}

/// Whether the project makes pages with Vite.
fn made_with_vite(dir: &Path, package: &Value) -> bool {
    let has = |file: &str| dir.join(file).is_file();
    let called = package
        .get("scripts")
        .and_then(Value::as_object)
        .is_some_and(|scripts| {
            let all = scripts.values().filter_map(Value::as_str);
            all.flat_map(str::split_whitespace)
                .any(|word| word == "vite" || word.ends_with("/vite"))
        });
    called
        || has("index.html")
        || ["js", "ts", "mjs", "mts", "cjs", "cts"]
            .iter()
            .any(|kind| has(&format!("vite.config.{kind}")))
}

/// The major version of `name` that the project asks for (`^2.15.8` → 2).
fn major(package: &Value, name: &str) -> Option<u32> {
    ["dependencies", "devDependencies"]
        .iter()
        .find_map(|key| package.get(key)?.get(name)?.as_str())?
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// The server of a project that also builds its pages with Vite, Angular…:
/// it is what starts, and it gives the pages itself.
fn server_beside(package: &Value) -> Option<&'static Framework> {
    let start = script(package, "start")?;
    if for_developers(start) {
        return None;
    }
    FRAMEWORKS.iter().find(|f| {
        f.output.is_none()
            && package
                .get("dependencies")
                .and_then(|dependencies| dependencies.get(f.package))
                .is_some()
    })
}

/// The folder of plain files Next.js makes when its configuration asks for
/// an export: it has no server then.
pub(crate) fn next_export(dir: &Path) -> HostrixResult<bool> {
    for file in ["next.config.ts", "next.config.mjs", "next.config.js"] {
        if let Some(text) = read_text(dir, file)? {
            return Ok(set_to(&text, "output", &["\"export\"", "'export'"]));
        }
    }
    Ok(false)
}

/// Whether a line of `text`, a configuration in JavaScript, sets `name` to
/// one of `values`.
fn set_to(text: &str, name: &str, values: &[&str]) -> bool {
    text.lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with("//") && !line.starts_with('*'))
        .flat_map(|line| line.split([',', '{']))
        .filter_map(|part| part.trim().split_once(':'))
        .any(|(key, value)| {
            let value = value.trim().trim_end_matches([';', '}', ' ']);
            key.trim() == name && values.contains(&value)
        })
}

/// Where Angular puts the site, and its server when it has one, as
/// `angular.json` says.
fn angular(dir: &Path) -> HostrixResult<Option<(String, Option<String>)>> {
    let Some(config) =
        read_text(dir, "angular.json")?.and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return Ok(None);
    };
    let build = |project: &Value| {
        ["architect", "targets"]
            .iter()
            .find_map(|key| project.get(key)?.get("build").cloned())
    };
    let Some((name, build)) = config
        .get("projects")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, project)| {
            project.get("projectType").and_then(Value::as_str) != Some("library")
        })
        .find_map(|(name, project)| Some((name, build(project)?)))
    else {
        return Ok(None);
    };
    Ok(angular_build(&build, &format!("dist/{name}")))
}

/// The folder of the site that `build`, a target of Angular, makes, in `usual`
/// when it does not say, and what starts its server, when it has one.
pub(crate) fn angular_build(build: &Value, usual: &str) -> Option<(String, Option<String>)> {
    let path = build.pointer("/options/outputPath");
    let base = path
        .and_then(|path| path.as_str().or_else(|| path.get("base")?.as_str()))
        .map_or_else(
            || usual.to_owned(),
            |base| base.trim_end_matches('/').to_owned(),
        );
    // The older builders put the site there, the newer beside its server.
    let newer = build
        .get("builder")
        .or_else(|| build.get("executor"))
        .and_then(Value::as_str)
        .is_some_and(|builder| builder.ends_with(":application"));
    if !newer {
        return Some((base, None));
    }
    let browser = path
        .and_then(|path| path.get("browser")?.as_str())
        .unwrap_or("browser");
    let site = format!("{base}/{browser}").trim_end_matches('/').to_owned();
    let server = build
        .pointer("/options/ssr")
        .is_some_and(|ssr| !matches!(ssr, Value::Bool(false) | Value::Null))
        && build.pointer("/options/outputMode").and_then(Value::as_str) != Some("static");
    Some((
        site,
        server.then(|| format!("node {base}/server/server.mjs")),
    ))
}

/// Usual entry files of a plain Node.js server.
const ENTRIES: &[&str] = &[
    "server.js",
    "index.js",
    "app.js",
    "main.js",
    "server.mjs",
    "index.mjs",
];

pub(crate) fn has_dependency(package: &Value, name: &str) -> bool {
    ["dependencies", "devDependencies"]
        .iter()
        .any(|key| package.get(key).and_then(|d| d.get(name)).is_some())
}

pub(crate) fn script<'a>(package: &'a Value, name: &str) -> Option<&'a str> {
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
fn install(dir: &Path, pm: PackageManager, called: &str) -> String {
    let locked = |file: &str| dir.join(file).is_file();
    match pm {
        PackageManager::Npm if locked("package-lock.json") || locked("npm-shrinkwrap.json") => {
            "npm ci".to_owned()
        }
        PackageManager::Npm => "npm install".to_owned(),
        PackageManager::Yarn if dir.join(".yarnrc.yml").is_file() => {
            format!("{called} install --immutable")
        }
        _ if ["pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"]
            .into_iter()
            .any(locked) =>
        {
            format!("{called} install --frozen-lockfile")
        }
        _ => format!("{called} install"),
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

/// The command that builds the assets of an application written in another
/// language, when it has some to build (Vite, Tailwind…).
pub(crate) fn assets(dir: &Path) -> HostrixResult<Option<String>> {
    let package = read_text(dir, "package.json")?
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|package| {
            // Laravel Mix, before Vite, has another name for it.
            let mix = has_dependency(&package, "laravel-mix");
            let names: &[&str] = if mix {
                &["build", "production", "prod"]
            } else {
                &["build"]
            };
            let made = names.iter().find(|name| script(&package, name).is_some())?;
            Some((package, *made))
        });
    Ok(package.map(|(package, made)| {
        let (pm, _) = package_manager(dir, &package);
        let called = called(dir, &package, pm);
        let install = install(dir, pm, &called);
        format!("{install} && {called} run {made}")
    }))
}

/// How the package manager of the project in `dir` is called, and the command
/// that installs its dependencies.
pub(crate) fn installed(dir: &Path, package: &Value) -> (String, String) {
    let (pm, _) = package_manager(dir, package);
    let called = called(dir, package, pm);
    let install = install(dir, pm, &called);
    (called, install)
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    detect_in(dir, None)
}

/// Looks at the project in `dir`, a member of the workspace whose root is
/// `whole`: the package manager is the one of the root, and its build does
/// not install what the root has.
pub(crate) fn detect_in(dir: &Path, whole: Option<&Path>) -> HostrixResult<Option<Finding>> {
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

    let managed = match whole {
        Some(root) => read_text(root, "package.json")?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null),
        None => package.clone(),
    };
    let at = whole.unwrap_or(dir);
    let (pm, why) = package_manager(at, &managed);
    reasons.push(format!("{}: {why}", pm.command()));
    if package.get("workspaces").is_some() || dir.join("pnpm-workspace.yaml").is_file() {
        reasons.push("a workspace of several packages".to_owned());
    }

    let mut framework = FRAMEWORKS
        .iter()
        // Vite comes with Vitest too, for the tests of any program.
        .filter(|f| f.name != "vite" || made_with_vite(dir, &package))
        .find(|f| has_dependency(&package, f.package));
    if framework.is_some_and(|f| matches!(f.start, Start::Static))
        && let Some(server) = server_beside(&package)
    {
        framework = Some(server);
    }
    let mut start = framework.map(|f| f.start);
    let mut output = framework.and_then(|f| f.output).map(str::to_owned);
    // What builds a site whose tool is not called by a `build` script.
    let mut builds = None;
    // What SvelteKit, as it is made, reads to know where it goes: of the
    // places it knows, the one that starts its server with Node.js.
    let mut chosen = "";
    let mut started = None;
    if let Some(f) = framework {
        reasons.push(format!("depends on {}", f.package));
        // A server adapter turns a static framework into a server.
        if f.name == "astro" && has_dependency(&package, "@astrojs/node") {
            start = Some(Start::Command("node ./dist/server/entry.mjs"));
            reasons.push("depends on @astrojs/node: served by Node.js".to_owned());
        }
        if f.name == "sveltekit" {
            let adapter = |name: &str| has_dependency(&package, name);
            if adapter("@sveltejs/adapter-static") {
                start = Some(Start::Static);
            } else if adapter("@sveltejs/adapter-auto") {
                chosen = "GCP_BUILDPACKS=1 ";
                reasons.push(
                    "@sveltejs/adapter-auto: it is told to take the adapter for Node.js".to_owned(),
                );
            } else if !adapter("@sveltejs/adapter-node") {
                start = Some(Start::Script);
            }
        }
        match f.name {
            "next" if next_export(dir)? => {
                start = Some(Start::Static);
                output = Some("out".to_owned());
            }
            // Before the third one: other folders, and its own server.
            "nuxt" if major(&package, "nuxt").is_some_and(|version| version < 3) => {
                if script(&package, "build").is_some_and(|s| s.contains(" generate")) {
                    start = Some(Start::Static);
                    output = Some("dist".to_owned());
                } else {
                    output = Some(".nuxt".to_owned());
                    started = Some("HOST=0.0.0.0 npx nuxt start".to_owned());
                }
            }
            // Not only made at once, but asked for as files.
            "nuxt" if script(&package, "build").is_some_and(|s| s.contains(" generate")) => {
                start = Some(Start::Static);
                output = Some(".output/public".to_owned());
            }
            "react-router" => {
                for file in ["react-router.config.ts", "react-router.config.js"] {
                    if read_text(dir, file)?.is_some_and(|text| set_to(&text, "ssr", &["false"])) {
                        start = Some(Start::Static);
                        output = Some("build/client".to_owned());
                    }
                }
            }
            "angular" => {
                if let Some((site, server)) = angular(dir)? {
                    output = Some(site);
                    started = server;
                }
            }
            "vitepress" => {
                let folder = ["docs/", "doc/", "src/", ""]
                    .into_iter()
                    .find(|folder| dir.join(folder).join(".vitepress").is_dir())
                    // Not configured yet: where its page is.
                    .or_else(|| {
                        ["docs/", ""]
                            .into_iter()
                            .find(|folder| dir.join(folder).join("index.md").is_file())
                    })
                    .unwrap_or_default();
                output = Some(format!("{folder}.vitepress/dist"));
                builds = Some(match folder {
                    "" => "npx vitepress build".to_owned(),
                    folder => format!("npx vitepress build {}", folder.trim_end_matches('/')),
                });
            }
            "vuepress" => {
                // `vuepress build docs`: beside its pages.
                let folder = script(&package, "build")
                    .and_then(|build| build.split_once("vuepress build "))
                    .and_then(|(_, after)| after.split_whitespace().next())
                    .filter(|folder| !folder.starts_with('-') && !folder.contains(".."))
                    .map(|folder| folder.trim_start_matches("./").trim_matches('/'));
                output = Some(match folder {
                    None | Some("" | ".") => ".vuepress/dist".to_owned(),
                    Some(folder) => format!("{folder}/.vuepress/dist"),
                });
            }
            "eleventy" => builds = Some("npx @11ty/eleventy".to_owned()),
            "hexo" => builds = Some("npx hexo generate".to_owned()),
            _ => {}
        }
    }

    if framework.is_none()
        && ["start", "serve", "dev"]
            .iter()
            .find_map(|name| script(&package, name))
            .is_some_and(for_developers)
        && script(&package, "build").is_some()
    {
        start = Some(Start::Static);
        output = Some(webpack_output(dir)?);
    }

    let mut hints = Hints::default();
    let called = called(at, &managed, pm);
    let made = match script(&package, "build") {
        Some(_) => {
            reasons.push("a build script".to_owned());
            Some(format!("{chosen}{called} run build"))
        }
        None => builds,
    };
    hints.build = if whole.is_some() {
        made
    } else {
        let mut install = install(at, pm, &called);
        // In production, not for the tests alone.
        let driven = package.get("dependencies");
        if driven.is_some_and(|of| of.get("playwright").is_some()) {
            install = format!("{install} && {}", crate::packages::PLAYWRIGHT);
        }
        Some(match made {
            Some(made) => format!("{install} && {made}"),
            None => install,
        })
    };
    hints.output = output;
    let start_script = script(&package, "start").is_some();
    let main = package
        .get("main")
        .and_then(Value::as_str)
        .filter(|m| dir.join(m).is_file());
    let entry = ENTRIES.iter().find(|e| dir.join(e).is_file());
    // Heroku's own servers (`bin/boot`) are not there.
    let web = crate::procfile_web(dir)?.filter(|web| !web.starts_with("bin/"));
    hints.run = match start {
        Some(Start::Script) | None if web.is_some() => {
            reasons.push("the web process of the Procfile".to_owned());
            web
        }
        _ if started.is_some() => {
            reasons.push("rendered by its server".to_owned());
            started
        }
        Some(Start::Static) => {
            reasons.push("built to plain files: nothing to start".to_owned());
            None
        }
        Some(Start::Command(command)) => Some(command.to_owned()),
        Some(Start::Script) | None if start_script => {
            reasons.push("a start script".to_owned());
            // The script is that of the project, whoever starts it: npm is
            // there with Node.js, with nothing to download first.
            Some(match pm {
                PackageManager::Bun => "bun run start".to_owned(),
                // Without a `node_modules`, Yarn alone finds the packages.
                PackageManager::Yarn if plug_and_play(at) => format!("{called} run start"),
                _ => "npm run start".to_owned(),
            })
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
