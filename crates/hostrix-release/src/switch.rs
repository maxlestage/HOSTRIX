//! A change of runtime (native process ↔ container), checked before
//! anything changes, the data saved first, never moved nor deleted.
//!
//! [`check`] reads the release running and the mode asked:
//!
//! - **refused** when the application could not run, or when its data would
//!   be at risk: a container mode without a container engine; native for an
//!   application built from its own Dockerfile; native while it keeps
//!   volumes (their data would not be reachable: nothing is migrated, the
//!   volumes stay where they are); an application keeping data while no
//!   backup can be made first;
//! - **warned** of what does not follow: files a native instance wrote in
//!   its folder (they never outlived a release), its state folder under
//!   systemd.
//!
//! The deployer then backs the server up (when it can) before the new
//! release is built; the previous one runs until the new one is healthy.

use hostrix_contracts::model::{ExecutionMode, Stack};
use serde::{Deserialize, Serialize};

use crate::ReleaseConfig;

/// What a change of runtime would do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchCheck {
    /// Why it cannot be done; empty when it can.
    pub blocking: Vec<String>,
    /// What does not follow, for people to know.
    pub warnings: Vec<String>,
    /// Whether the application keeps data, backed up first.
    pub keeps_data: bool,
}

impl SwitchCheck {
    /// Whether it can be done.
    pub fn allowed(&self) -> bool {
        self.blocking.is_empty()
    }
}

/// What the server can do, as far as it is known (`None`: unknown, not
/// checked here).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Server {
    /// Whether it has a container engine.
    pub engine: Option<bool>,
    /// Whether a backup can be made before.
    pub backups: Option<bool>,
}

/// Checks switching the release `current` to `to` (`None`: HOSTRIX
/// chooses again, decided at the build).
pub fn check(current: &ReleaseConfig, to: Option<ExecutionMode>, server: Server) -> SwitchCheck {
    let mut out = SwitchCheck {
        keeps_data: !current.volumes.is_empty(),
        ..SwitchCheck::default()
    };
    let volumes: Vec<&str> = current.volumes.iter().map(|v| v.name.as_str()).collect();
    match to {
        Some(to) if to == current.mode => {}
        Some(ExecutionMode::Container) => {
            if server.engine == Some(false) {
                out.blocking
                    .push("this server has no container engine (Docker or Podman)".into());
            }
            out.warnings.push(
                "files the native instances wrote in their folder are not carried over (they never \
                 outlived a release); under systemd, its state folder is not mounted: declare a \
                 volume for what must be kept"
                    .into(),
            );
        }
        Some(ExecutionMode::Native) => {
            if current.stack == Stack::Docker {
                out.blocking
                    .push("it is built from its own Dockerfile: it runs in a container".into());
            }
            if !volumes.is_empty() {
                out.blocking.push(format!(
                    "its volumes ({}) would not be reachable natively: nothing is migrated, their \
                     data stays where it is; remove them from hostrix.toml first if they are no \
                     longer needed",
                    volumes.join(", ")
                ));
            }
        }
        None => {}
    }
    let switching = to.is_none_or(|to| to != current.mode);
    if switching && out.keeps_data && server.backups == Some(false) {
        out.blocking.push(format!(
            "it keeps data ({}): configure [backups] first, the server is backed up before a \
             change of runtime",
            volumes.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use hostrix_contracts::model::{Artifact, ResourceLimits, VolumeMount};
    use hostrix_core::id::BuildId;

    use super::*;

    fn release(mode: ExecutionMode, stack: Stack, volumes: &[&str]) -> ReleaseConfig {
        ReleaseConfig {
            before: None,
            in_previews: false,
            workers: Default::default(),
            placement: Default::default(),
            schema: 1,
            artifact: Artifact {
                build: BuildId::new(),
                location: "x".into(),
                sha256: "0".repeat(64),
                mode,
                start_command: None,
            },
            mode,
            mode_decided_by: "server".into(),
            mode_reasons: Vec::new(),
            stack,
            framework: None,
            port: None,
            instances: 1,
            health: None,
            limits: ResourceLimits::default(),
            env: Default::default(),
            secrets: Vec::new(),
            volumes: volumes
                .iter()
                .map(|v| VolumeMount {
                    name: (*v).into(),
                    path: format!("/var/lib/{v}"),
                })
                .collect(),
            commit: "0".repeat(40),
            branch: None,
            strategy: Default::default(),
            routing: Default::default(),
            edge: Default::default(),
            access: Default::default(),
            canary: Default::default(),
            triggers: Default::default(),
            sleep_after_secs: None,
            migrations: None,
        }
    }

    const ALL_THERE: Server = Server {
        engine: Some(true),
        backups: Some(true),
    };

    #[test]
    fn to_a_container_needs_an_engine_and_says_what_stays_behind() {
        let native = release(ExecutionMode::Native, Stack::Node, &[]);
        let fine = check(&native, Some(ExecutionMode::Container), ALL_THERE);
        assert!(fine.allowed());
        assert!(fine.warnings[0].contains("not carried over"));
        let no_engine = check(
            &native,
            Some(ExecutionMode::Container),
            Server {
                engine: Some(false),
                ..ALL_THERE
            },
        );
        assert!(no_engine.blocking[0].contains("no container engine"));
        // Unknown: left to the deployer.
        assert!(check(&native, Some(ExecutionMode::Container), Server::default()).allowed());
    }

    #[test]
    fn native_never_strands_data_nor_a_dockerfile() {
        let with_data = release(
            ExecutionMode::Container,
            Stack::Python,
            &["data", "uploads"],
        );
        let refused = check(&with_data, Some(ExecutionMode::Native), ALL_THERE);
        assert!(!refused.allowed());
        assert!(refused.blocking[0].contains("its volumes (data, uploads)"));
        assert!(refused.blocking[0].contains("nothing is migrated"));
        assert!(refused.keeps_data);

        let dockerfile = release(ExecutionMode::Container, Stack::Docker, &[]);
        let refused = check(&dockerfile, Some(ExecutionMode::Native), ALL_THERE);
        assert!(refused.blocking[0].contains("its own Dockerfile"));

        let plain = release(ExecutionMode::Container, Stack::Go, &[]);
        assert!(check(&plain, Some(ExecutionMode::Native), ALL_THERE).allowed());
    }

    #[test]
    fn data_is_backed_up_first_or_nothing_changes() {
        let with_data = release(ExecutionMode::Native, Stack::Docker, &["data"]);
        let no_backups = Server {
            backups: Some(false),
            ..ALL_THERE
        };
        let refused = check(&with_data, None, no_backups);
        assert!(
            refused.blocking[0].contains("configure [backups] first"),
            "{refused:?}"
        );
        // The same mode: nothing changes, nothing to back up.
        let same = release(ExecutionMode::Container, Stack::Go, &["data"]);
        assert!(check(&same, Some(ExecutionMode::Container), no_backups).allowed());
        // Without data, no backup needed.
        let stateless = release(ExecutionMode::Container, Stack::Go, &[]);
        assert!(check(&stateless, Some(ExecutionMode::Native), no_backups).allowed());
    }
}
