//! What happens to the runtimes after they are installed: their history, a
//! controlled update, going back to the previous version, a clean uninstall.
//!
//! - Every change is written to `<root>/history.jsonl`, one line each: when,
//!   what (installed, updated, held back, restored, uninstalled), which
//!   runtime and version, the checksum of its archive.
//! - An update installs the newest version that fits beside the others,
//!   never in their place: the releases built with an older one keep it.
//! - Going back holds the newest version back (a `.held` marker): new builds
//!   no longer get it, the releases already using it still run with it, and
//!   [`Installer::restore`] lets it be used again.
//! - Uninstalling refuses a version still used (its folder in `in_use`, the
//!   `PATH` of the releases that run) and removes the rest in one rename.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use hostrix_core::clock::{Clock, SystemClock, Timestamp};
use hostrix_core::error::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use super::{COMPLETE, Installer};
use crate::{Runtime, Version};

/// The marker of a version held back: kept, but no longer chosen.
pub const HELD: &str = ".held";

/// The file of the history, in the root of the installer.
pub const HISTORY: &str = "history.jsonl";

/// What happened to a runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Downloaded, checked, put in place.
    Installed,
    /// A newer version installed by an update.
    Updated,
    /// Held back: no longer chosen for new builds.
    HeldBack,
    /// Chosen again after being held back.
    Restored,
    /// Removed.
    Uninstalled,
}

/// One line of the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// When.
    pub at: Timestamp,
    /// What.
    pub action: Action,
    /// Which runtime.
    pub runtime: Runtime,
    /// Which version.
    pub version: Version,
    /// The SHA-256 of its archive, when known.
    #[serde(default)]
    pub sha256: Option<String>,
    /// More, in words (the version it replaced…).
    #[serde(default)]
    pub note: String,
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Updated {
    /// The newest version usable before.
    pub before: Option<Version>,
    /// The newest version usable now.
    pub now: Version,
}

