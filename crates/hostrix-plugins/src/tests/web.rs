//! The real web, against a server of the test: nothing leaves the machine.

use std::str::FromStr as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hostrix_core::error::ErrorKind;
use hostrix_plugin_protocol::MAX_BODY;
use hostrix_ssl::{Challenges, Issuer as _, LocalIssuer};
use reqwest::dns::{Name, Resolve as _};
use reqwest::header::HeaderMap;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{ServerConfig, crypto};

use crate::broker::{HttpsWeb, PublicOnly, Web, WebRequest};

#[tokio::test]
async fn a_name_that_leads_to_this_server_is_refused() {
    let look_up = |hosts: Vec<String>| async move {
        let name = Name::from_str("localhost").unwrap();
        let found = PublicOnly::new(hosts).resolve(name).await;
        found.map(Iterator::count).map_err(|e| e.to_string())
    };
    let error = look_up(vec!["ntfy.example.org".into()]).await.unwrap_err();
    assert!(error.contains("private address"), "{error}");
    assert!(look_up(vec!["localhost".into()]).await.unwrap() > 0);
}

/// A server of HTTPS at `localhost` that answers `answer` to each request,
/// then closes when `closes`; its port, its root, and the requests.
async fn server(
    answer: Vec<u8>,
    closes: bool,
) -> (u16, reqwest::Certificate, mpsc::UnboundedReceiver<String>) {
    let authority = LocalIssuer::new().unwrap();
    let issued = authority
        .issue("localhost", &Challenges::default())
        .await
        .unwrap();
    let chain: Vec<CertificateDer> = CertificateDer::pem_slice_iter(issued.chain_pem.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap();
    let root = reqwest::Certificate::from_der(chain.last().unwrap()).unwrap();
    let key = PrivateKeyDer::from_pem_slice(issued.key_pem.as_bytes()).unwrap();
    let config =
        ServerConfig::builder_with_provider(Arc::new(crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (heard, requests) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (acceptor, answer, heard) = (acceptor.clone(), answer.clone(), heard.clone());
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    return;
                };
                let mut request = Vec::new();
                let mut piece = [0; 4096];
                while !request.ends_with(b"the end") {
                    match stream.read(&mut piece).await {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&piece[..read]),
                    }
                }
                let _ = heard.send(String::from_utf8_lossy(&request).into_owned());
                let _ = stream.write_all(&answer).await;
                let _ = stream.flush().await;
                if !closes {
                    std::future::pending::<()>().await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    (port, root, requests)
}

fn request(url: &str) -> WebRequest {
    WebRequest {
        method: reqwest::Method::POST,
        url: url.parse().unwrap(),
        headers: HeaderMap::new(),
        body: b"the end".to_vec(),
    }
}

#[tokio::test]
async fn a_redirection_is_an_answer_and_is_not_followed() {
    let (port, root, mut requests) = server(
        b"HTTP/1.1 307 Temporary Redirect\r\nlocation: /elsewhere\r\ncontent-length: 2\r\n\r\nno"
            .to_vec(),
        true,
    )
    .await;
    let web = HttpsWeb::with(
        vec!["localhost".into()],
        Duration::from_secs(10),
        vec![root.clone()],
    )
    .unwrap();
    let answer = web
        .send(request(&format!("https://localhost:{port}/first")))
        .await
        .unwrap();
    assert_eq!((answer.status, answer.body.as_slice()), (307, &b"no"[..]));
    assert!(requests.recv().await.unwrap().starts_with("POST /first "));
    assert!(requests.try_recv().is_err(), "nothing more was asked");

    // The same server, its name not allowed to be here.
    let web = HttpsWeb::with(Vec::new(), Duration::from_secs(10), vec![root]).unwrap();
    let error = web
        .send(request(&format!("https://localhost:{port}/first")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("private address"), "{error}");
    assert!(requests.try_recv().is_err());
}

#[tokio::test]
async fn an_answer_without_end_is_cut_and_one_that_never_comes_is_given_up() {
    let mut endless = b"HTTP/1.1 200 OK\r\ncontent-length: 1000000000\r\n\r\n".to_vec();
    endless.extend(vec![b'a'; MAX_BODY + 100_000]);
    let (port, root, _requests) = server(endless, false).await;
    let web = HttpsWeb::with(
        vec!["localhost".into()],
        Duration::from_secs(20),
        vec![root],
    );
    let answer = web
        .unwrap()
        .send(request(&format!("https://localhost:{port}/")))
        .await
        .unwrap();
    assert_eq!((answer.body.len(), answer.cut), (MAX_BODY, true));

    let (port, root, _requests) = server(Vec::new(), false).await;
    let web = HttpsWeb::with(
        vec!["localhost".into()],
        Duration::from_millis(500),
        vec![root],
    );
    let started = Instant::now();
    let error = web
        .unwrap()
        .send(request(&format!(
            "https://localhost:{port}/bottok-0001/send"
        )))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout, "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn nothing_goes_in_clear_nor_to_who_cannot_prove_its_name() {
    let (port, root, mut requests) = server(b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), true).await;
    // Signed by an authority that is not trusted here.
    let web = HttpsWeb::new(vec!["localhost".into()]).unwrap();
    let error = web
        .send(request(&format!(
            "https://localhost:{port}/bottok-0001/send"
        )))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    // The path holds a secret: it is in no error.
    assert!(
        error.to_string().starts_with("unavailable: localhost: "),
        "{error}"
    );
    assert!(!error.to_string().contains("tok-0001"), "{error}");
    let web = HttpsWeb::with(vec!["localhost".into()], Duration::from_secs(5), vec![root]);
    let error = web
        .unwrap()
        .send(request(&format!("http://localhost:{port}/")))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable, "{error}");
    assert!(requests.try_recv().is_err(), "nothing was sent");
}
