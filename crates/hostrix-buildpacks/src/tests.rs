use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use hostrix_build::{BuildLog, BuildReport, BuildStatus, Cancel};
use hostrix_contracts::events::{NoEvents, StepStatus};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId};
use hostrix_dependency::install::{Fetch, FixedReleases, Release};
use hostrix_dependency::{Runtime, Version};
use hostrix_manifest::plan_for;
use sha2::{Digest, Sha256};

use super::*;

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

async fn build(dir: &Path, pipeline: &Pipeline, env: BTreeMap<String, String>) -> BuildReport {
    let clock = ManualClock::default();
    let log = BuildLog::new(
        BuildId::new(),
        None,
        None,
        Arc::new(NoEvents),
        Arc::new(clock.clone()),
    )
    .unwrap();
    let ctx = StepContext {
        build: log.build(),
        dir: dir.to_path_buf(),
        env,
        writable: Vec::new(),
        values: BTreeMap::new(),
        log,
        cancel: Cancel::default(),
    };
    pipeline.run(ctx, None, &NoEvents, &clock).await
}

fn statuses(report: &BuildReport) -> Vec<(String, StepStatus)> {
    report
        .steps
        .iter()
        .map(|s| (s.name.clone(), s.status))
        .collect()
}

#[tokio::test]
async fn a_compiled_application_keeps_its_binary_and_runtime_folders() {
    let dir = project(&[
        (
            "hostrix.toml",
            "[app]\nstack = \"rust\"\n[build]\ncommand = \"mkdir -p target/release && printf bin > target/release/api && printf $CARGO_TERM_COLOR > color\"\noutput = \"target/release/api\"\n[run]\ncommand = \"./target/release/api\"\n",
        ),
        ("src/main.rs", "fn main() {}"),
        ("static/style.css", "body{}"),
        ("migrations/001.sql", "create table t();"),
    ]);
    let plan = plan_for(dir.path()).unwrap();
    assert_eq!(buildpack(&plan).name, "rust");
    let artifacts = tempfile::tempdir().unwrap();
    let pipeline = pipeline(
        AppId::new(),
        &plan,
        Vec::new(),
        &Toolbox::bare(artifacts.path()),
    )
    .unwrap();
    assert_eq!(
        pipeline.names(),
        [
            "install the runtimes",
            "restore the build cache",
            "restore the dependencies",
            "build",
            "save the dependencies",
            "save the build cache",
            "package the artifact"
        ]
    );
    let report = build(dir.path(), &pipeline, build_env(&plan)).await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("color")).unwrap(),
        "never",
        "the variables of the language"
    );

    let artifact = Path::new(&report.values["artifact"]).to_path_buf();
    assert_eq!(
        std::fs::read_to_string(artifact.join("target/release/api")).unwrap(),
        "bin"
    );
    assert!(artifact.join("static/style.css").is_file());
    assert!(artifact.join("migrations/001.sql").is_file());
    assert!(!artifact.join("src").exists(), "the sources stay out");
    assert_eq!(report.values["artifact.sha256"], digest(&artifact).unwrap());
    assert_eq!(report.values["artifact.sha256"].len(), 64);
}

