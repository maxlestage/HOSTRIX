//! Where Python, Bun, Deno, Java, Maven, Gradle, Rust and .NET are published for every Linux
//! distribution, each version with its checksum.
//!
//! - **Python**: the builds of the python-build-standalone project (those uv
//!   installs), that need nothing of the server but its libc;
//! - **Bun** and **Deno**: their packages in the registry of npm;
//! - **Java**: Amazon Corretto, an OpenJDK kept up to date for free: its
//!   newest build of each major version;
//! - **Maven** and **Gradle**: their projects, for the applications that do
//!   not bring their wrapper;
//! - **Rust**: the archives of its project: the compiler, Cargo, and the
//!   standard library, for this server and for the functions;
//! - **.NET**: the SDKs of Microsoft.

use async_trait::async_trait;
use base64::Engine as _;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::Deserialize;

use super::{Fetch, Layout, Part, Platform, Release, ReleaseSource};
use crate::{RuntimeRequest, Version};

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
                layout: Layout::Folder,
                parts: Vec::new(),
            });
        }
        Ok(found)
    }
}

/// The releases of a runtime, from its packages in the registry of npm: one
/// for each platform.
#[derive(Debug, Clone)]
pub struct NpmReleases {
    /// `https://registry.npmjs.org`.
    pub registry: String,
    /// The runtime.
    pub name: &'static str,
    /// Its packages for Linux, then for macOS: `x64`, then `arm64`.
    pub packages: [&'static str; 4],
}

impl NpmReleases {
    fn of(name: &'static str, packages: [&'static str; 4]) -> Self {
        NpmReleases {
            registry: "https://registry.npmjs.org".to_owned(),
            name,
            packages,
        }
    }

    /// Bun: for x64, the one that runs on every processor, those of the
    /// smallest servers too.
    pub fn bun() -> Self {
        Self::of(
            "Bun",
            [
                "@oven/bun-linux-x64-baseline",
                "@oven/bun-linux-aarch64",
                "@oven/bun-darwin-x64-baseline",
                "@oven/bun-darwin-aarch64",
            ],
        )
    }

