//! What is done with the requests of an application before they reach its
//! instances: the answers kept and given again (the cache), the visitors
//! slowed down or refused, and the **edges**, nodes that answer near the
//! visitors.
//!
//! [`EdgePolicy`] is the `[edge]` section of an application; the proxy of
//! hostrixd applies it, and each edge too, from the [`EdgeConfig`] it was
//! given.

use std::net::IpAddr;

use hostrix_core::id::{AppId, InstanceId};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};

use crate::model::AppTraffic;

/// The longest an answer is kept: a year.
pub const MAX_KEPT_SECS: u32 = 365 * 24 * 3600;

/// The most a purge may say, in bytes: it goes to the edges in one message.
const MAX_PURGE_BYTES: usize = 256 * 1024;

/// The most rules, networks or regions of an application.
const MAX_ITEMS: usize = 200;

/// `[edge]`: what is done before the instances.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EdgePolicy {
    /// Whether the answers that may be shared are kept and given again: as
    /// their headers say (`Cache-Control`, `Expires`), or as `rules` do.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cache: bool,
    /// How long the answers of some paths are kept, whatever their headers
    /// say, but `private`, `no-store` and `no-cache`; the first that matches.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<CacheRule>,
    /// How many requests an address may make; the others are answered 429.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<RateLimit>,
    /// The addresses and the networks refused (403): `203.0.113.7`,
    /// `2001:db8::/32`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub block: Vec<String>,
    /// Whether the edges answer for it: its domains, its certificates and
    /// what may be kept go there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub nodes: bool,
    /// The regions of the edges that answer for it; none said: any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<String>,
    /// The countries of the edges that answer for it (`FR`); none said:
    /// those of `[placement]`, or any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
}

/// How long the answers of some paths are kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheRule {
    /// The path: `/logo.svg`, or `/assets/*` for all that starts so.
    pub path: String,
    /// How many seconds; 0: never kept.
    pub seconds: u32,
    /// How many seconds more it is still given while it is asked again, or
    /// when the application does not answer.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub stale_seconds: u32,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "what serde calls it with"
)]
fn is_zero(number: &u32) -> bool {
    *number == 0
}

/// How many requests an address may make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateLimit {
    /// How many each second, over time.
    pub per_second: u32,
    /// How many at once, before the others wait their turn; 0: as many as
    /// `per_second`.
    #[serde(default)]
    pub burst: u32,
}

/// Whether `path` is what `pattern` says: itself, or what starts so when it
/// ends with `*`.
pub(crate) fn matches(pattern: &str, path: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(start) => path.starts_with(start),
        None => path == pattern,
    }
}

/// The network `text` says: one address, or `address/length`.
pub fn network(text: &str) -> Option<IpNet> {
    let text = text.trim();
    text.parse()
        .ok()
        .or_else(|| text.parse::<IpAddr>().ok().map(IpNet::from))
}

impl EdgePolicy {
    /// Whether it asks for nothing.
    pub fn is_empty(&self) -> bool {
        *self == EdgePolicy::default()
    }

    /// The rule of `path` (without its query).
    pub fn rule(&self, path: &str) -> Option<&CacheRule> {
        self.rules.iter().find(|r| matches(&r.path, path))
    }

    /// Whether an edge of `region`, in `country`, may answer for it.
    pub fn served_in(&self, region: &str, country: Option<&str>) -> bool {
        let here = |list: &[String], it: Option<&str>| {
            list.is_empty() || it.is_some_and(|it| list.iter().any(|l| l.eq_ignore_ascii_case(it)))
        };
        self.nodes && here(&self.regions, Some(region)) && here(&self.countries, country)
    }

    /// What is wrong in it, all of it.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, count) in [
            ("rules", self.rules.len()),
            ("block", self.block.len()),
            ("regions", self.regions.len()),
            ("countries", self.countries.len()),
        ] {
            if count > MAX_ITEMS {
                out.push(format!(
                    "edge.{name}: {count} of them, {MAX_ITEMS} at the most"
                ));
            }
        }
        if !self.rules.is_empty() && !self.cache {
            out.push("edge.rules: nothing is kept without edge.cache = true".to_owned());
        }
        for rule in &self.rules {
            let path = &rule.path;
            let inside = path.strip_suffix('*').unwrap_or(path);
            if !path.starts_with('/') || inside.contains(['*', '?', '#', ' ']) {
                out.push(format!(
                    "edge.rules: `{path}` is not a path (/logo.svg), nor its start (/assets/*)"
                ));
            }
            if rule.seconds > MAX_KEPT_SECS || rule.stale_seconds > MAX_KEPT_SECS {
                out.push(format!(
                    "edge.rules ({path}): {MAX_KEPT_SECS} seconds (a year) at the most"
                ));
            }
        }
        if let Some(limit) = &self.limit
            && !(1..=100_000).contains(&limit.per_second)
        {
            out.push(format!(
                "edge.limit.per_second ({}) must be between 1 and 100000",
                limit.per_second
            ));
        }
        for wrong in self.block.iter().filter(|b| network(b).is_none()) {
            out.push(format!(
                "edge.block: `{wrong}` is not an address, nor a network (203.0.113.0/24)"
            ));
        }
        for country in &self.countries {
            if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
                out.push(format!(
                    "edge.countries: `{country}` is not a country: two capital letters, as FR"
                ));
            }
        }
        if !self.nodes && !(self.regions.is_empty() && self.countries.is_empty()) {
            out.push(
                "edge.regions, edge.countries: the edges answer for it with edge.nodes = true only"
                    .to_owned(),
            );
        }
        out
    }
}

