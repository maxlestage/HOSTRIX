//! What is done before the instances: the cache, the purges, the limits,
//! the fastest instance, the edges.

use std::sync::atomic::AtomicUsize;

use hostrix_contracts::edge::{CacheRule, EdgePolicy, RateLimit};

use super::*;

type Told = (u16, Vec<(&'static str, String)>, String);

/// An application that answers what `answer` says of a path and the headers
/// asked, and counts the requests it had.
async fn application(
    answer: impl Fn(&str, &HeaderMap) -> Told + Clone + Send + Sync + 'static,
) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (answer, count) = (answer.clone(), Arc::clone(&count));
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |request: Request<Incoming>| {
                    let (answer, count) = (answer.clone(), Arc::clone(&count));
                    async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        let path = request.uri().to_string();
                        if path.starts_with("/slow") {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                        }
                        let (status, headers, body) = answer(&path, request.headers());
                        let mut response = Response::builder().status(status);
                        for (name, value) in headers {
                            response = response.header(name, value);
                        }
                        Ok::<_, Infallible>(response.body(Full::new(Bytes::from(body))).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (addr, asked)
}

fn caching() -> EdgePolicy {
    EdgePolicy {
        cache: true,
        ..EdgePolicy::default()
    }
}

fn rule(path: &str, seconds: u32, stale_seconds: u32) -> CacheRule {
    CacheRule {
        path: path.into(),
        seconds,
        stale_seconds,
    }
}

/// A proxy whose shop.example.com is at `upstreams`, with `policy`.
async fn shop(policy: EdgePolicy, upstreams: &[SocketAddr]) -> (Running, AppId) {
    let running = proxy(HttpProxy::new()).await;
    let mut route = route("shop.example.com", upstreams);
    route.edge = policy;
    let app = route.app;
    running.proxy.table().set(route).unwrap();
    (running, app)
}

fn says(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_owned()
}

async fn ask(running: &Running, path: &str, headers: &[(&str, &str)]) -> (u16, HeaderMap, String) {
    send(
        running.addr,
        "shop.example.com",
        path,
        Bytes::new(),
        headers,
    )
    .await
}

#[tokio::test]
async fn an_answer_that_may_be_shared_is_asked_once() {
    let (addr, asked) = application(|path, _| {
        let kept = match path {
            "/private" => "private, max-age=60",
            "/unsaid" => "no-transform",
            "/checked" => "no-cache",
            _ => "public, max-age=60",
        };
        let mut headers = vec![
            ("cache-control", kept.to_owned()),
            ("etag", "\"v1\"".to_owned()),
        ];
        if path == "/login" {
            headers.push(("set-cookie", "session=1".to_owned()));
        }
        (200, headers, format!("page {path}"))
    })
    .await;
    let (shop, app) = shop(caching(), &[addr]).await;
    let (status, headers, body) = ask(&shop, "/", &[]).await;
    assert_eq!((status, body.as_str()), (200, "page /"));
    assert_eq!(says(&headers, "cache-status"), "hostrix; fwd=miss; stored");
    let first = says(&headers, "x-request-id");
    let (status, headers, body) = ask(&shop, "/", &[("cookie", "session=2")]).await;
    assert_eq!((status, body.as_str()), (200, "page /"));
    assert_eq!(says(&headers, "cache-status"), "hostrix; hit");
    assert_eq!(says(&headers, "age"), "0");
    assert_ne!(says(&headers, "x-request-id"), first, "that of its request");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // It has it already.
    let (status, headers, body) = ask(&shop, "/", &[("if-none-match", "W/\"v1\"")]).await;
    assert_eq!((status, body.as_str()), (304, ""));
    assert_eq!(says(&headers, "etag"), "\"v1\"");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // Another query is another page.
    ask(&shop, "/?page=2", &[]).await;
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    for path in ["/private", "/unsaid", "/checked", "/login"] {
        let before = asked.load(Ordering::SeqCst);
        for _ in 0..2 {
            let (_, headers, body) = ask(&shop, path, &[]).await;
            assert_eq!(body, format!("page {path}"));
            assert_eq!(says(&headers, "cache-status"), "hostrix; fwd=miss");
        }
        assert_eq!(asked.load(Ordering::SeqCst), before + 2, "{path}");
    }
    // Who proves who they are gets their own answer.
    let before = asked.load(Ordering::SeqCst);
    let (_, headers, _) = ask(&shop, "/", &[("authorization", "Bearer me")]).await;
    assert_eq!(says(&headers, "cache-status"), "hostrix; fwd=bypass");
    assert_eq!(asked.load(Ordering::SeqCst), before + 1);
    let counts = shop.proxy.cache_counts(app).await.unwrap().unwrap();
    assert_eq!((counts.hits, counts.misses, counts.passed), (2, 10, 1));
    assert_eq!(counts.bytes, "page /".len() as u64);
}

#[tokio::test]
async fn without_being_asked_nothing_is_kept() {
    let (addr, asked) = application(|_, _| {
        (
            200,
            vec![("cache-control", "max-age=60".into())],
            "x".into(),
        )
    })
    .await;
    let (shop, _) = shop(EdgePolicy::default(), &[addr]).await;
    for _ in 0..3 {
        let (_, headers, _) = ask(&shop, "/", &[]).await;
        assert_eq!(says(&headers, "cache-status"), "-");
    }
    assert_eq!(asked.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_rule_keeps_what_says_nothing_and_never_sees_a_cookie() {
    let (addr, asked) = application(|path, headers| {
        let who = says(headers, "cookie");
        let control = if path == "/assets/me" {
            "private"
        } else {
            "max-age=0"
        };
        (
            200,
            vec![("cache-control", control.into())],
            format!("for {who}"),
        )
    })
    .await;
    let mut policy = caching();
    policy.rules = vec![rule("/assets/never*", 0, 0), rule("/assets/*", 60, 0)];
    let (shop, _) = shop(policy, &[addr]).await;
    let me = [("cookie", "session=me")];
    for _ in 0..2 {
        assert_eq!(ask(&shop, "/assets/a.css", &me).await.2, "for -");
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // Out of its rules, or refused by one: the application answers this
    // visitor.
    for path in ["/", "/assets/never.css"] {
        assert_eq!(ask(&shop, path, &me).await.2, "for session=me");
        assert_eq!(ask(&shop, path, &[]).await.2, "for -");
    }
    // What says it is private stays so.
    ask(&shop, "/assets/me", &[]).await;
    ask(&shop, "/assets/me", &[]).await;
    assert_eq!(asked.load(Ordering::SeqCst), 7);
}

#[tokio::test]
async fn the_challenges_of_the_certificates_are_never_kept() {
    let (addr, asked) = application(|_, _| (200, vec![], "token".into())).await;
    let mut policy = caching();
    policy.rules = vec![rule("/*", 60, 0)];
    let (running, _) = shop(policy, &[addr]).await;
    for _ in 0..2 {
        let path = "/.well-known/acme-challenge/one";
        assert_eq!(ask(&running, path, &[]).await.0, 200);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn each_variant_is_kept_apart() {
    let (addr, asked) = application(|_, headers| {
        let language = says(headers, "accept-language");
        (
            200,
            vec![
                ("cache-control", "max-age=60".into()),
                ("vary", "Accept-Language".into()),
                ("content-type", "text/html".into()),
            ],
            language.repeat(1000),
        )
    })
    .await;
    let (shop, _) = shop(caching(), &[addr]).await;
    for _ in 0..2 {
        for language in ["fr", "en"] {
            let (_, headers, body) = ask(&shop, "/", &[("accept-language", language)]).await;
            assert_eq!(body, language.repeat(1000));
            assert_eq!(says(&headers, "content-encoding"), "-");
        }
    }
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    // Compressed for who takes it: kept so, beside the other.
    for (at, coding) in [(3, "gzip, br"), (3, "br;q=0.9,gzip"), (3, "deflate")] {
        let (_, headers, _) = ask(
            &shop,
            "/",
            &[("accept-language", "fr"), ("accept-encoding", coding)],
        )
        .await;
        let gzip = coding.contains("gzip");
        assert_eq!(
            says(&headers, "content-encoding"),
            if gzip { "gzip" } else { "-" }
        );
        assert_eq!(asked.load(Ordering::SeqCst), at, "{coding}");
    }
}

#[tokio::test]
async fn the_requests_for_an_answer_on_its_way_wait_for_it() {
    let (addr, asked) = application(|path, _| {
        let control = if path == "/slow-private" {
            "private"
        } else {
            "max-age=60"
        };
        (200, vec![("cache-control", control.into())], "x".into())
    })
    .await;
    let (shop, _) = shop(caching(), &[addr]).await;
    let all = (0..20).map(|_| ask(&shop, "/slow", &[]));
    for (status, _, body) in futures_util::future::join_all(all).await {
        assert_eq!((status, body.as_str()), (200, "x"));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // What is not kept is waited for once, not each in turn.
    let started = std::time::Instant::now();
    let all = (0..20).map(|_| ask(&shop, "/slow-private", &[]));
    futures_util::future::join_all(all).await;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(asked.load(Ordering::SeqCst), 21);
}

#[tokio::test]
async fn an_answer_past_its_time_is_given_while_it_is_asked_again() {
    let version = Arc::new(AtomicUsize::new(1));
    let now = Arc::clone(&version);
    let (addr, asked) = application(move |path, headers| {
        let tag = format!("\"v{}\"", now.load(Ordering::SeqCst));
        let control = match path {
            "/swr" => "max-age=0, stale-while-revalidate=60",
            _ => "max-age=1",
        };
        let said = vec![("cache-control", control.to_owned()), ("etag", tag.clone())];
        if says(headers, "if-none-match") == tag {
            return (304, said, String::new());
        }
        (200, said, tag)
    })
    .await;
    let (shop, _) = shop(caching(), &[addr]).await;
    assert_eq!(ask(&shop, "/swr", &[]).await.2, "\"v1\"");
    version.store(2, Ordering::SeqCst);
    let (_, headers, body) = ask(&shop, "/swr", &[]).await;
    assert_eq!(body, "\"v1\"", "at once");
    assert_eq!(says(&headers, "cache-status"), "hostrix; hit; detail=stale");
    for _ in 0..100 {
        if ask(&shop, "/swr", &[]).await.2 == "\"v2\"" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ask(&shop, "/swr", &[]).await.2, "\"v2\"");
    // Past its time, it is confirmed: the application sends no body.
    assert_eq!(ask(&shop, "/", &[]).await.2, "\"v2\"");
    let before = asked.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (status, headers, body) = ask(&shop, "/", &[]).await;
    assert_eq!((status, body.as_str()), (200, "\"v2\""));
    assert!(says(&headers, "cache-status").contains("fwd-status=304; stored"));
    assert_eq!(ask(&shop, "/", &[]).await.2, "\"v2\"");
    assert!(asked.load(Ordering::SeqCst) > before);
}

#[tokio::test]
async fn what_is_kept_is_given_when_the_application_does_not_answer() {
    let broken = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let now = Arc::clone(&broken);
    let (addr, asked) = application(move |_, _| {
        if now.load(Ordering::SeqCst) {
            (500, Vec::new(), "broken".into())
        } else {
            (200, Vec::new(), "fine".into())
        }
    })
    .await;
    let mut policy = caching();
    policy.rules = vec![rule("/kept", 1, 3600), rule("/short", 1, 0)];
    let (shop, _) = shop(policy, &[addr]).await;
    ask(&shop, "/kept", &[]).await;
    ask(&shop, "/short", &[]).await;
    broken.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    for _ in 0..5 {
        let (status, _, body) = ask(&shop, "/kept", &[]).await;
        assert_eq!((status, body.as_str()), (200, "fine"));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Not asked each time: twice before, once since.
    assert_eq!(asked.load(Ordering::SeqCst), 3);
    assert_eq!(ask(&shop, "/short", &[]).await.0, 500);
}

#[tokio::test]
async fn a_purge_takes_what_it_says_and_what_is_on_its_way() {
    let (addr, asked) = application(|path, _| {
        let mut headers = vec![("cache-control", "max-age=60".to_owned())];
        if path == "/tagged" {
            headers.push(("cache-tag", "news, home".to_owned()));
        }
        (200, headers, path.to_owned())
    })
    .await;
    let (shop, app) = shop(caching(), &[addr]).await;
    let all = ["/", "/blog/1", "/blog/2", "/tagged"];
    let fill = async || {
        for path in all {
            ask(&shop, path, &[]).await;
        }
    };
    fill().await;
    let purge = async |what: Purge| shop.proxy.purge(app, &what).await.unwrap();
    let of = |text: &str| vec![text.to_owned()];
    assert_eq!(
        purge(Purge {
            prefixes: of("/blog/"),
            ..Purge::default()
        })
        .await,
        2
    );
    assert_eq!(
        purge(Purge {
            tags: of("news"),
            ..Purge::default()
        })
        .await,
        1
    );
    assert_eq!(
        purge(Purge {
            paths: of("/nothing"),
            ..Purge::default()
        })
        .await,
        0
    );
    let before = asked.load(Ordering::SeqCst);
    fill().await;
    assert_eq!(asked.load(Ordering::SeqCst), before + 3);
    // That of another application takes nothing.
    let all = Purge::everything();
    assert_eq!(shop.proxy.purge(AppId::new(), &all).await.unwrap(), 0);
    assert_eq!(purge(Purge::everything()).await, 4);
    assert_eq!(shop.proxy.cache.held(), (0, 0));
    // On its way when the purge comes: given, not kept.
    let (answered, ()) = tokio::join!(ask(&shop, "/slow", &[]), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        purge(Purge::everything()).await;
    });
    assert_eq!(answered.0, 200);
    assert_eq!(shop.proxy.cache.held().0, 0);
}

#[tokio::test]
async fn the_cache_stays_within_its_size() {
    let (addr, asked) = application(|path, _| {
        let size = if path == "/large" { 60_000 } else { 9_000 };
        (
            200,
            vec![("cache-control", "max-age=60".into())],
            "x".repeat(size),
        )
    })
    .await;
    let (shop, _) = shop(caching(), &[addr]).await;
    shop.proxy.reload(Limits {
        cache: 50_000,
        cache_object: 20_000,
        ..Limits::default()
    });
    for n in 0..10 {
        ask(&shop, &format!("/{n}"), &[]).await;
        // This one is asked for all the time.
        ask(&shop, "/0", &[]).await;
    }
    let (count, bytes) = shop.proxy.cache.held();
    assert!(
        (3..=4).contains(&count) && bytes <= 50_000,
        "{count} {bytes}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 10);
    let (_, headers, body) = ask(&shop, "/large", &[]).await;
    assert_eq!(body.len(), 60_000);
    assert_eq!(says(&headers, "cache-status"), "hostrix; fwd=miss");
    shop.proxy.reload(Limits {
        cache: 0,
        ..Limits::default()
    });
    assert_eq!(shop.proxy.cache.held(), (0, 0));
}

#[tokio::test]
async fn who_asks_too_much_waits_and_a_network_refused_gets_nothing() {
    let (addr, asked) = application(|_, _| (200, Vec::new(), "x".into())).await;
    let mut policy = EdgePolicy {
        limit: Some(RateLimit {
            per_second: 1,
            burst: 3,
        }),
        ..EdgePolicy::default()
    };
    let (shop, app) = shop(policy.clone(), &[addr]).await;
    let mut statuses = Vec::new();
    for _ in 0..5 {
        let (status, headers, _) = ask(&shop, "/", &[]).await;
        if status == 429 {
            assert_eq!(says(&headers, "retry-after"), "1");
        }
        statuses.push(status);
    }
    assert_eq!(statuses[..3], [200, 200, 200]);
    assert_eq!(statuses[4], 429);
    let had = asked.load(Ordering::SeqCst);
    policy = EdgePolicy {
        block: vec!["127.0.0.0/8".into()],
        ..EdgePolicy::default()
    };
    let mut again = route("shop.example.com", &[addr]);
    again.app = app;
    again.edge = policy;
    shop.proxy.table().set(again).unwrap();
    assert_eq!(ask(&shop, "/", &[]).await.0, 403);
    assert_eq!(asked.load(Ordering::SeqCst), had);
    let counts = shop.proxy.cache_counts(app).await.unwrap().unwrap();
    assert!(counts.refused >= 2);
}

#[test]
fn the_fastest_instance_is_asked_and_the_others_now_and_then() {
    let routes = Routes::default();
    let mut far = route(
        "shop.example.com",
        &[
            "127.0.0.1:41001".parse().unwrap(),
            "127.0.0.1:41002".parse().unwrap(),
        ],
    );
    far.balance = Balance::Latency;
    routes.set(far).unwrap();
    let entry = routes.find("shop.example.com").unwrap();
    // Both are measured first.
    let mut first = std::collections::HashMap::new();
    for _ in 0..320 {
        let chosen = entry.order_for("/", None)[0].clone();
        let took = if chosen.ends_with('1') { 80 } else { 5 };
        entry.measured(&chosen, Duration::from_millis(took));
        *first.entry(chosen).or_insert(0) += 1;
    }
    let slow = first["127.0.0.1:41001"];
    assert!((5..=20).contains(&slow), "{first:?}");
    // It became the slow one: it is noticed.
    for _ in 0..100 {
        let chosen = entry.order_for("/", None)[0].clone();
        let took = if chosen.ends_with('1') { 5 } else { 80 };
        entry.measured(&chosen, Duration::from_millis(took));
    }
    let now = (0..15)
        .filter(|_| entry.order_for("/", None)[0].ends_with('1'))
        .count();
    assert!(now >= 14, "{now}");
}

/// The way to a server, in this process.
struct Way {
    server: HttpProxy,
    open: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl Origin for Way {
    async fn open(&self) -> std::io::Result<Box<dyn Stream>> {
        if !self.open.load(Ordering::SeqCst) {
            return Err(std::io::ErrorKind::ConnectionRefused.into());
        }
        let (here, there) = tokio::io::duplex(64 * 1024);
        tokio::spawn(self.server.clone().serve_edge(there));
        Ok(Box::new(here))
    }
}

#[tokio::test]
async fn an_edge_answers_near_the_visitor_and_asks_the_server_for_the_rest() {
    let server = HttpProxy::new();
    let mut policy = caching();
    policy.nodes = true;
    policy.rules = vec![rule("/text", 1, 3600)];
    let behind = instance("server").await;
    let mut served = route("shop.example.com", &[behind]);
    served.edge = policy.clone();
    let app = served.app;
    let mut hidden = route("admin.example.com", &[behind]);
    hidden.edge = caching();
    server.table().set_all(vec![served, hidden]).unwrap();
    server
        .publish_home("hostrix.example.com", behind, "proof")
        .unwrap();
    let way = Arc::new(Way {
        server: server.clone(),
        open: true.into(),
    });
    let edge = proxy(HttpProxy::new().with_origin(Arc::clone(&way) as Arc<dyn Origin>)).await;
    let to_origin = |domain: &str| {
        let mut route = route(domain, &[]);
        route.app = app;
        route.upstreams = vec![ORIGIN.to_owned()];
        route.edge = policy.clone();
        route
    };
    let domains = [
        "shop.example.com",
        "admin.example.com",
        "hostrix.example.com",
    ];
    edge.proxy
        .table()
        .set_all(domains.map(to_origin).into())
        .unwrap();
    // The application knows the visitor, whoever carried its request; what
    // the visitor says of itself is not believed.
    let lie = [("x-forwarded-for", "198.51.100.1")];
    let (status, _, body) = ask(&edge, "/headers", &lie).await;
    assert_eq!(status, 200);
    assert!(
        body.starts_with("for=127.0.0.1 proto=http host=shop.example.com"),
        "{body}"
    );
    // An edge reaches what asks for the edges only: not another
    // application, nor HOSTRIX itself.
    for host in ["admin.example.com", "hostrix.example.com"] {
        assert_eq!(get(edge.addr, host, "/").await.0, 404, "{host}");
    }
    assert_eq!(ask(&edge, "/text", &[]).await.2.len(), 5000);
    // The server is lost: what is kept goes on, the instances of the edge
    // too.
    way.open.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // The connections open already are of the server that is gone.
    edge.proxy
        .table()
        .set(to_origin("shop.example.com"))
        .unwrap();
    assert_eq!(ask(&edge, "/text", &[]).await.0, 200);
    let mut near = to_origin("shop.example.com");
    near.upstreams.insert(0, instance("edge").await.to_string());
    edge.proxy.table().set(near).unwrap();
    let (status, _, body) = ask(&edge, "/", &[]).await;
    assert_eq!((status, body.starts_with("edge")), (200, true));
}

#[tokio::test]
async fn an_edge_falls_back_on_the_server_when_its_own_instance_is_gone() {
    let server = HttpProxy::new();
    let mut served = route("shop.example.com", &[instance("server").await]);
    served.edge.nodes = true;
    server.table().set(served.clone()).unwrap();
    let way = Way {
        server,
        open: true.into(),
    };
    let edge = proxy(HttpProxy::new().with_origin(Arc::new(way))).await;
    served.upstreams = vec![nothing().await.to_string(), ORIGIN.to_owned()];
    edge.proxy.table().set(served).unwrap();
    let (status, _, body) = ask(&edge, "/", &[]).await;
    assert_eq!((status, body.starts_with("server")), (200, true));
}

#[tokio::test]
async fn what_the_cache_has_reaches_a_slow_client_whole() {
    const SIZE: usize = 6 * 1024 * 1024;
    let (one, asked) = application(|_, _| {
        let long = ("cache-control", "max-age=60".to_owned());
        (200, vec![long], "x".repeat(SIZE))
    })
    .await;
    let mut slow = HttpProxy::new();
    slow.idle = Duration::from_millis(200);
    let running = proxy(slow).await;
    let mut route = route("shop.example.com", &[one]);
    route.edge = caching();
    running.proxy.table().set(route).unwrap();
    assert_eq!(ask(&running, "/big", &[]).await.2.len(), SIZE);

    // It takes far longer than an idle connection has.
    let mut stream = tokio::net::TcpStream::connect(running.addr).await.unwrap();
    let request = b"GET /big HTTP/1.1\r\nHost: shop.example.com\r\nConnection: close\r\n\r\n";
    stream.write_all(request).await.unwrap();
    let (mut read, mut piece) = (0, vec![0; 512 * 1024]);
    loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        match stream.read(&mut piece).await.unwrap() {
            0 => break,
            some => read += some,
        }
    }
    assert!(read > SIZE, "cut after {read}");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}
