//! The cgroup systemd hands to hostrixd (`Delegate=yes` in its unit): the
//! limits of builds without any privilege.
//!
//! systemd gives the cgroup of the service to its user. The kernel lets a
//! cgroup hand controllers down to its children only when it holds no
//! process itself: hostrixd first moves itself (and whatever it started
//! already) into a child, `<cgroup>/hostrixd`, then hands `cpu`, `memory`
//! and `pids` down. Each build then gets `<cgroup>/builds/<build>`, with
//! its limits ([`crate::Cgroup`]).

use std::path::{Path, PathBuf};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

/// Where cgroups v2 are mounted.
pub const CGROUP_MOUNT: &str = "/sys/fs/cgroup";

/// The controllers builds are limited by.
const CONTROLLERS: [&str; 3] = ["cpu", "memory", "pids"];

/// The cgroup of this process, from `/proc/self/cgroup` (its `0::/path`
/// line, cgroups v2), under `mount`.
pub fn own_cgroup(proc_cgroup: &str, mount: &Path) -> Option<PathBuf> {
    let path = proc_cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    let relative = path.trim_start_matches('/');
    (!relative.is_empty()).then(|| mount.join(relative))
}

/// The cgroup delegated to hostrixd, taken over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegated {
    root: PathBuf,
}

impl Delegated {
    /// Takes over the delegated cgroup `own`: `pids` (this process and
    /// what it started) moved into `<own>/hostrixd`, the controllers handed
    /// down. Fails, saying why, when it was not delegated.
    pub fn take(own: &Path, pids: &[u32]) -> HostrixResult<Self> {
        let unavailable = |why: String| HostrixError::Unavailable(why);
        let controllers = std::fs::read_to_string(own.join("cgroup.controllers"))
            .map_err(|e| unavailable(format!("{} is not a cgroup v2: {e}", own.display())))?;
        let missing: Vec<&str> = CONTROLLERS
            .iter()
            .copied()
            .filter(|c| !controllers.split_whitespace().any(|have| have == *c))
            .collect();
        if !missing.is_empty() {
            return Err(unavailable(format!(
                "the controllers {} are not delegated to {} (Delegate=yes in the unit)",
                missing.join(", "),
                own.display()
            )));
        }
        let home = own.join("hostrixd");
        std::fs::create_dir_all(&home).map_err(|e| {
            unavailable(format!(
                "{} is not ours (Delegate=yes in the unit): {e}",
                own.display()
            ))
        })?;
        // Every process of the cgroup, ours first, into the child.
        let mut moving: Vec<u32> = pids.to_vec();
        if let Ok(listed) = std::fs::read_to_string(own.join("cgroup.procs")) {
            moving.extend(listed.lines().filter_map(|l| l.trim().parse::<u32>().ok()));
        }
        moving.dedup();
        for pid in moving {
            std::fs::write(home.join("cgroup.procs"), pid.to_string()).map_err(|e| {
                unavailable(format!(
                    "process {pid} not moved into {}: {e}",
                    home.display()
                ))
            })?;
        }
        let wanted: Vec<String> = CONTROLLERS.iter().map(|c| format!("+{c}")).collect();
        std::fs::write(own.join("cgroup.subtree_control"), wanted.join(" ")).map_err(|e| {
            unavailable(format!(
                "the controllers not handed down in {}: {e}",
                own.display()
            ))
        })?;
        Ok(Delegated {
            root: own.to_path_buf(),
        })
    }

    /// The cgroup of this process, taken over if systemd delegated it.
    pub fn detect() -> HostrixResult<Self> {
        let proc_cgroup = std::fs::read_to_string("/proc/self/cgroup")?;
        let own = own_cgroup(&proc_cgroup, Path::new(CGROUP_MOUNT))
            .ok_or_else(|| HostrixError::Unavailable("not in a cgroup v2 of its own".into()))?;
        Self::take(&own, &[std::process::id()])
    }

    /// Where builds get their cgroups.
    pub fn root(&self) -> &Path {
        &self.root
    }
}
