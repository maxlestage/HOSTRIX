//! The channel between the Control Plane and its nodes: mutual TLS.
//!
//! - **One authority per cluster** ([`ClusterCa`]): its key never leaves the
//!   Control Plane (a file only its user reads). It issues each node a
//!   certificate of its own, named `<node>.nodes.hostrix.internal`, for
//!   client authentication only, and the Control Plane its certificate,
//!   `control.hostrix.internal`, for server authentication only.
//! - **Both sides prove who they are**: the Control Plane accepts only a
//!   client whose certificate its authority issued and did not revoke
//!   ([`server_config`]); a node talks only to a server whose certificate
//!   its authority issued for the Control Plane ([`client_config`]).
//! - **Revocable**: [`ClusterCa::revoke`] lists every certificate of a node
//!   in the revocation list the Control Plane checks; a revoked node is
//!   refused at its next connection.
//! - **No administration port on the nodes**: a node dials out to the
//!   Control Plane and keeps the connection; it listens on nothing.
//! - **Bound to the protocol**: [`peer_node`] reads who the client is from
//!   its certificate; a message whose `from` says otherwise is refused.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateRevocationListParams, DistinguishedName,
    DnType, ExtendedKeyUsagePurpose, IsCa, KeyIdMethod, KeyPair, KeyUsagePurpose,
    RevokedCertParams, SerialNumber,
};
use rustls::pki_types::{CertificateDer, CertificateRevocationListDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

/// The name of the Control Plane in its certificate.
pub const CONTROL_NAME: &str = "control.hostrix.internal";

/// The names of the nodes end with this.
pub const NODES_DOMAIN: &str = "nodes.hostrix.internal";

/// What a node asks for in the handshake (ALPN) when the connection is a
/// stream (an artifact, the traffic of an instance) and not its session.
pub const STREAM: &[u8] = b"hostrix-stream/1";

/// How long a certificate is valid, in days.
pub const VALID_DAYS: i64 = 365;

/// The domain the clusters of the regions are named in, in their
/// certificates.
pub const CLUSTERS_DOMAIN: &str = "clusters.hostrix.internal";

/// The domain the global Control Planes of a quorum are named in, in their
/// certificates.
pub const MEMBERS_DOMAIN: &str = "members.hostrix.internal";

/// The name of the member `id` of a quorum in its certificate.
pub fn member_name(id: u64) -> String {
    format!("{id}.{MEMBERS_DOMAIN}")
}

/// The name of the cluster `id` in its certificate.
pub fn cluster_name(id: &str) -> String {
    format!("{id}.{CLUSTERS_DOMAIN}")
}

/// The name of the node `id` in its certificate.
pub fn node_name(id: &str) -> String {
    format!("{id}.{NODES_DOMAIN}")
}

fn failed(error: impl std::fmt::Display) -> HostrixError {
    HostrixError::other(format!("TLS: {error}"))
}

fn valid_node_id(id: &str) -> bool {
    (1..=63).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// A certificate and its key, in PEM.
#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    /// The name it proves.
    pub name: String,
    /// Its certificate.
    pub cert_pem: String,
    /// Its private key.
    pub key_pem: String,
    /// Its serial number.
    pub serial: u64,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("name", &self.name)
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

/// What the authority remembers.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    next_serial: u64,
    /// Serial, name, not after (seconds since 1970).
    issued: Vec<(u64, String, i64)>,
    /// Serial, revoked at (seconds since 1970).
    revoked: Vec<(u64, i64)>,
    crl_number: u64,
}

/// The authority of a cluster.
pub struct ClusterCa {
    dir: PathBuf,
    params: CertificateParams,
    key: KeyPair,
    cert_pem: String,
    ledger: Mutex<Ledger>,
}

impl std::fmt::Debug for ClusterCa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterCa")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

fn write_private(path: &Path, text: &str) -> HostrixResult<()> {
    let partial = path.with_extension("partial");
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    std::fs::write(&partial, text)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

impl ClusterCa {
    /// The authority kept in `dir`, made the first time.
    pub fn open(dir: &Path) -> HostrixResult<Self> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let key_file = dir.join("ca.key");
        let key = match std::fs::read_to_string(&key_file) {
            Ok(pem) => KeyPair::from_pem(&pem).map_err(failed)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = KeyPair::generate().map_err(failed)?;
                write_private(&key_file, &key.serialize_pem())?;
                key
            }
            Err(e) => return Err(e.into()),
        };
        let mut params = CertificateParams::new(Vec::<String>::new()).map_err(failed)?;
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, "HOSTRIX cluster authority");
        params.distinguished_name = name;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let cert_file = dir.join("ca.pem");
        let cert_pem = match std::fs::read_to_string(&cert_file) {
            Ok(pem) => pem,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let now = OffsetDateTime::now_utc();
                params.not_before = now - Duration::days(1);
                params.not_after = now + Duration::days(10 * 365);
                let pem = params.self_signed(&key).map_err(failed)?.pem();
                std::fs::write(&cert_file, &pem)?;
                pem
            }
            Err(e) => return Err(e.into()),
        };
        let ledger = match std::fs::read(dir.join("ledger.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| HostrixError::Config(format!("the ledger of the authority: {e}")))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger {
                next_serial: 1,
                crl_number: 1,
                ..Ledger::default()
            },
            Err(e) => return Err(e.into()),
        };
        Ok(ClusterCa {
            dir: dir.to_path_buf(),
            params,
            key,
            cert_pem,
            ledger: Mutex::new(ledger),
        })
    }

    /// Its certificate, which both sides trust.
    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    fn save(&self, ledger: &Ledger) -> HostrixResult<()> {
        let bytes = serde_json::to_string_pretty(ledger).map_err(failed)?;
        write_private(&self.dir.join("ledger.json"), &bytes)
    }

    fn issue_named(
        &self,
        name: &str,
        purposes: &[ExtendedKeyUsagePurpose],
    ) -> HostrixResult<Identity> {
        let mut ledger = self.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        let serial = ledger.next_serial;
        let mut params = CertificateParams::new(vec![name.to_owned()]).map_err(failed)?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, name);
        params.distinguished_name = dn;
        params.serial_number = Some(SerialNumber::from(serial));
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = purposes.to_vec();
        params.use_authority_key_identifier_extension = true;
        let now = OffsetDateTime::now_utc();
        params.not_before = now - Duration::minutes(5);
        params.not_after = now + Duration::days(VALID_DAYS);
        let key = KeyPair::generate().map_err(failed)?;
        let issuer = rcgen::Issuer::from_params(&self.params, &self.key);
        let certificate = params.signed_by(&key, &issuer).map_err(failed)?;
        ledger.next_serial += 1;
        ledger
            .issued
            .push((serial, name.to_owned(), params.not_after.unix_timestamp()));
        self.save(&ledger)?;
        Ok(Identity {
            name: name.to_owned(),
            cert_pem: certificate.pem(),
            key_pem: key.serialize_pem(),
            serial,
        })
    }

    /// A certificate for the node `id`.
    pub fn issue(&self, id: &str) -> HostrixResult<Identity> {
        if !valid_node_id(id) {
            return Err(HostrixError::invalid(format!(
                "{id:?} cannot name a node (lower-case letters, digits and dashes)"
            )));
        }
        self.issue_named(&node_name(id), &[ExtendedKeyUsagePurpose::ClientAuth])
    }

    /// A certificate for the cluster `id` of a region.
    pub fn issue_cluster(&self, id: &str) -> HostrixResult<Identity> {
        if !valid_node_id(id) {
            return Err(HostrixError::invalid(format!(
                "{id:?} cannot name a cluster (lower-case letters, digits and dashes)"
            )));
        }
        self.issue_named(&cluster_name(id), &[ExtendedKeyUsagePurpose::ClientAuth])
    }

    /// A certificate for the member `id` of a quorum: the others connect to
    /// it, and it connects to them.
    pub fn issue_member(&self, id: u64) -> HostrixResult<Identity> {
        self.issue_named(
            &member_name(id),
            &[
                ExtendedKeyUsagePurpose::ServerAuth,
                ExtendedKeyUsagePurpose::ClientAuth,
            ],
        )
    }

    /// Revokes every certificate issued to the member `id`; how many.
    pub fn revoke_member(&self, id: u64) -> HostrixResult<usize> {
        self.revoke_named(&member_name(id))
    }

    /// Revokes every certificate issued to the cluster `id`; how many.
    pub fn revoke_cluster(&self, id: &str) -> HostrixResult<usize> {
        self.revoke_named(&cluster_name(id))
    }

    /// A certificate for the Control Plane.
    pub fn control_identity(&self) -> HostrixResult<Identity> {
        self.issue_named(CONTROL_NAME, &[ExtendedKeyUsagePurpose::ServerAuth])
    }

    /// Revokes every certificate issued to the node `id`; how many.
    pub fn revoke(&self, id: &str) -> HostrixResult<usize> {
        self.revoke_named(&node_name(id))
    }

    fn revoke_named(&self, name: &str) -> HostrixResult<usize> {
        let mut ledger = self.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let serials: Vec<u64> = ledger
            .issued
            .iter()
            .filter(|(_, n, _)| n == name)
            .map(|(s, _, _)| *s)
            .filter(|s| !ledger.revoked.iter().any(|(r, _)| r == s))
            .collect();
        for serial in &serials {
            ledger.revoked.push((*serial, now));
        }
        ledger.crl_number += 1;
        self.save(&ledger)?;
        Ok(serials.len())
    }

    /// Whether the certificate `serial` is revoked.
    pub fn is_revoked(&self, serial: u64) -> bool {
        self.ledger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .revoked
            .iter()
            .any(|(s, _)| *s == serial)
    }

    /// The revocation list, signed by the authority.
    pub fn crl(&self) -> HostrixResult<CertificateRevocationListDer<'static>> {
        let ledger = self.ledger.lock().unwrap_or_else(PoisonError::into_inner);
        let now = OffsetDateTime::now_utc();
        let params = CertificateRevocationListParams {
            this_update: now - Duration::minutes(5),
            next_update: now + Duration::days(7),
            crl_number: SerialNumber::from(ledger.crl_number),
            issuing_distribution_point: None,
            revoked_certs: ledger
                .revoked
                .iter()
                .map(|(serial, at)| RevokedCertParams {
                    serial_number: SerialNumber::from(*serial),
                    revocation_time: OffsetDateTime::from_unix_timestamp(*at).unwrap_or(now),
                    reason_code: None,
                    invalidity_date: None,
                })
                .collect(),
            key_identifier_method: KeyIdMethod::Sha256,
        };
        let issuer = rcgen::Issuer::from_params(&self.params, &self.key);
        Ok(params.signed_by(&issuer).map_err(failed)?.der().clone())
    }
}

