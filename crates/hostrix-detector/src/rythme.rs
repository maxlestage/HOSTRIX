//! Rythme projects, served by Facile or run by Rythme.
//!
//! - **Facile**: an `app.ry` at the root. There is nothing to compile:
//!   the build checks the whole application (`facile check`), after
//!   `rythme install` when a `rythme.toml` names dependencies, and
//!   `facile serve` serves it, reading `$PORT`. An application calling
//!   `health()` answers on `/health`.
//! - **Rythme** alone: a `rythme.toml` project (`rythme run`), else one
//!   program, `main.ry` or the only `.ry` file at the root.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, files_ending, read_text};

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let manifest = read_text(dir, "rythme.toml")?;
    let app = read_text(dir, "app.ry")?;
    let programs: Vec<String> = files_ending(dir, ".ry");
    if manifest.is_none() && app.is_none() && programs.is_empty() {
        return Ok(None);
    }
    let mut reasons = Vec::new();
    let mut hints = Hints::default();
    let install = manifest.as_ref().is_some_and(|text| {
        text.parse::<toml::Table>()
            .ok()
            .and_then(|t| {
                t.get("dependencies")
                    .and_then(toml::Value::as_table)
                    .map(|d| !d.is_empty())
            })
            .unwrap_or(false)
    });
    if manifest.is_some() {
        reasons.push("rythme.toml".to_owned());
    }
    if install {
        reasons.push("dependencies in rythme.toml: rythme install".to_owned());
    }
    let prefix = if install { "rythme install && " } else { "" };

    let (framework, confidence) = if let Some(app) = &app {
        reasons.push("app.ry: a Facile application".to_owned());
        hints.build = Some(format!("{prefix}facile check"));
        hints.run = Some("facile serve".to_owned());
        if app.contains("health()") {
            reasons.push("health(): GET /health".to_owned());
            hints.health = Some("/health".to_owned());
        }
        (Some("facile".to_owned()), 95)
    } else if manifest.is_some() {
        hints.build = Some(format!("{prefix}rythme check"));
        hints.run = Some("rythme run".to_owned());
        (None, 85)
    } else {
        let main = if programs.iter().any(|p| p == "main.ry") {
            Some("main.ry".to_owned())
        } else if programs.len() == 1 {
            Some(programs[0].clone())
        } else {
            None
        };
        match main {
            Some(main) => {
                reasons.push(format!("the program {main}"));
                hints.build = Some(format!("rythme check {main}"));
                hints.run = Some(format!("rythme {main}"));
                (None, 70)
            }
            None => {
                reasons.push(format!(
                    "several programs ({}): set run.command in hostrix.toml",
                    programs.join(", ")
                ));
                (None, 50)
            }
        }
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Rythme,
            framework,
            confidence,
            reasons,
        },
        hints,
    }))
}
