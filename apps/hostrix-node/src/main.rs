//! hostrix-node — a remote node of HOSTRIX.
//!
//! It runs on a machine of the cluster, without any port of its own: it
//! dials out to the Control Plane (`[cluster] listen` of hostrixd) over
//! mutual TLS, with the enrollment `POST /v1/nodes` gave once, says hello,
//! sends its heartbeats and runs what it is asked. The instances run with
//! the same runtime as on the machine of hostrixd
//! (`hostrix_deploy::node::this_machine`: native processes, containers when
//! a Docker socket answers, a supervisor), and the protocol is that of
//! `hostrix_nodes::agent`: nothing is written twice.
//!
//! ```text
//! hostrix-node --enrollment /etc/hostrix/node.json --control control.example.com:7443
//! ```
//!
//! Alone, it goes on: the instances the Control Plane validated are kept
//! in its journal (`<data-dir>/state`) and started again if it restarts,
//! its events queued and sent once it is connected again. A lost connection
//! is tried again, waiting longer each time (up to a minute). Refused by the Control Plane (revoked, unknown, no version in
//! common), it stops with the code 3, saying why.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use clap::Parser;
use hostrix_agent_protocol::{Capacity, tls};
use hostrix_contracts::node::DataPlane;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::{SharedClock, SystemClock};
use hostrix_nodes::Enrollment;
use hostrix_nodes::agent::{CapacityProbe, Ended, NodeAgent};
use hostrix_nodes::journal::Journal;

#[derive(Parser, Debug)]
#[command(name = "hostrix-node", version, about = "A remote node of HOSTRIX")]
struct Cli {
    /// What `POST /v1/nodes` answered for this node (JSON).
    #[arg(long, env = "HOSTRIX_NODE_ENROLLMENT")]
    enrollment: PathBuf,
    /// Where the Control Plane listens for its nodes (`host:port`).
    #[arg(long, env = "HOSTRIX_NODE_CONTROL")]
    control: String,
    /// Where the node keeps the logs and the volumes of its instances.
    #[arg(long, default_value = "/var/lib/hostrix-node")]
    data_dir: PathBuf,
    /// The ports of its instances.
    #[arg(long, default_value = "21000-21999")]
    ports: String,
    /// Seconds between two heartbeats.
    #[arg(long, default_value_t = 10)]
    heartbeat_secs: u64,
    /// What the volumes of its instances may hold, in MiB.
    #[arg(long, default_value_t = 10_240)]
    volume_quota_mib: u64,
}

/// What this machine has free, read by sysinfo.
struct Machine {
    probe: Mutex<hostrix_metrics::SystemProbe>,
    data: PathBuf,
    node: Arc<dyn DataPlane>,
    cores: u64,
}

impl CapacityProbe for Machine {
    fn capacity(&self) -> Capacity {
        use hostrix_metrics::Probe as _;
        let sample = self
            .probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .host(&self.data);
        let (start, end) = self.node.port_range();
        let ports = u32::from(end - start) + 1;
        let used = u32::try_from(self.node.running()).unwrap_or(ports);
        let busy = (sample.cpu_percent.clamp(0.0, 100.0) / 100.0 * 1000.0) as u64;
        Capacity {
            cpu_millis: (self.cores * 1000).saturating_sub(busy * self.cores),
            memory_mib: sample.available_memory_mib().unwrap_or(0),
            disk_mib: sample.free_disk_mib().unwrap_or(0),
            ports: ports.saturating_sub(used),
        }
    }
}

fn ports(text: &str) -> HostrixResult<std::ops::RangeInclusive<u16>> {
    let bad = || HostrixError::Config(format!("--ports {text:?}: like 21000-21999"));
    let (start, end) = text.split_once('-').ok_or_else(bad)?;
    let (start, end): (u16, u16) = (
        start.trim().parse().map_err(|_| bad())?,
        end.trim().parse().map_err(|_| bad())?,
    );
    if start == 0 || start > end {
        return Err(bad());
    }
    Ok(start..=end)
}

