//! What the dashboard reads from the API.

use std::collections::BTreeMap;

use serde::Deserialize;

/// What `/v1/info` says of the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Info {
    /// `HOSTRIX`.
    pub name: String,
    /// The version of HOSTRIX.
    pub version: String,
    /// Seconds since `hostrixd` started.
    pub uptime_secs: i64,
}

/// Who is signed in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct User {
    /// The account.
    pub id: String,
    /// The e-mail address.
    pub email: String,
    /// The name.
    pub name: String,
    /// The role (`owner`, `admin`, `developer`, `viewer`).
    pub role: String,
}

/// The answer to a sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SignedIn {
    /// The session's token.
    pub token: String,
    /// Who.
    pub user: User,
    /// The token of this device, when the server did not know it.
    #[serde(default)]
    pub device_token: Option<String>,
}

/// A check of the server's report.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Check {
    /// What.
    pub subject: String,
    /// `ok`, `warning`, `critical`.
    pub level: String,
    /// What is seen.
    pub message: String,
}

/// The state of the server (`/v1/status`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Status {
    /// The worst level.
    pub level: String,
    /// The checks, the worst first.
    pub checks: Vec<Check>,
}

/// An application, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct App {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its repository.
    pub repository: Option<String>,
    /// Its branch.
    pub branch: String,
    /// `native` or `container`, when chosen.
    pub mode: Option<String>,
}

/// A domain of an application.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Domain {
    /// The name.
    pub hostname: String,
    /// Whether it points here.
    pub verified: bool,
    /// The state of its certificate (`none`, `pending`, `active`, `failed`).
    pub tls: String,
    /// Until when the certificate is valid.
    #[serde(default)]
    pub tls_expires_at: Option<String>,
}

/// An application with its domains.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AppDetail {
    /// The application.
    #[serde(flatten)]
    pub app: App,
    /// Its domains.
    pub domains: Vec<Domain>,
}

/// A deployment, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Deployment {
    /// Its id.
    pub id: String,
    /// The commit.
    pub commit: String,
    /// What started it.
    pub trigger: String,
    /// `queued`, `running`, `succeeded`, `failed`, `cancelled`.
    pub status: String,
    /// The step reached.
    pub step: i32,
    /// Why it failed.
    pub error: Option<String>,
    /// When it was asked.
    pub created_at: String,
}

/// A deployment followed live, from its events.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveDeployment {
    /// Its application (id).
    pub app: Option<String>,
    /// The commit.
    pub commit: String,
    /// Its steps: number, then name and state.
    pub steps: BTreeMap<u8, (String, String)>,
    /// `Some(true)` once live, `Some(false)` once failed.
    pub done: Option<bool>,
    /// Why it failed.
    pub error: Option<String>,
}

impl LiveDeployment {
    /// The step running or last reached, of 19.
    pub fn reached(&self) -> u8 {
        self.steps.keys().next_back().copied().unwrap_or(0)
    }

    /// The name of that step.
    pub fn current(&self) -> &str {
        self.steps
            .values()
            .next_back()
            .map_or("waiting for its turn", |(name, _)| name.as_str())
    }
}

/// An event of the live stream, the parts the dashboard uses.
#[derive(Debug, Clone, Deserialize)]
pub struct LiveEvent {
    /// Its type (`deployment_step`…).
    #[serde(rename = "type")]
    pub kind: String,
    /// The application.
    #[serde(default)]
    pub app: Option<String>,
    /// The deployment.
    #[serde(default)]
    pub deployment: Option<String>,
    /// The commit (`deployment_queued`).
    #[serde(default)]
    pub commit: Option<String>,
    /// The step (`deployment_step`).
    #[serde(default)]
    pub step: Option<u8>,
    /// Its name.
    #[serde(default)]
    pub name: Option<String>,
    /// Its state.
    #[serde(default)]
    pub status: Option<String>,
    /// Why it failed (`deployment_failed`).
    #[serde(default)]
    pub error: Option<String>,
}

/// The deployments followed live, by id.
pub type LiveDeployments = BTreeMap<String, LiveDeployment>;

