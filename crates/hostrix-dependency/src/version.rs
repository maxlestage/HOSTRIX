//! Versions and the constraints projects write on them, in the syntaxes
//! of the ecosystems: npm (`^22.1`, `>=20 <23`, `22.x`, `18 || 20`), PEP
//! 440 (`>=3.11,<3.14`, `~=3.12`), Bundler (`~> 3.3`), Composer and Cargo
//! (`^8.3`), plain versions (`3.12`, which accepts any `3.12.x`), and the
//! words `latest`, `stable`, `lts`, `lts/*`, `node`, `*`.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

/// A version: `22.11.0`, `3.12`, `1.90.0-beta.1`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Version {
    /// The first number.
    pub major: u64,
    /// The second, when given.
    pub minor: Option<u64>,
    /// The third, when given.
    pub patch: Option<u64>,
    /// What follows a `-` (`rc.1`): a version that is not stable.
    pub pre: Option<String>,
}

impl Version {
    /// A stable `major.minor.patch`.
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Version {
            major,
            minor: Some(minor),
            patch: Some(patch),
            pre: None,
        }
    }

    /// Whether it is a release (not `-rc`, `-beta`…).
    pub fn is_stable(&self) -> bool {
        self.pre.is_none()
    }

    fn parts(&self) -> (u64, u64, u64) {
        (self.major, self.minor.unwrap_or(0), self.patch.unwrap_or(0))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.parts()
            .cmp(&other.parts())
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.major)?;
        if let Some(minor) = self.minor {
            write!(f, ".{minor}")?;
        }
        if let Some(patch) = self.patch {
            write!(f, ".{patch}")?;
        }
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

impl FromStr for Version {
    type Err = HostrixError;

    fn from_str(text: &str) -> HostrixResult<Self> {
        let text = text.trim();
        let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
        let (numbers, pre) = match text.split_once(['-', '+']) {
            Some((numbers, rest)) if text.as_bytes()[numbers.len()] == b'-' => (
                numbers,
                Some(rest.split('+').next().unwrap_or(rest).to_owned()),
            ),
            Some((numbers, _)) => (numbers, None),
            None => (text, None),
        };
        let mut parts = numbers.split('.');
        let number = |part: Option<&str>| -> HostrixResult<Option<u64>> {
            match part {
                None => Ok(None),
                Some(p) => p
                    .parse()
                    .map(Some)
                    .map_err(|_| HostrixError::invalid(format!("{text:?} is not a version"))),
            }
        };
        let major = number(parts.next())?
            .ok_or_else(|| HostrixError::invalid(format!("{text:?} is not a version")))?;
        let minor = number(parts.next())?;
        let patch = number(parts.next())?;
        if parts.next().is_some() {
            return Err(HostrixError::invalid(format!(
                "{text:?} has too many parts"
            )));
        }
        Ok(Version {
            major,
            minor,
            patch,
            pre,
        })
    }
}

/// One condition on a version.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Comparator {
    /// `>= v`.
    AtLeast(Version),
    /// `> v`.
    Above(Version),
    /// `<= v`.
    AtMost(Version),
    /// `< v`.
    Below(Version),
    /// Equal to `v` on the parts `v` gives (`3.12` accepts `3.12.4`).
    Prefix(Version),
    /// `!= v`, on the parts given.
    Not(Version),
}

fn same_prefix(prefix: &Version, version: &Version) -> bool {
    prefix.major == version.major
        && prefix
            .minor
            .is_none_or(|m| Some(m) == version.minor || version.minor.is_none() && m == 0)
        && prefix
            .patch
            .is_none_or(|p| Some(p) == version.patch || version.patch.is_none() && p == 0)
}

impl Comparator {
    fn matches(&self, version: &Version) -> bool {
        match self {
            Comparator::AtLeast(v) => version >= v,
            Comparator::Above(v) => version > v && !same_prefix(v, version),
            Comparator::AtMost(v) => version <= v || same_prefix(v, version),
            Comparator::Below(v) => version < v,
            Comparator::Prefix(v) => same_prefix(v, version),
            Comparator::Not(v) => !same_prefix(v, version),
        }
    }
}

