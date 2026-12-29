//! Ruby projects whose gems refuse a newer Ruby.
//!
//! A gem written in C comes ready for the versions of Ruby that were out with
//! it, and says it refuses the ones after: `bundle install` stops at once. Rails
//! is written in Ruby, but stops on the ones that came long after it.

use std::path::Path;

use hostrix_contracts::prelude::HostrixResult;

use super::read;
use super::table::{Line, Numbers, Pin, last_of, newest};

const TABLE: &str = include_str!("ruby.txt");

/// The gems of a `Gemfile.lock`: `    nokogiri (1.19.0-x86_64-linux-gnu)`.
/// Those of the table that come from their sources are compiled for any Ruby:
/// they are not among them.
fn gems(lock: &str) -> impl Iterator<Item = (Pin, bool)> {
    lock.lines().filter_map(|line| {
        let gem = line.strip_prefix("    ")?;
        let (name, version) = gem.split_once(" (")?;
        let version = version.strip_suffix(')')?;
        if name.starts_with(' ') {
            return None;
        }
        let ready = version.contains("-") && version.contains("linux");
        (ready || name == "rails").then_some(())?;
        let pin = Pin {
            package: name.to_owned(),
            version: Numbers::read(version)?,
            refused: false,
            said: format!("{name} {version}"),
        };
        Some((pin, ready))
    })
}

/// The last Ruby that the gems of the project in `dir` go with, and which one
/// says so; `None` when they go with any.
pub(super) fn last_ruby(dir: &Path) -> HostrixResult<Option<(Line, String)>> {
    let lock = read(dir, "Gemfile.lock")?.unwrap_or_default();
    Ok(gems(&lock)
        .filter_map(|(pin, ready)| {
            let last = last_of(TABLE, &pin)?;
            // What is ready refuses even the ones that the table does not know.
            (ready || Some(last) < newest(TABLE)).then_some((last, pin.said))
        })
        .min_by_key(|(last, _)| *last)
        .map(|(last, gem)| (last, format!("{gem} in Gemfile.lock"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(gems: &[&str]) -> Option<(Line, String)> {
        let dir = tempfile::tempdir().unwrap();
        let mut lock = "GEM\n  remote: https://rubygems.org/\n  specs:\n".to_owned();
        for gem in gems {
            lock.push_str(&format!("    {gem}\n      racc (~> 1.4)\n"));
        }
        lock.push_str("\nPLATFORMS\n  x86_64-linux\n\nDEPENDENCIES\n  rails (~> 7.0)\n");
        std::fs::write(dir.path().join("Gemfile.lock"), lock).unwrap();
        last_ruby(dir.path()).unwrap()
    }

    #[test]
    fn a_gem_that_is_ready_says_the_last_ruby() {
        let said = |ruby: Line, why: &str| Some((ruby, format!("{why} in Gemfile.lock")));
        for (gems, ruby, why) in [
            (vec!["rails (7.0.8)", "puma (6.4.0)"], (3, 2), "rails 7.0.8"),
            (vec!["rails (6.1.7.10)"], (3, 0), "rails 6.1.7.10"),
            (vec!["rails (5.0.7)"], (2, 6), "rails 5.0.7"),
            (
                vec!["rails (8.0.2)", "nokogiri (1.18.3-x86_64-linux-gnu)"],
                (3, 4),
                "nokogiri 1.18.3-x86_64-linux-gnu",
            ),
            (
                vec!["nokogiri (1.20.0-x86_64-linux-gnu)"],
                (4, 1),
                "nokogiri 1.20.0-x86_64-linux-gnu",
            ),
            // One for each computer.
            (
                vec!["ffi (1.17.0-arm64-darwin)", "ffi (1.17.0-x86_64-linux-gnu)"],
                (3, 3),
                "ffi 1.17.0-x86_64-linux-gnu",
            ),
        ] {
            assert_eq!(last(&gems), said(ruby, why), "{gems:?}");
        }
        // Compiled by the server.
        assert_eq!(last(&["nokogiri (1.15.0)", "sinatra (4.1.0)"]), None);
        assert_eq!(last(&["rails (8.1.0)"]), None);
        assert_eq!(last(&[]), None);
    }
}
