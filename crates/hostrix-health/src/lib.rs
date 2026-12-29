//! # Hostrix hostrix-health
//!
//! Is an instance well? Three ways to ask, each bounded in time:
//!
//! - **HTTP**: `GET <path>` on its port, healthy on a 2xx or 3xx status;
//! - **TCP**: its port accepts a connection, and keeps it when the instance
//!   is a container (its engine listens in its place);
//! - **command**: `sh -c <command>` exits with 0 (`$PORT` is its port).
//!
//! [`Policy`] says how often, how long each check may take, and the
//! thresholds: how many successes in a row make an instance healthy, how
//! many failures in a row make it unhealthy (one slow answer does not take
//! it out of the traffic).
//!
//! - [`wait_until_healthy`]: at start, the successes in a row within the
//!   grace period;
//! - [`watch`]: then, all along, the instance marked unhealthy and healthy
//!   again as the thresholds say, until it stops;
//! - [`LocalChecker`]: the [`HealthChecker`] port of the core.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hostrix_contracts::model::{ExecutionMode, HealthCheck, HealthReport};
use hostrix_contracts::ports::{CommandCheck, HealthChecker};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::InstanceId;
use hostrix_core::programs::{has_programs, with_programs};
use hostrix_manifest::plan::HealthPlan;
use hostrix_runtime::{Instances, is_alive};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// How health is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// The check.
    pub check: HealthCheck,
    /// Between two checks.
    pub interval: Duration,
    /// How long one check may take.
    pub timeout: Duration,
    /// How long a new instance has to become healthy.
    pub grace: Duration,
    /// Successes in a row before healthy.
    pub healthy_threshold: u32,
    /// Failures in a row before unhealthy.
    pub unhealthy_threshold: u32,
    /// Whether one that has only to open its port is also asked something at
    /// its start.
    pub asked: bool,
}

impl From<&HealthPlan> for Policy {
    fn from(plan: &HealthPlan) -> Self {
        Policy {
            check: plan.check.clone(),
            interval: Duration::from_secs(u64::from(plan.interval_secs.max(1))),
            timeout: Duration::from_secs(u64::from(plan.timeout_secs.max(1))),
            grace: Duration::from_secs(u64::from(plan.grace_secs)),
            healthy_threshold: plan.healthy_threshold.max(1),
            unhealthy_threshold: plan.unhealthy_threshold.max(1),
            asked: false,
        }
    }
}

impl Policy {
    /// `GET /` every second, three failures to be unhealthy.
    pub fn http_root(grace: Duration) -> Self {
        Policy {
            check: HealthCheck::Http { path: "/".into() },
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(5),
            grace,
            healthy_threshold: 1,
            unhealthy_threshold: 3,
            asked: false,
        }
    }
}

/// Where a command check runs: in its instance, or beside it when the instance
/// is a process of HOSTRIX itself.
#[derive(Debug, Clone, Default)]
pub struct CommandContext {
    /// The instance checked. None: no command is run.
    pub instance: Option<(Instances, InstanceId)>,
    /// Its folder (the artifact of a native instance).
    pub dir: Option<PathBuf>,
    /// Its variables (`PORT` is added).
    pub env: BTreeMap<String, String>,
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// How long an instance that answers nobody runs before it counts as healthy.
const RUNNING_FOR: Duration = Duration::from_secs(10);

/// The most read of the answer to a check, after its status.
const REST: u64 = 1024 * 1024;
/// How long it may take.
const REST_TIME: Duration = Duration::from_secs(1);

async fn http(path: &str, port: u16) -> Result<(), String> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| format!("cannot connect to port {port}: {e}"))?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: HOSTRIX-health\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("cannot send the request: {e}"))?;
    let mut head = [0u8; 64];
    let read = stream
        .read(&mut head)
        .await
        .map_err(|e| format!("no answer: {e}"))?;
    // The verdict is known; the rest is read aside, since an application cut
    // while it writes its answer may say so in its logs, at each check.
    tokio::spawn(async move {
        let (mut rest, mut nowhere) = (stream.take(REST), tokio::io::sink());
        let reading = tokio::io::copy(&mut rest, &mut nowhere);
        let _ = tokio::time::timeout(REST_TIME, reading).await;
    });
    let line = String::from_utf8_lossy(&head[..read]);
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    if (200..400).contains(&status) {
        Ok(())
    } else if status == 0 {
        Err("not an HTTP answer".to_owned())
    } else {
        Err(format!("GET {path} answered {status}"))
    }
}

/// How long an engine takes to say that nobody listens in a container.
const HANGS_UP: Duration = Duration::from_millis(200);

