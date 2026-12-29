use std::convert::Infallible;
use std::net::SocketAddr;

use hostrix_core::clock::SystemClock;
use hostrix_core::id::DeploymentId;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;

use super::*;

/// A channel that remembers what it was given, and can fail.
#[derive(Debug, Default)]
struct Recorder {
    name: String,
    got: Mutex<Vec<Notification>>,
    fail: bool,
}

#[async_trait]
impl Channel for Recorder {
    fn name(&self) -> &str {
        &self.name
    }

    async fn send(&self, notification: &Notification) -> HostrixResult<()> {
        self.got.lock().unwrap().push(notification.clone());
        if self.fail {
            return Err(HostrixError::Unavailable("down".into()));
        }
        Ok(())
    }
}

fn recorder(name: &str) -> Arc<Recorder> {
    Arc::new(Recorder {
        name: name.into(),
        ..Recorder::default()
    })
}

fn note(severity: Severity, app: Option<&str>, message: &str) -> Notification {
    Notification {
        at: Utc::now(),
        severity,
        title: "Alert".into(),
        message: message.into(),
        app: None,
        app_name: app.map(str::to_owned),
        server: "vps-1".into(),
    }
}

#[tokio::test]
async fn rules_choose_what_goes_where() {
    let (ops, dev) = (recorder("ops"), recorder("dev"));
    let channels: Vec<Arc<dyn Channel>> = vec![ops.clone(), dev.clone()];

    // No rule: warnings and critical to every channel, no info.
    let alerter = Alerter::new("vps-1", channels.clone(), vec![], Duration::from_secs(60)).unwrap();
    assert!(
        alerter
            .notify(note(Severity::Info, None, "deployed"))
            .await
            .is_empty()
    );
    assert_eq!(
        alerter
            .notify(note(Severity::Warning, None, "disk 91 %"))
            .await
            .len(),
        2
    );

    // Everything of `shop` to dev; critical of all to ops.
    let rules = vec![
        Rule {
            min_severity: Severity::Info,
            apps: vec!["shop".into()],
            channels: vec!["dev".into()],
        },
        Rule {
            min_severity: Severity::Critical,
            apps: vec![],
            channels: vec!["ops".into()],
        },
    ];
    let (ops, dev) = (recorder("ops"), recorder("dev"));
    let alerter = Alerter::new(
        "vps-1",
        vec![ops.clone(), dev.clone()],
        rules,
        Duration::from_secs(60),
    )
    .unwrap();
    alerter
        .notify(note(Severity::Info, Some("shop"), "deployed"))
        .await;
    alerter
        .notify(note(Severity::Warning, Some("blog"), "slow"))
        .await;
    alerter
        .notify(note(Severity::Critical, Some("blog"), "down"))
        .await;
    alerter
        .notify(note(Severity::Critical, Some("shop"), "down"))
        .await;
    let messages = |r: &Recorder| -> Vec<String> {
        r.got
            .lock()
            .unwrap()
            .iter()
            .map(Notification::line)
            .collect()
    };
    assert_eq!(
        messages(&dev),
        ["[info] shop: deployed", "[critical] shop: down"]
    );
    assert_eq!(
        messages(&ops),
        ["[critical] blog: down", "[critical] shop: down"]
    );

    let bad = Alerter::new(
        "vps-1",
        vec![recorder("ops")],
        vec![Rule {
            min_severity: Severity::Info,
            apps: vec![],
            channels: vec!["sms".into()],
        }],
        Duration::ZERO,
    );
    assert!(bad.unwrap_err().to_string().contains("`sms`"));
}

