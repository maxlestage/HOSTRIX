//! Projects that bring their own image: a `Dockerfile` (or
//! `Containerfile`) at the root.
//!
//! The image is built as it is; the detector reads the port it `EXPOSE`s
//! and the `HEALTHCHECK` path when it is an HTTP check, and names the base
//! image of the last stage in the reasons.

use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, read_text};

/// The instructions of a Dockerfile, continuation lines joined, comments
/// left out: `(INSTRUCTION, arguments)`.
fn instructions(text: &str) -> Vec<(String, String)> {
    let mut joined = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') && current.is_empty() {
            continue;
        }
        match trimmed.strip_suffix('\\') {
            Some(start) => {
                current.push_str(start);
                current.push(' ');
            }
            None => {
                current.push_str(trimmed);
                if !current.trim().is_empty() {
                    joined.push(std::mem::take(&mut current));
                }
                current.clear();
            }
        }
    }
    joined
        .into_iter()
        .filter_map(|line| {
            let (instruction, rest) = line.trim().split_once(char::is_whitespace)?;
            Some((instruction.to_ascii_uppercase(), rest.trim().to_owned()))
        })
        .collect()
}

/// The path of an HTTP health check: `curl -f http://localhost:8080/health`.
fn health_path(command: &str) -> Option<String> {
    let start = command
        .find("http://")
        .or_else(|| command.find("https://"))?;
    let url = command[start..].split_whitespace().next()?;
    let after_scheme = url.split_once("://")?.1;
    let path = after_scheme.find('/').map(|i| &after_scheme[i..])?;
    let path = path.trim_end_matches(['"', '\'', ']', ',']);
    (!path.is_empty()).then(|| path.to_owned())
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let (file, text) = match read_text(dir, "Dockerfile")? {
        Some(text) => ("Dockerfile", text),
        None => match read_text(dir, "Containerfile")? {
            Some(text) => ("Containerfile", text),
            None => return Ok(None),
        },
    };
    let mut reasons = vec![file.to_owned()];
    let mut hints = Hints::default();
    let parsed = instructions(&text);
    let stages = parsed.iter().filter(|(i, _)| i == "FROM").count();
    if let Some((_, from)) = parsed.iter().rev().find(|(i, _)| i == "FROM") {
        let image = from.split_whitespace().next().unwrap_or_default();
        reasons.push(if stages > 1 {
            format!("{stages} stages, the last one from {image}")
        } else {
            format!("from {image}")
        });
    }
    // The ports of the last stage.
    let last_stage = parsed
        .iter()
        .rposition(|(i, _)| i == "FROM")
        .map_or(&parsed[..], |at| &parsed[at..]);
    hints.port = last_stage
        .iter()
        .filter(|(i, _)| i == "EXPOSE")
        .flat_map(|(_, ports)| ports.split_whitespace())
        .find_map(|port| port.split('/').next()?.parse::<u16>().ok())
        .inspect(|port| reasons.push(format!("EXPOSE {port}")));
    hints.health = last_stage
        .iter()
        .find(|(i, _)| i == "HEALTHCHECK")
        .and_then(|(_, command)| health_path(command))
        .inspect(|path| reasons.push(format!("HEALTHCHECK on {path}")));
    let confidence = if parsed.iter().any(|(i, _)| i == "FROM") {
        90
    } else {
        40
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Docker,
            framework: None,
            confidence,
            reasons,
        },
        hints,
    }))
}
