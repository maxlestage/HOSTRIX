//! The update of HOSTRIX by itself: `hostrix-agent --update`, or every
//! `[updates] check_every_hours` when `auto` is on.
//!
//! 1. the version of the latest release is read (`VERSION`); nothing more
//!    when it is not newer than this one;
//! 2. what it is (`RELEASE`) and its signature are read and checked with
//!    the keys of `[updates] public_keys`; a version that this one does not
//!    go to directly is refused;
//! 3. its archive is downloaded, checked against `RELEASE`, unpacked aside
//!    (`staging/`), and what it holds checked;
//! 4. the new programs are tried first: their version, and the
//!    configuration of the server read by the new `hostrixd`;
//! 5. `hostrixd` prepares the server ([`Services::prepare`]): it is backed
//!    up, then the nodes of the cluster are updated, one after the other.
//!    Whatever fails until there leaves this server as it is;
//! 6. what is installed is kept (`previous/`), then replaced: each file
//!    written next to the old one then renamed over it, never half there;
//! 7. `hostrixd` restarts: the ports of the proxy stay open meanwhile
//!    (`hostrixd.socket`), a client waits instead of being refused;
//! 8. the new `hostrixd` must answer with the new version within the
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
use hostrix_update::{ARCHIVE, Keys, Release, Releases, run_fresh};

/// The programs of HOSTRIX.
const PROGRAMS: [&str; 3] = ["hostrixd", "hostrix-agent", "hostrix"];

/// The systemd units of HOSTRIX.
const UNITS: [&str; 4] = [
    "hostrixd.service",
    "hostrixd.socket",
    "hostrix-agent.service",
    "hostrix-machines.service",
];

/// The services of the server.
#[async_trait]
pub trait Services: Send + Sync + std::fmt::Debug {
    /// Reads the units again (`systemctl daemon-reload`).
    async fn reload_units(&self) -> HostrixResult<()>;
    /// Restarts `unit`; `wait`: until it is done.
    async fn restart(&self, unit: &str, wait: bool) -> HostrixResult<()>;
    /// The version `hostrixd` answers with, if it answers.
    async fn running_version(&self) -> Option<String>;
    /// Has `hostrixd` prepare the server for `version`, and waits until it
    /// is done: backed up, the nodes of the cluster updated. What it says
    /// of it.
    async fn prepare(&self, version: &str, unsigned: bool) -> HostrixResult<String>;
}

/// systemd, and the API of `hostrixd` at `api`.
#[derive(Debug)]
pub struct Systemd {
    api: std::net::SocketAddr,
    client: reqwest::Client,
    token: PathBuf,
}

/// How long `hostrixd` may not answer while it prepares the server.
const SILENCE: Duration = Duration::from_secs(120);

