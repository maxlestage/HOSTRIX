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
//!   at once download it once;
//! - a runtime published without an index ([`BucketReleases`]: Rythme,
//!   Facile) is taken from its newest release, or the version asked, and its
//!   version read from its program once unpacked.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod libraries;
pub mod lifecycle;
pub mod offline;
pub mod sources;

use crate::{Runtime, RuntimeRequest, Version};

/// The marker of a complete installation.
pub const COMPLETE: &str = ".complete";

/// The marker of an installation whose list of checksums was signed: the
/// fingerprint of the key that signed it.
pub const SIGNED: &str = ".signed";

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
    /// Its SHA-256, when the index gives it (or its SHA-512, longer).
    pub sha256: Option<String>,
    /// Where the list of checksums is, when the index does not give it
    /// (`SHASUMS256.txt`).
    pub checksums_url: Option<String>,
    /// Where the signature of that list is, when its publishers sign it
    /// (`SHASUMS256.txt.sig`).
    #[serde(default)]
    pub signature_url: Option<String>,
    /// How its archives are made.
    #[serde(default)]
    pub layout: Layout,
    /// The other archives it is made of, unpacked over the first.
    #[serde(default)]
    pub parts: Vec<Part>,
}

/// An archive that goes with the one of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// Where it is.
    pub url: String,
    /// Where its checksum is.
    pub checksums_url: String,
}

/// Where the files of a runtime are in its archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Layout {
    /// In one folder (`node-v24.1.0-linux-x64/bin/node`).
    #[default]
    Folder,
    /// In the folder of a component, in one folder (Rust).
    Component,
    /// At the root, its program among them: linked from `bin/` (.NET).
    Root,
    /// Programs alone, that go in `bin/` (Rythme, Facile).
    Programs,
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

    /// The body of `url`, as bytes (a signature).
    async fn bytes(&self, url: &str) -> HostrixResult<Vec<u8>> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let file = std::env::temp_dir().join(format!(
            "hostrix-fetch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let read = match self.download(url, &file).await {
            Ok(()) => std::fs::read(&file).map_err(HostrixError::from),
            Err(error) => Err(error),
        };
        let _ = std::fs::remove_file(&file);
        read
    }
}

/// Where the releases of a runtime are listed.
#[async_trait]
pub trait ReleaseSource: Send + Sync + std::fmt::Debug {
    /// The releases of `runtime` for `platform`.
    async fn releases(&self, fetch: &dyn Fetch, platform: Platform) -> HostrixResult<Vec<Release>>;

    /// Those among which `request` finds its version, when all are long to
    /// list.
    async fn releases_for(
        &self,
        fetch: &dyn Fetch,
        platform: Platform,
        request: &RuntimeRequest,
    ) -> HostrixResult<Vec<Release>> {
        let _ = request;
        self.releases(fetch, platform).await
    }

    /// For a source without an index: where its newest release is (or
    /// `version`), for `platform`. `None`: [`ReleaseSource::releases`] lists
    /// them.
    fn unlisted(&self, platform: Platform, version: Option<&Version>) -> Option<Unlisted> {
        let _ = (platform, version);
        None
    }
}

/// A release found without an index: its archive holds its programs at its
/// root, and its version is what its program says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlisted {
    /// Where its archive (`.tar.gz`) is.
    pub url: String,
    /// Where its `SHA256SUMS` is.
    pub checksums_url: String,
    /// The program that says the version (`rythme`).
    pub program: String,
    /// Its arguments for that (`--version`).
    pub version_args: Vec<String>,
}

/// The releases of a runtime kept in a bucket without an index, as Rythme
/// and Facile publish theirs: `<base>/latest/<name>-<os>-<arch>.tar.gz` and
/// `<base>/v<version>/…`, each folder with its `SHA256SUMS`, each archive
/// holding the program alone.
#[derive(Debug, Clone)]
pub struct BucketReleases {
    /// The folder of the releases (`https://…/releases`).
    pub base: String,
    /// The name of the archives and of the program (`rythme`).
    pub name: String,
    /// The arguments that make the program say its version.
    pub version_args: Vec<String>,
}

