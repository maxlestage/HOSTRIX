//! # Hostrix hostrix-metrics
//!
//! What the server and its applications use, measured every
//! [`Metrics::STEP`] and kept a day:
//!
//! - **the server** ([`HostSample`]): CPU, load, memory and swap, the disk
//!   of the data, the network in and out per second;
//! - **each application** ([`AppSample`]): the CPU and memory of its live
//!   instances (a native process with its children, a container from its
//!   engine), the network of its containers, the size of its volumes;
//! - **the requests for each application** ([`TrafficSample`]), as the
//!   proxy counted them ([`Metrics::with_proxy`]): how many per second,
//!   how long until they were answered, how many failed, how available
//!   the application was, and how many requests and upgraded connections
//!   were under way ([`Metrics::traffic`], answered as [`TrafficPoint`]s);
//! - **what each application used over the days** ([`usage`]): the same,
//!   added up hour by hour and written in the database
//!   ([`Metrics::with_history`]), answered by the hour or by the day
//!   ([`Metrics::usage`]);
//! - **what each instance took by itself**, by environment and hour
//!   ([`Metrics::peaks`]), from which [`advice`] says where an environment
//!   is given more than it needs, and what to give it instead.
//!
//! What the system says comes through the [`Probe`] port: [`SystemProbe`]
//! reads it (`sysinfo`), the tests give their own. The history is kept in
//! memory, a ring per series; [`Metrics::host`] and [`Metrics::app`]
//! answer it averaged into at most [`POINTS`] points.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hostrix_container::ContainerEngine;
use hostrix_contracts::model::{AppTraffic, ExecutionMode, LATENCY_OVER_MS};
use hostrix_contracts::ports::Proxy;
use hostrix_core::error::{ErrorKind, HostrixResult};
use hostrix_core::id::{AppId, EnvironmentId, InstanceId, ReleaseId};
use hostrix_database::stores::Stores;
use hostrix_runtime::{Instances, is_alive};
use hostrix_storage::Storage;
use serde::{Deserialize, Serialize};

pub mod advice;
mod metered;
pub mod usage;
pub use advice::{Advice, Allocation, Finding, Observed, Policy, advise, observe, sized};
pub use usage::{Step, UsageHistory, UsagePoint};

/// The most points a history answers.
pub const POINTS: usize = 120;

/// The server at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HostSample {
    /// When.
    pub at: DateTime<Utc>,
    /// CPU used, in percent of all of them.
    pub cpu_percent: f64,
    /// Load average over 1, 5 and 15 minutes.
    pub load: [f64; 3],
    /// Memory used, in bytes.
    pub memory_used: u64,
    /// Memory in all.
    pub memory_total: u64,
    /// Swap used.
    pub swap_used: u64,
    /// Swap in all.
    pub swap_total: u64,
    /// The disk of the data: used.
    pub disk_used: u64,
    /// The disk of the data: in all.
    pub disk_total: u64,
    /// Bytes received per second.
    pub net_rx_per_sec: u64,
    /// Bytes sent per second.
    pub net_tx_per_sec: u64,
}

impl HostSample {
    /// The free space of its disk, in MiB; `None` when unknown.
    pub fn free_disk_mib(&self) -> Option<u64> {
        (self.disk_total > 0).then(|| self.disk_total.saturating_sub(self.disk_used) >> 20)
    }

    /// The memory available, in MiB; `None` when unknown.
    pub fn available_memory_mib(&self) -> Option<u64> {
        (self.memory_total > 0).then(|| self.memory_total.saturating_sub(self.memory_used) >> 20)
    }
}

/// An application at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AppSample {
    /// When.
    pub at: DateTime<Utc>,
    /// Its live instances.
    pub instances: usize,
    /// CPU, in percent of one CPU (200 = two busy).
    pub cpu_percent: f64,
    /// Memory, in bytes.
    pub memory_bytes: u64,
    /// Its volumes, in bytes.
    pub disk_bytes: u64,
    /// Bytes received per second, by its containers.
    pub net_rx_per_sec: Option<u64>,
    /// Bytes sent per second, by its containers.
    pub net_tx_per_sec: Option<u64>,
    /// What its background processes took of all this.
    #[serde(skip)]
    pub beside: Beside,
}