/// Takes `event` into `live`; whether it concerned a deployment.
pub fn follow(live: &mut LiveDeployments, event: &LiveEvent) -> bool {
    let Some(id) = &event.deployment else {
        return false;
    };
    let entry = live.entry(id.clone()).or_default();
    if entry.app.is_none() {
        entry.app.clone_from(&event.app);
    }
    match event.kind.as_str() {
        "deployment_queued" => {
            entry.commit = event.commit.clone().unwrap_or_default();
        }
        "deployment_step" => {
            if let (Some(step), Some(name), Some(status)) = (event.step, &event.name, &event.status)
            {
                entry.steps.insert(step, (name.clone(), status.clone()));
            }
        }
        "deployment_succeeded" => entry.done = Some(true),
        "deployment_failed" => {
            entry.done = Some(false);
            entry.error.clone_from(&event.error);
        }
        _ => return false,
    }
    true
}

/// The answer of `/v1/me`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Me {
    /// Who is signed in.
    pub user: User,
}

/// The answer of `POST /v1/events/ticket`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Ticket {
    /// Works once, within 30 seconds.
    pub ticket: String,
}

/// A line of a log.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LogLine {
    /// Its number.
    pub seq: u64,
    /// When.
    pub at: String,
    /// The instance that wrote it.
    pub instance: Option<String>,
    /// The text.
    pub line: String,
}

/// A history: the last sample and the points of the window.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct History<T> {
    /// The last sample.
    pub latest: Option<T>,
    /// The points, the oldest first.
    pub points: Vec<T>,
}

/// The server at one moment.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct HostSample {
    /// CPU, in percent.
    pub cpu_percent: f64,
    /// Load over 1, 5, 15 minutes.
    pub load: [f64; 3],
    /// Memory used.
    pub memory_used: u64,
    /// Memory in all.
    pub memory_total: u64,
    /// Disk used.
    pub disk_used: u64,
    /// Disk in all.
    pub disk_total: u64,
    /// Bytes in per second.
    pub net_rx_per_sec: u64,
    /// Bytes out per second.
    pub net_tx_per_sec: u64,
}

/// An application at one moment.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AppSample {
    /// Its live instances.
    pub instances: usize,
    /// CPU, in percent of one CPU.
    pub cpu_percent: f64,
    /// Memory.
    pub memory_bytes: u64,
    /// Its volumes.
    pub disk_bytes: u64,
    /// Bytes in per second (containers).
    pub net_rx_per_sec: Option<u64>,
    /// Bytes out per second (containers).
    pub net_tx_per_sec: Option<u64>,
}

/// The requests for an application over a stretch of time, as the proxy
/// counted them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TrafficPoint {
    /// The requests answered, or failed.
    pub requests: u64,
    /// The same, per second.
    pub requests_per_sec: f64,
    /// Those answered 5xx, or not answered.
    pub errors: u64,
    /// Among them, those no instance answered.
    pub unanswered: u64,
    /// The share of errors, in percent; none without requests.
    pub error_percent: Option<f64>,
    /// The share that did not fail, in percent; none without requests.
    pub availability_percent: Option<f64>,
    /// Half were answered within this many milliseconds.
    pub p50_ms: Option<u64>,
    /// 95 in 100.
    pub p95_ms: Option<u64>,
    /// 99 in 100.
    pub p99_ms: Option<u64>,
    /// The requests under way.
    pub under_way: u64,
    /// The upgraded connections (WebSockets) open.
    pub upgraded: u64,
}

/// The requests for an application over a window.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Traffic {
    /// The last sample.
    pub latest: Option<TrafficPoint>,
    /// The whole window as one.
    pub window: Option<TrafficPoint>,
    /// The points, the oldest first.
    pub points: Vec<TrafficPoint>,
}

/// What an application used over an hour, a day, or several.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UsagePoint {
    /// When it starts.
    pub at: String,
    /// How many times its instances were measured.
    pub samples: u64,
    /// CPU, in percent of one CPU, on average.
    pub cpu_percent_avg: f64,
    /// The highest measured.
    pub cpu_percent_max: f64,
    /// Memory, on average.
    pub memory_bytes_avg: u64,
    /// The highest measured.
    pub memory_bytes_max: u64,
    /// Its volumes, at the last measure.
    pub disk_bytes: u64,
    /// The bytes its containers received.
    pub net_rx_bytes: u64,
    /// The bytes its containers sent.
    pub net_tx_bytes: u64,
    /// The requests the proxy counted for it.
    pub requests: u64,
    /// Those that failed.
    pub errors: u64,
    /// The share that did not fail, in percent; none without requests.
    pub availability_percent: Option<f64>,
}