impl Installer {
    fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone().unwrap_or_else(|| Arc::new(SystemClock))
    }

    /// The same installer, its history dated by `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Adds a line to the history. A history that cannot be written does not
    /// stop what it records: it is said in the journal.
    pub(crate) fn record(
        &self,
        action: Action,
        runtime: Runtime,
        version: &Version,
        sha256: Option<String>,
        note: impl Into<String>,
    ) {
        let entry = HistoryEntry {
            at: self.clock().now(),
            action,
            runtime,
            version: version.clone(),
            sha256,
            note: note.into(),
        };
        let written = std::fs::create_dir_all(&self.root).and_then(|()| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.root.join(HISTORY))?;
            let line = serde_json::to_string(&entry).map_err(std::io::Error::other)?;
            writeln!(file, "{line}")
        });
        if let Err(error) = written {
            tracing::warn!(%error, %runtime, %version, "the history of the runtimes cannot be written");
        }
    }

    /// The history, oldest first (a line that cannot be read is skipped).
    pub fn history(&self) -> Vec<HistoryEntry> {
        std::fs::read_to_string(self.root.join(HISTORY))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// Whether `version` of `runtime` is held back.
    pub fn is_held(&self, runtime: Runtime, version: &Version) -> bool {
        self.home(runtime, version).join(HELD).is_file()
    }

    /// Every version of `runtime` in place, held back or not, the newest
    /// first.
    pub fn every_installed(&self, runtime: Runtime) -> Vec<Version> {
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

    /// The software bill of materials of the runtimes in place (CycloneDX 1.6,
    /// JSON): each version with the SHA-256 of its archive, who signed its
    /// list of checksums, and whether it is held back.
    pub fn sbom(&self) -> serde_json::Value {
        let read = |path: PathBuf| {
            std::fs::read_to_string(path)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let mut components = Vec::new();
        for runtime in Runtime::ALL {
            for version in self.every_installed(runtime).into_iter().rev() {
                let home = self.home(runtime, &version);
                let mut component = serde_json::json!({
                    "type": "application",
                    "bom-ref": format!("{}@{version}", runtime.name()),
                    "name": runtime.name(),
                    "version": version.to_string(),
                    "purl": format!("pkg:generic/{}@{version}", runtime.name()),
                });
                if let Some(sum) = read(home.join(COMPLETE)) {
                    component["hashes"] = serde_json::json!([{ "alg": "SHA-256", "content": sum }]);
                }
                let mut properties = vec![serde_json::json!({
                    "name": "hostrix:held",
                    "value": self.is_held(runtime, &version).to_string(),
                })];
                if let Some(signer) = read(home.join(super::SIGNED)) {
                    properties
                        .push(serde_json::json!({ "name": "hostrix:signed_by", "value": signer }));
                }
                component["properties"] = serde_json::Value::Array(properties);
                components.push(component);
            }
        }
        serde_json::json!({
            "bomFormat": "CycloneDX",
            "specVersion": "1.6",
            "version": 1,
            "metadata": {
                "timestamp": self.clock().now().to_rfc3339(),
                "component": { "type": "application", "name": "HOSTRIX runtimes" },
            },
            "components": components,
        })
    }

    /// Goes back to the previous version of `runtime`: the newest one is held
    /// back. What was used, and what is used now.
    pub fn roll_back(&self, runtime: Runtime) -> HostrixResult<(Version, Version)> {
        let usable = self.installed(runtime);
        let (Some(newest), Some(previous)) = (usable.first(), usable.get(1)) else {
            return Err(HostrixError::invalid(format!(
                "{runtime} has no previous version to go back to ({} usable)",
                usable.len()
            )));
        };
        std::fs::write(self.home(runtime, newest).join(HELD), "")?;
        self.record(
            Action::HeldBack,
            runtime,
            newest,
            None,
            format!("back to {previous}"),
        );
        Ok((newest.clone(), previous.clone()))
    }

    /// Lets `version` of `runtime`, held back, be used again.
    pub fn restore(&self, runtime: Runtime, version: &Version) -> HostrixResult<()> {
        let marker = self.home(runtime, version).join(HELD);
        if !marker.is_file() {
            return Err(HostrixError::invalid(format!(
                "{runtime} {version} is not held back"
            )));
        }
        std::fs::remove_file(marker)?;
        self.record(Action::Restored, runtime, version, None, "");
        Ok(())
    }

    /// Removes `version` of `runtime`, unless a release runs with it: one of
    /// `in_use` (the folders in the `PATH` of the releases that run) is in it.
    pub async fn uninstall(
        &self,
        runtime: Runtime,
        version: &Version,
        in_use: &[PathBuf],
    ) -> HostrixResult<()> {
        let home = self.home(runtime, version);
        if !home.join(COMPLETE).is_file() {
            return Err(HostrixError::not_found(
                "runtime",
                format!("{runtime} {version}"),
            ));
        }
        if let Some(user) = in_use.iter().find(|dir| dir.starts_with(&home)) {
            return Err(HostrixError::Conflict(format!(
                "{runtime} {version} is used by a release that runs ({}): deploy it with \
                 another version first",
                user.display()
            )));
        }
        // Not while it is being installed again.
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(locks.entry((runtime, version.to_string())).or_default())
        };
        let _guard = lock.lock().await;
        let sha256 = std::fs::read_to_string(home.join(COMPLETE))
            .ok()
            .map(|s| s.trim().to_owned());
        // One rename: never half removed under its own name.
        let going = home.with_file_name(format!(".{version}.removing"));
        let _ = tokio::fs::remove_dir_all(&going).await;
        tokio::fs::rename(&home, &going).await?;
        tokio::fs::remove_dir_all(&going).await?;
        self.record(Action::Uninstalled, runtime, version, sha256, "");
        Ok(())
    }

    /// Installs the newest version of `request` that fits, beside the others,
    /// even when an installed one fits already.
    pub async fn update(&self, request: &crate::RuntimeRequest) -> HostrixResult<Updated> {
        let before = request.resolve(&self.installed(request.runtime)).cloned();
        let installed = self.install_fresh(request).await?;
        let now = request
            .resolve(&self.installed(request.runtime))
            .cloned()
            .unwrap_or_else(|| installed.version.clone());
        if before.as_ref() != Some(&now) {
            let sha256 = std::fs::read_to_string(self.home(request.runtime, &now).join(COMPLETE))
                .ok()
                .map(|s| s.trim().to_owned());
            self.record(
                Action::Updated,
                request.runtime,
                &now,
                sha256,
                before
                    .as_ref()
                    .map(|b| format!("was {b}"))
                    .unwrap_or_default(),
            );
        }
        Ok(Updated { before, now })
    }
}
