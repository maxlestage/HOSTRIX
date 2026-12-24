//! # Hostrix hostrix-proxy-ha
//!
//! The proxy keeps serving while it changes:
//!
//! - **its configuration reloads hot** ([`Reloader`], on `SIGHUP`): the
//!   file is read again and checked; when valid, the new limits apply from
//!   the next request and connection, the certificates on disk are served
//!   again, and the connections under way are not touched; when not (a
//!   setting, or one certificate, is wrong), the running configuration
//!   stays whole, and the mistakes are said;
//! - **its routes change hot**: replaced whole at each release or domain
//!   change, as [`hostrix_proxy`] does;
//! - **its process can be replaced** with no client refused: its ports are
//!   shared ([`hostrix_proxy::listen`], SO_REUSEPORT), so the next
//!   `hostrixd` listens before the previous one stops accepting and
//!   finishes the connections it holds.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hostrix_config::{HostrixConfig, ProxySettings};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_proxy::{HttpProxy, Limits};
use hostrix_ssl::Certificates;

/// The limits of the proxy in `settings`.
pub fn limits(settings: &ProxySettings) -> Limits {
    Limits {
        max_body: u64::from(settings.max_body_mib) * 1024 * 1024,
        max_connections: usize::try_from(settings.max_connections).unwrap_or(usize::MAX),
        header_timeout: Duration::from_secs(u64::from(settings.header_timeout_secs)),
        upstream_timeout: Duration::from_secs(u64::from(settings.upstream_timeout_secs)),
        cache: u64::from(settings.cache_mib) * 1024 * 1024,
        cache_object: u64::from(settings.cache_object_mib) * 1024 * 1024,
        connections_per_address: settings.connections_per_address,
        ..Limits::default()
    }
}

/// What a reload changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reloaded {
    /// The limits now.
    pub limits: Limits,
    /// How many certificates are served.
    pub certificates: usize,
    /// The settings that need a restart to change (ports, addresses).
    pub needs_restart: Vec<String>,
}

/// Reloads the configuration of the proxy.
#[derive(Debug, Clone)]
pub struct Reloader {
    file: Option<PathBuf>,
    running: ProxySettings,
    proxy: HttpProxy,
    certificates: Option<Certificates>,
}

impl Reloader {
    /// Reloads `proxy` (and `certificates`) from `file`, `running` being the
    /// settings it was started with.
    pub fn new(
        file: Option<&Path>,
        running: ProxySettings,
        proxy: HttpProxy,
        certificates: Option<Certificates>,
    ) -> Self {
        Reloader {
            file: file.map(Path::to_path_buf),
            running,
            proxy,
            certificates,
        }
    }

    /// Reads the configuration again and applies what can change hot. A
    /// configuration that does not hold is refused whole.
    pub fn reload(&mut self) -> HostrixResult<Reloaded> {
        let config = HostrixConfig::load(self.file.as_deref())?;
        self.apply(&config.proxy)
    }

    /// Applies `settings` and the certificates on disk, once all of them
    /// are read and checked: nothing can fail after the first change.
    pub fn apply(&mut self, settings: &ProxySettings) -> HostrixResult<Reloaded> {
        let ready = self
            .certificates
            .as_ref()
            .map(Certificates::prepare)
            .transpose()?;
        let limits = limits(settings);
        self.proxy.reload(limits);
        let certificates = ready.map_or(0, hostrix_ssl::Ready::serve);
        let mut needs_restart = Vec::new();
        let r = &self.running;
        for (name, changed) in [
            ("proxy.http_port", r.http_port != settings.http_port),
            ("proxy.https_port", r.https_port != settings.https_port),
            ("proxy.acme_email", r.acme_email != settings.acme_email),
            (
                "proxy.app_port_start",
                r.app_port_start != settings.app_port_start,
            ),
            (
                "proxy.app_port_end",
                r.app_port_end != settings.app_port_end,
            ),
        ] {
            if changed {
                needs_restart.push(name.to_owned());
            }
        }
        if !needs_restart.is_empty() {
            tracing::warn!(
                settings = needs_restart.join(", "),
                "changed, applied at the next restart"
            );
        }
        // What applies now is the running configuration from here on.
        self.running = ProxySettings {
            http_port: self.running.http_port,
            https_port: self.running.https_port,
            acme_email: self.running.acme_email.clone(),
            app_port_start: self.running.app_port_start,
            app_port_end: self.running.app_port_end,
            ..settings.clone()
        };
        Ok(Reloaded {
            limits,
            certificates,
            needs_restart,
        })
    }
}

#[cfg(test)]
mod tests;
