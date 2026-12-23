//! # Hostrix hostrix-domains
//!
//! The domains of the applications:
//!
//! - **automatic sub-domains**: with a base domain configured
//!   (`apps.example.com`, its wildcard `*.apps.example.com` pointing to the
//!   server), every application gets `<name>.apps.example.com` at creation,
//!   verified at once;
//! - **custom domains** (`shop.com`): added to the production of an
//!   application, then **verified by DNS**: every address the name
//!   resolves to must be one of the server's ([`Domains::verify`]), so that
//!   all its traffic comes here and Let's Encrypt can validate it; the
//!   answer says what to change when it does not ([`Verification`]);
//! - a name under the base domain belongs to the application it names:
//!   `shop.apps.example.com` cannot be added to another application.
//!
//! The DNS is behind the [`Resolve`] port: the resolver of the system
//! ([`SystemResolver`]), or one that answers what it is told
//! ([`MemoryResolver`], for the tests).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_database::models::{Domain, TlsStatus};
use hostrix_database::stores::{Stores, normalize_hostname};
use serde::{Deserialize, Serialize};

/// Where names are resolved.
#[async_trait]
pub trait Resolve: Send + Sync {
    /// The addresses (A and AAAA) of `host`; none when it does not exist.
    async fn addresses(&self, host: &str) -> HostrixResult<Vec<IpAddr>>;
}

/// The resolver of the system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl Resolve for SystemResolver {
    async fn addresses(&self, host: &str) -> HostrixResult<Vec<IpAddr>> {
        match tokio::net::lookup_host((host, 0)).await {
            Ok(found) => {
                let mut addresses: Vec<IpAddr> = found.map(|a| a.ip()).collect();
                addresses.sort();
                addresses.dedup();
                Ok(addresses)
            }
            // A name that does not exist resolves to nothing.
            Err(error) => {
                tracing::debug!(%host, %error, "not resolved");
                Ok(Vec::new())
            }
        }
    }
}

/// A resolver that answers what it is told.
#[derive(Debug, Default)]
pub struct MemoryResolver(Mutex<HashMap<String, Vec<IpAddr>>>);

impl MemoryResolver {
    /// A resolver knowing no name.
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// `host` resolves to `addresses` (none: it does not exist).
    pub fn set(&self, host: &str, addresses: &[&str]) {
        let addresses = addresses.iter().filter_map(|a| a.parse().ok()).collect();
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(host.to_ascii_lowercase(), addresses);
    }
}

#[async_trait]
impl Resolve for MemoryResolver {
    async fn addresses(&self, host: &str) -> HostrixResult<Vec<IpAddr>> {
        let names = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let host = host.to_ascii_lowercase();
        // A wildcard answers for its sub-domains, as in the DNS.
        let found = names.get(&host).cloned().or_else(|| {
            let (_, parent) = host.split_once('.')?;
            names.get(&format!("*.{parent}")).cloned()
        });
        Ok(found.unwrap_or_default())
    }
}

/// What the DNS says of a domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verification {
    /// The domain.
    pub hostname: String,
    /// Whether every address it resolves to is the server's.
    pub verified: bool,
    /// The addresses of the server.
    pub expected: Vec<IpAddr>,
    /// The addresses it resolves to.
    pub found: Vec<IpAddr>,
    /// What to do, when it is not verified.
    pub hint: Option<String>,
}

/// How the domains are managed.
#[derive(Clone)]
pub struct Domains {
    stores: Stores,
    resolver: Arc<dyn Resolve>,
    addresses: Vec<IpAddr>,
    base: Option<String>,
    homes: Vec<String>,
}

