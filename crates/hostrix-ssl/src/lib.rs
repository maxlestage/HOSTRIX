//! # Hostrix hostrix-ssl
//!
//! The certificates of the domains:
//!
//! - **issued** by Let's Encrypt over ACME ([`AcmeIssuer`], HTTP-01: the
//!   proxy answers the challenge on port 80 from [`Challenges`]), or by a
//!   local authority ([`LocalIssuer`]: tests, development, a server with
//!   no public domain), both behind the [`Issuer`] port;
//! - **kept** on disk ([`CertificateStore`], `data_dir/ssl/<domain>/`, the
//!   key readable by `hostrix` alone), loaded again at each start;
//! - **served** by SNI ([`Resolver`], a rustls certificate resolver
//!   swapped without restarting: a renewed certificate serves the next
//!   handshake), a wildcard certificate covering its sub-domains;
//! - **renewed** automatically ([`Certificates::renew_due`], every day):
//!   30 days before they expire by default, a failure retried the next
//!   day while the current certificate still serves.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};

mod acme;
mod local;

pub use acme::{AcmeIssuer, LETS_ENCRYPT, LETS_ENCRYPT_STAGING};
pub use local::LocalIssuer;

/// How long before it expires a certificate is renewed.
pub const RENEW_BEFORE: Duration = Duration::from_secs(30 * 24 * 3600);

/// How long before its end a certificate valid for `lifetime` is renewed,
/// `most` at most: a third of it, and half of one that lives a few days
/// (those for an address live six).
fn renewed_before(lifetime: chrono::Duration, most: Duration) -> chrono::Duration {
    let share = if lifetime < chrono::Duration::days(10) {
        2
    } else {
        3
    };
    chrono::Duration::from_std(most)
        .unwrap_or(lifetime)
        .min(lifetime / share)
}

/// The crypto of HOSTRIX (aws-lc-rs).
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// The answers to the HTTP-01 challenges under way: token, then key
/// authorization. The proxy serves them at
/// `/.well-known/acme-challenge/<token>`.
#[derive(Debug, Clone, Default)]
pub struct Challenges(Arc<RwLock<HashMap<String, String>>>);

impl Challenges {
    /// The answer to `token`, while its challenge is under way.
    pub fn answer(&self, token: &str) -> Option<String> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(token)
            .cloned()
    }

    /// Answers `token` with `authorization`.
    pub fn put(&self, token: &str, authorization: &str) {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(token.to_owned(), authorization.to_owned());
    }

    /// No longer answers `token`.
    pub fn remove(&self, token: &str) {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(token);
    }
}

/// A certificate issued: its chain and its key, in PEM.
#[derive(Clone, PartialEq, Eq)]
pub struct Issued {
    /// The chain, the certificate of the domain first.
    pub chain_pem: String,
    /// The private key.
    pub key_pem: String,
}

impl std::fmt::Debug for Issued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issued").finish_non_exhaustive()
    }
}

/// Who issues certificates.
#[async_trait]
pub trait Issuer: Send + Sync {
    /// A certificate for `domain`, the challenges answered through
    /// `challenges`.
    async fn issue(&self, domain: &str, challenges: &Challenges) -> HostrixResult<Issued>;

    /// Its name, for the journal (`letsencrypt`, `local`).
    fn name(&self) -> &str;
}

/// A certificate of a domain, as known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertificateInfo {
    /// The domain.
    pub domain: String,
    /// Valid from.
    pub not_before: DateTime<Utc>,
    /// Valid until.
    pub not_after: DateTime<Utc>,
    /// Who issued it.
    pub issuer: String,
}

/// When the first certificate of `chain_pem` is valid.
pub fn validity(chain_pem: &str) -> HostrixResult<(DateTime<Utc>, DateTime<Utc>)> {
    let refused = |what: &str| HostrixError::invalid(format!("the certificate {what}"));
    let (_, pem) = x509_parser::pem::parse_x509_pem(chain_pem.as_bytes())
        .map_err(|_| refused("is not PEM"))?;
    let certificate = pem.parse_x509().map_err(|_| refused("cannot be read"))?;
    let validity = certificate.validity();
    let at = |t: x509_parser::time::ASN1Time| {
        DateTime::from_timestamp(t.timestamp(), 0).ok_or_else(|| refused("has a date out of range"))
    };
    Ok((at(validity.not_before)?, at(validity.not_after)?))
}