/// What is no longer given from the caches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Purge {
    /// All of it.
    pub everything: bool,
    /// These paths, as asked (`/news?page=2`), on every domain of the
    /// application.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// What starts so (`/news/`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<String>,
    /// What the application answered with one of these tags (`Cache-Tag`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl Purge {
    /// All that is kept.
    pub fn everything() -> Self {
        Purge {
            everything: true,
            ..Purge::default()
        }
    }

    /// What is wrong in it.
    pub fn problem(&self) -> Option<String> {
        let count = self.paths.len() + self.prefixes.len() + self.tags.len();
        if !self.everything && count == 0 {
            return Some("nothing to purge: say paths, prefixes, tags, or everything".to_owned());
        }
        if count > 1000 {
            return Some(format!("{count} at once, 1000 at the most"));
        }
        let size = self.size();
        if size > MAX_PURGE_BYTES {
            return Some(format!(
                "{size} bytes at once, {MAX_PURGE_BYTES} at the most"
            ));
        }
        self.paths
            .iter()
            .chain(&self.prefixes)
            .find(|p| !p.starts_with('/'))
            .map(|p| format!("`{p}` does not start with /"))
    }

    /// How long all it says is, in bytes.
    pub fn size(&self) -> usize {
        self.paths
            .iter()
            .chain(&self.prefixes)
            .chain(&self.tags)
            .map(|text| text.len() + 8)
            .sum()
    }

    /// Whether it says what was answered at `path_and_query`, with `tags`.
    pub fn takes(&self, path_and_query: &str, tags: &[String]) -> bool {
        self.everything
            || self.paths.iter().any(|p| p == path_and_query)
            || self.prefixes.iter().any(|p| path_and_query.starts_with(p))
            || self.tags.iter().any(|t| tags.contains(t))
    }
}

/// What a cache and the limits did for an application.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheCounts {
    /// Answers given from the cache, within their time.
    pub hits: u64,
    /// Those given past their time: while they were asked again, or because
    /// the application did not answer.
    pub stale: u64,
    /// Answers asked of the application, that the cache did not have.
    pub misses: u64,
    /// Requests the cache has nothing to do with.
    pub passed: u64,
    /// Requests refused: too many, or from a network refused.
    pub refused: u64,
    /// The bytes given from the cache.
    pub bytes: u64,
}

impl CacheCounts {
    /// The two together.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        CacheCounts {
            hits: self.hits + other.hits,
            stale: self.stale + other.stale,
            misses: self.misses + other.misses,
            passed: self.passed + other.passed,
            refused: self.refused + other.refused,
            bytes: self.bytes + other.bytes,
        }
    }

    /// What happened since `before`; all of it when the counting restarted.
    #[must_use]
    pub fn since(self, before: Self) -> Self {
        let whole = self.hits < before.hits
            || self.misses < before.misses
            || self.passed < before.passed
            || self.refused < before.refused;
        if whole {
            return self;
        }
        CacheCounts {
            hits: self.hits - before.hits,
            stale: self.stale.saturating_sub(before.stale),
            misses: self.misses - before.misses,
            passed: self.passed - before.passed,
            refused: self.refused - before.refused,
            bytes: self.bytes.saturating_sub(before.bytes),
        }
    }
}

/// All an edge answers for, as its Control Plane decided.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeConfig {
    /// What the edge opens its streams to the server with.
    pub origin: String,
    /// Its domains, sorted.
    pub routes: Vec<EdgeRoute>,
    /// Their certificates, sorted.
    pub certificates: Vec<EdgeCertificate>,
}

impl std::fmt::Debug for EdgeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeConfig")
            .field("routes", &self.routes)
            .field("certificates", &self.certificates)
            .finish_non_exhaustive()
    }
}

