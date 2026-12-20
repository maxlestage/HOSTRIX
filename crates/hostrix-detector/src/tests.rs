use std::path::Path;

use hostrix_core::model::Stack;

use super::*;

/// Writes `files` (path, content) under a new temporary project directory
/// named `name`.
fn project(name: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(name);
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    (tmp, dir)
}

fn rust(dir: &Path) -> Finding {
    rust::detect(dir).unwrap().unwrap()
}

const MAIN: &str = "fn main() {}\n";

#[test]
fn a_single_binary_is_launched() {
    let (_tmp, dir) = project(
        "shop",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2024\"\nrust-version = \"1.90\"\n\n[dependencies]\naxum = \"0.8\"\ntokio = \"1\"\n",
            ),
            ("Cargo.lock", ""),
            ("src/main.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.detection.stack, Stack::Rust);
    assert_eq!(found.detection.framework.as_deref(), Some("axum"));
    assert_eq!(found.detection.confidence, 95);
    assert_eq!(
        found.hints.build.as_deref(),
        Some("cargo build --release --locked --bin shop")
    );
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/shop"));
    assert_eq!(found.hints.output.as_deref(), Some("target/release/shop"));
    assert_eq!(found.hints.runtime_version.as_deref(), Some("1.90"));
    let reasons = found.detection.reasons.join(" | ");
    for expected in [
        "Cargo.toml",
        "binary `shop`: the only binary",
        "Cargo.lock",
        "depends on axum",
    ] {
        assert!(reasons.contains(expected), "{expected} in {reasons}");
    }
}

#[test]
fn a_workspace_member_is_found_and_built_alone() {
    let (_tmp, dir) = project(
        "platform",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/*\", \"apps/web\"]\nexclude = [\"crates/old\"]\nresolver = \"3\"\n",
            ),
            ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
            ("crates/core/src/lib.rs", ""),
            ("crates/old/Cargo.toml", "[package]\nname = \"old\"\n"),
            ("crates/old/src/main.rs", MAIN),
            (
                "apps/web/Cargo.toml",
                "[package]\nname = \"web\"\n[dependencies]\nhttp = { package = \"actix-web\", version = \"4\" }\n",
            ),
            ("apps/web/src/main.rs", MAIN),
            (
                "rust-toolchain.toml",
                "[toolchain]\nchannel = \"1.100.1\"\n",
            ),
        ],
    );
    let found = rust(&dir);
    assert_eq!(
        found.hints.build.as_deref(),
        Some("cargo build --release -p web --bin web")
    );
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/web"));
    assert_eq!(
        found.detection.framework.as_deref(),
        Some("actix-web"),
        "renamed crates count"
    );
    assert_eq!(found.hints.runtime_version.as_deref(), Some("1.100.1"));
    assert!(
        found
            .detection
            .reasons
            .iter()
            .any(|r| r == "a workspace of 2 members")
    );
}

#[test]
fn several_binaries_need_a_choice() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"tools\"\n"),
        ("src/bin/server.rs", MAIN),
        ("src/bin/worker/main.rs", MAIN),
    ];
    let (_tmp, dir) = project("tools", &files);
    let found = rust(&dir);
    assert_eq!(found.hints.run, None);
    assert_eq!(found.detection.confidence, 50);
    let reasons = found.detection.reasons.join(" | ");
    assert!(reasons.contains("`server`, `worker`"), "{reasons}");

    // default-run decides.
    let (_tmp, dir) = project(
        "tools",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"tools\"\ndefault-run = \"worker\"\n",
            ),
            files[1],
            files[2],
        ],
    );
    assert_eq!(
        rust(&dir).hints.run.as_deref(),
        Some("./target/release/worker")
    );

    // So does the metadata of HOSTRIX, over default-run.
    let (_tmp, dir) = project(
        "tools",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"tools\"\ndefault-run = \"worker\"\n[package.metadata.hostrix]\nbin = \"server\"\n",
            ),
            files[1],
            files[2],
        ],
    );
    assert_eq!(
        rust(&dir).hints.run.as_deref(),
        Some("./target/release/server")
    );
}

#[test]
fn the_binary_named_like_the_package_or_directory_wins() {
    let (_tmp, dir) = project(
        "api",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"api\"\n[[bin]]\nname = \"migrate\"\npath = \"src/migrate.rs\"\n",
            ),
            ("src/main.rs", MAIN),
            ("src/migrate.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/api"));
    assert_eq!(found.detection.confidence, 75);

    let (_tmp, dir) = project(
        "gateway",
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"gateway\", \"cli\"]\n",
            ),
            ("gateway/Cargo.toml", "[package]\nname = \"gateway\"\n"),
            ("gateway/src/main.rs", MAIN),
            ("cli/Cargo.toml", "[package]\nname = \"cli\"\n"),
            ("cli/src/main.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.hints.run.as_deref(), Some("./target/release/gateway"));
    assert_eq!(found.detection.confidence, 70);
}

#[test]
fn a_library_has_nothing_to_run() {
    let (_tmp, dir) = project(
        "lib",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"lib\"\nautobins = false\n",
            ),
            ("src/lib.rs", ""),
            ("src/main.rs", MAIN),
        ],
    );
    let found = rust(&dir);
    assert_eq!(found.hints, Hints::default());
    assert_eq!(found.detection.confidence, 30);
    assert!(
        found
            .detection
            .reasons
            .iter()
            .any(|r| r.contains("library"))
    );
}

#[test]
fn other_projects_are_not_rust() {
    let (_tmp, dir) = project("site", &[("package.json", "{}")]);
    assert!(rust::detect(&dir).unwrap().is_none());
    assert!(RustDetector.detect(&dir).unwrap().is_none());

    let (_tmp, dir) = project("broken", &[("Cargo.toml", "[package\nname = ")]);
    let found = rust(&dir);
    assert_eq!(found.detection.confidence, 40);
    assert!(found.detection.reasons[1].starts_with("Cargo.toml cannot be read"));
    assert_eq!(
        RustDetector.detect(&dir).unwrap().unwrap().stack,
        Stack::Rust,
        "through the port of the core"
    );
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let (_tmp, dir) = project("linked", &[]);
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(
        elsewhere.path().join("Cargo.toml"),
        "[package]\nname = \"x\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join("Cargo.toml"), dir.join("Cargo.toml"))
        .unwrap();
    assert!(rust::detect(&dir).unwrap().is_none());
}
