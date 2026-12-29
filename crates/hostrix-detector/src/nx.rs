//! The applications of a repository made with Nx. They are told by their
//! `project.json`, or by the `nx` of their `package.json`; what they use is
//! installed at the root, Nx builds them from there, and what it makes is
//! often there too (`dist/apps/shop`).

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::analysis::Candidate;
use crate::workspace::{ANOTHER_HOME, folders, from_root, json, plain, start_in, within_shell};
use crate::{Finding, node, read_text};

/// How deep applications are looked for, and how many folders are.
const MAX_DEPTH: usize = 4;
const MAX_FOLDERS: usize = 3_000;

/// What an application is once built.
#[derive(Debug, PartialEq, Eq)]
enum Made {
    /// Files, in this folder from the root.
    Files(String),
    /// A server, the command that starts it from the root, and the folder it
    /// needs.
    Server(String, String),
}

/// The applications of the repository `dir`, when Nx builds it.
pub(crate) fn candidates(dir: &Path) -> HostrixResult<Vec<Candidate>> {
    let mut found = Vec::new();
    if !dir.join("nx.json").is_file() {
        return Ok(found);
    }
    found.extend(candidate(dir, ".")?);
    let mut left = vec![(String::new(), 0)];
    let mut seen = 0;
    while let Some((folder, depth)) = left.pop() {
        for name in folders(&dir.join(&folder)) {
            seen += 1;
            if seen > MAX_FOLDERS {
                break;
            }
            let path = from_root(&folder, &name);
            found.extend(candidate(dir, &path)?);
            if depth + 1 < MAX_DEPTH {
                left.push((path, depth + 1));
            }
        }
    }
    found.sort_by(|a, b| a.root.cmp(&b.root));
    Ok(found)
}

/// The application in the folder `path` of the repository `dir`, when it is
/// one that Nx builds; one that builds itself is read as any other.
pub(crate) fn candidate(dir: &Path, path: &str) -> HostrixResult<Option<Candidate>> {
    let Some(whole) = json(dir, "package.json")? else {
        return Ok(None);
    };
    if !dir.join("nx.json").is_file() || !node::has_dependency(&whole, "nx") {
        return Ok(None);
    }
    let at = dir.join(path);
    let own = json(&at, "package.json")?;
    let builds = own
        .as_ref()
        .is_some_and(|own| node::script(own, "build").is_some());
    let project = match json(&at, "project.json")? {
        Some(project) => project,
        None => match own.as_ref().and_then(|own| own.get("nx")) {
            Some(said) if path != "." => said.clone(),
            _ => return Ok(None),
        },
    };
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    if builds || text(project.get("projectType")).as_deref() == Some("library") {
        return Ok(None);
    }
    let name = text(project.get("name"))
        .or_else(|| text(own.as_ref().and_then(|own| own.get("name"))))
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned());
    let Some((framework, made)) = made(&at, path, &project)?.filter(|_| plain(&name)) else {
        return Ok(None);
    };

    // The versions are those of the root, unless it has its own.
    let version = |dir: &Path| -> HostrixResult<Option<String>> {
        Ok(node::detect_in(dir, None)?.and_then(|found| found.hints.runtime_version))
    };
    let runtime_version = match version(&at)? {
        None => version(dir)?,
        found => found,
    };
    let (called, install) = node::installed(dir, &whole);
    let home = if framework == Some("next") {
        format!("{ANOTHER_HOME} && ")
    } else {
        String::new()
    };
    let build = project.pointer("/targets/build");
    let production = build.is_some_and(|build| {
        build.pointer("/configurations/production").is_some()
            && build.get("defaultConfiguration").is_none()
    });
    let mut hints = crate::Hints {
        build: Some(format!(
            "{install} && {home}NODE_ENV=production NX_DAEMON=false NX_NO_CLOUD=true \
             {} nx run-many -t build -p {name}{}",
            within_shell(&called),
            if production {
                " --configuration=production"
            } else {
                ""
            }
        )),
        runtime_version,
        ..crate::Hints::default()
    };
    let mut reasons = vec![format!("{name}, an application of Nx, built from the root")];
    match made {
        Made::Files(output) => {
            reasons.push("built to plain files: nothing to start".to_owned());
            hints.output = Some(output);
        }
        Made::Server(run, output) => {
            hints.run = Some(run);
            hints.output = Some(output);
        }
    }
    let finding = Finding {
        detection: Detection {
            stack: Stack::Node,
            framework: framework.map(str::to_owned),
            confidence: 90,
            reasons,
        },
        hints: hints.clone(),
    };
    Ok(Some(Candidate {
        root: path.to_owned(),
        finding,
        workspace: Some(hints),
    }))
}