fn certified_key(issued: &Issued) -> HostrixResult<CertifiedKey> {
    let chain: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(issued.chain_pem.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|_| HostrixError::invalid("the certificate chain cannot be read"))?;
    if chain.is_empty() {
        return Err(HostrixError::invalid("the certificate chain is empty"));
    }
    let key = PrivateKeyDer::from_pem_slice(issued.key_pem.as_bytes())
        .map_err(|_| HostrixError::invalid("the private key cannot be read"))?;
    CertifiedKey::from_der(chain, key, &provider())
        .map_err(|e| HostrixError::invalid(format!("the key does not match the certificate: {e}")))
}

fn check_domain(domain: &str) -> HostrixResult<String> {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let rest = domain.strip_prefix("*.").unwrap_or(&domain);
    let valid = !rest.is_empty()
        && domain.len() <= 253
        && rest.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if valid {
        Ok(domain)
    } else {
        Err(HostrixError::invalid(format!(
            "`{domain}` is not a domain name"
        )))
    }
}

/// The certificates on disk: `<dir>/<domain>/chain.pem`, `key.pem` (0600)
/// and `info.json`.
#[derive(Debug, Clone)]
pub struct CertificateStore {
    dir: PathBuf,
}

fn folder_name(domain: &str) -> String {
    domain.replace('*', "_wildcard_")
}

fn write_file(path: &Path, text: &str, private: bool) -> HostrixResult<()> {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text)?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = private;
    std::fs::rename(partial, path)?;
    Ok(())
}

impl CertificateStore {
    /// The certificates kept in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        CertificateStore { dir: dir.into() }
    }

    /// Keeps the certificate of `domain`.
    pub fn save(
        &self,
        domain: &str,
        issued: &Issued,
        issuer: &str,
    ) -> HostrixResult<CertificateInfo> {
        let domain = check_domain(domain)?;
        let (not_before, not_after) = validity(&issued.chain_pem)?;
        certified_key(issued)?;
        let dir = self.dir.join(folder_name(&domain));
        std::fs::create_dir_all(&dir)?;
        let info = CertificateInfo {
            domain,
            not_before,
            not_after,
            issuer: issuer.to_owned(),
        };
        write_file(&dir.join("key.pem"), &issued.key_pem, true)?;
        write_file(&dir.join("chain.pem"), &issued.chain_pem, false)?;
        let json =
            serde_json::to_string_pretty(&info).map_err(|e| HostrixError::other(e.to_string()))?;
        write_file(&dir.join("info.json"), &json, false)?;
        Ok(info)
    }

    /// The certificate of `domain`, if kept.
    pub fn load(&self, domain: &str) -> HostrixResult<Option<(CertificateInfo, Issued)>> {
        let domain = check_domain(domain)?;
        let dir = self.dir.join(folder_name(&domain));
        if !dir.join("chain.pem").is_file() {
            return Ok(None);
        }
        let issued = Issued {
            chain_pem: std::fs::read_to_string(dir.join("chain.pem"))?,
            key_pem: std::fs::read_to_string(dir.join("key.pem"))?,
        };
        let (not_before, not_after) = validity(&issued.chain_pem)?;
        let issuer = std::fs::read_to_string(dir.join("info.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<CertificateInfo>(&t).ok())
            .map_or_else(|| "unknown".to_owned(), |i| i.issuer);
        Ok(Some((
            CertificateInfo {
                domain,
                not_before,
                not_after,
                issuer,
            },
            issued,
        )))
    }

    /// The domains with a certificate kept.
    pub fn domains(&self) -> HostrixResult<Vec<String>> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Ok(Vec::new());
        };
        let mut domains: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().join("chain.pem").is_file())
            .map(|e| e.file_name().to_string_lossy().replace("_wildcard_", "*"))
            .collect();
        domains.sort();
        Ok(domains)
    }

    /// Forgets the certificate of `domain`.
    pub fn remove(&self, domain: &str) -> HostrixResult<()> {
        let domain = check_domain(domain)?;
        let dir = self.dir.join(folder_name(&domain));
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}

