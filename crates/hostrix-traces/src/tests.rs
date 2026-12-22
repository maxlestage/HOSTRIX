#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::*;

fn at(second: u32) -> Timestamp {
    chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 12, 22, 10, 0, second)
        .single()
        .unwrap()
}

fn span(app: AppId, trace: &str, path: &str, status: u16, took_ms: u64, second: u32) -> Span {
    Span {
        trace_id: trace.repeat(32),
        span_id: format!("{second:016x}"),
        parent_span_id: None,
        app,
        method: "GET".into(),
        host: "shop.example.com".into(),
        path: path.into(),
        status,
        unanswered: false,
        started_at: at(second),
        took_micros: took_ms * 1000,
        upstream: Some("127.0.0.1:4000".into()),
        request_id: Some(format!("req-{second}")),
    }
}

/// A collector that keeps what it is sent, or refuses it.
#[derive(Debug, Default)]
struct Simulated {
    down: AtomicBool,
    got: Mutex<Vec<serde_json::Value>>,
}

#[async_trait]
impl Collector for Simulated {
    async fn send(&self, body: Vec<u8>) -> HostrixResult<()> {
        if self.down.load(Ordering::SeqCst) {
            return Err(HostrixError::Unavailable("the collector is down".into()));
        }
        self.got
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap());
        Ok(())
    }
}

impl Simulated {
    /// The spans of every request it took, in order.
    fn spans(&self) -> Vec<serde_json::Value> {
        self.got
            .lock()
            .unwrap()
            .iter()
            .flat_map(|sent| {
                sent["resourceSpans"][0]["scopeSpans"][0]["spans"]
                    .as_array()
                    .unwrap()
                    .clone()
            })
            .collect()
    }
}

#[test]
fn the_newest_spans_are_kept_and_found_again() {
    let (shop, blog) = (AppId::new(), AppId::new());
    let traces = Traces::new(5);
    assert!(traces.is_empty());
    traces.record(span(shop, "a", "/", 200, 5, 1));
    traces.record(span(blog, "a", "/posts", 200, 7, 2));
    traces.record(span(shop, "b", "/cart", 500, 900, 3));
    traces.record(span(shop, "c", "/cart/pay", 200, 2500, 4));
    let mut gone = span(shop, "d", "/slow", 502, 30, 5);
    gone.unanswered = true;
    gone.upstream = None;
    traces.record(gone);
    assert_eq!(traces.len(), 5);

    // A trace: every span of it, of one application or of all.
    let whole = traces.of_trace(None, &"a".repeat(32));
    assert_eq!(whole.len(), 2);
    assert_eq!(
        (whole[0].app, whole[1].app),
        (shop, blog),
        "the oldest first"
    );
    assert_eq!(traces.of_trace(Some(blog), &"a".repeat(32)).len(), 1);
    assert!(traces.of_trace(Some(blog), &"b".repeat(32)).is_empty());
    assert!(traces.of_trace(None, "unknown").is_empty());

    // The newest of an application, the newest first.
    let all = |query: Query| -> Vec<String> {
        traces
            .recent(shop, &query)
            .into_iter()
            .map(|span| span.path)
            .collect()
    };
    let every = Query {
        limit: 50,
        ..Query::default()
    };
    assert_eq!(all(every.clone()), ["/slow", "/cart/pay", "/cart", "/"]);
    assert_eq!(
        all(Query {
            limit: 2,
            ..every.clone()
        }),
        ["/slow", "/cart/pay"]
    );
    assert_eq!(
        all(Query {
            min_ms: Some(900),
            ..every.clone()
        }),
        ["/cart/pay", "/cart"]
    );
    assert_eq!(
        all(Query {
            failed: true,
            ..every.clone()
        }),
        ["/slow", "/cart"]
    );
    assert_eq!(
        all(Query {
            path: Some("/cart".into()),
            ..every.clone()
        }),
        ["/cart/pay", "/cart"]
    );
    assert!(all(Query::default()).is_empty(), "none asked for");

    // Over what is kept, the oldest leave.
    traces.record(span(shop, "e", "/new", 200, 1, 6));
    assert_eq!(traces.len(), 5);
    assert!(traces.of_trace(Some(shop), &"a".repeat(32)).is_empty());
    assert_eq!(traces.of_trace(None, &"a".repeat(32)).len(), 1);

    // Forgotten with its application.
    traces.forget(shop);
    assert_eq!(traces.len(), 1);
    assert!(traces.recent(shop, &every).is_empty());
    assert_eq!(traces.recent(blog, &every).len(), 1);
    // At least one is kept, whatever is asked.
    let one = Traces::new(0);
    one.record(span(shop, "a", "/", 200, 1, 1));
    one.record(span(shop, "b", "/", 200, 1, 2));
    assert_eq!(one.len(), 1);
}

