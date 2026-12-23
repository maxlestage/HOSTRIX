//! A local certificate authority: for tests, development, and servers
//! with no public domain (their clients trust its root once).

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};

use crate::{Challenges, Issued, Issuer};

/// Issues certificates signed by its own root.
pub struct LocalIssuer {
    params: CertificateParams,
    key: KeyPair,
    root_pem: String,
    validity: Duration,
    not_before_offset: Duration,
}

impl std::fmt::Debug for LocalIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalIssuer")
            .field("validity", &self.validity)
            .finish_non_exhaustive()
    }
}

/// Writes `text` into `file`, readable by its owner only.
fn write_private(file: &Path, text: &str) -> HostrixResult<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(file)?, text.as_bytes())?;
    Ok(())
}

fn failed(error: rcgen::Error) -> HostrixError {
    HostrixError::other(format!("the local authority failed: {error}"))
}

impl LocalIssuer {
    /// A new authority, issuing certificates valid for 90 days.
    pub fn new() -> HostrixResult<Self> {
        Self::with_key(KeyPair::generate().map_err(failed)?, None)
    }

    /// The authority of the server, kept in `dir`: its key
    /// (`local-authority.key`, readable by its owner only), made the first
    /// time, and its root (`local-authority.pem`) for the clients to trust.
    /// The same root, start after start.
    pub fn open(dir: &Path) -> HostrixResult<Self> {
        std::fs::create_dir_all(dir)?;
        let key_file = dir.join("local-authority.key");
        let root_file = dir.join("local-authority.pem");
        let key = match std::fs::read_to_string(&key_file) {
            Ok(pem) => KeyPair::from_pem(&pem).map_err(failed)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let key = KeyPair::generate().map_err(failed)?;
                write_private(&key_file, &key.serialize_pem())?;
                key
            }
            Err(error) => return Err(error.into()),
        };
        let kept = std::fs::read_to_string(&root_file).ok();
        let issuer = Self::with_key(key, kept)?;
        if !root_file.exists() {
            std::fs::write(&root_file, issuer.root_pem())?;
        }
        Ok(issuer)
    }

    /// An authority signing with `key`; its root `root_pem` when kept.
    fn with_key(key: KeyPair, root_pem: Option<String>) -> HostrixResult<Self> {
        let mut params = CertificateParams::new(Vec::<String>::new()).map_err(failed)?;
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, "HOSTRIX local authority");
        params.distinguished_name = name;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let root_pem = match root_pem {
            Some(pem) => pem,
            None => params.self_signed(&key).map_err(failed)?.pem(),
        };
        Ok(LocalIssuer {
            params,
            key,
            root_pem,
            validity: Duration::from_secs(90 * 24 * 3600),
            not_before_offset: Duration::from_secs(60),
        })
    }

    /// The same, issuing certificates valid for `validity` only.
    pub fn valid_for(mut self, validity: Duration) -> Self {
        self.validity = validity;
        self
    }

    /// Its root, for the clients to trust.
    pub fn root_pem(&self) -> &str {
        &self.root_pem
    }
}

#[async_trait]
impl Issuer for LocalIssuer {
    async fn issue(&self, domain: &str, _challenges: &Challenges) -> HostrixResult<Issued> {
        let mut params = CertificateParams::new(vec![domain.to_owned()]).map_err(failed)?;
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, domain);
        params.distinguished_name = name;
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - self.not_before_offset;
        params.not_after = now + self.validity;
        // What strict clients ask for: whose key signed it (recent versions of
        // Python), and that it is for a server (Apple's systems).
        params.use_authority_key_identifier_extension = true;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let key = KeyPair::generate().map_err(failed)?;
        let issuer = rcgen::Issuer::from_params(&self.params, &self.key);
        let certificate = params.signed_by(&key, &issuer).map_err(failed)?;
        Ok(Issued {
            chain_pem: format!("{}{}", certificate.pem(), self.root_pem),
            key_pem: key.serialize_pem(),
        })
    }

    fn name(&self) -> &str {
        "local"
    }
}