/// Whether someone listens on `port`. That of a container is held open by its
/// engine even when nothing listens inside: it then hangs up at once, where
/// an application waits for what it is asked, or speaks first.
async fn tcp(port: u16, container: bool) -> Result<(), String> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| format!("port {port} refuses connections: {e}"))?;
    if !container {
        return Ok(());
    }
    match tokio::time::timeout(HANGS_UP, stream.read_u8()).await {
        Err(_) | Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) => Err(
            "nothing listens in the container: the application stopped, or it does not listen on \
             $PORT at 0.0.0.0 (127.0.0.1 is the container alone)"
                .to_owned(),
        ),
    }
}

/// How long an application that opened its port has to say something.
const SAYS: Duration = Duration::from_secs(5);
/// How many times in a row it may hang up instead: some speak otherwise.
const HANGS: u32 = 10;

/// Whether an application that opened its port hangs up when it is asked `/`.
/// A server opens its port, then loads the application, and stops when it
/// cannot: whoever is asking then waits, and is cut. One that says nothing for
/// long speaks otherwise, or is slow: nothing is held against it.
async fn hangs_up(port: u16) -> bool {
    let asking = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        let request = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: HOSTRIX-health\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        stream.read_u8().await?;
        // Read aside, as for a check.
        tokio::spawn(async move {
            let (mut rest, mut nowhere) = (stream.take(REST), tokio::io::sink());
            let reading = tokio::io::copy(&mut rest, &mut nowhere);
            let _ = tokio::time::timeout(REST_TIME, reading).await;
        });
        std::io::Result::Ok(())
    };
    matches!(tokio::time::timeout(SAYS, asking).await, Ok(Err(_)))
}

/// Why a check did not pass.
enum Why {
    /// This time.
    Now(String),
    /// Never: such an instance is not checked so.
    Never(String),
}

impl From<String> for Why {
    fn from(why: String) -> Self {
        Why::Now(why)
    }
}

/// Whether the instance runs still.
async fn running(context: &CommandContext) -> Result<(), Why> {
    let Some((instances, instance)) = &context.instance else {
        return Err(Why::Never("only an instance is known to run".into()));
    };
    match instances.refresh(*instance).await {
        Ok(seen) if seen.status.state.is_alive() => Ok(()),
        Ok(_) => Err(Why::Now("it does not run any more".into())),
        Err(error) => Err(Why::Now(error.to_string())),
    }
}

async fn command(text: &str, port: u16, context: &CommandContext) -> Result<(), Why> {
    let Some((instances, instance)) = &context.instance else {
        return Err(Why::Never("a command is run for an instance only".into()));
    };
    match instances.command_check(*instance, text).await {
        CommandCheck::Passed => Ok(()),
        CommandCheck::Failed(why) => Err(Why::Now(why)),
        CommandCheck::Impossible(why) => Err(Why::Never(why)),
        CommandCheck::Beside => Ok(beside(text, port, context).await?),
    }
}

