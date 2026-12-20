//! Installing runtimes, one directory per version:
//! `<root>/<runtime>/<version>/` with its `bin/`.
//!
//! - the version is chosen among the releases of a [`ReleaseSource`] for
//!   the platform of the server;
//! - the archive is downloaded next to its destination, its SHA-256
//!   compared with the published one **before** anything is extracted;
//! - it is extracted into a temporary directory (the top folder of the
//!   archive dropped, no path leaving the directory, no link pointing
//!   outside), then renamed into place in one step, with a `.complete`
//!   marker holding the checksum: a crash never leaves a half installed
//!   runtime that would be taken for a whole one;
//! - an installed version is reused; two builds asking for the same one
//!   at once download it once.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Runtime, RuntimeRequest, Version};

/// The marker of a complete installation.
pub const COMPLETE: &str = ".complete";

/// An operating system and a processor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Platform {
    /// `linux` or `darwin`.
    pub os: &'static str,
    /// `x64` or `arm64`.
    pub arch: &'static str,
}

impl Platform {
    /// The platform HOSTRIX runs on.
    pub fn current() -> Self {
        Platform {
            os: if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            },
            arch: if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "x64"
            },
        }
    }

    /// Linux on x86-64.
    pub const LINUX_X64: Platform = Platform {
        os: "linux",
        arch: "x64",
    };
}

/// A release of a runtime, for one platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// Its version.
    pub version: Version,
    /// Where its archive (`.tar.gz`) is.
    pub url: String,
    /// Its SHA-256, when the index gives it.
    pub sha256: Option<String>,
    /// Where the list of checksums is, when the index does not give it
    /// (`SHASUMS256.txt`).
    pub checksums_url: Option<String>,
}

impl Release {
    /// The name of the archive file.
    pub fn file_name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or(&self.url)
    }
}

/// Downloads.
#[async_trait]
pub trait Fetch: Send + Sync + std::fmt::Debug {
    /// The body of `url`, as text (indexes, checksum lists).
    async fn text(&self, url: &str) -> HostrixResult<String>;
    /// Writes the body of `url` into the file `dest`.
    async fn download(&self, url: &str, dest: &Path) -> HostrixResult<()>;
}

/// Where the releases of a runtime are listed.
#[async_trait]
pub trait ReleaseSource: Send + Sync + std::fmt::Debug {
    /// The releases of `runtime` for `platform`.
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>>;
}

/// A runtime ready to use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// The runtime.
    pub runtime: Runtime,
    /// Its version.
    pub version: Version,
    /// Where it is.
    pub home: PathBuf,
    /// Its programs, to put first in `PATH`.
    pub bin: PathBuf,
}

type Locks = Mutex<HashMap<(Runtime, String), Arc<tokio::sync::Mutex<()>>>>;

/// Installs runtimes under one directory.
#[derive(Debug, Clone)]
pub struct Installer {
    root: PathBuf,
    platform: Platform,
    fetch: Arc<dyn Fetch>,
    sources: HashMap<Runtime, Arc<dyn ReleaseSource>>,
    locks: Arc<Locks>,
}

fn sha256_of(path: &Path) -> HostrixResult<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Extracts the `.tar.gz` at `archive` into `dest`, dropping the top
/// folder of every path.
pub fn extract(archive: &Path, dest: &Path) -> HostrixResult<()> {
    let file = std::fs::File::open(archive)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(true);
    let refused = |what: &str| HostrixError::invalid(format!("the archive is refused: {what}"));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let mut parts = path.components();
        match parts.next() {
            Some(Component::Normal(_)) => {}
            Some(Component::CurDir) => {
                // `./node-v22/bin/node`: drop the `.` and the folder.
                parts.next();
            }
            _ => return Err(refused(&format!("{} is not relative", path.display()))),
        }
        let inner: PathBuf = parts.as_path().to_path_buf();
        if inner.as_os_str().is_empty() {
            continue;
        }
        if inner
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(refused(&format!("{} leaves the directory", path.display())));
        }
        if let Some(target) = entry.link_name()? {
            // A link must stay inside: relative, and not climbing above.
            let depth = inner.components().count() as isize - 1;
            let mut level = 0isize;
            for component in target.components() {
                match component {
                    Component::ParentDir => level -= 1,
                    Component::Normal(_) => level += 1,
                    Component::CurDir => {}
                    _ => return Err(refused(&format!("the link {} is absolute", path.display()))),
                }
                if depth + level < 0 {
                    return Err(refused(&format!(
                        "the link {} points outside",
                        path.display()
                    )));
                }
            }
        }
        let target = dest.join(&inner);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        entry.unpack(&target)?;
    }
    Ok(())
}

