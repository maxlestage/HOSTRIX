//! Projects of Deno: a `deno.json` (or `deno.jsonc`), without a
//! `package.json`.
//!
//! - **Start**: the `start` task, else an entry file (`main.ts`…): with
//!   `deno serve` when it exports what answers, `deno run` otherwise. Deno is
//!   told where to listen (`DENO_SERVE_ADDRESS`), whatever the code says.
//! - **Build**: its packages, kept in the project (`DENO_DIR`), so that
//!   nothing is downloaded when it starts; then the `build` task.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::{Finding, Hints, read_text};

/// The files that say how a project starts, the likeliest first.
const ENTRIES: &[&str] = &[
    "main.ts",
    "main.tsx",
    "main.js",
    "server.ts",
    "server.js",
    "index.ts",
    "index.js",
    "app.ts",
    "mod.ts",
    "src/main.ts",
    "src/server.ts",
    "src/index.ts",
];

/// Where its packages are kept, in the project.
const KEPT: &str = "DENO_DIR=.deno";

/// `text` without its comments, that JSON does not have.
fn uncommented(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    let mut quoted = false;
    while let Some(c) = rest.chars().next() {
        let size = match c {
            '\\' if quoted => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '/' if !quoted && rest.starts_with("//") => {
                rest = rest.find('\n').map_or("", |end| &rest[end..]);
                continue;
            }
            '/' if !quoted && rest.starts_with("/*") => {
                rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
                kept.push(' ');
                continue;
            }
            _ => {
                quoted ^= c == '"';
                c.len_utf8()
            }
        };
        kept.push_str(&rest[..size]);
        rest = &rest[size..];
    }
    kept
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    if dir.join("package.json").is_file() {
        return Ok(None);
    }
    let mut found = None;
    for file in ["deno.json", "deno.jsonc"] {
        if let Some(text) = read_text(dir, file)? {
            found = Some((file, text));
            break;
        }
    }
    let Some((file, text)) = found else {
        return Ok(None);
    };
    // What reads YAML lets the last comma pass.
    let said: Value = serde_saphyr::from_str(&uncommented(&text)).unwrap_or_default();
    let task = |name: &str| {
        let task = said.get("tasks")?.get(name)?;
        task.as_str()
            .or_else(|| task.get("command")?.as_str())
            .map(str::to_owned)
    };
    let mut reasons = vec![file.to_owned()];
    let framework = said
        .get("imports")
        .and_then(Value::as_object)
        .and_then(|imports| {
            [
                ("fresh", "fresh"),
                ("$fresh/", "fresh"),
                ("hono", "hono"),
                ("@oak/oak", "oak"),
            ]
            .into_iter()
            .find(|(package, _)| imports.contains_key(*package))
        })
        .map(|(_, name)| name.to_owned());

    let start = task("start");
    let entry = match &start {
        // The file the task starts, when it is not one the build makes.
        Some(start) => start.split_whitespace().find(|word| {
            [".ts", ".tsx", ".js", ".mjs"]
                .iter()
                .any(|e| word.ends_with(e))
                && !word.starts_with(['-', '/'])
                && !word.contains("..")
                && dir.join(word).is_file()
        }),
        None => ENTRIES.iter().copied().find(|e| dir.join(e).is_file()),
    };
    let listens = "DENO_SERVE_ADDRESS=tcp:0.0.0.0:$PORT";
    let run = match (&start, entry) {
        (Some(_), _) => {
            reasons.push("a start task".to_owned());
            Some(format!("{KEPT} {listens} deno task start"))
        }
        (None, Some(entry)) => {
            reasons.push(format!("an entry file {entry}"));
            let text = read_text(dir, entry)?.unwrap_or_default();
            Some(if text.contains("export default") {
                format!("{KEPT} deno serve -A --host 0.0.0.0 --port $PORT {entry}")
            } else {
                format!("{KEPT} {listens} deno run -A {entry}")
            })
        }
        (None, None) => {
            reasons.push("nothing to start found: set run.command in hostrix.toml".to_owned());
            None
        }
    };

    let mut build = vec![format!("export {KEPT}"), "deno install".to_owned()];
    if let Some(entry) = entry {
        build.push(format!("deno install --entrypoint {entry}"));
    }
    if task("build").is_some() {
        reasons.push("a build task".to_owned());
        build.push("deno task build".to_owned());
    }
    let confidence = if run.is_some() { 85 } else { 55 };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Node,
            framework,
            confidence,
            reasons,
        },
        hints: Hints {
            build: Some(build.join(" && ")),
            run,
            ..Hints::default()
        },
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn found(files: &[(&str, &str)]) -> Option<Finding> {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        detect(dir.path()).unwrap()
    }

    #[test]
    fn a_project_with_tasks() {
        let fresh = found(&[(
            "deno.json",
            r#"{"imports": {"fresh": "jsr:@fresh/core@^2.3.3"}, "tasks": {
                 "build": {"command": "vite build"}, "start": "deno serve -A _fresh/server.js"}}"#,
        )])
        .unwrap();
        assert_eq!(fresh.detection.stack, Stack::Node);
        assert_eq!(fresh.detection.framework.as_deref(), Some("fresh"));
        assert_eq!(
            fresh.hints.build.as_deref(),
            Some("export DENO_DIR=.deno && deno install && deno task build")
        );
        assert_eq!(
            fresh.hints.run.as_deref(),
            Some("DENO_DIR=.deno DENO_SERVE_ADDRESS=tcp:0.0.0.0:$PORT deno task start")
        );
        // With comments and a comma too many, as its own tools allow.
        let text = "{ // how it starts: \"start\"\n \"tasks\": { /* one */ \
                    \"start\": \"deno run -A src/http.ts # \\\" // no\", },\n}";
        let own = found(&[("deno.jsonc", text), ("src/http.ts", "")]).unwrap();
        let build = own.hints.build.unwrap();
        assert!(build.ends_with("--entrypoint src/http.ts"), "{build}");
    }

    #[test]
    fn a_file_alone_is_started() {
        let run = |text: &str| {
            let found = found(&[("deno.json", "{}"), ("main.ts", text)]);
            found.unwrap().hints.run.unwrap()
        };
        assert_eq!(
            run("Deno.serve(() => new Response())"),
            "DENO_DIR=.deno DENO_SERVE_ADDRESS=tcp:0.0.0.0:$PORT deno run -A main.ts"
        );
        assert_eq!(
            run("export default { fetch() {} };"),
            "DENO_DIR=.deno deno serve -A --host 0.0.0.0 --port $PORT main.ts"
        );
        let nothing = found(&[("deno.json", "{}")]).unwrap();
        assert_eq!(
            (nothing.hints.run, nothing.detection.confidence),
            (None, 55)
        );
        assert!(found(&[("deno.json", "{}"), ("package.json", "{}")]).is_none());
        assert!(found(&[("main.ts", "")]).is_none());
    }
}
