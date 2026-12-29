use std::collections::BTreeMap;

use hostrix_container::{ContainerRuntime, ContainerStats, MemoryEngine};
use hostrix_contracts::model::{Artifact, InstanceSpec, ResourceLimits};
use hostrix_contracts::ports::NullLogs;
use hostrix_contracts::usage::Measures as _;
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
        listens: None,
        placement: Default::default(),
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
    // What was measured is to be counted, for as long as it was measured.
    let counted = metrics.take(Some(api));
    let [counted] = &counted[..] else {
        panic!("{counted:?}");
    };
    // A first sample stands for 15 s.
    assert_eq!(counted.secs, 15);
    let cpu = counted.quantities.cpu_milli_secs;
    assert!((3750..=3900).contains(&cpu), "{cpu}");
    assert!(metrics.take(Some(api)).is_empty(), "given once");
    metrics.put_back(*counted);
    assert_eq!(metrics.take(None).len(), 2);
    metrics.sample().await;
    metrics.forget(shop);
    assert!(metrics.take(Some(shop)).is_empty());
    assert!(metrics.app(shop, Duration::from_secs(60)).latest.is_none());
    instances
        .stop_app(api, Duration::from_secs(1))
        .await
        .unwrap();
}

#[test]
fn volumes_count_while_nothing_runs() {
    let app = AppId::new();
    let mut metered = crate::metered::Metered::default();
    metered.kept(app, Utc::now(), 3 << 20, 300.0);
    // Nobody was looking for an hour.
    metered.kept(app, Utc::now(), 3 << 20, 3600.0);
    let dir = tempfile::tempdir().unwrap();
    let metrics = Metrics::new(
        Box::new(Fake {
            cpu: Arc::default(),
            processes: Arc::default(),
        }),
        Instances::new(
            hostrix_runtime::MemoryRuntime::new(),
            hostrix_events::EventBus::new(16, 16),
            Arc::new(SystemClock),
        ),
        None,
        None,
        dir.path(),
    );
    *metrics.metered.lock().unwrap() = metered;
    let kept: i64 = metrics
        .take(None)
        .iter()
        .map(|m| m.quantities.disk_mib_secs)
        .sum();
    assert_eq!(kept, 3 * (300 + 900));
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

fn at(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, day, hour, minute, 0)
        .single()
        .unwrap()
}

fn measured(at: DateTime<Utc>, instances: usize, cpu: f64, memory: u64) -> AppSample {
    AppSample {
        at,
        instances,
        cpu_percent: cpu,
        memory_bytes: memory,
        disk_bytes: memory * 10,
        net_rx_per_sec: Some(100),
        net_tx_per_sec: None,
        beside: Default::default(),
    }
}

fn asked(at: DateTime<Utc>, ok: u64, failed: u64) -> TrafficSample {
    let mut counted = AppTraffic::default();
    for _ in 0..ok {
        counted.count(200, Duration::from_millis(20), false);
    }
    for _ in 0..failed {
        counted.count(502, Duration::from_millis(900), true);
    }
    TrafficSample {
        at,
        seconds: 15.0,
        counted,
    }
}