/// A domain an edge answers for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRoute {
    /// The domain.
    pub domain: String,
    /// Its application.
    pub app: AppId,
    /// Whether HTTP is redirected to HTTPS.
    pub force_https: bool,
    /// What is done before the instances.
    pub policy: EdgePolicy,
    /// The instances of the application this edge runs itself: they answer
    /// first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub here: Vec<InstanceId>,
}

/// A certificate, with its key: given to the edges over mutual TLS only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeCertificate {
    /// Its domain.
    pub domain: String,
    /// The chain, in PEM.
    pub chain_pem: String,
    /// The private key, in PEM.
    pub key_pem: String,
}

impl std::fmt::Debug for EdgeCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeCertificate")
            .field("domain", &self.domain)
            .finish_non_exhaustive()
    }
}

/// What an edge says of itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgeReport {
    /// The digest of the configuration it applies; `None`: it has none.
    pub config: Option<String>,
    /// What it could not apply of it.
    pub problems: Vec<String>,
    /// What each application was asked there, since the edge started.
    pub apps: Vec<EdgeTraffic>,
}

/// What an application was asked at an edge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeTraffic {
    /// The application.
    pub app: AppId,
    /// Its requests, and how long they took.
    pub traffic: AppTraffic,
    /// What the cache and the limits did.
    pub cache: CacheCounts,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(path: &str) -> CacheRule {
        CacheRule {
            path: path.to_owned(),
            seconds: 60,
            stale_seconds: 0,
        }
    }

    #[test]
    fn the_first_rule_that_matches_is_that_of_a_path() {
        let policy = EdgePolicy {
            cache: true,
            rules: vec![rule("/assets/app.js"), rule("/assets/*"), rule("/")],
            ..EdgePolicy::default()
        };
        assert!(policy.problems().is_empty());
        let found = |path: &str| policy.rule(path).map(|r| r.path.as_str());
        assert_eq!(found("/assets/app.js"), Some("/assets/app.js"));
        assert_eq!(found("/assets/app.css"), Some("/assets/*"));
        assert_eq!(found("/"), Some("/"));
        assert_eq!(found("/account"), None);
    }

    #[test]
    fn every_mistake_is_said() {
        let policy = EdgePolicy {
            rules: vec![rule("assets"), rule("/a*b")],
            limit: Some(RateLimit {
                per_second: 0,
                burst: 0,
            }),
            block: vec!["203.0.113.0/24".into(), "::1".into(), "paris".into()],
            regions: vec!["eu".into()],
            countries: vec!["France".into()],
            ..EdgePolicy::default()
        };
        let problems = policy.problems();
        assert_eq!(problems.len(), 7, "{problems:#?}");
    }

    #[test]
    fn an_edge_serves_in_the_regions_and_countries_asked_only() {
        let mut policy = EdgePolicy::default();
        assert!(!policy.served_in("eu", Some("FR")));
        policy.nodes = true;
        assert!(policy.served_in("eu", None));
        policy.countries = vec!["FR".into()];
        assert!(policy.served_in("eu", Some("fr")));
        assert!(!policy.served_in("eu", Some("US")));
        // Not known to be there: not there.
        assert!(!policy.served_in("eu", None));
        policy.regions = vec!["us".into()];
        assert!(!policy.served_in("eu", Some("FR")));
    }

    #[test]
    fn a_purge_takes_what_it_says() {
        let tags = ["news".to_owned()];
        let purge = Purge {
            paths: vec!["/a?b=1".into()],
            prefixes: vec!["/blog/".into()],
            tags: vec!["news".into()],
            ..Purge::default()
        };
        assert!(purge.problem().is_none());
        assert!(purge.takes("/a?b=1", &[]) && !purge.takes("/a", &[]));
        assert!(purge.takes("/blog/x", &[]) && purge.takes("/", &tags));
        assert!(Purge::everything().takes("/", &[]));
        assert!(Purge::default().problem().is_some());
    }

    #[test]
    fn the_key_of_a_certificate_is_never_printed() {
        let certificate = EdgeCertificate {
            domain: "shop.example.com".into(),
            chain_pem: "chain".into(),
            key_pem: "very secret".into(),
        };
        assert!(!format!("{certificate:?}").contains("secret"));
    }

    #[test]
    fn counts_that_restarted_are_whole() {
        let before = CacheCounts {
            hits: 10,
            misses: 2,
            ..CacheCounts::default()
        };
        let after = CacheCounts {
            hits: 15,
            misses: 3,
            ..CacheCounts::default()
        };
        assert_eq!(after.since(before).hits, 5);
        assert_eq!(before.since(after), before);
        assert_eq!(before.plus(after).misses, 5);
    }
}
