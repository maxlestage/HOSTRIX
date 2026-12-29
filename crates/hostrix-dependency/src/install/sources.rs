//! Where Python, Bun and Java are published for every Linux distribution,
//! each version with its checksum.
//!
//! - **Python**: the builds of the python-build-standalone project (those uv
//!   installs), that need nothing of the server but its libc;
//! - **Bun**: its packages in the registry of npm;
//! - **Java**: Amazon Corretto, an OpenJDK kept up to date for free: its
//!   newest build of each major version.

use async_trait::async_trait;
use base64::Engine as _;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::Deserialize;

use super::{Fetch, Platform, Release, ReleaseSource};
use crate::Version;

/// The releases of Python, from the index of python-build-standalone.
#[derive(Debug, Clone)]
pub struct PythonReleases {
    /// Its index: a line of JSON for each version of each release, the
    /// newest first.
    pub index: String,
    /// Where the archives are, instead of the place the index names: the
    /// mirror of their publisher, without limits.
    pub mirror: (String, String),
}

impl Default for PythonReleases {
    fn default() -> Self {
        let mirror = "https://releases.astral.sh/github";
        PythonReleases {
            index: format!("{mirror}/versions/main/v1/python-build-standalone.ndjson"),
            mirror: (
                "https://github.com/astral-sh/".to_owned(),
                format!("{mirror}/"),
            ),
        }
    }
}

#[derive(Deserialize)]
struct PythonRelease {
    version: String,
    artifacts: Vec<PythonArchive>,
}

#[derive(Deserialize)]
struct PythonArchive {
    platform: String,
    variant: String,
    url: String,
    #[serde(default)]
    sha256: Option<String>,
}

#[async_trait]
impl ReleaseSource for PythonReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch.text(&self.index).await?;
        let arch = if platform.arch == "x64" {
            "x86_64"
        } else {
            "aarch64"
        };
        let system = if platform.os == "darwin" {
            "apple-darwin"
        } else {
            "unknown-linux-gnu"
        };
        let platform = format!("{arch}-{system}");
        let mut found: Vec<Release> = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let release: PythonRelease = serde_json::from_str(line).map_err(|e| {
                HostrixError::Unavailable(format!("the index of Python cannot be read: {e}"))
            })?;
            // `3.14.11+20261215`: the version, then the day it was built.
            let Some(version) = release
                .version
                .split('+')
                .next()
                .and_then(|v| v.parse::<Version>().ok())
                .filter(Version::is_stable)
            else {
                continue;
            };
            // The newest build of a version comes first.
            if found.iter().any(|known| known.version == version) {
                continue;
            }
            // Without its debug symbols when there is one, some 30 MiB.
            let archive = |variant: &str| {
                release.artifacts.iter().find(|archive| {
                    archive.platform == platform
                        && archive.variant == variant
                        && archive.sha256.is_some()
                })
            };
            let Some(archive) = archive("install_only_stripped").or(archive("install_only")) else {
                continue;
            };
            let (from, to) = &self.mirror;
            let url = archive
                .url
                .strip_prefix(from.as_str())
                .map_or_else(|| archive.url.clone(), |rest| format!("{to}{rest}"));
            found.push(Release {
                version,
                url,
                sha256: archive.sha256.clone(),
                checksums_url: None,
                signature_url: None,
            });
        }
        Ok(found)
    }
}

/// The releases of Bun, from its packages in the registry of npm.
#[derive(Debug, Clone)]
pub struct BunReleases {
    /// `https://registry.npmjs.org`.
    pub registry: String,
}

impl Default for BunReleases {
    fn default() -> Self {
        BunReleases {
            registry: "https://registry.npmjs.org".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct NpmPackage {
    versions: std::collections::BTreeMap<String, NpmVersion>,
}

#[derive(Deserialize)]
struct NpmVersion {
    dist: NpmDist,
}

#[derive(Deserialize)]
struct NpmDist {
    tarball: String,
    #[serde(default)]
    integrity: Option<String>,
}

#[async_trait]
impl ReleaseSource for BunReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let name = match (platform.os, platform.arch) {
            // The one that runs on every processor, those of the smallest
            // servers too.
            ("linux", "x64") => "bun-linux-x64-baseline",
            ("linux", _) => "bun-linux-aarch64",
            (_, "x64") => "bun-darwin-x64-baseline",
            _ => "bun-darwin-aarch64",
        };
        let text = fetch
            .text(&format!("{}/@oven/{name}", self.registry))
            .await?;
        let package: NpmPackage = serde_json::from_str(&text).map_err(|e| {
            HostrixError::Unavailable(format!("the index of Bun cannot be read: {e}"))
        })?;
        Ok(package
            .versions
            .into_iter()
            .filter_map(|(version, release)| {
                Some(Release {
                    version: version.parse().ok().filter(Version::is_stable)?,
                    sha256: Some(sha512(release.dist.integrity.as_deref()?)?),
                    url: release.dist.tarball,
                    checksums_url: None,
                    signature_url: None,
                })
            })
            .collect())
    }
}

/// The SHA-512 in `integrity` (`sha512-<base64>`), in hexadecimal.
fn sha512(integrity: &str) -> Option<String> {
    let encoded = integrity
        .split_whitespace()
        .find_map(|one| one.strip_prefix("sha512-"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()
        .filter(|bytes| bytes.len() == 64)?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The releases of Java, from the index of Amazon Corretto.
#[derive(Debug, Clone)]
pub struct JavaReleases {
    /// Its index, that gives the checksums.
    pub index: String,
    /// Where the archives are.
    pub base: String,
}

impl Default for JavaReleases {
    fn default() -> Self {
        JavaReleases {
            index: "https://corretto.github.io/corretto-downloads/latest_links/\
                    indexmap_with_checksum.json"
                .to_owned(),
            base: "https://corretto.aws".to_owned(),
        }
    }
}

#[async_trait]
impl ReleaseSource for JavaReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch.text(&self.index).await?;
        let index: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
            HostrixError::Unavailable(format!("the index of Java cannot be read: {e}"))
        })?;
        let arch = if platform.arch == "x64" {
            "x64"
        } else {
            "aarch64"
        };
        // The archives of macOS hold a bundle, with the JDK inside.
        if platform.os != "linux" {
            return Ok(Vec::new());
        }
        let majors = index
            .pointer(&format!("/linux/{arch}/jdk"))
            .and_then(serde_json::Value::as_object);
        Ok(majors
            .into_iter()
            .flatten()
            .filter_map(|(major, files)| {
                let archive = files.get("tar.gz")?;
                let resource = archive.get("resource")?.as_str()?;
                Some(Release {
                    version: java_version(major, resource)?,
                    url: format!("{}{resource}", self.base),
                    sha256: Some(archive.get("checksum_sha256")?.as_str()?.to_owned()),
                    checksums_url: None,
                    signature_url: None,
                })
            })
            .collect())
    }
}

/// `/downloads/resources/21.0.13.1.2/…` → `21.0.13`. Java 8 says `8.x`:
/// `8.492.09.2` is its update 492.
fn java_version(major: &str, resource: &str) -> Option<Version> {
    let major: u64 = major.parse().ok()?;
    let full = resource
        .strip_prefix("/downloads/resources/")?
        .split('/')
        .next()?;
    let mut parts = full.split('.').map(|part| part.parse::<u64>().ok());
    if parts.next()?? != major {
        return None;
    }
    Some(Version::new(major, parts.next()??, parts.next()??))
}
