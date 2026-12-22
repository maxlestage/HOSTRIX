//! What each application used over the days.
//!
//! The samples of [`crate::Metrics`] live a day, in memory. What they say
//! is also added up **hour by hour** and written in the database
//! ([`hostrix_database::models::AppUsage`]): the CPU, memory and instances
//! of the application (their average and their highest), its volumes, the
//! bytes its containers exchanged, and the requests the proxy counted for
//! it. That survives a restart, and answers "what did this application
//! use last week" by the hour or by the day ([`gather`]).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use hostrix_contracts::model::{LATENCY_OVER_MS, latency_percentile_ms};
use hostrix_core::id::{AppId, EnvironmentId};
use hostrix_database::models::{AppUsage, InstancePeak};
use serde::{Deserialize, Serialize};

use crate::{AppSample, TrafficSample};

/// The start of the hour `at` is in.
pub fn hour_of(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp().div_euclid(3600) * 3600, 0).unwrap_or(at)
}

/// The start of the day (UTC) `at` is in.
pub fn day_of(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp().div_euclid(86_400) * 86_400, 0).unwrap_or(at)
}

fn whole(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn counted(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// What was measured and is not written yet, by application and hour.
#[derive(Debug, Default)]
pub(crate) struct Gathering {
    hours: HashMap<(AppId, DateTime<Utc>), AppUsage>,
    peaks: HashMap<(EnvironmentId, DateTime<Utc>), InstancePeak>,
}

impl Gathering {
    fn hour(&mut self, app: AppId, at: DateTime<Utc>) -> &mut AppUsage {
        let hour = hour_of(at);
        self.hours
            .entry((app, hour))
            .or_insert_with(|| AppUsage::nothing(app, hour))
    }

    /// The instances of `app` were measured: `sample`, which stands for
    /// the `seconds` since the measure before.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn measured(&mut self, app: AppId, sample: &AppSample, seconds: f64) {
        let hour = self.hour(app, sample.at);
        let cpu = (sample.cpu_percent.max(0.0) * 1000.0).round() as i64;
        let bytes = |per_sec: Option<u64>| (per_sec.unwrap_or(0) as f64 * seconds).round() as i64;
        hour.add(&AppUsage {
            samples: 1,
            instances_sum: whole(sample.instances as u64),
            instances_max: whole(sample.instances as u64),
            cpu_milli_sum: cpu,
            cpu_milli_max: cpu,
            memory_sum: whole(sample.memory_bytes),
            memory_max: whole(sample.memory_bytes),
            disk_bytes: whole(sample.disk_bytes),
            net_rx_bytes: bytes(sample.net_rx_per_sec),
            net_tx_bytes: bytes(sample.net_tx_per_sec),
            ..AppUsage::nothing(app, hour.hour)
        });
    }

    /// The instances of `environment` (of `app`) were measured at `at`:
    /// the CPU (in percent of one CPU) and the memory (in bytes) of each.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn instances_measured(
        &mut self,
        app: AppId,
        environment: EnvironmentId,
        at: DateTime<Utc>,
        instances: &[(f64, u64)],
    ) {
        if instances.is_empty() {
            return;
        }
        let hour = hour_of(at);
        // A percent of one CPU is ten thousandths of a CPU.
        let millis = |cpu_percent: f64| (cpu_percent.max(0.0) * 10.0).round() as i64;
        let measured = InstancePeak {
            samples: 1,
            instance_samples: whole(instances.len() as u64),
            instances_max: whole(instances.len() as u64),
            cpu_milli_sum: instances.iter().map(|(cpu, _)| millis(*cpu)).sum(),
            cpu_milli_peak: instances
                .iter()
                .map(|(cpu, _)| millis(*cpu))
                .max()
                .unwrap_or(0),
            memory_sum: instances.iter().map(|(_, memory)| whole(*memory)).sum(),
            memory_peak: instances
                .iter()
                .map(|(_, memory)| whole(*memory))
                .max()
                .unwrap_or(0),
            ..InstancePeak::nothing(app, environment, hour)
        };
        self.peaks
            .entry((environment, hour))
            .or_insert_with(|| InstancePeak::nothing(app, environment, hour))
            .add(&measured);
    }

    /// The peaks gathered, taken to be written.
    pub(crate) fn take_peaks(&mut self) -> Vec<InstancePeak> {
        let mut taken: Vec<InstancePeak> = std::mem::take(&mut self.peaks).into_values().collect();
        taken.sort_by_key(|hour| hour.hour);
        taken
    }

    /// What could not be written comes back, with what was measured
    /// since.
    pub(crate) fn put_back_peak(&mut self, mut hour: InstancePeak) {
        if let Some(since) = self.peaks.remove(&(hour.environment, hour.hour)) {
            hour.add(&since);
        }
        self.peaks.insert((hour.environment, hour.hour), hour);
    }

    /// The proxy counted `sample` for `app`.
    pub(crate) fn asked(&mut self, app: AppId, sample: &TrafficSample) {
        if sample.counted.requests == 0 {
            return;
        }
        let hour = self.hour(app, sample.at);
        let latency: Vec<String> = sample
            .counted
            .buckets
            .iter()
            .map(ToString::to_string)
            .collect();
        hour.add(&AppUsage {
            requests: whole(sample.counted.requests),
            errors: whole(sample.counted.errors()),
            unanswered: whole(sample.counted.unanswered),
            latency: latency.join(","),
            ..AppUsage::nothing(app, hour.hour)
        });
    }

    /// Everything gathered, taken to be written.
    pub(crate) fn take(&mut self) -> Vec<AppUsage> {
        let mut taken: Vec<AppUsage> = std::mem::take(&mut self.hours).into_values().collect();
        taken.sort_by_key(|hour| hour.hour);
        taken
    }

    /// What could not be written comes back, under what was gathered
    /// since.
    pub(crate) fn put_back(&mut self, mut hour: AppUsage) {
        if let Some(since) = self.hours.remove(&(hour.app, hour.hour)) {
            hour.add(&since);
        }
        self.hours.insert((hour.app, hour.hour), hour);
    }

    /// Forgets what was gathered of `app`.
    pub(crate) fn forget(&mut self, app: AppId) {
        self.hours.retain(|(of, _), _| *of != app);
        self.peaks.retain(|_, hour| hour.app != app);
    }
}

