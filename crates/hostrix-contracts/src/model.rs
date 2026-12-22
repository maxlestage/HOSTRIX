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
            Stack::Java => "Java",
            Stack::Dotnet => ".NET",
            Stack::Rythme => "Rythme",
            Stack::Static => "Static site",
            Stack::Docker => "Docker",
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

    /// Why this version of HOSTRIX cannot deploy so; `None` when it can.
    pub fn unavailable(self) -> Option<String> {
        match self {
            Strategy::Standard | Strategy::ZeroDowntime | Strategy::BlueGreen => None,
            Strategy::Canary => Some(format!(
                "the {} strategy is not available in this version of HOSTRIX: use standard or \
                 zero_downtime",
                self.name()
            )),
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
