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
//! - **Workspaces** of Node.js: the packages the others use, their
//!   documentation and their tests are not the application; the one that the
//!   `start` script of the root names is. It is built from the root
//!   ([`crate::workspace`]).
//! - **Explanation**: [`Analysis::explain`] says, in plain words, what was
//!   chosen, why, how it is built and started, and what else was possible.

use std::fmt::Write as _;
use std::path::Path;

use hostrix_contracts::model::Stack;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use crate::needs::Needs;
use crate::workspace::Workspace;
use crate::{
    Finding, Hints, deno, docker, dotnet, elixir, go, java, node, php, python, ruby, rust, rythme,
    static_site, wasm,
};

/// Folders never looked into.
pub(crate) const SKIPPED: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    "deps",
    "_build",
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
/// How many members of a workspace are looked at.
const MAX_MEMBERS: usize = 60;
/// What is less sure than this is not proposed as an application of its own.
const WORTH_ALONE: u8 = 60;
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
    /// How it is built and started from the root of the repository, when it
    /// is a member of a workspace of Node.js.
    #[serde(default)]
    pub workspace: Option<Hints>,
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
    let detectors: [Detect; 14] = [
        rust::detect,
        node::detect,
        deno::detect,
        python::detect,
        go::detect,
        php::detect,
        ruby::detect,
        elixir::detect,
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
            workspace: None,
        })
        .collect())
}

/// What the workspace of `dir` says of those found in it: how they are built
/// from its root, and which one is the application.
fn in_workspace(
    dir: &Path,
    space: &Workspace,
    candidates: &mut Vec<Candidate>,
) -> HostrixResult<()> {
    for candidate in candidates.iter_mut() {
        if candidate.finding.detection.stack == Stack::Node {
            if candidate.workspace.is_some() {
                continue;
            }
            candidate.workspace = space.hints(dir, &candidate.root)?;
            if candidate.workspace.is_some() {
                let reason = "a member of the workspace: built from its root";
                candidate.finding.detection.reasons.push(reason.to_owned());
            }
        }
    }
    let serves = |c: &Candidate| c.root != "." && runs(std::slice::from_ref(c));
    // A program of another language at the root: its members are its pages.
    if let Some(program) = candidates.iter().position(|c| {
        let stack = c.finding.detection.stack;
        c.root == "." && stack != Stack::Node && rank(stack) == 3 && c.finding.hints.run.is_some()
    }) {
        let sure = candidates[program].finding.detection.confidence;
        for candidate in candidates.iter_mut().filter(|c| c.root != ".") {
            let detection = &mut candidate.finding.detection;
            detection.confidence = detection.confidence.min(sure.saturating_sub(AMBIGUITY_GAP));
        }
        return Ok(());
    }
    let started = space.started().map(str::to_owned);
    if let Some(started) = started
        && candidates.iter().any(|c| c.root == started && serves(c))
    {
        for candidate in candidates.iter_mut() {
            let detection = &mut candidate.finding.detection;
            if candidate.root == started && detection.stack == Stack::Node {
                detection.confidence = 95;
                let reason = "the start script of the root starts it";
                detection.reasons.push(reason.to_owned());
            } else {
                detection.confidence = detection.confidence.min(80);
            }
        }
        return Ok(());
    }
    // A library is an application to no one, unless there is nothing else.
    if candidates
        .iter()
        .any(|c| serves(c) && !space.is_used(&c.root))
    {
        candidates.retain(|c| !space.is_used(&c.root));
    }
    if candidates
        .iter()
        .any(|c| serves(c) && !space.is_aside(&c.root))
    {
        for candidate in candidates.iter_mut().filter(|c| space.is_aside(&c.root)) {
            let detection = &mut candidate.finding.detection;
            detection.confidence = detection.confidence.min(60);
            let reason = "it shows or tests the others";
            detection.reasons.push(reason.to_owned());
        }
    }
    Ok(())
}

/// Puts `built`, an application that Nx builds, in the place of what was read
/// in its folder; its Dockerfile stays, unless it only copies what Nx makes.
fn as_nx_says(dir: &Path, all: &mut Vec<Candidate>, built: Candidate) -> HostrixResult<()> {
    let dockerfile = crate::read_text(&dir.join(&built.root), "Dockerfile")?.unwrap_or_default();
    let copies = dockerfile.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some("COPY") && words.next().is_some_and(|from| from.starts_with("dist"))
    });
    all.retain(|other| {
        let docker = other.finding.detection.stack == Stack::Docker;
        other.root != built.root || (docker && !copies)
    });
    all.push(built);
    Ok(())
}