#[tokio::test]
async fn the_same_is_not_told_twice_and_failures_are_tried_again() {
    let ops = recorder("ops");
    let alerter =
        Alerter::new("vps-1", vec![ops.clone()], vec![], Duration::from_secs(60)).unwrap();
    for _ in 0..3 {
        alerter
            .notify(note(Severity::Critical, None, "backup failed"))
            .await;
    }
    alerter
        .notify(note(Severity::Critical, None, "disk full"))
        .await;
    assert_eq!(
        ops.got.lock().unwrap().len(),
        2,
        "once each within the cooldown"
    );

    let down = Arc::new(Recorder {
        name: "down".into(),
        fail: true,
        ..Recorder::default()
    });
    let alerter = Alerter::new("vps-1", vec![down.clone()], vec![], Duration::ZERO)
        .unwrap()
        .retrying_after(Duration::from_millis(1));
    let deliveries = alerter.notify(note(Severity::Warning, None, "x")).await;
    assert_eq!(down.got.lock().unwrap().len(), 3, "three tries");
    assert!(deliveries[0].error.as_deref().unwrap().contains("down"));
    assert_eq!(alerter.history()[0].channel, "down");

    // Added while it runs: told like the others, then no more.
    let phone = recorder("phone");
    alerter.add(vec![phone.clone()]);
    assert_eq!(alerter.channels(), ["down", "phone"]);
    alerter.try_on(phone.as_ref()).await.unwrap();
    alerter
        .notify(note(Severity::Critical, None, "again"))
        .await;
    assert_eq!(phone.got.lock().unwrap().len(), 2);
    alerter.add(Vec::new());
    let before = alerter.history().len();

    // A test goes everywhere, info or not.
    let tested = alerter.test().await;
    assert_eq!(tested.len(), 1);
    assert_eq!(alerter.history().len(), before + 1);
}

#[tokio::test]
async fn events_become_notifications() {
    let bus = EventBus::new(16, 16);
    let ops = recorder("ops");
    let alerter = Arc::new(
        Alerter::new(
            "vps-1",
            vec![ops.clone()],
            vec![Rule {
                min_severity: Severity::Info,
                apps: vec![],
                channels: vec![],
            }],
            Duration::from_secs(60),
        )
        .unwrap(),
    );
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    Arc::clone(&alerter).follow(&bus, stopped);
    let clock = SystemClock;
    use hostrix_contracts::events::EventSink as _;
    bus.publish(Event::new(
        &clock,
        None,
        EventKind::Alert {
            severity: Severity::Critical,
            message: "backups: the last backup failed".into(),
        },
    ));
    bus.publish(Event::new(
        &clock,
        None,
        EventKind::DeploymentFailed {
            deployment: DeploymentId::new(),
            error: "the tests failed".into(),
        },
    ));
    bus.publish(Event::new(
        &clock,
        None,
        EventKind::BudgetAlert {
            organization: hostrix_core::id::OrganizationId::new(),
            message: "acme has spent 80 % of its budget".into(),
        },
    ));
    bus.publish(Event::new(&clock, None, EventKind::AppCreated));
    for _ in 0..100 {
        if ops.got.lock().unwrap().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut lines: Vec<String> = ops
        .got
        .lock()
        .unwrap()
        .iter()
        .map(Notification::line)
        .collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            "[critical] backups: the last backup failed",
            "[warning] acme has spent 80 % of its budget",
            "[warning] the deployment failed: the tests failed; the release before keeps running",
        ]
    );
}

