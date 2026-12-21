#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use hostrix_contracts::model::HealthCheck;

use super::*;

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../templates")
        .join(name)
}

fn files_in(dir: &Path, root: &Path, out: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_in(&path, root, out);
        } else {
            out.insert(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
}

#[test]
fn every_file_of_every_template_is_built_in() {
    let mut on_disk: BTreeSet<String> = std::fs::read_dir(folder(""))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let built_in: BTreeSet<String> = TEMPLATES.iter().map(|t| t.name.to_owned()).collect();
    assert_eq!(on_disk, built_in, "a template folder and the list differ");
    for template in TEMPLATES {
        on_disk.clear();
        files_in(&folder(template.name), &folder(template.name), &mut on_disk);
        let listed: BTreeSet<String> = template.paths().into_iter().map(str::to_owned).collect();
        assert_eq!(on_disk, listed, "{}", template.name);
        assert!(!listed.is_empty(), "{}: no file", template.name);
    }
}

#[test]
fn each_template_is_recognized_and_planned_as_it_says() {
    for template in TEMPLATES {
        let dir = tempfile::tempdir().unwrap();
        write(template.name, dir.path()).unwrap();
        let analysis = hostrix_detector::analyze(dir.path(), None).unwrap();
        let chosen = analysis.chosen.as_ref().unwrap();
        assert_eq!(
            chosen.finding.detection.stack,
            template.stack,
            "{}: {}",
            template.name,
            analysis.explain()
        );
        let plan = hostrix_manifest::plan::plan_for(dir.path())
            .unwrap_or_else(|e| panic!("{}: {e}", template.name));
        if template.stack == Stack::Static {
            assert!(plan.serve_static, "{}", template.name);
        } else {
            assert!(plan.run.is_some(), "{}: nothing starts it", template.name);
            assert_eq!(
                plan.health.as_ref().map(|h| h.check.clone()),
                Some(HealthCheck::Http {
                    path: "/health".into()
                }),
                "{}",
                template.name
            );
        }
        // Nothing it needs is left unsaid.
        assert!(
            analysis.needs.env.iter().all(|e| !e.required),
            "{}: {:?}",
            template.name,
            analysis.needs.env
        );
    }
}

#[test]
fn a_template_is_written_into_an_empty_folder_only() {
    let dir = tempfile::tempdir().unwrap();
    let written = write("rust-api", dir.path()).unwrap();
    assert!(written.contains(&"src/main.rs"));
    assert!(dir.path().join("src/main.rs").is_file());
    let error = write("rust-api", dir.path()).unwrap_err();
    assert!(error.to_string().contains("already there"), "{error}");
    assert!(matches!(
        write("cobol-api", dir.path()),
        Err(HostrixError::NotFound { .. })
    ));
}