    /// Deno.
    pub fn deno() -> Self {
        Self::of(
            "Deno",
            [
                "@deno/linux-x64-glibc",
                "@deno/linux-arm64-glibc",
                "@deno/darwin-x64",
                "@deno/darwin-arm64",
            ],
        )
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
impl ReleaseSource for NpmReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let [linux_x64, linux_arm, macos_x64, macos_arm] = self.packages;
        let package = match (platform.os, platform.arch) {
            ("linux", "x64") => linux_x64,
            ("linux", _) => linux_arm,
            (_, "x64") => macos_x64,
            _ => macos_arm,
        };
        let text = fetch.text(&format!("{}/{package}", self.registry)).await?;
        let package: NpmPackage = serde_json::from_str(&text).map_err(|e| {
            HostrixError::Unavailable(format!("the index of {} cannot be read: {e}", self.name))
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
                    layout: Layout::Folder,
                    parts: Vec::new(),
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
                    layout: Layout::Folder,
                    parts: Vec::new(),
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

/// The releases of Maven, from the repository its builds download from.
#[derive(Debug, Clone)]
pub struct MavenReleases {
    /// The folder of its releases.
    pub base: String,
}

impl Default for MavenReleases {
    fn default() -> Self {
        MavenReleases {
            base: "https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven".to_owned(),
        }
    }
}

#[async_trait]
impl ReleaseSource for MavenReleases {
    async fn releases(&self, fetch: &dyn Fetch, _: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch
            .text(&format!("{}/maven-metadata.xml", self.base))
            .await?;
        Ok(text
            .split("<version>")
            .skip(1)
            .filter_map(|said| said.split('<').next()?.trim().parse::<Version>().ok())
            // Before, there is no SHA-512.
            .filter(|version| version.is_stable() && *version >= Version::new(3, 6, 3))
            .map(|version| {
                let url = format!("{}/{version}/apache-maven-{version}-bin.tar.gz", self.base);
                Release {
                    version,
                    sha256: None,
                    checksums_url: Some(format!("{url}.sha512")),
                    url,
                    signature_url: None,
                    layout: Layout::Folder,
                    parts: Vec::new(),
                }
            })
            .collect())
    }
}

/// The releases of Gradle, from the list of its project.
#[derive(Debug, Clone)]
pub struct GradleReleases {
    /// The list, that gives the checksums.
    pub index: String,
}

impl Default for GradleReleases {
    fn default() -> Self {
        GradleReleases {
            index: "https://services.gradle.org/versions/all".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct GradleRelease {
    version: String,
    #[serde(default)]
    snapshot: bool,
    #[serde(default)]
    broken: bool,
    #[serde(default, rename = "downloadUrl")]
    url: String,
    #[serde(default)]
    checksum: Option<String>,
}

#[async_trait]
impl ReleaseSource for GradleReleases {
    async fn releases(&self, fetch: &dyn Fetch, _: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch.text(&self.index).await?;
        let list: Vec<GradleRelease> = serde_json::from_str(&text).map_err(|e| {
            HostrixError::Unavailable(format!("the index of Gradle cannot be read: {e}"))
        })?;
        Ok(list
            .into_iter()
            .filter(|release| !release.snapshot && !release.broken)
            .filter_map(|release| {
                Some(Release {
                    version: release.version.parse().ok().filter(Version::is_stable)?,
                    url: release.url,
                    sha256: Some(release.checksum.filter(|sum| sum.len() == 64)?),
                    checksums_url: None,
                    signature_url: None,
                    layout: Layout::Folder,
                    parts: Vec::new(),
                })
            })
            .collect())
    }
}

/// The releases of Rust, from the list of those its project ever published.
#[derive(Debug, Clone)]
pub struct RustReleases {
    /// `https://static.rust-lang.org`.
    pub base: String,
}

impl Default for RustReleases {
    fn default() -> Self {
        RustReleases {
            base: "https://static.rust-lang.org".to_owned(),
        }
    }
}

/// What the functions are compiled for (`[function]`), and since when Rust
/// publishes its standard library for it.
const FUNCTIONS: (&str, u64) = ("wasm32-wasip2", 82);

#[async_trait]
impl ReleaseSource for RustReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch.text(&format!("{}/manifests.txt", self.base)).await?;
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
        let host = format!("{arch}-{system}");
        // `…/dist/2026-10-15/channel-rust-1.99.1.toml`, and the same as
        // `1.99`, `stable`, `beta`…
        let versions: std::collections::BTreeSet<Version> = text
            .lines()
            .filter_map(|line| {
                line.rsplit_once("/channel-rust-")?
                    .1
                    .trim()
                    .strip_suffix(".toml")?
                    .parse::<Version>()
                    .ok()
            })
            .filter(|version| version.is_stable() && version.patch.is_some())
            .collect();
        Ok(versions
            .into_iter()
            .map(|version| {
                let part = |name: &str, target: &str| {
                    let url = format!("{}/dist/{name}-{version}-{target}.tar.gz", self.base);
                    Part {
                        checksums_url: format!("{url}.sha256"),
                        url,
                    }
                };
                let compiler = part("rustc", &host);
                let mut parts = vec![part("cargo", &host), part("rust-std", &host)];
                let (functions, since) = FUNCTIONS;
                if (version.major, version.minor) >= (1, Some(since)) {
                    parts.push(part("rust-std", functions));
                }
                Release {
                    version,
                    url: compiler.url,
                    sha256: None,
                    checksums_url: Some(compiler.checksums_url),
                    signature_url: None,
                    layout: Layout::Component,
                    parts,
                }
            })
            .collect())
    }
}

/// The SDKs of .NET, from the index of Microsoft: one list for each
/// `major.minor`, that gives the checksums.
#[derive(Debug, Clone)]
pub struct DotnetReleases {
    /// The list of the lists.
    pub index: String,
}

impl Default for DotnetReleases {
    fn default() -> Self {
        DotnetReleases {
            index:
                "https://builds.dotnet.microsoft.com/dotnet/release-metadata/releases-index.json"
                    .to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct DotnetIndex {
    #[serde(rename = "releases-index")]
    lines: Vec<DotnetLine>,
}

#[derive(Deserialize)]
struct DotnetLine {
    #[serde(rename = "channel-version")]
    channel: String,
    #[serde(rename = "latest-sdk")]
    newest: String,
    #[serde(rename = "releases.json")]
    releases: String,
}

#[derive(Deserialize)]
struct DotnetLineReleases {
    releases: Vec<DotnetRelease>,
}

#[derive(Deserialize)]
struct DotnetRelease {
    #[serde(default)]
    sdk: Option<DotnetSdk>,
    #[serde(default)]
    sdks: Option<Vec<DotnetSdk>>,
}

#[derive(Deserialize)]
struct DotnetSdk {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    files: Vec<DotnetFile>,
}

#[derive(Deserialize)]
struct DotnetFile {
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    hash: String,
}

impl DotnetReleases {
    async fn lines(&self, fetch: &dyn Fetch) -> HostrixResult<Vec<DotnetLine>> {
        let index: DotnetIndex = read(&fetch.text(&self.index).await?)?;
        Ok(index.lines)
    }

    async fn of(
        &self,
        lines: impl Iterator<Item = &DotnetLine>,
        fetch: &dyn Fetch,
        platform: Platform,
    ) -> HostrixResult<Vec<Release>> {
        let os = if platform.os == "darwin" {
            "osx"
        } else {
            platform.os
        };
        let file = format!("dotnet-sdk-{os}-{}.tar.gz", platform.arch);
        let mut found: Vec<Release> = Vec::new();
        for line in lines {
            let list: DotnetLineReleases = read(&fetch.text(&line.releases).await?)?;
            let sdks = list.releases.into_iter().flat_map(|release| {
                release
                    .sdks
                    .unwrap_or_default()
                    .into_iter()
                    .chain(release.sdk)
            });
            for sdk in sdks {
                let version = sdk.version.and_then(|v| v.parse::<Version>().ok());
                let Some(version) = version.filter(Version::is_stable) else {
                    continue;
                };
                let Some(file) = sdk.files.into_iter().find(|f| f.name == file) else {
                    continue;
                };
                if file.hash.len() == 128 && !found.iter().any(|known| known.version == version) {
                    found.push(Release {
                        version,
                        url: file.url,
                        sha256: Some(file.hash),
                        checksums_url: None,
                        signature_url: None,
                        layout: Layout::Root,
                        parts: Vec::new(),
                    });
                }
            }
        }
        Ok(found)
    }
}

fn read<T: serde::de::DeserializeOwned>(text: &str) -> HostrixResult<T> {
    serde_json::from_str(text)
        .map_err(|e| HostrixError::Unavailable(format!("the index of .NET cannot be read: {e}")))
}

#[async_trait]
impl ReleaseSource for DotnetReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let lines = self.lines(fetch).await?;
        self.of(lines.iter(), fetch, platform).await
    }

    async fn releases_for(
        &self,
        fetch: &dyn Fetch,
        platform: Platform,
        request: &RuntimeRequest,
    ) -> HostrixResult<Vec<Release>> {
        // More than a megabyte each: the one that has what is asked.
        let lines = self.lines(fetch).await?;
        let newest: Vec<Version> = lines
            .iter()
            .filter_map(|line| line.newest.parse().ok())
            .collect();
        let wanted = match request.resolve(&newest) {
            Some(version) => Some((version.major, version.minor)),
            None => (request.requirement.line()).map(|v| (v.major, v.minor.or(Some(0)))),
        };
        let has = |line: &&DotnetLine| {
            let of = line.channel.parse::<Version>().ok();
            of.map(|v| (v.major, v.minor)) == wanted
        };
        self.of(lines.iter().filter(has), fetch, platform).await
    }
}