#[test]
fn what_is_measured_adds_up_by_the_hour_then_by_the_day() {
    use crate::usage::{Gathering, gather, together};

    let app = AppId::new();
    let mut gathering = Gathering::default();
    // Two measures in one hour, one in the next, one the day after.
    gathering.measured(app, &measured(at(20, 10, 5), 1, 50.0, 1000), 15.0);
    gathering.measured(app, &measured(at(20, 10, 35), 3, 150.0, 3000), 15.0);
    gathering.measured(app, &measured(at(20, 11, 0), 2, 10.0, 500), 15.0);
    gathering.measured(app, &measured(at(21, 0, 0), 1, 20.0, 800), 30.0);
    // Requests: some in the first hour, some while nothing ran.
    gathering.asked(app, &asked(at(20, 10, 59), 90, 10));
    gathering.asked(app, &asked(at(20, 23, 30), 0, 4));
    gathering.asked(app, &asked(at(20, 23, 45), 0, 0));
    let other = AppId::new();
    gathering.measured(other, &measured(at(20, 10, 0), 1, 1.0, 1), 15.0);
    gathering.forget(other);

    let hours = gathering.take();
    assert!(gathering.take().is_empty(), "taken once");
    assert_eq!(
        hours.iter().map(|h| h.hour).collect::<Vec<_>>(),
        [at(20, 10, 0), at(20, 11, 0), at(20, 23, 0), at(21, 0, 0)]
    );

    let by_hour = gather(&hours, Step::Hour);
    assert_eq!(by_hour.len(), 4);
    let ten = &by_hour[0];
    assert_eq!((ten.at, ten.hours, ten.samples), (at(20, 10, 0), 1, 2));
    assert_eq!((ten.instances_avg, ten.instances_max), (2.0, 3));
    assert_eq!((ten.cpu_percent_avg, ten.cpu_percent_max), (100.0, 150.0));
    assert_eq!((ten.memory_bytes_avg, ten.memory_bytes_max), (2000, 3000));
    assert_eq!(ten.disk_bytes, 30_000, "the last measured");
    // 100 bytes a second, over two measures of 15 seconds.
    assert_eq!((ten.net_rx_bytes, ten.net_tx_bytes), (3000, 0));
    assert_eq!((ten.requests, ten.errors, ten.unanswered), (100, 10, 10));
    assert_eq!(ten.availability_percent, Some(90.0));
    assert_eq!((ten.p50_ms, ten.p95_ms), (Some(25), Some(1000)));
    // An hour with requests and nothing running: no average invented.
    let night = &by_hour[2];
    assert_eq!(
        (night.samples, night.cpu_percent_avg, night.disk_bytes),
        (0, 0.0, 0)
    );
    assert_eq!((night.requests, night.availability_percent), (4, Some(0.0)));
    // An hour without requests says nothing of the availability.
    assert_eq!(by_hour[1].availability_percent, None);
    assert_eq!(by_hour[1].p95_ms, None);

    let by_day = gather(&hours, Step::Day);
    assert_eq!(by_day.len(), 2);
    let first = &by_day[0];
    assert_eq!((first.at, first.hours, first.samples), (at(20, 0, 0), 3, 3));
    assert_eq!(first.cpu_percent_avg, 70.0);
    assert_eq!(first.cpu_percent_max, 150.0);
    assert_eq!(first.disk_bytes, 5000, "of the last hour that measured");
    assert_eq!((first.requests, first.errors), (104, 14));
    assert_eq!(by_day[1].net_rx_bytes, 3000, "30 seconds at 100 a second");

    let all = together(at(20, 0, 0), &hours).unwrap();
    assert_eq!((all.hours, all.samples, all.requests), (4, 4, 104));
    assert_eq!(together(at(20, 0, 0), &[]), None);

    // What could not be written comes back under what was gathered since.
    let mut gathering = Gathering::default();
    gathering.measured(app, &measured(at(20, 10, 40), 5, 10.0, 100), 15.0);
    gathering.put_back(hours[0].clone());
    gathering.put_back(hours[1].clone());
    let back = gather(&gathering.take(), Step::Hour);
    assert_eq!((back[0].samples, back[0].instances_max), (3, 5));
    assert_eq!(back[0].disk_bytes, 1000, "the latest measure");
    assert_eq!(back[1].samples, 1);
}