/// What is found in the folders of `dir`: those where a monorepo keeps its
/// applications, else each of them.
fn below(dir: &Path) -> HostrixResult<Vec<Candidate>> {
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
    Ok(nested)
}

/// The folders of `dir` whose projects may be deployed alone, also when its
/// root is a project too.
pub fn folders(dir: &Path) -> HostrixResult<std::collections::BTreeSet<String>> {
    Ok(alone(&below(dir)?))
}

/// The folders of those of `candidates` that may be deployed alone.
fn alone<'a>(
    candidates: impl IntoIterator<Item = &'a Candidate>,
) -> std::collections::BTreeSet<String> {
    (candidates.into_iter())
        .filter(|c| c.finding.detection.confidence >= WORTH_ALONE)
        .map(|c| c.root.clone())
        .collect()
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
        if root != "."
            && let Some(space) = crate::workspace::read(dir)?
        {
            for candidate in &mut candidates {
                if candidate.finding.detection.stack == Stack::Node {
                    candidate.workspace = space.hints(dir, root)?;
                }
            }
        }
        if let Some(built) = crate::nx::candidate(dir, root)? {
            as_nx_says(dir, &mut candidates, built)?;
        }
        candidates.sort_by(order);
        return with_needs(dir, root, conclude(candidates, false));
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
        let mut nested = below(dir)?;
        let space = crate::workspace::read(dir)?;
        if let Some(space) = &space {
            // Wherever the workspace says they are.
            for path in space.paths().take(MAX_MEMBERS) {
                if !nested.iter().any(|c: &Candidate| c.root == path) {
                    nested.extend(at(dir, path)?);
                }
            }
        }
        let built = crate::nx::candidates(dir)?;
        if !built.is_empty() {
            // Its root has what they all use: it is none of them.
            candidates.retain(|c| c.finding.detection.stack != Stack::Node);
        }
        for built in built.into_iter().take(MAX_MEMBERS) {
            let all = match built.root.as_str() {
                "." => &mut candidates,
                _ => &mut nested,
            };
            as_nx_says(dir, all, built)?;
        }
        let projects: std::collections::BTreeSet<&str> =
            nested.iter().map(|c| c.root.as_str()).collect();
        monorepo = workspace || projects.len() > 1;
        if !nested.is_empty() {
            // The root of a workspace only describes the workspace.
            candidates.retain(|c| runs(std::slice::from_ref(c)));
            candidates.extend(nested);
            if let Some(space) = &space {
                in_workspace(dir, space, &mut candidates)?;
            }
        }
    }
    candidates.sort_by(order);
    with_needs(dir, ".", conclude(candidates, monorepo))
}

/// Reads what the chosen project needs; nothing was recognized in `root`
/// otherwise.
fn with_needs(dir: &Path, root: &str, mut analysis: Analysis) -> HostrixResult<Analysis> {
    if let Some(chosen) = &mut analysis.chosen {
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
        let elsewhere = match crate::hosts::read(&project, ".")? {
            None if chosen.root != "." => crate::hosts::read(dir, &chosen.root)?,
            found => found,
        };
        if let Some(elsewhere) = &elsewhere {
            crate::hosts::follow(&project, elsewhere, chosen)?;
        }
        analysis.needs = crate::needs::detect(
            &project,
            &chosen.finding.detection,
            &chosen.finding.hints,
            around.as_ref(),
            elsewhere.as_ref(),
        )?;
        // Those named for the whole repository.
        if chosen.root != "." {
            crate::packages::asked(dir, &mut analysis.needs.packages)?;
        }
    } else {
        // `hostrix.toml` may say all the rest.
        analysis.needs.packages = crate::packages::read(&dir.join(root))?;
        analysis.needs.processes = crate::needs::processes(&dir.join(root))?;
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
    /// The folders of the projects that may be deployed alone, sorted.
    pub fn folders(&self) -> std::collections::BTreeSet<String> {
        alone(self.chosen.iter().chain(&self.alternatives))
    }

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
            text.push_str("Another project is about as likely: choose the folder of the application in its settings, or say it with app.root in hostrix.toml.\n");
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