fn certificates(pem: &str) -> HostrixResult<Vec<CertificateDer<'static>>> {
    use rustls::pki_types::pem::PemObject as _;
    CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)
}

fn private_key(pem: &str) -> HostrixResult<PrivateKeyDer<'static>> {
    use rustls::pki_types::pem::PemObject as _;
    PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(failed)
}

fn roots(ca_pem: &str) -> HostrixResult<Arc<rustls::RootCertStore>> {
    let mut roots = rustls::RootCertStore::empty();
    for certificate in certificates(ca_pem)? {
        roots.add(certificate).map_err(failed)?;
    }
    Ok(Arc::new(roots))
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// What the Control Plane serves: its `identity`, to clients the authority
/// of `ca_pem` issued, but those of `crl`.
pub fn server_config(
    ca_pem: &str,
    identity: &Identity,
    crl: CertificateRevocationListDer<'static>,
) -> HostrixResult<Arc<rustls::ServerConfig>> {
    let verifier =
        rustls::server::WebPkiClientVerifier::builder_with_provider(roots(ca_pem)?, provider())
            .with_crls([crl])
            .build()
            .map_err(failed)?;
    let mut config = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(failed)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            certificates(&identity.cert_pem)?,
            private_key(&identity.key_pem)?,
        )
        .map_err(failed)?;
    // A node says so when it opens a stream rather than a session.
    config.alpn_protocols = vec![STREAM.to_vec()];
    Ok(Arc::new(config))
}