#[tokio::test]
async fn the_hours_of_use_are_written_and_survive_a_restart() {
    use hostrix_database::stores::{NewApp, Stores};
    use hostrix_database::{Database, DatabaseOptions, migrations};

    let dir = tempfile::tempdir().unwrap();
    let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    options.sync = false;
    let db = Database::open(options).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(SystemClock));
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let gone = stores.apps().create(NewApp::new("gone")).await.unwrap().id;

    // A process of the application, measured as the test says.
    let clock: Arc<dyn hostrix_core::clock::Clock> = Arc::new(SystemClock);
    let native = hostrix_native::NativeRuntime::new(dir.path().join("logs"), Arc::clone(&clock));
    let instances = Instances::new(
        Arc::new(native),
        hostrix_events::EventBus::new(16, 16),
        clock,
    );
    // It runs a release of production, as the database knows.
    let production = stores.environments().production(shop).await.unwrap().id;
    let build = stores.builds().create(shop, &"0".repeat(40)).await.unwrap();
    let mut starting = spec(
        shop,
        43510,
        ExecutionMode::Native,
        &dir.path().display().to_string(),
        "exec sleep 30",
    );
    starting.artifact.build = build.id;
    stores
        .builds()
        .finish(build.id, Ok(&starting.artifact))
        .await
        .unwrap();
    starting.release = stores
        .releases()
        .create(production, build.id, &serde_json::json!({}))
        .await
        .unwrap()
        .id;
    let process = instances.start(&starting, &NullLogs).await.unwrap();
    let pid: u32 = process.status.handle.unwrap().parse().unwrap();
    let processes = Arc::new(Mutex::new(HashMap::from([(
        pid,
        ProcessUse {
            cpu_percent: 40.0,
            memory_bytes: 4096,
        },
    )])));
    let proxy = Counting::default();
    let start = |keep: bool| {
        let metrics = Metrics::new(
            Box::new(Fake {
                cpu: Arc::default(),
                processes: processes.clone(),
            }),
            instances.clone(),
            None,
            None,
            dir.path(),
        )
        .with_proxy(Arc::new(proxy.clone()));
        if keep {
            metrics.with_history(stores.clone(), 30)
        } else {
            metrics
        }
    };
    let (since, until) = (
        usage::hour_of(Utc::now()) - chrono::Duration::hours(1),
        Utc::now() + chrono::Duration::hours(2),
    );

    // Not kept: said so, and nothing piles up.
    let forgetful = start(false);
    forgetful.sample().await;
    assert_eq!(
        forgetful
            .usage(shop, since, until, Step::Hour)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        forgetful.peaks(production, since, until).await.unwrap(),
        None
    );
    forgetful.keep_usage().await.unwrap();

    let metrics = start(true);
    metrics.sample().await;
    proxy.answered(shop, 200, 4, false);
    proxy.answered(shop, 503, 4, true);
    proxy.answered(gone, 200, 4, false);
    processes.lock().unwrap().get_mut(&pid).unwrap().cpu_percent = 60.0;
    metrics.sample().await;
    // An application deleted before its hour is written: nothing kept,
    // and the others are written all the same.
    stores.apps().delete(gone).await.unwrap();
    let history = metrics
        .usage(shop, since, until, Step::Hour)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (history.by, history.since, history.until),
        (Step::Hour, since, until)
    );
    // The hour may turn between the two samples: the total says it all.
    let total = history.total.unwrap();
    assert_eq!(total.samples, 2);
    assert_eq!((total.cpu_percent_avg, total.cpu_percent_max), (50.0, 60.0));
    assert_eq!((total.memory_bytes_avg, total.instances_max), (4096, 1));
    assert_eq!((total.requests, total.errors, total.unanswered), (2, 1, 1));
    assert_eq!(total.availability_percent, Some(50.0));
    assert!((1..=2).contains(&history.points.len()));
    assert!(
        metrics
            .usage(gone, since, until, Step::Hour)
            .await
            .unwrap()
            .unwrap()
            .points
            .is_empty()
    );
    // What its one instance took by itself, for its environment.
    let observed = observe(
        &metrics
            .peaks(production, since, until)
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!((observed.samples, observed.instances_max), (2, 1));
    assert_eq!(
        (observed.cpu_peak_millis, observed.cpu_avg_millis),
        (600, 500)
    );
    assert_eq!(observed.memory_peak_mib, 1, "4096 bytes, rounded up");
    // Asked twice, written once.
    let again = metrics
        .usage(shop, since, until, Step::Day)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.total.unwrap().samples, 2);

    // Written from several places at once (the loop, the API): each
    // measure is counted once.
    for _ in 0..6 {
        metrics.sample().await;
    }
    let asking = |by| metrics.usage(shop, since, until, by);
    let (a, b, c, d) = tokio::join!(
        asking(Step::Hour),
        asking(Step::Day),
        metrics.keep_usage(),
        asking(Step::Hour)
    );
    c.unwrap();
    for history in [a, b, d] {
        assert!(history.unwrap().unwrap().total.unwrap().samples <= 8);
    }
    let after = asking(Step::Hour).await.unwrap().unwrap().total.unwrap();
    assert_eq!(after.samples, 8);
    processes.lock().unwrap().get_mut(&pid).unwrap().cpu_percent = 60.0;

    // HOSTRIX restarts: what it measures next adds to the same hours.
    drop(metrics);
    let restarted = start(true);
    restarted.sample().await;
    proxy.answered(shop, 200, 4, false);
    restarted.sample().await;
    let total = restarted
        .usage(shop, since, until, Step::Hour)
        .await
        .unwrap()
        .unwrap()
        .total
        .unwrap();
    assert_eq!((total.samples, total.requests, total.errors), (10, 3, 1));
    assert_eq!(total.cpu_percent_max, 60.0);
    let observed = observe(
        &restarted
            .peaks(production, since, until)
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!((observed.samples, observed.cpu_peak_millis), (10, 600));

    // Forgotten with its application.
    restarted.sample().await;
    restarted.forget(shop);
    stores.apps().delete(shop).await.unwrap();
    restarted.keep_usage().await.unwrap();
    assert!(
        stores
            .usage()
            .of(shop, since, until)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        stores
            .peaks()
            .of(production, since, until)
            .await
            .unwrap()
            .is_empty()
    );
    instances
        .stop(process.id, Duration::from_secs(1))
        .await
        .unwrap();
}

