use std::sync::atomic::{AtomicUsize, Ordering};

use hostrix_core::ErrorKind;

use super::*;

/// A local authority that counts what it issues, and can be made to fail.
struct Counting {
    inner: LocalIssuer,
    issued: AtomicUsize,
    fail: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl Issuer for Counting {
    async fn issue(&self, domain: &str, challenges: &Challenges) -> HostrixResult<Issued> {
        if self.fail.load(Ordering::Relaxed) {
            return Err(HostrixError::Unavailable("the authority is down".into()));
        }
        self.issued.fetch_add(1, Ordering::Relaxed);
        self.inner.issue(domain, challenges).await
    }

    fn name(&self) -> &str {
        "local"
    }
}

fn counting(validity: Duration) -> Arc<Counting> {
    Arc::new(Counting {
        inner: LocalIssuer::new().unwrap().valid_for(validity),
        issued: AtomicUsize::new(0),
        fail: std::sync::atomic::AtomicBool::new(false),
    })
}

const DAY: Duration = Duration::from_secs(24 * 3600);

#[tokio::test]
async fn a_local_authority_issues_what_rustls_accepts() {
    let authority = LocalIssuer::new().unwrap();
    let issued = authority
        .issue("shop.example.com", &Challenges::default())
        .await
        .unwrap();
    let (not_before, not_after) = validity(&issued.chain_pem).unwrap();
    assert!(not_before <= Utc::now());
    let days = (not_after - Utc::now()).num_days();
    assert!((88..=90).contains(&days), "{days}");
    assert!(certified_key(&issued).is_ok());
    assert!(issued.chain_pem.ends_with(authority.root_pem()));
    assert_eq!(
        format!("{issued:?}"),
        "Issued { .. }",
        "no key in the journal"
    );

    // A key that is not the certificate's.
    let other = authority
        .issue("other.example.com", &Challenges::default())
        .await
        .unwrap();
    let mixed = Issued {
        chain_pem: issued.chain_pem.clone(),
        key_pem: other.key_pem,
    };
    assert_eq!(
        certified_key(&mixed).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert!(validity("not a certificate").is_err());
}

#[tokio::test]
async fn certificates_are_kept_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let store = CertificateStore::new(dir.path().join("ssl"));
    let authority = LocalIssuer::new().unwrap();
    let challenges = Challenges::default();
    for domain in ["b.example.com", "*.apps.example.com"] {
        let issued = authority.issue(domain, &challenges).await.unwrap();
        let info = store.save(domain, &issued, "local").unwrap();
        assert_eq!(info.domain, domain);
    }
    assert_eq!(
        store.domains().unwrap(),
        ["*.apps.example.com", "b.example.com"]
    );
    let (info, issued) = store.load("B.Example.com").unwrap().unwrap();
    assert_eq!(info.issuer, "local");
    assert!(certified_key(&issued).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let key = dir.path().join("ssl/b.example.com/key.pem");
        assert_eq!(
            std::fs::metadata(key).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(store.load("none.example.com").unwrap().is_none());
    assert!(store.save("../etc", &issued, "local").is_err());
    store.remove("b.example.com").unwrap();
    assert_eq!(store.domains().unwrap(), ["*.apps.example.com"]);
}

#[tokio::test]
async fn the_resolver_serves_by_name_and_wildcard() {
    let authority = LocalIssuer::new().unwrap();
    let challenges = Challenges::default();
    let resolver = Resolver::default();
    for domain in ["shop.example.com", "*.apps.example.com"] {
        let issued = authority.issue(domain, &challenges).await.unwrap();
        resolver.set(domain, &issued).unwrap();
    }
    let shop = resolver.find("SHOP.example.com.").unwrap();
    let preview = resolver.find("pr-7.apps.example.com").unwrap();
    assert!(!Arc::ptr_eq(&shop, &preview));
    assert!(resolver.find("deep.pr-7.apps.example.com").is_none());
    assert!(resolver.find("example.com").is_none());
    assert_eq!(
        resolver.domains(),
        ["*.apps.example.com", "shop.example.com"]
    );
    let config = resolver.server_config().unwrap();
    assert_eq!(
        config.alpn_protocols,
        [b"h2".to_vec(), b"http/1.1".to_vec()]
    );
    resolver.remove("shop.example.com");
    assert!(resolver.find("shop.example.com").is_none());
}

#[tokio::test]
async fn ensure_issues_once_then_keeps() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = counting(90 * DAY);
    let certificates = Certificates::new(CertificateStore::new(dir.path()), issuer.clone());
    let first = certificates.ensure("shop.example.com").await.unwrap();
    let again = certificates.ensure("shop.example.com").await.unwrap();
    assert_eq!(first, again);
    assert_eq!(issuer.issued.load(Ordering::Relaxed), 1);
    assert!(certificates.resolver().find("shop.example.com").is_some());

    // A restart serves what was kept, without issuing.
    let restarted = Certificates::new(CertificateStore::new(dir.path()), issuer.clone());
    assert_eq!(restarted.load_all().unwrap(), 1);
    assert!(restarted.resolver().find("shop.example.com").is_some());
    assert_eq!(issuer.issued.load(Ordering::Relaxed), 1);
    assert!(certificates.ensure("not a domain").await.is_err());
}

#[tokio::test]
async fn certificates_are_renewed_before_they_expire() {
    let dir = tempfile::tempdir().unwrap();
    // Valid since a minute, for half a minute more: always due.
    let issuer = counting(Duration::from_secs(30));
    let certificates = Certificates::new(CertificateStore::new(dir.path()), issuer.clone());
    certificates.ensure("a.example.com").await.unwrap();
    certificates.ensure("b.example.com").await.unwrap();
    assert_eq!(issuer.issued.load(Ordering::Relaxed), 2);
    let before = certificates.resolver().find("a.example.com").unwrap();

    let renewal = certificates.renew_due().await.unwrap();
    assert_eq!(renewal.renewed, ["a.example.com", "b.example.com"]);
    assert_eq!(issuer.issued.load(Ordering::Relaxed), 4);
    let after = certificates.resolver().find("a.example.com").unwrap();
    assert!(!Arc::ptr_eq(&before, &after), "the new one serves");

    // The authority is down: the current certificates keep serving.
    issuer.fail.store(true, Ordering::Relaxed);
    let renewal = certificates.renew_due().await.unwrap();
    assert!(renewal.renewed.is_empty());
    assert_eq!(renewal.failed.len(), 2);
    assert!(renewal.failed[0].1.contains("down"));
    assert!(Arc::ptr_eq(
        &after,
        &certificates.resolver().find("a.example.com").unwrap()
    ));

    // Renewed a second before instead: nothing is due.
    issuer.fail.store(false, Ordering::Relaxed);
    let patient = certificates.clone().renewing_before(Duration::from_secs(1));
    assert_eq!(patient.renew_due().await.unwrap(), Renewal::default());

    certificates.remove("a.example.com").unwrap();
    assert!(certificates.resolver().find("a.example.com").is_none());
}

#[tokio::test]
async fn the_acme_issuer_says_when_the_authority_cannot_be_reached() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = AcmeIssuer::new(
        "http://127.0.0.1:9/directory",
        Some("admin@example.com".into()),
        dir.path().join("account.json"),
    )
    .with_timeout(Duration::from_secs(2));
    let error = issuer
        .issue("shop.example.com", &Challenges::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable, "{error}");
    assert!(!dir.path().join("account.json").exists());
    let wildcard = issuer
        .issue("*.example.com", &Challenges::default())
        .await
        .unwrap_err();
    assert_eq!(wildcard.kind(), ErrorKind::InvalidInput);
    // A damaged account file is said so.
    std::fs::write(dir.path().join("account.json"), "{").unwrap();
    let error = issuer
        .issue("shop.example.com", &Challenges::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Config);
}

#[test]
fn challenges_are_answered_while_under_way() {
    let challenges = Challenges::default();
    challenges.put("token", "token.thumbprint");
    assert_eq!(
        challenges.answer("token").as_deref(),
        Some("token.thumbprint")
    );
    challenges.remove("token");
    assert!(challenges.answer("token").is_none());
}

/// Whether `issued` is valid for `domain` to a client trusting `root_pem`.
fn trusted(root_pem: &str, issued: &Issued, domain: &str) -> bool {
    use rustls::client::danger::ServerCertVerifier as _;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    let mut roots = rustls::RootCertStore::empty();
    for root in CertificateDer::pem_slice_iter(root_pem.as_bytes()) {
        roots.add(root.unwrap()).unwrap();
    }
    let chain: Vec<CertificateDer<'_>> =
        CertificateDer::pem_slice_iter(issued.chain_pem.as_bytes())
            .map(Result::unwrap)
            .collect();
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
        std::sync::Arc::new(roots),
        std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .build()
    .unwrap();
    verifier
        .verify_server_cert(
            &chain[0],
            &chain[1..],
            &ServerName::try_from(domain.to_owned()).unwrap(),
            &[],
            UnixTime::now(),
        )
        .is_ok()
}

#[tokio::test]
async fn a_local_certificate_has_what_strict_clients_ask_for() {
    use x509_parser::extensions::ParsedExtension;

    let dir = tempfile::tempdir().unwrap();
    let issuer = LocalIssuer::open(dir.path()).unwrap();
    let issued = issuer
        .issue("shop.apps.test", &Challenges::default())
        .await
        .unwrap();
    let pems: Vec<_> = x509_parser::pem::Pem::iter_from_buffer(issued.chain_pem.as_bytes())
        .map(Result::unwrap)
        .collect();
    let [leaf, root] = [&pems[0], &pems[1]].map(|pem| pem.parse_x509().unwrap());
    let of = |certificate: &x509_parser::certificate::X509Certificate<'_>, subject: bool| {
        certificate
            .iter_extensions()
            .find_map(|extension| match extension.parsed_extension() {
                ParsedExtension::SubjectKeyIdentifier(id) if subject => Some(id.0.to_vec()),
                ParsedExtension::AuthorityKeyIdentifier(id) if !subject => {
                    id.key_identifier.as_ref().map(|id| id.0.to_vec())
                }
                _ => None,
            })
    };
    // Who signed it, by its key.
    assert!(of(&leaf, false).is_some());
    assert_eq!(of(&leaf, false), of(&root, true));
    // And what it is for.
    assert!(
        leaf.extended_key_usage()
            .unwrap()
            .unwrap()
            .value
            .server_auth
    );
    let usage = leaf.key_usage().unwrap().unwrap().value;
    assert!(usage.digital_signature() && !usage.key_cert_sign());
}

