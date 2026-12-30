//! The data that crosses the layers of HOSTRIX: what a project is, how it is
//! built, how it runs and how it is reached. The layers exchange these values
//! through the interfaces of [`crate::ports`].

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use hostrix_core::clock::Timestamp;
use hostrix_core::id::{AppId, BuildId, InstanceId, ReleaseId};

/// The technology of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stack {
    /// Rust (Cargo).
    Rust,
    /// Node.js (npm, pnpm, yarn, bun).
    Node,
    /// Python (pip, Poetry, uv).
    Python,
    /// Go.
    Go,
    /// PHP (Composer).
    Php,
    /// Ruby (Bundler).
    Ruby,
    /// Elixir (Mix).
    Elixir,
    /// Java (Maven, Gradle).
    Java,
    /// .NET.
    Dotnet,
    /// Rythme and Facile.
    Rythme,
    /// Files served as they are.
    Static,
    /// A Dockerfile.
    Docker,
    /// A WebAssembly component, hosted as a function.
    Wasm,
}

impl Stack {
    /// The name shown to people.
    pub const fn label(self) -> &'static str {
        match self {
            Stack::Rust => "Rust",
            Stack::Node => "Node.js",
            Stack::Python => "Python",
            Stack::Go => "Go",
            Stack::Php => "PHP",
            Stack::Ruby => "Ruby",
            Stack::Elixir => "Elixir",
            Stack::Java => "Java",
            Stack::Dotnet => ".NET",
            Stack::Rythme => "Rythme",
            Stack::Static => "Static site",
            Stack::Docker => "Docker",
            Stack::Wasm => "WebAssembly",
        }
    }
}

impl fmt::Display for Stack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// What a detector found in a project, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detection {
    /// The technology.
    pub stack: Stack,
    /// The framework, when one was recognized (`axum`, `next`, `django`…).
    pub framework: Option<String>,
    /// How sure the detector is, from 0 to 100.
    pub confidence: u8,
    /// The files and facts that led to this choice, for people to read.
    pub reasons: Vec<String>,
}

/// How a release replaces the one before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// The old instances stop, then the new ones start: a short interruption,
    /// for an application that cannot run twice at once (a lock, a single
    /// writer, little memory).
    Standard,
    /// The new instances start and become healthy, the traffic moves to
    /// them, then the old ones stop: no interruption.
    #[default]
    ZeroDowntime,
    /// A whole new set prepared and checked beside the old one, switched at
    /// once, the old one kept to switch back.
    BlueGreen,
    /// A share of the traffic first, watched, then more, step by step.
    Canary,
}

impl Strategy {
    /// Its name, as written.
    pub fn name(self) -> &'static str {
        match self {
            Strategy::Standard => "standard",
            Strategy::ZeroDowntime => "zero_downtime",
            Strategy::BlueGreen => "blue_green",
            Strategy::Canary => "canary",
        }
    }
}

/// How an application is executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// A process on the VPS, supervised by HOSTRIX.
    Native,
    /// A container.
    Container,
}

/// A source tree checked out at a given commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// Where the files are.
    pub path: PathBuf,
    /// The repository, as `owner/name`.
    pub repository: String,
    /// The full commit hash.
    pub commit: String,
    /// The branch, when known.
    pub branch: Option<String>,
    /// The id of its tree (40 hex digits): the same files give the same
    /// tree, whatever the commit. Empty when unknown.
    #[serde(default)]
    pub tree: String,
}

/// What to build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildRequest {
    /// The build.
    pub build: BuildId,
    /// The application.
    pub app: AppId,
    /// The source tree.
    pub checkout: Checkout,
    /// What the detector found.
    pub detection: Detection,
    /// The command that builds, when the manifest gives one.
    pub command: Option<String>,
    /// Variables available while building.
    pub env: BTreeMap<String, String>,
}

/// The result of a build: what can be started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// The build that made it.
    pub build: BuildId,
    /// A directory (native) or an image reference (container).
    pub location: String,
    /// The SHA-256 of its content.
    pub sha256: String,
    /// How it is run.
    pub mode: ExecutionMode,
    /// The command that starts it.
    pub start_command: Option<String>,
}