/// The certificates served, by SNI.
#[derive(Debug, Default, Clone)]
pub struct Resolver {
    keys: Arc<RwLock<HashMap<String, Arc<CertifiedKey>>>>,
}

impl Resolver {
    /// Serves `issued` for `domain` from the next handshake.
    pub fn set(&self, domain: &str, issued: &Issued) -> HostrixResult<()> {
        let domain = check_domain(domain)?;
        let key = Arc::new(certified_key(issued)?);
        self.keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(domain, key);
        Ok(())
    }

    /// Serves several at once: a handshake sees all of them or none.
    fn set_all(&self, ready: Vec<(String, Arc<CertifiedKey>)>) {
        self.keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(ready);
    }

    /// No longer serves `domain`.
    pub fn remove(&self, domain: &str) {
        self.keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&domain.to_ascii_lowercase());
    }

    /// The certificate for the server name `name`: its own, or the
    /// wildcard of its parent.
    pub fn find(&self, name: &str) -> Option<Arc<CertifiedKey>> {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        let keys = self
            .keys
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        keys.get(&name).cloned().or_else(|| {
            let (_, parent) = name.split_once('.')?;
            keys.get(&format!("*.{parent}")).cloned()
        })
    }

    /// The certificate of the address of this server, if it has one.
    fn of_an_address(&self) -> Option<Arc<CertifiedKey>> {
        let keys = self
            .keys
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let found = keys
            .iter()
            .filter(|(name, _)| name.parse::<Ipv4Addr>().is_ok());
        found
            .min_by_key(|(name, _)| *name)
            .map(|(_, key)| key.clone())
    }

    /// The domains served.
    pub fn domains(&self) -> Vec<String> {
        let mut domains: Vec<String> = self
            .keys
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        domains.sort();
        domains
    }

    /// A rustls configuration serving these certificates, HTTP/2 and
    /// HTTP/1.1 offered.
    pub fn server_config(&self) -> HostrixResult<Arc<rustls::ServerConfig>> {
        let mut config = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| HostrixError::other(format!("TLS versions: {e}")))?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(self.clone()));
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        match client_hello.server_name() {
            Some(name) => self.find(name),
            // Who asks for an address says no name.
            None => self.of_an_address(),
        }
    }
}

/// What a renewal did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renewal {
    /// The domains renewed.
    pub renewed: Vec<String>,
    /// The domains that could not be, and why.
    pub failed: Vec<(String, String)>,
}

/// Certificates read and checked, not served yet.
#[derive(Debug)]
pub struct Ready {
    keys: Vec<(String, Arc<CertifiedKey>)>,
    resolver: Resolver,
}

impl Ready {
    /// Serves them all from the next handshake; how many.
    pub fn serve(self) -> usize {
        let count = self.keys.len();
        self.resolver.set_all(self.keys);
        count
    }
}

/// The certificates of the server: issued, kept, served, renewed.
#[derive(Clone)]
pub struct Certificates {
    store: CertificateStore,
    issuer: Arc<dyn Issuer>,
    resolver: Resolver,
    challenges: Challenges,
    renew_before: Duration,
    busy: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for Certificates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certificates")
            .field("issuer", &self.issuer.name())
            .field("served", &self.resolver.domains())
            .finish_non_exhaustive()
    }
}

impl Certificates {
    /// Certificates kept in `store`, issued by `issuer`.
    pub fn new(store: CertificateStore, issuer: Arc<dyn Issuer>) -> Self {
        Certificates {
            store,
            issuer,
            resolver: Resolver::default(),
            challenges: Challenges::default(),
            renew_before: RENEW_BEFORE,
            busy: Arc::default(),
        }
    }

    /// The same, renewing `before` the end of a certificate.
    pub fn renewing_before(mut self, before: Duration) -> Self {
        self.renew_before = before;
        self
    }

    /// Where they are kept.
    pub fn store(&self) -> &CertificateStore {
        &self.store
    }

    /// What serves the certificates.
    pub fn resolver(&self) -> &Resolver {
        &self.resolver
    }

    /// The challenges under way, for the proxy to answer.
    pub fn challenges(&self) -> &Challenges {
        &self.challenges
    }