#[tokio::test]
async fn the_local_authority_of_the_server_keeps_its_root() {
    let dir = tempfile::tempdir().unwrap();
    let ssl = dir.path().join("ssl");
    let first = LocalIssuer::open(&ssl).unwrap();
    let root = std::fs::read_to_string(ssl.join("local-authority.pem")).unwrap();
    assert_eq!(first.root_pem(), root);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(ssl.join("local-authority.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Started again: the same root, and what it issues is trusted by those
    // who trust that root.
    let again = LocalIssuer::open(&ssl).unwrap();
    assert_eq!(again.root_pem(), root);
    let issued = again
        .issue("shop.example.com", &Challenges::default())
        .await
        .unwrap();
    assert!(trusted(&root, &issued, "shop.example.com"));
    assert!(!trusted(&root, &issued, "other.example.com"));
    // Another authority's root does not vouch for it.
    let stranger = LocalIssuer::new().unwrap();
    assert!(!trusted(stranger.root_pem(), &issued, "shop.example.com"));
}

#[test]
fn a_certificate_is_renewed_early_enough_whatever_it_lives() {
    let day = chrono::Duration::days;
    for (lifetime, before) in [
        (day(398), day(30)),
        (day(90), day(30)),
        // Those Let's Encrypt gives from 2028.
        (day(45), day(15)),
        // Those of an address.
        (chrono::Duration::hours(160), chrono::Duration::hours(80)),
    ] {
        assert_eq!(renewed_before(lifetime, RENEW_BEFORE), before, "{lifetime}");
    }
}

#[tokio::test]
async fn a_server_without_a_name_has_a_certificate_for_its_address() {
    let dir = tempfile::tempdir().unwrap();
    let issuer = counting(6 * DAY);
    let root = issuer.inner.root_pem().to_owned();
    let certificates = Certificates::new(CertificateStore::new(dir.path()), issuer);
    assert!(certificates.resolver().of_an_address().is_none());
    certificates.ensure("shop.example.com").await.unwrap();
    assert!(certificates.resolver().of_an_address().is_none());
    certificates.ensure("203.0.113.7").await.unwrap();
    let (_, issued) = certificates.store().load("203.0.113.7").unwrap().unwrap();
    assert!(trusted(&root, &issued, "203.0.113.7"));
    assert!(!trusted(&root, &issued, "203.0.113.8"));
    assert_eq!(certificates.renew_due().await.unwrap(), Renewal::default());

    // Asked for without a name, as an address is, by a real client.
    use rustls::pki_types::ServerName;
    let seen = |name: &'static str| {
        let mut roots = rustls::RootCertStore::empty();
        for one in CertificateDer::pem_slice_iter(root.as_bytes()) {
            roots.add(one.unwrap()).unwrap();
        }
        let client = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from(name).unwrap();
        let mut client = rustls::ClientConnection::new(Arc::new(client), name).unwrap();
        let config = certificates.resolver().server_config().unwrap();
        let mut server = rustls::ServerConnection::new(config).unwrap();
        for _ in 0..4 {
            let mut wire = Vec::new();
            client.write_tls(&mut wire).unwrap();
            server.read_tls(&mut wire.as_slice()).unwrap();
            if server.process_new_packets().is_err() {
                return false;
            }
            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).unwrap();
            }
            client.read_tls(&mut wire.as_slice()).unwrap();
            if client.process_new_packets().is_err() {
                return false;
            }
        }
        !client.is_handshaking()
    };
    assert!(seen("203.0.113.7") && seen("shop.example.com"));
    assert!(!seen("203.0.113.8") && !seen("other.example.com"));
}