/// Whether `error` is the Control Plane saying that the certificate it was
/// shown is revoked. It comes when the connection is first read: with TLS
/// 1.3, the handshake is over before for who dials.
pub fn revoked(error: &HostrixError) -> bool {
    let HostrixError::Io(error) = error else {
        return false;
    };
    let said = error.get_ref().and_then(|e| e.downcast_ref());
    matches!(
        said,
        Some(rustls::Error::AlertReceived(
            rustls::AlertDescription::CertificateRevoked
        ))
    )
}

/// What a node uses: its `identity`, towards the Control Plane the
/// authority of `ca_pem` issued.
pub fn client_config(
    ca_pem: &str,
    identity: &Identity,
) -> HostrixResult<Arc<rustls::ClientConfig>> {
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(failed)?
        .with_root_certificates(roots(ca_pem)?)
        .with_client_auth_cert(
            certificates(&identity.cert_pem)?,
            private_key(&identity.key_pem)?,
        )
        .map_err(failed)?;
    Ok(Arc::new(config))
}

/// The same, for the streams ([`STREAM`]).
pub fn stream_config(
    ca_pem: &str,
    identity: &Identity,
) -> HostrixResult<Arc<rustls::ClientConfig>> {
    let mut config = client_config(ca_pem, identity)?.as_ref().clone();
    config.alpn_protocols = vec![STREAM.to_vec()];
    Ok(Arc::new(config))
}

