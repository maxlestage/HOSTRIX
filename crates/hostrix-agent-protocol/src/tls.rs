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
//! - **Replaceable**: [`ClusterCa::introduce`] makes the next authority; the
//!   two are trusted together until every peer has its certificate from the
//!   new one ([`ClusterCa::holds`], [`ClusterCa::awaited`]); then
//!   [`ClusterCa::settle`] forgets the one before.
//! - **No administration port on the nodes**: a node dials out to the
//!   Control Plane and keeps the connection; it listens on nothing.
//! - **Bound to the protocol**: [`peer_node`] reads who the client is from
//!   its certificate; a message whose `from` says otherwise is refused.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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

/// How long an authority is valid, in days.
pub const AUTHORITY_DAYS: i64 = 10 * 365;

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

/// Whether `id` may name a node: lower-case letters, digits and dashes.
pub fn valid_node_id(id: &str) -> bool {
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

fn first() -> u32 {
    1
}

/// What the authority remembers.
#[derive(Debug, Serialize, Deserialize)]
struct Ledger {
    next_serial: u64,
    /// Serial, name, not after (seconds since 1970).
    issued: Vec<(u64, String, i64)>,
    /// Serial, revoked at (seconds since 1970).
    revoked: Vec<(u64, i64)>,
    crl_number: u64,
    /// The authority that signs for the Control Plane, the first being 1.
    #[serde(default = "first")]
    authority: u32,
    /// The one that replaces it, until every peer has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<u32>,
    /// By serial number, the authorities its bearer was told to trust; the
    /// first alone when it is not there.
    #[serde(default)]
    trusts: BTreeMap<u64, Vec<u32>>,
    /// By name, the certificate it is known to have.
    #[serde(default)]
    holds: BTreeMap<String, u64>,
}

impl Ledger {
    /// The authorities trusted now, the newest last.
    fn trusted(&self) -> Vec<u32> {
        std::iter::once(self.authority).chain(self.next).collect()
    }

    fn told(&self, serial: u64) -> Vec<u32> {
        let told = self.trusts.get(&serial).cloned();
        told.unwrap_or_else(|| vec![first()])
    }

    /// The certificate `name` is known to have: else the last made for it.
    fn held(&self, name: &str) -> Option<u64> {
        let last = || {
            let of_it = self.issued.iter().rev().find(|(_, n, _)| n == name);
            of_it.map(|(serial, _, _)| *serial)
        };
        self.holds.get(name).copied().or_else(last)
    }

    fn ends(&self, serial: u64) -> Option<i64> {
        let of_it = self.issued.iter().find(|(s, _, _)| *s == serial);
        of_it.map(|(_, _, ends)| *ends)
    }

    /// Forgets the certificates that ended before `now`: no one takes them.
    fn tidy(&mut self, now: i64) {
        self.issued.retain(|(_, _, ends)| *ends >= now);
        let lives: std::collections::BTreeSet<u64> =
            self.issued.iter().map(|(serial, _, _)| *serial).collect();
        self.revoked.retain(|(serial, _)| lives.contains(serial));
        self.trusts.retain(|serial, _| lives.contains(serial));
        self.holds.retain(|_, serial| lives.contains(serial));
    }
}

/// One authority: its key, its certificate.
struct Authority {
    params: CertificateParams,
    key: KeyPair,
    cert_pem: String,
}

impl Authority {
    /// Its files in `dir`: the first has the names it always had.
    fn files(dir: &Path, number: u32) -> (PathBuf, PathBuf) {
        if number == first() {
            return (dir.join("ca.key"), dir.join("ca.pem"));
        }
        let of = |end: &str| dir.join(format!("ca-{number}.{end}"));
        (of("key"), of("pem"))
    }

    /// The authority `number` kept in `dir`, made when it is not there.
    fn open(dir: &Path, number: u32) -> HostrixResult<Self> {
        let (key_file, cert_file) = Self::files(dir, number);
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
        // A name of its own: a revocation list is found by it.
        let called = match number {
            1 => "HOSTRIX cluster authority".to_owned(),
            n => format!("HOSTRIX cluster authority {n}"),
        };
        name.push(DnType::CommonName, called);
        params.distinguished_name = name;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let cert_pem = match std::fs::read_to_string(&cert_file) {
            Ok(pem) => pem,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let now = OffsetDateTime::now_utc();
                params.not_before = now - Duration::days(1);
                params.not_after = now + Duration::days(AUTHORITY_DAYS);
                let pem = params.self_signed(&key).map_err(failed)?.pem();
                std::fs::write(&cert_file, &pem)?;
                pem
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Authority {
            params,
            key,
            cert_pem,
        })
    }

    fn issuer(&self) -> rcgen::Issuer<'_, &KeyPair> {
        rcgen::Issuer::from_params(&self.params, &self.key)
    }

    fn described(&self) -> HostrixResult<Described> {
        use sha2::Digest as _;
        use x509_parser::prelude::{FromDer as _, X509Certificate};
        let der = certificates(&self.cert_pem)?;
        let der = der.first().ok_or_else(|| failed("no certificate"))?;
        let (_, certificate) = X509Certificate::from_der(der.as_ref()).map_err(failed)?;
        let digest = sha2::Sha256::digest(der.as_ref());
        let validity = certificate.validity();
        Ok(Described {
            id: digest[..8].iter().map(|b| format!("{b:02x}")).collect(),
            since: validity.not_before.timestamp() + 24 * 3600,
            ends: validity.not_after.timestamp(),
        })
    }
}

