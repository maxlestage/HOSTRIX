//! The update of HOSTRIX by itself: `hostrix-agent --update`, or every
//! `[updates] check_every_hours` when `auto` is on.
//!
//! 1. the version of the latest release is read (`VERSION`); nothing more
//!    when it is not newer than this one;
//! 2. its archive is downloaded and checked against its `SHA256SUMS`, then
//!    unpacked aside (`staging/`), and what it holds checked;
//! 3. the new programs are tried first: their version, and the
//!    configuration of the server read by the new `hostrixd`;
//! 4. what is installed is kept (`previous/`), then replaced: each file
//!    written next to the old one then renamed over it, never half there;
//! 5. `hostrixd` restarts: the ports of the proxy stay open meanwhile
//!    (`hostrixd.socket`), a client waits instead of being refused;
//! 6. the new `hostrixd` must answer with the new version within the
//!    while given; if not, what was kept goes back and `hostrixd`
//!    restarts on it (a rollback).
//!
//! Everything touching the system goes through [`Releases`] (where the
//! releases are) and [`Services`] (systemd, the API): simulated in the
//! tests.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use sha2::{Digest, Sha256};

/// The name of the archive of a release (`.tar.gz`), and of its folder.
pub const ARCHIVE: &str = "hostrix-linux-x86_64";

/// The programs of HOSTRIX.
const PROGRAMS: [&str; 2] = ["hostrixd", "hostrix-agent"];

/// The systemd units of HOSTRIX.
const UNITS: [&str; 3] = [
    "hostrixd.service",
    "hostrixd.socket",
    "hostrix-agent.service",
];

/// Where the releases are.
#[async_trait]
pub trait Releases: Send + Sync + std::fmt::Debug {
    /// The file `name` of the latest release.
    async fn fetch(&self, name: &str) -> HostrixResult<Vec<u8>>;
}

/// Releases on the web (`https://…/releases/latest/download`).
#[derive(Debug)]
pub struct HttpReleases {
    base: String,
    client: reqwest::Client,
}

impl HttpReleases {
    /// The releases at `base`.
    pub fn new(base: &str) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("hostrix-agent/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(HttpReleases {
            base: base.trim_end_matches('/').to_owned(),
            client,
        })
    }
}

#[async_trait]
impl Releases for HttpReleases {
    async fn fetch(&self, name: &str) -> HostrixResult<Vec<u8>> {
        let url = format!("{}/{name}", self.base);
        let failed = |e: reqwest::Error| HostrixError::other(format!("{url}: {e}"));
        let response = self
            .client
            .get(&url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(failed)?;
        Ok(response.bytes().await.map_err(failed)?.to_vec())
    }
}

/// Releases in a folder (`file:///srv/hostrix-releases`, or a path): a
/// server without the web, the tests.
#[derive(Debug)]
pub struct DirReleases(pub PathBuf);

#[async_trait]
impl Releases for DirReleases {
    async fn fetch(&self, name: &str) -> HostrixResult<Vec<u8>> {
        let file = self.0.join(name);
        tokio::fs::read(&file)
            .await
            .map_err(|e| HostrixError::other(format!("{}: {e}", file.display())))
    }
}

/// The releases at `url`: on the web, or in a folder.
pub fn releases(url: &str) -> HostrixResult<Arc<dyn Releases>> {
    if url.starts_with("https://") || url.starts_with("http://") {
        Ok(Arc::new(HttpReleases::new(url)?))
    } else {
        let dir = url.strip_prefix("file://").unwrap_or(url);
        Ok(Arc::new(DirReleases(PathBuf::from(dir))))
    }
}

/// The services of the server.
#[async_trait]
pub trait Services: Send + Sync + std::fmt::Debug {
    /// Reads the units again (`systemctl daemon-reload`).
    async fn reload_units(&self) -> HostrixResult<()>;
    /// Restarts `unit`; `wait`: until it is done.
    async fn restart(&self, unit: &str, wait: bool) -> HostrixResult<()>;
    /// The version `hostrixd` answers with, if it answers.
    async fn running_version(&self) -> Option<String>;
}

/// systemd, and the API of `hostrixd` at `api`.
#[derive(Debug)]
pub struct Systemd {
    api: std::net::SocketAddr,
    client: reqwest::Client,
}

impl Systemd {
    /// systemd, the API listening on `api`.
    pub fn new(api: std::net::SocketAddr) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(Systemd { api, client })
    }

