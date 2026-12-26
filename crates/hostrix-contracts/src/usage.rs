//! What was used: how much, and what those who measure say to those who count.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_core::HostrixResult;
use hostrix_core::id::{AppId, OrganizationId, ProjectId};
use serde::{Deserialize, Serialize};

/// How much was taken: whole numbers, so that adding them is exact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(into = "Shown")]
pub struct Quantities {
    /// Thousandths of a core, times seconds.
    pub cpu_milli_secs: i64,
    /// MiB of memory, times seconds.
    pub memory_mib_secs: i64,
    /// MiB of disk, times seconds.
    pub disk_mib_secs: i64,
    /// The bytes received, from those who ask.
    pub rx_bytes: i64,
    /// The bytes sent, to those who ask.
    pub tx_bytes: i64,
    /// The requests answered.
    pub requests: i64,
}

impl Quantities {
    /// Both together.
    pub fn plus(self, other: Self) -> Self {
        Self {
            cpu_milli_secs: self.cpu_milli_secs.saturating_add(other.cpu_milli_secs),
            memory_mib_secs: self.memory_mib_secs.saturating_add(other.memory_mib_secs),
            disk_mib_secs: self.disk_mib_secs.saturating_add(other.disk_mib_secs),
            rx_bytes: self.rx_bytes.saturating_add(other.rx_bytes),
            tx_bytes: self.tx_bytes.saturating_add(other.tx_bytes),
            requests: self.requests.saturating_add(other.requests),
        }
    }

    /// Hours of a core.
    #[allow(clippy::cast_precision_loss)]
    pub fn cpu_hours(&self) -> f64 {
        self.cpu_milli_secs as f64 / 1000.0 / 3600.0
    }

    /// Hours of a GiB of memory.
    #[allow(clippy::cast_precision_loss)]
    pub fn memory_gib_hours(&self) -> f64 {
        self.memory_mib_secs as f64 / 1024.0 / 3600.0
    }

    /// Hours of a GiB of disk.
    #[allow(clippy::cast_precision_loss)]
    pub fn disk_gib_hours(&self) -> f64 {
        self.disk_mib_secs as f64 / 1024.0 / 3600.0
    }
}

/// The same, as it is read: whole numbers to add up, hours for people.
#[derive(Serialize)]
struct Shown {
    cpu_milli_secs: i64,
    memory_mib_secs: i64,
    disk_mib_secs: i64,
    cpu_hours: f64,
    memory_gib_hours: f64,
    disk_gib_hours: f64,
    rx_bytes: i64,
    tx_bytes: i64,
    requests: i64,
}

impl From<Quantities> for Shown {
    fn from(q: Quantities) -> Self {
        Self {
            cpu_milli_secs: q.cpu_milli_secs,
            memory_mib_secs: q.memory_mib_secs,
            disk_mib_secs: q.disk_mib_secs,
            cpu_hours: q.cpu_hours(),
            memory_gib_hours: q.memory_gib_hours(),
            disk_gib_hours: q.disk_gib_hours(),
            rx_bytes: q.rx_bytes,
            tx_bytes: q.tx_bytes,
            requests: q.requests,
        }
    }
}

/// The start of the day (UTC) `at` is in.
pub fn day_of(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp().div_euclid(86_400) * 86_400, 0).unwrap_or(at)
}

/// What an application took, that nobody counted yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    /// Which one.
    pub app: AppId,
    /// On which day: its start (UTC).
    pub day: DateTime<Utc>,
    /// The seconds it was measured for.
    pub secs: i64,
    /// How much.
    pub quantities: Quantities,
}

/// What measures the applications.
pub trait Measures: std::fmt::Debug + Send + Sync {
    /// What was measured since the last time, of one application or of all:
    /// it is given once.
    fn take(&self, app: Option<AppId>) -> Vec<Measured>;

    /// It could not be written: it is given again the next time.
    fn put_back(&self, measured: Measured);
}

/// What went through something, that nobody counted yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// Of which resource.
    pub of: String,
    /// The bytes received.
    pub rx_bytes: i64,
    /// The bytes sent.
    pub tx_bytes: i64,
    /// The requests answered.
    pub requests: i64,
}

/// What carries bytes for resources of the cloud.
pub trait Carries: std::fmt::Debug + Send + Sync {
    /// What went through since the last time: it is given once.
    fn take(&self) -> Vec<Carried>;

    /// It could not be written: it is given again the next time.
    fn put_back(&self, carried: Carried);
}

/// What is kept of something to put it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// Of what.
    pub of: String,
    /// Its name.
    pub name: String,
    /// The organisation it belongs to.
    pub organization: Option<OrganizationId>,
    /// The bytes it takes, wherever it is kept; none: not known now.
    pub bytes: Option<u64>,
}

/// What keeps backups.
#[async_trait]
pub trait Keeps: std::fmt::Debug + Send + Sync {
    /// All that it keeps now.
    async fn kept(&self) -> Vec<Kept>;
}

/// An amount: a whole number of millionths of a currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    /// How much, in millionths.
    pub amount: i64,
    /// Of what (`EUR`).
    pub currency: String,
}

/// What one thing cost on one day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spent {
    /// Which one.
    pub resource: String,
    /// What it is (`application`).
    pub kind: String,
    /// Its name that day.
    pub name: String,
    /// Whose it was; none: the installation.
    pub organization: Option<OrganizationId>,
    /// In which project.
    pub project: Option<ProjectId>,
    /// When the day starts.
    pub day: DateTime<Utc>,
    /// How much, by measure (`cpu`, `memory`, `disk`, `traffic`,
    /// `requests`), in millionths of the currency.
    pub parts: Vec<(&'static str, i64)>,
    /// The currency.
    pub currency: String,
}

impl Spent {
    /// All together.
    pub fn amount(&self) -> i64 {
        let parts = self.parts.iter();
        parts.fold(0, |sum, (_, part)| sum.saturating_add(*part))
    }
}

/// Who knows what things cost, asked by those who only decide.
#[async_trait]
pub trait Costing: Send + Sync {
    /// What `much`, taken by a thing of this `kind`, costs at the prices of
    /// now, before any plan, discount or tax; `None`: there is no price.
    async fn price(&self, kind: &str, much: Quantities) -> HostrixResult<Option<Cost>>;
    /// What each thing cost each day since `from`; nothing for the days
    /// without prices.
    async fn spent(&self, from: DateTime<Utc>) -> HostrixResult<Vec<Spent>>;
}