/// `^v`: the first non-zero part stays.
fn caret(v: &Version) -> Vec<Comparator> {
    let upper = match (v.major, v.minor, v.patch) {
        (0, Some(0), Some(patch)) => Version::new(0, 0, patch + 1),
        (0, Some(minor), _) if minor > 0 || v.patch.is_none() => Version::new(0, minor + 1, 0),
        (0, None, _) => Version::new(1, 0, 0),
        (major, _, _) => Version::new(major + 1, 0, 0),
    };
    vec![Comparator::AtLeast(v.clone()), Comparator::Below(upper)]
}

/// `~v` (npm): the minor stays when given, else the major.
fn tilde(v: &Version) -> Vec<Comparator> {
    let upper = match v.minor {
        Some(minor) => Version::new(v.major, minor + 1, 0),
        None => Version::new(v.major + 1, 0, 0),
    };
    vec![Comparator::AtLeast(v.clone()), Comparator::Below(upper)]
}

/// `~> v` (Bundler) and `~= v` (PEP 440): the last given part may grow,
/// the one before it stays.
fn pessimistic(v: &Version) -> Vec<Comparator> {
    let upper = match (v.minor, v.patch) {
        (None, _) => Version::new(v.major + 1, 0, 0),
        (Some(_), None) => Version::new(v.major + 1, 0, 0),
        (Some(minor), Some(_)) => Version::new(v.major, minor + 1, 0),
    };
    vec![Comparator::AtLeast(v.clone()), Comparator::Below(upper)]
}

/// A version with `x` or `*` in it: `22.x` → the prefix `22`.
fn wildcard(text: &str) -> Option<HostrixResult<Version>> {
    let parts: Vec<&str> = text.split('.').collect();
    let at = parts.iter().position(|p| matches!(*p, "x" | "X" | "*"))?;
    if at == 0 {
        return None;
    }
    Some(parts[..at].join(".").parse())
}

/// What a project asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Requirement {
    text: String,
    /// Alternatives (`||`), each a list of conditions that must all hold.
    #[serde(skip)]
    alternatives: Vec<Vec<Comparator>>,
    /// `lts`: only long-term support releases.
    #[serde(skip)]
    lts: bool,
    /// A channel the toolchain manager knows by name (`nightly-2025-06-01`).
    #[serde(skip)]
    channel: Option<String>,
}

impl From<Requirement> for String {
    fn from(requirement: Requirement) -> String {
        requirement.text
    }
}

impl TryFrom<String> for Requirement {
    type Error = HostrixError;

    fn try_from(text: String) -> HostrixResult<Self> {
        text.parse()
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Requirement {
    /// Any stable version.
    pub fn any() -> Self {
        Requirement {
            text: "*".to_owned(),
            alternatives: vec![Vec::new()],
            lts: false,
            channel: None,
        }
    }

    /// Whether only long-term support releases are wanted.
    pub fn wants_lts(&self) -> bool {
        self.lts
    }

    /// A named channel (`beta`, `nightly-2025-06-01`), passed as it is to
    /// the toolchain manager.
    pub fn channel(&self) -> Option<&str> {
        self.channel.as_deref()
    }

    /// The version by which an image is asked for: the one it names, or the
    /// last line it accepts (`^22` → `22`, `~3.12.1` → `3.12`). `None` when
    /// the newest version is accepted.
    pub fn line(&self) -> Option<Version> {
        let below = |v: &Version| {
            let (major, minor) = (v.major, v.minor.unwrap_or(0));
            Some(match (minor, v.patch.unwrap_or(0)) {
                (0, 0) => Version {
                    major: major.checked_sub(1)?,
                    minor: None,
                    patch: None,
                    pre: None,
                },
                (minor, 0) => Version {
                    major,
                    minor: Some(minor - 1),
                    patch: None,
                    pre: None,
                },
                (minor, patch) => Version::new(major, minor, patch - 1),
            })
        };
        let mut newest = None;
        for all in &self.alternatives {
            let last = all.iter().filter_map(|c| match c {
                Comparator::Prefix(v) | Comparator::AtMost(v) => Some(v.clone()),
                Comparator::Below(v) => below(v),
                Comparator::AtLeast(_) | Comparator::Above(_) | Comparator::Not(_) => None,
            });
            // The newest is good for one of them.
            let last = last.min()?;
            newest = newest.max(Some(last));
        }
        newest
    }

    /// Whether `version` satisfies the requirement. A version that is not
    /// stable only does when the requirement names one that is not either.
    pub fn matches(&self, version: &Version) -> bool {
        if !version.is_stable() && !self.text.contains('-') {
            return false;
        }
        self.alternatives
            .iter()
            .any(|all| all.iter().all(|c| c.matches(version)))
    }

    /// The newest of `available` that satisfies the requirement; with
    /// `lts`, among those `is_lts` accepts.
    pub fn resolve<'a>(
        &self,
        available: &'a [Version],
        is_lts: impl Fn(&Version) -> bool,
    ) -> Option<&'a Version> {
        available
            .iter()
            .filter(|v| self.matches(v) && (!self.lts || is_lts(v)))
            .max()
    }
}