impl std::fmt::Debug for Domains {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Domains")
            .field("addresses", &self.addresses)
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Domains {
    /// Domains in `stores`, checked with `resolver` against the server's
    /// `addresses`; `base` gives the automatic sub-domains.
    pub fn new(
        stores: Stores,
        resolver: Arc<dyn Resolve>,
        addresses: Vec<IpAddr>,
        base: Option<&str>,
    ) -> HostrixResult<Self> {
        let base = base.map(normalize_hostname).transpose()?;
        Ok(Domains {
            stores,
            resolver,
            addresses,
            base,
            homes: Vec::new(),
        })
    }

    /// The same, `homes` being the addresses of HOSTRIX itself: no
    /// application has them.
    pub fn with_home(mut self, homes: impl IntoIterator<Item = String>) -> Self {
        self.homes.extend(homes);
        self
    }

    /// The automatic sub-domain of the application `name`, when there is a
    /// base domain.
    pub fn subdomain(&self, name: &str) -> Option<String> {
        self.base
            .as_ref()
            .map(|base| format!("{name}.{base}"))
            .filter(|hostname| !self.homes.contains(hostname))
    }

    /// The addresses of the server: those configured, or else those of
    /// the base domain's wildcard.
    async fn expected(&self) -> HostrixResult<Vec<IpAddr>> {
        if !self.addresses.is_empty() {
            return Ok(self.addresses.clone());
        }
        if let Some(base) = &self.base {
            let found = self
                .resolver
                .addresses(&format!("hostrix-check.{base}"))
                .await?;
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Err(HostrixError::Config(
            "the addresses of the server are unknown: set domains.server_addresses (or a base domain whose wildcard points here)".into(),
        ))
    }

    /// Checks the DNS of `hostname`.
    pub async fn check(&self, hostname: &str) -> HostrixResult<Verification> {
        let hostname = normalize_hostname(hostname)?;
        let expected = self.expected().await?;
        let mut found = self.resolver.addresses(&hostname).await?;
        found.sort();
        found.dedup();
        let verified = !found.is_empty() && found.iter().all(|a| expected.contains(a));
        let shown = |list: &[IpAddr]| {
            list.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let records = expected
            .iter()
            .map(|a| match a {
                IpAddr::V4(_) => format!("A {a}"),
                IpAddr::V6(_) => format!("AAAA {a}"),
            })
            .collect::<Vec<_>>()
            .join(" and ");
        let hint = if verified {
            None
        } else if found.is_empty() {
            Some(format!(
                "{hostname} does not resolve: add the record {records} to it"
            ))
        } else {
            Some(format!(
                "{hostname} points to {} instead: its records must be {records} only",
                shown(&found)
            ))
        };
        Ok(Verification {
            hostname,
            verified,
            expected,
            found,
            hint,
        })
    }

    /// Whether `hostname` is under the base domain but names another
    /// application than `app_name`.
    fn reserved(&self, hostname: &str, app_name: &str) -> bool {
        let Some(base) = &self.base else {
            return false;
        };
        match hostname.strip_suffix(&format!(".{base}")) {
            Some(label) => label != app_name,
            None => hostname == base,
        }
    }

    /// Adds `hostname` to the production of `app`, then checks its DNS (a
    /// domain not pointing here yet is kept, not verified).
    pub async fn add(
        &self,
        app: AppId,
        hostname: &str,
    ) -> HostrixResult<(Domain, Option<Verification>)> {
        self.add_to(app, "production", hostname).await
    }

    /// Adds `hostname` to the environment `environment` of `app`, then
    /// verifies it as [`Domains::add`] does.
    pub async fn add_to(
        &self,
        app: AppId,
        environment: &str,
        hostname: &str,
    ) -> HostrixResult<(Domain, Option<Verification>)> {
        let hostname = normalize_hostname(hostname)?;
        if self.homes.contains(&hostname) {
            return Err(HostrixError::Conflict(format!(
                "{hostname} is an address of HOSTRIX itself (api.public_url, objects.domain)"
            )));
        }
        let record = self.stores.apps().get(app).await?;
        if self.reserved(&hostname, &record.name) {
            return Err(HostrixError::Conflict(format!(
                "{hostname} is reserved: the names under the base domain are those of the applications"
            )));
        }
        let environment = self.stores.environments().named(app, environment).await?;
        let domain = self.stores.domains().add(environment.id, &hostname).await?;
        match self.verify(app, &hostname).await {
            Ok((domain, verification)) => Ok((domain, Some(verification))),
            // Kept, to be verified once the addresses are known.
            Err(error) if error.kind() == hostrix_core::ErrorKind::Config => Ok((domain, None)),
            Err(error) => Err(error),
        }
    }

    /// The automatic sub-domain of `app`, added and verified (a base
    /// domain's wildcard points here); `None` without a base domain.
    pub async fn add_automatic(&self, app: AppId) -> HostrixResult<Option<Domain>> {
        let record = self.stores.apps().get(app).await?;
        let Some(hostname) = self.subdomain(&record.name) else {
            return Ok(None);
        };
        let environment = self.stores.environments().production(app).await?;
        let domain = match self.stores.domains().by_hostname(&hostname).await {
            Ok(existing) if existing.app == app => existing,
            Ok(_) => {
                return Err(HostrixError::Conflict(format!(
                    "{hostname} is already used by another application"
                )));
            }
            Err(_) => self.stores.domains().add(environment.id, &hostname).await?,
        };
        let domain = self
            .stores
            .domains()
            .set_status(domain.id, true, domain.tls, domain.tls_expires_at)
            .await?;
        Ok(Some(domain))
    }

    /// Checks the DNS of `hostname` of `app` again and records the result;
    /// a domain that no longer points here loses its verification.
    pub async fn verify(
        &self,
        app: AppId,
        hostname: &str,
    ) -> HostrixResult<(Domain, Verification)> {
        let domain = self.of_app(app, hostname).await?;
        let verification = if self.subdomain_of(app, &domain.hostname).await? {
            // The wildcard of the base points here.
            Verification {
                hostname: domain.hostname.clone(),
                verified: true,
                expected: Vec::new(),
                found: Vec::new(),
                hint: None,
            }
        } else {
            self.check(&domain.hostname).await?
        };
        let tls = if verification.verified {
            domain.tls
        } else {
            TlsStatus::None
        };
        let expires = if verification.verified {
            domain.tls_expires_at
        } else {
            None
        };
        let domain = self
            .stores
            .domains()
            .set_status(domain.id, verification.verified, tls, expires)
            .await?;
        Ok((domain, verification))
    }

    async fn subdomain_of(&self, app: AppId, hostname: &str) -> HostrixResult<bool> {
        let name = self.stores.apps().get(app).await?.name;
        Ok(self.subdomain(&name).as_deref() == Some(hostname))
    }

    /// The domain `hostname` of `app`.
    pub async fn of_app(&self, app: AppId, hostname: &str) -> HostrixResult<Domain> {
        let domain = self.stores.domains().by_hostname(hostname).await?;
        if domain.app != app {
            return Err(HostrixError::not_found("domain", hostname));
        }
        Ok(domain)
    }

    /// Removes `hostname` from `app`.
    pub async fn remove(&self, app: AppId, hostname: &str) -> HostrixResult<Domain> {
        let domain = self.of_app(app, hostname).await?;
        self.stores.domains().remove(domain.id).await?;
        Ok(domain)
    }
}

#[cfg(test)]
mod tests;