/// What the background processes of an application take: it says nothing of
/// how many web instances are needed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Beside {
    /// How many of them.
    pub instances: usize,
    /// CPU, in percent of one CPU.
    pub cpu_percent: f64,
    /// Memory, in bytes.
    pub memory_bytes: u64,
}

impl Beside {
    fn add(&mut self, cpu_percent: f64, memory_bytes: u64) {
        self.cpu_percent += cpu_percent;
        self.memory_bytes += memory_bytes;
    }
}

/// The requests for an application over a stretch of time, as the proxy
/// counted them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrafficSample {
    /// When it ends.
    pub at: DateTime<Utc>,
    /// The seconds it covers.
    pub seconds: f64,
    /// What was counted over them; under way and upgraded: at their end
    /// (the most at once, for several samples together).
    pub counted: AppTraffic,
}

impl TrafficSample {
    /// Several samples in a row, as one: `None` without any.
    pub fn together(samples: &[TrafficSample]) -> Option<TrafficSample> {
        let last = samples.last()?;
        let mut counted = AppTraffic::default();
        for sample in samples {
            let (under_way, upgraded) = (counted.under_way, counted.upgraded);
            counted = counted.plus(&sample.counted);
            counted.under_way = under_way.max(sample.counted.under_way);
            counted.upgraded = upgraded.max(sample.counted.upgraded);
        }
        Some(TrafficSample {
            at: last.at,
            seconds: samples.iter().map(|s| s.seconds).sum(),
            counted,
        })
    }

    /// What it says, worked out.
    pub fn point(&self) -> TrafficPoint {
        let counted = &self.counted;
        let percentile = |percent| {
            counted
                .percentile_ms(percent)
                .map(|ms| ms.min(LATENCY_OVER_MS))
        };
        #[allow(clippy::cast_precision_loss)]
        let requests_per_sec = if self.seconds > 0.0 {
            counted.requests as f64 / self.seconds
        } else {
            0.0
        };
        TrafficPoint {
            at: self.at,
            seconds: self.seconds,
            requests: counted.requests,
            requests_per_sec,
            by_class: counted.by_class,
            errors: counted.errors(),
            unanswered: counted.unanswered,
            error_percent: counted.error_percent(),
            availability_percent: counted.availability_percent(),
            p50_ms: percentile(50),
            p95_ms: percentile(95),
            p99_ms: percentile(99),
            under_way: counted.under_way,
            upgraded: counted.upgraded,
        }
    }
}

/// The requests for an application over a stretch of time, worked out.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrafficPoint {
    /// When it ends.
    pub at: DateTime<Utc>,
    /// The seconds it covers.
    pub seconds: f64,
    /// The requests answered, or failed.
    pub requests: u64,
    /// The same, per second.
    pub requests_per_sec: f64,
    /// Those answered 1xx, 2xx, 3xx, 4xx and 5xx, in that order.
    pub by_class: [u64; 5],
    /// Those that failed on the side of the application: answered 5xx,
    /// or not answered.
    pub errors: u64,
    /// Among them, those no instance answered (none running, none
    /// reached, none in time).
    pub unanswered: u64,
    /// The share of errors, in percent; `None` without requests.
    pub error_percent: Option<f64>,
    /// The share of requests that did not fail, in percent; `None`
    /// without requests: nothing says whether the application was there.
    pub availability_percent: Option<f64>,
    /// Half the requests were answered (their headers sent) within this
    /// many milliseconds: the upper bound of the bucket it falls in
    /// ([`hostrix_contracts::model::LATENCY_BUCKETS_MS`]), or
    /// [`LATENCY_OVER_MS`] past the last one. `None` without requests.
    pub p50_ms: Option<u64>,
    /// The same for 95 requests in 100.
    pub p95_ms: Option<u64>,
    /// The same for 99 requests in 100.
    pub p99_ms: Option<u64>,
    /// The requests under way at its end (the most at once, over several
    /// samples): asked, their answer not yet sent whole.
    pub under_way: u64,
    /// The upgraded connections (WebSockets) open at its end (the most at
    /// once, over several samples).
    pub upgraded: u64,
}