/// An authority, for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    /// The start of the SHA-256 of its certificate.
    pub id: String,
    /// When it was made (seconds since 1970).
    pub since: i64,
    /// When it ends (seconds since 1970).
    pub ends: i64,
}

/// What the lock of an authority holds.
struct Kept {
    ledger: Ledger,
    /// Those trusted, the newest last: one, or two while the first is being
    /// replaced.
    authorities: Vec<Authority>,
}

impl Kept {
    fn oldest(&self) -> HostrixResult<&Authority> {
        self.authorities
            .first()
            .ok_or_else(|| failed("no authority"))
    }

    fn newest(&self) -> HostrixResult<&Authority> {
        self.authorities
            .last()
            .ok_or_else(|| failed("no authority"))
    }
}

/// The authority of a cluster.
pub struct ClusterCa {
    dir: PathBuf,
    kept: Mutex<Kept>,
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
        let ledger = match std::fs::read(dir.join("ledger.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| HostrixError::Config(format!("the ledger of the authority: {e}")))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger {
                next_serial: 1,
                issued: Vec::new(),
                revoked: Vec::new(),
                crl_number: 1,
                authority: first(),
                next: None,
                trusts: BTreeMap::new(),
                holds: BTreeMap::new(),
            },
            Err(e) => return Err(e.into()),
        };
        let authorities = ledger.trusted().into_iter();
        let authorities = authorities
            .map(|number| Authority::open(dir, number))
            .collect::<HostrixResult<Vec<_>>>()?;
        Ok(ClusterCa {
            dir: dir.to_path_buf(),
            kept: Mutex::new(Kept {
                ledger,
                authorities,
            }),
        })
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The certificates both sides trust: its own, and that of the authority
    /// that replaces it.
    pub fn cert_pem(&self) -> String {
        let kept = self.kept();
        let all = kept.authorities.iter().map(|a| a.cert_pem.as_str());
        all.collect()
    }

    /// The authorities trusted: the one that signs for the Control Plane,
    /// then the one that replaces it.
    pub fn authorities(&self) -> HostrixResult<Vec<Described>> {
        let kept = self.kept();
        kept.authorities.iter().map(Authority::described).collect()
    }

    /// Whether the authority is being replaced.
    pub fn replacing(&self) -> bool {
        self.kept().ledger.next.is_some()
    }

