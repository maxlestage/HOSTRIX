//! The interface through which HOSTRIX asks for a runtime: a structured
//! [`InstallRequest`] (the runtime, the versions accepted, the tools it must
//! bring, the platform, where it goes) and a structured [`InstallReport`] (the
//! version installed, where, its checksum, whether it was already there, what
//! does not fit). [`crate::Installer`] is the implementation of the server; the
//! builds and the deployments know only [`RuntimeProvider`], so another one
//! (a registry of packages, a cache shared between nodes) can take its place.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use hostrix_core::error::HostrixResult;
use serde::{Deserialize, Serialize};

use crate::install::lifecycle::{HistoryEntry, Updated};
use crate::install::{COMPLETE, Installer, Platform};
use crate::{Requirement, Runtime, RuntimeRequest, Version};

/// Where a runtime goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Isolation {
    /// With the others, shared by the applications: one copy per version,
    /// readable, never writable, by the builds.
    Shared,
    /// In a folder of its own (one application, a test).
    Dedicated(PathBuf),
}

/// What is asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallRequest {
    /// The runtime.
    pub runtime: Runtime,
    /// The versions accepted.
    pub requirement: Requirement,
    /// Who asks it (`.nvmrc`, `default`…).
    pub source: String,
    /// The programs it must bring (`node`, `npm`…).
    pub tools: Vec<String>,
    /// The platform it is for.
    pub target: Platform,
    /// Where it goes.
    pub isolation: Isolation,
}

impl InstallRequest {
    /// What a project asks, for this server: its usual tools, shared.
    pub fn for_this_server(request: &RuntimeRequest) -> Self {
        InstallRequest {
            runtime: request.runtime,
            requirement: request.requirement.clone(),
            source: request.source.clone(),
            tools: tools_of(request.runtime)
                .iter()
                .map(|t| (*t).to_owned())
                .collect(),
            target: Platform::current(),
            isolation: Isolation::Shared,
        }
    }
}

impl InstallRequest {
    fn as_runtime_request(&self) -> RuntimeRequest {
        RuntimeRequest {
            runtime: self.runtime,
            requirement: self.requirement.clone(),
            source: self.source.clone(),
        }
    }
}

impl Installer {
    /// This installer where and for what `request` says.
    fn placed(&self, request: &InstallRequest) -> Installer {
        match &request.isolation {
            Isolation::Shared => self.clone(),
            Isolation::Dedicated(dir) => self.rooted_at(dir.clone()),
        }
        .for_platform(request.target)
    }
}

/// The programs a runtime brings.
pub fn tools_of(runtime: Runtime) -> &'static [&'static str] {
    match runtime {
        Runtime::Node => &["node", "npm", "npx"],
        Runtime::Bun => &["bun"],
        Runtime::Deno => &["deno"],
        Runtime::Python => &["python3"],
        Runtime::Rust => &["rustc", "cargo"],
        Runtime::Go => &["go"],
        Runtime::Ruby => &["ruby", "gem"],
        Runtime::Elixir => &["elixir", "mix", "erl"],
        Runtime::Php => &["php"],
        Runtime::Java => &["java"],
        Runtime::Maven => &["mvn"],
        Runtime::Gradle => &["gradle"],
        Runtime::Dotnet => &["dotnet"],
        Runtime::Rythme => &["rythme"],
        Runtime::Facile => &["facile"],
    }
}

/// How it went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStatus {
    /// Downloaded, checked and put in place now.
    Installed,
    /// A version that fits was there already.
    AlreadyInstalled,
}

/// What was done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    /// The runtime.
    pub runtime: Runtime,
    /// The version installed.
    pub version: Version,
    /// Where it is.
    pub home: PathBuf,
    /// Its programs, to put first in `PATH`.
    pub bin: PathBuf,
    /// The SHA-256 of the archive it came from, checked before it was unpacked.
    pub sha256: Option<String>,
    /// The tools asked, where they are.
    pub tools: BTreeMap<String, PathBuf>,
    /// Whether it was installed now.
    pub status: InstallStatus,
    /// What does not fit: a tool missing, another platform.
    pub incompatibilities: Vec<String>,
    /// The fingerprint of the key of its publishers that signed its list of
    /// checksums, when they sign it.
    pub signed_by: Option<String>,
    /// What its programs are told, to run on this server.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl InstallReport {
    /// In words, for a log: `rythme 2.2.0 installed (sha256 0123abcd…)`, then
    /// what does not fit, one line each.
    pub fn lines(&self) -> Vec<String> {
        let how = match self.status {
            InstallStatus::Installed => "installed",
            InstallStatus::AlreadyInstalled => "already installed",
        };
        let sum = self
            .sha256
            .as_deref()
            .map(|s| format!(" (sha256 {}…)", &s[..s.len().min(12)]))
            .unwrap_or_default();
        let signed = self
            .signed_by
            .as_deref()
            .map(|s| format!(", signed by {}", &s[..s.len().min(16)]))
            .unwrap_or_default();
        let mut lines = vec![format!(
            "{} {} {how}{sum}{signed}",
            self.runtime, self.version
        )];
        lines.extend(self.incompatibilities.iter().map(|i| format!("  ! {i}")));
        lines
    }
}