/// Everything needed to start one instance of a release.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceSpec {
    /// The instance.
    pub instance: InstanceId,
    /// The application.
    pub app: AppId,
    /// The release.
    pub release: ReleaseId,
    /// What to run.
    pub artifact: Artifact,
    /// The port it must listen on.
    pub port: u16,
    /// In a container, the port it listens on inside, that `port` leads to.
    /// `None`: the same.
    #[serde(default)]
    pub listens: Option<u16>,
    /// Its variables (secrets included, already decrypted).
    pub env: BTreeMap<String, String>,
    /// Its limits.
    pub limits: ResourceLimits,
    /// Its persistent volumes.
    #[serde(default)]
    pub volumes: Vec<VolumeMount>,
    /// Which of its variables are secrets: a container also gets them as
    /// files (`/run/secrets/NAME`), never in its image.
    #[serde(default)]
    pub secrets: std::collections::BTreeSet<String>,
    /// Where it runs, in a cluster.
    #[serde(default)]
    pub placement: Placement,
}

impl InstanceSpec {
    /// The background process it is; `None` for a web instance.
    pub fn process(&self) -> Option<&str> {
        self.env.get(PROCESS_VARIABLE).map(String::as_str)
    }
}

/// Its variables are printed, the values of its secrets are not.
impl std::fmt::Debug for InstanceSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: BTreeMap<&String, &str> = self
            .env
            .iter()
            .map(|(name, value)| {
                let shown = if self.secrets.contains(name) {
                    "[redacted]"
                } else {
                    value.as_str()
                };
                (name, shown)
            })
            .collect();
        f.debug_struct("InstanceSpec")
            .field("instance", &self.instance)
            .field("app", &self.app)
            .field("release", &self.release)
            .field("artifact", &self.artifact)
            .field("port", &self.port)
            .field("listens", &self.listens)
            .field("env", &env)
            .field("limits", &self.limits)
            .field("volumes", &self.volumes)
            .field("secrets", &self.secrets)
            .finish()
    }
}

/// A persistent volume of an application, mounted in its instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeMount {
    /// Its name, unique in the application (`data`).
    pub name: String,
    /// Where it is mounted (`/var/lib/data`).
    pub path: String,
}

/// Limits of a build or an instance. `None`: no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// Thousandths of a CPU (1000 = one CPU).
    pub cpu_millis: Option<u32>,
    /// Memory, in mebibytes.
    pub memory_mib: Option<u32>,
    /// Maximum duration, in seconds (builds).
    pub timeout_secs: Option<u32>,
}

/// The variable that names the background process an instance is; its web
/// instances do not have it.
pub const PROCESS_VARIABLE: &str = "HOSTRIX_PROCESS";

/// What [`PROCESS_VARIABLE`] says in the command run once before a release goes
/// in service.
pub const BEFORE_RELEASE: &str = "release";
/// The process of a command that an event or an hour starts.
pub const TASK: &str = "task";

/// Whether the process `name` runs once: it is not started again at its end.
pub fn runs_once(name: Option<&str>) -> bool {
    matches!(name, Some(BEFORE_RELEASE | TASK))
}

/// A process of an application that runs beside its web instances and that
/// nobody visits: a queue of tasks, a scheduler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    /// The command that starts it.
    pub command: String,
    /// How many of them run.
    pub instances: u16,
    /// The limits of each.
    pub limits: ResourceLimits,
}

/// Whether `name` may name a background process.
pub fn is_process_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The state of an instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    /// Starting, not yet healthy.
    Starting,
    /// Running and healthy.
    Running,
    /// Running but failing its health checks.
    Unhealthy,
    /// Stopping.
    Stopping,
    /// Stopped on purpose.
    Stopped,
    /// Stopped by a crash.
    Crashed,
}

impl InstanceState {
    /// Whether an instance in this state holds its port and its process.
    pub const fn is_alive(self) -> bool {
        matches!(
            self,
            InstanceState::Starting
                | InstanceState::Running
                | InstanceState::Unhealthy
                | InstanceState::Stopping
        )
    }
}

/// What a runtime knows about an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceStatus {
    /// The instance.
    pub instance: InstanceId,
    /// Its state.
    pub state: InstanceState,
    /// Its process identifier or container identifier.
    pub handle: Option<String>,
    /// Since when it is in this state.
    pub since: Timestamp,
    /// How many times it was restarted.
    pub restarts: u32,
}

