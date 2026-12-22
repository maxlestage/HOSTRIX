//! Where each plugin is, and what is shown of it.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_config::GivenSettings;
use hostrix_contracts::prelude::UserId;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_core::secret::MIN_MASKED;
use hostrix_plugin_protocol::{EXTENSION, Kind, Manifest, Package, clean, version_numbers};
use serde::Serialize;

use super::{Inner, MAX_SAID, MAX_WAITING, OFF, blocking, locked};
use crate::files;
use crate::registry::{AdapterView, adapters};
use crate::state::{Id, Installed, Revocation, State};

/// Where a plugin is. Only an enabled one runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Approved, and allowed to run.
    Enabled,
    /// Stopped by a person.
    Disabled,
    /// The configuration lacks a setting, a secret or a host it needs.
    Incomplete,
    /// What it may do is no longer what was approved, or its publisher is no
    /// longer trusted for it: a person must approve it again.
    Changed,
    /// Its package is gone, or is not what was signed.
    Damaged,
    /// Its key, its name or its version is revoked.
    Revoked,
}

/// A plugin installed, as it is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginView {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it does.
    pub kind: Kind,
    /// What it is; empty when its package does not read.
    pub summary: String,
    /// Who signed it.
    pub publisher: String,
    /// With which key.
    pub key: String,
    /// What identifies its package.
    pub digest: String,
    /// The permissions approved.
    pub permissions: Vec<String>,
    /// Where it is.
    pub status: Status,
    /// Why it does not run, when it does not.
    pub problem: Option<String>,
    /// Who approved it.
    pub approved_by: UserId,
    /// When.
    pub approved_at: DateTime<Utc>,
    /// Its last run since hostrixd started.
    pub last_run_at: Option<DateTime<Utc>>,
    /// Why that run failed, when it did.
    pub last_error: Option<String>,
}

/// A package waiting in `incoming/`, as it is shown. Nothing is said of one
/// that no known key signed but its file and what is wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageView {
    /// The name of its file.
    pub file: String,
    /// The name of the plugin.
    pub name: Option<String>,
    /// Its version.
    pub version: Option<String>,
    /// What identifies it, to approve it.
    pub digest: Option<String>,
    /// What it is.
    pub summary: Option<String>,
    /// The public key it is signed with.
    pub key: Option<String>,
    /// Whose key that is, when it is trusted for this plugin.
    pub publisher: Option<String>,
    /// What it asks for.
    pub permissions: Vec<String>,
    /// Those the version installed does not have.
    pub new_permissions: Vec<String>,
    /// Whether it is the one installed.
    pub installed: bool,
    /// Why it cannot be installed as it is.
    pub problem: Option<String>,
}

/// All there is to show of the plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginsView {
    /// Whether the configuration lets external plugins run.
    pub enabled: bool,
    /// Whether they can.
    pub ready: bool,
    /// Why not, and what to do.
    pub why_not: Option<String>,
    /// The adapters built in.
    pub adapters: Vec<AdapterView>,
    /// The plugins installed.
    pub plugins: Vec<PluginView>,
    /// The packages waiting.
    pub packages: Vec<PackageView>,
    /// What is revoked.
    pub revocations: Vec<Revocation>,
}

/// Without any external plugin: what is built in.
impl Default for PluginsView {
    fn default() -> Self {
        PluginsView {
            enabled: false,
            ready: false,
            why_not: Some(OFF.to_owned()),
            adapters: adapters(),
            plugins: Vec::new(),
            packages: Vec::new(),
            revocations: Vec::new(),
        }
    }
}

/// A package found in `incoming/`.
pub(super) struct Found {
    file: String,
    pub(super) path: PathBuf,
    pub(super) head: HostrixResult<(Manifest, String, String)>,
}

