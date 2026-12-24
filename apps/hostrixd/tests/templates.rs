//! `hostrixd --template`: the templates listed, one written into a folder,
//! never over what is there.

#![allow(clippy::unwrap_used)]

use std::process::Command;

fn hostrixd(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_hostrixd"))
        .args(args)
        .env_remove("HOSTRIX_CONFIG")
        .output()
        .unwrap()
}

#[test]
fn a_template_is_listed_then_written() {
    let listed = hostrixd(&["--template", "list"]);
    assert!(listed.status.success());
    let text = String::from_utf8_lossy(&listed.stdout);
    for name in [
        "rust-api",
        "node-api",
        "python-api",
        "go-api",
        "php-site",
        "static-site",
        "rythme-app",
        "rust-function",
    ] {
        assert!(text.contains(name), "{name}: {text}");
    }

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("site");
    let folder = folder.to_str().unwrap();
    let written = hostrixd(&["--template", "static-site", folder]);
    assert!(written.status.success(), "{written:?}");
    assert!(dir.path().join("site/index.html").is_file());
    let again = hostrixd(&["--template", "static-site", folder]);
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("already there"));
    let unknown = hostrixd(&["--template", "cobol", folder]);
    assert_eq!(unknown.status.code(), Some(1));
}