    /// Every certificate kept, read and checked, and those that cannot be
    /// served, with why.
    #[allow(clippy::type_complexity)]
    fn read_all(&self) -> HostrixResult<(Vec<(String, Arc<CertifiedKey>)>, Vec<String>)> {
        let (mut ready, mut wrong) = (Vec::new(), Vec::new());
        for domain in self.store.domains()? {
            let read = self
                .store
                .load(&domain)
                .and_then(|found| found.map(|(_, issued)| certified_key(&issued)).transpose());
            match read {
                Ok(Some(key)) => ready.push((domain, Arc::new(key))),
                Ok(None) => {}
                Err(error) => wrong.push(format!("{domain}: {error}")),
            }
        }
        Ok((ready, wrong))
    }

    /// Serves every certificate kept (at start); answers how many. One that
    /// is wrong does not keep the others from being served.
    pub fn load_all(&self) -> HostrixResult<usize> {
        let (ready, wrong) = self.read_all()?;
        for error in wrong {
            tracing::warn!(%error, "certificate not loaded");
        }
        let count = ready.len();
        self.resolver.set_all(ready);
        Ok(count)
    }

    /// Reads every certificate kept again, to be served by [`Ready::serve`]:
    /// refused when one of them is wrong, those served staying as they are.
    pub fn prepare(&self) -> HostrixResult<Ready> {
        let (ready, wrong) = self.read_all()?;
        if wrong.is_empty() {
            Ok(Ready {
                keys: ready,
                resolver: self.resolver.clone(),
            })
        } else {
            Err(HostrixError::invalid(format!(
                "the certificates are refused: {}",
                wrong.join("; ")
            )))
        }
    }

    fn due(&self, info: &CertificateInfo, now: DateTime<Utc>) -> bool {
        let lifetime = info.not_after - info.not_before;
        info.not_after - renewed_before(lifetime, self.renew_before) <= now
    }

    /// Whether a certificate for `domain` is on this server (on a server
    /// restored from a backup, the database may say one was issued while
    /// its files are not there).
    pub fn holds(&self, domain: &str) -> bool {
        check_domain(domain)
            .ok()
            .and_then(|domain| self.store.load(&domain).ok().flatten())
            .is_some()
    }

    /// A valid certificate for `domain`: the one kept when it is not due,
    /// a new one otherwise.
    pub async fn ensure(&self, domain: &str) -> HostrixResult<CertificateInfo> {
        let domain = check_domain(domain)?;
        let _busy = self.busy.lock().await;
        if let Some((info, issued)) = self.store.load(&domain)?
            && !self.due(&info, Utc::now())
        {
            self.resolver.set(&domain, &issued)?;
            return Ok(info);
        }
        self.issue(&domain).await
    }

    async fn issue(&self, domain: &str) -> HostrixResult<CertificateInfo> {
        tracing::info!(%domain, issuer = self.issuer.name(), "issuing a certificate");
        let issued = self.issuer.issue(domain, &self.challenges).await?;
        let info = self.store.save(domain, &issued, self.issuer.name())?;
        self.resolver.set(domain, &issued)?;
        tracing::info!(%domain, until = %info.not_after, "certificate issued");
        Ok(info)
    }

    /// Renews the certificates due; a failure leaves the current one
    /// serving.
    pub async fn renew_due(&self) -> HostrixResult<Renewal> {
        let mut renewal = Renewal::default();
        let now = Utc::now();
        for domain in self.store.domains()? {
            let due = match self.store.load(&domain) {
                Ok(Some((info, _))) => self.due(&info, now),
                Ok(None) => false,
                Err(_) => true,
            };
            if !due {
                continue;
            }
            let _busy = self.busy.lock().await;
            match self.issue(&domain).await {
                Ok(_) => renewal.renewed.push(domain),
                Err(error) => {
                    tracing::warn!(%domain, %error, "certificate not renewed");
                    renewal.failed.push((domain, error.to_string()));
                }
            }
        }
        Ok(renewal)
    }

    /// Forgets the certificate of `domain`.
    pub fn remove(&self, domain: &str) -> HostrixResult<()> {
        self.resolver.remove(domain);
        self.store.remove(domain)
    }

    /// Renews every `every` until `stop` turns true.
    pub async fn run(self, every: Duration, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            if let Err(error) = self.renew_due().await {
                tracing::warn!(%error, "the renewal of certificates failed");
            }
        }
    }
}

#[cfg(test)]
mod tests;