/// A route of the reverse proxy: a domain to the instances behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// The domain (`shop.example.com`).
    pub domain: String,
    /// The application.
    pub app: AppId,
    /// The local addresses of its healthy instances (`127.0.0.1:41001`).
    pub upstreams: Vec<String>,
    /// Whether HTTP is redirected to HTTPS.
    pub force_https: bool,
    /// The share of each upstream, in the same order (`[90, 10]`); none:
    /// equal shares. An upstream at 0 takes no traffic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weights: Vec<u32>,
    /// Paths that go elsewhere (`/api` to another application), the
    /// longest prefix first; the rest goes to `upstreams`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathRoute>,
    /// How an upstream is chosen.
    #[serde(default)]
    pub balance: Balance,
    /// Whether a client keeps the same upstream (a cookie says which).
    #[serde(default)]
    pub sticky: bool,
    /// What is done before the upstreams: the cache, the limits, the edges.
    #[serde(default, skip_serializing_if = "crate::edge::EdgePolicy::is_empty")]
    pub edge: crate::edge::EdgePolicy,
    /// Who may enter.
    #[serde(default, skip_serializing_if = "crate::access::AccessPolicy::is_empty")]
    pub access: crate::access::AccessPolicy,
    /// Whether the search engines are asked not to show it: a preview, a
    /// trial.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlisted: bool,
    /// What its visitors read while it is closed for works (nothing said:
    /// an empty text); `None`: it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
    /// The domain its visitors are sent to (`shop.com` for `www.shop.com`),
    /// at the same path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<String>,
}

/// How a canary release takes the traffic: a share first, watched, then
/// more, step by step, until all of it or back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CanaryPolicy {
    /// The share of the traffic it gets first, in percent.
    pub initial_percent: u32,
    /// The shares after, in percent, rising; 100 is added at the end.
    pub steps: Vec<u32>,
    /// How long each share is watched, in seconds.
    pub observe_secs: u32,
    /// Back when more of its requests fail (5xx, or unanswered), in percent.
    pub max_error_percent: u32,
    /// Back when its 95th percentile of latency (until the headers of the
    /// answer) is above, in milliseconds; one of [`LATENCY_BUCKETS_MS`].
    pub max_p95_ms: u32,
    /// The fewest requests a share needs to be judged; fewer: it goes on.
    pub min_requests: u64,
}

impl Default for CanaryPolicy {
    fn default() -> Self {
        CanaryPolicy {
            initial_percent: 10,
            steps: vec![25, 50],
            observe_secs: 300,
            max_error_percent: 2,
            max_p95_ms: 2000,
            min_requests: 50,
        }
    }
}

impl CanaryPolicy {
    /// The shares in order, ending at 100.
    pub fn shares(&self) -> Vec<u32> {
        let mut shares = vec![self.initial_percent];
        shares.extend(
            self.steps
                .iter()
                .copied()
                .filter(|s| *s > self.initial_percent),
        );
        shares.retain(|s| *s < 100);
        shares.dedup();
        shares.push(100);
        shares
    }

    /// What is wrong with it; empty when nothing.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !(1..=99).contains(&self.initial_percent) {
            out.push("canary.initial_percent: from 1 to 99".into());
        }
        if self.steps.windows(2).any(|w| w[0] >= w[1]) || self.steps.iter().any(|s| *s > 100) {
            out.push("canary.steps: rising, at most 100".into());
        }
        if !(1..=86_400).contains(&self.observe_secs) {
            out.push("canary.observe_secs: from 1 to 86400".into());
        }
        if self.max_error_percent > 100 {
            out.push("canary.max_error_percent: at most 100".into());
        }
        // One of the bounds the proxy counts by: judged exactly.
        if !LATENCY_BUCKETS_MS.contains(&u64::from(self.max_p95_ms)) {
            out.push(format!("canary.max_p95_ms: one of {LATENCY_BUCKETS_MS:?}"));
        }
        out
    }
}

/// The upper bounds of the latency buckets of [`UpstreamStats`], in
/// milliseconds; a last bucket holds the rest.
pub const LATENCY_BUCKETS_MS: [u64; 16] = [
    5, 10, 25, 50, 100, 200, 300, 500, 750, 1000, 1500, 2000, 3000, 5000, 7500, 10_000,
];