/// Connects once and talks until the connection ends.
async fn session(
    agent: &NodeAgent,
    connector: &tokio_rustls::TlsConnector,
    control: &str,
) -> HostrixResult<Ended> {
    let socket = tokio::net::TcpStream::connect(control).await?;
    let stream = connector
        .connect(tls::control_server_name(), socket)
        .await
        .map_err(|e| HostrixError::Unavailable(format!("the handshake failed: {e}")))?;
    agent.run(stream).await
}

async fn run(cli: Cli) -> HostrixResult<String> {
    let text = std::fs::read_to_string(&cli.enrollment)?;
    let enrollment: Enrollment = serde_json::from_str(&text).map_err(|e| {
        HostrixError::Config(format!(
            "{}: not an enrollment ({e})",
            cli.enrollment.display()
        ))
    })?;
    let key = enrollment.protocol_key()?;
    let connector = tokio_rustls::TlsConnector::from(tls::client_config(
        &enrollment.ca_pem,
        &enrollment.identity(),
    )?);
    let clock: SharedClock = Arc::new(SystemClock);
    // What it keeps to go on alone: what it runs, what happened.
    let journal = Arc::new(Journal::open(&cli.data_dir.join("state"))?);
    let machine = hostrix_deploy::node::this_machine(
        &cli.data_dir.join("logs"),
        ports(&cli.ports)?,
        Some(hostrix_storage::Storage::new(
            cli.data_dir.join("volumes"),
            cli.volume_quota_mib.saturating_mul(1024 * 1024),
        )),
        Arc::clone(&journal) as Arc<dyn hostrix_contracts::events::EventSink>,
        Arc::clone(&clock),
        None,
        hostrix_deploy::node::ContainerSettings {
            secrets_dir: Some(cli.data_dir.join("secrets")),
            // Applications are kept apart on the server of hostrixd, where
            // the internal network is.
            apart: false,
        },
    )?;
    let node: Arc<dyn DataPlane> = Arc::new(machine.node);
    let probe = hostrix_metrics::SystemProbe::new()
        .ok_or_else(|| HostrixError::Unavailable("the machine cannot be measured".into()))?;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    let agent = NodeAgent {
        name: enrollment.node.clone(),
        key,
        capacity: Arc::new(Machine {
            probe: Mutex::new(probe),
            data: cli.data_dir.clone(),
            node: Arc::clone(&node),
            cores,
        }),
        node,
        clock,
        heartbeat: Duration::from_secs(cli.heartbeat_secs.max(1)),
        software: env!("CARGO_PKG_VERSION").to_owned(),
        journal,
    };
    // Its applications go on, with or without the Control Plane.
    match agent.restore().await {
        Ok(0) => {}
        Ok(started) => tracing::info!(started, "instances started again from the journal"),
        Err(error) => tracing::warn!(%error, "the journal was not read"),
    }
    tracing::info!(node = %agent.name, control = %cli.control, "hostrix-node starts");
    let mut wait = Duration::from_secs(1);
    loop {
        match session(&agent, &connector, &cli.control).await {
            Ok(Ended::Refused(reason)) => return Ok(reason),
            Ok(Ended::Closed) => {
                tracing::warn!("the Control Plane closed the connection");
                wait = Duration::from_secs(1);
            }
            Err(error) => tracing::warn!(%error, "no connection to the Control Plane"),
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("hostrix-node: {error}");
            return ExitCode::from(1);
        }
    };
    runtime.block_on(async {
        tokio::select! {
            outcome = run(cli) => match outcome {
                Ok(reason) => {
                    eprintln!("hostrix-node: refused by the Control Plane: {reason}");
                    ExitCode::from(3)
                }
                Err(error) => {
                    eprintln!("hostrix-node: {error}");
                    ExitCode::from(2)
                }
            },
            _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_ranges_are_read_strictly() {
        assert_eq!(ports("21000-21999").unwrap(), 21000..=21999);
        assert_eq!(ports(" 1 - 2 ").unwrap(), 1..=2);
        for bad in ["", "21000", "0-10", "10-1", "a-b", "1-70000"] {
            assert!(ports(bad).is_err(), "{bad}");
        }
    }
}