/// The requests for an application over a window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrafficHistory {
    /// The last sample.
    pub latest: Option<TrafficPoint>,
    /// The whole window as one; `None` when nothing was sampled in it.
    pub window: Option<TrafficPoint>,
    /// The samples of the window, gathered into at most [`POINTS`] points.
    pub points: Vec<TrafficPoint>,
}

/// A process and its children at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProcessUse {
    /// CPU, in percent of one CPU.
    pub cpu_percent: f64,
    /// Memory, in bytes.
    pub memory_bytes: u64,
}

/// What the system says.
pub trait Probe: Send {
    /// The server now; the disk is the one holding `data`.
    fn host(&mut self, data: &Path) -> HostSample;
    /// Each of `pids` with its descendants.
    fn processes(&mut self, pids: &[u32]) -> HashMap<u32, ProcessUse>;
}

/// The system, read by `sysinfo`.
pub struct SystemProbe {
    system: sysinfo::System,
    disks: sysinfo::Disks,
    networks: sysinfo::Networks,
    last_net: Option<(Instant, u64, u64)>,
}

impl std::fmt::Debug for SystemProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemProbe").finish_non_exhaustive()
    }
}

impl SystemProbe {
    /// The system of this server, when it can be read.
    pub fn new() -> Option<Self> {
        Some(SystemProbe {
            system: sysinfo::System::new().ok()?,
            disks: sysinfo::Disks::new_with_refreshed_list().ok()?,
            networks: sysinfo::Networks::new_with_refreshed_list().ok()?,
            last_net: None,
        })
    }

    /// What the machine is: its processor, its system and its kernel, as
    /// they name themselves; empty when they do not.
    pub fn names(&mut self) -> (String, String, String) {
        self.system.refresh_cpu_all();
        let cpu = self.system.cpus().first().map(|c| c.brand().to_owned());
        (
            cpu.unwrap_or_default(),
            sysinfo::System::long_os_version().unwrap_or_default(),
            sysinfo::System::kernel_version().unwrap_or_default(),
        )
    }
}

fn per_sec(bytes: u64, elapsed: Duration) -> u64 {
    let secs = elapsed.as_secs_f64();
    if secs <= 0.0 {
        return 0;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let rate = (bytes as f64 / secs) as u64;
    rate
}

impl Probe for SystemProbe {
    fn host(&mut self, data: &Path) -> HostSample {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.disks.refresh(true);
        self.networks.refresh(true);
        let load = sysinfo::System::load_average().map_or([0.0; 3], |l| [l.one, l.five, l.fifteen]);
        // The disk mounted deepest above the data.
        let disk = self
            .disks
            .iter()
            .filter(|d| data.starts_with(d.mount_point()))
            .max_by_key(|d| d.mount_point().as_os_str().len());
        let (disk_total, disk_used) = disk.map_or((0, 0), |d| {
            (
                d.total_space(),
                d.total_space().saturating_sub(d.available_space()),
            )
        });
        let (rx, tx) = self.networks.iter().fold((0u64, 0u64), |(rx, tx), (_, n)| {
            (rx + n.total_received(), tx + n.total_transmitted())
        });
        let now = Instant::now();
        let (rx_rate, tx_rate) = match self.last_net {
            Some((at, last_rx, last_tx)) => (
                per_sec(rx.saturating_sub(last_rx), now - at),
                per_sec(tx.saturating_sub(last_tx), now - at),
            ),
            None => (0, 0),
        };
        self.last_net = Some((now, rx, tx));
        HostSample {
            at: Utc::now(),
            cpu_percent: f64::from(self.system.global_cpu_usage()),
            load,
            memory_used: self.system.used_memory(),
            memory_total: self.system.total_memory(),
            swap_used: self.system.used_swap(),
            swap_total: self.system.total_swap(),
            disk_used,
            disk_total,
            net_rx_per_sec: rx_rate,
            net_tx_per_sec: tx_rate,
        }
    }

    fn processes(&mut self, pids: &[u32]) -> HashMap<u32, ProcessUse> {
        self.system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory(),
        );
        let processes = self.system.processes();
        let mut found = HashMap::new();
        for root in pids {
            let root_pid = sysinfo::Pid::from_u32(*root);
            if !processes.contains_key(&root_pid) {
                continue;
            }
            let mut total = ProcessUse::default();
            for (pid, process) in processes {
                // The process itself, or one of its descendants.
                let mut at = Some(*pid);
                let mut depth = 0;
                while let Some(current) = at {
                    if current == root_pid {
                        total.cpu_percent += f64::from(process.cpu_usage());
                        total.memory_bytes += process.memory();
                        break;
                    }
                    at = processes.get(&current).and_then(sysinfo::Process::parent);
                    depth += 1;
                    if depth > 64 {
                        break;
                    }
                }
            }
            found.insert(*root, total);
        }
        found
    }
}

