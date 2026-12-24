//! The vulnerabilities known in the libraries of a build.

use std::collections::BTreeMap;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};

use crate::parts::Part;

/// How bad a vulnerability is, as its advisory says.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Rating {
    /// Its advisory does not say.
    #[default]
    Unknown,
    /// Hardly of use to anyone.
    Low,
    /// Of use in some conditions.
    Medium,
    /// To be fixed soon.
    High,
    /// To be fixed now.
    Critical,
}

impl Rating {
    /// Every one, the least first.
    pub const ALL: [Self; 5] = [
        Self::Unknown,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Critical,
    ];

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// The one called `name`; `moderate` is `medium`.
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        if name == "moderate" {
            return Some(Self::Medium);
        }
        Self::ALL.into_iter().find(|rating| rating.name() == name)
    }

    /// The one of a CVSS score.
    pub fn of_score(score: f64) -> Self {
        match score {
            s if s >= 9.0 => Self::Critical,
            s if s >= 7.0 => Self::High,
            s if s >= 4.0 => Self::Medium,
            s if s > 0.0 => Self::Low,
            _ => Self::Unknown,
        }
    }
}

/// The base score of a CVSS 3 vector (`CVSS:3.1/AV:N/AC:L/…`), as its
/// specification computes it.
pub fn cvss3(vector: &str) -> Option<f64> {
    let mut metrics = BTreeMap::new();
    let mut words = vector.trim().split('/');
    if !words.next()?.starts_with("CVSS:3") {
        return None;
    }
    for word in words {
        let (name, value) = word.split_once(':')?;
        metrics.insert(name, value);
    }
    let changed = *metrics.get("S")? == "C";
    let worth = |name: &str, all: &[(&str, f64)]| -> Option<f64> {
        let value = metrics.get(name)?;
        all.iter()
            .find(|(v, _)| v == value)
            .map(|(_, worth)| *worth)
    };
    let impact = [("H", 0.56), ("L", 0.22), ("N", 0.0)];
    let hurt = 1.0
        - (1.0 - worth("C", &impact)?)
            * (1.0 - worth("I", &impact)?)
            * (1.0 - worth("A", &impact)?);
    let hurt = if changed {
        7.52 * (hurt - 0.029) - 3.25 * (hurt - 0.02).powi(15)
    } else {
        6.42 * hurt
    };
    let rights: [(&str, f64); 3] = if changed {
        [("N", 0.85), ("L", 0.68), ("H", 0.5)]
    } else {
        [("N", 0.85), ("L", 0.62), ("H", 0.27)]
    };
    let ease = 8.22
        * worth("AV", &[("N", 0.85), ("A", 0.62), ("L", 0.55), ("P", 0.2)])?
        * worth("AC", &[("L", 0.77), ("H", 0.44)])?
        * worth("PR", &rights)?
        * worth("UI", &[("N", 0.85), ("R", 0.62)])?;
    if hurt <= 0.0 {
        return Some(0.0);
    }
    let whole = if changed { 1.08 } else { 1.0 } * (hurt + ease);
    // Rounded up to a tenth, free of the noise of the floating point.
    let hundred_thousandths = (whole.min(10.0) * 100_000.0).round();
    Some((hundred_thousandths / 10_000.0).ceil() / 10.0)
}

/// A vulnerability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advisory {
    /// Its identifier (`GHSA-…`, `RUSTSEC-…`).
    pub id: String,
    /// Its other names (`CVE-…`).
    pub aliases: Vec<String>,
    /// What it is, in a sentence.
    pub summary: String,
    /// How bad.
    pub rating: Rating,
    /// Where to read about it.
    pub url: String,
}

/// A vulnerability in a library of a build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// The library.
    pub part: Part,
    /// The vulnerability.
    pub advisory: Advisory,
    /// The first version after this one without it, when there is one.
    pub fixed: Option<String>,
}

/// Who knows the vulnerabilities.
#[async_trait]
pub trait Advisories: Send + Sync + std::fmt::Debug {
    /// Its name, for people.
    fn name(&self) -> &str;

    /// Those known in `parts`, each once, the worst first.
    async fn known(&self, parts: &[Part]) -> HostrixResult<Vec<Found>>;
}

/// One vulnerability has a name in each database: those that are the same
/// for one library become one, under its first name, with the worst rating
/// said; the worst first.
pub fn tidy(found: Vec<Found>) -> Vec<Found> {
    let mut kept: Vec<Found> = Vec::new();
    for one in found {
        let names = |found: &Found| -> Vec<String> {
            let id = std::iter::once(&found.advisory.id);
            id.chain(&found.advisory.aliases).cloned().collect()
        };
        let mine = names(&one);
        let same = kept.iter_mut().find(|other| {
            other.part == one.part && names(other).iter().any(|name| mine.contains(name))
        });
        let Some(same) = same else {
            kept.push(one);
            continue;
        };
        for name in mine {
            if name != same.advisory.id && !same.advisory.aliases.contains(&name) {
                same.advisory.aliases.push(name);
            }
        }
        same.advisory.rating = same.advisory.rating.max(one.advisory.rating);
        same.fixed = same.fixed.take().or(one.fixed);
        if same.advisory.summary.is_empty() {
            same.advisory.summary = one.advisory.summary;
        }
    }
    kept.sort_by(|a, b| {
        let worst = b.advisory.rating.cmp(&a.advisory.rating);
        let by_name = || (&a.part, &a.advisory.id).cmp(&(&b.part, &b.advisory.id));
        worst.then_with(by_name)
    });
    kept
}

/// Orders two versions: their numbers, then the rest as text. A version
/// before its release (`1.0.0-rc.1`) comes before it.
pub fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |version: &str| {
        let version = version.split('+').next().unwrap_or_default();
        let (numbers, rest) = version.split_once('-').unwrap_or((version, ""));
        let numbers: Vec<u64> = numbers
            .trim_start_matches('v')
            .split('.')
            .map(|n| {
                let digits: String = n.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
            .collect();
        (numbers, rest.to_owned())
    };
    let ((a, a_rest), (b, b_rest)) = (split(a), split(b));
    let most = a.len().max(b.len());
    let at = |all: &[u64], i: usize| all.get(i).copied().unwrap_or(0);
    let numbers = (0..most).map(|i| at(&a, i).cmp(&at(&b, i)));
    let numbers = numbers.fold(std::cmp::Ordering::Equal, std::cmp::Ordering::then);
    numbers.then_with(|| match (a_rest.is_empty(), b_rest.is_empty()) {
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => a_rest.cmp(&b_rest),
    })
}

/// Answers from memory: the tests, and a trial without the network.
#[derive(Debug, Default)]
pub struct Simulated {
    known: std::sync::Mutex<Vec<Found>>,
    down: std::sync::atomic::AtomicBool,
}

impl Simulated {
    /// Knows `found` from now on.
    pub fn learn(&self, found: Found) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        known.push(found);
    }

    /// Whether it answers at all.
    pub fn answers(&self, answers: bool) {
        self.down
            .store(!answers, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl Advisories for Simulated {
    fn name(&self) -> &str {
        "simulated"
    }

    async fn known(&self, parts: &[Part]) -> HostrixResult<Vec<Found>> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(HostrixError::Unavailable("nobody answers".into()));
        }
        let known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let of_these = known.iter().filter(|one| parts.contains(&one.part));
        Ok(tidy(of_these.cloned().collect()))
    }
}
