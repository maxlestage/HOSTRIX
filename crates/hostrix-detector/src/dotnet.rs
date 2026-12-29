//! .NET projects: a `.csproj`, `.fsproj` or `.vbproj`, at the root or one
//! directory down (`src/Api/Api.csproj`).
//!
//! A web project (`Microsoft.NET.Sdk.Web`) is preferred to the others; it
//! is published to `out/` and started with `dotnet`, told the address to
//! listen on. The .NET version comes from `global.json`, else the
//! `TargetFramework` (`net10.0` → `10.0`).

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, files_ending, read_text};

/// A project file, relative to the project, and its text.
struct Project {
    path: String,
    text: String,
}

impl Project {
    fn web(&self) -> bool {
        self.text.contains("Microsoft.NET.Sdk.Web")
    }

    fn value(&self, tag: &str) -> Option<&str> {
        let start = self.text.find(&format!("<{tag}>"))? + tag.len() + 2;
        let end = self.text[start..].find(&format!("</{tag}>"))? + start;
        Some(self.text[start..end].trim())
    }

    /// Whether it only tests the others.
    fn tests(&self) -> bool {
        self.text.contains("Microsoft.NET.Test.Sdk")
            || self.value("IsTestProject") == Some("true")
            || (self.path.rsplit_once('.'))
                .is_some_and(|(stem, _)| stem.ends_with("Test") || stem.ends_with("Tests"))
    }

    /// Whether it makes a program, and not a library.
    fn program(&self) -> bool {
        self.value("OutputType")
            .is_some_and(|kind| kind.to_ascii_lowercase().ends_with("exe"))
    }

    /// The name of the built assembly: `AssemblyName`, else the file name.
    fn assembly(&self) -> String {
        self.value("AssemblyName")
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let file = self.path.rsplit('/').next().unwrap_or(&self.path);
                file.rsplit_once('.')
                    .map_or(file, |(stem, _)| stem)
                    .to_owned()
            })
    }
}

fn projects_in(dir: &Path, prefix: &str, found: &mut Vec<Project>) -> HostrixResult<()> {
    let at = if prefix.is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(prefix)
    };
    for suffix in [".csproj", ".fsproj", ".vbproj"] {
        for file in files_ending(&at, suffix) {
            let path = if prefix.is_empty() {
                file.clone()
            } else {
                format!("{prefix}/{file}")
            };
            if let Some(text) = read_text(dir, &path)? {
                found.push(Project { path, text });
            }
        }
    }
    Ok(())
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let mut projects = Vec::new();
    projects_in(dir, "", &mut projects)?;
    projects_in(dir, "src", &mut projects)?;
    for parent in ["", "src"] {
        let base = if parent.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(parent)
        };
        let mut subdirs: Vec<String> = std::fs::read_dir(&base)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.') && name != "src")
            .collect();
        subdirs.sort();
        for sub in subdirs {
            let prefix = if parent.is_empty() {
                sub
            } else {
                format!("{parent}/{sub}")
            };
            projects_in(dir, &prefix, &mut projects)?;
        }
    }
    let solution = files_ending(dir, ".sln")
        .into_iter()
        .chain(files_ending(dir, ".slnx"))
        .next();
    if projects.is_empty() && solution.is_none() {
        return Ok(None);
    }
    let mut reasons = Vec::new();
    if let Some(solution) = &solution {
        reasons.push(solution.clone());
    }
    let served: Vec<&Project> = projects.iter().filter(|p| !p.tests()).collect();
    let web: Vec<&Project> = served.iter().copied().filter(|p| p.web()).collect();
    let programs: Vec<&Project> = served.iter().copied().filter(|p| p.program()).collect();
    let (chosen, confidence) = match (web.as_slice(), programs.as_slice(), served.as_slice()) {
        ([one], ..) => (Some(*one), 90),
        ([], [one], _) | ([], [], [one]) => (Some(*one), 75),
        _ => (None, 50),
    };
    let mut hints = Hints::default();
    let framework = match chosen {
        Some(project) => {
            reasons.push(project.path.clone());
            let assembly = project.assembly();
            hints.build = Some(format!(
                "dotnet publish \"{}\" -c Release -o out",
                project.path
            ));
            hints.output = Some("out".to_owned());
            hints.run = Some(if project.web() {
                format!("dotnet out/{assembly}.dll --urls http://0.0.0.0:$PORT")
            } else {
                format!("dotnet out/{assembly}.dll")
            });
            if let Some(target) = project.value("TargetFramework") {
                reasons.push(format!("TargetFramework {target}"));
                hints.runtime_version = Some(
                    target
                        .trim_start_matches("net")
                        .trim_start_matches("coreapp")
                        .to_owned(),
                );
            }
            project.web().then(|| {
                reasons.push("Microsoft.NET.Sdk.Web: an ASP.NET Core application".to_owned());
                "aspnetcore".to_owned()
            })
        }
        None => {
            let names: Vec<_> = served.iter().map(|p| p.path.as_str()).collect();
            reasons.push(if names.is_empty() {
                "no project to start: set the build and run commands in hostrix.toml".to_owned()
            } else {
                format!(
                    "several projects ({}): set the build and run commands in hostrix.toml",
                    names.join(", ")
                )
            });
            None
        }
    };
    if let Some(text) = read_text(dir, "global.json")?
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(version) = json
            .get("sdk")
            .and_then(|s| s.get("version"))
            .and_then(serde_json::Value::as_str)
    {
        reasons.push(format!("global.json SDK {version}"));
        hints.runtime_version = Some(version.to_owned());
    }

    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Dotnet,
            framework,
            confidence,
            reasons,
        },
        hints,
    }))
}