/// The configuration of `tool` in `at`, whatever the language it is in.
fn configuration(at: &Path, tool: &str) -> HostrixResult<Option<String>> {
    for end in ["ts", "js", "mts", "mjs", "cts", "cjs"] {
        if let Some(text) = read_text(at, &format!("{tool}.config.{end}"))? {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

/// The folder that `text` gives as `key`: `outDir: './dist'`,
/// `path: join(__dirname, '../../dist/apps/api')`.
fn folder(text: &str, key: &str) -> Option<String> {
    let mut rest = text;
    while let Some(at) = rest.find(key) {
        let before = rest[..at].chars().next_back();
        rest = &rest[at + key.len()..];
        let own = before.is_none_or(|c| !c.is_alphanumeric());
        let Some(value) = rest.trim_start().strip_prefix(':').filter(|_| own) else {
            continue;
        };
        let line = value.lines().next().unwrap_or_default();
        let quote = line.find(['\'', '"', '`'])?;
        let mark = line[quote..].chars().next()?;
        let said = line[quote + 1..].split(mark).next()?;
        return Some(said.to_owned()).filter(|said| plain(said));
    }
    None
}

/// Whether `text` sets `key` to node: `target: 'node'`, `platform: "node"`.
fn for_node(text: &str, key: &str) -> bool {
    folder(text, key).as_deref() == Some("node")
}

type Read = (Option<&'static str>, Made);

/// What the application in `at`, the folder `path` of the repository, is once
/// built; `None` when that is not known.
fn made(at: &Path, path: &str, project: &Value) -> HostrixResult<Option<Read>> {
    let build = project.pointer("/targets/build").unwrap_or(&Value::Null);
    let executor = build.get("executor").and_then(Value::as_str).unwrap_or("");
    let option = |name: &str| {
        let own = build.get("options").and_then(|all| all.get(name));
        own.or_else(|| build.pointer("/configurations/production")?.get(name))
    };
    let said = |name: &str| option(name).and_then(Value::as_str);
    let output = said("outputPath").map(|out| out.trim_end_matches('/').to_owned());
    if output.as_deref().is_some_and(|out| !plain(out)) {
        return Ok(None);
    }
    let usual = || output.clone().unwrap_or_else(|| from_root("dist", path));

    if executor.contains("angular") {
        let Some((site, server)) = node::angular_build(build, &from_root("dist", path)) else {
            return Ok(None);
        };
        let made = match server {
            Some(run) => Made::Server(run, site.trim_end_matches("/browser").to_owned()),
            None => Made::Files(site),
        };
        return Ok(Some((Some("angular"), made)));
    }
    if executor.ends_with("/next:build") || configuration(at, "next")?.is_some() {
        if node::next_export(at)? {
            let made = Made::Files(from_root(path, "out"));
            return Ok(Some((Some("next"), made)));
        }
        let start = "npx next start -H 0.0.0.0 -p $PORT";
        let made = if executor.is_empty() {
            Made::Server(start_in(path, start), from_root(path, ".next"))
        } else {
            let out = usual();
            Made::Server(start.replace("start", &format!("start {out}")), out)
        };
        return Ok(Some((Some("next"), made)));
    }
    let server = |out: String, file: &str| Made::Server(format!("node {out}/{file}"), out);
    let framework = || -> HostrixResult<Option<&'static str>> {
        let main = read_text(at, "src/main.ts")?.unwrap_or_default();
        Ok([
            ("@nestjs/core", "nest"),
            ("'fastify'", "fastify"),
            ("'express'", "express"),
        ]
        .iter()
        .find(|(package, _)| main.contains(package))
        .map(|(_, name)| *name))
    };

    let tool = executor.rsplit('/').next().unwrap_or_default();
    match tool {
        "webpack:webpack" | "rspack:rspack" if output.is_some() => {
            return Ok(Some(if said("target") == Some("node") {
                (framework()?, server(usual(), "main.js"))
            } else {
                (None, Made::Files(usual()))
            }));
        }
        "node:webpack" | "node:build" => {
            return Ok(Some((framework()?, server(usual(), "main.js"))));
        }
        "esbuild:esbuild" if said("platform").is_none_or(|platform| platform == "node") => {
            let file = said("outputFileName").unwrap_or("main.js");
            return Ok(Some((framework()?, server(usual(), file))));
        }
        "js:tsc" | "js:swc" if at.join("src/main.ts").is_file() => {
            return Ok(Some((framework()?, server(usual(), "src/main.js"))));
        }
        "vite:build" if output.is_some() => {
            return Ok(Some((Some("vite"), Made::Files(usual()))));
        }
        _ => {}
    }

    // What its tool makes, as its own configuration says.
    for tool in ["webpack", "rspack"] {
        if let Some(text) = configuration(at, tool)? {
            let out = folder(&text, "path").unwrap_or_else(|| "dist".to_owned());
            let out = from_root(path, &out);
            return Ok(Some(if for_node(&text, "target") {
                (framework()?, server(out, "main.js"))
            } else {
                (None, Made::Files(out))
            }));
        }
    }
    for tool in ["rolldown", "rollup"] {
        if let Some(text) = configuration(at, tool)?
            && for_node(&text, "platform")
        {
            let out = folder(&text, "dir").unwrap_or_else(|| "dist".to_owned());
            return Ok(Some((
                framework()?,
                server(from_root(path, &out), "main.js"),
            )));
        }
    }
    if at.join("index.html").is_file()
        && let Some(text) = configuration(at, "vite")?
    {
        let out = folder(&text, "outDir").unwrap_or_else(|| "dist".to_owned());
        return Ok(Some((Some("vite"), Made::Files(from_root(path, &out)))));
    }
    // Node.js runs it as it is written.
    let app = project.get("projectType").and_then(Value::as_str) == Some("application")
        || project.pointer("/targets/serve").is_some();
    if app && executor.is_empty() && at.join("src/main.ts").is_file() {
        let made = Made::Server(start_in(path, "node src/main.ts"), from_root(path, "src"));
        return Ok(Some((framework()?, made)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ROOT: &str = r#"{"name":"@org/source","scripts":{},"packageManager":"npm@10.9.9",
        "engines":{"node":"24"},"dependencies":{"@angular/core":"22","@nestjs/core":"12"},
        "devDependencies":{"nx":"24.2.1"}}"#;

    fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let usual = [("package.json", ROOT), ("nx.json", "{}")];
        for (name, text) in usual.iter().chain(files) {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    /// What starts the application of `files`, and the folder it is made in.
    fn read(files: &[(&str, &str)]) -> (Option<String>, String) {
        let dir = repository(files);
        let chosen = crate::analyze(dir.path(), None).unwrap().chosen.unwrap();
        let hints = chosen.workspace.unwrap();
        (hints.run, hints.output.unwrap())
    }

    fn server(run: &str, output: &str) -> (Option<String>, String) {
        (Some(run.to_owned()), output.to_owned())
    }

    const API: &str = r#"{"name":"api","projectType":"application","targets":{}}"#;

    #[test]
    fn an_application_is_built_by_nx_from_the_root() {
        let dir = repository(&[
            ("apps/api/project.json", API),
            (
                "apps/api/src/main.ts",
                "import { NestFactory } from '@nestjs/core';",
            ),
            (
                "apps/api/webpack.config.js",
                "module.exports = { output: { path: join(__dirname, '../../dist/apps/api') },\n\
                 plugins: [new NxAppWebpackPlugin({\n target: 'node',\n})] };",
            ),
            (
                "apps/api/Dockerfile",
                "FROM node\nCOPY dist .\nCMD [\"node\", \"main.js\"]\n",
            ),
            (
                "apps/api-e2e/project.json",
                r#"{"name":"api-e2e","projectType":"application"}"#,
            ),
            (
                "libs/data/project.json",
                r#"{"name":"data","projectType":"library"}"#,
            ),
        ]);
        for root in [None, Some("apps/api")] {
            let analysis = crate::analyze(dir.path(), root).unwrap();
            assert!(!analysis.ambiguous, "{analysis:?}");
            let chosen = analysis.chosen.unwrap();
            assert_eq!(chosen.root, "apps/api");
            assert_eq!(chosen.finding.detection.framework.as_deref(), Some("nest"));
            let hints = chosen.workspace.unwrap();
            assert_eq!(hints.runtime_version.as_deref(), Some("24"));
            assert_eq!(hints.run.as_deref(), Some("node dist/apps/api/main.js"));
            assert_eq!(
                hints.build.as_deref(),
                Some(
                    "npm install && NODE_ENV=production NX_DAEMON=false NX_NO_CLOUD=true \
                     npx nx run-many -t build -p api"
                )
            );
        }
    }

    #[test]
    fn what_each_tool_makes() {
        let angular = |options: &str| {
            format!(
                r#"{{"name":"shop","targets":{{"build":{{
                    "executor":"@angular/build:application","options":{{{options}}}}}}}}}"#
            )
        };
        let site = angular(r#""outputPath":"dist/apps/shop""#);
        let files = |output: &str| (None, output.to_owned());
        assert_eq!(
            read(&[("apps/shop/project.json", &site)]),
            files("dist/apps/shop/browser")
        );
        let rendered = angular(
            r#""outputPath":"dist/apps/shop","ssr":{"entry":"x.ts"},"outputMode":"server""#,
        );
        assert_eq!(
            read(&[("apps/shop/project.json", &rendered)]),
            server("node dist/apps/shop/server/server.mjs", "dist/apps/shop")
        );
        // Next.js, that its plugin finds or that the project says.
        let next = ("apps/web/next.config.js", "module.exports = {};");
        assert_eq!(
            read(&[("apps/web/project.json", r#"{"name":"web"}"#), next]),
            server(
                "cd apps/web && exec npx next start -H 0.0.0.0 -p $PORT",
                "apps/web/.next"
            )
        );
        let said = r#"{"name":"web","targets":{"build":{"executor":"@nx/next:build",
            "options":{"outputPath":"dist/apps/web"}}}}"#;
        assert_eq!(
            read(&[("apps/web/project.json", said), next]),
            server(
                "npx next start dist/apps/web -H 0.0.0.0 -p $PORT",
                "dist/apps/web"
            )
        );
        // By a package, that its tool or Node.js alone runs.
        let member = r#"{"name":"@org/web","nx":{"projectType":"application"}}"#;
        assert_eq!(
            read(&[
                ("apps/web/package.json", member),
                ("apps/web/index.html", ""),
                (
                    "apps/web/vite.config.mts",
                    "export default { build: {\n outDir: './out',\n} };"
                ),
            ]),
            files("apps/web/out")
        );
        assert_eq!(
            read(&[
                ("apps/api/package.json", member),
                ("apps/api/src/main.ts", "import express from 'express';"),
            ]),
            server("cd apps/api && exec node src/main.ts", "apps/api/src")
        );
        let bundled = r#"{"name":"api","targets":{"build":{"executor":"@nx/esbuild:esbuild",
            "options":{"outputPath":"dist/api","platform":"node"}}}}"#;
        assert_eq!(
            read(&[("api/project.json", bundled)]),
            server("node dist/api/main.js", "dist/api")
        );
        // One alone, at the root.
        assert_eq!(
            read(&[
                ("project.json", r#"{"name":"web"}"#),
                ("index.html", ""),
                (
                    "vite.config.ts",
                    "export default { build: { outDir: './dist/web' } };"
                ),
            ]),
            files("dist/web")
        );
    }

    #[test]
    fn what_nx_does_not_build_is_read_as_any_other() {
        let own = r#"{"name":"web","scripts":{"build":"vite build","start":"node x.js"}}"#;
        let dir = repository(&[
            ("apps/web/package.json", own),
            ("apps/web/project.json", API),
        ]);
        assert_eq!(candidates(dir.path()).unwrap(), []);
        // A name is written in a command.
        let odd = r#"{"name":"a; rm -rf /","targets":{}}"#;
        let next = ("apps/web/next.config.js", "");
        let dir = repository(&[("apps/web/project.json", odd), next]);
        assert_eq!(candidates(dir.path()).unwrap(), []);
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        assert_eq!(candidates(dir.path()).unwrap(), []);
    }
}
