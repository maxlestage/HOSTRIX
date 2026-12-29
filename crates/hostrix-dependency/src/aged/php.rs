//! PHP projects whose packages refuse a newer PHP.
//!
//! Composer checks what each package of `composer.lock` asks of PHP before it
//! installs any. A framework says less than it means: an older Laravel accepts
//! any PHP 8, and fills the log on those it does not know.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use serde_json::Value;

use super::read;
use super::table::Line;
use crate::{Requirement, Version};

/// The last PHP that each major version of Laravel was made for.
const LARAVEL: &[(u64, Line)] = &[
    (5, (7, 4)),
    (6, (8, 0)),
    (7, (8, 0)),
    (8, (8, 1)),
    (9, (8, 2)),
    (10, (8, 3)),
    (11, (8, 4)),
];
/// Those that are asked about. After the last, any is accepted.
const VERSIONS: &[(u64, std::ops::RangeInclusive<u64>)] = &[(8, 0..=9), (7, 0..=4)];

fn accepts(asked: &Requirement, (major, minor): Line) -> bool {
    asked.matches(&Version::new(major, minor, 99))
}

/// The last PHP that the packages of the project in `dir` accept, and which one
/// says so; `None` when they accept any.
pub(super) fn last_php(dir: &Path) -> HostrixResult<Option<(Line, String)>> {
    let Some(lock) = read(dir, "composer.lock")? else {
        return Ok(None);
    };
    let lock: Value = serde_json::from_str(&lock).unwrap_or_default();
    let mut asked: Vec<Requirement> = Vec::new();
    let mut made_for = None;
    let mut found: Option<(Line, String)> = None;
    for package in lock["packages"].as_array().into_iter().flatten() {
        let (Some(name), Some(version)) = (package["name"].as_str(), package["version"].as_str())
        else {
            continue;
        };
        let why = || format!("{name} {version} in composer.lock");
        if name == "laravel/framework" {
            let major = version.trim_start_matches('v').split('.').next();
            made_for = LARAVEL
                .iter()
                .find(|(known, _)| major == Some(&known.to_string()))
                .map(|(_, last)| (*last, why()));
        }
        let Some(php) = package["require"]["php"]
            .as_str()
            .and_then(|php| php.parse::<Requirement>().ok())
        else {
            continue;
        };
        let last = VERSIONS
            .iter()
            .flat_map(|(major, minors)| minors.clone().rev().map(|minor| (*major, minor)))
            .find(|line| accepts(&php, *line))
            .filter(|last| *last != (8, 9));
        if let Some(last) = last
            && found.as_ref().is_none_or(|(known, _)| last < *known)
        {
            found = Some((last, why()));
        }
        asked.push(php);
    }
    // Composer has the last word: it installs nothing that refuses this PHP.
    if let Some((last, why)) = made_for
        && found.as_ref().is_none_or(|(known, _)| last < *known)
        && asked.iter().all(|php| accepts(php, last))
    {
        found = Some((last, why));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(packages: &[(&str, &str, &str)]) -> Option<(Line, String)> {
        let dir = tempfile::tempdir().unwrap();
        let packages: Vec<Value> = packages
            .iter()
            .map(|(name, version, php)| {
                serde_json::json!({ "name": name, "version": version, "require": { "php": php } })
            })
            .collect();
        let lock = serde_json::json!({ "packages": packages }).to_string();
        std::fs::write(dir.path().join("composer.lock"), lock).unwrap();
        last_php(dir.path()).unwrap()
    }

    #[test]
    fn the_first_that_refuses_says_the_php() {
        let said = |php: Line, why: &str| Some((php, format!("{why} in composer.lock")));
        let monolog = ("monolog/monolog", "2.9.1", ">=7.2");
        for (package, php) in [
            (("laravel/framework", "v8.83.27", "^7.3|^8.0"), (8, 1)),
            (("laravel/framework", "v5.8.38", "^7.1.3"), (7, 4)),
            (
                ("laminas/laminas-code", "4.8.0", "~8.1.0 || ~8.2.0"),
                (8, 2),
            ),
            (("lcobucci/jwt", "3.4.6", "^5.6 || ^7.0"), (7, 4)),
            (("a/b", "1.0.0", ">=7.4 <8.4"), (8, 3)),
        ] {
            let why = format!("{} {}", package.0, package.1);
            assert_eq!(last(&[monolog, package]), said(php, &why), "{package:?}");
        }
        assert_eq!(
            last(&[monolog, ("laravel/framework", "v12.4.0", "^8.2")]),
            None
        );
        // One of the others wants a newer one.
        assert_eq!(
            last(&[
                ("laravel/framework", "v8.83.27", "^7.3|^8.0"),
                ("a/b", "1.0.0", ">=8.2")
            ]),
            None
        );
        assert_eq!(last(&[]), None);
    }
}