#[tokio::test]
async fn an_interpreted_application_keeps_the_project_without_git() {
    let dir = project(&[
        ("package.json", r#"{"scripts":{"start":"node server.js"}}"#),
        // Not `npm install`: it would prune the undeclared left-pad.
        ("hostrix.toml", "[build]\ncommand = \"true\"\n"),
        ("server.js", "require('http')"),
        (".git/HEAD", "ref: refs/heads/main"),
        ("node_modules/.cache/x", "junk"),
        ("node_modules/left-pad/index.js", "1"),
    ]);
    let plan = plan_for(dir.path()).unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let pipeline = pipeline(
        AppId::new(),
        &plan,
        Vec::new(),
        &Toolbox::bare(artifacts.path()),
    )
    .unwrap();
    let report = build(dir.path(), &pipeline, build_env(&plan)).await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    let artifact = Path::new(&report.values["artifact"]).to_path_buf();
    assert!(artifact.join("server.js").is_file());
    assert!(artifact.join("node_modules/left-pad/index.js").is_file());
    assert!(!artifact.join(".git").exists());
    assert!(!artifact.join("node_modules/.cache").exists());
    assert_eq!(plan.stack, Stack::Node, "detected");
    assert_eq!(
        statuses(&report)[0],
        ("install the runtimes".to_owned(), StepStatus::Skipped)
    );
}

#[test]
fn the_programs_of_python_name_no_folder() {
    let env = "#!/usr/bin/env python3\n";
    for (script, expected) in [
        (
            "#!/build/python/bin/python3.14\nimport sys\n",
            Some("import sys\n"),
        ),
        // Its path is too long for the system, or has a space.
        (
            "#!/bin/sh\n'\'\'exec' \"/a very/long/bin/python3\" \"$0\" \"$@\"\n' \'\'\'\nimport sys\nx = 1\n",
            Some("import sys\nx = 1\n"),
        ),
        ("#!/bin/sh\necho python\n", None),
        ("import sys\n", None),
        ("", None),
    ] {
        let expected = expected.map(|rest| format!("{env}{rest}"));
        assert_eq!(started_from_path(script), expected, "{script}");
    }
}

/// What a project of Python installs starts once it is elsewhere, with the
/// Python of the place.
#[tokio::test]
async fn the_packages_of_python_follow_the_artifact() {
    let dir = project(&[
        ("requirements.txt", ""),
        ("main.py", ""),
        (
            "hostrix.toml",
            "[build]\ncommand = \"\"\"mkdir -p $PYTHONUSERBASE/bin .hostrix-tools\n\
             printf '#!/of/the/build/python3\\\\nprint(40 + 2)\\\\n' > $PYTHONUSERBASE/bin/tool\n\
             chmod 755 $PYTHONUSERBASE/bin/tool\"\"\"\n",
        ),
    ]);
    let plan = plan_for(dir.path()).unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let toolbox = Toolbox::bare(artifacts.path());
    let pipeline = pipeline(AppId::new(), &plan, Vec::new(), &toolbox).unwrap();
    let report = build(dir.path(), &pipeline, build_env(&plan)).await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    let artifact = Path::new(&report.values["artifact"]);
    assert!(!artifact.join(".hostrix-tools").exists());
    let tool = artifact.join(".python/bin/tool");
    let said = std::process::Command::new(tool).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&said.stdout), "42\n");
}

#[tokio::test]
async fn a_missing_output_says_how_to_fix_it() {
    let dir = project(&[(
        "hostrix.toml",
        "[app]\nstack = \"go\"\n[build]\ncommand = \"true\"\noutput = \"bin/server\"\n[run]\ncommand = \"./bin/server\"\n",
    )]);
    let plan = plan_for(dir.path()).unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let report = build(
        dir.path(),
        &pipeline(
            AppId::new(),
            &plan,
            Vec::new(),
            &Toolbox::bare(artifacts.path()),
        )
        .unwrap(),
        build_env(&plan),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Failed);
    assert!(report.error.unwrap().contains("build.output"));
}

