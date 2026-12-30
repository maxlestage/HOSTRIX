use hostrix_contracts::model::{Balance, PathRoute, RouteChange};
use hostrix_core::id::AppId;
use http_body_util::{BodyExt, Full};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::*;

mod edge;

/// An instance: answers `name host path`, echoes what is posted, waits a
/// long time on `/slow`, shows what the proxy told it on `/headers`,
/// answers text on `/text` and `/small`, 500 on `/broken`, 404 on
/// `/missing`, and echoes a WebSocket-like upgrade on `/ws`.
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
                    hyper::service::service_fn(move |mut request: Request<Incoming>| async move {
                        let header_of = |name: &str| {
                            request
                                .headers()
                                .get(name)
                                .and_then(|h| h.to_str().ok())
                                .unwrap_or("-")
                                .to_owned()
                        };
                        let host = header_of("host");
                        let path = request.uri().to_string();
                        let hop = request.headers().contains_key("x-hop");
                        let mut response = Response::new(Full::new(Bytes::new()));
                        response
                            .headers_mut()
                            .insert("x-instance", HeaderValue::from_static(name));
                        match path.as_str() {
                            "/ws" => {
                                let upgrade = hyper::upgrade::on(&mut request);
                                tokio::spawn(async move {
                                    let mut io = TokioIo::new(upgrade.await.unwrap());
                                    let mut buf = [0u8; 1024];
                                    loop {
                                        let n = io.read(&mut buf).await.unwrap_or(0);
                                        if n == 0 {
                                            break;
                                        }
                                        let mut reply = b"echo:".to_vec();
                                        reply.extend_from_slice(&buf[..n]);
                                        io.write_all(&reply).await.unwrap();
                                    }
                                });
                                *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
                                response.headers_mut().insert(
                                    header::CONNECTION,
                                    HeaderValue::from_static("upgrade"),
                                );
                                response
                                    .headers_mut()
                                    .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
                                return Ok::<_, Infallible>(response);
                            }
                            "/headers" => {
                                *response.body_mut() = Full::new(Bytes::from(format!(
                                    "for={} proto={} host={} id={}{}{}",
                                    header_of("x-forwarded-for"),
                                    header_of("x-forwarded-proto"),
                                    header_of("x-forwarded-host"),
                                    header_of("x-request-id"),
                                    match header_of("x-hostrix-proxy").as_str() {
                                        "-" => String::new(),
                                        proof => format!(" proof={proof}"),
                                    },
                                    ["forwarded", "x-forwarded-port", "x-forwarded-prefix"]
                                        .into_iter()
                                        .filter(|name| header_of(name) != "-")
                                        .map(|name| format!(" claimed={name}"))
                                        .collect::<String>(),
                                )));
                                return Ok(response);
                            }
                            "/trace" | "/trace?token=hidden" => {
                                *response.body_mut() = Full::new(Bytes::from(format!(
                                    "parent={} state={}",
                                    header_of("traceparent"),
                                    header_of("tracestate"),
                                )));
                                return Ok(response);
                            }
                            "/text" | "/small" | "/encoded" | "/no-transform" => {
                                let size = if path == "/small" { 10 } else { 5000 };
                                *response.body_mut() = Full::new(Bytes::from("a".repeat(size)));
                                response.headers_mut().insert(
                                    header::CONTENT_TYPE,
                                    HeaderValue::from_static("text/html; charset=utf-8"),
                                );
                                response
                                    .headers_mut()
                                    .insert(header::ETAG, HeaderValue::from_static("\"v1\""));
                                if path == "/encoded" {
                                    response.headers_mut().insert(
                                        header::CONTENT_ENCODING,
                                        HeaderValue::from_static("br"),
                                    );
                                }
                                if path == "/no-transform" {
                                    response.headers_mut().insert(
                                        header::CACHE_CONTROL,
                                        HeaderValue::from_static("public, no-transform"),
                                    );
                                }
                                return Ok(response);
                            }
                            "/slow" => tokio::time::sleep(Duration::from_secs(5)).await,
                            "/broken" => {
                                *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                            }
                            "/missing" => *response.status_mut() = StatusCode::NOT_FOUND,
                            "/listed" => {
                                let all = HeaderValue::from_static("all");
                                response.headers_mut().insert(X_ROBOTS_TAG, all);
                            }
                            _ => {}
                        }
                        let posted = request.into_body().collect().await.unwrap().to_bytes();
                        let text = if posted.is_empty() {
                            format!("{name} {host} {path} hop={hop}")
                        } else {
                            format!("{name} got {} bytes", posted.len())
                        };
                        *response.body_mut() = Full::new(Bytes::from(text));
                        Ok(response)
                    });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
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
        weights: Vec::new(),
        paths: Vec::new(),
        balance: Default::default(),
        sticky: false,
        edge: Default::default(),
        access: Default::default(),
        unlisted: false,
        closed: None,
        forward: None,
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

/// A connection that asks nothing any more holds its place for a time only,
/// in both versions of HTTP.
#[tokio::test]
async fn a_connection_that_asks_nothing_is_closed() {
    let one = instance("one").await;
    let mut quick = HttpProxy::new();
    quick.idle = Duration::from_millis(300);
    let running = proxy(quick).await;
    let to = route("shop.example.com", &[one]);
    running.proxy.set_route(to).await.unwrap();
    let soon = Duration::from_secs(5);

    let stream = TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, connection) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
    let connection = tokio::spawn(connection);
    let ask = || {
        let request = Request::builder().uri("http://shop.example.com/a");
        let request = request.version(http::Version::HTTP_2);
        request.body(Full::new(Bytes::new())).unwrap()
    };
    // As long as it asks, it stays.
    for _ in 0..4 {
        let answer = sender.send_request(ask()).await.unwrap();
        answer.into_body().collect().await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let ended = tokio::time::timeout(soon, connection).await;
    ended.expect("closed").unwrap().unwrap();

    let mut stream = TcpStream::connect(running.addr).await.unwrap();
    let request = b"GET /a HTTP/1.1\r\nHost: shop.example.com\r\n\r\n";
    stream.write_all(request).await.unwrap();
    let mut said = Vec::new();
    let read = tokio::time::timeout(soon, stream.read_to_end(&mut said)).await;
    read.expect("closed").unwrap();
    assert!(said.starts_with(b"HTTP/1.1 200"));

    // An answer that takes longer is not cut.
    let mut stream = TcpStream::connect(running.addr).await.unwrap();
    let request = b"GET /slow HTTP/1.1\r\nHost: shop.example.com\r\n\r\n";
    stream.write_all(request).await.unwrap();
    let mut first = [0; 12];
    let read = tokio::time::timeout(Duration::from_secs(20), stream.read_exact(&mut first)).await;
    read.unwrap().unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

/// Past the first request, what goes through a switched connection is out of
/// sight: only a WebSocket is switched to.
#[test]
fn no_other_protocol_than_a_websocket_is_switched_to() {
    let asking = |to: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static(to));
        upgrade_of(&headers).is_some()
    };
    assert!(asking("websocket") && asking("WebSocket"));
    assert!(!asking("h2c") && !asking("h2c, websocket") && !asking("tcp"));
}