/// A day of samples, the oldest going.
#[derive(Debug, Clone)]
struct Ring<T> {
    samples: VecDeque<T>,
    capacity: usize,
}

impl<T: Copy> Ring<T> {
    fn new(capacity: usize) -> Self {
        Ring {
            samples: VecDeque::new(),
            capacity,
        }
    }

    fn push(&mut self, sample: T) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }
}

/// A history: the last sample, and the window averaged into points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct History<T> {
    /// The last sample.
    pub latest: Option<T>,
    /// The samples of the window, averaged into at most [`POINTS`] points.
    pub points: Vec<T>,
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn mean_u64(values: impl Iterator<Item = u64>) -> u64 {
    let (sum, n) = values.fold((0u128, 0u128), |(s, n), v| (s + u128::from(v), n + 1));
    sum.checked_div(n).map_or(0, |m| m as u64)
}

fn mean_f64(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = values.fold((0.0, 0.0), |(s, n), v| (s + v, n + 1.0));
    if n == 0.0 { 0.0 } else { sum / n }
}

trait Average: Sized + Copy {
    fn at(&self) -> DateTime<Utc>;
    fn average(group: &[Self]) -> Self;
}

impl Average for HostSample {
    fn at(&self) -> DateTime<Utc> {
        self.at
    }

    fn average(g: &[Self]) -> Self {
        HostSample {
            at: g[g.len() - 1].at,
            cpu_percent: mean_f64(g.iter().map(|s| s.cpu_percent)),
            load: [0, 1, 2].map(|i| mean_f64(g.iter().map(|s| s.load[i]))),
            memory_used: mean_u64(g.iter().map(|s| s.memory_used)),
            memory_total: g[g.len() - 1].memory_total,
            swap_used: mean_u64(g.iter().map(|s| s.swap_used)),
            swap_total: g[g.len() - 1].swap_total,
            disk_used: g[g.len() - 1].disk_used,
            disk_total: g[g.len() - 1].disk_total,
            net_rx_per_sec: mean_u64(g.iter().map(|s| s.net_rx_per_sec)),
            net_tx_per_sec: mean_u64(g.iter().map(|s| s.net_tx_per_sec)),
        }
    }
}

impl Average for AppSample {
    fn at(&self) -> DateTime<Utc> {
        self.at
    }

    fn average(g: &[Self]) -> Self {
        let net = |f: fn(&AppSample) -> Option<u64>| {
            g.iter()
                .any(|s| f(s).is_some())
                .then(|| mean_u64(g.iter().filter_map(f)))
        };
        AppSample {
            at: g[g.len() - 1].at,
            instances: g[g.len() - 1].instances,
            cpu_percent: mean_f64(g.iter().map(|s| s.cpu_percent)),
            memory_bytes: mean_u64(g.iter().map(|s| s.memory_bytes)),
            disk_bytes: g[g.len() - 1].disk_bytes,
            net_rx_per_sec: net(|s| s.net_rx_per_sec),
            net_tx_per_sec: net(|s| s.net_tx_per_sec),
            beside: Beside {
                instances: g[g.len() - 1].beside.instances,
                cpu_percent: mean_f64(g.iter().map(|s| s.beside.cpu_percent)),
                memory_bytes: mean_u64(g.iter().map(|s| s.beside.memory_bytes)),
            },
        }
    }
}

impl Average for TrafficSample {
    fn at(&self) -> DateTime<Utc> {
        self.at
    }

    fn average(group: &[Self]) -> Self {
        Self::together(group).unwrap_or(group[0])
    }
}

