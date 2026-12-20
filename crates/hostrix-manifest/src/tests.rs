use super::*;

const FULL: &str = r#"
[app]
stack = "rust"
mode = "native"
root = "services/api"

[build]
command = "cargo build --release --locked"
output = "target/release/api"
memory_mib = 4096
timeout_secs = 1800
env = { RUSTFLAGS = "-C target-cpu=native" }

[run]
command = "./target/release/api --port $PORT"
port = 8080
instances = 2
memory_mib = 512
cpu_millis = 500

[health]
path = "/health"
interval_secs = 10
timeout_secs = 3
grace_secs = 30

[deploy]
branch = "release/2.0"
auto = true

[env]
RUST_LOG = "info"
"#;

fn problems_of(text: &str) -> String {
    Manifest::parse(text).unwrap_err().to_string()
}

#[test]
fn a_complete_manifest_is_read() {
    let manifest = Manifest::parse(FULL).unwrap();
    assert_eq!(manifest.app.stack, Some(Stack::Rust));
    assert_eq!(manifest.app.mode, Some(ExecutionMode::Native));
    assert_eq!(manifest.app.root.as_deref(), Some("services/api"));
    assert_eq!(
        manifest.build.command.as_deref(),
        Some("cargo build --release --locked")
    );
    assert_eq!(manifest.build.env["RUSTFLAGS"], "-C target-cpu=native");
    assert_eq!(manifest.run.port, Some(8080));
    assert_eq!(manifest.run.instances, Some(2));
    assert_eq!(manifest.health.path.as_deref(), Some("/health"));
    assert_eq!(manifest.deploy.branch.as_deref(), Some("release/2.0"));
    assert_eq!(manifest.deploy.auto, Some(true));
    assert_eq!(manifest.env["RUST_LOG"], "info");
}

#[test]
fn everything_is_optional() {
    assert_eq!(Manifest::parse("").unwrap(), Manifest::default());
    let manifest = Manifest::parse("[run]\nport = 3000\n").unwrap();
    assert_eq!(manifest.run.port, Some(3000));
    assert_eq!(manifest.build, BuildSection::default());
}

#[test]
fn a_typo_is_an_error_that_says_where() {
    let text = problems_of("[run]\nport = 3000\ncomand = \"x\"\n");
    assert!(text.contains("comand"), "{text}");
    assert!(text.contains("line 3") || text.contains("3 |"), "{text}");
    let text = problems_of("[biuld]\ncommand = \"x\"\n");
    assert!(text.contains("biuld"), "{text}");
    let text = problems_of("[app]\nstack = \"cobol\"\n");
    assert!(text.contains("cobol"), "{text}");
    let text = problems_of("[run]\nport = 70000\n");
    assert!(text.contains("port") || text.contains("70000"), "{text}");
}

#[test]
fn every_problem_is_reported_at_once() {
    let text = problems_of(
        r#"
[app]
root = "../outside"
[build]
command = "   "
output = "/abs"
memory_mib = 1
[run]
port = 80
instances = 0
[health]
path = "health"
interval_secs = 2
timeout_secs = 5
[deploy]
branch = "bad..name"
[env]
PORT = "1"
HOSTRIX_TOKEN = "x"
"1BAD" = "x"
"#,
    );
    for expected in [
        "app.root",
        "build.command is empty",
        "build.output",
        "build.memory_mib",
        "run.port (80)",
        "run.instances (0)",
        "health.path",
        "health.timeout_secs (5)",
        "deploy.branch",
        "env.PORT is set by HOSTRIX",
        "env.HOSTRIX_TOKEN is set by HOSTRIX",
        "env.1BAD is not a valid variable name",
    ] {
        assert!(text.contains(expected), "{expected} missing in:\n{text}");
    }
}

#[test]
fn the_file_is_read_from_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        Manifest::read(dir.path()).unwrap(),
        None,
        "no file, no manifest"
    );

    std::fs::write(dir.path().join(FILE_NAME), FULL).unwrap();
    let manifest = Manifest::read(dir.path()).unwrap().unwrap();
    assert_eq!(manifest.run.port, Some(8080));

    std::fs::write(dir.path().join(FILE_NAME), [0xff, 0xfe]).unwrap();
    assert!(Manifest::read(dir.path()).is_err(), "not UTF-8");

    std::fs::write(dir.path().join(FILE_NAME), "#".repeat(MAX_BYTES + 1)).unwrap();
    let error = Manifest::read(dir.path()).unwrap_err().to_string();
    assert!(error.contains("larger"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("secret.toml"), "[run]\nport = 9000\n").unwrap();
    std::os::unix::fs::symlink(
        elsewhere.path().join("secret.toml"),
        dir.path().join(FILE_NAME),
    )
    .unwrap();
    let error = Manifest::read(dir.path()).unwrap_err().to_string();
    assert!(error.contains("plain file"), "{error}");
}

#[test]
fn a_manifest_round_trips() {
    let manifest = Manifest::parse(FULL).unwrap();
    let text = toml::to_string(&manifest).unwrap();
    assert_eq!(Manifest::parse(&text).unwrap(), manifest);
}
