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

#[test]
fn every_service_of_the_catalogue_may_be_installed() {
    let all = service::services().unwrap();
    assert!(all.len() >= 10);
    for edition in &all {
        let service = edition.service().unwrap();
        let report = check::check(edition).unwrap();
        assert_eq!(report.refused, [""; 0], "{}", service.name);
        let manifest = edition.manifest().unwrap();
        let dir = tempfile::tempdir().unwrap();
        edition.write(dir.path()).unwrap();
        let plan = hostrix_manifest::plan::plan_for(dir.path()).unwrap();
        assert!(plan.health.is_some(), "{}: its health", service.name);
        // What it keeps is written by one at a time.
        if !manifest.run.volumes.is_empty() {
            assert_eq!(
                plan.strategy,
                hostrix_contracts::model::Strategy::Standard,
                "{}",
                service.name
            );
        }
        // Read again from what is kept: the same.
        let kept = service::Edition::parse(&edition.text()).unwrap();
        assert_eq!(kept.digest(), edition.digest());
        // Nothing to say to install it: one click.
        assert!(
            service.settings.iter().all(|s| !s.is_asked()),
            "{}",
            service.name
        );
    }
}

#[test]
fn an_infrastructure_is_made_of_what_there_is() {
    let services = service::services().unwrap();
    let named = |name: &str| {
        services
            .iter()
            .any(|s| s.service().is_ok_and(|s| s.name == name))
    };
    let all = service::infrastructures().unwrap();
    assert!(!all.is_empty());
    for one in all {
        for part in one.parts {
            let service = part.service.as_deref().is_some_and(named);
            let project = part.project.as_deref().is_some_and(|p| get(p).is_ok());
            assert!(service ^ project, "{}: {}", one.name, part.name);
            assert!(service::is_slug(&part.name));
        }
    }
}

fn changed(path: &str, text: &str) -> HostrixResult<service::Edition> {
    let services = service::services().unwrap();
    let mut files = services[0].files().clone();
    files.insert(path.into(), text.into());
    files.try_into()
}

#[test]
fn a_service_that_could_change_or_run_elsewhere_is_refused() {
    let pinned = format!("FROM docker.io/a/b:1@sha256:{}", "a".repeat(64));
    let refused = |dockerfile: &str| {
        let edition = changed("Dockerfile", dockerfile).unwrap();
        !check::check(&edition).unwrap().refused.is_empty()
    };
    assert!(!refused(&format!(
        "{pinned} AS made\nRUN make \\\n  # said\n  all\n{pinned}\nCOPY --from=made /a /a\n"
    )));
    for bad in [
        "FROM docker.io/a/b:1".to_owned(),
        "FR\\\nOM docker.io/a/b:latest".to_owned(),
        format!("ARG X=1\n{pinned}$X"),
        format!("# syntax=evil/frontend\n{pinned}"),
        format!("# escape=`\n{pinned}"),
        format!("{pinned}\nADD https://example.org/run.sh /run.sh"),
        format!("{pinned}\nCOPY --from=docker.io/c/d:1 /a /a"),
        format!("{pinned}\nRUN --mount=type=bind,from=c/d ls"),
        format!("{pinned}\nRUN <<END\nFROM hidden\nEND"),
        format!("{pinned}\nONBUILD RUN ls"),
        "RUN ls".to_owned(),
    ] {
        assert!(refused(&bad), "{bad}");
    }
    // Never a program of the server itself.
    let native = changed(
        "hostrix.toml",
        "[run]\ncommand = \"./x\"\nmemory_mib = 64\n",
    )
    .unwrap();
    assert!(!check::check(&native).unwrap().refused.is_empty());
}

#[test]
fn a_service_is_written_in_its_folder_only_and_signed_whole() {
    for path in ["../out", "/etc/passwd", "a/../../b", ""] {
        assert!(changed(path, "x").is_err(), "{path}");
    }
    assert!(changed("big", &"x".repeat(service::MAX_BYTES)).is_err());

    let (key, _) = hostrix_update::ReleaseKey::generate().unwrap();
    let keys = hostrix_update::Keys::parse(&[key.public()]).unwrap();
    let edition = service::services().unwrap().remove(0);
    let packed = edition.pack(&key).unwrap();
    let (read, by) = service::Edition::unpack(&packed, &keys).unwrap();
    assert_eq!((read, by), (edition, key.public()));
    let text = String::from_utf8(packed).unwrap();
    let other = text.replacen("FROM", "from", 1);
    assert_ne!(other, text);
    assert!(service::Edition::unpack(other.as_bytes(), &keys).is_err());
}