#[tokio::test]
async fn jars_are_found_by_pattern_and_static_sites_by_folder() {
    let dir = project(&[(
        "hostrix.toml",
        "[app]\nstack = \"java\"\n[build]\ncommand = \"mkdir -p target && printf jar > target/app-1.0.jar && printf no > target/app-1.0.jar.original\"\noutput = \"target/*.jar\"\n[run]\ncommand = \"java -jar target/*.jar\"\n",
    )]);
    let plan = plan_for(dir.path()).unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let report = build(
        dir.path(),
        &pipeline(
            AppId::new(),
            &plan,
            Vec::new(),
            &Toolbox::bare(artifacts.path()),
        )
        .unwrap(),
        build_env(&plan),
    )
    .await;
    let artifact = Path::new(&report.values["artifact"]).to_path_buf();
    assert!(artifact.join("target/app-1.0.jar").is_file());
    assert!(!artifact.join("target/app-1.0.jar.original").exists());

    let dir = project(&[("index.html", "<h1>hi</h1>"), (".git/HEAD", "x")]);
    let plan = plan_for(dir.path()).unwrap();
    assert!(plan.serve_static);
    let report = build(
        dir.path(),
        &pipeline(
            AppId::new(),
            &plan,
            Vec::new(),
            &Toolbox::bare(artifacts.path()),
        )
        .unwrap(),
        build_env(&plan),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    let artifact = Path::new(&report.values["artifact"]).to_path_buf();
    assert!(artifact.join("index.html").is_file());
    assert!(!artifact.join(".git").exists());

    // What says how its addresses answer goes along, when it is beside.
    let dir = project(&[
        (
            "hostrix.toml",
            "[app]\nstack = \"static\"\n[build]\noutput = \"public\"\n",
        ),
        ("public/index.html", "<h1>hi</h1>"),
        ("netlify.toml", ""),
        ("notes.txt", "mine"),
    ]);
    let plan = plan_for(dir.path()).unwrap();
    let toolbox = Toolbox::bare(artifacts.path());
    let steps = pipeline(AppId::new(), &plan, Vec::new(), &toolbox).unwrap();
    let report = build(dir.path(), &steps, build_env(&plan)).await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    let artifact = Path::new(&report.values["artifact"]);
    assert!(artifact.join("public/index.html").is_file());
    assert!(artifact.join("netlify.toml").is_file());
    assert!(!artifact.join("notes.txt").exists());
}

#[tokio::test]
async fn dependencies_are_restored_by_the_next_build() {
    let cache_root = tempfile::tempdir().unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let toolbox = Toolbox {
        cache: Some(DependencyCache::new(cache_root.path())),
        ..Toolbox::bare(artifacts.path())
    };
    let files = [
        ("package-lock.json", "{\"lockfileVersion\":3}"),
        (
            "hostrix.toml",
            "[app]\nstack = \"node\"\n[build]\ncommand = \"test -d node_modules && echo restored > how || (mkdir -p node_modules/dep && echo fresh > how)\"\n[run]\ncommand = \"node .\"\n",
        ),
        ("package.json", "{}"),
    ];
    let app = AppId::new();
    let first = project(&files);
    let plan = plan_for(first.path()).unwrap();
    let report = build(
        first.path(),
        &pipeline(app, &plan, Vec::new(), &toolbox).unwrap(),
        build_env(&plan),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    assert_eq!(
        std::fs::read_to_string(first.path().join("how")).unwrap(),
        "fresh\n"
    );
    assert_eq!(
        statuses(&report)[4],
        ("save the dependencies".to_owned(), StepStatus::Succeeded)
    );

    let second = project(&files);
    let report = build(
        second.path(),
        &pipeline(app, &plan, Vec::new(), &toolbox).unwrap(),
        build_env(&plan),
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(second.path().join("how")).unwrap(),
        "restored\n"
    );
    assert_eq!(
        statuses(&report)[4],
        ("save the dependencies".to_owned(), StepStatus::Skipped)
    );
}

/// Serves one archive.
#[derive(Debug)]
struct OneFile(Vec<u8>);

#[async_trait]
impl Fetch for OneFile {
    async fn text(&self, _url: &str) -> HostrixResult<String> {
        Ok(String::new())
    }

    async fn download(&self, _url: &str, dest: &Path) -> HostrixResult<()> {
        std::fs::write(dest, &self.0)?;
        Ok(())
    }
}

#[tokio::test]
async fn runtimes_are_installed_and_put_first_in_path() {
    // A fake `node` runtime: bin/node prints its version.
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let script = "#!/bin/sh\necho fake-node-22\n";
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, "node-v22.12.0/bin/node", script.as_bytes())
        .unwrap();
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let sha: String = Sha256::digest(&archive)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let runtimes = tempfile::tempdir().unwrap();
    let installer = hostrix_dependency::Installer::new(runtimes.path(), Arc::new(OneFile(archive)))
        .with_source(
            Runtime::Node,
            Arc::new(FixedReleases(vec![Release {
                version: Version::new(22, 12, 0),
                url: "https://example.com/node-v22.12.0.tar.gz".into(),
                sha256: Some(sha),
                checksums_url: None,
                signature_url: None,
                layout: Default::default(),
                parts: Vec::new(),
            }])),
        );
    let artifacts = tempfile::tempdir().unwrap();
    let toolbox = Toolbox {
        installer: Some(Arc::new(installer)),
        ..Toolbox::bare(artifacts.path())
    };
    let dir = project(&[(
        "hostrix.toml",
        "[app]\nstack = \"node\"\n[build]\ncommand = \"node > version\"\n[run]\ncommand = \"node .\"\n",
    )]);
    let plan = plan_for(dir.path()).unwrap();
    let requests = hostrix_dependency::requests(dir.path(), plan.stack).unwrap();
    assert_eq!(requests[0].runtime, Runtime::Node);
    let report = build(
        dir.path(),
        &pipeline(AppId::new(), &plan, requests, &toolbox).unwrap(),
        build_env(&plan),
    )
    .await;
    assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("version")).unwrap(),
        "fake-node-22\n"
    );
    assert_eq!(report.values["runtime.node"], "22.12.0");
}