impl Systemd {
    /// systemd, the API listening on `api`; the agent is known there by
    /// what `hostrixd` wrote in the file `token`.
    pub fn new(mut api: std::net::SocketAddr, token: &Path) -> HostrixResult<Self> {
        if api.ip().is_unspecified() {
            api.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(Systemd {
            api,
            client,
            token: token.to_path_buf(),
        })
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
        let api = self.api;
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

    async fn prepare(&self, version: &str, unsigned: bool) -> HostrixResult<String> {
        let token = std::fs::read_to_string(&self.token).map_err(|e| {
            HostrixError::Unavailable(format!(
                "hostrixd cannot be asked to prepare the server ({}: {e}): start it, or update without it (--alone)",
                self.token.display()
            ))
        })?;
        let url = format!("http://{}/v1/updates", self.api);
        let asked = self
            .client
            .post(&url)
            .bearer_auth(token.trim())
            .json(&serde_json::json!({ "version": version, "unsigned": unsigned }))
            .send()
            .await
            .map_err(|e| {
                HostrixError::Unavailable(format!(
                    "hostrixd does not answer ({e}): start it, or update without it (--alone)"
                ))
            })?;
        if !asked.status().is_success() {
            let status = asked.status();
            let said: serde_json::Value = asked.json().await.unwrap_or_default();
            return Err(HostrixError::Conflict(format!(
                "hostrixd does not prepare the update ({status}): {}",
                said["detail"].as_str().unwrap_or("it does not say why")
            )));
        }
        let mut heard = tokio::time::Instant::now();
        let mut step = String::new();
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let answer = async {
                self.client
                    .get(&url)
                    .bearer_auth(token.trim())
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<serde_json::Value>()
                    .await
            };
            let now = match answer.await {
                Ok(answer) => answer["preparation"].clone(),
                Err(error) if heard.elapsed() > SILENCE => {
                    return Err(HostrixError::Unavailable(format!(
                        "hostrixd stopped answering while it prepared the server: {error}"
                    )));
                }
                Err(_) => continue,
            };
            heard = tokio::time::Instant::now();
            // Another one, or none: it restarted since.
            if now["version"] != version {
                return Err(HostrixError::Unavailable(
                    "hostrixd restarted while it prepared the server".into(),
                ));
            }
            let phase = now["phase"].as_str().unwrap_or_default();
            if phase != step {
                tracing::info!(phase, "update: hostrixd prepares the server");
                step = phase.to_owned();
            }
            match phase {
                "ready" => return Ok(prepared(&now)),
                "failed" => {
                    return Err(HostrixError::Conflict(
                        now["error"]
                            .as_str()
                            .unwrap_or("it does not say why")
                            .to_owned(),
                    ));
                }
                _ => {}
            }
        }
    }
}

/// What was done before, in a line: the backup, the nodes, those left.
fn prepared(now: &serde_json::Value) -> String {
    let nodes = now["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let done = nodes.iter().filter(|n| n["state"] == "updated").count();
    let mut line = format!(
        "backed up ({}), {done} node(s) up to date",
        now["backup"].as_str().unwrap_or("-")
    );
    for node in nodes.iter().filter(|n| n["state"] == "left") {
        line.push_str(&format!(
            "; {} left: {}",
            node["node"].as_str().unwrap_or("-"),
            node["note"].as_str().unwrap_or("-")
        ));
    }
    line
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
        /// What `hostrixd` did before; `None`: it was not asked.
        before: Option<String>,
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
    keys: Keys,
    unsigned: bool,
    alone: bool,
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
            keys: Keys::default(),
            unsigned: false,
            alone: false,
        }
    }

    /// The keys the releases are signed with.
    pub fn with_keys(mut self, keys: Keys) -> Self {
        self.keys = keys;
        self
    }

    /// `unsigned`: a release nobody signed is taken, when no key is known.
    /// `alone`: `hostrixd` is not asked to back up nor to update the nodes,
    /// for a server where it no longer runs.
    pub fn asked(mut self, unsigned: bool, alone: bool) -> Self {
        self.unsigned = unsigned;
        self.alone = alone;
        self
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
        if !hostrix_update::is_version(&latest) {
            return Err(HostrixError::other(format!("`{latest}` is not a version")));
        }
        Ok(hostrix_update::is_newer(&latest, &self.current).then_some(latest))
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

    /// What the release `version` is, its signature checked.
    async fn release(&self, version: &str) -> HostrixResult<Release> {
        let unsigned = self.unsigned && self.keys.is_empty();
        if self.keys.is_empty() && !unsigned {
            return Err(HostrixError::Config(
                "no key to check the signature of the release with: give [updates] public_keys, or --allow-unsigned"
                    .into(),
            ));
        }
        let (release, _) =
            hostrix_update::latest(self.releases.as_ref(), &self.keys, unsigned).await?;
        if unsigned {
            tracing::warn!("update: nobody signed this release, installed because it is asked");
        }
        if release.version != version {
            return Err(HostrixError::other(format!(
                "RELEASE is of version {}, not {version}",
                release.version
            )));
        }
        match release.refuses(&self.current) {
            Some(why) => Err(HostrixError::Conflict(why)),
            None => Ok(release),
        }
    }

    /// Downloads, checks and unpacks `release`: the folder of its files.
    async fn stage(&self, release: &Release) -> HostrixResult<PathBuf> {
        let version = release.version.as_str();
        let name = format!("{ARCHIVE}.tar.gz");
        let archive = hostrix_update::archive(self.releases.as_ref(), release).await?;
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
            hostrix_update::tried(&staged.join(program), program, version).await?;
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
        let release = self.release(&version).await?;
        let staged = self.stage(&release).await?;
        self.preflight(&staged, &version).await?;
        // The last moment to stop with nothing changed here.
        let before = if self.alone {
            tracing::warn!("update: no backup, the nodes not updated (--alone)");
            None
        } else {
            let done = self.services.prepare(&version, self.unsigned).await?;
            tracing::info!(to = %version, "update: {done}");
            Some(done)
        };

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
            before,
        })
    }
}

#[cfg(test)]
mod tests;
