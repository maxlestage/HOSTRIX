use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use hostrix_contracts::events::NoEvents;
use hostrix_contracts::model::{
    Artifact, ExecutionMode, InstanceSpec, InstanceState, InstanceStatus, ResourceLimits,
};
use hostrix_contracts::ports::{NullLogs, Runtime};
use hostrix_core::clock::ManualClock;
use hostrix_core::id::{AppId, BuildId, ReleaseId};
use hostrix_runtime::MemoryRuntime;

use super::*;

/// An instance `runtime` started.
async fn running(runtime: Arc<dyn Runtime>) -> (Instances, InstanceId) {
    let clock = Arc::new(ManualClock::default());
    let instances = Instances::new(runtime, Arc::new(NoEvents), clock);
    let spec = InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app: AppId::new(),
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "/x".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("x".into()),
        },
        env: BTreeMap::new(),
        port: 41000,
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    };
    let instance = spec.instance;
    instances.start(&spec, &NullLogs).await.unwrap();
    (instances, instance)
}

/// A runtime whose instances have rights of their own, and that cannot run a
/// command with them.
struct Apart(Arc<MemoryRuntime>);

#[async_trait::async_trait]
impl Runtime for Apart {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn hostrix_contracts::ports::LogSink,
    ) -> HostrixResult<InstanceStatus> {
        self.0.start(spec, logs).await
    }

    async fn stop(&self, instance: InstanceId, grace: u32) -> HostrixResult<InstanceStatus> {
        self.0.stop(instance, grace).await
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.0.status(instance).await
    }
}

#[tokio::test]
async fn a_command_never_takes_the_rights_of_hostrix() {
    let dir = tempfile::tempdir().unwrap();
    let wrote = dir.path().join("wrote");
    let check = HealthCheck::Command {
        command: format!("touch {}", wrote.display()),
    };
    let apart = running(Arc::new(Apart(MemoryRuntime::new()))).await;
    for instance in [Some(apart), None] {
        let context = CommandContext {
            instance,
            ..CommandContext::default()
        };
        let report = probe(&check, 41000, Duration::from_secs(5), &context).await;
        assert!(!report.healthy, "{report:?}");
        assert!(!wrote.exists());
        // It would not pass later: said at once, rather than after its grace.
        let mut never = policy(check.clone());
        never.grace = Duration::from_secs(60);
        let waiting = wait_until_healthy(&never, 41000, &context);
        let said = tokio::time::timeout(Duration::from_secs(5), waiting).await;
        let error = said.expect("at once").unwrap_err();
        assert_eq!(error.kind(), hostrix_core::ErrorKind::NotImplemented);
    }
}

/// A server whose answer can change: the status of every response.
async fn server(status: Arc<AtomicU16>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let status = status.load(Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buffer = [0u8; 512];
                let _ = socket.read(&mut buffer).await;
                if status == 0 {
                    // Never answers.
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return;
                }
                let _ = socket
                    .write_all(
                        format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n").as_bytes(),
                    )
                    .await;
            });
        }
    });
    port
}

fn policy(check: HealthCheck) -> Policy {
    Policy {
        check,
        interval: Duration::from_millis(20),
        timeout: Duration::from_millis(300),
        grace: Duration::from_secs(2),
        healthy_threshold: 1,
        unhealthy_threshold: 2,
        asked: false,
    }
}

fn http(path: &str) -> HealthCheck {
    HealthCheck::Http { path: path.into() }
}

#[tokio::test]
async fn http_checks_read_the_status() {
    let status = Arc::new(AtomicU16::new(200));
    let port = server(Arc::clone(&status)).await;
    let none = CommandContext::default();
    let short = Duration::from_millis(300);
    assert!(probe(&http("/up"), port, short, &none).await.healthy);
    status.store(302, Ordering::SeqCst);
    assert!(
        probe(&http("/up"), port, short, &none).await.healthy,
        "a redirection is well"
    );
    status.store(503, Ordering::SeqCst);
    let report = probe(&http("/up"), port, short, &none).await;
    assert!(!report.healthy);
    assert_eq!(report.detail.as_deref(), Some("GET /up answered 503"));
    status.store(0, Ordering::SeqCst);
    let report = probe(&http("/up"), port, short, &none).await;
    assert!(report.detail.unwrap().contains("no answer within 300 ms"));
    assert!(report.latency_ms >= 300);
}