#[test]
fn an_environment_given_too_much_is_told_what_to_take_instead() {
    use crate::advice::{Finding, Saving};
    use hostrix_core::id::EnvironmentId;
    use hostrix_database::models::InstancePeak;

    const MIB: i64 = 1 << 20;
    let (app, environment) = (AppId::new(), EnvironmentId::new());
    // An hour: so many instances, each measured four times, the highest
    // and the average of one in MiB and thousandths of a CPU.
    let hour = |h: i64, instances: i64, memory: (i64, i64), cpu: (i64, i64)| InstancePeak {
        samples: 4,
        instance_samples: 4 * instances,
        instances_max: instances,
        cpu_milli_sum: 4 * instances * cpu.1,
        cpu_milli_peak: cpu.0,
        memory_sum: 4 * instances * memory.1 * MIB,
        memory_peak: memory.0 * MIB,
        ..InstancePeak::nothing(app, environment, at(1, 0, 0) + chrono::Duration::hours(h))
    };
    let days = |instances: i64, memory: (i64, i64), cpu: (i64, i64)| -> Vec<InstancePeak> {
        (0..48).map(|h| hour(h, instances, memory, cpu)).collect()
    };
    let given = |instances, memory_mib, cpu_millis| Allocation {
        instances,
        memory_mib,
        cpu_millis,
    };
    let policy = Policy::default();

    // What the hours say together: the highest of one instance, rounded
    // up, and the average of one.
    let mut hours = days(2, (100, 80), (120, 40));
    hours[7] = hour(7, 3, (141, 80), (260, 40));
    hours.push(InstancePeak::nothing(app, environment, at(9, 0, 0)));
    let observed = observe(&hours);
    assert_eq!(
        (observed.hours, observed.samples, observed.instances_max),
        (48, 192, 3)
    );
    assert_eq!(
        (observed.memory_peak_mib, observed.memory_avg_mib),
        (141, 80)
    );
    assert_eq!(
        (observed.cpu_peak_millis, observed.cpu_avg_millis),
        (260, 40)
    );
    assert_eq!(observe(&[]), Observed::default());

    // Given 1024 MiB and a whole CPU, taking 141 MiB and a quarter of one:
    // sized on the highest plus 30 %, rounded up.
    let advice = advise(given(3, Some(1024), Some(1000)), observed, &policy);
    assert!(advice.enough && advice.over_allocated);
    assert_eq!(advice.proposed, given(3, Some(192), Some(350)));
    assert_eq!(advice.changes.len(), 2);
    assert!(
        advice
            .changes
            .iter()
            .all(|c| c.finding == Finding::OverAllocated)
    );
    assert!(
        advice.changes[0].why.contains("141 MiB of the 1024"),
        "{}",
        advice.changes[0].why
    );
    assert_eq!(
        advice.saving,
        Saving {
            memory_mib: 3 * (1024 - 192),
            cpu_millis: 3 * 650
        }
    );
    assert_eq!(advice.id, "3x1024m/1000c>3x192m/350c");
    assert_eq!(advice.note, None);

    // Too little measured: nothing proposed, and why.
    let young = observe(&hours[..5]);
    let advice = advise(given(3, Some(1024), Some(1000)), young, &policy);
    assert!(!advice.enough && advice.changes.is_empty() && !advice.over_allocated);
    assert_eq!(advice.proposed, advice.current);
    assert_eq!(advice.saving, Saving::default());
    assert!(
        advice
            .note
            .unwrap()
            .contains("5 hour(s) measured, 24 needed")
    );

    // What fits is left alone: lowering must free a fifth at least.
    let fits = observe(&days(1, (300, 200), (300, 100)));
    let advice = advise(given(1, Some(448), Some(450)), fits, &policy);
    assert!(advice.changes.is_empty() && !advice.over_allocated);
    assert_eq!(
        advice.note.as_deref(),
        Some("what it is given fits what it took")
    );
    assert_eq!(advice.id, "1x448m/450c>1x448m/450c");

    // Nearly at its limit: more is proposed, which costs.
    let tight = observe(&days(2, (500, 400), (100, 50)));
    let advice = advise(given(2, Some(512), None), tight, &policy);
    assert!(!advice.over_allocated);
    assert_eq!(advice.changes[0].finding, Finding::Tight);
    assert_eq!(advice.proposed, given(2, Some(656), None));
    assert_eq!(advice.saving.memory_mib, -288);
    assert_eq!(advice.id, "2x512m/-c>2x656m/-c");

    // Never under the floors, however little it takes.
    let idle = observe(&days(1, (3, 2), (1, 0)));
    let advice = advise(given(1, Some(256), Some(500)), idle, &policy);
    assert_eq!(advice.proposed, given(1, Some(32), Some(50)));

    // No limit: nothing to size.
    let advice = advise(given(1, None, None), idle, &policy);
    assert!(advice.changes.is_empty());
    assert!(advice.note.unwrap().contains("no limit"));

    // Several instances nearly idle, with nothing to lower on each: one
    // fewer, and what one instance is given is what is freed.
    let quiet = observe(&days(3, (200, 150), (150, 30)));
    let advice = advise(given(3, Some(288), None), quiet, &policy);
    assert_eq!(advice.proposed, given(2, Some(288), None));
    assert_eq!(advice.changes[0].setting, "instances");
    assert!(advice.over_allocated);
    assert_eq!(
        (advice.saving.memory_mib, advice.saving.cpu_millis),
        (288, 0)
    );
    assert_eq!(advice.id, "3x288m/-c>2x288m/-c");
    // Not under the fewest it keeps, not when it ran more than it is
    // given, not when one is busy at its highest.
    let kept = Policy {
        min_instances: 3,
        ..policy
    };
    assert!(
        advise(given(3, Some(288), None), quiet, &kept)
            .changes
            .is_empty()
    );
    assert!(
        advise(given(2, Some(288), None), quiet, &policy)
            .changes
            .is_empty()
    );
    let busy = observe(&days(3, (200, 150), (450, 30)));
    assert!(
        advise(given(3, Some(288), None), busy, &policy)
            .changes
            .is_empty()
    );
    // With a CPU to lower, that first: one thing at a time.
    let advice = advise(given(3, Some(288), Some(2000)), quiet, &policy);
    assert_eq!(advice.proposed, given(3, Some(288), Some(200)));
    // A single instance stays.
    let alone = observe(&days(1, (200, 150), (20, 5)));
    assert!(
        advise(given(1, Some(288), None), alone, &policy)
            .changes
            .is_empty()
    );
}