fn comparators(term: &str) -> HostrixResult<Vec<Comparator>> {
    let term = term.trim();
    let version = |text: &str| -> HostrixResult<Version> {
        let text = text.trim();
        match wildcard(text) {
            Some(parsed) => parsed,
            None => text.parse(),
        }
    };
    let (operator, rest) = ["~>", "~=", ">=", "<=", "==", "!=", "^", "~", ">", "<", "="]
        .into_iter()
        .find_map(|op| term.strip_prefix(op).map(|rest| (op, rest)))
        .unwrap_or(("", term));
    let rest = rest.trim();
    if matches!(rest, "*" | "x" | "X") || rest.is_empty() && operator.is_empty() {
        return Ok(Vec::new());
    }
    Ok(match operator {
        "~>" | "~=" => pessimistic(&version(rest)?),
        ">=" => vec![Comparator::AtLeast(version(rest)?)],
        "<=" => vec![Comparator::AtMost(version(rest)?)],
        ">" => vec![Comparator::Above(version(rest)?)],
        "<" => vec![Comparator::Below(version(rest)?)],
        "!=" => vec![Comparator::Not(version(rest)?)],
        "^" => caret(&version(rest)?),
        "~" => tilde(&version(rest)?),
        _ => vec![Comparator::Prefix(version(rest)?)],
    })
}

impl FromStr for Requirement {
    type Err = HostrixError;

    fn from_str(text: &str) -> HostrixResult<Self> {
        let trimmed = text.trim();
        let mut requirement = Requirement {
            text: trimmed.to_owned(),
            alternatives: Vec::new(),
            lts: false,
            channel: None,
        };
        let lowered = trimmed.to_ascii_lowercase();
        match lowered.as_str() {
            "" | "*" | "x" | "latest" | "stable" | "current" | "node" | "system" => {
                requirement.alternatives.push(Vec::new());
                return Ok(requirement);
            }
            "lts" | "lts/*" | "--lts" => {
                requirement.alternatives.push(Vec::new());
                requirement.lts = true;
                return Ok(requirement);
            }
            _ => {}
        }
        // Named channels: `beta`, `nightly`, `nightly-2025-06-01`, `lts/iron`.
        if lowered.starts_with("beta")
            || lowered.starts_with("nightly")
            || lowered.starts_with("lts/")
        {
            requirement.alternatives.push(Vec::new());
            requirement.lts = lowered.starts_with("lts/");
            requirement.channel = Some(trimmed.to_owned());
            return Ok(requirement);
        }
        // Composer reads one bar as two: `^7.3|^8.0`.
        for alternative in trimmed.split('|').filter(|part| !part.trim().is_empty()) {
            let mut all = Vec::new();
            // `>= 3.11, < 3.14`, `>=20 <23`, `1.2.3 - 2.3.4` (npm ranges).
            if let Some((low, high)) = alternative.split_once(" - ") {
                all.push(Comparator::AtLeast(low.trim().parse()?));
                all.push(Comparator::AtMost(high.trim().parse()?));
            } else {
                let mut tokens: Vec<String> = Vec::new();
                for piece in alternative
                    .split([',', ' '])
                    .filter(|p| !p.trim().is_empty())
                {
                    // `>= 3.11`: an operator alone joins the next piece.
                    match tokens.last_mut() {
                        Some(last) if last.chars().all(|c| "<>=!~^".contains(c)) => {
                            last.push_str(piece)
                        }
                        _ => tokens.push(piece.to_owned()),
                    }
                }
                for token in tokens {
                    all.extend(comparators(&token)?);
                }
            }
            requirement.alternatives.push(all);
        }
        if requirement.alternatives.is_empty() {
            return Err(HostrixError::invalid(format!("{text:?} is not a version")));
        }
        Ok(requirement)
    }
}