#[tokio::test]
async fn an_answer_in_two_parts_is_not_cut() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 1024]).await.unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stream.write_all(b"the page").await?;
        }
        std::io::Result::Ok(())
    });
    let timeout = Duration::from_secs(5);
    let report = probe(&http("/"), port, timeout, &CommandContext::default()).await;
    assert!(report.healthy, "{report:?}");
    app.await.unwrap().unwrap();
}

#[tokio::test]
async fn tcp_and_command_checks() {
    let port = server(Arc::new(AtomicU16::new(200))).await;
    let none = CommandContext::default();
    let short = Duration::from_millis(500);
    assert!(probe(&HealthCheck::Tcp, port, short, &none).await.healthy);
    // Held without listening: no other test takes it meanwhile.
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let closed = held.local_addr().unwrap().port();
    assert!(!probe(&HealthCheck::Tcp, closed, short, &none).await.healthy);

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ready"), "").unwrap();
    let (instances, instance) = running(MemoryRuntime::new()).await;
    let context = CommandContext {
        instance: Some((instances, instance)),
        dir: Some(dir.path().to_path_buf()),
        env: BTreeMap::from([("WANTED".to_owned(), "41000".to_owned())]),
    };
    let check = |text: &str| HealthCheck::Command {
        command: text.into(),
    };
    assert!(
        probe(
            &check("test -f ready && [ \"$PORT\" = 41000 ]"),
            41000,
            short,
            &context
        )
        .await
        .healthy
    );
    let report = probe(
        &check("echo database down >&2; exit 2"),
        41000,
        short,
        &context,
    )
    .await;
    assert_eq!(
        report.detail.as_deref(),
        Some("the check exited with 2: database down")
    );
    let report = probe(
        &check("sleep 5"),
        41000,
        Duration::from_millis(200),
        &context,
    )
    .await;
    assert!(report.detail.unwrap().contains("no answer within"));
}

#[tokio::test]
async fn at_start_the_threshold_must_be_met_within_the_grace() {
    let status = Arc::new(AtomicU16::new(503));
    let port = server(Arc::clone(&status)).await;
    let mut slow = policy(http("/"));
    slow.healthy_threshold = 3;
    let flip = {
        let status = Arc::clone(&status);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            status.store(200, Ordering::SeqCst);
        })
    };
    let took = wait_until_healthy(&slow, port, &CommandContext::default())
        .await
        .unwrap();
    assert!(took >= Duration::from_millis(150));
    flip.await.unwrap();

    status.store(500, Ordering::SeqCst);
    let mut short = policy(http("/health"));
    short.grace = Duration::from_millis(200);
    let error = wait_until_healthy(&short, port, &CommandContext::default())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("GET /health answered 500"),
        "the last reason is said: {error}"
    );
}

#[test]
fn verdicts_follow_the_thresholds() {
    let mut rules = policy(HealthCheck::Tcp);
    rules.healthy_threshold = 2;
    rules.unhealthy_threshold = 3;
    let mut verdict = Verdict::healthy();
    assert_eq!(verdict.record(false, &rules), None);
    assert_eq!(
        verdict.record(false, &rules),
        None,
        "two failures are not enough"
    );
    assert_eq!(verdict.record(true, &rules), None);
    assert_eq!(
        verdict.record(false, &rules),
        None,
        "a success resets the count"
    );
    assert_eq!(verdict.record(false, &rules), None);
    assert_eq!(verdict.record(false, &rules), Some(false));
    assert!(!verdict.is_healthy());
    assert_eq!(verdict.record(true, &rules), None);
    assert_eq!(verdict.record(true, &rules), Some(true));
}

