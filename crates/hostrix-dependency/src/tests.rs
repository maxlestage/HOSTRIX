use std::path::Path;

use hostrix_core::model::Stack;

use super::*;

fn v(text: &str) -> Version {
    text.parse().unwrap()
}

fn req(text: &str) -> Requirement {
    text.parse().unwrap()
}

fn accepts(requirement: &str, yes: &[&str], no: &[&str]) {
    let r = req(requirement);
    for version in yes {
        assert!(
            r.matches(&v(version)),
            "{requirement} should accept {version}"
        );
    }
    for version in no {
        assert!(
            !r.matches(&v(version)),
            "{requirement} should refuse {version}"
        );
    }
}

#[test]
fn versions_are_read_and_ordered() {
    assert_eq!(v("v22.11.0"), Version::new(22, 11, 0));
    assert_eq!(v("3.12").to_string(), "3.12");
    assert_eq!(v("1.90.0-beta.1").pre.as_deref(), Some("beta.1"));
    assert_eq!(v("1.2.3+build.5").pre, None);
    assert!(v("1.90.0-beta.1") < v("1.90.0"));
    assert!(v("3.9") < v("3.10"));
    assert!("1.2.3.4".parse::<Version>().is_err());
    assert!("abc".parse::<Version>().is_err());
}

#[test]
fn the_syntaxes_of_each_ecosystem() {
    // Plain versions are prefixes.
    accepts("3.12", &["3.12.0", "3.12.8"], &["3.13.0", "3.1.2"]);
    accepts("22", &["22.0.0", "22.11.0"], &["23.0.0", "21.9.9"]);
    // npm.
    accepts("^22.1", &["22.1.0", "22.9.3"], &["22.0.9", "23.0.0"]);
    accepts("^0.3.1", &["0.3.5"], &["0.4.0"]);
    accepts("~18.2", &["18.2.9"], &["18.3.0"]);
    accepts("22.x", &["22.0.0", "22.20.1"], &["23.0.0"]);
    accepts(">=20 <23", &["20.0.0", "22.99.0"], &["19.9.0", "23.0.0"]);
    accepts("18 || 20", &["18.20.4", "20.1.0"], &["19.0.0", "22.0.0"]);
    accepts(
        "20.1.0 - 22.3",
        &["20.1.0", "22.3.9"],
        &["20.0.9", "22.4.0"],
    );
    // PEP 440.
    accepts(
        ">=3.11,<3.14",
        &["3.11.0", "3.13.9"],
        &["3.10.12", "3.14.0"],
    );
    accepts(">= 3.11, < 3.14", &["3.12.1"], &["3.14.0"]);
    accepts("~=3.12", &["3.12.0", "3.13.1"], &["4.0.0", "3.11.0"]);
    accepts("~=3.12.1", &["3.12.9"], &["3.13.0"]);
    accepts("!=3.12", &["3.13.0"], &["3.12.4"]);
    // Bundler.
    accepts("~> 3.3", &["3.3.0", "3.9.0"], &["4.0.0"]);
    accepts("~> 3.3.1", &["3.3.6"], &["3.4.0"]);
    // Composer and Cargo.
    accepts("^8.3", &["8.3.0", "8.4.1"], &["9.0.0", "8.2.9"]);
    accepts(">1.80", &["1.81.0"], &["1.80.5"]);
    accepts("<=1.80", &["1.80.5", "1.79.0"], &["1.81.0"]);
    // Releases only, unless a pre-release is asked for.
    accepts("*", &["1.0.0"], &["2.0.0-rc.1"]);
    accepts(">=2.0.0-rc.1", &["2.0.0-rc.2", "2.0.0"], &[]);
}

