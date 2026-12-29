//! Python projects whose packages have nothing for a newer Python.
//!
//! A package written in C or in Rust brings programs made for each version of
//! Python. Pinned at a version from before, it has none for a newer one, and
//! is compiled by the server: that takes long, and mostly fails. The table of
//! `tools/pins.py` says from which version each of the usual ones goes with
//! each Python.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;
use toml::Value;

use super::read;
use super::table::{Line, Numbers, Pin, last_of, newest};

const TABLE: &str = include_str!("python.txt");

/// `PyYAML`, `pyyaml` and `ruamel.yaml_clib` are written in many ways.
fn named(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace(['_', '.'], "-")
}

/// What a line of `requirements.txt` pins: `numpy==1.24.0`, `pandas~=1.5.0`,
/// `scipy<1.11`.
fn pin(line: &str) -> Option<Pin> {
    // For some of the versions of Python only: it says itself which.
    if line.contains("python_version") || line.contains("python_full_version") {
        return None;
    }
    let line = line.split([';', '#']).next()?;
    let line = line.split(" --").next()?.trim();
    let end = line.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))?;
    let (name, rest) = line.split_at(end);
    let mut package = named(name);
    let mut rest = rest.trim_start();
    if let Some(extras) = rest.strip_prefix('[') {
        let (extras, after) = extras.split_once(']')?;
        if package == "psycopg" && extras.split(',').any(|extra| extra.trim() == "binary") {
            package = "psycopg-binary".to_owned();
        }
        rest = after;
    }
    let mut found: Option<Pin> = None;
    for part in rest.trim().trim_matches(['(', ')']).split(',') {
        let part = part.trim();
        let (version, refused) = if let Some(exact) = part.strip_prefix("==") {
            let exact = exact.trim_start_matches('=').trim();
            match exact.strip_suffix(".*") {
                Some(any) => (next(any, 0)?, true),
                None => (Numbers::read(exact)?, false),
            }
        } else if let Some(near) = part.strip_prefix("~=") {
            (next(near, 1)?, true)
        } else if let Some(last) = part.strip_prefix("<=") {
            (Numbers::read(last.trim())?, false)
        } else if let Some(over) = part.strip_prefix('<') {
            (Numbers::read(over.trim())?, true)
        } else {
            continue;
        };
        if found.as_ref().is_none_or(|pin| version < pin.version) {
            found = Some(Pin {
                package: package.clone(),
                version,
                refused,
                said: format!("{} {part}", name.trim()),
            });
        }
    }
    found
}

/// The first version after all those that begin as `text`, without its last
/// `but` numbers: after `1.24` comes `1.25`.
fn next(text: &str, but: usize) -> Option<Numbers> {
    let mut numbers: Vec<u64> = text
        .trim()
        .split('.')
        .map_while(|part| part.parse().ok())
        .collect();
    numbers.truncate(numbers.len().checked_sub(but)?);
    *numbers.last_mut()? += 1;
    Some(Numbers(numbers))
}

/// What the files of the project in `dir` pin, and which file it is.
fn pins(dir: &Path) -> HostrixResult<Vec<(Pin, &'static str)>> {
    let mut found = Vec::new();
    // What is installed to the letter.
    for file in ["uv.lock", "poetry.lock", "pdm.lock"] {
        let Some(lock) = read(dir, file)?.and_then(|text| text.parse::<toml::Table>().ok()) else {
            continue;
        };
        let packages = lock.get("package").and_then(Value::as_array);
        for package in packages.into_iter().flatten() {
            let said = |key: &str| package.get(key).and_then(Value::as_str);
            if let (Some(name), Some(version)) = (said("name"), said("version")) {
                found.extend(locked(name, version).map(|pin| (pin, file)));
            }
        }
        return Ok(found);
    }
    if let Some(text) = read(dir, "Pipfile.lock")? {
        let lock: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        for (name, about) in lock["default"].as_object().into_iter().flatten() {
            let version = about["version"].as_str().unwrap_or_default();
            let version = version.trim_start_matches('=');
            found.extend(locked(name, version).map(|pin| (pin, "Pipfile.lock")));
        }
        return Ok(found);
    }
    if let Some(text) = read(dir, "requirements.txt")? {
        for line in text.lines() {
            // Those of another file beside.
            let other = line
                .trim()
                .strip_prefix("-r")
                .or_else(|| line.trim().strip_prefix("--requirement"))
                .map(|name| name.trim_start_matches('=').trim())
                .filter(|name| !name.starts_with('/') && !name.contains(".."));
            if let Some(other) = other {
                let text = read(dir, other)?.unwrap_or_default();
                found.extend(
                    text.lines()
                        .filter_map(pin)
                        .map(|p| (p, "requirements.txt")),
                );
            } else {
                found.extend(pin(line).map(|pin| (pin, "requirements.txt")));
            }
        }
    }
    if let Some(project) =
        read(dir, "pyproject.toml")?.and_then(|text| text.parse::<toml::Table>().ok())
    {
        let asked = project
            .get("project")
            .and_then(|project| project.get("dependencies"))
            .and_then(Value::as_array);
        for line in asked.into_iter().flatten().filter_map(Value::as_str) {
            found.extend(pin(line).map(|pin| (pin, "pyproject.toml")));
        }
    }
    Ok(found)
}

