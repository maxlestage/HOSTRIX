//! The whole analysis of a project: every detector looks at it, the most
//! confident finding wins, and the choice is explained.
//!
//! - **Ties** go to the language of the project before Rythme, a
//!   Dockerfile, then plain files: a Rust service that also has a
//!   Dockerfile is built as Rust, the Dockerfile stays an alternative.
//! - **Monorepos**: when the root holds nothing that runs (a workspace of
//!   `turbo.json`, `nx.json`, `pnpm-workspace.yaml`, or no project at
//!   all), the usual folders (`apps/*`, `services/*`, `packages/*`, then
//!   every folder) are looked at. Two projects about as likely as each
//!   other make the analysis ambiguous: `app.root` in `hostrix.toml` then
//!   says which one.
//! - **Explanation**: [`Analysis::explain`] says, in plain words, what was
//!   chosen, why, how it is built and started, and what else was possible.

use std::fmt::Write as _;
use std::path::Path;

use hostrix_contracts::model::Stack;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use crate::needs::Needs;
use crate::{
    Finding, deno, docker, dotnet, go, java, node, php, python, ruby, rust, rythme, static_site,
    wasm,
};

/// Folders never looked into.
pub(crate) const SKIPPED: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    "dist",
    "build",
    "out",
    "bin",
    "obj",
    ".git",
    ".github",
    ".venv",
    "venv",
    "__pycache__",
    "tests",
    "test",
    "docs",
    "examples",
    "scripts",
];
/// Folders where a monorepo keeps its applications, looked at first.
const APP_FOLDERS: &[&str] = &["apps", "services", "packages", "projects"];
/// Files that make the root a workspace rather than an application.
const WORKSPACE_FILES: &[&str] = &[
    "turbo.json",
    "nx.json",
    "lerna.json",
    "pnpm-workspace.yaml",
    "rush.json",
];
/// Two candidates closer than this are about as likely as each other.
const AMBIGUITY_GAP: u8 = 10;
/// How much an ambiguity costs the confidence of the choice.
const AMBIGUITY_PENALTY: u8 = 20;

/// A finding, and where it was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// The directory of the project, relative to the repository (`.` for
    /// the root).
    pub root: String,
    /// What was found there.
    pub finding: Finding,
}

/// What the analysis of a repository concluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    /// What will be built, when anything was recognized.
    pub chosen: Option<Candidate>,
    /// The other possibilities, the most likely first.
    pub alternatives: Vec<Candidate>,
    /// Whether the repository holds several projects.
    pub monorepo: bool,
    /// Whether another candidate was about as likely as the chosen one.
    pub ambiguous: bool,
    /// How sure the analysis is of its choice, from 0 to 100.
    pub confidence: u8,
    /// What the chosen project needs around it, to be proposed.
    #[serde(default)]
    pub needs: Needs,
}

/// Ties go to the first of these.
fn rank(stack: Stack) -> u8 {
    match stack {
        Stack::Docker => 1,
        Stack::Static => 0,
        Stack::Rythme => 2,
        _ => 3,
    }
}

/// A detector of one technology.
type Detect = fn(&Path) -> HostrixResult<Option<Finding>>;

/// Every detector, on `dir`.
fn findings(dir: &Path) -> HostrixResult<Vec<Finding>> {
    let detectors: [Detect; 13] = [
        rust::detect,
        node::detect,
        deno::detect,
        python::detect,
        go::detect,
        php::detect,
        ruby::detect,
        java::detect,
        dotnet::detect,
        rythme::detect,
        wasm::detect,
        docker::detect,
        static_site::detect,
    ];
    let mut found = Vec::new();
    for detect in detectors {
        if let Some(finding) = detect(dir)? {
            found.push(finding);
        }
    }
    assets(dir, &mut found)?;
    Ok(found)
}

/// How sure one is of a `package.json` that only makes the assets of an
/// application of another language.
const ASSETS: u8 = 50;