    /// Makes the authority that replaces this one. Both are trusted from now
    /// on; the peers get their certificates from the new one, the Control
    /// Plane has its own from the old one until [`ClusterCa::settle`].
    pub fn introduce(&self) -> HostrixResult<()> {
        let mut kept = self.kept();
        if kept.ledger.next.is_some() {
            return Err(HostrixError::Conflict(
                "the authority is being replaced already".into(),
            ));
        }
        let number = kept.ledger.authority + 1;
        // One left by a replacement that did not begin is not used.
        let (key, certificate) = Authority::files(&self.dir, number);
        for file in [key, certificate] {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        let next = Authority::open(&self.dir, number)?;
        kept.ledger.next = Some(number);
        if let Err(error) = self.save(&kept.ledger) {
            kept.ledger.next = None;
            return Err(error);
        }
        kept.authorities.push(next);
        Ok(())
    }

    /// Those of `names` that do not have a certificate of the authority that
    /// replaces this one yet; none when it is not being replaced.
    pub fn awaited(&self, names: &[String]) -> Vec<String> {
        let kept = self.kept();
        let Some(next) = kept.ledger.next else {
            return Vec::new();
        };
        let has = |name: &String| {
            let held = kept.ledger.held(name);
            held.is_some_and(|serial| kept.ledger.told(serial).contains(&next))
        };
        names.iter().filter(|name| !has(name)).cloned().collect()
    }

    /// The authority that replaces this one is the only one from now on:
    /// who does not have a certificate of it is refused.
    pub fn settle(&self) -> HostrixResult<()> {
        let mut kept = self.kept();
        let Some(next) = kept.ledger.next.take() else {
            return Ok(());
        };
        let before = std::mem::replace(&mut kept.ledger.authority, next);
        if let Err(error) = self.save(&kept.ledger) {
            kept.ledger.next = Some(next);
            kept.ledger.authority = before;
            return Err(error);
        }
        kept.authorities.remove(0);
        let (key, certificate) = Authority::files(&self.dir, before);
        for file in [key, certificate] {
            if let Err(error) = std::fs::remove_file(&file) {
                tracing::warn!(file = %file.display(), %error, "the authority replaced is not erased");
            }
        }
        Ok(())
    }

    /// Whether what `name` has is of now: it trusts the authorities of now,
    /// and its certificate does not end within `within` seconds.
    pub fn up_to_date(&self, name: &str, within: i64) -> bool {
        let kept = self.kept();
        let limit = OffsetDateTime::now_utc()
            .unix_timestamp()
            .saturating_add(within);
        let ledger = &kept.ledger;
        ledger.held(name).is_some_and(|serial| {
            ledger.told(serial) == ledger.trusted()
                && ledger.ends(serial).is_some_and(|ends| ends > limit)
        })
    }

    /// Whether the certificate `name` has ends within `within` seconds.
    pub fn ends_within(&self, name: &str, within: i64) -> bool {
        let kept = self.kept();
        let limit = OffsetDateTime::now_utc()
            .unix_timestamp()
            .saturating_add(within);
        let ends = kept.ledger.held(name).and_then(|s| kept.ledger.ends(s));
        ends.is_none_or(|ends| ends <= limit)
    }

    /// Whether the certificate `serial` of the Control Plane still serves:
    /// its authority is the one of now, and it does not end within `within`
    /// seconds.
    pub fn serves(&self, serial: u64, within: i64) -> bool {
        let kept = self.kept();
        let limit = OffsetDateTime::now_utc()
            .unix_timestamp()
            .saturating_add(within);
        kept.ledger.told(serial).first() == Some(&kept.ledger.authority)
            && kept.ledger.ends(serial).is_some_and(|ends| ends > limit)
    }

    /// When the authority ends (seconds since 1970).
    pub fn authority_ends(&self) -> HostrixResult<i64> {
        Ok(self.kept().oldest()?.described()?.ends)
    }

    /// `name` has the certificate `serial`: it was shown, or `name` said it
    /// kept it.
    pub fn holds(&self, name: &str, serial: u64) -> HostrixResult<()> {
        let mut kept = self.kept();
        if kept.ledger.holds.get(name) == Some(&serial) {
            return Ok(());
        }
        kept.ledger.holds.insert(name.to_owned(), serial);
        self.save(&kept.ledger)
    }

    /// The next certificate of the peer `name`; `alone`: given without the
    /// authorities to trust, to a peer too old to take them.
    pub fn renew(&self, name: &str, alone: bool) -> HostrixResult<Identity> {
        let trusts = alone.then(|| {
            let kept = self.kept();
            let held = kept.ledger.held(name);
            held.map_or_else(|| vec![first()], |serial| kept.ledger.told(serial))
        });
        self.issue_named(name, &[ExtendedKeyUsagePurpose::ClientAuth], trusts)
    }

    fn save(&self, ledger: &Ledger) -> HostrixResult<()> {
        let bytes = serde_json::to_string_pretty(ledger).map_err(failed)?;
        write_private(&self.dir.join("ledger.json"), &bytes)
    }

    fn issue_named(
        &self,
        name: &str,
        purposes: &[ExtendedKeyUsagePurpose],
        trusts: Option<Vec<u32>>,
    ) -> HostrixResult<Identity> {
        let mut kept = self.kept();
        let serial = kept.ledger.next_serial;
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
        // The peers may not know the new one yet, the Control Plane does.
        let authority = if name == CONTROL_NAME {
            kept.oldest()?
        } else {
            kept.newest()?
        };
        let certificate = params
            .signed_by(&key, &authority.issuer())
            .map_err(failed)?;
        let trusts = trusts.unwrap_or_else(|| kept.ledger.trusted());
        let ledger = &mut kept.ledger;
        ledger.tidy(now.unix_timestamp());
        ledger.next_serial += 1;
        ledger
            .issued
            .push((serial, name.to_owned(), params.not_after.unix_timestamp()));
        ledger.trusts.insert(serial, trusts);
        self.save(ledger)?;
        Ok(Identity {
            name: name.to_owned(),
            cert_pem: certificate.pem(),
            key_pem: key.serialize_pem(),
            serial,
        })
    }

    /// The first certificate of a peer, given with the authorities it trusts.
    fn enroll(&self, name: &str) -> HostrixResult<Identity> {
        let identity = self.renew(name, false)?;
        self.holds(name, identity.serial)?;
        Ok(identity)
    }

    /// A certificate for the node `id`.
    pub fn issue(&self, id: &str) -> HostrixResult<Identity> {
        if !valid_node_id(id) {
            return Err(HostrixError::invalid(format!(
                "{id:?} cannot name a node (lower-case letters, digits and dashes)"
            )));
        }
        self.enroll(&node_name(id))
    }

    /// A certificate for the cluster `id` of a region.
    pub fn issue_cluster(&self, id: &str) -> HostrixResult<Identity> {
        if !valid_node_id(id) {
            return Err(HostrixError::invalid(format!(
                "{id:?} cannot name a cluster (lower-case letters, digits and dashes)"
            )));
        }
        self.enroll(&cluster_name(id))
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
            None,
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
        self.issue_named(CONTROL_NAME, &[ExtendedKeyUsagePurpose::ServerAuth], None)
    }

    /// Revokes every certificate issued to the node `id`; how many.
    pub fn revoke(&self, id: &str) -> HostrixResult<usize> {
        self.revoke_named(&node_name(id))
    }

    fn revoke_named(&self, name: &str) -> HostrixResult<usize> {
        let mut kept = self.kept();
        let ledger = &mut kept.ledger;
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
        ledger.holds.remove(name);
        self.save(ledger)?;
        Ok(serials.len())
    }

    /// Whether the certificate `serial` is revoked.
    pub fn is_revoked(&self, serial: u64) -> bool {
        self.kept().ledger.revoked.iter().any(|(s, _)| *s == serial)
    }

    /// The revocation list, signed by the authority of the Control Plane.
    pub fn crl(&self) -> HostrixResult<CertificateRevocationListDer<'static>> {
        let kept = self.kept();
        Self::signed_crl(&kept.ledger, kept.oldest()?)
    }