#[test]
fn the_newest_matching_version_is_chosen() {
    let available: Vec<Version> = ["20.18.0", "22.11.0", "22.12.0", "23.3.0", "24.0.0-rc.1"]
        .iter()
        .map(|t| v(t))
        .collect();
    let node = |text: &str| RuntimeRequest {
        runtime: Runtime::Node,
        requirement: req(text),
        source: "test".into(),
    };
    assert_eq!(node("22").resolve(&available), Some(&v("22.12.0")));
    assert_eq!(node("latest").resolve(&available), Some(&v("23.3.0")));
    assert_eq!(
        node("lts/*").resolve(&available),
        Some(&v("22.12.0")),
        "even majors"
    );
    assert_eq!(node(">=25").resolve(&available), None);

    let java: Vec<Version> = ["17.0.13", "21.0.5", "24.0.1", "25.0.1"]
        .iter()
        .map(|t| v(t))
        .collect();
    let lts = RuntimeRequest {
        runtime: Runtime::Java,
        requirement: req("lts"),
        source: "default".into(),
    };
    assert_eq!(lts.resolve(&java), Some(&v("25.0.1")));
    assert!(!Runtime::Java.is_lts(&v("24.0.1")));
    assert!(Runtime::Dotnet.is_lts(&v("10.0.0")));
}

