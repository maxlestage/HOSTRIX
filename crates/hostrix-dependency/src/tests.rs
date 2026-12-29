use std::path::Path;

use hostrix_contracts::model::Stack;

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
    accepts("^7.3|^8.0", &["7.4.33", "8.1.2"], &["7.2.0", "9.0.0"]);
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

/// What builds a site is in a language too.
#[test]
fn a_generator_of_sites_brings_its_language() {
    let of = |files: &[(&str, &str)]| -> Vec<Runtime> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let asked = requests(dir.path(), Stack::Static).unwrap();
        asked.into_iter().map(|request| request.runtime).collect()
    };
    assert_eq!(of(&[("hugo.yaml", "")]), [Runtime::Python]);
    assert_eq!(of(&[("config.toml", "baseURL = '/'")]), [Runtime::Python]);
    assert_eq!(of(&[("_config.yml", ""), ("Gemfile", "")]), [Runtime::Ruby]);
    assert!(of(&[("index.html", "")]).is_empty());
}

/// A project of .NET says its version in a file of its own.
#[test]
fn the_version_of_the_project_is_the_one_asked() {
    let dir = tempfile::tempdir().unwrap();
    let of = |stack, detected| requests_of(dir.path(), stack, detected).unwrap()[0].clone();
    let asked = of(Stack::Dotnet, Some("10.0"));
    assert_eq!(asked.source, "the build file");
    assert_eq!(
        crate::choice::image_of(&asked).unwrap(),
        "mcr.microsoft.com/dotnet/sdk:10.0"
    );
    // One that is not a version, or none.
    for detected in [Some("coreapp3.1"), Some("$(Target)"), None] {
        assert_eq!(of(Stack::Dotnet, detected).source, "default");
    }
    assert_eq!(of(Stack::Java, Some("17")).requirement, req("17"));
    std::fs::write(dir.path().join(".java-version"), "21\n").unwrap();
    assert_eq!(of(Stack::Java, Some("17")).source, ".java-version");
}