/// What an application used over the last days.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Usage {
    /// Everything as one; none when nothing was kept.
    pub total: Option<UsagePoint>,
    /// The days something was kept of, the oldest first.
    pub points: Vec<UsagePoint>,
}

/// What was used, in a line: `CPU 12 % (at most 80 %) · memory 300 MiB (at
/// most 512 MiB) · volumes 1.2 GiB`; what was asked of it in another, by
/// [`asked_line`].
pub fn used_line(point: &UsagePoint) -> String {
    if point.samples == 0 {
        return "Nothing ran.".into();
    }
    format!(
        "CPU {:.0} % (at most {:.0} %) · memory {} (at most {}) · volumes {}",
        point.cpu_percent_avg,
        point.cpu_percent_max,
        bytes(point.memory_bytes_avg),
        bytes(point.memory_bytes_max),
        bytes(point.disk_bytes),
    )
}

/// What was asked of an application, in a line: `1200 requests · 99.5 %
/// available · 6 failed · network in 3.0 MiB, out 40 MiB`.
pub fn asked_line(point: &UsagePoint) -> String {
    let mut line = format!("{} request(s)", point.requests);
    if let Some(percent) = point.availability_percent {
        line.push_str(&format!(" · {percent:.1} % available"));
    }
    if point.errors > 0 {
        line.push_str(&format!(" · {} failed", point.errors));
    }
    if point.net_rx_bytes > 0 || point.net_tx_bytes > 0 {
        line.push_str(&format!(
            " · network in {}, out {}",
            bytes(point.net_rx_bytes),
            bytes(point.net_tx_bytes)
        ));
    }
    line
}

/// A time to answer: `25 ms`, `1.5 s`, `> 10 s` past what is counted,
/// `—` without requests.
pub fn latency(ms: Option<u64>) -> String {
    match ms {
        None => "—".into(),
        Some(ms) if ms > 10_000 => "> 10 s".into(),
        Some(ms) if ms >= 1000 => {
            let tenths = ms / 100;
            format!("{}.{} s", tenths / 10, tenths % 10)
        }
        Some(ms) => format!("{ms} ms"),
    }
}

/// The requests of a window, in a line:
/// `1.2 req/s · 99.5 % available · 2 failed (1 unanswered)`.
pub fn traffic_line(point: &TrafficPoint) -> String {
    let mut line = format!("{:.1} req/s", point.requests_per_sec);
    match point.availability_percent {
        Some(percent) => line.push_str(&format!(" · {percent:.1} % available")),
        None => line.push_str(" · no request"),
    }
    if point.errors > 0 {
        line.push_str(&format!(" · {} failed", point.errors));
        if point.unanswered > 0 {
            line.push_str(&format!(" ({} unanswered)", point.unanswered));
        }
    }
    line
}

/// What the DNS says of a domain.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Verification {
    /// Whether it points here.
    pub verified: bool,
    /// What to do when it does not.
    pub hint: Option<String>,
}

/// A domain, with its verification.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DomainChecked {
    /// The domain.
    pub domain: Domain,
    /// Its verification, when the server could check.
    pub verification: Option<Verification>,
}

/// A secret, never its value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SecretInfo {
    /// Its name.
    pub name: String,
    /// Its newest version.
    pub version: i64,
    /// How many versions are kept.
    pub versions: usize,
    /// When it is given: `build`, `run`.
    #[serde(default)]
    pub at: Vec<String>,
    /// Its newest version was revoked: given to nothing until set again.
    #[serde(default)]
    pub revoked: bool,
}

/// `v3 · 2 kept · build, run`.
pub fn secret_line(secret: &SecretInfo) -> String {
    let mut line = format!("v{} · {} kept", secret.version, secret.versions);
    if !secret.at.is_empty() {
        line.push_str(" · ");
        line.push_str(&secret.at.join(", "));
    }
    line
}

/// `1.5 GiB`, `320 MiB`, `12 KiB`, `800 B`.
#[allow(clippy::cast_precision_loss)]
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else if value >= 10.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A part of a query string, encoded.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