/// A Laravel, Django or Rails application often has a `package.json` too,
/// for its styles: it is not a site of its own, and is built with it.
fn assets(dir: &Path, found: &mut [Finding]) -> HostrixResult<()> {
    let node = |f: &Finding| f.detection.stack == Stack::Node && f.hints.run.is_none();
    if !found.iter().any(node) {
        return Ok(());
    }
    let mut served = false;
    for finding in found.iter_mut() {
        let language = !matches!(
            finding.detection.stack,
            Stack::Node | Stack::Static | Stack::Docker | Stack::Rythme | Stack::Wasm
        );
        if !language || finding.detection.framework.is_none() || finding.hints.run.is_none() {
            continue;
        }
        served = true;
        // PHP has it after Composer; Rails builds its own.
        if matches!(finding.detection.stack, Stack::Python | Stack::Go)
            && let Some(assets) = node::assets(dir)?
        {
            let hints = &mut finding.hints;
            hints.build = Some(match hints.build.take() {
                Some(build) => format!("{assets} && {build}"),
                None => assets,
            });
            let reason = "package.json: the assets are built with it";
            finding.detection.reasons.push(reason.to_owned());
        }
    }
    if served {
        for finding in found.iter_mut().filter(|f| node(f)) {
            finding.detection.confidence = finding.detection.confidence.min(ASSETS);
            let reason = "the assets of the application beside it";
            finding.detection.reasons.push(reason.to_owned());
        }
    }
    Ok(())
}

fn order(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    let key = |c: &Candidate| {
        (
            c.finding.detection.confidence,
            rank(c.finding.detection.stack),
        )
    };
    key(b).cmp(&key(a)).then_with(|| a.root.cmp(&b.root))
}

/// Whether what was found at `root` can run (or be served) by itself.
fn runs(candidates: &[Candidate]) -> bool {
    candidates.iter().any(|c| {
        c.finding.detection.confidence >= 70
            && (c.finding.hints.run.is_some()
                || c.finding.hints.output.is_some()
                || c.finding.detection.stack == Stack::Docker)
    })
}

fn subfolders(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') && !SKIPPED.contains(&name.as_str()))
        .collect();
    found.sort();
    found
}

fn at(dir: &Path, root: &str) -> HostrixResult<Vec<Candidate>> {
    let path = if root == "." {
        dir.to_path_buf()
    } else {
        dir.join(root)
    };
    Ok(findings(&path)?
        .into_iter()
        .map(|finding| Candidate {
            root: root.to_owned(),
            finding,
        })
        .collect())
}

/// Analyzes the repository checked out in `dir`; `root` (from `app.root`)
/// says where the project is when the repository holds several.
pub fn analyze(dir: &Path, root: Option<&str>) -> HostrixResult<Analysis> {
    if let Some(root) = root {
        let root = root.trim_matches('/');
        if root.split('/').any(|part| part == ".." || part.is_empty()) && root != "." {
            return Err(HostrixError::invalid(format!(
                "app.root {root:?} is not inside the repository"
            )));
        }
        if !hostrix_core::tree::inside(dir, root)?.is_some_and(|at| at.is_dir()) {
            return Err(HostrixError::invalid(format!(
                "app.root {root:?} is not a folder of the repository"
            )));
        }
        let mut candidates = at(dir, root)?;
        candidates.sort_by(order);
        return with_needs(dir, conclude(candidates, false));
    }

    let mut candidates = at(dir, ".")?;
    let npm_workspaces = crate::read_text(dir, "package.json")?
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|json| json.get("workspaces").is_some());
    let workspace = npm_workspaces || WORKSPACE_FILES.iter().any(|f| dir.join(f).is_file());
    // A root that knows what it holds (a Rust workspace with several
    // binaries, say) is built from the root: the choice is left to the
    // manifest rather than to one of its members taken alone.
    let best_root = candidates
        .iter()
        .map(|c| c.finding.detection.confidence)
        .max()
        .unwrap_or(0);
    let descend = workspace || best_root < 50;
    let mut monorepo = false;
    if descend {
        let mut nested = Vec::new();
        for folder in APP_FOLDERS {
            for sub in subfolders(&dir.join(folder)) {
                nested.extend(at(dir, &format!("{folder}/{sub}"))?);
            }
        }
        if nested.is_empty() {
            for sub in subfolders(dir) {
                if !APP_FOLDERS.contains(&sub.as_str()) {
                    nested.extend(at(dir, &sub)?);
                }
            }
        }
        let projects: std::collections::BTreeSet<&str> =
            nested.iter().map(|c| c.root.as_str()).collect();
        monorepo = workspace || projects.len() > 1;
        if !nested.is_empty() {
            // The root of a workspace only describes the workspace.
            candidates.retain(|c| runs(std::slice::from_ref(c)));
            candidates.extend(nested);
        }
    }
    candidates.sort_by(order);
    with_needs(dir, conclude(candidates, monorepo))
}