/// A web server that keeps what it receives, and answers `status`.
async fn hook(status: u16) -> (SocketAddr, Arc<Mutex<Vec<(Option<String>, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&got);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let got = Arc::clone(&shared);
            tokio::spawn(async move {
                let service = hyper::service::service_fn(
                    move |request: http::Request<hyper::body::Incoming>| {
                        let got = Arc::clone(&got);
                        async move {
                            use http_body_util::BodyExt as _;
                            let headers = request.headers();
                            let of = |name: &str| headers.get(name)?.to_str().ok();
                            let signature =
                                of("x-hostrix-signature").map(str::to_owned).or_else(|| {
                                    Some(format!("{} {}", of("priority")?, of("authorization")?))
                                });
                            let body = request.into_body().collect().await.unwrap().to_bytes();
                            got.lock()
                                .unwrap()
                                .push((signature, String::from_utf8_lossy(&body).into_owned()));
                            let mut response =
                                http::Response::new(http_body_util::Full::new(bytes::Bytes::new()));
                            *response.status_mut() = http::StatusCode::from_u16(status).unwrap();
                            Ok::<_, Infallible>(response)
                        }
                    },
                );
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (addr, got)
}

#[tokio::test]
async fn webhooks_receive_signed_json_slack_and_discord() {
    let (addr, got) = hook(200).await;
    let url = format!("http://{addr}/hook");
    let n = note(Severity::Critical, Some("shop"), "down");
    WebhookChannel::new(
        "json",
        &url,
        WebhookFormat::Json,
        Some(Secret::new("s3cr3t".into())),
    )
    .unwrap()
    .send(&n)
    .await
    .unwrap();
    WebhookChannel::new("slack", &url, WebhookFormat::Slack, None)
        .unwrap()
        .send(&n)
        .await
        .unwrap();
    WebhookChannel::new("discord", &url, WebhookFormat::Discord, None)
        .unwrap()
        .send(&n)
        .await
        .unwrap();
    let got = got.lock().unwrap().clone();
    let (sig, body) = &got[0];
    assert_eq!(
        sig.as_deref(),
        Some(signature("s3cr3t", body.as_bytes()).as_str())
    );
    let parsed: Notification = serde_json::from_str(body).unwrap();
    assert_eq!(parsed, n);
    assert_eq!(got[1].0, None);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&got[1].1).unwrap()["text"],
        "[critical] shop: down (vps-1)"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&got[2].1).unwrap()["content"],
        "[critical] shop: down (vps-1)"
    );

    // A topic of ntfy: the text alone, loud, with its token; a chat.
    let (addr, got) = hook(200).await;
    let url = format!("http://{addr}/topic");
    let secret = |text: &str| Some(Secret::new(text.to_owned()));
    for (format, given) in [
        (WebhookFormat::Ntfy, "tk_abc"),
        (WebhookFormat::Telegram, "4242"),
    ] {
        let one = WebhookChannel::new("phone", &url, format, secret(given)).unwrap();
        one.send(&n).await.unwrap();
    }
    let got = got.lock().unwrap().clone();
    let text = "[critical] shop: down (vps-1)";
    assert_eq!(
        got[0],
        (Some("5 Bearer tk_abc".to_owned()), text.to_owned())
    );
    let chat: serde_json::Value = serde_json::from_str(&got[1].1).unwrap();
    assert_eq!(chat, serde_json::json!({ "chat_id": "4242", "text": text }));

    let (addr, _) = hook(500).await;
    let error = WebhookChannel::new(
        "broken",
        &format!("http://{addr}/"),
        WebhookFormat::Json,
        None,
    )
    .unwrap()
    .send(&n)
    .await
    .unwrap_err();
    assert!(error.to_string().contains("500"), "{error}");
    assert!(WebhookChannel::new("x", "ftp://x", WebhookFormat::Json, None).is_err());
    assert!(
        !format!(
            "{:?}",
            WebhookChannel::new(
                "x",
                "http://x",
                WebhookFormat::Json,
                Some(Secret::new("s3cr3t".into()))
            )
            .unwrap()
        )
        .contains("s3cr3t")
    );
}