fn history<T: Average>(ring: &Ring<T>, window: Duration) -> History<T> {
    let since = Utc::now() - chrono::Duration::from_std(window).unwrap_or_default();
    let chosen: Vec<T> = ring
        .samples
        .iter()
        .filter(|s| s.at() >= since)
        .copied()
        .collect();
    // Groups of nearly the same size, none of a lone sample.
    let groups = chosen.len().min(POINTS);
    let points = (0..groups)
        .map(|g| T::average(&chosen[g * chosen.len() / groups..(g + 1) * chosen.len() / groups]))
        .collect();
    History {
        latest: ring.samples.back().copied(),
        points,
    }
}

/// The measures of the server and of its applications.
pub struct Metrics {
    probe: Mutex<Box<dyn Probe>>,
    instances: Instances,
    engine: Option<Arc<dyn ContainerEngine>>,
    storage: Option<Storage>,
    data: PathBuf,
    capacity: usize,
    host: Mutex<Ring<HostSample>>,
    apps: Mutex<HashMap<AppId, Ring<AppSample>>>,
    last_net: Mutex<HashMap<InstanceId, (Instant, u64, u64)>>,
    proxy: Option<Arc<dyn Proxy>>,
    traffic: Mutex<HashMap<AppId, Ring<TrafficSample>>>,
    /// What the proxy had counted at the last sample, and when.
    last_traffic: Mutex<Option<(Instant, HashMap<AppId, AppTraffic>)>>,
    /// Where the hours of use are written, and for how long they are kept.
    history: Option<(Stores, chrono::Duration)>,
    gathering: Mutex<usage::Gathering>,
    /// What is to be counted of each application.
    metered: Mutex<metered::Metered>,
    /// When the volumes of those that do not run were last measured.
    last_asleep: Mutex<Option<Instant>>,
    /// One writing at a time: two would read the same hour and each write
    /// it with only its own part added.
    keeping: tokio::sync::Mutex<()>,
    /// The environment of the releases that run; `None`: not known.
    environments: Mutex<HashMap<ReleaseId, Option<EnvironmentId>>>,
    last_sample: Mutex<Option<Instant>>,
    pruned: Mutex<Option<DateTime<Utc>>>,
}

impl std::fmt::Debug for Metrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Metrics")
            .field("data", &self.data)
            .finish_non_exhaustive()
    }
}

impl Metrics {
    /// How often the samples are taken.
    pub const STEP: Duration = Duration::from_secs(15);

    /// Measures with `probe` the instances of `instances` (containers
    /// through `engine`), the volumes of `storage`, the disk of `data`;
    /// a day of samples kept.
    pub fn new(
        probe: Box<dyn Probe>,
        instances: Instances,
        engine: Option<Arc<dyn ContainerEngine>>,
        storage: Option<Storage>,
        data: impl Into<PathBuf>,
    ) -> Self {
        let capacity = usize::try_from(24 * 3600 / Self::STEP.as_secs()).unwrap_or(5760);
        Metrics {
            probe: Mutex::new(probe),
            instances,
            engine,
            storage,
            data: data.into(),
            capacity,
            host: Mutex::new(Ring::new(capacity)),
            apps: Mutex::default(),
            last_net: Mutex::default(),
            proxy: None,
            traffic: Mutex::default(),
            last_traffic: Mutex::default(),
            history: None,
            gathering: Mutex::default(),
            metered: Mutex::default(),
            last_asleep: Mutex::default(),
            keeping: tokio::sync::Mutex::default(),
            environments: Mutex::default(),
            last_sample: Mutex::default(),
            pruned: Mutex::default(),
        }
    }

    /// The same, adding up hour by hour what each application uses and
    /// writing it in `stores`, kept `keep_days` days ([`Metrics::usage`]).
    #[must_use]
    pub fn with_history(mut self, stores: Stores, keep_days: u32) -> Self {
        self.history = Some((stores, chrono::Duration::days(i64::from(keep_days.max(1)))));
        self
    }