/// Where Rythme and Facile are published.
pub const RYTHME_FACILE_BUCKET: &str = "https://pub-557c67d3ac8344c8a14acaf22f106562.r2.dev";

impl BucketReleases {
    /// Rythme, from `bucket` (`…/releases/`).
    pub fn rythme(bucket: &str) -> Self {
        BucketReleases {
            base: format!("{}/releases", bucket.trim_end_matches('/')),
            name: "rythme".to_owned(),
            version_args: vec!["--version".to_owned()],
        }
    }

    /// Facile, from `bucket` (`…/facile/`).
    pub fn facile(bucket: &str) -> Self {
        BucketReleases {
            base: format!("{}/facile", bucket.trim_end_matches('/')),
            name: "facile".to_owned(),
            version_args: vec!["version".to_owned()],
        }
    }
}

#[async_trait]
impl ReleaseSource for BucketReleases {
    async fn releases(
        &self,
        _fetch: &dyn Fetch,
        _platform: Platform,
    ) -> HostrixResult<Vec<Release>> {
        Ok(Vec::new())
    }

    fn unlisted(&self, platform: Platform, version: Option<&Version>) -> Option<Unlisted> {
        let os = if platform.os == "darwin" {
            "macos"
        } else {
            platform.os
        };
        let arch = if platform.arch == "x64" {
            "x86_64"
        } else {
            platform.arch
        };
        let folder = version.map_or_else(|| "latest".to_owned(), |v| format!("v{v}"));
        let base = format!("{}/{folder}", self.base);
        Some(Unlisted {
            url: format!("{base}/{}-{os}-{arch}.tar.gz", self.name),
            checksums_url: format!("{base}/SHA256SUMS"),
            program: self.name.clone(),
            version_args: self.version_args.clone(),
        })
    }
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
    keyrings: HashMap<Runtime, crate::signature::Keyring>,
    locks: Arc<Locks>,
    clock: Option<Arc<dyn hostrix_core::clock::Clock>>,
    /// The root of the server, where its libraries are.
    system: PathBuf,
}

fn sha256_of(path: &Path) -> HostrixResult<String> {
    hash_of::<Sha256>(path)
}

/// The checksum of the file at `path`, in hexadecimal.
fn hash_of<D: Digest>(path: &Path) -> HostrixResult<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = D::new();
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
    unpack(archive, dest, 1)
}

/// Extracts `archive` into `dest` as it is, its top entries included (an
/// archive holding programs alone), with the checks of [`extract`].
pub fn extract_whole(archive: &Path, dest: &Path) -> HostrixResult<()> {
    unpack(archive, dest, 0)
}

/// Extracts the `.zip` at `archive` into `dest`, without the first `above`
/// folders of every path. Links are refused: Gradle has none.
fn unzip(archive: &Path, dest: &Path, above: usize) -> HostrixResult<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let refused = |what: &str| HostrixError::invalid(format!("the archive is refused: {what}"));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)
        .map_err(|error| refused(&error.to_string()))?;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| refused(&error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| refused(&error.to_string()))?
            .into_owned();
        let inner = within(Path::new(&name), above)
            .ok_or_else(|| refused(&format!("{name} leaves the directory")))?;
        if entry.is_symlink() {
            return Err(refused(&format!("{name} is a link")));
        }
        if inner.as_os_str().is_empty() {
            continue;
        }
        let target = dest.join(&inner);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::io::copy(&mut entry, &mut std::fs::File::create(&target)?)?;
        let mode = entry.unix_mode().unwrap_or(0o644) & 0o755;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Whether the file at `path` is a `.zip`, by its first bytes.