/// What provides runtimes.
#[async_trait]
pub trait RuntimeProvider: Send + Sync + std::fmt::Debug {
    /// Whether it can provide `runtime`.
    fn provides(&self, runtime: Runtime) -> bool;

    /// Whether it can install what `request` asks for on this server, or else
    /// why it cannot, when there is more to say.
    fn can_install(&self, request: &RuntimeRequest) -> Result<(), Option<String>> {
        if self.provides(request.runtime) {
            Ok(())
        } else {
            Err(None)
        }
    }

    /// Where its shared runtimes are.
    fn root(&self) -> &Path;

    /// Makes what `request` asks ready, and says what it did.
    async fn install(&self, request: &InstallRequest) -> HostrixResult<InstallReport>;

    /// What happened to the runtimes, oldest first.
    fn history(&self) -> Vec<HistoryEntry>;

    /// The software bill of materials of the runtimes in place (CycloneDX).
    fn sbom(&self) -> serde_json::Value;

    /// Installs the newest version `request` accepts, beside the others.
    async fn update(&self, request: &InstallRequest) -> HostrixResult<Updated>;

    /// Goes back to the previous version of `runtime`: what was used, and
    /// what is used now.
    fn roll_back(&self, runtime: Runtime) -> HostrixResult<(Version, Version)>;

    /// Lets a version held back be used again.
    fn restore(&self, runtime: Runtime, version: &Version) -> HostrixResult<()>;

    /// Removes a version, unless a release runs with it (`in_use`: the
    /// folders in the `PATH` of the releases that run).
    async fn uninstall(
        &self,
        runtime: Runtime,
        version: &Version,
        in_use: &[PathBuf],
    ) -> HostrixResult<()>;
}

#[async_trait]
impl RuntimeProvider for Installer {
    fn provides(&self, runtime: Runtime) -> bool {
        self.installs(runtime)
    }

    fn can_install(&self, request: &RuntimeRequest) -> Result<(), Option<String>> {
        if !self.installs(request.runtime) {
            return Err(None);
        }
        self.hindered(request).map_or(Ok(()), |why| Err(Some(why)))
    }

    fn root(&self) -> &Path {
        Installer::root(self)
    }

    fn history(&self) -> Vec<HistoryEntry> {
        Installer::history(self)
    }

    fn sbom(&self) -> serde_json::Value {
        Installer::sbom(self)
    }

    async fn update(&self, request: &InstallRequest) -> HostrixResult<Updated> {
        Installer::update(&self.placed(request), &request.as_runtime_request()).await
    }

    fn roll_back(&self, runtime: Runtime) -> HostrixResult<(Version, Version)> {
        Installer::roll_back(self, runtime)
    }

    fn restore(&self, runtime: Runtime, version: &Version) -> HostrixResult<()> {
        Installer::restore(self, runtime, version)
    }

    async fn uninstall(
        &self,
        runtime: Runtime,
        version: &Version,
        in_use: &[PathBuf],
    ) -> HostrixResult<()> {
        Installer::uninstall(self, runtime, version, in_use).await
    }

    async fn install(&self, request: &InstallRequest) -> HostrixResult<InstallReport> {
        let installer = self.placed(request);
        let before = installer.installed(request.runtime);
        let installed = Installer::install(&installer, &request.as_runtime_request()).await?;
        let mut incompatibilities = Vec::new();
        let here = Platform::current();
        if request.target != here {
            incompatibilities.push(format!(
                "made for {}-{}, this server is {}-{}: it cannot run here",
                request.target.os, request.target.arch, here.os, here.arch
            ));
        }
        let mut tools = BTreeMap::new();
        for tool in &request.tools {
            let path = installed.bin.join(tool);
            if path.is_file() {
                tools.insert(tool.clone(), path);
            } else {
                incompatibilities.push(format!(
                    "{tool} is not in {} {}",
                    installed.runtime, installed.version
                ));
            }
        }
        let sha256 = std::fs::read_to_string(installed.home.join(COMPLETE))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| s.len() == 64);
        let signed_by = std::fs::read_to_string(installed.home.join(crate::install::SIGNED))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Ok(InstallReport {
            env: installer.environment(request.runtime),
            status: if before.contains(&installed.version) {
                InstallStatus::AlreadyInstalled
            } else {
                InstallStatus::Installed
            },
            runtime: installed.runtime,
            version: installed.version,
            home: installed.home,
            bin: installed.bin,
            sha256,
            tools,
            incompatibilities,
            signed_by,
        })
    }
}
