//! What a service would do, read before anyone installs it: what is refused
//! whoever made it, and what a person should know.

use hostrix_contracts::prelude::HostrixResult;
use hostrix_manifest::Manifest;
use serde::Serialize;

use crate::service::Edition;

/// Something a person should know of a service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Point {
    /// It starts from this image, pinned: nobody can change what it is.
    Image {
        /// The image, with its digest.
        image: String,
    },
    /// Its image is made by running this on the server, in a container.
    Runs {
        /// The command.
        command: String,
    },
    /// It keeps data in this folder.
    Keeps {
        /// The volume.
        volume: String,
        /// Where it sees it.
        path: String,
    },
    /// It is given a database of its own.
    Database {
        /// The engine.
        engine: String,
    },
    /// It is given this memory, at most.
    Memory {
        /// In mebibytes.
        mib: u32,
    },
    /// HOSTRIX calls it by itself, at some hours or after some events.
    Called,
}

/// What reading a service gives.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Why it is not installed; empty: it may be.
    pub refused: Vec<String>,
    /// What to know of it.
    pub points: Vec<Point>,
}

/// Reads `edition`, a service.
pub fn check(edition: &Edition) -> HostrixResult<Report> {
    let service = edition.service()?;
    let mut report = Report::default();
    match edition.files().get("Dockerfile") {
        Some(text) => dockerfile(text, &mut report),
        None => report.refused.push("it has no Dockerfile".into()),
    }
    let manifest = edition.manifest()?;
    settings(&manifest, &mut report);
    for need in &service.databases {
        let engine = need.engine.title().to_owned();
        report.points.push(Point::Database { engine });
    }
    for path in edition.files().keys() {
        // Read before the Dockerfile, or in its place.
        if path == "Containerfile" || path.ends_with(".dockerignore") {
            report
                .refused
                .push(format!("{path}: its Dockerfile says it all"));
        }
    }
    Ok(report)
}

fn settings(manifest: &Manifest, report: &mut Report) {
    let mut refuse = |what: &str| report.refused.push(format!("hostrix.toml: {what}"));
    if manifest.app.mode != Some(hostrix_contracts::model::ExecutionMode::Container) {
        // Never a program of the server itself.
        refuse("it must say `mode = \"container\"`");
    }
    if manifest.app.root.is_some() {
        refuse("no `root`: it is at the top");
    }
    if manifest.build.command.is_some() || manifest.build.test.is_some() {
        refuse("no command in [build]: its Dockerfile makes it");
    }
    if manifest.run.memory_mib.is_none() {
        refuse("it must say the memory it may take ([run] memory_mib)");
    }
    if let Some(mib) = manifest.run.memory_mib {
        report.points.push(Point::Memory { mib });
    }
    for (volume, path) in &manifest.run.volumes {
        report.points.push(Point::Keeps {
            volume: volume.clone(),
            path: path.clone(),
        });
    }
    if !manifest.triggers.is_empty() || !manifest.workflows.is_empty() {
        report.points.push(Point::Called);
    }
}

/// The instructions of a Dockerfile, each on one line, without comments.
fn instructions(text: &str) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    let mut whole = String::new();
    let mut started = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(comment) = line.strip_prefix('#') {
            // Before anything else, a comment may change how the rest is
            // read, and by what.
            let said = comment.split('=').next().unwrap_or_default().trim();
            if !started && ["syntax", "escape", "check"].contains(&said.to_lowercase().as_str()) {
                return Err(format!("no `# {said}=` in its Dockerfile"));
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        started = true;
        match line.strip_suffix('\\') {
            Some(more) => {
                whole.push_str(more.trim_end());
                whole.push(' ');
            }
            None => {
                whole.push_str(line);
                all.push(std::mem::take(&mut whole));
            }
        }
    }
    if !whole.is_empty() {
        return Err("its Dockerfile ends in the middle of a line".into());
    }
    Ok(all)
}

/// Whether `image` names one image for ever: with its digest, and nothing
/// left to be filled.
fn is_pinned(image: &str) -> bool {
    let digest = image.split_once("@sha256:").map(|(_, digest)| digest);
    !image.contains('$')
        && digest.is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn dockerfile(text: &str, report: &mut Report) {
    let all = match instructions(text) {
        Ok(all) => all,
        Err(why) => return report.refused.push(why),
    };
    let mut stages: Vec<String> = Vec::new();
    for line in all {
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((&line, ""));
        let rest = rest.trim();
        match word.to_ascii_uppercase().as_str() {
            "FROM" => {
                let mut words = rest.split_whitespace().filter(|w| !w.starts_with("--"));
                let image = words.next().unwrap_or_default().to_owned();
                if !stages.contains(&image.to_lowercase()) {
                    if is_pinned(&image) {
                        report.points.push(Point::Image { image });
                    } else {
                        report.refused.push(format!(
                            "the image `{image}` is not pinned by its digest (@sha256:…): it could change"
                        ));
                    }
                }
                if words.next().is_some_and(|w| w.eq_ignore_ascii_case("as")) {
                    stages.extend(words.next().map(str::to_lowercase));
                }
            }
            "RUN" if rest.starts_with("--") || rest.contains("<<") => {
                report
                    .refused
                    .push(format!("`{line}`: a plain RUN, without option nor <<"));
            }
            "RUN" => report.points.push(Point::Runs {
                command: rest.to_owned(),
            }),
            "ADD" => {
                report
                    .refused
                    .push(format!("`{line}`: COPY, not ADD, which may read the web"));
            }
            "COPY" => {
                let from = rest
                    .split_whitespace()
                    .find_map(|w| w.strip_prefix("--from="));
                let known = from.is_none_or(|from| {
                    stages.contains(&from.to_lowercase())
                        || from.parse::<usize>().is_ok_and(|n| n < stages.len())
                });
                if !known || rest.contains("<<") {
                    report
                        .refused
                        .push(format!("`{line}`: COPY from its files or its stages only"));
                }
            }
            "ENV" | "CMD" | "ENTRYPOINT" | "USER" | "WORKDIR" | "LABEL" | "EXPOSE"
            | "STOPSIGNAL" | "SHELL" | "HEALTHCHECK" | "VOLUME" | "ARG" => {}
            _ => report
                .refused
                .push(format!("`{line}`: not an instruction it may use")),
        }
    }
    if !report
        .points
        .iter()
        .any(|p| matches!(p, Point::Image { .. }))
    {
        report.refused.push("it starts from no image".into());
    }
}