/// An application must never read who comes in from what a visitor writes.
#[test]
fn what_a_visitor_says_of_themselves_is_dropped_however_it_is_written() {
    let mut headers = HeaderMap::new();
    for name in SAID_HEADERS.into_iter().chain([KEY_HEADER]) {
        let mixed = name.replacen('-', "_", 1);
        for name in [name.to_owned(), name.replace('-', "_"), mixed] {
            let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
            headers.append(&name, HeaderValue::from_static("the-boss"));
            headers.append(name, HeaderValue::from_static("twice"));
        }
    }
    headers.insert("x-other", HeaderValue::from_static("kept"));
    introduce(&mut headers, &[(SAID_HEADERS[0], "ana@example.com".into())]);
    assert_eq!(headers.len(), 2, "{headers:?}");
    assert_eq!(headers[SAID_HEADERS[0]], "ana@example.com");
}

/// Instances that take the request, then go without a word: what only reads
/// is asked of another one, once; nothing else is asked twice.
#[tokio::test]
async fn a_reading_goes_to_another_instance_when_the_first_one_goes() {
    use tokio::io::AsyncReadExt as _;

    let up = instance("up").await;
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut gone = Vec::new();
    for _ in 0..2 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        gone.push(listener.local_addr().unwrap());
        let asked = Arc::clone(&asked);
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 1024];
                let _ = stream.read(&mut request).await;
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
    }
    let running = proxy(HttpProxy::with_limits(Limits::default())).await;
    let p = &running.proxy;
    p.set_route(route("shop.example.com", &[gone[0], up]))
        .await
        .unwrap();
    p.set_route(route("gone.example.com", &gone)).await.unwrap();
    for _ in 0..4 {
        let (status, _, body) = get(running.addr, "shop.example.com", "/").await;
        assert_eq!(status, 200, "{body}");
    }
    assert!(asked.swap(0, std::sync::atomic::Ordering::SeqCst) >= 1);
    // One more, not all of them.
    let (status, ..) = get(running.addr, "gone.example.com", "/").await;
    assert_eq!(status, 502);
    assert_eq!(asked.swap(0, std::sync::atomic::Ordering::SeqCst), 2);
    // A purchase is never made twice.
    let body = Bytes::from("one");
    let (status, ..) = send(running.addr, "gone.example.com", "/", body, &[]).await;
    assert_eq!(status, 502);
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn instances_that_are_down_or_slow() {
    let up = instance("up").await;
    let down = nothing().await;
    let running = proxy(HttpProxy::with_limits(Limits {
        upstream_timeout: Duration::from_millis(300),
        ..Limits::default()
    }))
    .await;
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

    // To another domain, at the same path, for an hour at a time.
    let mut www = route("www.shop.com", &[up]);
    www.forward = Some("shop.com".into());
    p.set_route(www).await.unwrap();
    let (status, headers, _) = get(running.addr, "www.shop.com", "/a%20b?c=d&e").await;
    assert_eq!(status, 308);
    assert_eq!(headers["location"], "http://shop.com/a%20b?c=d&e");
    assert_eq!(headers["cache-control"], "max-age=3600");
    let mut there = route("shop.com", &[up]);
    there.force_https = true;
    p.set_route(there).await.unwrap();
    let (_, headers, _) = get(running.addr, "www.shop.com", "/").await;
    assert_eq!(headers["location"], "https://shop.com/");

    // A preview: the search engines are asked not to show it, unless it says
    // otherwise.
    let mut preview = route("preview.example.com", &[up]);
    preview.unlisted = true;
    p.set_route(preview).await.unwrap();
    let robots = async |host: &str, path: &str| {
        let (_, headers, _) = get(running.addr, host, path).await;
        let said = headers.get(&X_ROBOTS_TAG)?.to_str().unwrap().to_owned();
        Some(said)
    };
    assert_eq!(robots("preview.example.com", "/").await.unwrap(), "noindex");
    let said = robots("preview.example.com", "/missing").await;
    assert_eq!(said.unwrap(), "noindex");
    assert_eq!(
        robots("preview.example.com", "/listed").await.unwrap(),
        "all"
    );
    p.set_route(route("listed.example.com", &[up]))
        .await
        .unwrap();
    assert_eq!(robots("listed.example.com", "/").await, None);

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

#[tokio::test]
async fn websockets_go_through() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("chat.example.com", &[one]))
        .await
        .unwrap();
    let mut stream = TcpStream::connect(running.addr).await.unwrap();
    stream
        .write_all(
            b"GET /ws HTTP/1.1\r\nHost: chat.example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n", // pragma: allowlist secret (the sample key of RFC 6455)
        )
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).await.unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 101"), "{head}");
    assert!(head.contains("upgrade: websocket"), "{head}");
    for message in ["hello", "again"] {
        stream.write_all(message.as_bytes()).await.unwrap();
        let mut reply = vec![0u8; 5 + message.len()];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, format!("echo:{message}").as_bytes());
    }
    drop(stream);
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn the_instance_learns_who_asked() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one]))
        .await
        .unwrap();
    // What a client writes there is not believed.
    let (_, headers, body) = send(
        running.addr,
        "shop.example.com",
        "/headers",
        Bytes::new(),
        &[
            ("x-forwarded-for", "6.6.6.6"),
            ("x-forwarded-proto", "https"),
            ("forwarded", "for=6.6.6.6;host=evil.example"),
            ("x-forwarded-port", "666"),
            ("x-forwarded-prefix", "//evil.example"),
        ],
    )
    .await;
    let id = headers["x-request-id"].to_str().unwrap().to_owned();
    assert_eq!(
        body,
        format!("for=127.0.0.1 proto=http host=shop.example.com id={id}")
    );
    // A request id given is kept, and two made differ.
    let (_, headers, body) = send(
        running.addr,
        "shop.example.com",
        "/headers",
        Bytes::new(),
        &[("x-request-id", "abc-123")],
    )
    .await;
    assert!(body.ends_with("id=abc-123"));
    assert_eq!(headers["x-request-id"], "abc-123");
    let (_, other, _) = get(running.addr, "shop.example.com", "/headers").await;
    assert_ne!(other["x-request-id"].to_str().unwrap(), id);
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[test]
fn what_is_compressed() {
    assert!(accepts_gzip("gzip, deflate, br"));
    assert!(accepts_gzip("br;q=1.0, GZIP;q=0.5"));
    assert!(accepts_gzip("*"));
    assert!(!accepts_gzip("gzip;q=0"));
    assert!(!accepts_gzip("br"));
    assert!(compressible("text/html; charset=utf-8"));
    assert!(compressible("application/json"));
    assert!(compressible("application/problem+json"));
    assert!(compressible("image/svg+xml"));
    assert!(!compressible("image/png"));
    assert!(!compressible("application/octet-stream"));
}

