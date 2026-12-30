use std::convert::Infallible;
use std::net::SocketAddr;

use bytes::Bytes;
use hostrix_contracts::model::Route;
use hostrix_contracts::ports::Proxy as _;
use hostrix_core::id::AppId;
use http::{Request, Response, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};

use super::*;

/// An instance answering its name and how many bytes it got, slowly on
/// `/slow`.
async fn instance() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let service = hyper::service::service_fn(|request: Request<Incoming>| async move {
                    if request.uri().path() == "/slow" {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                    let got = request
                        .into_body()
                        .collect()
                        .await
                        .unwrap()
                        .to_bytes()
                        .len();
                    Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(format!("got {got}")))))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    addr
}

async fn send(addr: SocketAddr, path: &str, body: usize) -> u16 {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let request = Request::builder()
        .method(if body == 0 { "GET" } else { "POST" })
        .uri(path)
        .header(header::HOST, "shop.example.com")
        .body(Full::new(Bytes::from(vec![1u8; body])))
        .unwrap();
    sender
        .send_request(request)
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn routed(upstream: SocketAddr) -> HttpProxy {
    let proxy = HttpProxy::new();
    proxy
        .set_route(Route {
            domain: "shop.example.com".into(),
            app: AppId::new(),
            upstreams: vec![upstream.to_string()],
            force_https: false,
            weights: Vec::new(),
            paths: Vec::new(),
            balance: Default::default(),
            sticky: false,
            edge: Default::default(),
            access: Default::default(),
            unlisted: false,
            closed: None,
            forward: None,
        })
        .await
        .unwrap();
    proxy
}

#[test]
fn the_settings_become_limits() {
    let settings = ProxySettings::default();
    let limits = limits(&settings);
    assert_eq!(limits.max_body, 100 * 1024 * 1024);
    assert_eq!(limits.max_connections, 10_000);
    assert_eq!(limits.header_timeout, Duration::from_secs(10));
    assert_eq!(limits.upstream_timeout, Duration::from_secs(60));
}

#[tokio::test]
async fn the_file_is_read_again_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hostrix.toml");
    std::fs::write(&file, "[proxy]\nmax_body_mib = 1\n").unwrap();
    let proxy = HttpProxy::new();
    let mut reloader = Reloader::new(Some(&file), ProxySettings::default(), proxy.clone(), None);
    let reloaded = reloader.reload().unwrap();
    assert_eq!(reloaded.limits.max_body, 1024 * 1024);
    assert_eq!(proxy.limits().max_body, 1024 * 1024);
    assert!(reloaded.needs_restart.is_empty());

    // A mistake: refused whole, the running limits stay.
    std::fs::write(&file, "[proxy]\nmax_body_mib = 0\nmax_connections = 5\n").unwrap();
    let error = reloader.reload().unwrap_err();
    assert!(error.to_string().contains("max_body_mib"), "{error}");
    assert_eq!(proxy.limits().max_body, 1024 * 1024);
    assert_eq!(proxy.limits().max_connections, 10_000);

    // A port changes only with a restart: said, not applied.
    std::fs::write(&file, "[proxy]\nhttp_port = 8080\nmax_body_mib = 2\n").unwrap();
    let reloaded = reloader.reload().unwrap();
    assert_eq!(reloaded.needs_restart, ["proxy.http_port"]);
    assert_eq!(proxy.limits().max_body, 2 * 1024 * 1024);
}