fn locked(name: &str, version: &str) -> Option<Pin> {
    Some(Pin {
        package: named(name),
        version: Numbers::read(version)?,
        refused: false,
        said: format!("{name} {version}"),
    })
}

/// The last Python 3 that all the packages of the project in `dir` go with,
/// and which one says so; `None` when they go with any.
pub(super) fn last_python(dir: &Path) -> HostrixResult<Option<(Line, String)>> {
    let mut each: Vec<(String, Line, String)> = Vec::new();
    for (pin, file) in pins(dir)? {
        let Some(last) = last_of(TABLE, &pin) else {
            continue;
        };
        // A lock file has several versions of one, each for some Pythons.
        match each.iter_mut().find(|(name, ..)| *name == pin.package) {
            Some(known) if known.1 >= last => {}
            Some(known) => *known = (pin.package, last, format!("{} in {file}", pin.said)),
            None => each.push((pin.package, last, format!("{} in {file}", pin.said))),
        }
    }
    Ok(each
        .into_iter()
        .min_by_key(|(_, last, _)| *last)
        .filter(|(_, last, _)| Some(*last) < newest(TABLE))
        .map(|(_, last, why)| (last, why)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(files: &[(&str, &str)]) -> Option<(Line, String)> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        last_python(dir.path()).unwrap()
    }

    #[test]
    fn a_line_says_the_highest_version_it_accepts() {
        for (line, python) in [
            ("numpy==1.24.0", 11),
            ("numpy==1.26.4 --hash=sha256:ab", 12),
            ("numpy>=1.21,<2  # not yet", 12),
            ("numpy <2.1", 12),
            ("numpy<=2.1", 13),
            ("NumPy~=1.24.1", 11),
            ("numpy~=1.24", 12),
            ("numpy==1.24.*", 11),
            // Too old for all of them.
            ("numpy==1.10", 8),
            ("psycopg[binary,pool]==3.1.8", 11),
            // A newer major version came first without it.
            ("pydantic==1.10.20", 13),
            ("pydantic==2.1.0", 11),
            ("pydantic<2", 14),
            ("Django==4.2.11", 12),
            ("opencv_python==4.8.0.76", newest(TABLE).unwrap().1),
        ] {
            let pin = pin(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(last_of(TABLE, &pin), Some((3, python)), "{line}");
        }
        for line in [
            "numpy",
            "numpy>=1.24",
            "numpy==1.24.0; python_version < '3.12'",
            "-e .",
            "",
            "# numpy==1.24.0",
            "numpy @ https://example.com/numpy.whl",
        ] {
            assert_eq!(pin(line), None, "{line}");
        }
    }

    #[test]
    fn the_first_that_stops_says_the_python() {
        let said = |python: u64, why: &str| Some(((3, python), why.to_owned()));
        let asked = "-r base.txt\nflask==2.0.1\npandas==1.5.3\n";
        assert_eq!(
            last(&[("requirements.txt", asked), ("base.txt", "numpy==1.21.6\n")]),
            said(10, "numpy ==1.21.6 in requirements.txt")
        );
        // A lock file says more, with one version for some Pythons only.
        let lock = "[[package]]\nname = \"numpy\"\nversion = \"1.21.6\"\n\
                    [[package]]\nname = \"numpy\"\nversion = \"1.26.4\"\n\
                    [[package]]\nname = \"flask\"\nversion = \"3.0.0\"\n";
        for file in ["poetry.lock", "uv.lock"] {
            assert_eq!(
                last(&[("requirements.txt", asked), (file, lock)]),
                said(12, &format!("numpy 1.26.4 in {file}"))
            );
        }
        let pipenv = r#"{"default":{"lxml":{"version":"==4.9.2"}}}"#;
        assert_eq!(
            last(&[("Pipfile.lock", pipenv)]),
            said(11, "lxml 4.9.2 in Pipfile.lock")
        );
        let project = "[project]\ndependencies = [\"scipy<1.11\", \"rich\"]\n";
        assert_eq!(
            last(&[("pyproject.toml", project)]),
            said(11, "scipy <1.11 in pyproject.toml")
        );
        assert_eq!(last(&[("requirements.txt", "flask\nnumpy\n")]), None);
        assert_eq!(
            last(&[("requirements.txt", "opencv-python==4.9.0.80")]),
            None
        );
        assert_eq!(last(&[]), None);
    }
}