#[tokio::test]
async fn text_is_gzipped_for_clients_that_accept_it() {
    use std::io::Read as _;

    let one = instance("one").await;
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one]))
        .await
        .unwrap();
    let gzip = [("accept-encoding", "gzip, br")];
    let (status, headers, _) = send(
        running.addr,
        "shop.example.com",
        "/text",
        Bytes::new(),
        &gzip,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(headers[header::CONTENT_ENCODING], "gzip");
    assert_eq!(headers[header::VARY], "accept-encoding");
    assert_eq!(headers[header::ETAG], "W/\"v1\"");
    assert!(!headers.contains_key(header::CONTENT_LENGTH));

    // The bytes, decompressed, are the page.
    let stream = TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let request = Request::builder()
        .uri("/text")
        .header(header::HOST, "shop.example.com")
        .header(header::ACCEPT_ENCODING, "gzip")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let compressed = sender
        .send_request(request)
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    assert!(compressed.len() < 200, "{} bytes", compressed.len());
    let mut page = String::new();
    flate2::read::GzDecoder::new(&compressed[..])
        .read_to_string(&mut page)
        .unwrap();
    assert_eq!(page, "a".repeat(5000));

    // Not compressed: a client that does not accept it, a small answer,
    // one already encoded, one that forbids it, what is not text.
    for (path, headers) in [
        ("/text", &[][..]),
        ("/small", &gzip[..]),
        ("/encoded", &gzip[..]),
        ("/no-transform", &gzip[..]),
        ("/", &gzip[..]),
    ] {
        let (_, answered, _) = send(
            running.addr,
            "shop.example.com",
            path,
            Bytes::new(),
            headers,
        )
        .await;
        assert_ne!(
            answered
                .get(header::CONTENT_ENCODING)
                .map(|v| v.to_str().unwrap()),
            Some("gzip"),
            "{path}"
        );
    }
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn bodies_over_the_limit_are_refused() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::with_limits(Limits {
        max_body: 1000,
        ..Limits::default()
    }))
    .await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one]))
        .await
        .unwrap();
    let (status, _, body) = send(
        running.addr,
        "shop.example.com",
        "/",
        Bytes::from(vec![1u8; 1000]),
        &[],
    )
    .await;
    assert_eq!((status, body.as_str()), (200, "one got 1000 bytes"));
    // Said in Content-Length.
    let (status, _, _) = send(
        running.addr,
        "shop.example.com",
        "/",
        Bytes::from(vec![1u8; 1001]),
        &[],
    )
    .await;
    assert_eq!(status, 413);
    // Streamed, without a length.
    let mut stream = TcpStream::connect(running.addr).await.unwrap();
    let chunk = "a".repeat(600);
    let request = format!(
        "POST / HTTP/1.1\r\nHost: shop.example.com\r\nTransfer-Encoding: chunked\r\n\r\n258\r\n{chunk}\r\n258\r\n{chunk}\r\n0\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = vec![0u8; 12];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 413");
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn slow_clients_and_too_many_connections() {
    let one = instance("one").await;
    let running = proxy(HttpProxy::with_limits(Limits {
        max_connections: 1,
        header_timeout: Duration::from_millis(300),
        ..Limits::default()
    }))
    .await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one]))
        .await
        .unwrap();

    // A client that never finishes its headers is cut off.
    let mut slow = TcpStream::connect(running.addr).await.unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: shop")
        .await
        .unwrap();
    // Meanwhile, the only slot is taken: a second client waits.
    let waiting = tokio::spawn(async move {
        let started = std::time::Instant::now();
        let (status, _, _) = get(running.addr, "shop.example.com", "/").await;
        (status, started.elapsed())
    });
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(3), slow.read_to_end(&mut rest)).await;
    assert!(read.is_ok(), "the slow client was cut off");
    let (status, waited) = waiting.await.unwrap();
    assert_eq!(status, 200);
    assert!(
        waited >= Duration::from_millis(200),
        "it waited for the slot: {waited:?}"
    );
    running.stop.send_replace(true);
    running.served.await.unwrap();
}