/// How the hours of a history are put together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Each hour its point.
    Hour,
    /// The hours of a day (UTC) in one point.
    Day,
}

impl Step {
    /// `hour` or `day`.
    pub fn parse(text: &str) -> Option<Step> {
        match text {
            "hour" => Some(Step::Hour),
            "day" => Some(Step::Day),
            _ => None,
        }
    }

    fn start(self, at: DateTime<Utc>) -> DateTime<Utc> {
        match self {
            Step::Hour => hour_of(at),
            Step::Day => day_of(at),
        }
    }
}

/// What an application used over an hour, a day, or a whole history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsagePoint {
    /// When it starts.
    pub at: DateTime<Utc>,
    /// The hours of it something was kept of.
    pub hours: u64,
    /// How many times its instances were measured (every 15 seconds while
    /// some run).
    pub samples: u64,
    /// Its live instances, on average over the measures.
    pub instances_avg: f64,
    /// The most at once.
    pub instances_max: u64,
    /// Its CPU, in percent of one CPU (200: two busy), on average.
    pub cpu_percent_avg: f64,
    /// The highest measured.
    pub cpu_percent_max: f64,
    /// Its memory, in bytes, on average.
    pub memory_bytes_avg: u64,
    /// The highest measured.
    pub memory_bytes_max: u64,
    /// Its volumes, in bytes, at the last measure.
    pub disk_bytes: u64,
    /// The bytes its containers received.
    pub net_rx_bytes: u64,
    /// The bytes its containers sent.
    pub net_tx_bytes: u64,
    /// The requests the proxy counted for it.
    pub requests: u64,
    /// Those answered 5xx, or not answered.
    pub errors: u64,
    /// Among them, those no instance answered.
    pub unanswered: u64,
    /// The share of requests that did not fail, in percent; `None`
    /// without requests.
    pub availability_percent: Option<f64>,
    /// Half the requests were answered within this many milliseconds (the
    /// upper bound of its bucket, [`LATENCY_OVER_MS`] past the last);
    /// `None` without requests.
    pub p50_ms: Option<u64>,
    /// The same for 95 requests in 100.
    pub p95_ms: Option<u64>,
    /// The same for 99 requests in 100.
    pub p99_ms: Option<u64>,
}

/// What an application used over a stretch of days.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageHistory {
    /// How its hours are put together.
    pub by: Step,
    /// From when (included).
    pub since: DateTime<Utc>,
    /// Until when (excluded).
    pub until: DateTime<Utc>,
    /// Everything as one; `None` when nothing was kept.
    pub total: Option<UsagePoint>,
    /// The hours or the days something was kept of, the oldest first.
    pub points: Vec<UsagePoint>,
}

/// The hours `rows` as one point starting at `at`; `None` without any.
#[allow(clippy::cast_precision_loss)]
pub fn together(at: DateTime<Utc>, rows: &[AppUsage]) -> Option<UsagePoint> {
    let last = rows.last()?;
    let mut all = AppUsage::nothing(last.app, at);
    for row in rows {
        all.add(row);
    }
    // The volumes: those of the last hour that measured them.
    let disk = rows
        .iter()
        .rev()
        .find(|row| row.samples > 0)
        .map_or(0, |row| row.disk_bytes);
    let samples = counted(all.samples);
    let average = |sum: i64| {
        if samples == 0 {
            0.0
        } else {
            sum as f64 / samples as f64
        }
    };
    let latency = all.latency_counts();
    let percentile =
        |percent| latency_percentile_ms(&latency, percent).map(|ms| ms.min(LATENCY_OVER_MS));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let memory_bytes_avg = average(all.memory_sum).round() as u64;
    Some(UsagePoint {
        at,
        hours: rows.len() as u64,
        samples,
        instances_avg: average(all.instances_sum),
        instances_max: counted(all.instances_max),
        cpu_percent_avg: average(all.cpu_milli_sum) / 1000.0,
        cpu_percent_max: all.cpu_milli_max as f64 / 1000.0,
        memory_bytes_avg,
        memory_bytes_max: counted(all.memory_max),
        disk_bytes: counted(disk),
        net_rx_bytes: counted(all.net_rx_bytes),
        net_tx_bytes: counted(all.net_tx_bytes),
        requests: counted(all.requests),
        errors: counted(all.errors),
        unanswered: counted(all.unanswered),
        availability_percent: (all.requests > 0)
            .then(|| 100.0 - all.errors as f64 * 100.0 / all.requests as f64),
        p50_ms: percentile(50),
        p95_ms: percentile(95),
        p99_ms: percentile(99),
    })
}

/// The hours `rows` (the oldest first), a point by hour or by day.
pub fn gather(rows: &[AppUsage], by: Step) -> Vec<UsagePoint> {
    let mut points = Vec::new();
    let mut from = 0;
    while from < rows.len() {
        let start = by.start(rows[from].hour);
        let len = rows[from..]
            .iter()
            .take_while(|row| by.start(row.hour) == start)
            .count();
        points.extend(together(start, &rows[from..from + len]));
        from += len;
    }
    points
}
