use hostrix_core::id::AppId;
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::*;

/// An instance: answers `name host path`, echoes what is posted, and
/// waits a long time on `/slow`.
async fn instance(name: &'static str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let service =
                    hyper::service::service_fn(move |request: Request<Incoming>| async move {
                        let host = request
                            .headers()
                            .get(header::HOST)
                            .and_then(|h| h.to_str().ok())
                            .unwrap_or("")
                            .to_owned();
                        let path = request.uri().to_string();
                        let hop = request.headers().contains_key("x-hop");
                        if path == "/slow" {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                        let posted = request.into_body().collect().await.unwrap().to_bytes();
                        let text = if posted.is_empty() {
                            format!("{name} {host} {path} hop={hop}")
                        } else {
                            format!("{name} got {} bytes", posted.len())
                        };
                        let mut response = Response::new(Full::new(Bytes::from(text)));
                        response
                            .headers_mut()
                            .insert("x-instance", HeaderValue::from_static(name));
                        Ok::<_, Infallible>(response)
                    });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    addr
}

/// An address where nothing listens.
async fn nothing() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap()
    // Dropped: the port refuses connections.
}

struct Running {
    addr: SocketAddr,
    proxy: HttpProxy,
    stop: tokio::sync::watch::Sender<bool>,
    served: tokio::task::JoinHandle<()>,
}

async fn proxy(proxy: HttpProxy) -> Running {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let served = tokio::spawn(
        proxy
            .clone()
            .serve(listener, stopped, Duration::from_secs(2)),
    );
    Running {
        addr,
        proxy,
        stop,
        served,
    }
}

fn route(domain: &str, upstreams: &[SocketAddr]) -> Route {
    Route {
        domain: domain.into(),
        app: AppId::new(),
        upstreams: upstreams.iter().map(ToString::to_string).collect(),
        force_https: false,
    }
}

/// An HTTP/1.1 request to the proxy: status, headers and body.
async fn get(addr: SocketAddr, host: &str, path: &str) -> (u16, HeaderMap, String) {
    send(addr, host, path, Bytes::new(), &[]).await
}

async fn send(
    addr: SocketAddr,
    host: &str,
    path: &str,
    body: Bytes,
    headers: &[(&str, &str)],
) -> (u16, HeaderMap, String) {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let method = if body.is_empty() { "GET" } else { "POST" };
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, host);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = sender
        .send_request(request.body(Full::new(body)).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

#[test]
fn hosts_are_normalized() {
    assert_eq!(normalize_host("Shop.Example.COM:8080"), "shop.example.com");
    assert_eq!(normalize_host("shop.example.com."), "shop.example.com");
    assert_eq!(normalize_host("[::1]:80"), "::1");
    assert_eq!(normalize_host("localhost"), "localhost");
}

#[tokio::test]
async fn routes_are_checked_listed_and_removed() {
    let proxy = HttpProxy::new();
    let a = "127.0.0.1:41001".parse().unwrap();
    for bad in ["", "-a.com", "a..com", "a_b.com", "*."] {
        assert!(proxy.set_route(route(bad, &[a])).await.is_err(), "{bad:?}");
    }
    let mut odd = route("ok.com", &[a]);
    odd.upstreams = vec!["not an address".into()];
    assert!(proxy.set_route(odd).await.is_err());

    proxy.set_route(route("B.example.com", &[a])).await.unwrap();
    proxy.set_route(route("a.example.com", &[a])).await.unwrap();
    proxy
        .set_route(route("*.apps.example.com", &[a]))
        .await
        .unwrap();
    let domains: Vec<String> = proxy
        .routes()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.domain)
        .collect();
    assert_eq!(
        domains,
        ["*.apps.example.com", "a.example.com", "b.example.com"]
    );
    proxy.remove_route("A.example.com").await.unwrap();
    assert_eq!(proxy.routes().await.unwrap().len(), 2);
    assert!(!proxy.table().remove("a.example.com"));
}

