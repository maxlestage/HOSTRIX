//! Projects of JavaScript whose tools do not run on a newer Node.js.
//!
//! Three of them stop most builds of an older project, and say little of it:
//!
//! - webpack before 4.47, and 5 before 5.61, asks OpenSSL for a digest that
//!   Node.js has no more from its version 17 (`ERR_OSSL_EVP_UNSUPPORTED`);
//! - node-sass is a program made for each version of Node.js, and has none for
//!   those that came after it;
//! - Next.js before 12 has such a webpack within, and 12 calls what Node.js 25
//!   took away (`SlowBuffer`).
//!
//! What the lock file holds says the last Node.js they run on: it is taken
//! when the project does not ask for one by itself.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use crate::Version;

/// Lock files are often larger than the others.
const MAX_LOCK: u64 = 32 * 1024 * 1024;

/// What builds with webpack: a project that has it for another reason is not
/// concerned.
const WEBPACK: &[&str] = &[
    "webpack",
    "react-scripts",
    "@vue/cli-service",
    "laravel-mix",
    "@symfony/webpack-encore",
    "@rails/webpacker",
    "@angular-devkit/build-angular",
    "nuxt",
    "gatsby",
    "vuepress",
];

fn read(dir: &Path, name: &str) -> HostrixResult<Option<String>> {
    let path = dir.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_LOCK => {
            Ok(String::from_utf8(std::fs::read(path)?).ok())
        }
        _ => Ok(None),
    }
}

/// The versions of `package` in a lock file of npm.
fn in_npm(lock: &Value, package: &str) -> Vec<Version> {
    // From npm 7 on, a flat list; before, one in the other.
    fn nested(dependencies: &Value, package: &str, found: &mut Vec<Version>) {
        for (name, about) in dependencies.as_object().into_iter().flatten() {
            if name == package {
                found.extend(version(about));
            }
            nested(&about["dependencies"], package, found);
        }
    }
    fn version(about: &Value) -> Option<Version> {
        if about["optional"] == true || about["peer"] == true {
            return None;
        }
        about["version"].as_str()?.parse().ok()
    }
    let end = format!("node_modules/{package}");
    let mut found: Vec<Version> = lock["packages"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(path, _)| **path == end || path.ends_with(&format!("/{end}")))
        .filter_map(|(_, about)| version(about))
        .collect();
    if found.is_empty() {
        nested(&lock["dependencies"], package, &mut found);
    }
    found
}

/// The versions of `package` in a `yarn.lock`: a line that names it with what
/// was asked, then its version.
fn in_yarn(lock: &str, package: &str) -> Vec<Version> {
    let mut found = Vec::new();
    let mut inside = false;
    for line in lock.lines() {
        if !line.starts_with([' ', '#']) {
            inside = line
                .trim_start_matches('"')
                .strip_prefix(package)
                .is_some_and(|rest| rest.starts_with('@'));
        } else if inside && let Some(version) = line.trim().strip_prefix("version") {
            let version = version.trim_matches([' ', ':', '"']);
            found.extend(version.parse::<Version>());
        }
    }
    found
}

/// The versions of `package` in a `pnpm-lock.yaml`: `/webpack/4.41.5:`,
/// `/webpack@5.1.0(…):` or `webpack@5.1.0:`.
fn in_pnpm(lock: &str, package: &str) -> Vec<Version> {
    lock.lines()
        .filter_map(|line| {
            let key = line.strip_prefix("  ")?;
            let key = key.trim_start_matches(['\'', '"']).trim_start_matches('/');
            let rest = key.strip_prefix(package)?.strip_prefix(['@', '/'])?;
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))?;
            rest[..end].parse().ok()
        })
        .collect()
}

/// The last Node.js that node-sass runs on, when it is an even one.
fn node_of_sass(sass: &Version) -> u64 {
    match (sass.major, sass.minor.unwrap_or(u64::MAX)) {
        (..=3, _) | (4, ..=8) => 8,
        (4, ..=11) => 10,
        (4, ..=13) => 12,
        (4 | 5, _) => 14,
        (6 | 7, _) => 16,
        (8, _) => 18,
        _ => 20,
    }
}