mod https {
    use hostrix_ssl::{Issuer as _, LocalIssuer, Resolver};
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, ServerName};

    use super::*;

    struct Secure {
        running: Running,
        connector: tokio_rustls::TlsConnector,
        h1: tokio_rustls::TlsConnector,
    }

    async fn secure() -> Secure {
        let authority = LocalIssuer::new().unwrap();
        let resolver = Resolver::default();
        let issued = authority
            .issue("shop.example.com", &hostrix_ssl::Challenges::default())
            .await
            .unwrap();
        resolver.set("shop.example.com", &issued).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let proxy = HttpProxy::with_limits(Limits {
            max_body: 4000,
            ..Limits::default()
        });
        let served = tokio::spawn(proxy.clone().serve_tls(
            listener,
            resolver.server_config().unwrap(),
            stopped,
            Duration::from_secs(2),
        ));

        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(authority.root_pem().as_bytes()).unwrap())
            .unwrap();
        let client = |alpn: &[&[u8]]| {
            let mut config = rustls::ClientConfig::builder_with_provider(hostrix_ssl::provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots.clone())
                .with_no_client_auth();
            config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
            tokio_rustls::TlsConnector::from(Arc::new(config))
        };
        Secure {
            running: Running {
                addr,
                proxy,
                stop,
                served,
            },
            connector: client(&[b"h2", b"http/1.1"]),
            h1: client(&[b"http/1.1"]),
        }
    }

    #[tokio::test]
    async fn who_asks_for_the_name_aside_is_given_away_and_visitors_are_not() {
        let app = instance("app").await;
        let s = secure().await;
        let p = &s.running.proxy;
        p.set_route(route("shop.example.com", &[app]))
            .await
            .unwrap();
        let (given, mut taken) = tokio::sync::mpsc::unbounded_channel();
        p.set_aside("control.example.internal", move |hello, address| {
            let name = hello.client_hello().server_name().map(str::to_owned);
            let _ = given.send((name, address));
        });

        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let from = tcp.local_addr().unwrap();
        let name = ServerName::try_from("control.example.internal").unwrap();
        assert!(s.h1.connect(name, tcp).await.is_err(), "nobody goes on");
        let who = taken.recv().await.unwrap();
        assert_eq!(who, (Some("control.example.internal".to_owned()), from));

        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let name = ServerName::try_from("shop.example.com").unwrap();
        let tls = s.h1.connect(name, tcp).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(connection);
        let request = Request::builder()
            .header(header::HOST, "shop.example.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.headers()["x-instance"], "app");
        assert!(taken.try_recv().is_err());
    }

    #[tokio::test]
    async fn hostrix_itself_is_reached_in_https_only_and_no_application_takes_its_place() {
        let (api, app) = (instance("api").await, instance("app").await);
        let s = secure().await;
        let p = &s.running.proxy;
        p.publish_home("Shop.example.com", api, "the-proof")
            .unwrap();
        assert!(p.publish_home("shop.example.com", api, "a\nb").is_err());
        // An application routed there: never answers for HOSTRIX.
        p.set_route(route("shop.example.com", &[app]))
            .await
            .unwrap();

        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let name = ServerName::try_from("shop.example.com").unwrap();
        let tls = s.h1.connect(name, tcp).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(connection);
        let request = Request::builder()
            .uri("/headers")
            .header(header::HOST, "shop.example.com")
            // What a client says of itself does not count.
            .header("x-forwarded-for", "203.0.113.9")
            .header("x-hostrix-proxy", "a-guess")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.headers()["x-instance"], "api");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("for=127.0.0.1 proto=https"), "{body}");
        assert!(body.contains("proof=the-proof"), "{body}");
        // The files of a project weigh more than a page; the rest does not.
        for (path, status) in [("/v1/files/shop", 200), ("/v1/apps", 413)] {
            let request = Request::post(path)
                .header(header::HOST, "shop.example.com")
                .body(Full::new(Bytes::from(vec![7; 5000])))
                .unwrap();
            let response = sender.send_request(request).await.unwrap();
            assert_eq!(response.status(), status, "{path}");
        }
        // No application's: neither listed nor counted.
        assert_eq!(p.routes().await.unwrap().len(), 1);
        assert!(p.traffic().await.unwrap().unwrap().is_empty());
        s.running.stop.send_replace(true);
        s.running.served.await.unwrap();

        // In HTTP: nothing before the certificate, then the way to HTTPS.
        let certificates = Resolver::default();
        let plain = proxy(HttpProxy::new().with_certificates(certificates.clone())).await;
        plain
            .proxy
            .publish_home("shop.example.com", api, "the-proof")
            .unwrap();
        let (status, headers, body) = get(plain.addr, "shop.example.com", "/v1/info").await;
        assert_eq!(status, 503, "{body}");
        assert!(!headers.contains_key("x-instance"));
        let issued = LocalIssuer::new()
            .unwrap()
            .issue("shop.example.com", &hostrix_ssl::Challenges::default())
            .await
            .unwrap();
        certificates.set("shop.example.com", &issued).unwrap();
        let (status, headers, _) = get(plain.addr, "shop.example.com:80", "/v1/info?a=1").await;
        assert_eq!(status, 308);
        assert_eq!(headers["location"], "https://shop.example.com/v1/info?a=1");
        // The others are as they were, without the proof.
        plain
            .proxy
            .set_route(route("app.example.com", &[app]))
            .await
            .unwrap();
        let (_, headers, body) = get(plain.addr, "app.example.com", "/headers").await;
        assert_eq!(headers["x-instance"], "app");
        assert!(!body.contains("proof"), "{body}");
        plain.stop.send_replace(true);
        plain.served.await.unwrap();
    }

    #[tokio::test]
    async fn the_objects_are_beside_hostrix_and_as_large_as_they_come() {
        let (api, objects) = (instance("api").await, instance("objects").await);
        let s = secure().await;
        let p = &s.running.proxy;
        p.reload(Limits {
            max_body: 1000,
            ..Limits::default()
        });
        p.publish_home("hostrix.example.com", api, "the-proof")
            .unwrap();
        p.publish_objects("shop.example.com", objects);
        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let name = ServerName::try_from("shop.example.com").unwrap();
        let tls = s.h1.connect(name, tcp).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(connection);
        for (host, instance, status) in [
            ("shop.example.com", Some("objects"), 200),
            ("hostrix.example.com", None, 413),
        ] {
            let request = Request::post("/headers")
                .header(header::HOST, host)
                .body(Full::new(Bytes::from(vec![0; 5000])))
                .unwrap();
            let response = sender.send_request(request).await.unwrap();
            assert_eq!(response.status(), status, "{host}");
            let from = response.headers().get("x-instance");
            assert_eq!(from.and_then(|v| v.to_str().ok()), instance);
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert!(!String::from_utf8_lossy(&body).contains("the-proof"));
        }
        s.running.stop.send_replace(true);
        s.running.served.await.unwrap();
    }

    #[tokio::test]
    async fn https_by_sni_over_http2_and_http1() {
        let one = instance("one").await;
        let s = secure().await;
        let mut route = route("shop.example.com", &[one]);
        route.force_https = true;
        s.running.proxy.set_route(route).await.unwrap();

        // HTTP/2, chosen by ALPN.
        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let name = ServerName::try_from("shop.example.com").unwrap();
        let tls = s.connector.connect(name.clone(), tcp).await.unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        let (mut sender, connection) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
                .await
                .unwrap();
        tokio::spawn(connection);
        let request = Request::builder()
            .uri("https://shop.example.com/headers")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.status(), 200, "no redirect over HTTPS");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains("proto=https host=shop.example.com"), "{body}");

        // HTTP/1.1, for a client that offers only that.
        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let tls = s.h1.connect(name, tcp).await.unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(connection);
        let request = Request::builder()
            .uri("/")
            .header(header::HOST, "shop.example.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.status(), 200);

        // A name with no certificate: no handshake.
        let tcp = TcpStream::connect(s.running.addr).await.unwrap();
        let other = ServerName::try_from("other.example.com").unwrap();
        assert!(s.connector.connect(other, tcp).await.is_err());

        s.running.stop.send_replace(true);
        s.running.served.await.unwrap();
    }

    #[tokio::test]
    async fn acme_challenges_are_answered_on_http() {
        let challenges = hostrix_ssl::Challenges::default();
        let running = proxy(HttpProxy::new().with_challenges(challenges.clone())).await;
        challenges.put("tok123", "tok123.thumb");
        // Answered even for a domain not routed yet.
        let (status, _, body) = get(
            running.addr,
            "new.example.com",
            "/.well-known/acme-challenge/tok123",
        )
        .await;
        assert_eq!((status, body.as_str()), (200, "tok123.thumb"));
        let (status, _, _) = get(
            running.addr,
            "new.example.com",
            "/.well-known/acme-challenge/other",
        )
        .await;
        assert_eq!(status, 404);
        running.stop.send_replace(true);
        running.served.await.unwrap();
    }
}

