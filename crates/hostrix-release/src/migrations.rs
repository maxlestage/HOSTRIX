//! The database migrations of a release, and what they forbid: going back,
//! without saying so, to a release that does not know them.
//!
//! Each release keeps the migrations it was made with, those of the release
//! before included, and among the new ones those that are destructive. The
//! release running has applied its own: a release older than a destructive
//! one, and that does not know it, can no longer be gone back to. Its code
//! would look for what is gone.
//!
//! It is about the release running: after a rollback forced by a person, or
//! a deployment that failed, the release that serves does not know the
//! migration either, and going from it to another is no worse.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::ReleaseConfig;

/// The migrations of a release.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Migrations {
    /// Those of its project and of the releases before it.
    pub known: BTreeSet<String>,
    /// Those it was the first to make that are destructive, and why.
    pub destructive: BTreeMap<String, String>,
}

/// The release that ran before, for the migrations of the next one.
#[derive(Debug, Clone, Copy)]
pub enum Before<'a> {
    /// Nothing ran: nothing to go back to.
    Nothing,
    /// It was made before HOSTRIX looked at migrations: which ones are new
    /// is not known.
    Unknown,
    /// Its migrations.
    Known(&'a Migrations),
}

impl Migrations {
    /// Those of a release whose project has `files`, after `before`. `judge`
    /// says why one is destructive; `declared` is one the project itself
    /// says it makes, whatever its files.
    pub fn after(
        before: Before<'_>,
        files: impl IntoIterator<Item = String>,
        declared: Option<String>,
        judge: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let mut known: BTreeSet<String> = files.into_iter().collect();
        let mut destructive = BTreeMap::new();
        if let Before::Known(before) = before {
            destructive = known
                .difference(&before.known)
                .filter_map(|file| Some((file.clone(), judge(file)?)))
                .collect();
            // A migration whose file is gone (squashed) was made all the same.
            known.extend(before.known.iter().cloned());
        }
        if let Some(declared) = declared
            && !matches!(before, Before::Nothing)
            && known.insert(declared.clone())
        {
            destructive.insert(declared, "declared in hostrix.toml".into());
        }
        Migrations { known, destructive }
    }

    /// What it was the first to make that is destructive, in words.
    pub fn said(&self) -> String {
        said(&self.destructive)
    }
}

fn said(destructive: &BTreeMap<String, String>) -> String {
    const SAID: usize = 5;
    let mut all: Vec<String> = destructive
        .iter()
        .take(SAID)
        .map(|(file, why)| format!("{file} ({why})"))
        .collect();
    if destructive.len() > SAID {
        all.push(format!("and {} more", destructive.len() - SAID));
    }
    all.join(", ")
}

/// Why `to` can no longer be gone back to from `running`: among the
/// destructive migrations the releases newer than `to` made (`newer`),
/// those `running` applied that `to` does not know.
pub fn unknown_to(
    to: &ReleaseConfig,
    running: &ReleaseConfig,
    newer: &BTreeMap<String, String>,
) -> Option<String> {
    let knows = |config: &ReleaseConfig, file: &str| {
        config
            .migrations
            .as_ref()
            .is_some_and(|m| m.known.contains(file))
    };
    let unknown: BTreeMap<String, String> = newer
        .iter()
        .filter(|(file, _)| knows(running, file) && !knows(to, file))
        .map(|(file, why)| (file.clone(), why.clone()))
        .collect();
    (!unknown.is_empty()).then(|| said(&unknown))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(before: Before<'_>, files: &[&str]) -> Migrations {
        Migrations::after(before, files.iter().map(|f| (*f).to_owned()), None, |f| {
            f.contains("drop").then(|| "drops a table".to_owned())
        })
    }

    #[test]
    fn only_new_migrations_are_judged() {
        let first = made(Before::Nothing, &["1_drop"]);
        assert!(first.destructive.is_empty(), "nothing to go back to");
        let unknown = made(Before::Unknown, &["1_drop"]);
        assert!(unknown.destructive.is_empty(), "nobody knows what is new");
        let next = made(Before::Known(&first), &["1_drop", "2_add", "3_drop"]);
        assert_eq!(next.said(), "3_drop (drops a table)");
        let after = made(Before::Known(&next), &["1_drop", "2_add", "3_drop"]);
        assert!(after.destructive.is_empty(), "made once");
        // Squashed: still known.
        let squashed = made(Before::Known(&next), &["all"]);
        assert!(squashed.known.contains("3_drop"));
    }

    #[test]
    fn a_project_may_say_it_itself() {
        let declare = |before, commit: &str| {
            Migrations::after(before, Vec::new(), Some(commit.to_owned()), |_| None)
        };
        assert!(declare(Before::Nothing, "a").destructive.is_empty());
        let first = Migrations::default();
        let said = declare(Before::Known(&first), "commit a");
        assert_eq!(said.said(), "commit a (declared in hostrix.toml)");
        let again = declare(Before::Known(&said), "commit a");
        assert!(again.destructive.is_empty(), "the same commit again");
    }
}