/// What `manifest` needs that `given` does not give, when there is.
pub(super) fn lacks(manifest: &Manifest, given: &GivenSettings) -> Option<String> {
    let mut missing: Vec<String> = Vec::new();
    for setting in manifest.settings.iter().filter(|s| s.required) {
        if !given.settings.contains_key(&setting.name) {
            missing.push(format!("the setting `{}`", setting.name));
        }
    }
    let secrets: std::collections::BTreeSet<&str> = manifest
        .permissions
        .secrets
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    for name in secrets {
        let given = given.secrets.get(name);
        if given.is_none_or(|secret| secret.expose().chars().count() < MIN_MASKED) {
            missing.push(format!("the secret `{name}`"));
        }
    }
    for host in manifest.permissions.https.iter().filter_map(|h| h.given()) {
        if !given.hosts.contains_key(host) {
            missing.push(format!("the host `{host}`"));
        }
    }
    if !missing.is_empty() {
        return Some(format!(
            "plugins.given.{} lacks {}: write it in the configuration and restart hostrixd",
            manifest.name,
            missing.join(", ")
        ));
    }
    // Given, and yet not usable: twice the same host, for one.
    manifest
        .permissions(&given.hosts)
        .err()
        .map(|error| error.to_string())
}

/// Why the package `digest` of `manifest` is a step back, when it is.
pub(super) fn is_behind(state: &State, manifest: &Manifest, digest: &str) -> Option<String> {
    let highest = state.highest.get(&manifest.name)?;
    let (now, before) = (
        version_numbers(&manifest.version),
        version_numbers(&highest.version),
    );
    if now < before {
        Some(format!(
            "{} is older than {}, installed before",
            manifest.version, highest.version
        ))
    } else if now == before && highest.digest != digest {
        Some(format!(
            "another package of the version {} was installed before",
            manifest.version
        ))
    } else {
        None
    }
}