/// The name the Control Plane is checked against.
pub fn control_server_name() -> rustls::pki_types::ServerName<'static> {
    rustls::pki_types::ServerName::try_from(CONTROL_NAME).unwrap_or_else(|_| unreachable!())
}

/// The name the member `id` of a quorum is checked against.
pub fn member_server_name(id: u64) -> HostrixResult<rustls::pki_types::ServerName<'static>> {
    rustls::pki_types::ServerName::try_from(member_name(id)).map_err(failed)
}

/// Who a client certificate names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Peer {
    /// A node.
    Node(String),
    /// The cluster of a region, and when its certificate ends (seconds since
    /// 1970).
    Cluster(String, i64),
    /// A member of the quorum of the global Control Plane.
    Member(u64),
}

/// Who a client certificate (already verified by the handshake) names.
pub fn peer(certificates: &[CertificateDer<'_>]) -> HostrixResult<Peer> {
    use x509_parser::prelude::{FromDer as _, GeneralName, X509Certificate};
    let unknown = || HostrixError::Unauthenticated("the peer did not prove who it is".into());
    let first = certificates.first().ok_or_else(unknown)?;
    let (_, certificate) = X509Certificate::from_der(first.as_ref()).map_err(|_| unknown())?;
    let ends = certificate.validity().not_after.timestamp();
    let names = certificate
        .subject_alternative_name()
        .map_err(|_| unknown())?
        .ok_or_else(unknown)?;
    let within = |dns: &str, domain: &str| {
        dns.strip_suffix(domain)
            .and_then(|id| id.strip_suffix('.'))
            .filter(|id| valid_node_id(id))
            .map(str::to_owned)
    };
    names
        .value
        .general_names
        .iter()
        .find_map(|name| match name {
            GeneralName::DNSName(dns) => within(dns, NODES_DOMAIN)
                .map(Peer::Node)
                .or_else(|| within(dns, CLUSTERS_DOMAIN).map(|id| Peer::Cluster(id, ends)))
                .or_else(|| {
                    let id = within(dns, MEMBERS_DOMAIN)?.parse().ok()?;
                    Some(Peer::Member(id))
                }),
            _ => None,
        })
        .ok_or_else(unknown)
}

/// The node a client certificate (already verified by the handshake)
/// names.
pub fn peer_node(certificates: &[CertificateDer<'_>]) -> HostrixResult<String> {
    match peer(certificates)? {
        Peer::Node(id) => Ok(id),
        Peer::Cluster(id, _) => Err(HostrixError::Unauthenticated(format!(
            "{id} is the cluster of a region, not a node"
        ))),
        Peer::Member(id) => Err(HostrixError::Unauthenticated(format!(
            "{id} is a member of the quorum, not a node"
        ))),
    }
}

/// Checks that an envelope says it comes from the node the channel proved.
pub fn bound(envelope: &crate::Envelope, node: &str) -> HostrixResult<()> {
    if envelope.from == node {
        Ok(())
    } else {
        Err(HostrixError::Unauthenticated(format!(
            "the channel of {node} carries a message of {:?}",
            envelope.from
        )))
    }
}