#[test]
fn a_span_is_written_as_opentelemetry_reads_it() {
    let shop = AppId::new();
    let mut child = span(shop, "a", "/cart", 503, 250, 7);
    child.parent_span_id = Some("00f067aa0ba902b7".into());
    child.unanswered = true;
    child.upstream = None;
    child.request_id = None;
    let plain = span(shop, "b", "/", 404, 3, 8);
    let names = HashMap::from([(shop, "shop".to_owned())]);
    let sent = otlp::request(&[&child, &plain], "paris-1", &names);

    let resource = &sent["resourceSpans"][0]["resource"]["attributes"];
    assert_eq!(
        resource[0],
        serde_json::json!({ "key": "service.name", "value": { "stringValue": "hostrix-proxy" } })
    );
    assert_eq!(resource[2]["value"]["stringValue"], "paris-1");
    let scope = &sent["resourceSpans"][0]["scopeSpans"][0];
    assert_eq!(scope["scope"]["name"], "hostrix");
    let spans = scope["spans"].as_array().unwrap();
    assert_eq!(spans.len(), 2);

    let first = &spans[0];
    assert_eq!(first["traceId"], "a".repeat(32));
    assert_eq!(first["spanId"], "0000000000000007");
    assert_eq!(first["parentSpanId"], "00f067aa0ba902b7");
    assert_eq!((&first["name"], &first["kind"]), (&"GET".into(), &2.into()));
    // 2026-12-22T10:00:07Z, in nanoseconds, as text; a quarter of a second.
    let start: u128 = first["startTimeUnixNano"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let end: u128 = first["endTimeUnixNano"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        start,
        u128::try_from(at(7).timestamp()).unwrap() * 1_000_000_000
    );
    assert_eq!(end - start, 250_000_000);
    assert_eq!(first["status"], serde_json::json!({ "code": 2 }));
    let attribute = |span: &serde_json::Value, key: &str| {
        span["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["key"] == key)
            .map(|a| a["value"].clone())
    };
    assert_eq!(
        attribute(first, "http.response.status_code"),
        Some(serde_json::json!({ "intValue": "503" }))
    );
    assert_eq!(
        attribute(first, "url.path"),
        Some(serde_json::json!({ "stringValue": "/cart" }))
    );
    assert_eq!(
        attribute(first, "server.address"),
        Some(serde_json::json!({ "stringValue": "shop.example.com" }))
    );
    assert_eq!(
        attribute(first, "hostrix.app"),
        Some(serde_json::json!({ "stringValue": "shop" }))
    );
    assert_eq!(
        attribute(first, "hostrix.app.id"),
        Some(serde_json::json!({ "stringValue": shop.to_string() }))
    );
    assert_eq!(
        attribute(first, "hostrix.unanswered"),
        Some(serde_json::json!({ "boolValue": true }))
    );
    assert_eq!(attribute(first, "hostrix.upstream"), None);
    assert_eq!(attribute(first, "hostrix.request_id"), None);

    // A 4xx is the client's: no error; no parent: none written.
    let second = &spans[1];
    assert!(second.get("status").is_none());
    assert!(second.get("parentSpanId").is_none());
    assert_eq!(
        attribute(second, "hostrix.upstream"),
        Some(serde_json::json!({ "stringValue": "127.0.0.1:4000" }))
    );
    assert_eq!(
        attribute(second, "hostrix.request_id"),
        Some(serde_json::json!({ "stringValue": "req-8" }))
    );
    assert_eq!(attribute(second, "hostrix.unanswered"), None);
    // An application whose name is not known is still said by its id.
    let unnamed = otlp::request(&[&plain], "paris-1", &HashMap::new());
    let only = &unnamed["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
    assert_eq!(attribute(only, "hostrix.app"), None);
    assert!(attribute(only, "hostrix.app.id").is_some());
}

#[tokio::test]
async fn spans_are_sent_once_and_wait_for_a_collector_that_is_down() {
    let shop = AppId::new();
    let traces = Traces::new(5000);
    let collector = Arc::new(Simulated::default());
    let exporter = Exporter::new(traces.clone(), collector.clone(), "paris-1");
    exporter.name(shop, "shop");

    // Nothing recorded: nothing sent.
    assert_eq!(exporter.export().await.unwrap(), 0);
    assert!(collector.got.lock().unwrap().is_empty());

    for second in 0..3 {
        traces.record(span(shop, "a", "/", 200, 1, second));
    }
    assert_eq!(exporter.export().await.unwrap(), 3);
    assert_eq!(exporter.export().await.unwrap(), 0, "sent once");
    assert_eq!(collector.spans().len(), 3);
    assert_eq!(collector.got.lock().unwrap().len(), 1, "in one request");

    // Down: they wait, and go when it is back, in order.
    collector.down.store(true, Ordering::SeqCst);
    traces.record(span(shop, "b", "/", 200, 1, 3));
    assert_eq!(
        exporter.export().await.unwrap_err().kind(),
        ErrorKind::Unavailable
    );
    traces.record(span(shop, "c", "/", 200, 1, 4));
    exporter.export().await.unwrap_err();
    let stats = exporter.stats().await;
    assert_eq!((stats.exported, stats.failed, stats.lost), (3, 2, 0));
    assert!(stats.last_error.unwrap().contains("the collector is down"));
    collector.down.store(false, Ordering::SeqCst);
    assert_eq!(exporter.export().await.unwrap(), 2);
    let sent = collector.spans();
    assert_eq!(sent.len(), 5);
    assert_eq!(sent[3]["traceId"], "b".repeat(32));
    assert_eq!(sent[4]["traceId"], "c".repeat(32));
    assert_eq!(exporter.stats().await.last_error, None);

    // Many: in batches, none twice, none missing.
    for second in 0..59 {
        for _ in 0..20 {
            traces.record(span(shop, "d", "/", 200, 1, second));
        }
    }
    assert_eq!(exporter.export().await.unwrap(), 1180);
    assert_eq!(collector.spans().len(), 1185);
    let requests = collector.got.lock().unwrap().len();
    assert_eq!(requests, 2 + 3, "512, 512 and 156");
}

#[tokio::test]
async fn what_leaves_the_memory_before_it_is_sent_is_counted_as_lost() {
    let shop = AppId::new();
    let traces = Traces::new(10);
    let collector = Arc::new(Simulated::default());
    let exporter = Exporter::new(traces.clone(), collector.clone(), "paris-1");
    collector.down.store(true, Ordering::SeqCst);
    for second in 0..25 {
        traces.record(span(shop, "a", "/", 200, 1, second));
    }
    exporter.export().await.unwrap_err();
    collector.down.store(false, Ordering::SeqCst);
    assert_eq!(exporter.export().await.unwrap(), 10);
    let stats = exporter.stats().await;
    assert_eq!((stats.exported, stats.lost), (10, 15));
    // Counted once.
    traces.record(span(shop, "a", "/", 200, 1, 30));
    assert_eq!(exporter.export().await.unwrap(), 1);
    assert_eq!(exporter.stats().await.lost, 15);
    // Forgotten with their application before they were sent: not lost,
    // nothing to send.
    traces.record(span(shop, "a", "/", 200, 1, 31));
    traces.forget(shop);
    assert_eq!(exporter.export().await.unwrap(), 0);
    assert_eq!(collector.spans().len(), 11);
}

#[tokio::test]
async fn the_export_runs_until_told_to_stop_and_sends_what_is_left() {
    let shop = AppId::new();
    let traces = Traces::new(100);
    let collector = Arc::new(Simulated::default());
    let exporter = Exporter::new(traces.clone(), collector.clone(), "paris-1");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(exporter.run(Duration::from_millis(20), stopped));
    traces.record(span(shop, "a", "/", 200, 1, 1));
    for _ in 0..200 {
        if !collector.spans().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(collector.spans().len(), 1);
    // Recorded just before the stop: sent before it ends.
    traces.record(span(shop, "b", "/", 200, 1, 2));
    stop.send_replace(true);
    running.await.unwrap();
    assert_eq!(collector.spans().len(), 2);
}

#[test]
fn the_address_of_a_collector_is_checked() {
    assert_eq!(
        traces_url("http://127.0.0.1:4318").unwrap(),
        "http://127.0.0.1:4318/v1/traces"
    );
    assert_eq!(
        traces_url(" https://otel.example.com/ ").unwrap(),
        "https://otel.example.com/v1/traces"
    );
    assert_eq!(
        traces_url("https://otel.example.com/otlp/v1/traces").unwrap(),
        "https://otel.example.com/otlp/v1/traces"
    );
    for wrong in [
        "",
        "otel.example.com:4318",
        "grpc://otel:4317",
        "http://",
        "http://a b",
    ] {
        assert_eq!(
            traces_url(wrong).unwrap_err().kind(),
            ErrorKind::Config,
            "{wrong}"
        );
    }
    assert!(HttpCollector::new("nope").is_err());
}

/// A collector over HTTP, for real: answers `status` to each request and
/// keeps what it was sent.
async fn listening(status: u16) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let got = Arc::new(Mutex::new(Vec::new()));
    let kept = got.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let kept = kept.clone();
            tokio::spawn(async move {
                let mut asked = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    asked.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&asked).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if body.len() >= length {
                        kept.lock().unwrap().push(text);
                        break;
                    }
                }
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status} X\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}"
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    (endpoint, got)
}

#[tokio::test]
async fn a_collector_is_reached_over_http() {
    let shop = AppId::new();
    let (endpoint, got) = listening(200).await;
    let collector = HttpCollector::new(&endpoint).unwrap();
    assert_eq!(collector.url(), format!("{endpoint}/v1/traces"));
    let traces = Traces::new(10);
    traces.record(span(shop, "a", "/cart", 200, 1, 1));
    let exporter = Exporter::new(traces.clone(), Arc::new(collector), "paris-1");
    assert_eq!(exporter.export().await.unwrap(), 1);
    let asked = got.lock().unwrap()[0].clone();
    assert!(asked.starts_with("POST /v1/traces HTTP/1.1\r\n"), "{asked}");
    assert!(
        asked
            .to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{asked}"
    );
    let body: serde_json::Value =
        serde_json::from_str(asked.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        body["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["traceId"],
        "a".repeat(32)
    );

    // One that refuses: said, and the spans wait.
    let (refusing, _) = listening(503).await;
    let exporter = Exporter::new(
        traces.clone(),
        Arc::new(HttpCollector::new(&refusing).unwrap()),
        "paris-1",
    );
    let error = exporter.export().await.unwrap_err();
    assert!(
        error.to_string().contains("the collector answered 503"),
        "{error}"
    );
    // One that is not there.
    let exporter = Exporter::new(
        traces,
        Arc::new(HttpCollector::new("http://127.0.0.1:1").unwrap()),
        "paris-1",
    );
    assert_eq!(
        exporter.export().await.unwrap_err().kind(),
        ErrorKind::Unavailable
    );
}