/// A tiny SMTP server: it accepts one message and gives its text.
async fn smtp() -> (u16, tokio::sync::oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"220 fake ESMTP\r\n").await.unwrap();
        let mut transcript = String::new();
        let mut in_data = false;
        while let Ok(Some(line)) = lines.next_line().await {
            transcript.push_str(&line);
            transcript.push('\n');
            if in_data {
                if line == "." {
                    in_data = false;
                    write.write_all(b"250 queued\r\n").await.unwrap();
                }
                continue;
            }
            let upper = line.to_ascii_uppercase();
            let answer: &[u8] = if upper.starts_with("EHLO") {
                b"250-fake\r\n250 8BITMIME\r\n"
            } else if upper.starts_with("DATA") {
                in_data = true;
                b"354 go on\r\n"
            } else if upper.starts_with("QUIT") {
                write.write_all(b"221 bye\r\n").await.unwrap();
                break;
            } else {
                b"250 ok\r\n"
            };
            write.write_all(answer).await.unwrap();
        }
        let _ = tx.send(transcript);
    });
    (port, rx)
}

#[tokio::test]
async fn e_mails_go_through_smtp() {
    let (port, transcript) = smtp().await;
    let channel = EmailChannel::new(
        "ops",
        &Smtp {
            host: "127.0.0.1".into(),
            port,
            security: SmtpSecurity::None,
            login: None,
            from: "HOSTRIX <hostrix@example.com>".into(),
        },
        &["ops@example.com".into(), "max@example.com".into()],
    )
    .unwrap();
    channel
        .send(&note(Severity::Critical, Some("shop"), "no instance runs"))
        .await
        .unwrap();
    let text = transcript.await.unwrap();
    assert!(text.contains("MAIL FROM:<hostrix@example.com>"), "{text}");
    assert!(
        text.contains("RCPT TO:<ops@example.com>") && text.contains("RCPT TO:<max@example.com>")
    );
    assert!(
        text.contains("Subject: HOSTRIX vps-1: [critical] shop: no instance runs"),
        "{text}"
    );

    let smtp = Smtp {
        host: "127.0.0.1".into(),
        port: 1,
        security: SmtpSecurity::None,
        login: None,
        from: "not an address".into(),
    };
    assert!(EmailChannel::new("bad", &smtp, &["a@b.c".into()]).is_err());
    let smtp = Smtp {
        from: "a@b.c".into(),
        ..smtp
    };
    assert!(EmailChannel::new("nobody", &smtp, &[]).is_err());
    let unreachable = EmailChannel::new("down", &smtp, &["a@b.c".into()]).unwrap();
    assert_eq!(
        unreachable
            .send(&note(Severity::Info, None, "x"))
            .await
            .unwrap_err()
            .kind(),
        hostrix_core::ErrorKind::Unavailable
    );
}

/// Answers only once `held` is let go.
#[derive(Debug)]
struct Slow(Arc<tokio::sync::Semaphore>);

#[async_trait]
impl Channel for Slow {
    fn name(&self) -> &str {
        "slow"
    }

    async fn send(&self, _notification: &Notification) -> HostrixResult<()> {
        let _held = self.0.acquire().await;
        Ok(())
    }
}

#[tokio::test]
async fn a_slow_channel_does_not_hold_the_others() {
    let held = Arc::new(tokio::sync::Semaphore::new(0));
    let phone = recorder("phone");
    let channels: Vec<Arc<dyn Channel>> = vec![Arc::new(Slow(held.clone())), phone.clone()];
    let alerter = Alerter::new("vps-1", channels, vec![], Duration::ZERO).unwrap();
    let (deliveries, ()) = tokio::join!(alerter.test(), async {
        while phone.got.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        held.add_permits(1);
    });
    let names: Vec<_> = deliveries.iter().map(|d| d.channel.as_str()).collect();
    assert_eq!(names, ["slow", "phone"], "in their order");
}

#[tokio::test]
async fn the_address_of_a_webhook_is_not_in_its_error() {
    // A port held, where nobody listens.
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let url = format!("http://{}/services/T0/S3CR3T", held.local_addr().unwrap());
    let channel = WebhookChannel::new("team", &url, WebhookFormat::Slack, None).unwrap();
    let error = channel
        .send(&note(Severity::Info, None, "hello"))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the webhook team could not be reached: Connection refused"),
        "{error}"
    );
    assert!(!error.contains("S3CR3T"), "{error}");
}