#[test]
fn every_language_has_its_buildpack_and_the_manifest_wins() {
    let dir = project(&[(
        "hostrix.toml",
        "[app]\nstack = \"python\"\n[run]\ncommand = \"python app.py\"\n[env]\nPYTHONUNBUFFERED = \"0\"\n[build.env]\nEXTRA = \"1\"\n",
    )]);
    let plan = plan_for(dir.path()).unwrap();
    let env = build_env(&plan);
    assert_eq!(env["PYTHONUNBUFFERED"], "0", "hostrix.toml wins");
    assert_eq!(env["PIP_DISABLE_PIP_VERSION_CHECK"], "1");
    assert_eq!(env["EXTRA"], "1");

    let dir = project(&[("Dockerfile", "FROM scratch\n")]);
    let plan = plan_for(dir.path()).unwrap();
    assert!(
        pipeline(AppId::new(), &plan, Vec::new(), &Toolbox::bare("/tmp/x")).is_err(),
        "Dockerfiles are not buildpacks"
    );
}

#[test]
fn the_digest_follows_paths_and_contents() {
    let a = project(&[("x/a.txt", "1"), ("b.txt", "2")]);
    let b = project(&[("b.txt", "2"), ("x/a.txt", "1")]);
    let c = project(&[("x/a.txt", "1"), ("b.txt", "3")]);
    let d = project(&[("y/a.txt", "1"), ("b.txt", "2")]);
    assert_eq!(digest(a.path()).unwrap(), digest(b.path()).unwrap());
    assert_ne!(digest(a.path()).unwrap(), digest(c.path()).unwrap());
    assert_ne!(digest(a.path()).unwrap(), digest(d.path()).unwrap());
}

mod incremental {
    use super::*;
    use crate::incremental::{BuildCache, incremental_dirs, source_key};

    #[tokio::test]
    async fn compiler_caches_come_back_in_the_next_build() {
        let cache_root = tempfile::tempdir().unwrap();
        let artifacts = tempfile::tempdir().unwrap();
        let toolbox = Toolbox {
            build_cache: Some(BuildCache::new(cache_root.path())),
            confiner: None,
            ..Toolbox::bare(artifacts.path())
        };
        let app = AppId::new();
        // The "compiler" counts its runs in target/, and reuses what is there.
        let manifest = (
            "hostrix.toml",
            "[app]\nstack = \"rust\"\n[build]\ncommand = \"mkdir -p target/release && echo run >> target/runs && printf bin > target/release/api\"\noutput = \"target/release/api\"\n[run]\ncommand = \"./target/release/api\"\n",
        );
        let first = project(&[manifest, ("src/main.rs", "1")]);
        let plan = plan_for(first.path()).unwrap();
        let report = build(
            first.path(),
            &pipeline(app, &plan, Vec::new(), &toolbox).unwrap(),
            build_env(&plan),
        )
        .await;
        assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
        assert_eq!(
            statuses(&report)[1],
            ("restore the build cache".to_owned(), StepStatus::Skipped)
        );
        assert_eq!(
            statuses(&report)[5],
            ("save the build cache".to_owned(), StepStatus::Succeeded)
        );

        let second = project(&[manifest, ("src/main.rs", "2")]);
        let report = build(
            second.path(),
            &pipeline(app, &plan, Vec::new(), &toolbox).unwrap(),
            build_env(&plan),
        )
        .await;
        assert_eq!(
            statuses(&report)[1],
            ("restore the build cache".to_owned(), StepStatus::Succeeded)
        );
        assert_eq!(
            std::fs::read_to_string(second.path().join("target/runs")).unwrap(),
            "run\nrun\n",
            "the second build started from the first one's target/"
        );

        // Another application starts from nothing.
        let third = project(&[manifest]);
        let report = build(
            third.path(),
            &pipeline(AppId::new(), &plan, Vec::new(), &toolbox).unwrap(),
            build_env(&plan),
        )
        .await;
        assert_eq!(statuses(&report)[1].1, StepStatus::Skipped);

        // From the start: what was kept is not put back.
        let last = project(&[manifest, ("src/main.rs", "9")]);
        let fresh = Toolbox {
            fresh: true,
            ..toolbox.clone()
        };
        let steps = pipeline(app, &plan, Vec::new(), &fresh).unwrap();
        let report = build(last.path(), &steps, build_env(&plan)).await;
        assert_eq!(report.status, BuildStatus::Succeeded, "{:?}", report.error);
        let runs = std::fs::read_to_string(last.path().join("target/runs")).unwrap();
        assert_eq!(runs, "run\n");
    }

