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
//! - an application of an **organisation** proves too that the domain is of
//!   its organisation, with a TXT record ([`OWNER_NAME`]): addresses alone do
//!   not say whose it is, when several share a server;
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
use hostrix_core::id::{AppId, EnvironmentId, OrganizationId};
use hostrix_database::models::{Domain, TlsStatus};
use hostrix_database::stores::{Stores, normalize_hostname};
use serde::{Deserialize, Serialize};

/// Where names are resolved.
#[async_trait]
pub trait Resolve: Send + Sync {
    /// The addresses (A and AAAA) of `host`; none when it does not exist.
    async fn addresses(&self, host: &str) -> HostrixResult<Vec<IpAddr>>;

    /// The texts (TXT) of `host`; none when it does not exist.
    async fn texts(&self, host: &str) -> HostrixResult<Vec<String>>;

    /// The addresses this server has on the Internet, when it knows them.
    fn own(&self) -> Vec<IpAddr> {
        Vec::new()
    }
}

/// The resolver of the system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl Resolve for SystemResolver {
    fn own(&self) -> Vec<IpAddr> {
        hostrix_core::net::own()
    }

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

    async fn texts(&self, host: &str) -> HostrixResult<Vec<String>> {
        let failed = |e| HostrixError::Unavailable(format!("the DNS cannot be asked: {e}"));
        let resolver = hickory_resolver::TokioResolver::builder_tokio()
            .and_then(|builder| builder.build())
            .map_err(failed)?;
        // From the root: never a domain the server searches in.
        let found = match resolver.txt_lookup(format!("{host}.")).await {
            Ok(found) => found,
            // Whether there is none is said; that nobody answered is not that.
            Err(error) if error.is_no_records_found() || error.is_nx_domain() => {
                return Ok(Vec::new());
            }
            Err(error) => return Err(failed(error)),
        };
        let texts = found
            .answers()
            .iter()
            .filter_map(|record| match &record.data {
                hickory_resolver::proto::rr::RData::TXT(text) => Some(text.to_string()),
                _ => None,
            });
        Ok(texts.collect())
    }
}

/// A resolver that answers what it is told.
#[derive(Debug, Default)]
pub struct MemoryResolver(
    Mutex<HashMap<String, Vec<IpAddr>>>,
    Mutex<HashMap<String, String>>,
);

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

    /// `host` has the text `text`.
    pub fn say(&self, host: &str, text: &str) {
        self.1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(host.to_ascii_lowercase(), text.to_owned());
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

    async fn texts(&self, host: &str) -> HostrixResult<Vec<String>> {
        let texts = self.1.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(texts.get(host).cloned().into_iter().collect())
    }
}

/// The name under a domain where its owner says which organisation of this
/// HOSTRIX may use it.
pub const OWNER_NAME: &str = "_hostrix";