/// How a latency over the last of [`LATENCY_BUCKETS_MS`] is said where a
/// number is wanted: one more than that bound.
pub const LATENCY_OVER_MS: u64 = 10_001;

/// What the proxy saw of an upstream since it started counting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamStats {
    /// The requests answered or failed.
    pub requests: u64,
    /// Those answered 5xx, or not answered.
    pub errors: u64,
    /// How many took up to each of [`LATENCY_BUCKETS_MS`], then more.
    pub buckets: Vec<u64>,
}

impl UpstreamStats {
    /// What happened from `before` to this.
    pub fn since(&self, before: &UpstreamStats) -> UpstreamStats {
        UpstreamStats {
            requests: self.requests.saturating_sub(before.requests),
            errors: self.errors.saturating_sub(before.errors),
            buckets: self
                .buckets
                .iter()
                .enumerate()
                .map(|(i, n)| n.saturating_sub(before.buckets.get(i).copied().unwrap_or(0)))
                .collect(),
        }
    }

    /// Both together.
    pub fn plus(&self, other: &UpstreamStats) -> UpstreamStats {
        let len = self.buckets.len().max(other.buckets.len());
        UpstreamStats {
            requests: self.requests + other.requests,
            errors: self.errors + other.errors,
            buckets: (0..len)
                .map(|i| {
                    self.buckets.get(i).copied().unwrap_or(0)
                        + other.buckets.get(i).copied().unwrap_or(0)
                })
                .collect(),
        }
    }

    /// The share of errors, in percent.
    pub fn error_percent(&self) -> f64 {
        if self.requests == 0 {
            0.0
        } else {
            self.errors as f64 * 100.0 / self.requests as f64
        }
    }

    /// The 95th percentile of latency, as the upper bound of its bucket, in
    /// milliseconds (`u64::MAX` past the last bound); `None` without
    /// requests.
    pub fn p95_ms(&self) -> Option<u64> {
        latency_percentile_ms(&self.buckets, 95)
    }
}

/// The upper bound, in milliseconds, of the bucket holding the `percent`th
/// percentile of `buckets` (as [`LATENCY_BUCKETS_MS`] bounds them, the last
/// one holding the rest: `u64::MAX`); `None` without anything counted.
pub fn latency_percentile_ms(buckets: &[u64], percent: u64) -> Option<u64> {
    let total: u64 = buckets.iter().sum();
    if total == 0 {
        return None;
    }
    let wanted = total.saturating_mul(percent.min(100)).div_ceil(100).max(1);
    let mut seen = 0;
    for (i, n) in buckets.iter().enumerate() {
        seen += n;
        if seen >= wanted {
            return Some(LATENCY_BUCKETS_MS.get(i).copied().unwrap_or(u64::MAX));
        }
    }
    Some(u64::MAX)
}

/// What the proxy saw of the requests for an application since it started
/// counting, and what is under way now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppTraffic {
    /// The requests answered, or failed.
    pub requests: u64,
    /// Those answered 1xx, 2xx, 3xx, 4xx and 5xx, in that order.
    pub by_class: [u64; 5],
    /// Among the 5xx, those no instance answered: none was running, none
    /// could be reached, or none answered in time.
    pub unanswered: u64,
    /// How many took up to each of [`LATENCY_BUCKETS_MS`] (until the
    /// headers of the answer), then more.
    pub buckets: [u64; LATENCY_BUCKETS_MS.len() + 1],
    /// The requests under way now: asked, their answer not yet sent whole.
    pub under_way: u64,
    /// The connections upgraded (WebSockets) open now.
    pub upgraded: u64,
    /// The bytes received from the visitors: bodies, not headers.
    #[serde(default)]
    pub received: u64,
    /// The bytes sent to them, as they were: compressed when they were.
    #[serde(default)]
    pub sent: u64,
}

impl AppTraffic {
    /// Counts one request answered `status` after `took`; `unanswered`
    /// when no instance answered it.
    pub fn count(&mut self, status: u16, took: std::time::Duration, unanswered: bool) {
        let ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        let bucket = LATENCY_BUCKETS_MS
            .iter()
            .position(|bound| ms <= *bound)
            .unwrap_or(LATENCY_BUCKETS_MS.len());
        self.requests += 1;
        let class = usize::from(status / 100).clamp(1, 5) - 1;
        self.by_class[class] += 1;
        self.unanswered += u64::from(unanswered);
        self.buckets[bucket] += 1;
    }