/// Runs `command` with the rights of HOSTRIX.
async fn beside(command: &str, port: u16, context: &CommandContext) -> Result<(), String> {
    let mut env = context.env.clone();
    let usual = "/usr/local/bin:/usr/bin:/bin";
    if let Some(dir) = context.dir.as_deref().filter(|dir| has_programs(dir)) {
        with_programs(&mut env, &dir.display().to_string(), usual);
    }
    env.entry("PATH".to_owned())
        .or_insert_with(|| usual.to_owned());
    let mut child = tokio::process::Command::new("sh");
    child
        .arg("-c")
        .arg(command)
        .env_clear()
        .envs(&env)
        .env("PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = &context.dir {
        child.current_dir(dir);
    }
    let output = child
        .output()
        .await
        .map_err(|e| format!("cannot run the check: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.lines().last().unwrap_or_default().trim();
        Err(match output.status.code() {
            Some(code) if said.is_empty() => format!("the check exited with {code}"),
            Some(code) => format!("the check exited with {code}: {said}"),
            None => "the check was killed".to_owned(),
        })
    }
}

/// Checks the instance on `port` once, within `timeout`.
pub async fn probe(
    check: &HealthCheck,
    port: u16,
    timeout: Duration,
    context: &CommandContext,
) -> HealthReport {
    tried(check, port, timeout, context).await.0
}

/// The same, and whether it could pass another time.
async fn tried(
    check: &HealthCheck,
    port: u16,
    timeout: Duration,
    context: &CommandContext,
) -> (HealthReport, bool) {
    let started = Instant::now();
    let attempt = async {
        match check {
            HealthCheck::Http { path } => http(path, port).await.map_err(Why::Now),
            HealthCheck::Tcp => {
                let container = context.instance.as_ref().is_some_and(|(all, one)| {
                    all.get(*one)
                        .is_ok_and(|instance| instance.mode == ExecutionMode::Container)
                });
                tcp(port, container).await.map_err(Why::Now)
            }
            HealthCheck::Command { command: text } => command(text, port, context).await,
            HealthCheck::Running => running(context).await,
        }
    };
    let result = tokio::time::timeout(timeout, attempt)
        .await
        .unwrap_or_else(|_| {
            let why = format!("no answer within {} ms", timeout.as_millis());
            Err(Why::Now(why))
        });
    let (healthy, detail, again) = match result {
        Ok(()) => (true, None, true),
        Err(Why::Now(why)) => (false, Some(why), true),
        Err(Why::Never(why)) => (false, Some(why), false),
    };
    let report = HealthReport {
        healthy,
        latency_ms: millis(started),
        detail,
    };
    (report, again)
}

/// Waits until the instance on `port` passes `policy.healthy_threshold`
/// checks in a row, for at most `policy.grace`; how long it took.
pub async fn wait_until_healthy(
    policy: &Policy,
    port: u16,
    context: &CommandContext,
) -> HostrixResult<Duration> {
    let started = Instant::now();
    // Whatever starts runs for a moment.
    let steady = match policy.check {
        HealthCheck::Running => RUNNING_FOR.min(policy.grace / 2),
        _ => Duration::ZERO,
    };
    let mut in_a_row = 0;
    let mut last = None;
    let mut hung_up = 0;
    let asked = policy.asked && policy.check == HealthCheck::Tcp;
    loop {
        let (report, again) = tried(&policy.check, port, policy.timeout, context).await;
        if !again {
            return Err(HostrixError::NotImplemented(
                report.detail.unwrap_or_default(),
            ));
        }
        if report.healthy {
            in_a_row += 1;
            if in_a_row >= policy.healthy_threshold && started.elapsed() >= steady {
                if !asked || hung_up >= HANGS || !hangs_up(port).await {
                    return Ok(started.elapsed());
                }
                hung_up += 1;
                last = Some("it opens its port, and hangs up".to_owned());
            }
        } else {
            in_a_row = 0;
            last = report.detail;
        }
        if started.elapsed() >= policy.grace {
            return Err(HostrixError::Timeout(format!(
                "the instance did not become healthy within {} s{}",
                policy.grace.as_secs(),
                last.map(|l| format!(" ({l})")).unwrap_or_default()
            )));
        }
        // At start, ask more often than once the instance runs.
        tokio::time::sleep(policy.interval.min(Duration::from_millis(200))).await;
    }
}

/// The verdict of a run of checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    healthy: bool,
    successes: u32,
    failures: u32,
}

impl Verdict {
    /// Starts healthy (the instance passed its start).
    pub const fn healthy() -> Self {
        Verdict {
            healthy: true,
            successes: 0,
            failures: 0,
        }
    }

    /// Whether it is healthy now.
    pub const fn is_healthy(&self) -> bool {
        self.healthy
    }

    /// Records a check; `Some(healthy)` when the verdict changes.
    pub fn record(&mut self, ok: bool, policy: &Policy) -> Option<bool> {
        if ok {
            self.successes += 1;
            self.failures = 0;
            if !self.healthy && self.successes >= policy.healthy_threshold {
                self.healthy = true;
                return Some(true);
            }
        } else {
            self.failures += 1;
            self.successes = 0;
            if self.healthy && self.failures >= policy.unhealthy_threshold {
                self.healthy = false;
                return Some(false);
            }
        }
        None
    }
}

/// Checks the instance all along, marking it unhealthy and healthy again
/// in `instances` as the thresholds say; ends when it stops.
pub fn watch(
    instances: Instances,
    instance: InstanceId,
    port: u16,
    policy: Policy,
    context: CommandContext,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut verdict = Verdict::healthy();
        loop {
            tokio::time::sleep(policy.interval).await;
            match instances.get(instance) {
                Ok(current)
                    if is_alive(current.status.state)
                        && current.status.state
                            != hostrix_contracts::model::InstanceState::Stopping => {}
                _ => return,
            }
            let report = probe(&policy.check, port, policy.timeout, &context).await;
            if let Some(healthy) = verdict.record(report.healthy, &policy) {
                if !healthy {
                    tracing::warn!(%instance, detail = ?report.detail, "instance unhealthy");
                } else {
                    tracing::info!(%instance, "instance healthy again");
                }
                if instances.health(instance, healthy).is_err() {
                    return;
                }
            }
        }
    })
}

/// Checks instances on this server.
#[derive(Debug, Clone, Default)]
pub struct LocalChecker {
    /// How long a check may take.
    pub timeout: Option<Duration>,
}

#[async_trait]
impl HealthChecker for LocalChecker {
    async fn check(&self, check: &HealthCheck, port: u16) -> HostrixResult<HealthReport> {
        let timeout = self.timeout.unwrap_or(Duration::from_secs(5));
        Ok(probe(check, port, timeout, &CommandContext::default()).await)
    }
}

#[cfg(test)]
mod tests;
