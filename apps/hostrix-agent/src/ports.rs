//! The ports HOSTRIX gives, set aside in the kernel: those of the applications,
//! of the services, of the SSH of the machines and of the databases.
//!
//! Linux takes the local end of an outgoing connection from a wide range of
//! ports (32768 to 60999), where those HOSTRIX gives are too: on a busy server,
//! an application or a database starting again could find its own port held by
//! somebody's connection. The ports set aside are never taken so; a
//! program asking for one by its number still gets it.

use std::ops::RangeInclusive;
use std::path::Path;

use hostrix_config::HostrixConfig;

/// Where the kernel keeps them, of the network of the server.
pub const RESERVED: &str = "/proc/sys/net/ipv4/ip_local_reserved_ports";

/// The ports HOSTRIX gives, for `config`. Those of the machines and of the
/// databases even without any: they may come later, and only the agent starting
/// or reading its configuration again would set them aside.
fn given(config: &HostrixConfig) -> [RangeInclusive<u16>; 4] {
    [
        config.proxy.app_port_start..=config.proxy.app_port_end,
        config.network.service_port_start..=config.network.service_port_end,
        config.compute.ssh_port_start..=config.compute.ssh_port_end,
        config.databases.port_start..=config.databases.port_end,
    ]
}

/// The ranges of `text`, as the kernel writes them: `8080,9000-9010`.
fn ranges(text: &str) -> Vec<RangeInclusive<u16>> {
    text.trim()
        .split(',')
        .filter_map(|range| {
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            Some(first.parse().ok()?..=last.parse().ok()?)
        })
        .collect()
}

/// Sets the ports of `config` aside in `file`, beside those somebody else set
/// aside. Whether there was something to change.
pub fn set_aside(config: &HostrixConfig, file: &Path) -> std::io::Result<bool> {
    let before = std::fs::read_to_string(file)?;
    let held = ranges(&before);
    let missing: Vec<_> = given(config)
        .into_iter()
        .filter(|wanted| {
            !held
                .iter()
                .any(|held| held.contains(wanted.start()) && held.contains(wanted.end()))
        })
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let all: Vec<String> = held
        .iter()
        .chain(&missing)
        .map(|range| format!("{}-{}", range.start(), range.end()))
        .collect();
    std::fs::write(file, all.join(","))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ports_given_are_set_aside_beside_those_of_others() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("reserved");
        let config = HostrixConfig::default();

        std::fs::write(&file, "\n").unwrap();
        assert!(set_aside(&config, &file).unwrap());
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept, "41000-41999,40000-40999,42000-42099,43000-43099");
        assert!(!set_aside(&config, &file).unwrap(), "nothing left to do");

        // As the kernel says it: the neighbours made one, others kept.
        std::fs::write(&file, "8080,40000-42099,43000-43099\n").unwrap();
        assert!(!set_aside(&config, &file).unwrap());
        let config =
            HostrixConfig::from_toml_str("[proxy]\napp_port_start = 44000\napp_port_end = 44099")
                .unwrap();
        assert!(set_aside(&config, &file).unwrap());
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept, "8080-8080,40000-42099,43000-43099,44000-44099");

        assert!(set_aside(&config, &dir.path().join("none")).is_err());
    }
}