/// The last Node.js that the tools of the project in `dir` run on, and which
/// one says so; `None` when they run on any.
pub(crate) fn last_node(dir: &Path) -> HostrixResult<Option<(u64, String)>> {
    let Some(package) = read(dir, "package.json")? else {
        return Ok(None);
    };
    let package: Value = serde_json::from_str(&package).unwrap_or(Value::Null);
    let asks = |name: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|list| package[*list].get(name).is_some())
    };
    let npm = match read(dir, "package-lock.json")? {
        Some(text) => Some(("package-lock.json", text)),
        None => read(dir, "npm-shrinkwrap.json")?.map(|text| ("npm-shrinkwrap.json", text)),
    };
    let npm = npm.map(|(name, text)| {
        let lock: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        (name, lock)
    });
    let yarn = read(dir, "yarn.lock")?;
    let pnpm = read(dir, "pnpm-lock.yaml")?;
    let held = |name: &str| -> (&str, Vec<Version>) {
        if let Some((file, lock)) = &npm {
            (file, in_npm(lock, name))
        } else if let Some(lock) = &yarn {
            ("yarn.lock", in_yarn(lock, name))
        } else if let Some(lock) = &pnpm {
            ("pnpm-lock.yaml", in_pnpm(lock, name))
        } else {
            ("", Vec::new())
        }
    };

    let mut found: Option<(u64, String)> = None;
    let mut say = |node: u64, why: String| {
        if found.as_ref().is_none_or(|(last, _)| node < *last) {
            found = Some((node, why));
        }
    };
    let (file, sass) = held("node-sass");
    for version in &sass {
        say(
            node_of_sass(version),
            format!("node-sass {version} in {file}"),
        );
    }
    if file.is_empty()
        && let Some(asked) = package
            .pointer("/devDependencies/node-sass")
            .or_else(|| package.pointer("/dependencies/node-sass"))
            .and_then(Value::as_str)
        && let Ok(asked) = asked.trim_start_matches(['^', '~']).parse::<Version>()
    {
        // The last of its major version is installed.
        let last = Version {
            minor: None,
            ..asked
        };
        say(node_of_sass(&last), "node-sass in package.json".to_owned());
    }
    if !asks("vite") && WEBPACK.iter().any(|name| asks(name)) {
        let (file, webpack) = held("webpack");
        // With several, the older ones are there for something else.
        if let Some(version) = webpack.iter().max() {
            let minor = version.minor.unwrap_or(u64::MAX);
            if version.major < 4
                || (version.major == 4 && minor < 47)
                || (version.major == 5 && minor < 61)
            {
                say(16, format!("webpack {version} in {file}"));
            }
        }
    }
    if asks("next") {
        let (file, next) = held("next");
        if let Some(version) = next.iter().max().filter(|v| v.major < 13) {
            let node = if version.major < 12 { 16 } else { 24 };
            say(node, format!("next {version} in {file}"));
        }
    }
    // The npm of the ones before cannot read this lock file.
    if let (Some((last, _)), Some((_, lock))) = (&mut found, &npm)
        && lock["lockfileVersion"].as_u64() >= Some(3)
    {
        *last = (*last).max(16);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(files: &[(&str, &str)]) -> Option<(u64, String)> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        last_node(dir.path()).unwrap()
    }

    const ASKED: (&str, &str) = (
        "package.json",
        r#"{"devDependencies":{"webpack":"^4.41.5","node-sass":"^4.13.1"}}"#,
    );

    #[test]
    fn the_lock_file_says_the_last_node() {
        let said = |node: u64, why: &str| Some((node, why.to_owned()));
        let old = r#"{"lockfileVersion":1,"dependencies":{
            "webpack":{"version":"4.41.5","dependencies":{"node-sass":{"version":"4.12.0"}}}}}"#;
        assert_eq!(
            last(&[ASKED, ("package-lock.json", old)]),
            said(12, "node-sass 4.12.0 in package-lock.json")
        );
        let flat =
            r#"{"lockfileVersion":2,"packages":{"node_modules/webpack":{"version":"5.60.0"}}}"#;
        assert_eq!(
            last(&[ASKED, ("package-lock.json", flat)]),
            said(16, "webpack 5.60.0 in package-lock.json")
        );
        let yarn = "node-sass@^4.13.1:\n  version \"4.14.1\"\n  resolved \"x\"\n\nwebpack-cli@^3:\n  version \"3.3.0\"\n";
        assert_eq!(
            last(&[ASKED, ("yarn.lock", yarn)]),
            said(14, "node-sass 4.14.1 in yarn.lock")
        );
        for pnpm in [
            "packages:\n\n  /webpack/4.46.0:\n    resolution: {}\n",
            "packages:\n\n  /webpack/4.46.0_webpack-cli@3.3.12:\n",
            "packages:\n\n  webpack@4.46.0:\n",
            "packages:\n\n  /webpack@4.46.0(webpack-cli@3.3.12):\n",
        ] {
            assert_eq!(
                last(&[ASKED, ("pnpm-lock.yaml", pnpm)]),
                said(16, "webpack 4.46.0 in pnpm-lock.yaml"),
                "{pnpm}"
            );
        }
        let next = (
            "package.json",
            r#"{"dependencies":{"next":"^12.1.0","react":"18"}}"#,
        );
        for (version, node) in [("11.1.4", 16), ("12.3.7", 24)] {
            let lock = format!("next@^12.1.0:\n  version \"{version}\"\n");
            assert_eq!(
                last(&[next, ("yarn.lock", &lock)]),
                said(node, &format!("next {version} in yarn.lock"))
            );
        }
        // Without one, the last of what is asked is installed.
        assert_eq!(last(&[ASKED]), said(14, "node-sass in package.json"));
    }

    #[test]
    fn the_others_run_on_any() {
        let lock = |webpack: &str| {
            format!(
                r#"{{"lockfileVersion":3,"packages":{{"node_modules/webpack":{{"version":"{webpack}"}}}}}}"#
            )
        };
        let asks = |name: &str| format!(r#"{{"devDependencies":{{"{name}":"*"}}}}"#);
        for (package, webpack) in [
            (asks("webpack"), "4.47.0"),
            (asks("webpack"), "5.61.0"),
            (
                asks("webpack"),
                r#"5.90.0"},"node_modules/a/node_modules/webpack":{"version":"4.46.0"#,
            ),
            // There for something else.
            (asks("@storybook/react"), "4.46.0"),
            (
                r#"{"devDependencies":{"vite":"*","webpack":"*"}}"#.to_owned(),
                "4.46.0",
            ),
        ] {
            let lock = lock(webpack);
            assert_eq!(
                last(&[("package.json", &package), ("package-lock.json", &lock)]),
                None,
                "{package} {webpack}"
            );
        }
        assert_eq!(last(&[]), None);
        // A lock file of npm 7 is not read by the npm of Node.js 14.
        let sass =
            r#"{"lockfileVersion":3,"packages":{"node_modules/node-sass":{"version":"4.14.1"}}}"#;
        let (node, _) = last(&[ASKED, ("package-lock.json", sass)]).unwrap();
        assert_eq!(node, 16);
    }
}