    /// What was counted from `before` to this; what is under way is that
    /// of this.
    #[must_use]
    pub fn since(&self, before: &AppTraffic) -> AppTraffic {
        let mut by_class = self.by_class;
        for (now, then) in by_class.iter_mut().zip(before.by_class) {
            *now = now.saturating_sub(then);
        }
        let mut buckets = self.buckets;
        for (now, then) in buckets.iter_mut().zip(before.buckets) {
            *now = now.saturating_sub(then);
        }
        AppTraffic {
            requests: self.requests.saturating_sub(before.requests),
            by_class,
            unanswered: self.unanswered.saturating_sub(before.unanswered),
            buckets,
            under_way: self.under_way,
            upgraded: self.upgraded,
            received: self.received.saturating_sub(before.received),
            sent: self.sent.saturating_sub(before.sent),
        }
    }

    /// Both counted together; what is under way is that of `other` (the
    /// later one).
    #[must_use]
    pub fn plus(&self, other: &AppTraffic) -> AppTraffic {
        let mut by_class = self.by_class;
        for (sum, more) in by_class.iter_mut().zip(other.by_class) {
            *sum += more;
        }
        let mut buckets = self.buckets;
        for (sum, more) in buckets.iter_mut().zip(other.buckets) {
            *sum += more;
        }
        AppTraffic {
            requests: self.requests + other.requests,
            by_class,
            unanswered: self.unanswered + other.unanswered,
            buckets,
            under_way: other.under_way,
            upgraded: other.upgraded,
            received: self.received + other.received,
            sent: self.sent + other.sent,
        }
    }

    /// The requests that failed on the side of the application: answered
    /// 5xx, or not answered.
    pub fn errors(&self) -> u64 {
        self.by_class[4]
    }

    /// The share of [`AppTraffic::errors`], in percent; `None` without
    /// requests.
    pub fn error_percent(&self) -> Option<f64> {
        #[allow(clippy::cast_precision_loss)]
        (self.requests > 0).then(|| self.errors() as f64 * 100.0 / self.requests as f64)
    }

    /// The share of requests that did not fail on the side of the
    /// application, in percent; `None` without requests (nothing says
    /// whether it was there).
    pub fn availability_percent(&self) -> Option<f64> {
        self.error_percent().map(|errors| 100.0 - errors)
    }

    /// The `percent`th percentile of the time to answer, as the upper
    /// bound of its bucket, in milliseconds ([`latency_percentile_ms`]).
    pub fn percentile_ms(&self, percent: u64) -> Option<u64> {
        latency_percentile_ms(&self.buckets, percent)
    }
}

/// How the proxy spreads the requests of an application.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    /// How an instance is chosen.
    pub balance: Balance,
    /// Whether a client keeps its instance (a cookie says which).
    pub sticky: bool,
}

/// Where the instances of an application run, in a cluster.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Placement {
    /// Whether they go on the nodes of the cluster; on the server of
    /// hostrixd otherwise, and when no node can take them.
    pub nodes: bool,
    /// The labels a node must have to take them.
    pub labels: BTreeMap<String, String>,
    /// The regions they may run in, the one preferred first; none said: any.
    /// They run nowhere else, this server included.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<String>,
    /// The countries its data may be in (`FR`), for it to run, be kept and be
    /// backed up in; none said: any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
    /// What its instances are kept apart by.
    #[serde(skip_serializing_if = "Spread::is_node")]
    pub spread: Spread,
}

/// What the instances of an application are kept apart by, so that losing
/// one loses as few of them as possible.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spread {
    /// The nodes.
    #[default]
    Node,
    /// The availability zones, then the nodes.
    Zone,
    /// The regions, then the zones, then the nodes.
    Region,
}

impl Spread {
    fn is_node(&self) -> bool {
        *self == Spread::Node
    }
}

/// A place that keeps a copy of the data of the server: where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptIn {
    /// Its name.
    pub name: String,
    /// Its country, when it is said.
    pub country: Option<String>,
}

