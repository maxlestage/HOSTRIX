//! Several applications in one repository, each in its folder.

use crate::plan::{Origin, read};
use crate::proposal::{Area, Decision, FOLDER, Proposal, propose};

const API: &str =
    r#"{"name":"api","scripts":{"start":"node a.js"},"dependencies":{"express":"5"}}"#;
const SITE: &str =
    r#"{"name":"site","scripts":{"build":"vite build"},"dependencies":{"vite":"8"}}"#;

fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let usual = [
        ("backend/package.json", API),
        ("frontend/package.json", SITE),
    ];
    for (name, text) in usual.iter().chain(files) {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

#[test]
fn each_application_has_the_folder_chosen_for_it() {
    let dir = repository(&[]);
    let (usual, needs) = read(dir.path(), None).unwrap();
    let folder = &propose(&usual, &needs).items[0];
    assert_eq!((folder.key.as_str(), folder.area), (FOLDER, Area::Folder));
    assert_eq!(folder.choices, ["backend", "frontend"]);
    assert_eq!(folder.value, usual.root);
    assert!(
        usual.warnings.iter().any(|w| w.contains("in its settings")),
        "{:?}",
        usual.warnings
    );

    for (asked, run) in [("backend", true), ("./frontend/", false)] {
        let (plan, needs) = read(dir.path(), Some(asked)).unwrap();
        assert!(asked.contains(&plan.root), "{}", plan.root);
        assert_eq!(plan.run.is_some(), run, "{asked}");
        assert_eq!(plan.origins["root"], Origin::Accepted);
        assert!(!plan.warnings.iter().any(|w| w.contains("app.root")));
        // Chosen, it may still be changed, and nothing waits for it.
        let mut plan = plan;
        let proposal = propose(&plan, &needs);
        assert_eq!(proposal.items[0].choices.len(), 2);
        let applied = proposal.apply(&mut plan, &Default::default()).unwrap();
        assert!(!applied.pending.contains(&FOLDER.to_owned()));
    }
    let error = read(dir.path(), Some("mobile")).unwrap_err().to_string();
    assert!(error.contains("mobile"), "{error}");
}

#[test]
fn a_repository_of_one_application_asks_for_no_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), API).unwrap();
    let (plan, needs) = read(dir.path(), None).unwrap();
    assert_eq!(needs.folders, None);
    assert!(propose(&plan, &needs).item(FOLDER).is_none());
}

#[test]
fn a_folder_has_its_own_manifest() {
    let run = |command: &str| format!("[run]\ncommand = \"{command}\"\n");
    let own = run("node own.js");
    let root = format!("[app]\nroot = \"backend\"\n{}", run("node root.js"));
    let command = |dir: &tempfile::TempDir, folder| read(dir.path(), folder).unwrap().0.run;

    // The one of the root is about the folder it names, and no other.
    let dir = repository(&[("hostrix.toml", &root), ("worker/package.json", API)]);
    assert_eq!(command(&dir, None).as_deref(), Some("node root.js"));
    assert_eq!(
        command(&dir, Some("backend")).as_deref(),
        Some("node root.js")
    );
    assert_eq!(
        command(&dir, Some("worker")).as_deref(),
        Some("npm run start")
    );
    let (_, needs) = read(dir.path(), Some("worker")).unwrap();
    assert_eq!(needs.folders.unwrap().usual, "backend");

    // The nearest one is read, wherever the folder is said.
    let dir = repository(&[("hostrix.toml", &root), ("backend/hostrix.toml", &own)]);
    assert_eq!(command(&dir, None).as_deref(), Some("node own.js"));
    let dir = repository(&[("backend/hostrix.toml", &own)]);
    assert_eq!(
        command(&dir, Some("backend")).as_deref(),
        Some("node own.js")
    );

    // It cannot send elsewhere.
    let dir = repository(&[("backend/hostrix.toml", &root)]);
    let error = read(dir.path(), Some("backend")).unwrap_err().to_string();
    assert!(error.contains("backend/hostrix.toml"), "{error}");
}

#[test]
fn a_folder_is_chosen_before_anything_is_read() {
    let proposal = Proposal::default().with_folder();
    let modified = |value: &str| Decision::Modified {
        value: value.to_owned(),
    };
    for good in ["backend", "apps/web", "."] {
        proposal.check(FOLDER, &modified(good)).unwrap();
    }
    for bad in ["../else", "/etc", ""] {
        let error = proposal.check(FOLDER, &modified(bad)).unwrap_err();
        assert!(error.to_string().contains("a folder"), "{error}");
    }
}

#[test]
fn what_uses_the_others_is_not_apart() {
    let apart = |files: &[(&str, &str)]| {
        let dir = repository(files);
        let (_, needs) = read(dir.path(), Some("backend")).unwrap();
        needs.folders.unwrap().apart
    };
    assert!(apart(&[("README.md", ""), ("Makefile", "")]));
    for (name, text) in [
        ("package.json", r#"{"workspaces":["backend"]}"#),
        ("go.work", ""),
        ("backend/requirements.txt", "-e ../words\n"),
        (
            "backend/Api.csproj",
            "<ProjectReference Include=\"..\\Words\" />",
        ),
    ] {
        assert!(!apart(&[(name, text)]), "{name}");
    }
}