/// A load: clients many at once, each sending request after request; and
/// more of them than the proxy takes at once. Every request answered, by
/// both instances in turn, none slow.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn under_load_every_request_is_answered() {
    let one = instance("one").await;
    let two = instance("two").await;
    let running = proxy(HttpProxy::with_limits(Limits {
        // Fewer than the clients: the others wait their turn, none refused.
        max_connections: 48,
        ..Limits::default()
    }))
    .await;
    running
        .proxy
        .set_route(route("shop.example.com", &[one, two]))
        .await
        .unwrap();

    const CLIENTS: usize = 64;
    const EACH: usize = 60;
    let started = std::time::Instant::now();
    let clients: Vec<_> = (0..CLIENTS)
        .map(|client| {
            let addr = running.addr;
            tokio::spawn(async move {
                let mut latencies = Vec::with_capacity(EACH);
                let mut by = [0usize; 2];
                for n in 0..EACH {
                    let sent = std::time::Instant::now();
                    let (status, headers, body) =
                        get(addr, "shop.example.com", &format!("/item/{client}/{n}")).await;
                    latencies.push(sent.elapsed());
                    assert_eq!(status, 200, "{body}");
                    assert!(
                        body.ends_with(&format!("/item/{client}/{n} hop=false")),
                        "{body}"
                    );
                    match headers["x-instance"].to_str().unwrap() {
                        "one" => by[0] += 1,
                        _ => by[1] += 1,
                    }
                }
                (latencies, by)
            })
        })
        .collect();
    let mut latencies = Vec::new();
    let mut by = [0usize; 2];
    for client in clients {
        let (some, counts) = client.await.unwrap();
        latencies.extend(some);
        by[0] += counts[0];
        by[1] += counts[1];
    }
    let elapsed = started.elapsed();
    latencies.sort();
    let p99 = latencies[latencies.len() * 99 / 100];
    let total = CLIENTS * EACH;
    assert_eq!(latencies.len(), total);
    // Both instances took their share.
    assert!(by[0] > total / 3 && by[1] > total / 3, "{by:?}");
    // Bounds loose enough for a busy machine, tight enough to catch a stall.
    assert!(p99 < Duration::from_secs(2), "p99 {p99:?}");
    let rate = total as f64 / elapsed.as_secs_f64();
    assert!(rate > 200.0, "{rate:.0} requests a second");
    eprintln!("{total} requests in {elapsed:?}: {rate:.0}/s, p99 {p99:?}");

    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[test]
fn several_routes_change_together_or_not_at_all() {
    let routes = Routes::default();
    let blue: SocketAddr = "127.0.0.1:41001".parse().unwrap();
    let green: SocketAddr = "127.0.0.1:41002".parse().unwrap();
    routes
        .set_all(vec![
            route("shop.example.com", &[blue]),
            route("www.shop.example.com", &[blue]),
        ])
        .unwrap();
    // One wrong: nothing moves.
    let mut wrong = route("www.shop.example.com", &[green]);
    wrong.upstreams.push("nowhere".into());
    assert!(
        routes
            .set_all(vec![route("shop.example.com", &[green]), wrong])
            .is_err()
    );
    assert!(
        routes
            .all()
            .iter()
            .all(|r| r.upstreams == vec![blue.to_string()])
    );
    // All right: both move in one change.
    routes
        .set_all(vec![
            route("shop.example.com", &[green]),
            route("www.shop.example.com", &[green]),
        ])
        .unwrap();
    assert!(
        routes
            .all()
            .iter()
            .all(|r| r.upstreams == vec![green.to_string()])
    );
}

fn first_choices(
    routes: &Routes,
    host: &str,
    path: &str,
    n: usize,
) -> std::collections::BTreeMap<String, usize> {
    let entry = routes.find(host).unwrap();
    let mut seen = std::collections::BTreeMap::new();
    for _ in 0..n {
        let first = entry.order_for(path, None).remove(0);
        *seen.entry(first).or_default() += 1;
    }
    seen
}

#[test]
fn weights_share_the_traffic_and_zero_takes_none() {
    let routes = Routes::default();
    let mut weighted = route(
        "shop.example.com",
        &[
            "127.0.0.1:41001".parse().unwrap(),
            "127.0.0.1:41002".parse().unwrap(),
            "127.0.0.1:41003".parse().unwrap(),
        ],
    );
    weighted.weights = vec![90, 10, 0];
    routes.set(weighted).unwrap();
    let seen = first_choices(&routes, "shop.example.com", "/", 1000);
    assert_eq!(seen.get("127.0.0.1:41001"), Some(&900));
    assert_eq!(seen.get("127.0.0.1:41002"), Some(&100));
    assert_eq!(seen.get("127.0.0.1:41003"), None, "weight 0: no traffic");
    // A retry still has somewhere to go, the weight-0 upstream excepted.
    let order = routes
        .find("shop.example.com")
        .unwrap()
        .order_for("/", None);
    assert_eq!(order.len(), 2);
}

#[test]
fn a_path_goes_where_its_longest_prefix_says() {
    let routes = Routes::default();
    let mut shop = route("shop.example.com", &["127.0.0.1:41001".parse().unwrap()]);
    shop.paths = vec![
        PathRoute {
            prefix: "/api".into(),
            app: AppId::new(),
            upstreams: vec!["127.0.0.1:42001".into()],
        },
        PathRoute {
            prefix: "/api/admin/".into(),
            app: AppId::new(),
            upstreams: vec!["127.0.0.1:43001".into()],
        },
    ];
    routes.set(shop).unwrap();
    let entry = routes.find("shop.example.com").unwrap();
    let first = |path: &str| entry.order_for(path, None).remove(0);
    assert_eq!(first("/api"), "127.0.0.1:42001");
    assert_eq!(first("/api/orders/7"), "127.0.0.1:42001");
    assert_eq!(first("/api/admin/users"), "127.0.0.1:43001");
    assert_eq!(first("/apis"), "127.0.0.1:41001", "not under /api");
    assert_eq!(first("/"), "127.0.0.1:41001");
    let mut wrong = route("shop.example.com", &[]);
    wrong.paths = vec![PathRoute {
        prefix: "api".into(),
        app: AppId::new(),
        upstreams: vec![],
    }];
    assert!(routes.set(wrong).is_err());
}

#[test]
fn the_least_busy_upstream_comes_first() {
    let routes = Routes::default();
    let mut least = route(
        "shop.example.com",
        &[
            "127.0.0.1:41001".parse().unwrap(),
            "127.0.0.1:41002".parse().unwrap(),
        ],
    );
    least.balance = Balance::LeastConnections;
    routes.set(least).unwrap();
    let entry = routes.find("shop.example.com").unwrap();
    let busy = [
        entry.track("127.0.0.1:41001").unwrap(),
        entry.track("127.0.0.1:41001").unwrap(),
    ];
    for _ in 0..5 {
        assert_eq!(entry.order_for("/", None)[0], "127.0.0.1:41002");
    }
    assert_eq!(entry.under_way("127.0.0.1:41001"), 2);
    drop(busy);
    assert_eq!(entry.under_way("127.0.0.1:41001"), 0);
    let seen = first_choices(&routes, "shop.example.com", "/", 10);
    assert_eq!(seen.len(), 2, "equal again: each in turn");
}

