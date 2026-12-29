//! Projects that were made some years ago, and ask for no version: what they
//! are built with does not run on the newest one, and says little of it. What
//! their files pin says the last version that goes with it.

pub(crate) mod java;
mod node;
mod php;
mod python;
mod ruby;
mod rust;
mod table;

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;

use crate::{Requirement, Runtime, Version};

/// Lock files are often larger than the others.
const MAX_LOCK: u64 = 32 * 1024 * 1024;

fn read(dir: &Path, name: &str) -> HostrixResult<Option<String>> {
    let path = dir.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_LOCK => {
            Ok(String::from_utf8(std::fs::read(path)?).ok())
        }
        _ => Ok(None),
    }
}

/// The version of `runtime` that the project in `dir` is given in place of the
/// newest that `asked` accepts, and what says so. `asked` is `None` when the
/// project asks for nothing.
pub(crate) fn last(
    dir: &Path,
    runtime: Runtime,
    asked: Option<&Requirement>,
) -> HostrixResult<Option<(Requirement, String)>> {
    let open = asked.is_none_or(|asked| {
        asked.channel().is_none()
            && match asked.line() {
                None => true,
                // Any Python 3 (`^3.8`), any PHP 8. A Node.js is all of `22`.
                Some(line) => runtime != Runtime::Node && line.minor.is_none(),
            }
    });
    if !open {
        return Ok(None);
    }
    let found = match runtime {
        Runtime::Node => {
            of_node(dir)?.map(|(node, why)| (node.to_string(), Version::new(node, 99, 0), why))
        }
        Runtime::Python | Runtime::Ruby | Runtime::Php | Runtime::Rust => match runtime {
            Runtime::Python => python::last_python(dir)?,
            Runtime::Ruby => ruby::last_ruby(dir)?,
            Runtime::Rust => rust::last_rust(dir)?,
            _ => php::last_php(dir)?,
        }
        .map(|((major, minor), why)| {
            let version = Version::new(major, minor, 99);
            (format!("{major}.{minor}"), version, why)
        }),
        _ => None,
    };
    let Some((last, version, why)) = found else {
        return Ok(None);
    };
    if asked.is_some_and(|asked| !asked.matches(&version)) {
        return Ok(None);
    }
    Ok(Some((last.parse()?, why)))
}

/// The last Node.js that the tools of the project in `dir` run on, or those of
/// its assets.
fn of_node(dir: &Path) -> HostrixResult<Option<(u64, String)>> {
    if dir.join("package.json").is_file() {
        return node::last_node(dir);
    }
    let mut last = node::last_node(&dir.join("assets"))?;
    // An umbrella of Elixir.
    for app in std::fs::read_dir(dir.join("apps")).into_iter().flatten() {
        let found = node::last_node(&app?.path().join("assets"))?;
        last = match (last, found) {
            (Some(one), Some(other)) => Some(if other.0 < one.0 { other } else { one }),
            (one, other) => one.or(other),
        };
    }
    Ok(last)
}