impl Inner {
    /// Where the plugin `name` is, by `state` and by the manifest its
    /// package holds, or why that does not read.
    pub(super) fn judge(
        &self,
        state: &State,
        name: &str,
        installed: &Installed,
        manifest: Result<&Manifest, &str>,
    ) -> (Status, Option<String>) {
        if let Some(why) = state.revoked(&installed.id(name)) {
            return (Status::Revoked, Some(why));
        }
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(why) => return (Status::Damaged, Some(why.to_owned())),
        };
        if let Err(why) = self.trusted(name, &installed.key) {
            return (Status::Changed, Some(why));
        }
        let given = self.given(name);
        if let Ok(now) = manifest.permissions(&given.hosts)
            && now != installed.permissions
        {
            let new: Vec<String> = now
                .into_iter()
                .filter(|p| !installed.permissions.contains(p))
                .collect();
            return (
                Status::Changed,
                Some(format!(
                    "the configuration changed what was approved ({}): approve it again",
                    new.join(", ")
                )),
            );
        }
        if !installed.enabled {
            return (Status::Disabled, Some("it is disabled".to_owned()));
        }
        match lacks(manifest, &given) {
            Some(why) => (Status::Incomplete, Some(why)),
            None => (Status::Enabled, None),
        }
    }

    /// The manifest of the package installed as `name`, when it is still the
    /// one approved. Its files are looked at when it runs.
    pub(super) fn manifest(&self, name: &str, installed: &Installed) -> Result<Manifest, String> {
        if let Some((digest, why)) = locked(&self.seen).get(name).and_then(|s| s.damaged.clone())
            && digest == installed.digest
        {
            return Err(why);
        }
        self.keys_of(installed)
            .and_then(|keys| {
                let mut file = files::open(&self.package(&installed.digest))?;
                Package::head(&mut file, &keys)
            })
            .and_then(|(manifest, digest, key)| {
                Self::same(name, installed, &manifest, &digest, &key)?;
                Ok(manifest)
            })
            .map_err(|error| Self::damage(&error))
    }

    pub(super) fn damage(error: &HostrixError) -> String {
        format!("its package no longer opens: {error}: install it again")
    }

    /// Whether a package is the one approved, whatever the name of its file.
    pub(super) fn same(
        name: &str,
        installed: &Installed,
        manifest: &Manifest,
        digest: &str,
        key: &str,
    ) -> HostrixResult<()> {
        if digest == installed.digest && key == installed.key && manifest.name == name {
            Ok(())
        } else {
            Err(HostrixError::invalid("it is not the one approved"))
        }
    }

    fn view_of(&self, state: &State, name: &str, installed: &Installed) -> PluginView {
        let manifest = self.manifest(name, installed);
        let (status, problem) = self.judge(
            state,
            name,
            installed,
            manifest.as_ref().map_err(String::as_str),
        );
        let seen = locked(&self.seen);
        let seen = seen.get(name);
        PluginView {
            name: name.to_owned(),
            version: installed.version.clone(),
            kind: Kind::Channel,
            summary: manifest.map(|m| m.summary).unwrap_or_default(),
            publisher: installed.publisher.clone(),
            key: installed.key.clone(),
            digest: installed.digest.clone(),
            permissions: installed.permissions.clone(),
            status,
            problem,
            approved_by: installed.by,
            approved_at: installed.at,
            last_run_at: seen.and_then(|s| s.last_run_at),
            last_error: seen.and_then(|s| s.last_error.clone()),
        }
    }

    pub(super) async fn view(self: &Arc<Self>, name: &str) -> HostrixResult<PluginView> {
        let (this, name) = (Arc::clone(self), name.to_owned());
        blocking(move || {
            let state = this.store.now();
            let installed = state.installed.get(&name);
            let installed = installed.ok_or_else(|| HostrixError::not_found("plugin", &name))?;
            Ok(this.view_of(&state, &name, installed))
        })
        .await
    }

    /// The packages of `incoming/`, the first [`MAX_WAITING`] by name.
    pub(super) fn incoming(&self) -> Vec<Found> {
        let dir = self.dir.join("incoming");
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(dir = %dir.display(), %error, "the packages waiting are not read");
                return Vec::new();
            }
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.extension().is_some_and(|e| e == EXTENSION))
            .collect();
        paths.sort();
        paths.truncate(MAX_WAITING);
        paths
            .into_iter()
            .map(|path| Found {
                file: path
                    .file_name()
                    .map(|name| clean(&name.to_string_lossy(), MAX_SAID))
                    .unwrap_or_default(),
                head: files::open(&path).and_then(|mut file| Package::head(&mut file, &self.keys)),
                path,
            })
            .collect()
    }

    fn view_waiting(&self, state: &State, found: Found) -> PackageView {
        let mut view = PackageView {
            file: found.file,
            name: None,
            version: None,
            digest: None,
            summary: None,
            key: None,
            publisher: None,
            permissions: Vec::new(),
            new_permissions: Vec::new(),
            installed: false,
            problem: None,
        };
        let (manifest, digest, key) = match found.head {
            Ok(head) => head,
            Err(error) => {
                view.problem = Some(error.to_string());
                return view;
            }
        };
        let name = &manifest.name;
        let installed = state.installed.get(name);
        let given = self.given(name);
        let trusted = self.trusted(name, &key);
        let id = Id {
            name: name.clone(),
            version: manifest.version.clone(),
            digest: digest.clone(),
            key: key.clone(),
        };
        view.permissions = manifest.permissions(&given.hosts).unwrap_or_default();
        view.new_permissions = view
            .permissions
            .iter()
            .filter(|p| installed.is_none_or(|i| !i.permissions.contains(p)))
            .cloned()
            .collect();
        view.installed = installed.is_some_and(|i| i.digest == digest);
        view.publisher = trusted.as_ref().ok().map(|name| (*name).to_owned());
        view.problem = trusted
            .err()
            .or_else(|| state.revoked(&id))
            .or_else(|| lacks(&manifest, &given))
            .or_else(|| is_behind(state, &manifest, &digest));
        view.name = Some(id.name);
        view.version = Some(id.version);
        view.digest = Some(digest);
        view.key = Some(key);
        view.summary = Some(manifest.summary);
        view
    }

    pub(super) fn list(&self) -> PluginsView {
        let state = self.store.now();
        let why_not = if self.settings.enabled {
            self.store
                .unreadable()
                .map(str::to_owned)
                .or_else(|| locked(&self.not_ready).clone())
        } else {
            Some(OFF.to_owned())
        };
        PluginsView {
            enabled: self.settings.enabled,
            ready: why_not.is_none(),
            why_not,
            adapters: adapters(),
            plugins: state
                .installed
                .iter()
                .map(|(name, installed)| self.view_of(&state, name, installed))
                .collect(),
            packages: self
                .incoming()
                .into_iter()
                .map(|found| self.view_waiting(&state, found))
                .collect(),
            revocations: state.revoked.clone(),
        }
    }
}
