//! Go projects: a `go.mod` at the root of the project.
//!
//! The program to build is the `main` package at the root, else the only
//! one under `cmd/`, else the one under `cmd/` named like the module or
//! the directory. The framework comes from the required modules, the Go
//! version from the `toolchain` line, else the `go` line.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, read_text};

/// Web frameworks, by the module that gives them away.
const FRAMEWORKS: &[(&str, &str)] = &[
    ("github.com/gin-gonic/gin", "gin"),
    ("github.com/labstack/echo", "echo"),
    ("github.com/gofiber/fiber", "fiber"),
    ("github.com/go-chi/chi", "chi"),
    ("github.com/gorilla/mux", "gorilla"),
    ("github.com/beego/beego", "beego"),
    ("connectrpc.com/connect", "connect"),
    ("google.golang.org/grpc", "grpc"),
];

/// Whether the Go files directly in `dir` make a `main` package.
fn is_main(dir: &Path) -> HostrixResult<bool> {
    for file in crate::files_ending(dir, ".go") {
        if file.ends_with("_test.go") {
            continue;
        }
        if let Some(text) = read_text(dir, &file)?
            && text
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with("package "))
                .is_some_and(|l| l.trim_start_matches("package ").trim() == "main")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let Some(go_mod) = read_text(dir, "go.mod")? else {
        return Ok(None);
    };
    let mut reasons = vec!["go.mod".to_owned()];
    let directive = |name: &str| {
        go_mod.lines().map(str::trim).find_map(|l| {
            l.strip_prefix(name)
                .filter(|rest| rest.starts_with(' '))
                .map(|rest| rest.trim().to_owned())
        })
    };
    let module = directive("module").unwrap_or_default();
    let last = module.rsplit('/').next().unwrap_or_default().to_owned();
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut commands = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("cmd")) {
        for entry in entries.filter_map(Result::ok) {
            if entry.file_type().is_ok_and(|t| t.is_dir()) && is_main(&entry.path())? {
                commands.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    commands.sort();
    let (target, name, confidence) = if is_main(dir)? {
        reasons.push("a main package at the root".to_owned());
        let name = if last.is_empty() {
            dir_name.clone()
        } else {
            last.clone()
        };
        (Some(".".to_owned()), name, 90)
    } else if commands.len() == 1 {
        reasons.push(format!("the only program, cmd/{}", commands[0]));
        (
            Some(format!("./cmd/{}", commands[0])),
            commands[0].clone(),
            90,
        )
    } else if let Some(cmd) = commands.iter().find(|c| **c == last || **c == dir_name) {
        reasons.push(format!("cmd/{cmd}, named like the module"));
        (Some(format!("./cmd/{cmd}")), cmd.clone(), 75)
    } else if commands.is_empty() {
        reasons.push("no main package: nothing to run".to_owned());
        (None, String::new(), 40)
    } else {
        reasons.push(format!(
            "several programs (cmd/{}): set run.command in hostrix.toml",
            commands.join(", cmd/")
        ));
        (None, String::new(), 55)
    };

    let framework = FRAMEWORKS
        .iter()
        .find(|(path, _)| go_mod.contains(path))
        .map(|(path, name)| {
            reasons.push(format!("requires {path}"));
            (*name).to_owned()
        });
    let mut hints = Hints::default();
    if let Some(target) = target {
        hints.build = Some(format!(
            "CGO_ENABLED=0 go build -trimpath -ldflags=\"-s -w\" -o bin/{name} {target}"
        ));
        hints.output = Some(format!("bin/{name}"));
        hints.run = Some(format!("./bin/{name}"));
    }
    hints.runtime_version = directive("toolchain")
        .map(|t| t.trim_start_matches("go").to_owned())
        .or_else(|| directive("go"))
        .inspect(|version| reasons.push(format!("Go {version}")));

    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Go,
            framework,
            confidence,
            reasons,
        },
        hints,
    }))
}