/// Reads what the chosen project needs.
fn with_needs(dir: &Path, mut analysis: Analysis) -> HostrixResult<Analysis> {
    if let Some(chosen) = &analysis.chosen {
        let project = if chosen.root == "." {
            dir.to_path_buf()
        } else {
            dir.join(&chosen.root)
        };
        // Beside the project, or at the root of a repository that has several.
        let around = match crate::compose::read(&project, ".")? {
            None if chosen.root != "." => crate::compose::read(dir, &chosen.root)?,
            found => found,
        };
        analysis.needs = crate::needs::detect(
            &project,
            &chosen.finding.detection,
            &chosen.finding.hints,
            around.as_ref(),
        )?;
    }
    Ok(analysis)
}

fn conclude(mut candidates: Vec<Candidate>, monorepo: bool) -> Analysis {
    if candidates.is_empty() {
        return Analysis {
            chosen: None,
            alternatives: Vec::new(),
            monorepo,
            ambiguous: false,
            confidence: 0,
            needs: Needs::default(),
        };
    }
    let chosen = candidates.remove(0);
    let best = chosen.finding.detection.confidence;
    let ambiguous = candidates.iter().any(|c| {
        c.root != chosen.root
            && best.saturating_sub(c.finding.detection.confidence) < AMBIGUITY_GAP
            && runs(std::slice::from_ref(c))
    });
    let confidence = if ambiguous {
        best.saturating_sub(AMBIGUITY_PENALTY)
    } else {
        best
    };
    Analysis {
        chosen: Some(chosen),
        alternatives: candidates,
        monorepo,
        ambiguous,
        confidence,
        needs: Needs::default(),
    }
}

fn describe(candidate: &Candidate) -> String {
    let detection = &candidate.finding.detection;
    let mut text = detection.stack.label().to_owned();
    if let Some(framework) = &detection.framework {
        let _ = write!(text, " ({framework})");
    }
    if candidate.root != "." {
        let _ = write!(text, " in {}/", candidate.root);
    }
    text
}

impl Analysis {
    /// The choice, in plain words, for people to read.
    pub fn explain(&self) -> String {
        let Some(chosen) = &self.chosen else {
            return "Nothing was recognized: add a hostrix.toml with build.command and run.command, or a Dockerfile.".to_owned();
        };
        let mut text = format!("{}, {} % sure.\n", describe(chosen), self.confidence);
        if self.monorepo {
            text.push_str("The repository holds several projects.\n");
        }
        text.push_str("Why:\n");
        for reason in &chosen.finding.detection.reasons {
            let _ = writeln!(text, "- {reason}");
        }
        let hints = &chosen.finding.hints;
        for (label, value) in [
            ("Build", &hints.build),
            ("Start", &hints.run),
            ("Output", &hints.output),
            ("Health", &hints.health),
            ("Version", &hints.runtime_version),
        ] {
            if let Some(value) = value {
                let _ = writeln!(text, "{label}: {value}");
            }
        }
        if let Some(port) = hints.port {
            let _ = writeln!(text, "Port: {port}");
        }
        if self.ambiguous {
            text.push_str("Another project is about as likely: say which one with app.root in hostrix.toml.\n");
        }
        if !self.alternatives.is_empty() {
            let others: Vec<String> = self
                .alternatives
                .iter()
                .take(5)
                .map(|c| format!("{} {} %", describe(c), c.finding.detection.confidence))
                .collect();
            let _ = writeln!(text, "Also possible: {}.", others.join(", "));
        }
        text
    }
}
