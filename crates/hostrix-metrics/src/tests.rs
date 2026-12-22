use std::collections::BTreeMap;

use hostrix_container::{ContainerRuntime, ContainerStats, MemoryEngine};
use hostrix_contracts::model::{Artifact, InstanceSpec, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_core::clock::SystemClock;
use hostrix_core::id::{BuildId, ReleaseId};

use super::*;

/// A system that says what it is told.
struct Fake {
    cpu: Arc<Mutex<f64>>,
    processes: Arc<Mutex<HashMap<u32, ProcessUse>>>,
}

impl Probe for Fake {
    fn host(&mut self, _data: &Path) -> HostSample {
        HostSample {
            at: Utc::now(),
            cpu_percent: *self.cpu.lock().unwrap(),
            load: [0.5, 0.4, 0.3],
            memory_used: 1000,
            memory_total: 4000,
            swap_used: 0,
            swap_total: 0,
            disk_used: 10,
            disk_total: 100,
            net_rx_per_sec: 7,
            net_tx_per_sec: 3,
        }
    }

    fn processes(&mut self, pids: &[u32]) -> HashMap<u32, ProcessUse> {
        let known = self.processes.lock().unwrap();
        pids.iter()
            .filter_map(|p| known.get(p).map(|u| (*p, *u)))
            .collect()
    }
}

fn spec(app: AppId, port: u16, mode: ExecutionMode, location: &str, command: &str) -> InstanceSpec {
    InstanceSpec {
        instance: InstanceId::new(),
        app,
        release: ReleaseId::new(),
        artifact: Artifact {
            build: BuildId::new(),
            location: location.into(),
            sha256: "0".repeat(64),
            mode,
            start_command: Some(command.into()),
        },
        port,
        env: BTreeMap::new(),
        limits: ResourceLimits::default(),
        volumes: Vec::new(),
        secrets: Default::default(),
    }
}

#[tokio::test]
async fn the_server_and_each_application_are_measured() {
    let dir = tempfile::tempdir().unwrap();
    let clock: Arc<dyn hostrix_core::clock::Clock> = Arc::new(SystemClock);
    let bus = hostrix_events::EventBus::new(16, 16);
    let engine = MemoryEngine::new();
    engine.add_image("shop:1");
    let native = hostrix_native::NativeRuntime::new(dir.path().join("logs"), Arc::clone(&clock));
    let instances = Instances::new(Arc::new(native), bus, Arc::clone(&clock)).with_containers(
        Arc::new(ContainerRuntime::new(engine.clone(), Arc::clone(&clock))),
    );
    let storage = Storage::new(dir.path().join("volumes"), 1 << 30);

    // A native application, and one in two containers.
    let (api, shop) = (AppId::new(), AppId::new());
    let process = instances
        .start(
            &spec(
                api,
                43500,
                ExecutionMode::Native,
                &dir.path().display().to_string(),
                "exec sleep 30",
            ),
            &NullLogs,
        )
        .await
        .unwrap();
    let pid: u32 = process.status.handle.unwrap().parse().unwrap();
    let mut containers = Vec::new();
    for port in [43501, 43502] {
        let started = instances
            .start(
                &spec(shop, port, ExecutionMode::Container, "shop:1", "./server"),
                &NullLogs,
            )
            .await
            .unwrap();
        containers.push(started.status.handle.unwrap());
    }
    std::fs::write(
        storage.ensure(shop, "data").unwrap().join("f"),
        vec![0u8; 500],
    )
    .unwrap();

    let cpu = Arc::new(Mutex::new(10.0));
    let processes = Arc::new(Mutex::new(HashMap::from([(
        pid,
        ProcessUse {
            cpu_percent: 25.0,
            memory_bytes: 2048,
        },
    )])));
    let metrics = Metrics::new(
        Box::new(Fake {
            cpu: cpu.clone(),
            processes,
        }),
        instances.clone(),
        Some(engine.clone()),
        Some(storage),
        dir.path(),
    );
    for (n, id) in containers.iter().enumerate() {
        engine.set_stats(
            id,
            ContainerStats {
                cpu_percent: 50.0,
                memory_bytes: 1000,
                rx_bytes: 100 * (n as u64 + 1),
                tx_bytes: 10,
            },
        );
    }
    metrics.sample().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    for (n, id) in containers.iter().enumerate() {
        engine.set_stats(
            id,
            ContainerStats {
                cpu_percent: 30.0,
                memory_bytes: 3000,
                rx_bytes: 100 * (n as u64 + 1) + 1000,
                tx_bytes: 10,
            },
        );
    }
    *cpu.lock().unwrap() = 30.0;
    metrics.sample().await;

    let host = metrics.host(Duration::from_secs(3600));
    assert_eq!(host.latest.unwrap().cpu_percent, 30.0);
    assert_eq!(host.points.len(), 2);
    let native = metrics.app(api, Duration::from_secs(3600)).latest.unwrap();
    assert_eq!(
        (native.instances, native.cpu_percent, native.memory_bytes),
        (1, 25.0, 2048)
    );
    assert_eq!(native.net_rx_per_sec, None, "not known for a process");
    let shop_now = metrics.app(shop, Duration::from_secs(3600)).latest.unwrap();
    assert_eq!(
        (
            shop_now.instances,
            shop_now.cpu_percent,
            shop_now.memory_bytes
        ),
        (2, 60.0, 6000)
    );
    assert_eq!(shop_now.disk_bytes, 500);
    // 1000 bytes each in about 0.2 s: thousands per second, two containers.
    let rx = shop_now.net_rx_per_sec.unwrap();
    assert!((4000..=11000).contains(&rx), "{rx}");
    assert_eq!(shop_now.net_tx_per_sec, Some(0));
    assert!(
        metrics
            .app(AppId::new(), Duration::from_secs(60))
            .latest
            .is_none()
    );
    metrics.forget(shop);
    assert!(metrics.app(shop, Duration::from_secs(60)).latest.is_none());
    instances
        .stop_app(api, Duration::from_secs(1))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_day_is_answered_in_at_most_120_points() {
    let dir = tempfile::tempdir().unwrap();
    let cpu = Arc::new(Mutex::new(0.0));
    let instances = Instances::new(
        hostrix_runtime::MemoryRuntime::new(),
        hostrix_events::EventBus::new(16, 16),
        Arc::new(SystemClock),
    );
    let metrics = Metrics::new(
        Box::new(Fake {
            cpu: cpu.clone(),
            processes: Arc::default(),
        }),
        instances,
        None,
        None,
        dir.path(),
    );
    for n in 0..1000 {
        *cpu.lock().unwrap() = f64::from(n % 2) * 100.0;
        metrics.sample().await;
    }
    let day = metrics.host(Duration::from_secs(86_400));
    assert!(day.points.len() <= POINTS, "{}", day.points.len());
    assert!(day.points.len() >= 100);
    // Averaged: half at 0 %, half at 100 %.
    assert!(
        day.points
            .iter()
            .all(|p| (p.cpu_percent - 50.0).abs() < 10.0)
    );
    assert_eq!(day.points[0].memory_total, 4000);
    assert!(metrics.host(Duration::ZERO).points.len() <= 1);
}

#[test]
fn the_system_of_this_server_is_read() {
    let mut probe = SystemProbe::new().unwrap();
    let host = probe.host(Path::new("/"));
    assert!(host.memory_total > 0 && host.memory_used > 0);
    assert!(host.disk_total > 0, "{host:?}");
    let me = std::process::id();
    let found = probe.processes(&[me, u32::MAX - 7]);
    assert!(found[&me].memory_bytes > 0);
    assert!(!found.contains_key(&(u32::MAX - 7)));
}

/// A proxy that counts what it is told.
#[derive(Default, Clone)]
struct Counting(Arc<Mutex<HashMap<AppId, AppTraffic>>>);

impl Counting {
    fn answered(&self, app: AppId, status: u16, ms: u64, unanswered: bool) {
        self.0.lock().unwrap().entry(app).or_default().count(
            status,
            Duration::from_millis(ms),
            unanswered,
        );
    }
}

#[async_trait::async_trait]
impl Proxy for Counting {
    async fn set_route(
        &self,
        _route: hostrix_contracts::model::Route,
    ) -> hostrix_core::error::HostrixResult<()> {
        Ok(())
    }

    async fn remove_route(&self, _domain: &str) -> hostrix_core::error::HostrixResult<()> {
        Ok(())
    }

    async fn routes(
        &self,
    ) -> hostrix_core::error::HostrixResult<Vec<hostrix_contracts::model::Route>> {
        Ok(Vec::new())
    }

    async fn traffic(
        &self,
    ) -> hostrix_core::error::HostrixResult<Option<HashMap<AppId, AppTraffic>>> {
        Ok(Some(self.0.lock().unwrap().clone()))
    }
}

fn measuring(dir: &Path) -> Metrics {
    let clock: Arc<dyn hostrix_core::clock::Clock> = Arc::new(SystemClock);
    let native = hostrix_native::NativeRuntime::new(dir.join("logs"), Arc::clone(&clock));
    let instances = Instances::new(
        Arc::new(native),
        hostrix_events::EventBus::new(16, 16),
        clock,
    );
    Metrics::new(
        Box::new(Fake {
            cpu: Arc::default(),
            processes: Arc::default(),
        }),
        instances,
        None,
        None,
        dir,
    )
}

#[tokio::test]
async fn the_requests_the_proxy_counted_are_kept_by_application() {
    let dir = tempfile::tempdir().unwrap();
    let hour = Duration::from_secs(3600);
    let (shop, api) = (AppId::new(), AppId::new());
    // Without a proxy to listen to, nothing is said.
    assert_eq!(measuring(dir.path()).traffic(shop, hour), None);

    let proxy = Counting::default();
    let metrics = measuring(dir.path()).with_proxy(Arc::new(proxy.clone()));
    let nothing = TrafficHistory {
        latest: None,
        window: None,
        points: Vec::new(),
    };
    assert_eq!(metrics.traffic(shop, hour), Some(nothing.clone()));

    // What was counted before the first look is where the counting starts.
    for _ in 0..100 {
        proxy.answered(shop, 200, 3, false);
    }
    metrics.sample().await;
    assert_eq!(metrics.traffic(shop, hour), Some(nothing.clone()));

    // Ten requests: eight answered at once, one failed by the instance,
    // one nobody answered; three still under way.
    for _ in 0..8 {
        proxy.answered(shop, 200, 4, false);
    }
    proxy.answered(shop, 500, 400, false);
    proxy.answered(shop, 502, 20_000, true);
    proxy.0.lock().unwrap().get_mut(&shop).unwrap().under_way = 3;
    tokio::time::sleep(Duration::from_millis(20)).await;
    metrics.sample().await;
    let history = metrics.traffic(shop, hour).unwrap();
    let latest = history.latest.unwrap();
    assert_eq!(latest.requests, 10);
    assert_eq!(latest.by_class, [0, 8, 0, 0, 2]);
    assert_eq!((latest.errors, latest.unanswered), (2, 1));
    assert_eq!(latest.error_percent, Some(20.0));
    assert_eq!(latest.availability_percent, Some(80.0));
    assert_eq!(latest.p50_ms, Some(5));
    // Past the last bound, said as one more than it.
    assert_eq!(latest.p95_ms, Some(LATENCY_OVER_MS));
    assert_eq!(latest.under_way, 3);
    assert!(latest.seconds >= 0.02, "{latest:?}");
    assert!((latest.requests_per_sec * latest.seconds - 10.0).abs() < 1e-6);
    assert_eq!(history.window, Some(latest));
    assert_eq!(history.points, [latest]);

    // A quiet step says nothing of the availability; the window still does.
    proxy.0.lock().unwrap().get_mut(&shop).unwrap().under_way = 0;
    metrics.sample().await;
    let history = metrics.traffic(shop, hour).unwrap();
    let quiet = history.latest.unwrap();
    assert_eq!((quiet.requests, quiet.under_way), (0, 0));
    assert_eq!(quiet.availability_percent, None);
    assert_eq!(quiet.p95_ms, None);
    let window = history.window.unwrap();
    assert_eq!((window.requests, window.errors), (10, 2));
    assert_eq!(window.availability_percent, Some(80.0));
    assert_eq!(window.under_way, 3, "the most at once");
    assert_eq!(history.points.len(), 2);

    // An application new to the proxy is counted from nothing; one the
    // proxy forgot and counts again too.
    proxy.answered(api, 404, 8, false);
    *proxy.0.lock().unwrap().get_mut(&shop).unwrap() = AppTraffic::default();
    proxy.answered(shop, 200, 8, false);
    proxy.answered(shop, 200, 8, false);
    metrics.sample().await;
    let api_now = metrics.traffic(api, hour).unwrap().latest.unwrap();
    assert_eq!((api_now.requests, api_now.by_class[3]), (1, 1));
    assert_eq!(api_now.availability_percent, Some(100.0));
    assert_eq!(
        metrics
            .traffic(shop, hour)
            .unwrap()
            .latest
            .unwrap()
            .requests,
        2
    );

    metrics.forget(shop);
    assert_eq!(metrics.traffic(shop, hour), Some(nothing));
}

#[test]
fn samples_of_traffic_add_up() {
    let sample = |requests: u64, failed: u64, under_way: u64| {
        let mut counted = AppTraffic::default();
        for n in 0..requests {
            counted.count(
                if n < failed { 503 } else { 200 },
                Duration::from_millis(40),
                n < failed,
            );
        }
        counted.under_way = under_way;
        counted.upgraded = under_way / 2;
        TrafficSample {
            at: Utc::now(),
            seconds: 15.0,
            counted,
        }
    };
    assert_eq!(TrafficSample::together(&[]), None);
    let together =
        TrafficSample::together(&[sample(30, 0, 4), sample(60, 9, 8), sample(0, 0, 2)]).unwrap();
    let point = together.point();
    assert_eq!(point.seconds, 45.0);
    assert_eq!((point.requests, point.errors, point.unanswered), (90, 9, 9));
    assert_eq!(point.requests_per_sec, 2.0);
    assert_eq!(point.error_percent, Some(10.0));
    assert_eq!(point.availability_percent, Some(90.0));
    assert_eq!((point.p50_ms, point.p99_ms), (Some(50), Some(50)));
    assert_eq!((point.under_way, point.upgraded), (8, 4));
    // Nothing covered: no rate rather than a division by nothing.
    let mut instant = sample(5, 0, 0);
    instant.seconds = 0.0;
    assert_eq!(instant.point().requests_per_sec, 0.0);
}