#[tokio::test]
async fn a_sticky_route_keeps_each_client_on_its_instance() {
    let a = instance("a").await;
    let b = instance("b").await;
    let running = proxy(HttpProxy::new()).await;
    let mut sticky = route("shop.example.com", &[a, b]);
    sticky.sticky = true;
    running.proxy.set_route(sticky).await.unwrap();

    let (status, headers, _) = get(running.addr, "shop.example.com", "/").await;
    assert_eq!(status, 200);
    let first = headers["x-instance"].to_str().unwrap().to_owned();
    let set = headers[header::SET_COOKIE].to_str().unwrap().to_owned();
    assert!(
        set.starts_with("hostrix_affinity=") && set.contains("HttpOnly"),
        "{set}"
    );
    assert!(!set.contains("127.0.0.1"), "the address is not given away");
    let pair = set.split(';').next().unwrap().to_owned();
    for _ in 0..6 {
        let (_, headers, _) = send(
            running.addr,
            "shop.example.com",
            "/",
            Bytes::new(),
            &[("cookie", &pair)],
        )
        .await;
        assert_eq!(headers["x-instance"], first.as_str());
        assert!(
            !headers.contains_key(header::SET_COOKIE),
            "kept: nothing to set"
        );
    }
    // Without the cookie, the turns go on.
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..4 {
        let (_, headers, _) = get(running.addr, "shop.example.com", "/").await;
        seen.insert(headers["x-instance"].to_str().unwrap().to_owned());
    }
    assert_eq!(seen.len(), 2);
    // An instance gone: the client moves, with a new cookie.
    let gone = if first == "a" { a } else { b };
    let left = if first == "a" { b } else { a };
    let mut moved = route("shop.example.com", &[left]);
    moved.sticky = true;
    running.proxy.set_route(moved).await.unwrap();
    let (_, headers, _) = send(
        running.addr,
        "shop.example.com",
        "/",
        Bytes::new(),
        &[("cookie", &pair)],
    )
    .await;
    assert_ne!(headers["x-instance"], first.as_str());
    assert!(headers.contains_key(header::SET_COOKIE));
    let _ = gone;
}

#[tokio::test]
async fn paths_reach_other_instances_through_the_proxy() {
    let site = instance("site").await;
    let api = instance("api").await;
    let running = proxy(HttpProxy::new()).await;
    let mut shop = route("shop.example.com", &[site]);
    shop.paths = vec![PathRoute {
        prefix: "/api".into(),
        app: AppId::new(),
        upstreams: vec![api.to_string()],
    }];
    running.proxy.set_route(shop).await.unwrap();
    let (_, headers, _) = get(running.addr, "shop.example.com", "/api/orders?page=2").await;
    assert_eq!(headers["x-instance"], "api");
    let (_, headers, _) = get(running.addr, "shop.example.com", "/apis").await;
    assert_eq!(headers["x-instance"], "site");
}

#[test]
fn a_heavy_instance_does_not_take_long_runs_of_requests() {
    let routes = Routes::default();
    let mut weighted = route(
        "shop.example.com",
        &[
            "127.0.0.1:41001".parse().unwrap(),
            "127.0.0.1:41002".parse().unwrap(),
            "127.0.0.1:41003".parse().unwrap(),
        ],
    );
    weighted.weights = vec![45, 45, 10];
    routes.set(weighted).unwrap();
    let entry = routes.find("shop.example.com").unwrap();
    let (mut run, mut longest, mut last) = (0, 0, String::new());
    for _ in 0..1000 {
        let first = entry.order_for("/", None).remove(0);
        run = if first == last { run + 1 } else { 1 };
        longest = longest.max(run);
        last = first;
    }
    assert!(longest <= 3, "{longest} in a row");
}

fn change(routes: Vec<Route>) -> RouteChange {
    RouteChange {
        set: routes,
        remove: Vec::new(),
    }
}

#[tokio::test]
async fn a_change_is_checked_whole_and_nothing_moves_when_it_is_wrong() {
    let up = instance("up").await;
    let down = nothing().await;
    let running = proxy(HttpProxy::new()).await;
    let p = &running.proxy;
    p.apply(change(vec![route("shop.example.com", &[up])]))
        .await
        .unwrap();
    let before = p.routes().await.unwrap();

    // Its words: every mistake is said.
    let mut weights = route("a.example.com", &[up]);
    weights.weights = vec![1, 2];
    let mut nowhere = route("b.example.com", &[up]);
    nowhere.upstreams = vec!["127.0.0.1:0".into()];
    let error = p
        .apply(change(vec![
            weights,
            nowhere,
            route("not a domain", &[up]),
            route("shop.example.com", &[up]),
            route("SHOP.example.com", &[up]),
        ]))
        .await
        .unwrap_err()
        .to_string();
    for said in [
        "2 weights for 1 instances",
        "`127.0.0.1:0` is not an address",
        "`not a domain` is not a domain name",
        "`shop.example.com` is there twice",
    ] {
        assert!(error.contains(said), "{said}: {error}");
    }

    // Its destinations: one that answers is enough, none is not.
    p.apply(change(vec![route("half.example.com", &[down, up])]))
        .await
        .unwrap();
    p.apply(RouteChange {
        set: Vec::new(),
        remove: vec!["half.example.com".into()],
    })
    .await
    .unwrap();
    let mut heavy = route("shop.example.com", &[up, down]);
    heavy.weights = vec![0, 1];
    let mut path = route("shop.example.com", &[up]);
    path.paths = vec![PathRoute {
        prefix: "/api".into(),
        app: AppId::new(),
        upstreams: vec![down.to_string()],
    }];
    for (wrong, said) in [
        (route("shop.example.com", &[down]), "nothing answers for"),
        (heavy, "nothing answers for"),
        (path, "shop.example.com/api"),
        (route("shop.example.com", &[]), "has no destination"),
        // Itself: a request would go round for ever.
        (
            route("shop.example.com", &[running.addr]),
            "nothing answers",
        ),
    ] {
        let good = route("new.example.com", &[up]);
        let error = p
            .apply(change(vec![good, wrong]))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(said), "{said}: {error}");
        assert_eq!(p.routes().await.unwrap(), before, "nothing moved: {said}");
    }
}

#[tokio::test]
async fn what_was_there_before_comes_back_whole() {
    let one = instance("one").await;
    let two = instance("two").await;
    let p = HttpProxy::new();
    p.apply(change(vec![
        route("shop.example.com", &[one]),
        route("old.example.com", &[one]),
    ]))
    .await
    .unwrap();
    let before = p.routes().await.unwrap();
    let undo = p
        .apply(RouteChange {
            set: vec![
                route("shop.example.com", &[two]),
                route("new.example.com", &[two]),
            ],
            remove: vec!["old.example.com".into()],
        })
        .await
        .unwrap();
    let now: Vec<String> = p
        .routes()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.domain)
        .collect();
    assert_eq!(now, ["new.example.com", "shop.example.com"]);
    p.restore(undo).await.unwrap();
    assert_eq!(p.routes().await.unwrap(), before);
}

#[tokio::test]
async fn https_is_forced_only_with_a_certificate_to_serve() {
    let up = instance("up").await;
    let certificates = hostrix_ssl::Resolver::default();
    let p = HttpProxy::new().with_certificates(certificates.clone());
    let mut secure = route("shop.example.com", &[up]);
    secure.force_https = true;
    let error = p
        .apply(change(vec![secure.clone()]))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no certificate to serve shop.example.com"),
        "{error}"
    );
    assert!(p.set_route(secure.clone()).await.is_err());
    assert!(!p.serves_https("shop.example.com").await);
    p.apply(change(vec![route("shop.example.com", &[up])]))
        .await
        .unwrap();
    assert!(!p.secure("shop.example.com"), "still none");

    let issuer = hostrix_ssl::LocalIssuer::new().unwrap();
    let issued = hostrix_ssl::Issuer::issue(
        &issuer,
        "shop.example.com",
        &hostrix_ssl::Challenges::default(),
    )
    .await
    .unwrap();
    certificates.set("shop.example.com", &issued).unwrap();
    assert!(p.secure("shop.example.com"));
    assert!(p.routes().await.unwrap()[0].force_https);
    assert!(!p.secure("shop.example.com"), "once");
    p.apply(change(vec![secure])).await.unwrap();
}