/// What it says there.
fn owner_text(organization: OrganizationId) -> String {
    format!("hostrix-organization={organization}")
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

    /// The addresses of the server: those configured, or else its own and
    /// those of the names that lead to it: the base domain's wildcard,
    /// HOSTRIX itself.
    async fn expected(&self) -> HostrixResult<Vec<IpAddr>> {
        if !self.addresses.is_empty() {
            return Ok(self.addresses.clone());
        }
        let mut all = self.resolver.own();
        let base = self.base.as_ref();
        let base = base.map(|base| format!("hostrix-check.{base}"));
        for name in base.iter().chain(&self.homes) {
            match name.parse() {
                Ok(address) => all.push(address),
                Err(_) => all.extend(self.resolver.addresses(name).await?),
            }
        }
        all.sort();
        all.dedup();
        if !all.is_empty() {
            return Ok(all);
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

    /// Checks that the domain `said` is about may be used by `app`, and says
    /// it: of an organisation, the domain itself says so, or one above it.
    /// Whether it points here is another thing: its visitors may come through
    /// a network in front of this server.
    async fn owned(
        &self,
        app: AppId,
        mut said: Verification,
    ) -> HostrixResult<(Verification, bool)> {
        let Some(home) = self.stores.organizations().home_of(app).await? else {
            return Ok((said, true));
        };
        let wanted = owner_text(home.organization);
        let mut name = said.hostname.as_str();
        while name.contains('.') {
            let texts = self.resolver.texts(&format!("{OWNER_NAME}.{name}")).await?;
            if texts.iter().any(|text| text.trim() == wanted) {
                return Ok((said, true));
            }
            name = name.split_once('.').map_or("", |(_, above)| above);
        }
        said.verified = false;
        let points = match said.hint.take() {
            Some(hint) => hint,
            None => format!("{} points here", said.hostname),
        };
        said.hint = Some(format!(
            "{points}; that it is of your organisation is still to prove: add the record \
             TXT {OWNER_NAME}.{0} (or of a domain above it) with the value {wanted}",
            said.hostname
        ));
        Ok((said, false))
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
        // One that another application asked for and never proved does not
        // keep out who does.
        if let Ok(other) = self.stores.domains().by_hostname(&hostname).await
            && other.app != app
            && !other.verified
            && let Ok(said) = self.check(&hostname).await
            && let Ok((said, _)) = self.owned(app, said).await
            && said.verified
        {
            tracing::info!(%hostname, from = %other.app, to = %app, "an unverified domain changes hands");
            self.stores.domains().remove(other.id).await?;
        }
        let domain = self.stores.domains().add(environment.id, &hostname).await?;
        match self.verify(app, &hostname).await {
            Ok((domain, verification)) => Ok((domain, Some(verification))),
            // Kept, to be verified once the addresses are known, or the DNS
            // answers.
            Err(error)
                if matches!(
                    error.kind(),
                    hostrix_core::ErrorKind::Config | hostrix_core::ErrorKind::Unavailable
                ) =>
            {
                Ok((domain, None))
            }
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
        self.under_base(app, environment.id, &hostname)
            .await
            .map(Some)
    }

    /// The automatic sub-domain of the environment `name` of `app`,
    /// `<name>-<app>.<base>`, as [`Domains::add_automatic`] does for its
    /// production; `None` without a base domain, or when it makes too long a
    /// name.
    pub async fn add_automatic_to(&self, app: AppId, name: &str) -> HostrixResult<Option<Domain>> {
        let record = self.stores.apps().get(app).await?;
        let environment = self.stores.environments().named(app, name).await?;
        if environment.name == "production" {
            return self.add_automatic(app).await;
        }
        let label = format!("{name}-{}", record.name);
        // The most one label of a name may have.
        let Some(hostname) = self.subdomain(&label).filter(|_| label.len() <= 63) else {
            return Ok(None);
        };
        self.under_base(app, environment.id, &hostname)
            .await
            .map(Some)
    }

    /// Gives each application, and each of its environments, its automatic
    /// sub-domain, when it has none; how many have one. The previews get
    /// theirs with their next push.
    pub async fn name_all(&self) -> HostrixResult<usize> {
        let mut named = 0;
        for app in self.stores.apps().list().await? {
            for environment in self.stores.environments().of_app(app.id).await? {
                if environment.name.starts_with("preview-") {
                    continue;
                }
                match self.add_automatic_to(app.id, &environment.name).await {
                    Ok(given) => named += usize::from(given.is_some()),
                    Err(error) => {
                        tracing::warn!(app = %app.name, environment = %environment.name, %error, "no automatic sub-domain");
                    }
                }
            }
        }
        Ok(named)
    }

    async fn under_base(
        &self,
        app: AppId,
        environment: EnvironmentId,
        hostname: &str,
    ) -> HostrixResult<Domain> {
        let domain = match self.stores.domains().by_hostname(hostname).await {
            Ok(existing) if existing.app == app => existing,
            Ok(_) => {
                return Err(HostrixError::Conflict(format!(
                    "{hostname} is already used by another application"
                )));
            }
            Err(_) => self.stores.domains().add(environment, hostname).await?,
        };
        self.stores
            .domains()
            .set_status(domain.id, true, domain.tls, domain.tls_expires_at)
            .await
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
            let said = self.check(&domain.hostname).await?;
            // Proved already: asked once.
            let served = self.stores.domains().served(app).await?;
            let served = domain.verified || served.iter().any(|one| one.id == domain.id);
            let (said, owned) = match served {
                true => (said, true),
                false => self.owned(app, said).await?,
            };
            // Kept, for when its application joins an organisation, or its
            // addresses change.
            if owned {
                self.stores.domains().proved(&domain).await?;
            }
            said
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

    /// Whether `hostname`, of `app`, is one HOSTRIX gave it under the base
    /// domain: that of its production, or `<environment>-<app>`.
    async fn subdomain_of(&self, app: AppId, hostname: &str) -> HostrixResult<bool> {
        let name = self.stores.apps().get(app).await?.name;
        let Some(production) = self.subdomain(&name) else {
            return Ok(false);
        };
        let other = hostname.strip_suffix(&format!("-{production}"));
        Ok(hostname == production || other.is_some_and(|label| !label.contains('.')))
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