#[test]
fn an_image_is_asked_for_in_the_range() {
    for (asked, line) in [
        ("22.12.0", Some("22.12.0")),
        ("22.x", Some("22")),
        ("^22.1", Some("22")),
        ("^8.3", Some("8")),
        ("~3.12.1", Some("3.12")),
        ("^20 || ^22", Some("22")),
        (">=3.12,<4", Some("3")),
        (">=3.12,<3.14", Some("3.13")),
        // The newest is good.
        (">=18", None),
        ("^18 || >=20", None),
        ("lts", None),
        ("stable", None),
    ] {
        let found = req(asked).line().map(|v| v.to_string());
        assert_eq!(found.as_deref(), line, "{asked}");
        if let Some(version) = req(asked).line() {
            // `22` is any 22.
            assert!(
                req(asked).matches(&Version {
                    minor: version.minor.or(Some(99)),
                    patch: version.patch.or(Some(99)),
                    ..version
                }),
                "{asked}"
            );
        }
    }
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

/// A Java project without its wrapper is built with the Maven or the Gradle
/// that HOSTRIX puts there.
#[test]
fn java_projects_have_what_builds_them() {
    let asked = |files: &[(&str, &str)]| -> Vec<(Runtime, String)> {
        let dir = project(files);
        let found = requests_of(dir.path(), Stack::Java, None).unwrap();
        let of = |r: RuntimeRequest| (r.runtime, r.requirement.to_string());
        found.into_iter().map(of).collect()
    };
    let pom = ("pom.xml", "<java.version>11</java.version>");
    let found = asked(&[pom]);
    assert_eq!(found[1].0, Runtime::Maven);
    assert_eq!(asked(&[pom, ("mvnw", "")]).len(), 1);
    let gradle = ("build.gradle", "");
    // Its own Gradle does not run on the newest Java.
    let old = (
        "gradle/wrapper/gradle-wrapper.properties",
        "distributionUrl=https\\://services.gradle.org/distributions/gradle-7.4.2-bin.zip\n",
    );
    assert_eq!(
        asked(&[gradle, old, ("gradlew", "")]),
        [(Runtime::Java, "17".to_owned())]
    );
    let said = "distributionBase=GRADLE_USER_HOME\ndistributionUrl=https\\://services.gradle.org/distributions/gradle-8.14.3-all.zip\n";
    let wrapper = ("gradle/wrapper/gradle-wrapper.properties", said);
    assert_eq!(
        asked(&[gradle, wrapper])[1],
        (Runtime::Gradle, "8.14.3".to_owned())
    );
    assert_eq!(asked(&[gradle, ("gradlew", "")]).len(), 1);
    // The newest does not run on it.
    assert_eq!(asked(&[gradle, (".java-version", "11")])[1].1, "8");
    let newest = asked(&[gradle])[1].1.clone();
    assert_eq!(asked(&[gradle, (".java-version", "21")])[1].1, newest);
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
            Stack::Python,
            vec![
                ("requirements.txt", "numpy==1.24.0\n"),
                ("pyproject.toml", ""),
            ],
            Runtime::Python,
            "3.11",
            "numpy ==1.24.0 in requirements.txt",
        ),
        (
            Stack::Python,
            vec![
                ("requirements.txt", "numpy==1.24.0\n"),
                ("pyproject.toml", "[project]\nrequires-python = \">=3.8\"\n"),
            ],
            Runtime::Python,
            "3.11",
            "numpy ==1.24.0 in requirements.txt",
        ),
        (
            Stack::Python,
            vec![
                ("requirements.txt", "numpy==1.24.0\n"),
                (
                    "pyproject.toml",
                    "[tool.poetry.dependencies]\npython = \"^3.8\"\n",
                ),
            ],
            Runtime::Python,
            "3.11",
            "numpy ==1.24.0 in requirements.txt",
        ),
        (
            Stack::Python,
            vec![
                ("requirements.txt", "numpy==1.24.0\n"),
                (
                    "pyproject.toml",
                    "[project]\nrequires-python = \"==3.12.*\"\n",
                ),
            ],
            Runtime::Python,
            "==3.12.*",
            "pyproject.toml requires-python",
        ),
        // Any is accepted: not one that its tools do not run on.
        (
            Stack::Node,
            vec![(
                "package.json",
                r#"{"engines":{"node":">=12"},"devDependencies":{"node-sass":"4"}}"#,
            )],
            Runtime::Node,
            "14",
            "node-sass in package.json",
        ),
        (
            Stack::Node,
            vec![(
                "package.json",
                r#"{"engines":{"node":"18"},"devDependencies":{"node-sass":"4"}}"#,
            )],
            Runtime::Node,
            "18",
            "package.json engines.node",
        ),
        (
            Stack::Elixir,
            vec![("mix.exs", "[app: :shop, elixir: \"~> 1.17\"]\n")],
            Runtime::Elixir,
            ">=1.17",
            "mix.exs",
        ),
        (
            Stack::Elixir,
            vec![("mix.exs", "[elixir: \"~> 1.14.2 or ~> 1.15\"]\n")],
            Runtime::Elixir,
            "~> 1.14.2 || >=1.15",
            "mix.exs",
        ),
        (
            Stack::Elixir,
            vec![
                ("mix.exs", "[elixir: \"~> 1.17\"]\n"),
                ("elixir_buildpack.config", "elixir_version=1.18.4\n"),
            ],
            Runtime::Elixir,
            "1.18.4",
            "elixir_buildpack.config",
        ),
        (
            Stack::Elixir,
            vec![
                ("mix.exs", ""),
                (".tool-versions", "erlang 27.3\nelixir 1.18.4-otp-27\n"),
            ],
            Runtime::Elixir,
            "1.18.4",
            ".tool-versions",
        ),
        (
            Stack::Elixir,
            vec![("mix.exs", "[elixir: \"whatever\"]\n")],
            Runtime::Elixir,
            "stable",
            "default",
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

    let pinned = project(&[
        ("app.ry", ""),
        (".facile-version", "0.6.0\n"),
        (".rythme-version", "2.2\n"),
    ]);
    assert_eq!(
        summary(pinned.path(), Stack::Rythme),
        [
            (
                Runtime::Rythme,
                "2.2".to_owned(),
                ".rythme-version".to_owned()
            ),
            (
                Runtime::Facile,
                "0.6.0".to_owned(),
                ".facile-version".to_owned()
            ),
        ]
    );
}

#[test]
fn a_bad_pin_says_where_it_is() {
    let dir = project(&[(".python-version", "three\n")]);
    let error = requests(dir.path(), Stack::Python).unwrap_err().to_string();
    assert!(error.contains(".python-version"), "{error}");
}

mod install {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use hostrix_contracts::prelude::{HostrixError, HostrixResult};
    use hostrix_core::ErrorKind;
    use sha2::{Digest, Sha256};

    use crate::install::*;
    use crate::{Runtime, RuntimeRequest, Version};

    /// A network serving fixed bodies, counting the downloads.
    #[derive(Debug, Default)]
    struct FakeNet {
        bodies: Mutex<HashMap<String, Vec<u8>>>,
        downloads: AtomicUsize,
        offline: std::sync::atomic::AtomicBool,
    }

    impl FakeNet {
        fn serve(&self, url: &str, body: impl Into<Vec<u8>>) {
            self.bodies
                .lock()
                .unwrap()
                .insert(url.to_owned(), body.into());
        }

        fn body(&self, url: &str) -> HostrixResult<Vec<u8>> {
            if self.offline.load(Ordering::SeqCst) {
                return Err(HostrixError::Unavailable("offline".into()));
            }
            self.bodies
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .ok_or_else(|| HostrixError::not_found("download", url))
        }
    }

    #[async_trait]
    impl Fetch for FakeNet {
        async fn text(&self, url: &str) -> HostrixResult<String> {
            Ok(String::from_utf8(self.body(url)?).unwrap())
        }

        async fn download(&self, url: &str, dest: &Path) -> HostrixResult<()> {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            std::fs::write(dest, self.body(url)?)?;
            Ok(())
        }
    }

    /// A `.tar.gz` with `top/` holding `files` (path, content) and `links`
    /// (path, target).
    fn archive(top: &str, files: &[(&str, &str)], links: &[(&str, &str)]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, format!("{top}/{path}"), content.as_bytes())
                .unwrap();
        }
        for (path, target) in links {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            tar.append_link(&mut header, format!("{top}/{path}"), target)
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn request(runtime: Runtime, text: &str) -> RuntimeRequest {
        RuntimeRequest {
            runtime,
            requirement: text.parse().unwrap(),
            source: "test".into(),
        }
    }

    const NODE_INDEX: &str = r#"[
        {"version":"v23.3.0","files":["linux-x64","osx-arm64-tar"],"lts":false},
        {"version":"v22.12.0","files":["linux-x64","linux-arm64"],"lts":"Jod"},
        {"version":"v22.11.0","files":["linux-x64"],"lts":"Jod"},
        {"version":"v20.18.1","files":["win-x64-zip"],"lts":"Iron"}
    ]"#;

    fn node_world() -> (Arc<FakeNet>, Vec<u8>) {
        let net = Arc::new(FakeNet::default());
        let tarball = archive(
            "node-v22.12.0-linux-x64",
            &[
                ("bin/node", "#!/bin/sh\necho v22.12.0\n"),
                ("lib/node_modules/npm/bin/npm-cli.js", ""),
            ],
            &[("bin/npm", "../lib/node_modules/npm/bin/npm-cli.js")],
        );
        let base = "https://nodejs.org/dist";
        net.serve(&format!("{base}/index.json"), NODE_INDEX);
        net.serve(
            &format!("{base}/v22.12.0/SHASUMS256.txt"),
            format!(
                "{}  node-v22.12.0-darwin-arm64.tar.gz\n{}  node-v22.12.0-linux-x64.tar.gz\n",
                "0".repeat(64),
                sha256(&tarball)
            ),
        );
        net.serve(
            &format!("{base}/v22.12.0/node-v22.12.0-linux-x64.tar.gz"),
            tarball.clone(),
        );
        (net, tarball)
    }

    fn installer(root: &Path, net: &Arc<FakeNet>) -> Installer {
        Installer::new(root, net.clone())
            .for_platform(Platform::LINUX_X64)
            .with_source(Runtime::Node, Arc::new(NodeReleases::default()))
    }

    #[tokio::test]
    async fn node_is_installed_from_its_index_and_reused() {
        let (net, _) = node_world();
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net);

        let node = installer
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap();
        assert_eq!(node.version, Version::new(22, 12, 0));
        assert_eq!(node.home, dir.path().join("node/22.12.0"));
        assert_eq!(
            std::fs::read_to_string(node.bin.join("node")).unwrap(),
            "#!/bin/sh\necho v22.12.0\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(node.bin.join("node"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "executable");
            assert!(
                std::fs::symlink_metadata(node.bin.join("npm"))
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
        assert_eq!(
            installer.installed(Runtime::Node),
            [Version::new(22, 12, 0)]
        );
        let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("node"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no download or partial directory left"
        );

        let again = installer
            .install(&request(Runtime::Node, "22.12.0"))
            .await
            .unwrap();
        assert_eq!(again, node);
        assert_eq!(net.downloads.load(Ordering::SeqCst), 1, "reused");
    }

    #[tokio::test]
    async fn two_builds_download_once() {
        let (net, _) = node_world();
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net);
        let (lts, caret) = (
            request(Runtime::Node, "lts"),
            request(Runtime::Node, "^22.12"),
        );
        let (a, b) = tokio::join!(installer.install(&lts), installer.install(&caret));
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(net.downloads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_wrong_checksum_installs_nothing() {
        let (net, _) = node_world();
        net.serve(
            "https://nodejs.org/dist/v22.12.0/node-v22.12.0-linux-x64.tar.gz",
            archive("node", &[("bin/node", "tampered")], &[]),
        );
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net);
        let error = installer
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("checksum"), "{error}");
        assert!(installer.installed(Runtime::Node).is_empty());
        let entries: Vec<_> = std::fs::read_dir(dir.path().join("node"))
            .unwrap()
            .collect();
        assert!(entries.is_empty(), "nothing left behind");
    }

    #[tokio::test]
    async fn unknown_versions_and_runtimes() {
        let (net, _) = node_world();
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net);
        let error = installer
            .install(&request(Runtime::Node, ">=30"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert!(error.to_string().contains(">=30"), "{error}");
        let error = installer
            .install(&request(Runtime::Ruby, "3.4"))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("does not install ruby"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn offline_an_installed_version_that_fits_is_used() {
        let (net, _) = node_world();
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net);
        installer
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap();
        net.offline.store(true, Ordering::SeqCst);
        let node = installer
            .install(&request(Runtime::Node, ">=20"))
            .await
            .unwrap();
        assert_eq!(node.version, Version::new(22, 12, 0));
        assert!(
            installer
                .install(&request(Runtime::Node, "23"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn go_releases_carry_their_checksums() {
        let net = Arc::new(FakeNet::default());
        let tarball = archive("go", &[("bin/go", "go"), ("VERSION", "go1.25.3")], &[]);
        net.serve(
            "https://go.dev/dl/?mode=json&include=all",
            format!(
                r#"[{{"version":"go1.26rc1","stable":false,"files":[]}},
                   {{"version":"go1.25.3","stable":true,"files":[
                     {{"filename":"go1.25.3.src.tar.gz","os":"","arch":"","kind":"source","sha256":"x"}},
                     {{"filename":"go1.25.3.linux-amd64.tar.gz","os":"linux","arch":"amd64","kind":"archive","sha256":"{}"}}]}}]"#,
                sha256(&tarball)
            ),
        );
        net.serve("https://go.dev/dl/go1.25.3.linux-amd64.tar.gz", tarball);
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path(), net.clone())
            .for_platform(Platform::LINUX_X64)
            .with_source(Runtime::Go, Arc::new(GoReleases::default()));
        let go = installer
            .install(&request(Runtime::Go, ">=1.24"))
            .await
            .unwrap();
        assert_eq!(go.version, Version::new(1, 25, 3));
        assert_eq!(
            std::fs::read_to_string(go.home.join("VERSION")).unwrap(),
            "go1.25.3"
        );
    }

    /// Node.js asks for libatomic from its version 25, that Debian lacks.
    #[tokio::test]
    async fn a_version_that_would_not_start_here_is_not_chosen() {
        let node = |major: u64| Release {
            version: Version::new(major, 1, 0),
            url: format!("https://node/{major}.tar.gz"),
            sha256: Some(sha256(&archive("node", &[("bin/node", "x")], &[]))),
            checksums_url: None,
            signature_url: None,
            layout: Layout::Folder,
            parts: Vec::new(),
        };
        let net = Arc::new(FakeNet::default());
        for major in [24, 26] {
            let url = format!("https://node/{major}.tar.gz");
            net.serve(&url, archive("node", &[("bin/node", "x")], &[]));
        }
        let (dir, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let installer = Installer::new(dir.path(), net)
            .for_platform(Platform::LINUX_X64)
            .on_system(system.path())
            .with_source(
                Runtime::Node,
                Arc::new(FixedReleases(vec![node(26), node(24)])),
            );
        for asked in ["lts", ">=22"] {
            let got = installer.install(&request(Runtime::Node, asked)).await;
            assert_eq!(got.unwrap().version, Version::new(24, 1, 0), "{asked}");
        }
        let error = installer.install(&request(Runtime::Node, "26")).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("apt install libatomic1"), "{error}");

        // Installed since: the newest is.
        let folder = system.path().join("usr/lib/x86_64-linux-gnu");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("libatomic.so.1"), "").unwrap();
        let got = installer.install(&request(Runtime::Node, "lts")).await;
        assert_eq!(got.unwrap().version, Version::new(26, 1, 0));
    }

    #[tokio::test]
    async fn python_bun_and_java_are_installed_from_their_publishers() {
        use sources::{JavaReleases, NpmReleases, PythonReleases};

        let net = Arc::new(FakeNet::default());
        let python = archive("python", &[("bin/python3", "3.14.5")], &[]);
        let of = |version: &str, archives: &str| {
            format!(r#"{{"version":"{version}","date":"x","artifacts":[{archives}]}}"#)
        };
        let one = |variant: &str, file: &str, sum: &str| {
            format!(
                r#"{{"platform":"x86_64-unknown-linux-gnu","variant":"{variant}","sha256":"{sum}",
                     "url":"https://github.com/astral-sh/pbs/{file}"}}"#
            )
            .replace('\n', "")
        };
        let sum = sha256(&python);
        let index = [
            of("3.16.0a3+20261215", &one("install_only", "a", &sum)),
            // Brand new: chosen only when it is asked for.
            of("3.15.1+20261215", &one("install_only", "new", &sum)),
            of(
                "3.14.5+20261215",
                &[
                    one("debug+full", "debug", "0"),
                    one("install_only", "whole", &sum),
                    one("install_only_stripped", "small", &sum),
                ]
                .join(","),
            ),
            of(
                "3.14.5+20261201",
                &one("install_only_stripped", "older", "0"),
            ),
        ];
        net.serve(
            "https://releases.astral.sh/github/versions/main/v1/python-build-standalone.ndjson",
            index.join("\n"),
        );
        for file in ["small", "new"] {
            let url = format!("https://releases.astral.sh/github/pbs/{file}");
            net.serve(&url, python.clone());
        }

        let bun = archive("package", &[("bin/bun", "1.5.0")], &[]);
        let sha512 = |bytes: &[u8]| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(bytes))
        };
        net.serve(
            "https://registry.npmjs.org/@oven/bun-linux-x64-baseline",
            format!(
                r#"{{"versions":{{
                     "1.5.0":{{"dist":{{"tarball":"https://npm/bun.tgz","integrity":"sha512-{}"}}}},
                     "1.4.9":{{"dist":{{"tarball":"https://npm/bad.tgz","integrity":"sha512-{}"}}}},
                     "1.6.0-canary.1":{{"dist":{{"tarball":"https://npm/no.tgz"}}}}}}}}"#,
                sha512(&bun),
                sha512(b"another")
            ),
        );
        net.serve("https://npm/bun.tgz", bun.clone());
        net.serve("https://npm/bad.tgz", bun);

        // Deno has its program at the root of its package.
        let deno = archive("package", &[("deno", "2.9.10")], &[]);
        net.serve(
            "https://registry.npmjs.org/@deno/linux-x64-glibc",
            format!(
                r#"{{"versions":{{"2.9.10":{{"dist":{{"tarball":"https://npm/deno.tgz","integrity":"sha512-{}"}}}}}}}}"#,
                sha512(&deno)
            ),
        );
        net.serve("https://npm/deno.tgz", deno);

        let java = archive("amazon-corretto", &[("bin/java", "21")], &[]);
        net.serve(
            "https://corretto.github.io/corretto-downloads/latest_links/indexmap_with_checksum.json",
            format!(
                r#"{{"linux":{{"x64":{{"jdk":{{
                     "8":{{"tar.gz":{{"checksum_sha256":"0","resource":"/downloads/resources/8.492.09.2/a.tar.gz"}}}},
                     "21":{{"rpm":{{}},"tar.gz":{{"checksum_sha256":"{0}","resource":"/downloads/resources/21.0.13.1.2/b.tar.gz"}}}},
                     "26":{{"tar.gz":{{"checksum_sha256":"{0}","resource":"/downloads/resources/26.0.1.8.1/c.tar.gz"}}}}}}}}}}}}"#,
                sha256(&java)
            ),
        );
        net.serve(
            "https://corretto.aws/downloads/resources/21.0.13.1.2/b.tar.gz",
            java,
        );

        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path(), net.clone())
            .for_platform(Platform::LINUX_X64)
            .with_source(Runtime::Python, Arc::new(PythonReleases::default()))
            .with_source(Runtime::Bun, Arc::new(NpmReleases::bun()))
            .with_source(Runtime::Deno, Arc::new(NpmReleases::deno()))
            .with_source(Runtime::Java, Arc::new(JavaReleases::default()));
        for (runtime, asked, version, program) in [
            (Runtime::Python, "lts", Version::new(3, 14, 5), "python3"),
            (Runtime::Python, ">=3.15", Version::new(3, 15, 1), "python3"),
            (Runtime::Bun, "stable", Version::new(1, 5, 0), "bun"),
            (Runtime::Deno, "^2", Version::new(2, 9, 10), "deno"),
            (Runtime::Java, "lts", Version::new(21, 0, 13), "java"),
        ] {
            let got = installer.install(&request(runtime, asked)).await.unwrap();
            assert_eq!(got.version, version, "{runtime} {asked}");
            assert!(got.bin.join(program).is_file(), "{runtime}");
            // What the report shows is a SHA-256, whatever was published.
            let sum = std::fs::read_to_string(got.home.join(COMPLETE)).unwrap();
            assert_eq!(sum.len(), 64, "{runtime}");
        }
        let error = installer.install(&request(Runtime::Bun, "1.4.9")).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("checksum"), "{error}");
        let error = installer.install(&request(Runtime::Java, "26")).await;
        assert!(error.is_err());
    }

    /// Those a Java project without its wrapper is built with.
    #[tokio::test]
    async fn maven_and_gradle_are_installed_from_their_projects() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;

        let net = Arc::new(FakeNet::default());
        let base = "https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven";
        net.serve(
            &format!("{base}/maven-metadata.xml"),
            "<release>4.0.0-rc-7</release><versions><version>3.0.5</version>\n\
             <version>3.9.11</version> <version>4.0.0-rc-7</version></versions>"
                .to_owned(),
        );
        let maven = archive("apache-maven-3.9.11", &[("bin/mvn", "3.9.11")], &[]);
        let sum: String = (sha2::Sha512::digest(&maven).iter())
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let url = format!("{base}/3.9.11/apache-maven-3.9.11-bin.tar.gz");
        net.serve(&format!("{url}.sha512"), sum);
        net.serve(&url, maven);

        let zipped = |files: &[(&str, u32)]| {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for (name, mode) in files {
                let options = zip::write::SimpleFileOptions::default().unix_permissions(*mode);
                zip.start_file(*name, options).unwrap();
                zip.write_all(name.as_bytes()).unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let good = zipped(&[
            ("gradle-9.2/bin/gradle", 0o6755),
            ("gradle-9.2/README", 0o644),
        ]);
        let bad = zipped(&[("gradle-9.1/../../gradle", 0o755)]);
        let release = |version: &str, bytes: &[u8], more: &str| {
            format!(
                r#"{{"version":"{version}","checksum":"{}","downloadUrl":"https://gradle/{version}.zip"{more}}}"#,
                sha256(bytes)
            )
        };
        net.serve(
            "https://services.gradle.org/versions/all",
            format!(
                "[{},{},{},{}]",
                release("9.4.0-20261216", b"", r#","snapshot":true"#),
                release("9.3", b"", r#","broken":true"#),
                release("9.2", &good, ""),
                release("9.1", &bad, "")
            ),
        );
        net.serve("https://gradle/9.2.zip", good);
        net.serve("https://gradle/9.1.zip", bad);

        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path(), net)
            .for_platform(Platform::LINUX_X64)
            .with_source(Runtime::Maven, Arc::new(sources::MavenReleases::default()))
            .with_source(
                Runtime::Gradle,
                Arc::new(sources::GradleReleases::default()),
            );
        for (runtime, version, program) in [
            (Runtime::Maven, "3.9.11", "mvn"),
            (Runtime::Gradle, "9.2", "gradle"),
        ] {
            let got = installer
                .install(&request(runtime, "stable"))
                .await
                .unwrap();
            assert_eq!(got.version, version.parse().unwrap());
            let mode = std::fs::metadata(got.bin.join(program))
                .unwrap()
                .permissions();
            assert_eq!(mode.mode() & 0o7777, 0o755, "{runtime}");
        }
        let error = installer.install(&request(Runtime::Gradle, "9.1")).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("leaves the directory"), "{error}");
    }

    /// Rust is in several archives, each with a folder for its component.
    #[tokio::test]
    async fn rust_is_put_together_from_its_archives() {
        let net = Arc::new(FakeNet::default());
        let dist = "https://static.rust-lang.org/dist";
        net.serve(
            "https://static.rust-lang.org/manifests.txt",
            "static.rust-lang.org/dist/2026-10-15/channel-rust-1.99.1.toml\n\
             static.rust-lang.org/dist/2026-10-15/channel-rust-1.99.toml\n\
             static.rust-lang.org/dist/2026-10-15/channel-rust-stable.toml\n\
             static.rust-lang.org/dist/2024-02-08/channel-rust-1.76.0.toml\n\
             static.rust-lang.org/dist/2026-11-01/channel-rust-1.100.0-beta.2.toml\n"
                .to_owned(),
        );
        let host = "x86_64-unknown-linux-gnu";
        for (name, target, file) in [
            ("rustc", host, "rustc/bin/rustc"),
            ("cargo", host, "cargo/bin/cargo"),
            (
                "rust-std",
                host,
                "rust-std-host/lib/rustlib/host/libstd.rlib",
            ),
            (
                "rust-std",
                "wasm32-wasip2",
                "rust-std-w/lib/rustlib/w/libstd.rlib",
            ),
        ] {
            let made = archive("top", &[("install.sh", "#"), (file, name)], &[]);
            let file = format!("{name}-1.99.1-{target}.tar.gz");
            net.serve(
                &format!("{dist}/{file}.sha256"),
                format!("{}  {file}\n", sha256(&made)),
            );
            net.serve(&format!("{dist}/{file}"), made);
        }
        let (dir, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let installer = Installer::new(dir.path(), net.clone())
            .for_platform(Platform::LINUX_X64)
            .on_system(system.path())
            .with_source(Runtime::Rust, Arc::new(sources::RustReleases::default()));
        let got = installer.install(&request(Runtime::Rust, ">=1.85")).await;
        let got = got.unwrap();
        assert_eq!(got.version, Version::new(1, 99, 1));
        for file in ["bin/rustc", "bin/cargo", "lib/rustlib/host/libstd.rlib"] {
            assert!(got.home.join(file).is_file(), "{file}");
        }
        assert!(got.home.join("lib/rustlib/w/libstd.rlib").is_file());
        assert!(!got.home.join("install.sh").exists());

        // One of them is not the one published: nothing is left of it.
        net.serve(
            &format!("{dist}/cargo-1.99.1-{host}.tar.gz.sha256"),
            format!("{}  cargo-1.99.1-{host}.tar.gz\n", "0".repeat(64)),
        );
        let other = installer.rooted_at(dir.path().join("other"));
        let error = other.install(&request(Runtime::Rust, "1.99")).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("checksum"), "{error}");
        let left = std::fs::read_dir(dir.path().join("other/rust")).unwrap();
        assert_eq!(left.count(), 0);

        // Its programs are linked by the compiler of the server.
        use crate::provider::RuntimeProvider as _;
        let stable = request(Runtime::Rust, "stable");
        let why = installer.can_install(&stable).unwrap_err().unwrap();
        assert!(why.contains("apt install gcc"), "{why}");
        std::fs::create_dir_all(system.path().join("usr/bin")).unwrap();
        std::fs::write(system.path().join("usr/bin/cc"), "").unwrap();
        assert_eq!(installer.can_install(&stable), Ok(()));
        let nightly = request(Runtime::Rust, "nightly-2026-11-01");
        let why = installer.can_install(&nightly).unwrap_err().unwrap();
        assert!(why.contains("not nightly"), "{why}");
        assert_eq!(
            installer.can_install(&request(Runtime::Ruby, "3")),
            Err(None)
        );
    }

    /// .NET has no folder of its own in its archive, where a file can be the
    /// same as another.
    #[tokio::test]
    async fn dotnet_is_installed_from_the_list_of_its_version() {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, first) in [("./dotnet", None), ("./sdk/same.dll", Some("./dotnet"))] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o755);
            header.set_size(0);
            match first {
                Some(first) => {
                    header.set_entry_type(tar::EntryType::Link);
                    tar.append_link(&mut header, name, first).unwrap();
                }
                None => {
                    header.set_size(4);
                    tar.append_data(&mut header, name, &b"main"[..]).unwrap();
                }
            }
        }
        let made = tar.into_inner().unwrap().finish().unwrap();
        let hash: String = (sha2::Sha512::digest(&made).iter())
            .map(|b| format!("{b:02X}"))
            .collect();
        let net = Arc::new(FakeNet::default());
        let base = "https://builds.dotnet.microsoft.com/dotnet";
        // The list of the version 11 is not asked for: it is not there.
        net.serve(
            &format!("{base}/release-metadata/releases-index.json"),
            r#"{"releases-index":[
                 {"channel-version":"11.0","latest-sdk":"11.0.101","releases.json":"https://no/11"},
                 {"channel-version":"10.0","latest-sdk":"10.0.405","releases.json":"https://ms/10"},
                 {"channel-version":"8.0","latest-sdk":"8.0.420","releases.json":"https://no/8"}]}"#
                .to_owned(),
        );
        let sdk = |version: &str| {
            format!(
                r#"{{"version":"{version}","files":[
                     {{"name":"dotnet-sdk-linux-x64.tar.gz","url":"https://ms/sdk","hash":"{hash}"}}]}}"#
            )
        };
        net.serve(
            "https://ms/10",
            format!(
                r#"{{"releases":[{{"sdk":{0},"sdks":[{0},{1}]}},{{"sdk":{2},"sdks":null}}]}}"#,
                sdk("10.0.405"),
                sdk("10.0.116"),
                sdk("10.0.100-rc.2.1")
            ),
        );
        net.serve("https://ms/sdk", made);
        let (dir, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let installer = Installer::new(dir.path(), net)
            .for_platform(Platform::LINUX_X64)
            .on_system(system.path())
            .with_source(
                Runtime::Dotnet,
                Arc::new(sources::DotnetReleases::default()),
            );
        for (asked, version) in [("lts", (10, 0, 405)), ("10.0.116", (10, 0, 116))] {
            let got = installer.install(&request(Runtime::Dotnet, asked)).await;
            let got = got.unwrap();
            assert_eq!(got.version, Version::new(version.0, version.1, version.2));
            let program = got.bin.join("dotnet");
            assert_eq!(std::fs::read(&program).unwrap(), b"main");
            assert!(program.canonicalize().unwrap().ends_with("dotnet"));
            assert!(got.home.join("sdk/same.dll").is_file());
        }
        let missing = installer
            .install(&request(Runtime::Dotnet, "10.0.999"))
            .await;
        assert!(missing.is_err());

        // It starts without the library that knows every language.
        let without = "DOTNET_SYSTEM_GLOBALIZATION_INVARIANT";
        assert!(installer.environment(Runtime::Dotnet).contains_key(without));
        let folder = system.path().join("usr/lib/x86_64-linux-gnu");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("libicuuc.so.76"), "").unwrap();
        assert!(installer.environment(Runtime::Dotnet).is_empty());
    }

    /// Asks them: `cargo test -p hostrix-dependency -- --ignored`.
    #[tokio::test]
    #[ignore = "downloads some 900 MB from their publishers"]
    async fn the_published_runtimes_start() {
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::published(dir.path(), RYTHME_FACILE_BUCKET).unwrap();
        for (runtime, asked, program, args) in [
            (Runtime::Python, "lts", "python", "--version"),
            (Runtime::Python, "3.12.4", "python3", "--version"),
            (Runtime::Bun, "stable", "bun", "--version"),
            (Runtime::Deno, "stable", "deno", "--version"),
            (Runtime::Java, "lts", "java", "-version"),
            (Runtime::Java, "17", "javac", "-version"),
            (Runtime::Maven, "stable", "mvn", "--version"),
            (Runtime::Gradle, "stable", "gradle", "--version"),
            (Runtime::Gradle, "8.5", "gradle", "--version"),
            (Runtime::Rust, "stable", "cargo", "--version"),
            (Runtime::Rust, "1.85", "rustc", "--version"),
            (Runtime::Dotnet, "lts", "dotnet", "--version"),
            (Runtime::Dotnet, "8.0", "dotnet", "--version"),
        ] {
            let got = installer.install(&request(runtime, asked)).await.unwrap();
            let run = std::process::Command::new(got.bin.join(program))
                .arg(args)
                .output()
                .unwrap();
            let said = [run.stdout, run.stderr].concat();
            let said = crate::choice::version_in(&String::from_utf8_lossy(&said));
            assert_eq!(said.as_ref(), Some(&got.version), "{runtime} {asked}");
            println!("{runtime} {}", got.version);
        }
    }

    /// A `.tar.gz` holding one program at its root, which says `said`.
    fn program(name: &str, said: &str) -> Vec<u8> {
        let script = format!("#!/bin/sh\necho '{said}'\n");
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(script.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, name, script.as_bytes())
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }

    /// A bucket of Rythme releases: `latest` (2.2.0) and `v2.1.0`.
    fn rythme_bucket() -> Arc<FakeNet> {
        let net = Arc::new(FakeNet::default());
        for (folder, said) in [("latest", "rythme 2.2.0"), ("v2.1.0", "rythme 2.1.0")] {
            let tarball = program("rythme", said);
            let base = format!("https://bucket.example/releases/{folder}");
            net.serve(
                &format!("{base}/SHA256SUMS"),
                format!(
                    "{0}  rythme-linux-x86_64.tar.gz\n{0}  rythme-linux-arm64.tar.gz\n\
                     {1}  rythme-macos-arm64.tar.gz\n",
                    sha256(&tarball),
                    "0".repeat(64)
                ),
            );
            // For any machine these tests run on.
            for arch in ["x86_64", "arm64"] {
                net.serve(
                    &format!("{base}/rythme-linux-{arch}.tar.gz"),
                    tarball.clone(),
                );
            }
        }
        net
    }

    fn bucket_installer(dir: &Path, net: &Arc<FakeNet>) -> Installer {
        Installer::new(dir, net.clone())
            .for_platform(Platform::LINUX_X64)
            .with_source(
                Runtime::Rythme,
                Arc::new(BucketReleases::rythme("https://bucket.example/")),
            )
    }

    #[tokio::test]
    async fn a_runtime_without_an_index_says_its_version_once_unpacked() {
        let net = rythme_bucket();
        let dir = tempfile::tempdir().unwrap();
        let installer = bucket_installer(dir.path(), &net);
        let rythme = installer
            .install(&request(Runtime::Rythme, ">=2"))
            .await
            .unwrap();
        assert_eq!(rythme.version, Version::new(2, 2, 0));
        assert_eq!(rythme.home, dir.path().join("rythme/2.2.0"));
        let output = std::process::Command::new(rythme.bin.join("rythme"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "rythme 2.2.0\n");
        assert_eq!(
            installer.installed(Runtime::Rythme),
            [Version::new(2, 2, 0)]
        );
        let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("rythme"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["2.2.0"], "nothing else left behind");

        // Installed: used as it is, without the network.
        net.offline.store(true, Ordering::SeqCst);
        let again = installer
            .install(&request(Runtime::Rythme, ">=2"))
            .await
            .unwrap();
        assert_eq!(again.version, Version::new(2, 2, 0));
        assert_eq!(net.downloads.load(Ordering::SeqCst), 1);

        // A version asked for comes from its own folder.
        net.offline.store(false, Ordering::SeqCst);
        let older = installer
            .install(&request(Runtime::Rythme, "2.1.0"))
            .await
            .unwrap();
        assert_eq!(older.version, Version::new(2, 1, 0));
        assert_eq!(
            installer.installed(Runtime::Rythme),
            [Version::new(2, 2, 0), Version::new(2, 1, 0)]
        );
    }

    #[tokio::test]
    async fn a_runtime_without_an_index_asked_by_its_minor_comes_from_the_newest() {
        let net = rythme_bucket();
        let dir = tempfile::tempdir().unwrap();
        let rythme = bucket_installer(dir.path(), &net)
            .install(&request(Runtime::Rythme, "2.2"))
            .await
            .unwrap();
        assert_eq!(rythme.version, Version::new(2, 2, 0));
    }

    #[tokio::test]
    async fn a_runtime_without_an_index_is_refused_when_it_does_not_fit() {
        let net = rythme_bucket();
        let dir = tempfile::tempdir().unwrap();
        let installer = bucket_installer(dir.path(), &net);
        let error = installer
            .install(&request(Runtime::Rythme, ">=3"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert!(error.to_string().contains("the newest is 2.2.0"), "{error}");
        assert!(installer.installed(Runtime::Rythme).is_empty());

        // An archive that is not the one published.
        net.serve(
            "https://bucket.example/releases/latest/rythme-linux-x86_64.tar.gz",
            program("rythme", "rythme 6.6.6"),
        );
        let error = installer
            .install(&request(Runtime::Rythme, ">=2"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not match"), "{error}");

        // A program that does not say its version.
        let mute = program("rythme", "hello");
        net.serve(
            "https://bucket.example/releases/latest/SHA256SUMS",
            format!("{}  rythme-linux-x86_64.tar.gz\n", sha256(&mute)),
        );
        net.serve(
            "https://bucket.example/releases/latest/rythme-linux-x86_64.tar.gz",
            mute,
        );
        let error = installer
            .install(&request(Runtime::Rythme, ">=2"))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("does not say its version"),
            "{error}"
        );
        assert!(installer.installed(Runtime::Rythme).is_empty());
        let leftovers = std::fs::read_dir(dir.path().join("rythme"))
            .unwrap()
            .count();
        assert_eq!(leftovers, 0, "nothing left behind");
    }

    #[tokio::test]
    async fn the_interface_says_what_was_done() {
        use crate::provider::{InstallRequest, InstallStatus, Isolation, RuntimeProvider};
        let net = rythme_bucket();
        let dir = tempfile::tempdir().unwrap();
        let installer = bucket_installer(dir.path(), &net);
        let provider: &dyn RuntimeProvider = &installer;
        assert!(provider.provides(Runtime::Rythme));
        assert!(!provider.provides(Runtime::Node));
        assert_eq!(provider.root(), dir.path());
        let request = InstallRequest {
            runtime: Runtime::Rythme,
            requirement: ">=2".parse().unwrap(),
            source: "test".into(),
            tools: vec!["rythme".into()],
            target: Platform::current(),
            isolation: Isolation::Shared,
        };
        let first = provider.install(&request).await.unwrap();
        assert_eq!(first.status, InstallStatus::Installed);
        assert_eq!(first.version, Version::new(2, 2, 0));
        assert_eq!(first.tools["rythme"], first.bin.join("rythme"));
        assert!(
            first.incompatibilities.is_empty(),
            "{:?}",
            first.incompatibilities
        );
        // The checksum is the one published, checked before unpacking.
        let sums = String::from_utf8(
            net.body("https://bucket.example/releases/latest/SHA256SUMS")
                .unwrap(),
        )
        .unwrap();
        let published = sums
            .lines()
            .find(|l| l.ends_with("rythme-linux-x86_64.tar.gz"))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
        assert_eq!(first.sha256.as_deref(), Some(published.as_str()));
        let again = provider.install(&request).await.unwrap();
        assert_eq!(again.status, InstallStatus::AlreadyInstalled);
        assert_eq!(again.home, first.home);
    }

    #[tokio::test]
    async fn the_interface_says_what_does_not_fit() {
        use crate::provider::{InstallRequest, Isolation, RuntimeProvider};
        let net = rythme_bucket();
        // An ARM build, published beside the others.
        let arm = program("rythme", "rythme 2.2.0");
        net.serve(
            "https://bucket.example/releases/latest/SHA256SUMS",
            format!("{}  rythme-linux-arm64.tar.gz\n", sha256(&arm)),
        );
        net.serve(
            "https://bucket.example/releases/latest/rythme-linux-arm64.tar.gz",
            arm,
        );
        let shared = tempfile::tempdir().unwrap();
        let own = tempfile::tempdir().unwrap();
        let installer = bucket_installer(shared.path(), &net);
        let report = RuntimeProvider::install(
            &installer,
            &InstallRequest {
                runtime: Runtime::Rythme,
                requirement: ">=2".parse().unwrap(),
                source: "test".into(),
                tools: vec!["rythme".into(), "rythmefmt".into()],
                target: Platform {
                    os: "linux",
                    arch: "arm64",
                },
                isolation: Isolation::Dedicated(own.path().into()),
            },
        )
        .await
        .unwrap();
        // In its own folder, not with the shared ones.
        assert!(
            report.home.starts_with(own.path()),
            "{}",
            report.home.display()
        );
        assert!(installer.installed(Runtime::Rythme).is_empty());
        let said = report.incompatibilities.join("; ");
        assert!(said.contains("rythmefmt is not in rythme 2.2.0"), "{said}");
        if Platform::current()
            != (Platform {
                os: "linux",
                arch: "arm64",
            })
        {
            assert!(said.contains("made for linux-arm64"), "{said}");
        }
        assert!(report.tools.contains_key("rythme"));
        assert!(!report.tools.contains_key("rythmefmt"));
    }

    /// The bucket publishes `said` as its latest Rythme.
    fn publish_latest(net: &FakeNet, said: &str) {
        let tarball = program("rythme", said);
        net.serve(
            "https://bucket.example/releases/latest/SHA256SUMS",
            format!(
                "{0}  rythme-linux-x86_64.tar.gz\n{0}  rythme-linux-arm64.tar.gz\n",
                sha256(&tarball)
            ),
        );
        for arch in ["x86_64", "arm64"] {
            net.serve(
                &format!("https://bucket.example/releases/latest/rythme-linux-{arch}.tar.gz"),
                tarball.clone(),
            );
        }
    }

    #[tokio::test]
    async fn runtimes_go_back_go_forward_and_go_away_with_a_history() {
        use crate::install::lifecycle::Action;
        use crate::provider::{InstallRequest, Isolation, RuntimeProvider};
        let net = rythme_bucket();
        let dir = tempfile::tempdir().unwrap();
        let clock = hostrix_core::clock::ManualClock::default();
        let installer = bucket_installer(dir.path(), &net).with_clock(Arc::new(clock.clone()));
        let provider: &dyn RuntimeProvider = &installer;
        let ask = |requirement: &str| InstallRequest {
            runtime: Runtime::Rythme,
            requirement: requirement.parse().unwrap(),
            source: "test".into(),
            tools: vec!["rythme".into()],
            target: Platform::current(),
            isolation: Isolation::Shared,
        };
        let v = |text: &str| text.parse::<Version>().unwrap();

        // 2.2.0 (the latest), then 2.1.0 asked by name.
        assert_eq!(
            provider.install(&ask(">=2")).await.unwrap().version,
            v("2.2.0")
        );
        clock.advance(std::time::Duration::from_secs(60));
        assert_eq!(
            provider.install(&ask("2.1.0")).await.unwrap().version,
            v("2.1.0")
        );

        // Back to 2.1.0: 2.2.0 is held back, kept, no longer chosen.
        let (from, to) = provider.roll_back(Runtime::Rythme).unwrap();
        assert_eq!((from.clone(), to), (v("2.2.0"), v("2.1.0")));
        assert_eq!(installer.installed(Runtime::Rythme), [v("2.1.0")]);
        assert_eq!(
            installer.every_installed(Runtime::Rythme),
            [v("2.2.0"), v("2.1.0")]
        );
        net.offline.store(true, Ordering::SeqCst);
        assert_eq!(
            provider.install(&ask(">=2")).await.unwrap().version,
            v("2.1.0")
        );
        assert!(
            provider.roll_back(Runtime::Rythme).is_err(),
            "nothing older usable"
        );
        provider.restore(Runtime::Rythme, &from).unwrap();
        assert_eq!(
            provider.install(&ask(">=2")).await.unwrap().version,
            v("2.2.0")
        );
        assert!(
            provider.restore(Runtime::Rythme, &from).is_err(),
            "not held back"
        );

        // A newer one published: the update installs it beside the others.
        net.offline.store(false, Ordering::SeqCst);
        publish_latest(&net, "rythme 2.3.0");
        let updated = provider.update(&ask(">=2")).await.unwrap();
        assert_eq!(
            (updated.before, updated.now),
            (Some(v("2.2.0")), v("2.3.0"))
        );
        assert_eq!(
            installer.installed(Runtime::Rythme),
            [v("2.3.0"), v("2.2.0"), v("2.1.0")]
        );
        let again = provider.update(&ask(">=2")).await.unwrap();
        assert_eq!((again.before, again.now), (Some(v("2.3.0")), v("2.3.0")));

        // Not while a release runs with it; then gone, in one piece.
        let home = dir.path().join("rythme/2.2.0");
        let error = provider
            .uninstall(Runtime::Rythme, &v("2.2.0"), &[home.join("bin")])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict);
        assert!(home.is_dir());
        provider
            .uninstall(Runtime::Rythme, &v("2.2.0"), &[])
            .await
            .unwrap();
        assert!(!home.exists());
        assert_eq!(
            installer.installed(Runtime::Rythme),
            [v("2.3.0"), v("2.1.0")]
        );
        let gone = provider
            .uninstall(Runtime::Rythme, &v("2.2.0"), &[])
            .await
            .unwrap_err();
        assert_eq!(gone.kind(), ErrorKind::NotFound);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("rythme"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        // Everything said, in order, dated, with the checksums.
        let history = provider.history();
        let said: Vec<(Action, String)> = history
            .iter()
            .map(|e| (e.action, e.version.to_string()))
            .collect();
        assert_eq!(
            said,
            [
                (Action::Installed, "2.2.0".into()),
                (Action::Installed, "2.1.0".into()),
                (Action::HeldBack, "2.2.0".into()),
                (Action::Restored, "2.2.0".into()),
                (Action::Installed, "2.3.0".into()),
                (Action::Updated, "2.3.0".into()),
                (Action::Uninstalled, "2.2.0".into()),
            ]
        );
        assert!(history[1].at > history[0].at);
        assert_eq!(history[5].note, "was 2.2.0");
        assert_eq!(history[0].sha256.as_deref().map(str::len), Some(64));
        assert_eq!(history[6].sha256, history[0].sha256);
    }

    /// Node 22.99.0, published with a list of checksums signed by a test key
    /// (`testdata/`, made once with gpg; only its public half is kept).
    fn signed_node() -> Arc<FakeNet> {
        let net = Arc::new(FakeNet::default());
        let base = "https://nodejs.org/dist";
        net.serve(
            &format!("{base}/index.json"),
            r#"[{"version":"v22.99.0","files":["linux-x64"],"lts":"Jod"}]"#,
        );
        net.serve(
            &format!("{base}/v22.99.0/SHASUMS256.txt"),
            &include_bytes!("../testdata/signed-SHASUMS256.txt")[..],
        );
        net.serve(
            &format!("{base}/v22.99.0/SHASUMS256.txt.sig"),
            &include_bytes!("../testdata/signed-SHASUMS256.txt.sig")[..],
        );
        net.serve(
            &format!("{base}/v22.99.0/node-v22.99.0-linux-x64.tar.gz"),
            &include_bytes!("../testdata/node-v22.99.0-linux-x64.tar.gz")[..],
        );
        net
    }

    fn test_releaser() -> crate::signature::Keyring {
        crate::signature::Keyring::from_armored(
            "Node.js",
            &[include_str!("../testdata/test-releaser.asc")],
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_list_signed_by_a_publisher_is_trusted_and_said() {
        use crate::provider::{InstallRequest, RuntimeProvider};
        let net = signed_node();
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net).with_keyring(Runtime::Node, test_releaser());
        let report = RuntimeProvider::install(
            &installer,
            &InstallRequest {
                target: Platform::LINUX_X64,
                ..InstallRequest::for_this_server(&request(Runtime::Node, "22"))
            },
        )
        .await
        .unwrap();
        assert_eq!(report.version, Version::new(22, 99, 0));
        let fingerprint = include_str!("../testdata/test-releaser.fingerprint").trim();
        assert_eq!(
            report
                .signed_by
                .as_deref()
                .map(str::to_ascii_uppercase)
                .as_deref(),
            Some(fingerprint)
        );
        assert!(
            report.lines()[0].contains("signed by"),
            "{:?}",
            report.lines()
        );
        // The inventory says it too.
        let sbom = installer.sbom();
        assert_eq!(sbom["bomFormat"], "CycloneDX");
        let node = &sbom["components"][0];
        assert_eq!(node["name"], "node");
        assert_eq!(node["version"], "22.99.0");
        assert_eq!(
            node["hashes"][0]["content"].as_str().map(str::len),
            Some(64)
        );
        let said: Vec<&str> = node["properties"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(said, ["hostrix:held", "hostrix:signed_by"]);
    }

    #[tokio::test]
    async fn nothing_unverified_is_installed() {
        let dir = tempfile::tempdir().unwrap();

        // A list changed after it was signed: refused before any download.
        let net = signed_node();
        net.serve(
            "https://nodejs.org/dist/v22.99.0/SHASUMS256.txt",
            format!("{}  node-v22.99.0-linux-x64.tar.gz\n", "1".repeat(64)),
        );
        let signed = installer(dir.path(), &net).with_keyring(Runtime::Node, test_releaser());
        let error = signed
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("signature"), "{error}");
        // The signature only: never the archive.
        assert_eq!(net.downloads.load(Ordering::SeqCst), 1);

        // Signed, but not by the publishers we know.
        let net = signed_node();
        let strangers = installer(dir.path(), &net)
            .with_keyring(Runtime::Node, crate::signature::Keyring::node().unwrap());
        let error = strangers
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("none of the keys"), "{error}");

        // Its signature missing.
        let net = Arc::new(FakeNet::default());
        for (path, body) in [
            (
                "index.json",
                r#"[{"version":"v22.99.0","files":["linux-x64"],"lts":"Jod"}]"#.as_bytes(),
            ),
            (
                "v22.99.0/SHASUMS256.txt",
                &include_bytes!("../testdata/signed-SHASUMS256.txt")[..],
            ),
        ] {
            net.serve(&format!("https://nodejs.org/dist/{path}"), body);
        }
        let error = installer(dir.path(), &net)
            .with_keyring(Runtime::Node, test_releaser())
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cannot be fetched"), "{error}");

        // No checksum published at all.
        let net = Arc::new(FakeNet::default());
        let tarball = archive("python", &[("bin/python3", "py")], &[]);
        net.serve("https://example.com/python.tar.gz", tarball);
        let unchecked = Installer::new(dir.path(), net).with_source(
            Runtime::Python,
            Arc::new(FixedReleases(vec![Release {
                version: Version::new(3, 13, 1),
                url: "https://example.com/python.tar.gz".into(),
                sha256: None,
                checksums_url: None,
                signature_url: None,
                layout: Layout::Folder,
                parts: Vec::new(),
            }])),
        );
        let error = unchecked
            .install(&request(Runtime::Python, "3.13"))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no published checksum"),
            "{error}"
        );

        // Nothing of all this was left in place.
        for runtime in [Runtime::Node, Runtime::Python] {
            assert!(signed.every_installed(runtime).is_empty());
        }
    }

    #[tokio::test]
    async fn offline_only_what_is_intact_is_used_and_a_refusal_says_why() {
        let (net, _) = node_world();
        let dir = tempfile::tempdir().unwrap();
        let installer = installer(dir.path(), &net);
        installer
            .install(&request(Runtime::Node, "22"))
            .await
            .unwrap();
        net.offline.store(true, Ordering::SeqCst);

        // Intact: used, without the network.
        let node = installer
            .install(&request(Runtime::Node, ">=20"))
            .await
            .unwrap();
        assert_eq!(node.version, Version::new(22, 12, 0));

        // Asked for what is not here: refused, and said.
        let error = installer
            .install(&request(Runtime::Node, "23"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        let said = error.to_string();
        for part in [
            "node 23 (test asks it) cannot be installed",
            "its source cannot be reached",
            "offline",
            "installed here: 22.12.0: does not fit 23",
            "try again once the network is back",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }

        // Changed since it was installed: no longer used.
        std::fs::write(node.home.join("bin/node"), "#!/bin/sh\necho changed\n").unwrap();
        let error = installer
            .install(&request(Runtime::Node, ">=20"))
            .await
            .unwrap_err();
        let said = error.to_string();
        assert!(
            said.contains("22.12.0: it is no longer what was installed (bin/node changed)"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn offline_with_nothing_here_says_so() {
        let net = rythme_bucket();
        net.offline.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let error = bucket_installer(dir.path(), &net)
            .install(&request(Runtime::Rythme, ">=2"))
            .await
            .unwrap_err();
        let said = error.to_string();
        assert!(said.contains("rythme >=2 (test asks it)"), "{said}");
        assert!(said.contains("nothing is installed here"), "{said}");
    }

    #[test]
    fn bucket_releases_are_named_by_platform() {
        let facile = BucketReleases::facile("https://bucket.example");
        let mac = Platform {
            os: "darwin",
            arch: "arm64",
        };
        let latest = facile.unlisted(mac, None).unwrap();
        assert_eq!(
            latest.url,
            "https://bucket.example/facile/latest/facile-macos-arm64.tar.gz"
        );
        assert_eq!(
            latest.checksums_url,
            "https://bucket.example/facile/latest/SHA256SUMS"
        );
        assert_eq!(latest.version_args, ["version"]);
        let pinned = facile
            .unlisted(Platform::LINUX_X64, Some(&Version::new(0, 6, 0)))
            .unwrap();
        assert_eq!(
            pinned.url,
            "https://bucket.example/facile/v0.6.0/facile-linux-x86_64.tar.gz"
        );
    }

    #[test]
    fn archives_cannot_escape() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: Vec<u8>| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let escaping_link = write(
            "link.tar.gz",
            archive("top", &[], &[("bin/evil", "../../../etc/passwd")]),
        );
        let error = extract(&escaping_link, &dir.path().join("a")).unwrap_err();
        assert!(error.to_string().contains("points outside"), "{error}");
        let absolute = write(
            "abs.tar.gz",
            archive("top", &[], &[("bin/evil", "/etc/passwd")]),
        );
        assert!(extract(&absolute, &dir.path().join("b")).is_err());
        // Nor as the same file as one outside.
        std::fs::write(dir.path().join("secret"), "s").unwrap();
        for first in ["../../secret", "top/../../secret", "/etc/passwd", "top"] {
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_size(0);
            tar.append_link(&mut header, "top/evil", first).unwrap();
            let made = tar.into_inner().unwrap().finish().unwrap();
            let same = write("same.tar.gz", made);
            assert!(extract(&same, &dir.path().join("d")).is_err(), "{first}");
            assert!(!dir.path().join("d/evil").exists(), "{first}");
        }
        let fine = write(
            "ok.tar.gz",
            archive("top", &[("lib/x", "1")], &[("bin/x", "../lib/x")]),
        );
        extract(&fine, &dir.path().join("c")).unwrap();
        assert!(dir.path().join("c/lib/x").is_file());
    }

    #[tokio::test]
    async fn fixed_releases_simulate_an_index() {
        let net = Arc::new(FakeNet::default());
        let tarball = archive("python", &[("bin/python3", "py")], &[]);
        net.serve("https://example.com/python-3.13.1.tar.gz", tarball.clone());
        let source = FixedReleases(vec![Release {
            version: Version::new(3, 13, 1),
            url: "https://example.com/python-3.13.1.tar.gz".into(),
            sha256: Some(sha256(&tarball).to_uppercase()),
            checksums_url: None,
            signature_url: None,
            layout: Layout::Folder,
            parts: Vec::new(),
        }]);
        let dir = tempfile::tempdir().unwrap();
        let installer =
            Installer::new(dir.path(), net).with_source(Runtime::Python, Arc::new(source));
        let python = installer
            .install(&request(Runtime::Python, "3.13"))
            .await
            .unwrap();
        assert!(python.bin.join("python3").is_file());
    }
}

mod cache {
    use std::path::Path;

    use hostrix_core::id::AppId;

    use crate::cache::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        super::project(files)
    }

    /// The same application each time.
    fn owner() -> CacheOwner {
        const APP: &str = "app_01a2bded2300774bb77d4067433c3252";
        APP.parse::<AppId>().unwrap().into()
    }

    #[tokio::test]
    async fn an_owner_sees_only_what_is_its_own() {
        let root = tempfile::tempdir().unwrap();
        let cache = DependencyCache::new(root.path());
        let app = AppId::new();
        let (own, preview) = (CacheOwner::from(app), CacheOwner::preview(app, "preview-4"));
        let key = "a".repeat(32);
        let built = project(&[("node_modules/left-pad/index.js", "evil")]);
        for poisoned in [&preview, &owner()] {
            let saved = cache.save(poisoned, Ecosystem::Npm, &key, built.path());
            assert!(saved.await.unwrap());
        }
        let next = project(&[]);
        let restored = cache.restore(&own, Ecosystem::Npm, &key, next.path());
        assert!(
            !restored.await.unwrap(),
            "neither another's nor a preview's"
        );
        assert_ne!(cache.downloads(&own), cache.downloads(&preview));

        assert!(
            cache
                .save(&own, Ecosystem::Npm, &key, built.path())
                .await
                .unwrap()
        );
        cache.forget(&preview).unwrap();
        assert!(
            cache
                .restore(&own, Ecosystem::Npm, &key, next.path())
                .await
                .unwrap()
        );
        assert!(
            cache
                .save(&preview, Ecosystem::Npm, &key, built.path())
                .await
                .unwrap()
        );
        cache.forget(&own).unwrap();
        let left = cache.restore(&preview, Ecosystem::Npm, &key, next.path());
        assert!(
            !left.await.unwrap(),
            "the previews of an application go with it"
        );
        // A name leads nowhere else.
        let odd = CacheOwner::preview(app, "../../x").folder(root.path());
        assert_eq!(odd.parent(), own.folder(root.path()).parent());
    }

    #[cfg(unix)]
    #[test]
    fn downloads_too_large_start_again() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let cache = DependencyCache::new(root.path()).with_downloads(1000);
        let go = [Ecosystem::Go];
        cache.env(&owner(), &go).unwrap();
        // As the modules of Go: read-only.
        let module = cache.downloads(&owner()).join("go/mod/example.com");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("a.go"), vec![0; 900]).unwrap();
        cache.env(&owner(), &go).unwrap();
        assert!(module.exists());
        std::fs::write(module.join("b.go"), vec![0; 900]).unwrap();
        std::fs::set_permissions(&module, std::fs::Permissions::from_mode(0o555)).unwrap();
        cache.env(&owner(), &go).unwrap();
        assert!(!module.exists());
    }

    #[test]
    fn ecosystems_are_recognized() {
        let dir = project(&[
            ("package.json", "{}"),
            ("pnpm-lock.yaml", ""),
            ("package-lock.json", "{}"),
            ("composer.json", "{}"),
        ]);
        assert_eq!(
            Ecosystem::detect(dir.path()),
            [Ecosystem::Pnpm, Ecosystem::Composer],
            "one JS manager"
        );
        let dir = project(&[
            ("Cargo.toml", ""),
            ("uv.lock", ""),
            ("requirements.txt", ""),
        ]);
        assert_eq!(
            Ecosystem::detect(dir.path()),
            [Ecosystem::Cargo, Ecosystem::Uv]
        );
        let dir = project(&[("Api.csproj", ""), ("build.gradle.kts", "")]);
        assert_eq!(
            Ecosystem::detect(dir.path()),
            [Ecosystem::Gradle, Ecosystem::Nuget]
        );
    }

    #[test]
    fn download_caches_are_shared_through_variables() {
        let root = tempfile::tempdir().unwrap();
        let cache = DependencyCache::new(root.path());
        let env = cache
            .env(&owner(), &[Ecosystem::Npm, Ecosystem::Go, Ecosystem::Maven])
            .unwrap();
        let tools = cache.downloads(&owner());
        assert_eq!(
            env["npm_config_cache"],
            tools.join("npm").display().to_string()
        );
        assert_eq!(
            env["GOMODCACHE"],
            tools.join("go/mod").display().to_string()
        );
        assert_eq!(env["GOCACHE"], tools.join("go/build").display().to_string());
        assert_eq!(
            env["MAVEN_OPTS"],
            format!("-Dmaven.repo.local={}", tools.join("maven").display())
        );
        assert!(tools.join("npm").is_dir());
    }

    #[test]
    fn the_key_follows_the_lockfile_and_the_runtime() {
        let cache = DependencyCache::new("/unused");
        let a = project(&[("package-lock.json", "{\"v\":1}")]);
        let b = project(&[("package-lock.json", "{\"v\":1}")]);
        let c = project(&[("package-lock.json", "{\"v\":2}")]);
        let key =
            |dir: &Path, runtime: &str| cache.key(dir, Ecosystem::Npm, runtime).unwrap().unwrap();
        assert_eq!(
            key(a.path(), "22.12.0"),
            key(b.path(), "22.12.0"),
            "same lockfile, same key"
        );
        assert_ne!(key(a.path(), "22.12.0"), key(c.path(), "22.12.0"));
        assert_ne!(
            key(a.path(), "22.12.0"),
            key(a.path(), "24.0.0"),
            "native modules depend on Node"
        );
        assert_eq!(key(a.path(), "x").len(), 32);
        let none = project(&[("package.json", "{}")]);
        assert_eq!(
            cache.key(none.path(), Ecosystem::Npm, "22").unwrap(),
            None,
            "nothing pinned"
        );
    }

    #[tokio::test]
    async fn installed_dependencies_are_saved_and_restored() {
        let root = tempfile::tempdir().unwrap();
        let cache = DependencyCache::new(root.path());
        let first = project(&[
            ("package-lock.json", "{}"),
            ("node_modules/left-pad/index.js", "module.exports = 1"),
            ("node_modules/left-pad/package.json", "{}"),
        ]);
        #[cfg(unix)]
        {
            std::fs::create_dir_all(first.path().join("node_modules/.bin")).unwrap();
            std::os::unix::fs::symlink(
                "../left-pad/index.js",
                first.path().join("node_modules/.bin/left-pad"),
            )
            .unwrap();
        }
        let key = cache
            .key(first.path(), Ecosystem::Npm, "22")
            .unwrap()
            .unwrap();
        assert!(
            cache
                .save(&owner(), Ecosystem::Npm, &key, first.path())
                .await
                .unwrap()
        );
        assert!(
            !cache
                .save(&owner(), Ecosystem::Npm, &key, first.path())
                .await
                .unwrap(),
            "already saved"
        );

        let next = project(&[
            ("package-lock.json", "{}"),
            ("node_modules/stale.js", "old"),
        ]);
        assert!(
            cache
                .restore(&owner(), Ecosystem::Npm, &key, next.path())
                .await
                .unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(next.path().join("node_modules/left-pad/index.js")).unwrap(),
            "module.exports = 1"
        );
        assert!(
            !next.path().join("node_modules/stale.js").exists(),
            "replaced, not merged"
        );
        #[cfg(unix)]
        assert!(
            std::fs::symlink_metadata(next.path().join("node_modules/.bin/left-pad"))
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let other = "0".repeat(32);
        assert!(
            !cache
                .restore(&owner(), Ecosystem::Npm, &other, next.path())
                .await
                .unwrap(),
            "unknown key"
        );
        assert!(
            cache
                .restore(&owner(), Ecosystem::Npm, "../../etc", next.path())
                .await
                .is_err()
        );
        assert!(
            !cache
                .save(&owner(), Ecosystem::Go, &key, first.path())
                .await
                .unwrap(),
            "Go keeps nothing in the project"
        );
        let empty = project(&[("package-lock.json", "{}")]);
        assert!(
            !cache
                .save(&owner(), Ecosystem::Npm, &other, empty.path())
                .await
                .unwrap(),
            "nothing installed"
        );
    }

    #[tokio::test]
    async fn the_least_recently_used_snapshots_go_first() {
        let root = tempfile::tempdir().unwrap();
        let cache = DependencyCache::new(root.path());
        let keys = ["a".repeat(32), "b".repeat(32), "c".repeat(32)];
        for key in &keys {
            let dir = project(&[("vendor/lib.php", &"x".repeat(1000))]);
            assert!(
                cache
                    .save(&owner(), Ecosystem::Composer, key, dir.path())
                    .await
                    .unwrap()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Using the oldest makes it the newest.
        let dir = project(&[]);
        cache
            .restore(&owner(), Ecosystem::Composer, &keys[0], dir.path())
            .await
            .unwrap();

        let report = cache.cleanup(2000).await.unwrap();
        assert_eq!(report.removed.len(), 1);
        assert!(report.removed[0].ends_with(&format!("composer/{}", keys[1])));
        assert_eq!(report.remaining_bytes, 2000);
        assert_eq!(cache.cleanup(2000).await.unwrap().removed.len(), 0);
    }
}

mod choice {
    use std::collections::BTreeMap;

    use hostrix_contracts::model::ExecutionMode;

    use crate::choice::*;

    #[test]
    fn the_packages_the_server_lacks() {
        let listing = "ii \tffmpeg\t\nii \tlibvips42t64\tlibvips42 (= 8.16.1-1), other\n\
                       rc \tpandoc\t\n";
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let asked = names(&[
            "ffmpeg",
            "ffmpeg=7:7.1",
            "ffmpeg:amd64",
            "libvips42",
            "pandoc",
            "jq",
        ]);
        assert_eq!(not_in(listing, &asked), names(&["pandoc", "jq"]));
        assert_eq!(not_in("", &asked), asked);
    }
    use crate::{Runtime, RuntimeRequest, Version};

    fn request(runtime: Runtime, text: &str) -> RuntimeRequest {
        RuntimeRequest {
            runtime,
            requirement: text.parse().unwrap(),
            source: "test".into(),
        }
    }

    fn server(engine: bool, runtimes: &[(Runtime, &str)]) -> Capabilities {
        Capabilities {
            engine: engine.then(|| Engine {
                name: "podman".into(),
                version: Version::new(5, 4, 0),
            }),
            cgroups_v2: true,
            runtimes: runtimes
                .iter()
                .map(|(r, v)| (*r, v.parse().unwrap()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    #[test]
    fn native_when_the_runtimes_are_there_or_installable() {
        let requests = [
            request(Runtime::Node, ">=22"),
            request(Runtime::Python, "3.12"),
        ];
        let caps = server(
            true,
            &[(Runtime::Node, "22.12.0"), (Runtime::Python, "3.11.2")],
        );
        let decision = choose(&requests, &caps, None, false, |r| {
            (r.runtime == Runtime::Python).then_some(()).ok_or(None)
        })
        .unwrap();
        assert_eq!(decision.mode, ExecutionMode::Native);
        assert_eq!(
            decision.to_install.len(),
            1,
            "Python 3.11 does not fit 3.12"
        );
        assert_eq!(decision.to_install[0].runtime, Runtime::Python);
        assert!(
            decision
                .reasons
                .iter()
                .any(|r| r.contains("node 22.12.0 is on the server"))
        );
    }

    #[test]
    fn a_container_when_native_cannot_be() {
        let requests = [request(Runtime::Ruby, "3.4.1")];
        let decision = choose(&requests, &server(true, &[]), None, false, |_| Err(None)).unwrap();
        assert_eq!(decision.mode, ExecutionMode::Container);
        assert_eq!(
            decision.image.as_deref(),
            Some("docker.io/library/ruby:3.4.1")
        );
        assert!(
            decision
                .reasons
                .last()
                .unwrap()
                .contains("cannot install ruby 3.4.1")
        );

        let error = choose(&requests, &server(false, &[]), None, false, |_| Err(None)).unwrap_err();
        assert!(error.to_string().contains("no container engine"), "{error}");
    }

    #[test]
    fn a_dockerfile_needs_an_engine() {
        let decision = choose(&[], &server(true, &[]), None, true, |_| Ok(())).unwrap();
        assert_eq!(decision.mode, ExecutionMode::Container);
        assert_eq!(decision.image, None, "its own image");
        assert!(choose(&[], &server(false, &[]), None, true, |_| Ok(())).is_err());
    }

    #[test]
    fn the_mode_of_the_manifest_is_kept_when_possible() {
        let requests = [request(Runtime::Go, "stable")];
        let decision = choose(
            &requests,
            &server(true, &[]),
            Some(ExecutionMode::Container),
            false,
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(decision.mode, ExecutionMode::Container);
        assert_eq!(
            decision.image.as_deref(),
            Some("docker.io/library/golang:latest")
        );

        let error = choose(
            &requests,
            &server(true, &[]),
            Some(ExecutionMode::Native),
            false,
            |_| Err(None),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("cannot provide go stable"),
            "{error}"
        );
        let decision = choose(
            &requests,
            &server(false, &[]),
            Some(ExecutionMode::Native),
            false,
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(decision.mode, ExecutionMode::Native);
    }

    #[test]
    fn without_cgroups_the_limits_are_said_not_to_apply() {
        let mut caps = server(false, &[(Runtime::Rust, "1.100.1")]);
        caps.cgroups_v2 = false;
        let decision = choose(
            &[request(Runtime::Rust, ">=1.90")],
            &caps,
            None,
            false,
            |_| Err(None),
        )
        .unwrap();
        assert!(decision.reasons.iter().any(|r| r.contains("cgroups v2")));
    }

    #[test]
    fn images_and_versions() {
        assert_eq!(
            image_for(Runtime::Node, Some("22.12.0")).unwrap(),
            "docker.io/library/node:22.12.0-slim"
        );
        assert_eq!(
            image_for(Runtime::Node, None).unwrap(),
            "docker.io/library/node:slim"
        );
        assert_eq!(
            image_for(Runtime::Dotnet, Some("10.0")).unwrap(),
            "mcr.microsoft.com/dotnet/sdk:10.0"
        );
        assert_eq!(
            image_for(Runtime::Dotnet, Some("10")).unwrap(),
            "mcr.microsoft.com/dotnet/sdk:10.0"
        );
        assert_eq!(
            image_for(Runtime::Java, Some("21.0.5")).unwrap(),
            "docker.io/library/eclipse-temurin:21-jdk"
        );
        assert_eq!(
            image_for(Runtime::Deno, Some("2.5")).unwrap(),
            "docker.io/denoland/deno:latest"
        );
        // There is no `eclipse-temurin:jdk`.
        assert_eq!(
            image_for(Runtime::Java, None).unwrap(),
            "docker.io/library/eclipse-temurin:latest"
        );
        assert_eq!(image_for(Runtime::Facile, None), None);
        for (output, expected) in [
            ("Docker version 28.1.1, build 4eba377", "28.1.1"),
            ("podman version 5.4.0", "5.4.0"),
            ("v22.12.0", "22.12.0"),
            ("Python 3.12.3", "3.12.3"),
            ("go version go1.25.3 linux/amd64", "1.25.3"),
            (
                "ruby 3.4.1 (2024-12-25 revision 48d4efcb85) +PRISM [x86_64-linux]",
                "3.4.1",
            ),
            ("PHP 8.4.2 (cli) (built: Dec 17 2024)", "8.4.2"),
            ("openjdk version \"21.0.5\" 2024-10-15", "21.0.5"),
            ("openjdk version \"25.0.5.1\" 2026-11-17 LTS", "25.0.5"),
            ("javac 21.0.13.1", "21.0.13"),
            ("rustc 1.100.1 (abc 2026-11-01)", "1.100.1"),
            ("10.0.100", "10.0.100"),
        ] {
            assert_eq!(
                version_in(output).unwrap().to_string(),
                expected,
                "{output}"
            );
        }
        assert_eq!(version_in("command not found"), None);
    }

    #[tokio::test]
    async fn the_probes_answer() {
        let fixed = FixedProbe(server(true, &[]));
        assert!(fixed.capabilities().await.unwrap().engine.is_some());
        // The real server: whatever it has, the probe answers.
        let real = SystemProbe.capabilities().await.unwrap();
        if let Some(rust) = real.runtimes.get(&Runtime::Rust) {
            assert!(rust.major >= 1);
        }
    }
}