    #[test]
    fn the_member_of_a_workspace_keeps_its_own() {
        let cache = tempfile::tempdir().unwrap();
        let cache = BuildCache::new(cache.path());
        let owner = AppId::new().into();
        let built = project(&[
            ("node_modules/.cache/a", ""),
            ("apps/web/.next/cache/b", ""),
        ]);
        let web = Some("apps/web");
        let kept = ["node_modules/.cache", "apps/web/.next/cache"];
        assert_eq!(
            cache.save(&owner, Stack::Node, web, built.path()).unwrap(),
            kept
        );
        let next = project(&[("package.json", "{}")]);
        assert_eq!(
            cache
                .restore(&owner, Stack::Node, web, next.path())
                .unwrap(),
            kept
        );
        assert!(next.path().join("apps/web/.next/cache/b").is_file());
    }

    #[test]
    fn an_existing_folder_is_never_overwritten() {
        let cache = tempfile::tempdir().unwrap();
        let cache = BuildCache::new(cache.path());
        let app = AppId::new();
        let built = project(&[(".next/cache/a", "old"), ("node_modules/.cache/b", "old")]);
        assert_eq!(
            cache
                .save(&app.into(), Stack::Node, None, built.path())
                .unwrap(),
            [".next/cache", "node_modules/.cache"]
        );
        let next = project(&[(".next/cache/a", "mine")]);
        assert_eq!(
            cache
                .restore(&app.into(), Stack::Node, None, next.path())
                .unwrap(),
            ["node_modules/.cache"]
        );
        assert_eq!(
            std::fs::read_to_string(next.path().join(".next/cache/a")).unwrap(),
            "mine"
        );
        assert!(incremental_dirs(Stack::Python).is_empty());
    }

    #[test]
    fn unchanged_sources_find_the_build_that_made_them() {
        let dir = project(&[("index.html", "<h1>v1</h1>")]);
        let plan = plan_for(dir.path()).unwrap();
        let key = source_key(dir.path(), &plan, &[]).unwrap();
        let same = project(&[("index.html", "<h1>v1</h1>")]);
        assert_eq!(source_key(same.path(), &plan, &[]).unwrap(), key);
        let changed = project(&[("index.html", "<h1>v2</h1>")]);
        assert_ne!(source_key(changed.path(), &plan, &[]).unwrap(), key);
        let mut other_plan = plan.clone();
        other_plan.build = Some("make".into());
        assert_ne!(
            source_key(dir.path(), &other_plan, &[]).unwrap(),
            key,
            "the plan counts"
        );

        let cache_dir = tempfile::tempdir().unwrap();
        let cache = BuildCache::new(cache_dir.path());
        let (app, build) = (AppId::new(), BuildId::new());
        assert_eq!(cache.lookup(app, &key), None);
        cache.remember(app, &key, build).unwrap();
        assert_eq!(cache.lookup(app, &key), Some(build));
        assert_eq!(cache.lookup(AppId::new(), &key), None, "per application");
        assert_eq!(cache.lookup(app, "../../etc/passwd"), None);
        assert!(cache.remember(app, "not-hex!", build).is_err());
        assert_eq!(cache.forget(app, &[build]).unwrap(), 1);
        assert_eq!(cache.lookup(app, &key), None, "its artifact is gone");
    }
}
