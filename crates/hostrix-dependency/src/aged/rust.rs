//! Rust projects whose locked packages are refused by a newer compiler.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;

use super::read;
use super::table::{Line, Numbers};

/// From Rust 1.80, `time` before 0.3.35 is refused (`type annotations needed
/// for Box<_>`), and many have it without asking for it.
const TIME: ([u64; 2], &str, &str) = ([0, 3], "0.3.17", "0.3.35");

/// The last Rust that compiles what `Cargo.lock` holds, and what says so.
pub(super) fn last_rust(dir: &Path) -> HostrixResult<Option<(Line, String)>> {
    let lock = read(dir, "Cargo.lock")?.unwrap_or_default();
    let (line, first, fixed) = TIME;
    let old = lock
        .split("[[package]]")
        .filter(|package| package.contains("\nname = \"time\"\n"))
        .filter_map(|package| package.split("\nversion = \"").nth(1)?.split('"').next())
        .find(|version| {
            Numbers::read(version).is_some_and(|version| {
                version.0.starts_with(&line)
                    && Some(&version) >= Numbers::read(first).as_ref()
                    && Some(&version) < Numbers::read(fixed).as_ref()
            })
        });
    Ok(old.map(|version| ((1, 79), format!("time {version} in Cargo.lock"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_time_says_the_last_rust() {
        for (version, old) in [
            ("0.3.20", true),
            ("0.3.34", true),
            ("0.3.35", false),
            ("0.3.9", false),
            ("0.1.45", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let lock = format!(
                "version = 3\n\n[[package]]\nname = \"serde\"\nversion = \"0.3.20\"\n\n\
                 [[package]]\nname = \"time\"\nversion = \"{version}\"\n"
            );
            std::fs::write(dir.path().join("Cargo.lock"), lock).unwrap();
            let last = last_rust(dir.path()).unwrap();
            assert_eq!(
                last.map(|(rust, _)| rust),
                old.then_some((1, 79)),
                "{version}"
            );
        }
    }
}
