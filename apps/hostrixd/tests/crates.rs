//! `docs/architecture/crates.md` tells the truth about the workspace: every
//! crate and program has its row, with its description and its HOSTRIX
//! dependencies and dependents as the `Cargo.toml` files say them, and sits in
//! exactly one layer. When a crate changes, the table is written again with
//! `UPDATE_CRATES_DOC=1 cargo test -p hostrixd --test crates`.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const BEGIN: &str = "<!-- generated: crates -->";
const END: &str = "<!-- end -->";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Member {
    name: String,
    description: String,
    uses: BTreeSet<String>,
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
            let uses = manifest
                .get("dependencies")
                .and_then(toml::Value::as_table)
                .map(|d| {
                    d.keys()
                        .filter(|k| k.starts_with("hostrix"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            members.push(Member {
                name: package["name"].as_str().unwrap().to_owned(),
                description: package
                    .get("description")
                    .and_then(toml::Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                uses,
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
