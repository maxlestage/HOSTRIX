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
        Runtime::Php => &["php"],
        Runtime::Java => &["java"],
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
        let mut lines = vec![format!("{} {} {how}{sum}", self.runtime, self.version)];
        lines.extend(self.incompatibilities.iter().map(|i| format!("  ! {i}")));
        lines
    }
}

/// What provides runtimes.
#[async_trait]
pub trait RuntimeProvider: Send + Sync + std::fmt::Debug {
    /// Whether it can provide `runtime`.
    fn provides(&self, runtime: Runtime) -> bool;

    /// Where its shared runtimes are.
    fn root(&self) -> &Path;

    /// Makes what `request` asks ready, and says what it did.
    async fn install(&self, request: &InstallRequest) -> HostrixResult<InstallReport>;
}

#[async_trait]
impl RuntimeProvider for Installer {
    fn provides(&self, runtime: Runtime) -> bool {
        self.installs(runtime)
    }

    fn root(&self) -> &Path {
        Installer::root(self)
    }

    async fn install(&self, request: &InstallRequest) -> HostrixResult<InstallReport> {
        let installer = match &request.isolation {
            Isolation::Shared => self.clone(),
            Isolation::Dedicated(dir) => self.rooted_at(dir.clone()),
        }
        .for_platform(request.target);
        let before = installer.installed(request.runtime);
        let installed = Installer::install(
            &installer,
            &RuntimeRequest {
                runtime: request.runtime,
                requirement: request.requirement.clone(),
                source: request.source.clone(),
            },
        )
        .await?;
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
        Ok(InstallReport {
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
        })
    }
}