    /// The revocation lists, one for each authority trusted.
    pub fn crls(&self) -> HostrixResult<Vec<CertificateRevocationListDer<'static>>> {
        let kept = self.kept();
        let all = kept.authorities.iter();
        all.map(|authority| Self::signed_crl(&kept.ledger, authority))
            .collect()
    }

    fn signed_crl(
        ledger: &Ledger,
        authority: &Authority,
    ) -> HostrixResult<CertificateRevocationListDer<'static>> {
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
        let list = params.signed_by(&authority.issuer()).map_err(failed)?;
        Ok(list.der().clone())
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
/// of `ca_pem` issued, but those of `crls` (one for each authority).
pub fn server_config(
    ca_pem: &str,
    identity: &Identity,
    crls: impl IntoIterator<Item = CertificateRevocationListDer<'static>>,
) -> HostrixResult<Arc<rustls::ServerConfig>> {
    let verifier =
        rustls::server::WebPkiClientVerifier::builder_with_provider(roots(ca_pem)?, provider())
            .with_crls(crls)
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
    /// A node, and the serial number of its certificate.
    Node(String, u64),
    /// The cluster of a region, and the serial number of its certificate.
    Cluster(String, u64),
    /// A member of the quorum of the global Control Plane.
    Member(u64),
}

/// Who a client certificate (already verified by the handshake) names.
pub fn peer(certificates: &[CertificateDer<'_>]) -> HostrixResult<Peer> {
    use x509_parser::prelude::{FromDer as _, GeneralName, X509Certificate};
    let unknown = || HostrixError::Unauthenticated("the peer did not prove who it is".into());
    let first = certificates.first().ok_or_else(unknown)?;
    let (_, certificate) = X509Certificate::from_der(first.as_ref()).map_err(|_| unknown())?;
    let serial = certificate.raw_serial().iter();
    let serial = serial.fold(0u64, |all, byte| all << 8 | u64::from(*byte));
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
                .map(|id| Peer::Node(id, serial))
                .or_else(|| within(dns, CLUSTERS_DOMAIN).map(|id| Peer::Cluster(id, serial)))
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
        Peer::Node(id, _) => Ok(id),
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