#[tokio::test]
async fn an_instance_that_speaks_an_old_http_does_not_close_the_client() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let old = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = [0u8; 1024];
            if stream.read(&mut asked).await.unwrap_or(0) > 0 {
                stream
                    .write_all(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nold")
                    .await
                    .unwrap();
            }
        }
    });
    let running = proxy(HttpProxy::new()).await;
    running
        .proxy
        .set_route(route("shop.example.com", &[old]))
        .await
        .unwrap();
    let stream = TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    // Twice over the same connection.
    for _ in 0..2 {
        sender.ready().await.unwrap();
        let request = Request::builder()
            .uri("/")
            .header(header::HOST, "shop.example.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.version(), http::Version::HTTP_11);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, "old");
    }
}

/// What the proxy counted for `app`, once `settled` says so.
async fn counted(
    proxy: &HttpProxy,
    app: AppId,
    settled: impl Fn(&AppTraffic) -> bool,
) -> AppTraffic {
    let mut last = AppTraffic::default();
    for _ in 0..200 {
        last = proxy
            .traffic()
            .await
            .unwrap()
            .unwrap()
            .get(&app)
            .copied()
            .unwrap_or_default();
        if settled(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never settled: {last:?}");
}

#[tokio::test]
async fn a_request_waits_for_its_application_while_hostrix_starts() {
    let site = instance("site").await;
    let running = proxy(HttpProxy::with_limits(Limits::default())).await;
    let (p, addr) = (&running.proxy, running.addr);
    p.starting();
    let early = tokio::spawn(async move { get(addr, "shop.example.com", "/").await.0 });
    let unknown = tokio::spawn(async move { get(addr, "nowhere.example.com", "/").await.0 });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!early.is_finished(), "it waits");
    p.set_route(route("shop.example.com", &[site]))
        .await
        .unwrap();
    assert_eq!(early.await.unwrap(), 200);
    // Nothing there: known once all of them are back.
    assert!(!unknown.is_finished());
    p.started();
    assert_eq!(unknown.await.unwrap(), 404);
}

#[tokio::test]
async fn requests_are_counted_for_their_application() {
    let site = instance("site").await;
    let api = instance("api").await;
    let running = proxy(HttpProxy::with_limits(Limits {
        upstream_timeout: Duration::from_millis(300),
        ..Limits::default()
    }))
    .await;
    let p = &running.proxy;
    let mut shop = route("shop.example.com", &[site]);
    let (shop_app, api_app) = (shop.app, AppId::new());
    shop.paths = vec![PathRoute {
        prefix: "/api".into(),
        app: api_app,
        upstreams: vec![api.to_string()],
    }];
    p.set_route(shop).await.unwrap();
    let dead = route("dead.example.com", &[nothing().await]);
    let dead_app = dead.app;
    p.set_route(dead).await.unwrap();
    let empty = route("empty.example.com", &[]);
    let empty_app = empty.app;
    p.set_route(empty).await.unwrap();
    assert!(p.traffic().await.unwrap().unwrap().is_empty());

    // Answered by the instance, whatever it answered; not answered in time.
    for (path, status) in [
        ("/", 200),
        ("/missing", 404),
        ("/broken", 500),
        ("/slow", 504),
    ] {
        assert_eq!(get(running.addr, "shop.example.com", path).await.0, status);
    }
    // A path served by another application is counted for that one.
    assert_eq!(
        get(running.addr, "shop.example.com", "/api/orders").await.0,
        200
    );
    // Nobody to answer.
    assert_eq!(get(running.addr, "dead.example.com", "/").await.0, 502);
    assert_eq!(get(running.addr, "empty.example.com", "/").await.0, 503);
    // No application there: counted for none.
    assert_eq!(get(running.addr, "nowhere.example.com", "/").await.0, 404);

    let done = |t: &AppTraffic| t.under_way == 0;
    let shop = counted(p, shop_app, done).await;
    assert_eq!(shop.requests, 4);
    assert_eq!(shop.by_class, [0, 1, 0, 1, 2]);
    assert_eq!(shop.errors(), 2);
    assert_eq!(shop.unanswered, 1, "the 500 was the instance's own answer");
    assert_eq!(shop.buckets.iter().sum::<u64>(), 4);
    assert_eq!(shop.availability_percent(), Some(50.0));
    // Three answered at once, one after the 300 ms it was given.
    assert!(shop.percentile_ms(50).unwrap() <= 100, "{shop:?}");
    assert!(
        (300..=1000).contains(&shop.percentile_ms(100).unwrap()),
        "{shop:?}"
    );
    let api = counted(p, api_app, done).await;
    assert_eq!((api.requests, api.by_class), (1, [0, 1, 0, 0, 0]));
    assert_eq!(api.availability_percent(), Some(100.0));
    for app in [dead_app, empty_app] {
        let nobody = counted(p, app, done).await;
        assert_eq!(
            (nobody.requests, nobody.errors(), nobody.unanswered),
            (1, 1, 1)
        );
        assert_eq!(nobody.availability_percent(), Some(0.0));
    }
    assert_eq!(p.traffic().await.unwrap().unwrap().len(), 4);

    // Under way while it is being answered.
    let addr = running.addr;
    let slow = tokio::spawn(async move { get(addr, "shop.example.com", "/slow").await.0 });
    assert_eq!(counted(p, shop_app, |t| t.under_way == 1).await.requests, 4);
    assert_eq!(slow.await.unwrap(), 504);
    assert_eq!(counted(p, shop_app, done).await.requests, 5);

    // An upgraded connection is open until one side closes.
    let mut stream = TcpStream::connect(running.addr).await.unwrap();
    stream
        .write_all(
            b"GET /ws HTTP/1.1\r\nHost: shop.example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        )
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).await.unwrap();
        head.push(byte[0]);
    }
    let open = counted(p, shop_app, |t| t.upgraded == 1 && t.under_way == 0).await;
    assert_eq!((open.requests, open.by_class[0]), (6, 1));
    // What goes through it counts, in bytes, like any body.
    stream.write_all(b"hi").await.unwrap();
    let mut echo = [0u8; 7];
    stream.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"echo:hi");
    drop(stream);
    let closed = counted(p, shop_app, |t| t.upgraded == 0).await;
    let went = closed.since(&open);
    assert_eq!((went.received, went.sent), (2, 7));

    let sent = Bytes::from(vec![b'x'; 3 << 20]);
    let (_, _, answer) = send(running.addr, "shop.example.com", "/", sent, &[]).await;
    let after = counted(p, shop_app, |t| t.requests == 7 && t.under_way == 0).await;
    let went = after.since(&closed);
    assert_eq!((went.received, went.sent), (3 << 20, answer.len() as u64));

    // An application that has no route any more is forgotten.
    p.remove_route("dead.example.com").await.unwrap();
    let left = p.traffic().await.unwrap().unwrap();
    assert!(!left.contains_key(&dead_app));
    assert!(left.contains_key(&shop_app) && left.contains_key(&api_app));

    running.stop.send_replace(true);
    running.served.await.unwrap();
}