#[tokio::test]
async fn limits_change_while_serving() {
    let upstream = instance().await;
    let proxy = routed(upstream).await;
    let listener = hostrix_proxy::listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let served = tokio::spawn(
        proxy
            .clone()
            .serve(listener, stopped, Duration::from_secs(2)),
    );
    let mut reloader = Reloader::new(None, ProxySettings::default(), proxy.clone(), None);
    let one_and_a_half = 1024 * 1024 + 512 * 1024;

    reloader
        .apply(&ProxySettings {
            max_body_mib: 1,
            ..ProxySettings::default()
        })
        .unwrap();
    assert_eq!(send(addr, "/", one_and_a_half).await, 413);
    // A slow request under way while the limits change.
    let slow = tokio::spawn(send(addr, "/slow", 1000));
    tokio::time::sleep(Duration::from_millis(100)).await;
    reloader
        .apply(&ProxySettings {
            max_body_mib: 2,
            max_connections: 1,
            ..ProxySettings::default()
        })
        .unwrap();
    assert_eq!(slow.await.unwrap(), 200, "not touched");
    assert_eq!(send(addr, "/", one_and_a_half).await, 200);
    assert_eq!(proxy.limits().max_connections, 1);
    reloader.apply(&ProxySettings::default()).unwrap();
    assert_eq!(send(addr, "/", one_and_a_half).await, 200);

    stop.send_replace(true);
    served.await.unwrap();
}

#[tokio::test]
async fn the_next_process_takes_the_port_over() {
    let upstream = instance().await;
    let old = routed(upstream).await;
    let first = hostrix_proxy::listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = first.local_addr().unwrap();
    let (stop_old, stopped_old) = tokio::sync::watch::channel(false);
    let old_served = tokio::spawn(old.serve(first, stopped_old, Duration::from_secs(5)));

    // A request under way on the old one.
    let under_way = tokio::spawn(send(addr, "/slow", 0));
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The next one listens on the same port, then the old one stops.
    let new = routed(upstream).await;
    let second = hostrix_proxy::listen(addr).unwrap();
    let (stop_new, stopped_new) = tokio::sync::watch::channel(false);
    let new_served = tokio::spawn(new.serve(second, stopped_new, Duration::from_secs(2)));
    stop_old.send_replace(true);

    assert_eq!(under_way.await.unwrap(), 200, "finished by the old one");
    old_served.await.unwrap();
    for _ in 0..10 {
        assert_eq!(send(addr, "/", 0).await, 200, "served by the new one");
    }
    stop_new.send_replace(true);
    new_served.await.unwrap();
}

#[tokio::test]
async fn one_wrong_certificate_and_nothing_of_the_reload_applies() {
    let dir = tempfile::tempdir().unwrap();
    let kept = hostrix_ssl::CertificateStore::new(dir.path().join("certificates"));
    let issuer = std::sync::Arc::new(hostrix_ssl::LocalIssuer::new().unwrap());
    let certificates = Certificates::new(kept, issuer);
    certificates.ensure("a.example.com").await.unwrap();
    certificates.ensure("b.example.com").await.unwrap();
    let served = certificates.resolver().find("b.example.com").unwrap();
    let proxy = HttpProxy::new();
    let mut reloader = Reloader::new(
        None,
        ProxySettings::default(),
        proxy.clone(),
        Some(certificates.clone()),
    );
    let bigger = ProxySettings {
        max_body_mib: 7,
        ..ProxySettings::default()
    };

    // The key of one with the certificate of the other.
    let of = |domain: &str| dir.path().join("certificates").join(domain).join("key.pem");
    let good = std::fs::read(of("a.example.com")).unwrap();
    std::fs::copy(of("b.example.com"), of("a.example.com")).unwrap();
    let error = reloader.apply(&bigger).unwrap_err().to_string();
    assert!(error.contains("a.example.com: "), "{error}");
    assert_eq!(proxy.limits(), limits(&ProxySettings::default()));
    assert!(std::sync::Arc::ptr_eq(
        &served,
        &certificates.resolver().find("b.example.com").unwrap()
    ));
    // At start, the others are served all the same.
    let fresh = Certificates::new(
        certificates.store().clone(),
        std::sync::Arc::new(hostrix_ssl::LocalIssuer::new().unwrap()),
    );
    assert_eq!(fresh.load_all().unwrap(), 1);
    assert_eq!(fresh.resolver().domains(), ["b.example.com"]);

    std::fs::write(of("a.example.com"), good).unwrap();
    assert_eq!(reloader.apply(&bigger).unwrap().certificates, 2);
    assert_eq!(proxy.limits(), limits(&bigger));
}