#[test]
fn channels_are_kept_for_the_toolchain_manager() {
    let nightly = req("nightly-2025-06-01");
    assert_eq!(nightly.channel(), Some("nightly-2025-06-01"));
    assert_eq!(req("lts/iron").channel(), Some("lts/iron"));
    assert!(req("lts/iron").wants_lts());
    assert_eq!(req("1.90").channel(), None);
    let json = serde_json::to_string(&req("^22.1")).unwrap();
    assert_eq!(json, "\"^22.1\"");
    let back: Requirement = serde_json::from_str(&json).unwrap();
    assert!(back.matches(&v("22.5.0")));
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn summary(dir: &Path, stack: Stack) -> Vec<(Runtime, String, String)> {
    requests(dir, stack)
        .unwrap()
        .into_iter()
        .map(|r| (r.runtime, r.requirement.to_string(), r.source))
        .collect()
}

#[test]
fn each_ecosystem_pins_its_version() {
    /// The stack, the files, then the runtime, version and source expected.
    type Case<'a> = (Stack, Vec<(&'a str, &'a str)>, Runtime, &'a str, &'a str);
    let cases: Vec<Case> = vec![
        (
            Stack::Node,
            vec![
                (".nvmrc", "v24.11.0\n"),
                ("package.json", r#"{"engines":{"node":">=20"}}"#),
            ],
            Runtime::Node,
            "24.11.0",
            ".nvmrc",
        ),
        (
            Stack::Node,
            vec![("package.json", r#"{"engines":{"node":">=20"}}"#)],
            Runtime::Node,
            ">=20",
            "package.json engines.node",
        ),
        (
            Stack::Node,
            vec![("package.json", r#"{"packageManager":"bun@1.3.2"}"#)],
            Runtime::Bun,
            "1.3.2",
            "package.json packageManager",
        ),
        (
            Stack::Python,
            vec![(
                "pyproject.toml",
                "[project]\nrequires-python = \">=3.12\"\n",
            )],
            Runtime::Python,
            ">=3.12",
            "pyproject.toml requires-python",
        ),
        (
            Stack::Python,
            vec![("runtime.txt", "python-3.13.1\n")],
            Runtime::Python,
            "3.13.1",
            "runtime.txt",
        ),
        (
            Stack::Rust,
            vec![(
                "rust-toolchain.toml",
                "[toolchain]\nchannel = \"1.100.1\"\n",
            )],
            Runtime::Rust,
            "1.100.1",
            "rust-toolchain.toml",
        ),
        (
            Stack::Rust,
            vec![(
                "Cargo.toml",
                "[workspace.package]\nrust-version = \"1.90\"\n",
            )],
            Runtime::Rust,
            ">=1.90",
            "Cargo.toml rust-version",
        ),
        (
            Stack::Go,
            vec![("go.mod", "module x\n\ngo 1.24\n\ntoolchain go1.25.3\n")],
            Runtime::Go,
            "1.25.3",
            "go.mod toolchain",
        ),
        (
            Stack::Go,
            vec![("go.mod", "module x\n\ngo 1.24\n")],
            Runtime::Go,
            ">=1.24",
            "go.mod go",
        ),
        (
            Stack::Ruby,
            vec![("Gemfile", "ruby '3.4.1'\n")],
            Runtime::Ruby,
            "3.4.1",
            "Gemfile",
        ),
        (
            Stack::Php,
            vec![("composer.json", r#"{"require":{"php":"^8.3"}}"#)],
            Runtime::Php,
            "^8.3",
            "composer.json require.php",
        ),
        (
            Stack::Java,
            vec![("system.properties", "java.runtime.version=21\n")],
            Runtime::Java,
            "21",
            "system.properties",
        ),
        (
            Stack::Dotnet,
            vec![("global.json", r#"{"sdk":{"version":"10.0.100"}}"#)],
            Runtime::Dotnet,
            "10.0.100",
            "global.json",
        ),
    ];
    for (stack, files, runtime, version, source) in cases {
        let dir = project(&files);
        let found = summary(dir.path(), stack);
        assert_eq!(
            found[0],
            (runtime, version.to_owned(), source.to_owned()),
            "{files:?}"
        );
    }
}

#[test]
fn without_a_pin_the_newest_stable_or_lts() {
    let dir = project(&[("package.json", "{}")]);
    assert_eq!(
        summary(dir.path(), Stack::Node),
        [(Runtime::Node, "lts".to_owned(), "default".to_owned())]
    );
    let dir = project(&[("go.mod", "module x\n")]);
    assert_eq!(
        summary(dir.path(), Stack::Go),
        [(Runtime::Go, "stable".to_owned(), "default".to_owned())]
    );
    let dir = project(&[("index.html", "")]);
    assert!(summary(dir.path(), Stack::Static).is_empty());
}

#[test]
fn shared_version_files_add_and_pin_runtimes() {
    let dir = project(&[
        ("composer.json", "{}"),
        ("package.json", "{}"),
        (
            ".tool-versions",
            "php 8.4.2\nnodejs 22.12.0 # front\njava temurin-21.0.5\nunknown 1.0\n",
        ),
    ]);
    let found = summary(dir.path(), Stack::Php);
    assert_eq!(
        found[0],
        (
            Runtime::Php,
            "8.4.2".to_owned(),
            ".tool-versions".to_owned()
        )
    );
    assert_eq!(
        found[1],
        (
            Runtime::Node,
            "22.12.0".to_owned(),
            ".tool-versions".to_owned()
        ),
        "assets need Node"
    );
    assert_eq!(
        found[2],
        (
            Runtime::Java,
            "21.0.5".to_owned(),
            ".tool-versions".to_owned()
        )
    );

    let dir = project(&[
        ("Gemfile", ""),
        (
            "mise.toml",
            "[tools]\nruby = \"3.3\"\ngo = [\"1.25\", \"1.24\"]\n",
        ),
    ]);
    let found = summary(dir.path(), Stack::Ruby);
    assert_eq!(
        found[0],
        (Runtime::Ruby, "3.3".to_owned(), "mise.toml".to_owned())
    );
    assert_eq!(
        found[1],
        (Runtime::Go, "1.25".to_owned(), "mise.toml".to_owned())
    );

    // The file of the ecosystem wins over the shared one.
    let dir = project(&[(".nvmrc", "20\n"), (".tool-versions", "nodejs 22\n")]);
    assert_eq!(summary(dir.path(), Stack::Node)[0].1, "20");
}

#[test]
fn facile_applications_need_rythme_and_facile() {
    let dir = project(&[("app.ry", "")]);
    let runtimes: Vec<Runtime> = requests(dir.path(), Stack::Rythme)
        .unwrap()
        .iter()
        .map(|r| r.runtime)
        .collect();
    assert_eq!(runtimes, [Runtime::Rythme, Runtime::Facile]);
}

#[test]
fn a_bad_pin_says_where_it_is() {
    let dir = project(&[(".python-version", "three\n")]);
    let error = requests(dir.path(), Stack::Python).unwrap_err().to_string();
    assert!(error.contains(".python-version"), "{error}");
}
