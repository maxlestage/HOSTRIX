//! A certificate for an address, from a real ACME authority: Pebble, the one
//! Let's Encrypt tests its clients with. scripts/test-acme.sh runs it.
#![allow(clippy::unwrap_used, missing_docs)]

use std::time::Duration;

use hostrix_ssl::{AcmeIssuer, CertificateStore, Certificates, Renewal};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[tokio::test]
#[ignore = "needs Pebble: scripts/test-acme.sh"]
async fn an_address_has_its_certificate_and_keeps_it() {
    let directory = std::env::var("HOSTRIX_TEST_ACME").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let issuer = AcmeIssuer::new(
        directory,
        Some("admin@example.com".into()),
        dir.path().join("account.json"),
    )
    .with_timeout(Duration::from_secs(60));
    let store = CertificateStore::new(dir.path().join("certificates"));
    let certificates = Certificates::new(store, std::sync::Arc::new(issuer));

    // What answers the challenges, in the place of the proxy.
    let challenges = certificates.challenges().clone();
    let port = tokio::net::TcpListener::bind("127.0.0.1:5002")
        .await
        .unwrap();
    tokio::spawn(async move {
        while let Ok((mut asked, _)) = port.accept().await {
            let mut request = vec![0; 4096];
            let read = asked.read(&mut request).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default();
            let token = path.rsplit('/').next().unwrap_or_default();
            let answer = challenges.answer(token).unwrap_or_default();
            let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length:";
            let _ = asked
                .write_all(format!("{head} {}\r\n\r\n{answer}", answer.len()).as_bytes())
                .await;
        }
    });

    let info = certificates.ensure("127.0.0.1").await.unwrap();
    let days = (info.not_after - info.not_before).num_days();
    assert_eq!(days, 6, "the profile of the addresses");
    // It is not asked for again at once, however short it lives.
    assert_eq!(certificates.renew_due().await.unwrap(), Renewal::default());
    assert_eq!(certificates.ensure("127.0.0.1").await.unwrap(), info);
}