impl Placement {
    /// Why the data may not be here, on this server, or in one of the places
    /// its backups go: the requests, the logs and the secrets go through
    /// this server wherever the instances run, and a backup of the server
    /// holds the data of every application.
    pub fn leaks(&self, here: Option<&str>, copies: &[KeptIn]) -> Option<String> {
        if self.countries.is_empty() {
            return None;
        }
        let within = |country: Option<&str>| {
            country.is_some_and(|country| self.countries.iter().any(|c| c == country))
        };
        let said = |country: Option<&str>| {
            country.map_or("in a country not said".to_owned(), |c| format!("in {c}"))
        };
        let countries = self.countries.join(", ");
        if !within(here) {
            return Some(format!(
                "its data stays in {countries}, and goes through this server, {}: say the \
                 country of the region `local`",
                said(here)
            ));
        }
        let away = copies.iter().find(|c| !within(c.country.as_deref()))?;
        Some(format!(
            "its data stays in {countries}, and the backups go to `{}`, {}: say its country in \
             the configuration of the backups",
            away.name,
            said(away.country.as_deref())
        ))
    }

    /// Why the region `name`, in `country`, may not have it, if it may not.
    pub fn refuses(&self, name: &str, country: Option<&str>) -> Option<String> {
        if !self.regions.is_empty() && !self.regions.iter().any(|r| r == name) {
            return Some(format!(
                "the region {name} is not one of {}",
                self.regions.join(", ")
            ));
        }
        if self.countries.is_empty() {
            return None;
        }
        match country {
            Some(country) if self.countries.iter().any(|c| c == country) => None,
            Some(country) => Some(format!(
                "the region {name} is in {country}, its data stays in {}",
                self.countries.join(", ")
            )),
            None => Some(format!(
                "the country of the region {name} is not said, its data stays in {}",
                self.countries.join(", ")
            )),
        }
    }
}

/// A change of the routes of the proxy, made at once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteChange {
    /// The routes added or replaced, by their domain.
    pub set: Vec<Route>,
    /// The domains no longer routed.
    pub remove: Vec<String>,
}

/// A path of a domain served by other upstreams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRoute {
    /// The prefix (`/api`): `/api` and `/api/…`, not `/apis`.
    pub prefix: String,
    /// The application serving it.
    pub app: AppId,
    /// Its upstreams.
    pub upstreams: Vec<String>,
}

/// How the proxy chooses among the upstreams of a route.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Balance {
    /// Each in turn, as their weights say.
    #[default]
    RoundRobin,
    /// The one with the fewest requests under way.
    LeastConnections,
    /// The one that answers the fastest, as measured on the requests before
    /// (the way to it counted: an instance in another region is farther).
    Latency,
}

/// How to tell that an instance is healthy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HealthCheck {
    /// An HTTP request answered with a 2xx or 3xx status.
    Http {
        /// The path (`/health`).
        path: String,
    },
    /// A TCP connection that opens.
    Tcp,
    /// It runs, and goes on: for what answers nobody, a bot.
    Running,
    /// A command that exits with 0.
    Command {
        /// The command.
        command: String,
    },
}

/// The answer of a health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReport {
    /// Whether it is healthy.
    pub healthy: bool,
    /// How long the check took, in milliseconds.
    pub latency_ms: u64,
    /// What went wrong, when it is not healthy.
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_printed_never_shows_its_secrets() {
        let spec = InstanceSpec {
            listens: None,
            placement: Default::default(),
            instance: InstanceId::new(),
            app: AppId::new(),
            release: ReleaseId::new(),
            artifact: Artifact {
                build: BuildId::new(),
                location: "/srv/app".into(),
                sha256: "0".repeat(64),
                mode: ExecutionMode::Native,
                start_command: Some("./server".into()),
            },
            port: 8080,
            env: BTreeMap::from([
                ("GREETING".to_owned(), "bonjour".to_owned()),
                ("API_TOKEN".to_owned(), "tok-0001-secret".to_owned()),
            ]),
            limits: ResourceLimits::default(),
            volumes: Vec::new(),
            secrets: ["API_TOKEN".to_owned()].into(),
        };
        for printed in [format!("{spec:?}"), format!("{spec:#?}")] {
            assert!(printed.contains("bonjour") && printed.contains("API_TOKEN"));
            assert!(printed.contains("[redacted]"), "{printed}");
            assert!(!printed.contains("tok-0001"), "{printed}");
        }
        // Sent to a node, it carries them: that is what it is for.
        let sent = serde_json::to_string(&spec).unwrap_or_default();
        assert!(sent.contains("tok-0001-secret"));
    }
}