    async fn systemctl(args: &[&str]) -> HostrixResult<()> {
        let output = tokio::process::Command::new("systemctl")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| HostrixError::other(format!("systemctl cannot run: {e}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(HostrixError::other(format!(
                "systemctl {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }
}

#[async_trait]
impl Services for Systemd {
    async fn reload_units(&self) -> HostrixResult<()> {
        Self::systemctl(&["daemon-reload"]).await
    }

    async fn restart(&self, unit: &str, wait: bool) -> HostrixResult<()> {
        if wait {
            Self::systemctl(&["restart", unit]).await
        } else {
            Self::systemctl(&["restart", "--no-block", unit]).await
        }
    }

    async fn running_version(&self) -> Option<String> {
        let mut api = self.api;
        if api.ip().is_unspecified() {
            api.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
        }
        let info: serde_json::Value = self
            .client
            .get(format!("http://{api}/v1/info"))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        info["version"].as_str().map(str::to_owned)
    }
}

/// Where HOSTRIX is installed.
#[derive(Debug, Clone)]
pub struct Layout {
    /// The programs.
    pub bin: PathBuf,
    /// The shared files (the dashboard).
    pub share: PathBuf,
    /// The systemd units.
    pub units: PathBuf,
    /// The state of the agent: `staging/`, `previous/`.
    pub state: PathBuf,
}

impl Layout {
    /// As `scripts/install.sh` installs it, the state in `state`.
    pub fn system(state: &Path) -> Self {
        Layout {
            bin: PathBuf::from("/usr/local/bin"),
            share: PathBuf::from("/usr/share/hostrix"),
            units: PathBuf::from("/etc/systemd/system"),
            state: state.to_path_buf(),
        }
    }
}

/// `1.2.3` as numbers (what follows `-` or `+` left out).
fn numbers(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// Whether `candidate` comes after `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    numbers(candidate) > numbers(current)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing newer.
    UpToDate(String),
    /// From a version to another.
    Updated {
        /// The version before.
        from: String,
        /// The version now.
        to: String,
    },
}

/// Updates HOSTRIX.
#[derive(Debug)]
pub struct Updater {
    releases: Arc<dyn Releases>,
    services: Arc<dyn Services>,
    layout: Layout,
    current: String,
    config: PathBuf,
    health_timeout: Duration,
}

/// Removes the lock of the update when the update ends, however it ends.
struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn remove_dir(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `from` in place of `to`: next to it first, then renamed over it.
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new = to.with_file_name(format!(".{name}.new"));
    std::fs::copy(from, &new)?;
    std::fs::rename(&new, to)
}

/// The folder `from` in place of `to`, renamed in.
fn replace_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    let name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let new = to.with_file_name(format!(".{name}.new"));
    let old = to.with_file_name(format!(".{name}.old"));
    remove_dir(&new)?;
    remove_dir(&old)?;
    copy_dir(from, &new)?;
    if to.exists() {
        std::fs::rename(to, &old)?;
    }
    std::fs::rename(&new, to)?;
    remove_dir(&old)
}

impl Updater {
    /// An updater of the HOSTRIX in `layout`, now at `current`, whose
    /// server reads `config`.
    pub fn new(
        releases: Arc<dyn Releases>,
        services: Arc<dyn Services>,
        layout: Layout,
        current: &str,
        config: &Path,
    ) -> Self {
        Updater {
            releases,
            services,
            layout,
            current: current.to_owned(),
            config: config.to_path_buf(),
            health_timeout: Duration::from_secs(60),
        }
    }

    /// How long the new `hostrixd` has to answer.
    pub fn with_health_timeout(mut self, timeout: Duration) -> Self {
        self.health_timeout = timeout;
        self
    }

    /// The version of the latest release, if newer than this one.
    pub async fn newer(&self) -> HostrixResult<Option<String>> {
        let latest = self.releases.fetch("VERSION").await?;
        let latest = String::from_utf8_lossy(&latest).trim().to_owned();
        if numbers(&latest).iter().all(|n| *n == 0) {
            return Err(HostrixError::other(format!("`{latest}` is not a version")));
        }
        Ok(is_newer(&latest, &self.current).then_some(latest))
    }

    fn lock(&self) -> HostrixResult<Lock> {
        std::fs::create_dir_all(&self.layout.state)?;
        let file = self.layout.state.join("update.lock");
        // A lock left by an update that died an hour ago is taken over.
        let stale = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .is_ok_and(|at| {
                at.elapsed()
                    .is_ok_and(|age| age > Duration::from_secs(3600))
            });
        if stale {
            let _ = std::fs::remove_file(&file);
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
            .map_err(|_| HostrixError::other("an update is already under way"))?;
        Ok(Lock(file))
    }

    /// Downloads, checks and unpacks `version`: the folder of its files.
    async fn stage(&self, version: &str) -> HostrixResult<PathBuf> {
        let name = format!("{ARCHIVE}.tar.gz");
        let sums = self.releases.fetch("SHA256SUMS").await?;
        let archive = self.releases.fetch(&name).await?;
        let expected = String::from_utf8_lossy(&sums)
            .lines()
            .find_map(|line| {
                let (sum, file) = line.split_once(char::is_whitespace)?;
                (file.trim().trim_start_matches('*') == name).then(|| sum.to_ascii_lowercase())
            })
            .ok_or_else(|| HostrixError::other(format!("SHA256SUMS lists no {name}")))?;
        if hex(&Sha256::digest(&archive)) != expected {
            return Err(HostrixError::other(format!(
                "{name} does not match its SHA256SUMS: not installed"
            )));
        }
        let staging = self.layout.state.join("staging");
        remove_dir(&staging)?;
        std::fs::create_dir_all(&staging)?;
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
        tar.set_preserve_permissions(true);
        tar.unpack(&staging)
            .map_err(|e| HostrixError::other(format!("{name} cannot be unpacked: {e}")))?;
        let staged = staging.join(ARCHIVE);
        let mut held = String::new();
        std::fs::File::open(staged.join("VERSION"))
            .and_then(|mut file| file.read_to_string(&mut held))
            .map_err(|_| HostrixError::other(format!("{name} holds no VERSION")))?;
        if held.trim() != version {
            return Err(HostrixError::other(format!(
                "{name} holds version {}, not {version}",
                held.trim()
            )));
        }
        for file in PROGRAMS
            .iter()
            .copied()
            .chain(UNITS)
            .chain(["dashboard/index.html"])
        {
            if !staged.join(file).is_file() {
                return Err(HostrixError::other(format!("{name} holds no {file}")));
            }
        }
        Ok(staged)
    }

    /// The new programs tried before anything is replaced.
    async fn preflight(&self, staged: &Path, version: &str) -> HostrixResult<()> {
        for program in PROGRAMS {
            let output = run_fresh(&staged.join(program), &["--version".as_ref()])
                .await
                .map_err(|e| HostrixError::other(format!("the new {program} cannot run: {e}")))?;
            let said = String::from_utf8_lossy(&output.stdout);
            if !output.status.success() || !said.contains(version) {
                return Err(HostrixError::other(format!(
                    "the new {program} is not version {version}: {}",
                    said.trim()
                )));
            }
        }
        let output = run_fresh(
            &staged.join("hostrixd"),
            &[
                "--config".as_ref(),
                self.config.as_os_str(),
                "--check-config".as_ref(),
            ],
        )
        .await?;
        if !output.status.success() {
            return Err(HostrixError::other(format!(
                "the new hostrixd does not take the configuration: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(())
    }

    /// Copies what is installed from `layout` into `to` (or back).
    fn copy_installed(from: &Layout, to: &Layout) -> HostrixResult<bool> {
        for dir in [&to.bin, &to.share, &to.units] {
            std::fs::create_dir_all(dir)?;
        }
        for program in PROGRAMS {
            let file = from.bin.join(program);
            if file.is_file() {
                replace_file(&file, &to.bin.join(program))?;
            }
        }
        let dashboard = from.share.join("dashboard");
        if dashboard.is_dir() {
            replace_dir(&dashboard, &to.share.join("dashboard"))?;
        }
        let mut units_changed = false;
        for unit in UNITS {
            let file = from.units.join(unit);
            if !file.is_file() {
                continue;
            }
            let target = to.units.join(unit);
            if std::fs::read(&file).ok() != std::fs::read(&target).ok() {
                replace_file(&file, &target)?;
                units_changed = true;
            }
        }
        Ok(units_changed)
    }

    fn previous(&self) -> Layout {
        let dir = self.layout.state.join("previous");
        Layout {
            bin: dir.join("bin"),
            share: dir.join("share"),
            units: dir.join("units"),
            state: dir,
        }
    }

    /// Waits for `hostrixd` to answer with `version`.
    async fn answers(&self, version: &str) -> bool {
        let deadline = tokio::time::Instant::now() + self.health_timeout;
        loop {
            if self.services.running_version().await.as_deref() == Some(version) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(250).min(self.health_timeout)).await;
        }
    }

    /// Updates HOSTRIX to the latest release, if newer. `restart_agent`:
    /// restarts `hostrix-agent` on its new program at the end (when it is
    /// not this one, which then exits itself).
    pub async fn update(&self, restart_agent: bool) -> HostrixResult<Outcome> {
        let Some(version) = self.newer().await? else {
            return Ok(Outcome::UpToDate(self.current.clone()));
        };
        let _lock = self.lock()?;
        tracing::info!(from = %self.current, to = %version, "update: downloading");
        let staged = self.stage(&version).await?;
        self.preflight(&staged, &version).await?;

        let previous = self.previous();
        remove_dir(&previous.state)?;
        Self::copy_installed(&self.layout, &previous)?;

        let new = Layout {
            bin: staged.clone(),
            share: staged.clone(),
            units: staged.clone(),
            state: staged.clone(),
        };
        tracing::info!(to = %version, "update: installing");
        if Self::copy_installed(&new, &self.layout)? {
            self.services.reload_units().await?;
        }
        self.services.restart("hostrixd", true).await?;
        if !self.answers(&version).await {
            tracing::error!(to = %version, "update: the new hostrixd does not answer: rolling back");
            if Self::copy_installed(&previous, &self.layout)? {
                self.services.reload_units().await?;
            }
            self.services.restart("hostrixd", true).await?;
            let back = self.answers(&self.current).await;
            return Err(HostrixError::other(format!(
                "the new hostrixd ({version}) did not answer: rolled back to {}{}",
                self.current,
                if back {
                    ""
                } else {
                    ", which does not answer either"
                }
            )));
        }
        remove_dir(&self.layout.state.join("staging"))?;
        if restart_agent {
            self.services.restart("hostrix-agent", false).await?;
        }
        tracing::info!(from = %self.current, to = %version, "update: done");
        Ok(Outcome::Updated {
            from: self.current.clone(),
            to: version,
        })
    }
}

/// Runs `program`, just written, with `args`. Another thread forking while
/// it was being written may still hold it open for a moment (`ETXTBSY`):
/// tried again, a little later, a few times.
async fn run_fresh(
    program: &Path,
    args: &[&std::ffi::OsStr],
) -> std::io::Result<std::process::Output> {
    let mut attempt = 0u64;
    loop {
        match tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .await
        {
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(25 * attempt)).await;
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests;