#[test]
fn what_each_instance_takes_is_gathered_by_environment() {
    use crate::usage::Gathering;
    use hostrix_core::id::EnvironmentId;

    let app = AppId::new();
    let (production, staging) = (EnvironmentId::new(), EnvironmentId::new());
    let mut gathering = Gathering::default();
    // Two measures of production in one hour, one in the next; staging.
    gathering.instances_measured(
        app,
        production,
        at(20, 10, 5),
        &[(50.0, 1000), (20.0, 3000)],
    );
    gathering.instances_measured(app, production, at(20, 10, 35), &[(80.0, 2000)]);
    gathering.instances_measured(app, production, at(20, 11, 0), &[(10.0, 500)]);
    gathering.instances_measured(app, staging, at(20, 10, 5), &[(200.0, 9000)]);
    gathering.instances_measured(app, staging, at(20, 10, 6), &[]);
    let peaks = gathering.take_peaks();
    assert!(gathering.take_peaks().is_empty(), "taken once");
    assert_eq!(peaks.len(), 3);
    let ten = peaks
        .iter()
        .find(|p| p.environment == production && p.hour == at(20, 10, 0))
        .unwrap();
    assert_eq!(
        (ten.samples, ten.instance_samples, ten.instances_max),
        (2, 3, 2)
    );
    // 50 % of a CPU is 500 thousandths.
    assert_eq!((ten.cpu_milli_sum, ten.cpu_milli_peak), (1500, 800));
    assert_eq!((ten.memory_sum, ten.memory_peak), (6000, 3000));
    let other = peaks.iter().find(|p| p.environment == staging).unwrap();
    assert_eq!(
        (other.samples, other.cpu_milli_peak, other.memory_peak),
        (1, 2000, 9000)
    );

    // What could not be written comes back with what was measured since.
    gathering.instances_measured(app, production, at(20, 10, 50), &[(90.0, 100)]);
    gathering.put_back_peak(ten.clone());
    let back = gathering.take_peaks();
    assert_eq!(
        (back[0].samples, back[0].cpu_milli_peak, back[0].memory_peak),
        (3, 900, 3000)
    );
    // Forgotten with the application.
    gathering.instances_measured(app, production, at(20, 10, 50), &[(90.0, 100)]);
    gathering.forget(app);
    assert!(gathering.take_peaks().is_empty());
}