#[tokio::test]
async fn requests_go_by_domain_and_in_turn() {
    let one = instance("one").await;
    let two = instance("two").await;
    let blog = instance("blog").await;
    let running = proxy(HttpProxy::new()).await;
    let p = &running.proxy;
    p.set_route(route("shop.example.com", &[one, two]))
        .await
        .unwrap();
    p.set_route(route("blog.example.com", &[blog]))
        .await
        .unwrap();
    p.set_route(route("*.apps.example.com", &[blog]))
        .await
        .unwrap();

    let mut seen = Vec::new();
    for _ in 0..4 {
        let (status, headers, body) = get(running.addr, "Shop.Example.com:80", "/cart?id=3").await;
        assert_eq!(status, 200);
        assert!(
            body.ends_with("Shop.Example.com:80 /cart?id=3 hop=false"),
            "{body}"
        );
        seen.push(headers["x-instance"].to_str().unwrap().to_owned());
    }
    assert_eq!(seen, ["one", "two", "one", "two"]);

    let (_, _, body) = get(running.addr, "blog.example.com", "/").await;
    assert!(body.starts_with("blog "), "{body}");
    let (_, _, body) = get(running.addr, "preview-7.apps.example.com", "/").await;
    assert!(body.starts_with("blog "), "a wildcard: {body}");
    let (status, _, body) = get(running.addr, "deep.preview.apps.example.com", "/").await;
    assert_eq!(status, 404, "one level only");
    assert!(body.contains("no application at deep.preview.apps.example.com"));
    let (status, _, _) = get(running.addr, "unknown.com", "/").await;
    assert_eq!(status, 404);

    // The headers of one hop stay on that hop.
    let (_, _, body) = send(
        running.addr,
        "blog.example.com",
        "/",
        Bytes::new(),
        &[("connection", "x-hop"), ("x-hop", "1")],
    )
    .await;
    assert!(body.ends_with("hop=false"), "{body}");

    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn http2_clients_are_served_too() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one]))
        .await
        .unwrap();
    let stream = TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, connection) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(connection);
    for path in ["/a", "/b"] {
        let request = Request::builder()
            .uri(format!("http://shop.example.com{path}"))
            .version(http::Version::HTTP_2)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.version(), http::Version::HTTP_2);
        assert_eq!(response.status(), 200);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains(&format!("shop.example.com {path}")), "{body}");
    }
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn instances_that_are_down_or_slow() {
    let up = instance("up").await;
    let down = nothing().await;
    let running = proxy(HttpProxy::new().with_timeout(Duration::from_millis(300))).await;
    let p = &running.proxy;
    p.set_route(route("shop.example.com", &[down, up]))
        .await
        .unwrap();
    p.set_route(route("dead.example.com", &[down]))
        .await
        .unwrap();
    p.set_route(route("empty.example.com", &[])).await.unwrap();

    // Without a body, the request goes to the next instance.
    for _ in 0..4 {
        let (status, headers, _) = get(running.addr, "shop.example.com", "/").await;
        assert_eq!(status, 200);
        assert_eq!(headers["x-instance"], "up");
    }
    // With a body, it is not sent twice: 502 when its instance is down.
    let mut statuses = Vec::new();
    for _ in 0..2 {
        let (status, _, _) =
            send(running.addr, "shop.example.com", "/", Bytes::from("x"), &[]).await;
        statuses.push(status);
    }
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 502]);

    let (status, _, _) = get(running.addr, "dead.example.com", "/").await;
    assert_eq!(status, 502);
    let (status, _, _) = get(running.addr, "empty.example.com", "/").await;
    assert_eq!(status, 503);
    p.set_route(route("slow.example.com", &[up])).await.unwrap();
    let (status, _, body) = get(running.addr, "slow.example.com", "/slow").await;
    assert_eq!(status, 504, "{body}");

    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn big_bodies_stream_through() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one]))
        .await
        .unwrap();
    let big = Bytes::from(vec![7u8; 8 * 1024 * 1024]);
    let (status, _, body) = send(running.addr, "shop.example.com", "/upload", big, &[]).await;
    assert_eq!(status, 200);
    assert_eq!(body, format!("one got {} bytes", 8 * 1024 * 1024));
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn https_is_forced_except_for_acme() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::new()).await;
    let mut secure = route("shop.example.com", &[one]);
    secure.force_https = true;
    running.proxy.set_route(secure).await.unwrap();
    let (status, headers, _) = get(running.addr, "shop.example.com:80", "/cart?id=1").await;
    assert_eq!(status, 308);
    assert_eq!(
        headers[header::LOCATION],
        "https://shop.example.com/cart?id=1"
    );
    let (status, _, body) = get(
        running.addr,
        "shop.example.com",
        "/.well-known/acme-challenge/token",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn routes_change_without_dropping_a_connection() {
    let old = instance("old").await;
    let new = instance("new").await;
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("shop.example.com", &[old]))
        .await
        .unwrap();

    // One connection, kept open across the change.
    let stream = TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let mut ask = async || {
        let request = Request::builder()
            .uri("/")
            .header(header::HOST, "shop.example.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        response.headers()["x-instance"]
            .to_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(ask().await, "old");
    running
        .proxy
        .set_route(route("shop.example.com", &[new]))
        .await
        .unwrap();
    assert_eq!(ask().await, "new", "same connection, new route");

    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn a_request_without_host_is_refused() {
    let running = proxy(HttpProxy::new()).await;
    let mut stream = TcpStream::connect(running.addr).await.unwrap();
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.0 400"), "{answer}");
    running.stop.send_replace(true);
    running.served.await.unwrap();
}
