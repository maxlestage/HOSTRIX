//! Projects that bring their own image: a `Dockerfile` (or
//! `Containerfile`) at the root.
//!
//! The image is built as it is; the detector reads the port it `EXPOSE`s
//! (else the one its `compose.yaml` publishes) and the `HEALTHCHECK` path when it is an HTTP check, and names the base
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

/// The ports the servers of the web listen on usually.
const WEB_PORTS: &[u16] = &[80, 8080, 3000, 8000, 5000, 4000];

/// The `PORT` of an `ENV`: `PORT=8080 HOST=0.0.0.0`, `PORT 8080`.
fn port_of(variables: &str) -> Option<u16> {
    let words: Vec<&str> = variables.split_whitespace().collect();
    if let ["PORT", port] = words.as_slice() {
        return port.parse().ok();
    }
    let value = words.iter().find_map(|word| word.strip_prefix("PORT="))?;
    value.trim_matches(['"', '\'']).parse().ok()
}

/// Looks at the project in `dir`: its `Dockerfile` or `Containerfile`, else
/// the one its compose file names, behind what is recognized otherwise.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    for file in ["Dockerfile", "Containerfile"] {
        if let Some(found) = detect_in(dir, file, None)? {
            return Ok(Some(found));
        }
    }
    let Some(compose) = crate::compose::read(dir, ".")? else {
        return Ok(None);
    };
    let Some((file, target)) = compose.dockerfile else {
        return Ok(None);
    };
    let Some(mut found) = detect_in(dir, &file, target.as_deref())? else {
        return Ok(None);
    };
    found
        .detection
        .reasons
        .push(format!("named by {}", compose.file));
    found.detection.confidence = found.detection.confidence.min(60);
    found.hints.dockerfile = Some(file);
    found.hints.target = target;
    Ok(Some(found))
}

/// What the Dockerfile `file` of the project in `dir` says, for its stage
/// `target` or else its last one; `None` without this file.
pub fn detect_in(dir: &Path, file: &str, target: Option<&str>) -> HostrixResult<Option<Finding>> {
    let Some(text) = read_text(dir, file)? else {
        return Ok(None);
    };
    let mut reasons = vec![file.to_owned()];
    let mut hints = Hints::default();
    let mut parsed = instructions(&text);
    if let Some(target) = target {
        let named = |from: &str| {
            let words: Vec<&str> = from.split_whitespace().collect();
            matches!(words.as_slice(), [.., r#as, name]
                if r#as.eq_ignore_ascii_case("as") && name.eq_ignore_ascii_case(target))
        };
        if let Some(at) = parsed.iter().position(|(i, v)| i == "FROM" && named(v)) {
            let next = parsed[at + 1..].iter().position(|(i, _)| i == "FROM");
            parsed.truncate(next.map_or(parsed.len(), |next| at + 1 + next));
            reasons.push(format!("its stage {target}"));
        }
    }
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
    let exposed: Vec<u16> = last_stage
        .iter()
        .filter(|(i, _)| i == "EXPOSE")
        .flat_map(|(_, ports)| ports.split_whitespace())
        .filter_map(|port| port.split('/').next()?.parse().ok())
        .collect();
    let told = last_stage
        .iter()
        .filter(|(i, _)| i == "ENV")
        .find_map(|(_, variables)| port_of(variables));
    hints.port = match (told, exposed.as_slice()) {
        (Some(port), _) => {
            reasons.push(format!("ENV PORT={port}"));
            Some(port)
        }
        (None, []) => crate::compose::read(dir, ".")?.and_then(|compose| {
            let port = compose.port?;
            reasons.push(format!("{}: the port {port}", compose.file));
            Some(port)
        }),
        (None, [first, ..]) => {
            // Of several (a database, metrics…), that of the web.
            let port = WEB_PORTS.iter().find(|port| exposed.contains(port));
            let port = *port.unwrap_or(first);
            reasons.push(format!("EXPOSE {port}"));
            Some(port)
        }
    };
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