/// Keeps the spans it is given.
#[derive(Debug, Default)]
struct Kept(std::sync::Mutex<Vec<hostrix_contracts::trace::Span>>);

impl hostrix_contracts::trace::SpanSink for Kept {
    fn record(&self, span: hostrix_contracts::trace::Span) {
        self.0.lock().unwrap().push(span);
    }
}

#[tokio::test]
async fn a_request_is_followed_through_the_proxy() {
    use hostrix_contracts::trace::TraceContext;

    let one = instance("one").await;
    let kept = Arc::new(Kept::default());
    let running = proxy(HttpProxy::new().with_spans(kept.clone())).await;
    let shop = route("shop.example.com", &[one]);
    let app = shop.app;
    running.proxy.set_route(shop).await.unwrap();
    let spans = || kept.0.lock().unwrap().clone();
    let read = |body: &str| {
        let (parent, state) = body
            .strip_prefix("parent=")
            .unwrap()
            .split_once(" state=")
            .unwrap();
        (TraceContext::parse(parent).unwrap(), state.to_owned())
    };

    // No trace: one starts here, recorded, and the application is told.
    let (status, headers, body) =
        get(running.addr, "shop.example.com", "/trace?token=hidden").await;
    assert_eq!(status, 200);
    let (given, state) = read(&body);
    assert!(given.sampled);
    assert_eq!(state, "-", "no state");
    let answered = TraceContext::parse(headers["traceresponse"].to_str().unwrap()).unwrap();
    assert_eq!(answered, given, "the answer says its trace");
    let all = spans();
    assert_eq!(all.len(), 1);
    let span = &all[0];
    assert_eq!(
        (&span.trace_id, &span.span_id, &span.parent_span_id),
        (&given.trace_id, &given.span_id, &None)
    );
    assert_eq!((span.app, span.method.as_str()), (app, "GET"));
    assert_eq!(
        (span.host.as_str(), span.path.as_str(), span.status),
        ("shop.example.com", "/trace", 200),
        "what follows `?` is not kept"
    );
    assert!(!span.unanswered);
    assert_eq!(span.upstream.as_deref(), Some(one.to_string().as_str()));
    assert_eq!(
        span.request_id.as_deref(),
        headers["x-request-id"].to_str().ok()
    );
    assert!(span.took_micros > 0);

    // A trace it came with goes on: same trace, the proxy between the two.
    let theirs = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let (_, headers, body) = send(
        running.addr,
        "shop.example.com",
        "/trace",
        Bytes::new(),
        &[("traceparent", theirs), ("tracestate", "vendor=1")],
    )
    .await;
    let (given, state) = read(&body);
    assert_eq!(given.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_ne!(given.span_id, "00f067aa0ba902b7");
    assert_eq!(state, "vendor=1");
    assert!(
        headers["traceresponse"]
            .to_str()
            .unwrap()
            .starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-")
    );
    let span = spans().pop().unwrap();
    assert_eq!(span.span_id, given.span_id);
    assert_eq!(span.parent_span_id.as_deref(), Some("00f067aa0ba902b7"));

    // One that says it is not recorded is passed on, and not recorded.
    let quiet = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";
    let (_, _, body) = send(
        running.addr,
        "shop.example.com",
        "/trace",
        Bytes::new(),
        &[("traceparent", quiet)],
    )
    .await;
    let (given, _) = read(&body);
    assert_eq!(given.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert!(!given.sampled);
    assert_eq!(spans().len(), 2);

    // What is not a trace starts one, and its state does not follow.
    let (_, _, body) = send(
        running.addr,
        "shop.example.com",
        "/trace",
        Bytes::new(),
        &[("traceparent", "nonsense"), ("tracestate", "vendor=1")],
    )
    .await;
    let (given, state) = read(&body);
    assert_ne!(given.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(state, "-", "no state");
    assert_eq!(spans().len(), 3);

    // An error and an instance that does not answer are recorded as such.
    get(running.addr, "shop.example.com", "/broken").await;
    let span = spans().pop().unwrap();
    assert_eq!((span.status, span.unanswered), (500, false));
    let gone = route("gone.example.com", &["127.0.0.1:1".parse().unwrap()]);
    running.proxy.set_route(gone).await.unwrap();
    let (status, headers, _) = get(running.addr, "gone.example.com", "/").await;
    assert_eq!(status, 502);
    assert!(headers.contains_key("traceresponse"));
    let span = spans().pop().unwrap();
    assert_eq!((span.status, span.unanswered), (502, true));
    assert_eq!(span.upstream, None);
    // Nothing of what is not an application's.
    get(running.addr, "nowhere.example.com", "/").await;
    assert_eq!(spans().len(), 5);

    // Told not to believe the traces that come in: each request its own.
    running.proxy.set_tracing(Tracing {
        sample_percent: 100,
        continue_incoming: false,
    });
    let (_, _, body) = send(
        running.addr,
        "shop.example.com",
        "/trace",
        Bytes::new(),
        &[("traceparent", theirs), ("tracestate", "vendor=1")],
    )
    .await;
    let (given, state) = read(&body);
    assert_ne!(given.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(state, "-", "no state");
    assert_eq!(spans().pop().unwrap().parent_span_id, None);

    // Recording none: the trace is still passed on, said not recorded.
    running.proxy.set_tracing(Tracing {
        sample_percent: 0,
        continue_incoming: true,
    });
    let before = spans().len();
    let (_, headers, body) = get(running.addr, "shop.example.com", "/trace").await;
    let (given, _) = read(&body);
    assert!(!given.sampled);
    assert!(headers["traceresponse"].to_str().unwrap().ends_with("-00"));
    assert_eq!(spans().len(), before);
    // One that came recorded still is: who started it decided.
    send(
        running.addr,
        "shop.example.com",
        "/trace",
        Bytes::new(),
        &[("traceparent", theirs)],
    )
    .await;
    assert_eq!(spans().len(), before + 1);

    running.stop.send_replace(true);
    running.served.await.unwrap();
}

#[tokio::test]
async fn a_route_leads_nowhere_only_while_its_application_sleeps() {
    let running = proxy(HttpProxy::new()).await;
    let p = &running.proxy;
    let sleeper = route("asleep.example.com", &[]);
    p.activity().fall_asleep(sleeper.app, Duration::ZERO);
    p.apply(change(vec![sleeper.clone()])).await.unwrap();
    p.activity().awake(sleeper.app);
    let error = p
        .apply(change(vec![sleeper]))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("has no destination"), "{error}");
}