impl Installer {
    /// Installs under `root`, downloading with `fetch`.
    pub fn new(root: impl Into<PathBuf>, fetch: Arc<dyn Fetch>) -> Self {
        Installer {
            root: root.into(),
            platform: Platform::current(),
            fetch,
            sources: HashMap::new(),
            locks: Arc::default(),
        }
    }

    /// The same installer, for another platform.
    pub fn for_platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    /// The same installer, listing the releases of `runtime` with `source`.
    pub fn with_source(mut self, runtime: Runtime, source: Arc<dyn ReleaseSource>) -> Self {
        self.sources.insert(runtime, source);
        self
    }

    /// Whether this installer knows where to find `runtime`.
    pub fn installs(&self, runtime: Runtime) -> bool {
        self.sources.contains_key(&runtime)
    }

    fn home(&self, runtime: Runtime, version: &Version) -> PathBuf {
        self.root.join(runtime.name()).join(version.to_string())
    }

    fn ready(&self, runtime: Runtime, version: &Version) -> Option<Installed> {
        let home = self.home(runtime, version);
        home.join(COMPLETE).is_file().then(|| Installed {
            runtime,
            version: version.clone(),
            bin: home.join("bin"),
            home,
        })
    }

    /// The versions of `runtime` already installed, the newest first.
    pub fn installed(&self, runtime: Runtime) -> Vec<Version> {
        let mut found: Vec<Version> = std::fs::read_dir(self.root.join(runtime.name()))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.path().join(COMPLETE).is_file())
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect();
        found.sort();
        found.reverse();
        found
    }

    /// Makes the version `request` asks for ready, and says where it is.
    pub async fn install(&self, request: &RuntimeRequest) -> HostrixResult<Installed> {
        let runtime = request.runtime;
        // An installed version that fits is used without asking the network.
        let local = self.installed(runtime);
        let pinned = request.requirement.to_string();
        if let Some(version) = request.resolve(&local)
            && (pinned.parse::<Version>().is_ok() || request.requirement.channel().is_some())
            && let Some(found) = self.ready(runtime, version)
        {
            return Ok(found);
        }
        let source = self.sources.get(&runtime).ok_or_else(|| {
            HostrixError::NotImplemented(format!("HOSTRIX does not install {runtime} yet"))
        })?;
        let releases = match source.releases(self.fetch.as_ref(), self.platform).await {
            Ok(releases) => releases,
            Err(error) => {
                // Offline: a version already here that fits will do.
                if let Some(found) = request
                    .resolve(&local)
                    .and_then(|version| self.ready(runtime, version))
                {
                    tracing::warn!(%runtime, %error, version = %found.version, "the index cannot be read: using an installed version");
                    return Ok(found);
                }
                return Err(error);
            }
        };
        let versions: Vec<Version> = releases.iter().map(|r| r.version.clone()).collect();
        let version = request.resolve(&versions).ok_or_else(|| {
            HostrixError::not_found(
                "runtime version",
                format!("{runtime} {} ({})", request.requirement, request.source),
            )
        })?;
        let release = releases
            .iter()
            .find(|r| &r.version == version)
            .ok_or_else(|| HostrixError::other("a resolved version has no release"))?;

        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
            Arc::clone(locks.entry((runtime, version.to_string())).or_default())
        };
        let _guard = lock.lock().await;
        if let Some(found) = self.ready(runtime, version) {
            return Ok(found);
        }
        self.put_in_place(runtime, release).await
    }

    async fn put_in_place(&self, runtime: Runtime, release: &Release) -> HostrixResult<Installed> {
        let expected = match &release.sha256 {
            Some(sum) => sum.to_ascii_lowercase(),
            None => {
                let url = release.checksums_url.as_deref().ok_or_else(|| {
                    HostrixError::invalid(format!("{} has no published checksum", release.url))
                })?;
                let sums = self.fetch.text(url).await?;
                sums.lines()
                    .find_map(|line| {
                        let (sum, name) = line.split_once(char::is_whitespace)?;
                        (name.trim().trim_start_matches('*') == release.file_name())
                            .then(|| sum.to_ascii_lowercase())
                    })
                    .ok_or_else(|| {
                        HostrixError::invalid(format!("{} is not in {url}", release.file_name()))
                    })?
            }
        };
        let parent = self.root.join(runtime.name());
        tokio::fs::create_dir_all(&parent).await?;
        let version = release.version.to_string();
        let archive = parent.join(format!(".{version}.download"));
        let staging = parent.join(format!(".{version}.partial"));
        let cleanup = || async {
            let _ = tokio::fs::remove_file(&archive).await;
            let _ = tokio::fs::remove_dir_all(&staging).await;
        };
        cleanup().await;

        if let Err(error) = self.fetch.download(&release.url, &archive).await {
            cleanup().await;
            return Err(error);
        }
        let (archive_path, staging_path) = (archive.clone(), staging.clone());
        let checked = tokio::task::spawn_blocking(move || -> HostrixResult<String> {
            let actual = sha256_of(&archive_path)?;
            if actual != expected {
                return Err(HostrixError::invalid(format!(
                    "the checksum of the download does not match: expected {expected}, got {actual}"
                )));
            }
            std::fs::create_dir_all(&staging_path)?;
            extract(&archive_path, &staging_path)?;
            std::fs::write(staging_path.join(COMPLETE), &actual)?;
            Ok(actual)
        })
        .await
        .map_err(|e| HostrixError::other(format!("the installation failed: {e}")))?;
        if let Err(error) = checked {
            cleanup().await;
            return Err(error);
        }
        let home = self.home(runtime, &release.version);
        let _ = tokio::fs::remove_dir_all(&home).await;
        tokio::fs::rename(&staging, &home).await?;
        let _ = tokio::fs::remove_file(&archive).await;
        tracing::info!(%runtime, version = %release.version, "runtime installed");
        Ok(Installed {
            runtime,
            version: release.version.clone(),
            bin: home.join("bin"),
            home,
        })
    }
}