#[tokio::test]
async fn an_instance_is_watched_until_it_stops() {
    let status = Arc::new(AtomicU16::new(200));
    let port = server(Arc::clone(&status)).await;
    let instances = Instances::new(
        MemoryRuntime::new(),
        Arc::new(NoEvents),
        Arc::new(ManualClock::default()),
    );
    let spec = InstanceSpec {
        listens: None,
        placement: Default::default(),
        instance: InstanceId::new(),
        app: AppId::new(),
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: "/x".into(),
            sha256: "0".repeat(64),
            mode: ExecutionMode::Native,
            start_command: Some("x".into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    };
    instances.start(&spec, &NullLogs).await.unwrap();
    instances.health(spec.instance, true).unwrap();
    let watcher = watch(
        instances.clone(),
        spec.instance,
        port,
        policy(http("/")),
        CommandContext::default(),
    );

    status.store(503, Ordering::SeqCst);
    instances
        .wait_for(
            spec.instance,
            InstanceState::Unhealthy,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
    status.store(200, Ordering::SeqCst);
    instances
        .wait_for(
            spec.instance,
            InstanceState::Running,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
    instances
        .stop(spec.instance, Duration::from_secs(1))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), watcher)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_port_of_the_core_is_served() {
    let port = server(Arc::new(AtomicU16::new(204))).await;
    let report = LocalChecker::default()
        .check(&http("/"), port)
        .await
        .unwrap();
    assert!(report.healthy);
}

#[test]
fn a_policy_comes_from_the_plan() {
    let plan = HealthPlan {
        check: HealthCheck::Tcp,
        interval_secs: 10,
        timeout_secs: 3,
        grace_secs: 60,
        healthy_threshold: 2,
        unhealthy_threshold: 5,
    };
    let policy = Policy::from(&plan);
    assert_eq!(policy.interval, Duration::from_secs(10));
    assert_eq!(
        (policy.healthy_threshold, policy.unhealthy_threshold),
        (2, 5)
    );
}

/// As Docker does when nothing listens in the container.
#[tokio::test]
async fn a_port_held_open_by_an_engine_is_not_an_application() {
    let engine = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = engine.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = engine.accept().await {
            drop(stream);
        }
    });
    let error = tcp(port, true).await.unwrap_err();
    assert!(error.contains("0.0.0.0"), "{error}");
    // A native instance has nobody in its place.
    tcp(port, false).await.unwrap();

    // One that waits for a question, one that speaks first.
    for greeting in [None, Some(b"220 ready\r\n")] {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = server.accept().await.unwrap();
            if let Some(greeting) = greeting {
                stream.write_all(greeting).await.unwrap();
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        tcp(port, true).await.unwrap();
    }
}

/// A server that opens its port `hangs` times without a word, then answers.
async fn hesitant(hangs: usize) -> u16 {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut asked = 0;
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut question = [0u8; 1024];
            // The check of the port asks nothing.
            if stream.read(&mut question).await.unwrap_or(0) == 0 {
                continue;
            }
            asked += 1;
            if asked > hangs {
                let _ = stream.write_all(b"HTTP/1.1 500 Oops\r\n\r\n").await;
            }
        }
    });
    port
}

#[tokio::test]
async fn a_new_release_is_asked_something_once_its_port_is_open() {
    let none = CommandContext::default();
    let mut rules = policy(HealthCheck::Tcp);
    rules.grace = Duration::from_secs(20);
    rules.interval = Duration::from_millis(10);
    // Whatever it answers.
    rules.asked = true;
    wait_until_healthy(&rules, hesitant(3).await, &none)
        .await
        .unwrap();
    // One that always hangs up speaks otherwise.
    wait_until_healthy(&rules, hesitant(1000).await, &none)
        .await
        .unwrap();
    // Unless it takes longer than it has.
    rules.grace = Duration::from_millis(30);
    let error = wait_until_healthy(&rules, hesitant(1000).await, &none)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("hangs up"), "{error}");
    rules.asked = false;
    wait_until_healthy(&rules, hesitant(1000).await, &none)
        .await
        .unwrap();
}
