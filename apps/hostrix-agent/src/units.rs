//! The services of the applications, made by the agent for hostrixd when
//! `[deployments] native_isolation = "systemd"` (hostrixd has no privilege:
//! `hostrix_native::broker`). The agent decides how each unit is written:
//! a Linux user of the application's own, its artifact read-only, the data
//! and the configuration of HOSTRIX out of sight.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hostrix_config::HostrixConfig;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_native::broker;
use hostrix_native::systemd::{LocalUnits, RealSystemctl, UNIT_DIR, UnitSettings};

/// The user hostrixd runs as.
pub const HOSTRIXD_USER: &str = "hostrix";

/// The id (third field) of `name` in a file like `/etc/passwd` or
/// `/etc/group`.
pub fn id_of(file: &str, name: &str) -> Option<u32> {
    file.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == name).then_some(())?;
        fields.nth(1)?.parse().ok()
    })
}

/// How the agent writes the units of the applications.
pub fn settings(config: &HostrixConfig) -> UnitSettings {
    let data = &config.paths.data_dir;
    UnitSettings {
        user_prefix: "hostrix-app".to_owned(),
        logs: data.join("logs/instances"),
        env_dir: PathBuf::from("/run/hostrix/env"),
        stop_timeout_secs: 30,
        // Everything HOSTRIX keeps but the artifacts (mounted read-only).
        hidden: [
            "db", "secrets", "cluster", "backups", "repos", "builds", "volumes",
        ]
        .iter()
        .map(|d| data.join(d))
        .chain([PathBuf::from("/etc/hostrix")])
        .collect(),
    }
}

/// Serves the services of the applications on `socket`, to the user of
/// hostrixd only.
pub fn start(config: &HostrixConfig, socket: &Path) -> HostrixResult<tokio::task::JoinHandle<()>> {
    let passwd = std::fs::read_to_string("/etc/passwd")?;
    let group = std::fs::read_to_string("/etc/group")?;
    let uid = id_of(&passwd, HOSTRIXD_USER).ok_or_else(|| {
        HostrixError::Config(format!("no user {HOSTRIXD_USER}: run scripts/install.sh"))
    })?;
    let gid = id_of(&group, HOSTRIXD_USER);
    let listener = broker::bind(socket)?;
    std::os::unix::fs::chown(socket, None, gid)?;
    let host = Arc::new(LocalUnits::new(
        UNIT_DIR,
        settings(config),
        Arc::new(RealSystemctl),
    ));
    tracing::info!(socket = %socket.display(), "the services of the applications are made here");
    Ok(tokio::spawn(async move {
        if let Err(error) = broker::serve(listener, host, Some(uid)).await {
            tracing::error!(%error, "the services of the applications can no longer be made");
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_read_from_passwd_and_group() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\nhostrix:x:998:997::/var/lib/hostrix:/usr/sbin/nologin\n";
        assert_eq!(id_of(passwd, "hostrix"), Some(998));
        assert_eq!(id_of(passwd, "root"), Some(0));
        assert_eq!(id_of(passwd, "hostri"), None);
        assert_eq!(id_of("hostrix:x:997:\n", "hostrix"), Some(997));
        assert_eq!(id_of("broken", "broken"), None);
    }

    #[test]
    fn the_applications_never_see_what_hostrix_keeps() {
        let config = HostrixConfig::default();
        let settings = settings(&config);
        let data = &config.paths.data_dir;
        for hidden in ["db", "secrets", "cluster", "backups"] {
            assert!(settings.hidden.contains(&data.join(hidden)), "{hidden}");
        }
        assert!(settings.hidden.contains(&PathBuf::from("/etc/hostrix")));
        assert!(!settings.hidden.iter().any(|p| p.ends_with("artifacts")));
    }
}
