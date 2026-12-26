//! The documentation (docs/en, docs/fr, docs/es) kept true to the code:
//! the same pages in each language, every section of the configuration and
//! every route of the API in each, and every link going somewhere.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const LANGUAGES: [&str; 3] = ["en", "fr", "es"];

fn docs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

fn pages(language: &str) -> BTreeSet<String> {
    std::fs::read_dir(docs().join(language))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".md"))
        .collect()
}

fn read(language: &str, page: &str) -> String {
    std::fs::read_to_string(docs().join(language).join(page)).unwrap()
}

#[test]
fn every_language_has_every_page() {
    let english = pages("en");
    assert!(english.len() >= 6, "{english:?}");
    for language in LANGUAGES {
        assert_eq!(pages(language), english, "docs/{language}");
    }
}

#[test]
fn every_section_of_the_configuration_is_documented() {
    let config = serde_json::to_value(hostrix_config::HostrixConfig::default()).unwrap();
    let sections: Vec<&String> = config.as_object().unwrap().keys().collect();
    assert!(sections.len() > 15, "{sections:?}");
    for language in LANGUAGES {
        let page = read(language, "configuration.md");
        for section in &sections {
            assert!(
                page.contains(&format!("## `[{section}]`")),
                "docs/{language}/configuration.md says nothing of [{section}]"
            );
        }
    }
}

#[test]
fn every_route_of_the_api_is_documented() {
    for language in LANGUAGES {
        let page = read(language, "api.md");
        for route in hostrix_api::ROUTES {
            let line = format!("| `{} {}` |", route.method, route.path);
            assert!(
                page.contains(&line),
                "docs/{language}/api.md lacks {} {}",
                route.method,
                route.path
            );
        }
    }
}

/// A passage added to one language and forgotten in the others: each page has
/// the same headings, examples, tables and lists in the three.
#[test]
fn every_language_says_as_much() {
    let shape = |language: &str, page: &str| {
        let text = read(language, page);
        let lines = |start: &str| {
            text.lines()
                .filter(|l| l.trim_start().starts_with(start))
                .count()
        };
        let headings = text.lines().filter(|l| l.starts_with('#')).count();
        [headings, lines("```"), lines("|"), lines("- ")]
    };
    for page in pages("en") {
        for language in LANGUAGES {
            assert_eq!(
                shape(language, &page),
                shape("en", &page),
                "docs/{language}/{page} has not the headings, examples, tables and lists of \
                 docs/en/{page}"
            );
        }
    }
}

/// The anchor GitHub gives a heading.
fn anchor(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn anchors(text: &str) -> BTreeSet<String> {
    let mut fenced = false;
    text.lines()
        .filter(|line| {
            if line.starts_with("```") {
                fenced = !fenced;
            }
            !fenced && line.starts_with('#')
        })
        .map(|line| anchor(line.trim_start_matches('#')))
        .collect()
}

/// The targets of the Markdown links of `text`: `[…](target)`.
fn links(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("](") {
        rest = &rest[at + 2..];
        if let Some(end) = rest.find(')') {
            found.push(rest[..end].to_owned());
        }
    }
    found
}

#[test]
fn every_link_goes_somewhere() {
    for language in LANGUAGES {
        for page in pages(language) {
            let path = docs().join(language).join(&page);
            let text = std::fs::read_to_string(&path).unwrap();
            for link in links(&text) {
                if link.starts_with("http://") || link.starts_with("https://") {
                    continue;
                }
                let (file, fragment) = link.split_once('#').unwrap_or((&link, ""));
                let target = if file.is_empty() {
                    path.clone()
                } else {
                    path.parent().unwrap().join(file)
                };
                assert!(
                    target.exists(),
                    "docs/{language}/{page}: {link} leads nowhere"
                );
                if !fragment.is_empty() {
                    let there = std::fs::read_to_string(&target).unwrap();
                    assert!(
                        anchors(&there).contains(fragment),
                        "docs/{language}/{page}: no heading #{fragment} in {file}"
                    );
                }
            }
        }
    }
}

#[test]
fn this_version_has_its_release_notes() {
    // What scripts/publish-release.sh publishes as the notes of the release.
    let version = env!("CARGO_PKG_VERSION");
    let changelog =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../CHANGELOG.md"))
            .unwrap();
    let mut notes = changelog
        .split("\n## ")
        .skip(1)
        .filter(|section| section.split_whitespace().next() == Some(version));
    let section = notes
        .next()
        .unwrap_or_else(|| panic!("CHANGELOG.md has no section `## {version} — date`"));
    assert!(notes.next().is_none(), "{version} has two sections");
    let (heading, body) = section.split_once('\n').unwrap();
    assert!(
        heading.contains(" — 20"),
        "`## {heading}`: the date of the version is missing"
    );
    assert!(!body.trim().is_empty(), "the notes of {version} are empty");
}