fn is_zip(path: &Path) -> HostrixResult<bool> {
    let mut start = Vec::new();
    std::fs::File::open(path)?.take(4).read_to_end(&mut start)?;
    Ok(start == b"PK\x03\x04")
}

/// `path` without its first `above` folders, when it stays where it is put;
/// empty for those folders themselves.
fn within(path: &Path, above: usize) -> Option<PathBuf> {
    let mut parts = path.components().peekable();
    // `./node-v22/bin/node`
    while parts.next_if_eq(&Component::CurDir).is_some() {}
    let inside: PathBuf = parts.clone().skip(above).collect();
    parts
        .all(|part| matches!(part, Component::Normal(_)))
        .then_some(inside)
}

fn unpack(archive: &Path, dest: &Path, above: usize) -> HostrixResult<()> {
    let file = std::fs::File::open(archive)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(true);
    let refused = |what: &str| HostrixError::invalid(format!("the archive is refused: {what}"));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let inner = within(&path, above)
            .ok_or_else(|| refused(&format!("{} leaves the directory", path.display())))?;
        if inner.as_os_str().is_empty() {
            continue;
        }
        // The same file twice (.NET): the first is said from the root of the
        // archive.
        if entry.header().entry_type().is_hard_link() {
            let first = entry
                .link_name()?
                .and_then(|first| within(&first, above))
                .filter(|first| !first.as_os_str().is_empty())
                .ok_or_else(|| refused(&format!("the link {} points outside", path.display())))?;
            let target = dest.join(&inner);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::hard_link(dest.join(first), target)?;
            continue;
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

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> HostrixResult<T> + Send + 'static,
) -> HostrixResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| HostrixError::other(format!("the installation failed: {e}")))?
}

/// Unpacks `archive` into `staging` once its checksum is the one `expected`:
/// its SHA-256.
fn checked(
    archive: &Path,
    expected: &str,
    staging: &Path,
    layout: Layout,
) -> HostrixResult<String> {
    let sha256 = sha256_of(archive)?;
    // A SHA-512 is twice as long: some publish that one.
    let actual = if expected.len() == 128 {
        hash_of::<sha2::Sha512>(archive)?
    } else {
        sha256.clone()
    };
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(HostrixError::invalid(format!(
            "the checksum of the download does not match: expected {expected}, got {actual}"
        )));
    }
    let (above, folder) = match layout {
        Layout::Folder => (1, staging.to_path_buf()),
        Layout::Component => (2, staging.to_path_buf()),
        Layout::Root => (0, staging.to_path_buf()),
        Layout::Programs => (0, staging.join("bin")),
    };
    std::fs::create_dir_all(&folder)?;
    if is_zip(archive)? {
        unzip(archive, &folder, above)?;
    } else {
        unpack(archive, &folder, above)?;
    }
    Ok(sha256)
}

