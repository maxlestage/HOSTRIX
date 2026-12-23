//! The architecture of the workspace, checked on every run (and so in the CI):
//!
//! - `docs/architecture/crates.md` tells the truth: every crate and program
//!   has its row, with its description and its HOSTRIX dependencies and
//!   dependents as the `Cargo.toml` files say them, and sits in exactly one
//!   layer. When a crate changes, the table is written again with
//!   `UPDATE_CRATES_DOC=1 cargo test -p hostrixd --test crates`;
//! - no crate uses a layer below its own (normal, build and platform
//!   dependencies; the tests may reach any layer);
//! - no dependency of any kind, tests included, forms a cycle;
//! - every crate sits in exactly one plane, and nothing that serves the
//!   applications uses what decides ([`Plane::may_use`]).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use hostrix_contracts::cloud::Plane;

const BEGIN: &str = "<!-- generated: crates -->";
const END: &str = "<!-- end -->";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Member {
    name: String,
    description: String,
    /// Normal, build and platform dependencies.
    uses: BTreeSet<String>,
    /// Dependencies of the tests.
    tests_use: BTreeSet<String>,
}

/// The HOSTRIX crates of a dependency table.
fn hostrix_keys(table: Option<&toml::Value>) -> BTreeSet<String> {
    table
        .and_then(toml::Value::as_table)
        .map(|d| {
            d.keys()
                .filter(|k| k.starts_with("hostrix"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// The crates (`crates/`) and the programs (`apps/`) of the workspace.
fn members() -> (Vec<Member>, usize) {
    let mut members = Vec::new();
    let mut crates = 0;
    for folder in ["crates", "apps"] {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(root().join(folder))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.join("Cargo.toml").is_file())
            .collect();
        dirs.sort();
        for dir in dirs {
            let manifest: toml::Table = std::fs::read_to_string(dir.join("Cargo.toml"))
                .unwrap()
                .parse()
                .unwrap();
            let package = manifest["package"].as_table().unwrap();
            let mut uses = hostrix_keys(manifest.get("dependencies"));
            uses.extend(hostrix_keys(manifest.get("build-dependencies")));
            let mut tests_use = hostrix_keys(manifest.get("dev-dependencies"));
            for target in manifest
                .get("target")
                .and_then(toml::Value::as_table)
                .into_iter()
                .flat_map(|t| t.values())
            {
                uses.extend(hostrix_keys(target.get("dependencies")));
                uses.extend(hostrix_keys(target.get("build-dependencies")));
                tests_use.extend(hostrix_keys(target.get("dev-dependencies")));
            }
            members.push(Member {
                name: package["name"].as_str().unwrap().to_owned(),
                description: package
                    .get("description")
                    .and_then(toml::Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                uses,
                tests_use,
            });
            if folder == "crates" {
                crates += 1;
            }
        }
    }
    (members, crates)
}

fn table(members: &[Member]) -> String {
    let mut used_by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for m in members {
        for u in &m.uses {
            used_by
                .entry(u.as_str())
                .or_default()
                .insert(m.name.as_str());
        }
    }
    let list = |names: Vec<&str>| {
        if names.is_empty() {
            "—".to_owned()
        } else {
            names
                .iter()
                .map(|n| format!("`{}`", n.trim_start_matches("hostrix-")))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let mut out = String::from(
        "| Crate | What it does | Depends on | Used by |\n| --- | --- | --- | --- |\n",
    );
    for m in members {
        let description = m
            .description
            .split_once(": ")
            .map_or(m.description.as_str(), |(_, rest)| rest)
            .replace('|', "\\|");
        out.push_str(&format!(
            "| `{}` | {} | {} | {} |\n",
            m.name,
            description,
            list(m.uses.iter().map(String::as_str).collect()),
            list(
                used_by
                    .get(m.name.as_str())
                    .map(|s| s.iter().copied().collect())
                    .unwrap_or_default()
            ),
        ));
    }
    out
}

#[test]
fn the_crates_document_matches_the_workspace() {
    let (members, crates) = members();
    let file = root().join("docs/architecture/crates.md");
    let text = std::fs::read_to_string(&file).unwrap();
    let start = text.find(BEGIN).expect("the generated table's start") + BEGIN.len();
    let end = text[start..].find(END).expect("the generated table's end") + start;
    let wanted = format!("\n\n{}\n", table(&members));
    if text[start..end] != wanted {
        if std::env::var_os("UPDATE_CRATES_DOC").is_some() {
            std::fs::write(&file, format!("{}{wanted}{}", &text[..start], &text[end..])).unwrap();
        } else {
            panic!(
                "docs/architecture/crates.md is out of date: \
                 UPDATE_CRATES_DOC=1 cargo test -p hostrixd --test crates"
            );
        }
    }
    assert!(
        text.contains(&format!("{crates} crates")),
        "the document gives another count than {crates} crates"
    );
}

/// The layer of each crate: the row of `## Layers` it is in, from the top.
fn layers() -> BTreeMap<String, usize> {
    let text = std::fs::read_to_string(root().join("docs/architecture/crates.md")).unwrap();
    let section = text
        .split("## Layers")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .expect("a section ## Layers");
    let mut layers = BTreeMap::new();
    for (i, row) in section
        .lines()
        .filter(|l| l.starts_with("| ") && l.contains('`'))
        .enumerate()
    {
        for name in row.split('`').skip(1).step_by(2) {
            layers.insert(name.to_owned(), i);
        }
    }
    layers
}

/// The dependencies that go to a layer below their crate's: (crate, dependency).
fn crossings(
    layers: &BTreeMap<String, usize>,
    uses: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for (name, deps) in uses {
        for dep in deps {
            if layers[dep] > layers[name] {
                found.push((name.clone(), dep.clone()));
            }
        }
    }
    found
}

/// A cycle of `graph`, as the crates along it, if there is one.
fn cycle(graph: &BTreeMap<String, BTreeSet<String>>) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Open,
        Done,
    }
    fn visit(
        node: &str,
        graph: &BTreeMap<String, BTreeSet<String>>,
        marks: &mut BTreeMap<String, Mark>,
        path: &mut Vec<String>,
    ) -> Option<Vec<String>> {
        match marks.get(node) {
            Some(Mark::Done) => return None,
            Some(Mark::Open) => {
                let from = path.iter().position(|n| n == node).unwrap();
                let mut found = path[from..].to_vec();
                found.push(node.to_owned());
                return Some(found);
            }
            None => {}
        }
        marks.insert(node.to_owned(), Mark::Open);
        path.push(node.to_owned());
        for next in graph.get(node).into_iter().flatten() {
            if let Some(found) = visit(next, graph, marks, path) {
                return Some(found);
            }
        }
        path.pop();
        marks.insert(node.to_owned(), Mark::Done);
        None
    }
    let mut marks = BTreeMap::new();
    graph
        .keys()
        .find_map(|node| visit(node, graph, &mut marks, &mut Vec::new()))
}

#[test]
fn no_crate_uses_a_layer_below_its_own() {
    let (members, _) = members();
    let layers = layers();
    let uses = members
        .iter()
        .map(|m| (m.name.clone(), m.uses.clone()))
        .collect();
    let found = crossings(&layers, &uses);
    assert!(
        found.is_empty(),
        "dependencies against the layers of docs/architecture/crates.md: {found:?}"
    );
}

#[test]
fn no_dependency_forms_a_cycle() {
    let (members, _) = members();
    let graph = members
        .iter()
        .map(|m| {
            (
                m.name.clone(),
                m.uses.union(&m.tests_use).cloned().collect(),
            )
        })
        .collect();
    assert_eq!(cycle(&graph), None);
}

#[test]
fn the_checks_catch_what_they_are_for() {
    let graph = |edges: &[(&str, &str)]| {
        let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (a, b) in edges {
            g.entry((*a).to_owned())
                .or_default()
                .insert((*b).to_owned());
            g.entry((*b).to_owned()).or_default();
        }
        g
    };
    assert_eq!(cycle(&graph(&[("a", "b"), ("b", "c"), ("a", "c")])), None);
    assert_eq!(
        cycle(&graph(&[("a", "b"), ("b", "c"), ("c", "a")])),
        Some(vec!["a".into(), "b".into(), "c".into(), "a".into()])
    );
    assert_eq!(
        cycle(&graph(&[("x", "x")])),
        Some(vec!["x".into(), "x".into()])
    );
    let layers: BTreeMap<String, usize> = [("core".into(), 0), ("deploy".into(), 1)].into();
    assert!(crossings(&layers, &graph(&[("deploy", "core")])).is_empty());
    assert_eq!(
        crossings(&layers, &graph(&[("core", "deploy")])),
        [("core".to_owned(), "deploy".to_owned())]
    );
}

#[test]
fn every_crate_sits_in_exactly_one_layer() {
    let (members, _) = members();
    let text = std::fs::read_to_string(root().join("docs/architecture/crates.md")).unwrap();
    let layers = text
        .split("## Layers")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .expect("a section ## Layers");
    for m in &members {
        let short = format!("`{}`", m.name.trim_start_matches("hostrix-"));
        let rows = layers
            .lines()
            .filter(|l| l.starts_with('|'))
            .filter(|l| l.contains(&format!("`{}`", m.name)) || l.contains(&short))
            .count();
        assert_eq!(rows, 1, "{} in {rows} layers", m.name);
    }
}

/// The plane of each crate, by the rows of `## Planes`; none: shared.
fn planes() -> Vec<(String, Option<Plane>)> {
    let text = std::fs::read_to_string(root().join("docs/architecture/crates.md")).unwrap();
    let section = text
        .split("## Planes")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .expect("a section ## Planes");
    let mut planes = Vec::new();
    for row in section
        .lines()
        .filter(|l| l.starts_with("| ") && l.contains('`'))
    {
        let title = row.split('|').nth(1).unwrap().trim();
        let plane = Plane::ALL.into_iter().find(|p| p.title() == title);
        assert!(plane.is_some() || title == "Shared", "no plane `{title}`");
        for name in row.split('`').skip(1).step_by(2) {
            planes.push((name.to_owned(), plane));
        }
    }
    planes
}

/// Whether a crate of `from` may use one of `to`.
fn plane_allows(from: Option<Plane>, to: Option<Plane>) -> bool {
    match (from, to) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(from), Some(to)) => from.may_use(to),
    }
}

#[test]
fn every_crate_is_in_one_plane_and_none_that_serves_uses_what_decides() {
    let (members, crates) = members();
    let listed = planes();
    let planes: BTreeMap<String, Option<Plane>> = listed.iter().cloned().collect();
    assert_eq!(planes.len(), listed.len(), "a crate is in two planes");
    assert_eq!(planes.len(), crates, "a crate is in no plane, or is gone");
    for m in &members {
        // The programs assemble the planes; what tries them all is a test.
        let Some(&plane) = planes.get(&m.name) else {
            continue;
        };
        if m.name == "hostrix-fuzz" {
            continue;
        }
        for dep in &m.uses {
            assert!(
                plane_allows(plane, planes[dep]),
                "{} ({plane:?}) uses {dep} ({:?})",
                m.name,
                planes[dep]
            );
        }
    }
    let (serves, decides) = (Some(Plane::Compute), Some(Plane::RegionalControl));
    assert!(!plane_allows(serves, decides) && plane_allows(decides, serves));
    assert!(!plane_allows(None, serves) && plane_allows(serves, None));
}