/// The releases of Node.js, from `nodejs.org/dist/index.json`; the
/// checksums from the `SHASUMS256.txt` of each version.
#[derive(Debug, Clone)]
pub struct NodeReleases {
    /// `https://nodejs.org/dist`.
    pub base: String,
}

impl Default for NodeReleases {
    fn default() -> Self {
        NodeReleases {
            base: "https://nodejs.org/dist".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct NodeIndexEntry {
    version: String,
    #[serde(default)]
    files: Vec<String>,
}

#[async_trait]
impl ReleaseSource for NodeReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch.text(&format!("{}/index.json", self.base)).await?;
        let index: Vec<NodeIndexEntry> = serde_json::from_str(&text).map_err(|e| {
            HostrixError::Unavailable(format!("the Node.js index cannot be read: {e}"))
        })?;
        let tag = format!("{}-{}", platform.os, platform.arch);
        let file_tag = if platform.os == "darwin" {
            format!("osx-{}-tar", platform.arch)
        } else {
            tag.clone()
        };
        Ok(index
            .into_iter()
            .filter(|entry| entry.files.contains(&file_tag))
            .filter_map(|entry| {
                let version: Version = entry.version.parse().ok()?;
                let name = format!("node-{}-{tag}.tar.gz", entry.version);
                Some(Release {
                    version,
                    url: format!("{}/{}/{name}", self.base, entry.version),
                    sha256: None,
                    checksums_url: Some(format!("{}/{}/SHASUMS256.txt", self.base, entry.version)),
                })
            })
            .collect())
    }
}

/// The releases of Go, from `go.dev/dl/?mode=json&include=all`, which
/// gives the checksums.
#[derive(Debug, Clone)]
pub struct GoReleases {
    /// `https://go.dev/dl`.
    pub base: String,
}

impl Default for GoReleases {
    fn default() -> Self {
        GoReleases {
            base: "https://go.dev/dl".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct GoRelease {
    version: String,
    stable: bool,
    files: Vec<GoFile>,
}

#[derive(Deserialize)]
struct GoFile {
    filename: String,
    os: String,
    arch: String,
    kind: String,
    sha256: String,
}

#[async_trait]
impl ReleaseSource for GoReleases {
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>> {
        let text = fetch
            .text(&format!("{}/?mode=json&include=all", self.base))
            .await?;
        let index: Vec<GoRelease> = serde_json::from_str(&text)
            .map_err(|e| HostrixError::Unavailable(format!("the Go index cannot be read: {e}")))?;
        let arch = if platform.arch == "x64" {
            "amd64"
        } else {
            platform.arch
        };
        Ok(index
            .into_iter()
            .filter(|r| r.stable)
            .filter_map(|r| {
                let version: Version = r.version.strip_prefix("go")?.parse().ok()?;
                let file = r
                    .files
                    .into_iter()
                    .find(|f| f.os == platform.os && f.arch == arch && f.kind == "archive")?;
                Some(Release {
                    version,
                    url: format!("{}/{}", self.base, file.filename),
                    sha256: Some(file.sha256),
                    checksums_url: None,
                })
            })
            .collect())
    }
}

/// A fixed list of releases: for tests, and for a server without access to
/// the indexes (simulated sources until the VPS is there).
#[derive(Debug, Clone, Default)]
pub struct FixedReleases(pub Vec<Release>);

#[async_trait]
impl ReleaseSource for FixedReleases {
    async fn releases(
        &self,
        _fetch: &dyn Fetch,
        _platform: Platform,
    ) -> HostrixResult<Vec<Release>> {
        Ok(self.0.clone())
    }
}

/// Downloads over HTTPS.
#[derive(Debug, Clone)]
pub struct HttpFetch {
    client: reqwest::Client,
}

impl HttpFetch {
    /// A client presenting itself as HOSTRIX.
    pub fn new() -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| HostrixError::other(format!("cannot make the HTTP client: {e}")))?;
        Ok(HttpFetch { client })
    }

    async fn get(&self, url: &str) -> HostrixResult<reqwest::Response> {
        if !url.starts_with("https://") {
            return Err(HostrixError::invalid(format!("{url} is not https://")));
        }
        let answer = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{url}: {e}")))?;
        match answer.status().as_u16() {
            200 => Ok(answer),
            404 => Err(HostrixError::not_found("download", url)),
            status => Err(HostrixError::Unavailable(format!(
                "{url} answered {status}"
            ))),
        }
    }
}

#[async_trait]
impl Fetch for HttpFetch {
    async fn text(&self, url: &str) -> HostrixResult<String> {
        self.get(url)
            .await?
            .text()
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{url}: {e}")))
    }

    async fn download(&self, url: &str, dest: &Path) -> HostrixResult<()> {
        use tokio::io::AsyncWriteExt as _;
        let mut answer = self.get(url).await?;
        let mut file = tokio::fs::File::create(dest).await?;
        while let Some(chunk) = answer
            .chunk()
            .await
            .map_err(|e| HostrixError::Unavailable(format!("{url}: {e}")))?
        {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }
}