/// The programs of `runtime` that are at the root of `home` (.NET, Deno), in
/// its `bin/`.
fn link_programs(runtime: Runtime, home: &Path) -> HostrixResult<()> {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin)?;
    for tool in crate::provider::tools_of(runtime) {
        if home.join(tool).is_file() && !bin.join(tool).exists() {
            std::os::unix::fs::symlink(Path::new("..").join(tool), bin.join(tool))?;
        }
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
            keyrings: HashMap::new(),
            locks: Arc::default(),
            clock: None,
            system: PathBuf::from("/"),
        }
    }

    /// Installs under `root` what HOSTRIX installs, each runtime from its
    /// publisher: Node.js (its checksums signed by its releasers), Go, those
    /// of [`sources`] (Python, Bun, Deno, Java, Maven, Gradle, Rust, .NET), and Rythme and Facile from `rythme_facile`.
    pub fn published(root: impl Into<PathBuf>, rythme_facile: &str) -> HostrixResult<Self> {
        Ok(Installer::new(root, Arc::new(HttpFetch::new()?))
            .with_source(Runtime::Node, Arc::new(NodeReleases::default()))
            .with_keyring(Runtime::Node, crate::signature::Keyring::node()?)
            .with_source(Runtime::Go, Arc::new(GoReleases::default()))
            .with_source(
                Runtime::Python,
                Arc::new(sources::PythonReleases::default()),
            )
            .with_source(Runtime::Bun, Arc::new(sources::NpmReleases::bun()))
            .with_source(Runtime::Deno, Arc::new(sources::NpmReleases::deno()))
            .with_source(Runtime::Java, Arc::new(sources::JavaReleases::default()))
            .with_source(Runtime::Maven, Arc::new(sources::MavenReleases::default()))
            .with_source(
                Runtime::Gradle,
                Arc::new(sources::GradleReleases::default()),
            )
            .with_source(Runtime::Rust, Arc::new(sources::RustReleases::default()))
            .with_source(
                Runtime::Dotnet,
                Arc::new(sources::DotnetReleases::default()),
            )
            .with_source(
                Runtime::Rythme,
                Arc::new(BucketReleases::rythme(rythme_facile)),
            )
            .with_source(
                Runtime::Facile,
                Arc::new(BucketReleases::facile(rythme_facile)),
            ))
    }

    /// The same installer, for another platform.
    pub fn for_platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    /// The same installer, for a server whose libraries are under `root`.
    pub fn on_system(mut self, root: impl Into<PathBuf>) -> Self {
        self.system = root.into();
        self
    }

    /// The library `version` of `runtime` asks for and the server lacks.
    fn lacks(&self, runtime: Runtime, version: &Version) -> Option<&'static str> {
        libraries::asked_by(runtime, version)
            .filter(|_| self.platform.os == "linux")
            .filter(|name| !libraries::has(&self.system, name))
    }

    /// What keeps this server from having what `request` asks for, when it is
    /// known before anything is downloaded.
    pub(crate) fn hindered(&self, request: &RuntimeRequest) -> Option<String> {
        if request.runtime != Runtime::Rust {
            return None;
        }
        if let Some(channel) = request.requirement.channel() {
            return Some(format!(
                "HOSTRIX installs its stable versions, not {channel}"
            ));
        }
        (!libraries::links(&self.system)).then(|| libraries::LINKS.to_owned())
    }

    /// What the programs of `runtime` are told, to run on this server.
    pub(crate) fn environment(&self, runtime: Runtime) -> BTreeMap<String, String> {
        let mut told = BTreeMap::new();
        if runtime == Runtime::Dotnet && !libraries::has(&self.system, libraries::ICU) {
            // It would not start: dates and names are written in one way.
            told.insert(
                "DOTNET_SYSTEM_GLOBALIZATION_INVARIANT".to_owned(),
                "1".to_owned(),
            );
        }
        told
    }

    /// The same installer, listing the releases of `runtime` with `source`.
    pub fn with_source(mut self, runtime: Runtime, source: Arc<dyn ReleaseSource>) -> Self {
        self.sources.insert(runtime, source);
        self
    }

    /// Where the runtimes are installed.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The same installer, its runtimes in `root` instead.
    pub fn rooted_at(&self, root: impl Into<PathBuf>) -> Self {
        Installer {
            root: root.into(),
            ..self.clone()
        }
    }

    /// The same installer, the lists of checksums of `runtime` trusted only
    /// when one of the keys of `keyring` signed them.
    pub fn with_keyring(mut self, runtime: Runtime, keyring: crate::signature::Keyring) -> Self {
        self.keyrings.insert(runtime, keyring);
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

    /// The versions of `runtime` installed and usable (not held back), the
    /// newest first.
    pub fn installed(&self, runtime: Runtime) -> Vec<Version> {
        self.every_installed(runtime)
            .into_iter()
            .filter(|version| !self.is_held(runtime, version))
            .collect()
    }

    /// Makes the version `request` asks for ready, and says where it is.
    pub async fn install(&self, request: &RuntimeRequest) -> HostrixResult<Installed> {
        self.install_with(request, true).await
    }

    /// Installs the newest version `request` accepts, even when an installed
    /// one fits (an update).
    pub(crate) async fn install_fresh(&self, request: &RuntimeRequest) -> HostrixResult<Installed> {
        self.install_with(request, false).await
    }

    async fn install_with(
        &self,
        request: &RuntimeRequest,
        reuse: bool,
    ) -> HostrixResult<Installed> {
        let runtime = request.runtime;
        // An installed version that fits is used without asking the network.
        let local = self.installed(runtime);
        let pinned = request.requirement.to_string();
        if reuse
            && let Some(version) = request.resolve(&local)
            && (pinned.parse::<Version>().is_ok() || request.requirement.channel().is_some())
            && let Some(found) = self.ready(runtime, version)
        {
            return Ok(found);
        }
        let source = self.sources.get(&runtime).ok_or_else(|| {
            HostrixError::NotImplemented(format!("HOSTRIX does not install {runtime} yet"))
        })?;
        if source.unlisted(self.platform, None).is_some() {
            return self
                .install_unlisted(request, source.as_ref(), &local, reuse)
                .await;
        }
        let releases = match source
            .releases_for(self.fetch.as_ref(), self.platform, request)
            .await
        {
            Ok(releases) => releases,
            // Offline: a version already here that fits, its files checked, or
            // a refusal that says why.
            Err(error) if offline::unreachable(&error) => return self.offline(request, &error),
            Err(error) => return Err(error),
        };
        // A version held back is not chosen again.
        let versions: Vec<Version> = releases
            .iter()
            .map(|r| r.version.clone())
            .filter(|v| !self.is_held(runtime, v))
            .collect();
        // Nor one that would not start here, when another is accepted.
        let (starting, not): (Vec<Version>, Vec<Version>) = versions
            .into_iter()
            .partition(|v| self.lacks(runtime, v).is_none());
        let version = request.resolve(&starting).ok_or_else(|| {
            let asked = format!("{runtime} {} ({})", request.requirement, request.source);
            let lacking = request
                .resolve(&not)
                .and_then(|version| Some((version, self.lacks(runtime, version)?)));
            match lacking {
                Some((version, library)) => HostrixError::Unavailable(format!(
                    "{asked}: {runtime} {version} does not start without {library}, that this \
                     server does not have: {}",
                    libraries::how(library)
                )),
                None => HostrixError::not_found("runtime version", asked),
            }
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
        let (expected, signed_by) = match &release.sha256 {
            Some(sum) => (sum.to_ascii_lowercase(), None),
            None => {
                let url = release.checksums_url.as_deref().ok_or_else(|| {
                    HostrixError::invalid(format!("{} has no published checksum", release.url))
                })?;
                self.signed_sum(
                    runtime,
                    url,
                    release.signature_url.as_deref(),
                    release.file_name(),
                )
                .await?
            }
        };
        let mut archives = vec![(release.url.clone(), expected)];
        for part in &release.parts {
            let file = part.url.rsplit('/').next().unwrap_or(&part.url);
            let sum = self.published_sum(&part.checksums_url, file).await?;
            archives.push((part.url.clone(), sum));
        }
        let staging = self
            .unpacked(
                runtime,
                &release.version.to_string(),
                archives,
                release.layout,
            )
            .await?;
        if let Some(signer) = &signed_by {
            std::fs::write(staging.join(SIGNED), signer)?;
        }
        self.settle(runtime, &release.version, &staging).await
    }

    /// The SHA-256 of `file` in the list of checksums at `url`, the list
    /// first checked against its signature at `signature_url` when its
    /// publishers sign it and their keys are known: the sum, and who signed.
    async fn signed_sum(
        &self,
        runtime: Runtime,
        url: &str,
        signature_url: Option<&str>,
        file: &str,
    ) -> HostrixResult<(String, Option<String>)> {
        let sums = self.fetch.text(url).await?;
        let signed_by = match (signature_url, self.keyrings.get(&runtime)) {
            (Some(signature_url), Some(keyring)) => {
                let signature = self.fetch.bytes(signature_url).await.map_err(|error| {
                    HostrixError::invalid(format!(
                        "the signature of {url} cannot be fetched ({error}): not installed"
                    ))
                })?;
                Some(keyring.verify(sums.as_bytes(), &signature)?)
            }
            _ => None,
        };
        Ok((Self::sum_in(&sums, url, file)?, signed_by))
    }

    /// The SHA-256 of `file` in the list of checksums at `url`.
    async fn published_sum(&self, url: &str, file: &str) -> HostrixResult<String> {
        let sums = self.fetch.text(url).await?;
        Self::sum_in(&sums, url, file)
    }

    fn sum_in(sums: &str, url: &str, file: &str) -> HostrixResult<String> {
        // Some publish it alone (Maven): the name of its file says of what.
        let alone = sums.trim();
        if matches!(alone.len(), 64 | 128)
            && alone.chars().all(|c| c.is_ascii_hexdigit())
            && url
                .rsplit('/')
                .next()
                .is_some_and(|name| name.starts_with(file))
        {
            return Ok(alone.to_ascii_lowercase());
        }
        sums.lines()
            .find_map(|line| {
                let (sum, name) = line.split_once(char::is_whitespace)?;
                (name.trim().trim_start_matches('*') == file).then(|| sum.to_ascii_lowercase())
            })
            .ok_or_else(|| HostrixError::invalid(format!("{file} is not in {url}")))
    }

    /// Downloads `archives` next to the installations of `runtime`, compares
    /// the SHA-256 of each with the one beside it, and unpacks them, made as
    /// `layout` says, into a staging directory marked complete: where it is.
    async fn unpacked(
        &self,
        runtime: Runtime,
        label: &str,
        archives: Vec<(String, String)>,
        layout: Layout,
    ) -> HostrixResult<PathBuf> {
        let parent = self.root.join(runtime.name());
        tokio::fs::create_dir_all(&parent).await?;
        let archive = parent.join(format!(".{label}.download"));
        let staging = parent.join(format!(".{label}.partial"));
        let _ = tokio::fs::remove_file(&archive).await;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let made = async {
            let mut sums = Vec::new();
            for (url, expected) in archives {
                self.fetch.download(&url, &archive).await?;
                let (archive, staging) = (archive.clone(), staging.clone());
                sums.push(blocking(move || checked(&archive, &expected, &staging, layout)).await?);
            }
            let staging = staging.clone();
            blocking(move || {
                if layout != Layout::Programs {
                    link_programs(runtime, &staging)?;
                }
                // The list of its files, to check them when the source is out
                // of reach.
                offline::write_files(&staging)?;
                let sum = sums.first().map_or("", String::as_str);
                Ok(std::fs::write(staging.join(COMPLETE), sum)?)
            })
            .await
        }
        .await;
        let _ = tokio::fs::remove_file(&archive).await;
        match made {
            Ok(()) => Ok(staging),
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                Err(error)
            }
        }
    }

    /// Renames `staging` into the place of `runtime` `version`.
    async fn settle(
        &self,
        runtime: Runtime,
        version: &Version,
        staging: &Path,
    ) -> HostrixResult<Installed> {
        let home = self.home(runtime, version);
        let sha256 = std::fs::read_to_string(staging.join(COMPLETE))
            .ok()
            .map(|s| s.trim().to_owned());
        let _ = tokio::fs::remove_dir_all(&home).await;
        tokio::fs::rename(staging, &home).await?;
        tracing::info!(%runtime, %version, "runtime installed");
        self.record(lifecycle::Action::Installed, runtime, version, sha256, "");
        Ok(Installed {
            runtime,
            version: version.clone(),
            bin: home.join("bin"),
            home,
        })
    }

    /// A runtime whose source has no index: an installed version that fits
    /// is used as it is (a newer one comes when it is asked for); otherwise
    /// the version asked, or else the newest, is downloaded, and its version
    /// read from its program.
    async fn install_unlisted(
        &self,
        request: &RuntimeRequest,
        source: &dyn ReleaseSource,
        local: &[Version],
        reuse: bool,
    ) -> HostrixResult<Installed> {
        let runtime = request.runtime;
        if reuse
            && let Some(found) = request
                .resolve(local)
                .and_then(|version| self.ready(runtime, version))
        {
            return Ok(found);
        }
        // A whole version (`2.2.0`) has its folder; `2.2` is the newest, if it fits.
        let exact = request
            .requirement
            .to_string()
            .parse::<Version>()
            .ok()
            .filter(|v| v.patch.is_some());
        let unlisted = source
            .unlisted(self.platform, exact.as_ref())
            .ok_or_else(|| HostrixError::other(format!("{runtime} has no release")))?;
        let label = exact
            .as_ref()
            .map_or_else(|| "latest".to_owned(), Version::to_string);
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
            Arc::clone(locks.entry((runtime, label.clone())).or_default())
        };
        let _guard = lock.lock().await;
        // Installed meanwhile by another build.
        if reuse
            && let Some(found) = request
                .resolve(&self.installed(runtime))
                .and_then(|version| self.ready(runtime, version))
        {
            return Ok(found);
        }
        let file = unlisted.url.rsplit('/').next().unwrap_or(&unlisted.url);
        let expected = match self.published_sum(&unlisted.checksums_url, file).await {
            Ok(sum) => sum,
            Err(error) if offline::unreachable(&error) => return self.offline(request, &error),
            Err(error) => return Err(error),
        };
        let staging = self
            .unpacked(
                runtime,
                &label,
                vec![(unlisted.url.clone(), expected)],
                Layout::Programs,
            )
            .await?;
        let program = staging.join("bin").join(&unlisted.program);
        let args: Vec<&str> = unlisted.version_args.iter().map(String::as_str).collect();
        let said = said_by(&program, &args).await;
        let version = said.as_deref().and_then(crate::choice::version_in);
        let fits = version
            .as_ref()
            .is_some_and(|v| request.resolve(std::slice::from_ref(v)).is_some());
        let Some(version) = version.clone().filter(|_| fits) else {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(match version {
                None => HostrixError::invalid(format!(
                    "{} does not say its version ({} {})",
                    unlisted.url,
                    unlisted.program,
                    unlisted.version_args.join(" ")
                )),
                Some(version) => HostrixError::not_found(
                    "runtime version",
                    format!(
                        "{runtime} {} ({}): the newest is {version}",
                        request.requirement, request.source
                    ),
                ),
            });
        };
        if let Some(found) = self.ready(runtime, &version) {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Ok(found);
        }
        self.settle(runtime, &version, &staging).await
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
                    signature_url: Some(format!(
                        "{}/{}/SHASUMS256.txt.sig",
                        self.base, entry.version
                    )),
                    layout: Layout::Folder,
                    parts: Vec::new(),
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
                    signature_url: None,
                    layout: Layout::Folder,
                    parts: Vec::new(),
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

/// What `program` says when run with `args` (both streams), within five
/// seconds. A program just written can be refused for a moment ("text file
/// busy") while a process forked at the same time still holds it open for
/// writing: it is tried again then.
async fn said_by(program: &Path, args: &[&str]) -> Option<String> {
    for attempt in 0..20u64 {
        let run = tokio::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(std::time::Duration::from_secs(5), run).await {
            Ok(Ok(output)) if output.status.success() => {
                let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                text.push('\n');
                text.push_str(&String::from_utf8_lossy(&output.stderr));
                return Some(text);
            }
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                tokio::time::sleep(std::time::Duration::from_millis(25 * (attempt + 1))).await;
            }
            _ => return None,
        }
    }
    None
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