    /// The environment `release` is of, asked once.
    async fn environment_of(&self, release: ReleaseId) -> Option<EnvironmentId> {
        let (stores, _) = self.history.as_ref()?;
        let known = self
            .environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&release)
            .copied();
        if let Some(known) = known {
            return known;
        }
        let found = match stores.releases().get(release).await {
            Ok(release) => Some(release.environment),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            // Not answered now: asked again at the next measure.
            Err(_) => return None,
        };
        self.environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(release, found);
        found
    }

    /// What each instance of each environment took, hour by hour, from
    /// `since` to `until`, with what was measured up to now; `None` when
    /// the hours of use are not kept.
    pub async fn peaks(
        &self,
        environment: EnvironmentId,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> HostrixResult<Option<Vec<hostrix_database::models::InstancePeak>>> {
        let Some((stores, _)) = &self.history else {
            return Ok(None);
        };
        self.keep_usage().await?;
        Ok(Some(stores.peaks().of(environment, since, until).await?))
    }

    /// Writes the hours of use gathered since the last time, and forgets
    /// those older than what is kept. What cannot be written now is kept
    /// for the next time.
    pub async fn keep_usage(&self) -> HostrixResult<()> {
        let Some((stores, keep)) = &self.history else {
            return Ok(());
        };
        let _one_at_a_time = self.keeping.lock().await;
        let (gathered, peaks) = {
            let mut gathering = self
                .gathering
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (gathering.take(), gathering.take_peaks())
        };
        let mut failed = None;
        for hour in peaks {
            match stores.peaks().add(&hour).await {
                Ok(_) => {}
                // Deleted since: nothing is kept of it.
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    self.gathering
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .put_back_peak(hour);
                    failed = Some(error);
                }
            }
        }
        for hour in gathered {
            match stores.usage().add(&hour).await {
                Ok(_) => {}
                // Deleted since: nothing is kept of it.
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    self.gathering
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .put_back(hour);
                    failed = Some(error);
                }
            }
        }
        if let Some(error) = failed {
            return Err(error);
        }
        // The old hours go, looked for once an hour.
        let now = usage::hour_of(Utc::now());
        let due = {
            let mut pruned = self.pruned.lock().unwrap_or_else(PoisonError::into_inner);
            let due = *pruned != Some(now);
            *pruned = Some(now);
            due
        };
        if due {
            stores.usage().prune(now - *keep).await?;
            stores.peaks().prune(now - *keep).await?;
        }
        Ok(())
    }

    /// What `app` used from `since` to `until`, a point by hour or by
    /// day, with what was gathered up to now; `None` when the hours of use
    /// are not kept.
    pub async fn usage(
        &self,
        app: AppId,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
        by: Step,
    ) -> HostrixResult<Option<UsageHistory>> {
        let Some((stores, _)) = &self.history else {
            return Ok(None);
        };
        self.keep_usage().await?;
        let rows = stores.usage().of(app, since, until).await?;
        Ok(Some(UsageHistory {
            by,
            since,
            until,
            total: usage::together(since, &rows),
            points: usage::gather(&rows, by),
        }))
    }

    /// The same, keeping also what `proxy` counts of the requests for
    /// each application.
    #[must_use]
    pub fn with_proxy(mut self, proxy: Arc<dyn Proxy>) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// Keeps what the proxy counted since the last sample, for every
    /// application it counts.
    async fn sample_traffic(&self) {
        let Some(proxy) = &self.proxy else { return };
        // A proxy that does not count, or does not answer: nothing kept.
        let Ok(Some(counted)) = proxy.traffic().await else {
            return;
        };
        let (now, at) = (Instant::now(), Utc::now());
        let before = self
            .last_traffic
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace((now, counted.clone()));
        // The first look only says where the counting starts.
        let Some((then, before)) = before else { return };
        let seconds = (now - then).as_secs_f64();
        let mut traffic = self.traffic.lock().unwrap_or_else(PoisonError::into_inner);
        let mut gathering = self
            .gathering
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (app, counted) in counted {
            // Counted from nothing: new to the proxy, or forgotten by it
            // and back since.
            let from = before
                .get(&app)
                .filter(|b| b.requests <= counted.requests)
                .copied()
                .unwrap_or_default();
            let sample = TrafficSample {
                at,
                seconds,
                counted: counted.since(&from),
            };
            if self.history.is_some() {
                gathering.asked(app, &sample);
            }
            self.metered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .asked(app, at, &sample.counted);
            traffic
                .entry(app)
                .or_insert_with(|| Ring::new(self.capacity))
                .push(sample);
        }
    }

    /// Takes a sample of the server, of every application with live
    /// instances, and of the requests the proxy counted.
    pub async fn sample(&self) {
        self.sample_traffic().await;
        let host = self
            .probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .host(&self.data);
        self.host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(host);

        let mut by_app: HashMap<AppId, Vec<hostrix_runtime::Instance>> = HashMap::new();
        for instance in self.instances.all() {
            if is_alive(instance.status.state) {
                by_app.entry(instance.app).or_default().push(instance);
            }
        }
        let pids: Vec<u32> = by_app
            .values()
            .flatten()
            .filter(|i| i.mode == ExecutionMode::Native)
            .filter_map(|i| i.status.handle.as_deref()?.parse().ok())
            .collect();
        let processes = self
            .probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .processes(&pids);
        let now = Utc::now();
        // Only the releases that run are remembered.
        self.environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|release, _| by_app.values().flatten().any(|i| i.release == *release));
        // What a sample stands for: the time since the one before.
        let seconds = {
            let at = Instant::now();
            self.last_sample
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace(at)
                .map_or(Self::STEP, |before| at - before)
                .as_secs_f64()
        };
        self.sample_asleep(now, |app| by_app.contains_key(&app));
        for (app, instances) in by_app {
            let mut sample = AppSample {
                at: now,
                instances: instances.len(),
                cpu_percent: 0.0,
                memory_bytes: 0,
                disk_bytes: self
                    .storage
                    .as_ref()
                    .and_then(|s| s.state(app).ok())
                    .map_or(0, |q| q.used),
                net_rx_per_sec: None,
                net_tx_per_sec: None,
                beside: Beside {
                    instances: instances.iter().filter(|i| i.process.is_some()).count(),
                    ..Beside::default()
                },
            };
            // What each instance took by itself: (release, CPU, memory).
            let mut each = Vec::new();
            for instance in &instances {
                // How much a web instance takes says how many are needed: a
                // background process counts for the application alone.
                let web = instance.process.is_none();
                // On another machine, which measures it.
                if let Some((cpu_percent, memory_bytes)) = self.instances.usage(instance.id) {
                    sample.cpu_percent += cpu_percent;
                    sample.memory_bytes += memory_bytes;
                    if web {
                        each.push((instance.release, cpu_percent, memory_bytes));
                    } else {
                        sample.beside.add(cpu_percent, memory_bytes);
                    }
                    continue;
                }
                let Some(handle) = instance.status.handle.as_deref() else {
                    continue;
                };
                match instance.mode {
                    ExecutionMode::Native => {
                        if let Some(used) = handle.parse().ok().and_then(|p: u32| processes.get(&p))
                        {
                            sample.cpu_percent += used.cpu_percent;
                            sample.memory_bytes += used.memory_bytes;
                            if web {
                                each.push((instance.release, used.cpu_percent, used.memory_bytes));
                            } else {
                                sample.beside.add(used.cpu_percent, used.memory_bytes);
                            }
                        }
                    }
                    ExecutionMode::Container => {
                        let Some(engine) = &self.engine else { continue };
                        let Ok(stats) = engine.stats(handle).await else {
                            continue;
                        };
                        sample.cpu_percent += stats.cpu_percent;
                        sample.memory_bytes += stats.memory_bytes;
                        if web {
                            each.push((instance.release, stats.cpu_percent, stats.memory_bytes));
                        } else {
                            sample.beside.add(stats.cpu_percent, stats.memory_bytes);
                        }
                        let (rx, tx) = self.net_rate(instance.id, stats.rx_bytes, stats.tx_bytes);
                        sample.net_rx_per_sec = Some(sample.net_rx_per_sec.unwrap_or(0) + rx);
                        sample.net_tx_per_sec = Some(sample.net_tx_per_sec.unwrap_or(0) + tx);
                    }
                }
            }
            if self.history.is_some() {
                let mut by_environment: HashMap<EnvironmentId, Vec<(f64, u64)>> = HashMap::new();
                for (release, cpu_percent, memory_bytes) in each {
                    if let Some(environment) = self.environment_of(release).await {
                        by_environment
                            .entry(environment)
                            .or_default()
                            .push((cpu_percent, memory_bytes));
                    }
                }
                let mut gathering = self
                    .gathering
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                gathering.measured(app, &sample, seconds);
                for (environment, instances) in by_environment {
                    gathering.instances_measured(app, environment, now, &instances);
                }
            }
            self.metered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .measured(app, &sample, seconds);
            self.apps
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(app)
                .or_insert_with(|| Ring::new(self.capacity))
                .push(sample);
        }
    }

    /// Measures the volumes of the applications that do not run, from time to
    /// time: their files are gone through.
    fn sample_asleep(&self, now: DateTime<Utc>, runs: impl Fn(AppId) -> bool) {
        let Some(storage) = &self.storage else { return };
        let seconds = {
            let mut last = self
                .last_asleep
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let at = Instant::now();
            let since = last.map(|before| at - before);
            if since.is_some_and(|since| since < Self::STEP * Self::KEEP_EVERY) {
                return;
            }
            *last = Some(at);
            since.unwrap_or_default().as_secs_f64()
        };
        let Ok(all) = storage.check() else { return };
        let mut metered = self.metered.lock().unwrap_or_else(PoisonError::into_inner);
        for (app, state) in all {
            if state.used > 0 && !runs(app) {
                metered.kept(app, now, state.used, seconds);
            }
        }
    }

    /// The bytes per second of an instance, from its totals.
    fn net_rate(&self, instance: InstanceId, rx: u64, tx: u64) -> (u64, u64) {
        let now = Instant::now();
        let mut last = self.last_net.lock().unwrap_or_else(PoisonError::into_inner);
        let rate = match last.get(&instance) {
            Some((at, last_rx, last_tx)) => (
                per_sec(rx.saturating_sub(*last_rx), now - *at),
                per_sec(tx.saturating_sub(*last_tx), now - *at),
            ),
            None => (0, 0),
        };
        last.insert(instance, (now, rx, tx));
        rate
    }

    /// The server over the last `window`.
    pub fn host(&self, window: Duration) -> History<HostSample> {
        history(
            &self.host.lock().unwrap_or_else(PoisonError::into_inner),
            window,
        )
    }

    /// `app` over the last `window`.
    pub fn app(&self, app: AppId, window: Duration) -> History<AppSample> {
        self.apps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&app)
            .map_or(
                History {
                    latest: None,
                    points: Vec::new(),
                },
                |ring| history(ring, window),
            )
    }

    /// The requests for `app` over the last `window`, as the proxy
    /// counted them; `None` when no proxy is listened to.
    pub fn traffic(&self, app: AppId, window: Duration) -> Option<TrafficHistory> {
        self.proxy.as_ref()?;
        let traffic = self.traffic.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(ring) = traffic.get(&app) else {
            return Some(TrafficHistory {
                latest: None,
                window: None,
                points: Vec::new(),
            });
        };
        let since = Utc::now() - chrono::Duration::from_std(window).unwrap_or_default();
        let within: Vec<TrafficSample> = ring
            .samples
            .iter()
            .filter(|s| s.at >= since)
            .copied()
            .collect();
        let gathered = history(ring, window);
        Some(TrafficHistory {
            latest: gathered.latest.map(|s| s.point()),
            window: TrafficSample::together(&within).map(|s| s.point()),
            points: gathered.points.iter().map(TrafficSample::point).collect(),
        })
    }

    /// Forgets `app` (it is deleted).
    pub fn forget(&self, app: AppId) {
        self.apps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&app);
        self.traffic
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&app);
        self.gathering
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .forget(app);
        self.metered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .forget(app);
    }

    /// How many samples between two writings of the hours of use.
    const KEEP_EVERY: u32 = 20;

    /// Samples every [`Metrics::STEP`] until `stop` turns true; the hours
    /// of use are written every five minutes, and when it stops.
    pub async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(Self::STEP);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut sampled = 0;
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            self.sample().await;
            sampled += 1;
            if sampled % Self::KEEP_EVERY == 0
                && let Err(error) = self.keep_usage().await
            {
                tracing::warn!(%error, "the hours of use were not written: kept for the next time");
            }
        }
        if let Err(error) = self.keep_usage().await {
            tracing::warn!(%error, "the last hours of use were not written");
        }
    }
}

#[cfg(test)]
mod tests;
