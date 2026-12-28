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
//! is tried again, waiting longer each time (up to ten seconds). Refused by the Control Plane (revoked, unknown, no version in
//! common), it stops with the code 3, saying why.
//!
//! The instances of the deployments run here too
//! ([`hostrix_nodes::outpost`]): the node receives their artifacts, installs
//! their runtimes and carries their traffic, over connections it opens.
//!
//! Told to (`--edge-http`, `--edge-https`), it is an **edge** too
//! ([`edge`](mod@edge)): it answers the visitors near it, for the applications that
//! ask for it.
//!
//! The Control Plane may give it the program of a newer release, signed by
//! a key of the releases (those of the enrollment, or `--release-keys`):
//! the node stops its instances, starts on it, starts them again, and goes
//! back to the program before if it is not welcomed within
//! `--trial-secs` ([`hostrix_nodes::software`]). The program installed
//! only starts the one of the last update.

mod databases;
mod edge;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use clap::Parser;
use hostrix_agent_protocol::{Capacity, InstanceUsage, Machine, tls};
use hostrix_contracts::node::{DataPlane, NodeInstance};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::{SharedClock, SystemClock};
use hostrix_core::id::InstanceId;
use hostrix_nodes::Enrollment;
use hostrix_nodes::agent::{CapacityProbe, Ended, NodeAgent};
use hostrix_nodes::controls::Controls;
use hostrix_nodes::identity::Credentials;
use hostrix_nodes::journal::Journal;
use hostrix_nodes::outpost::{Dialer, Outpost};
use hostrix_nodes::software::Software;

#[derive(Parser, Debug)]
#[command(name = "hostrix-node", version = version(), about = "A remote node of HOSTRIX")]
struct Cli {
    /// What `POST /v1/nodes` answered for this node (JSON).
    #[arg(long, env = "HOSTRIX_NODE_ENROLLMENT")]
    enrollment: PathBuf,
    /// Where the Control Plane listens for its nodes (`host:port`); several,
    /// separated by commas, when it is on several servers.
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
    /// Where Rythme and Facile are published, for the applications that run
    /// on them (Node.js and Go come from their publishers).
    #[arg(
        long,
        default_value = "https://pub-557c67d3ac8344c8a14acaf22f106562.r2.dev"
    )]
    rythme_facile_url: String,
    /// The public keys the releases of HOSTRIX are signed with, besides
    /// those of the enrollment: it updates to what they signed only.
    #[arg(long, env = "HOSTRIX_NODE_RELEASE_KEYS", value_delimiter = ',')]
    release_keys: Vec<String>,
    /// What it gives to databases, in containers: copies that follow those
    /// of hostrixd and take their place. `cpus=2,memory-mib=4096,disk-mib=20480`;
    /// nothing: it runs none.
    #[arg(long, env = "HOSTRIX_NODE_DATABASES", value_parser = databases::gives)]
    databases: Option<hostrix_contracts::cloud::Capacity>,
    /// The ports of the loopback its databases listen on: like those of its
    /// instances, below the ones Linux takes for connections going out.
    #[arg(long, default_value = "22000-22099")]
    database_ports: String,
    /// Where it answers the visitors near it, as an edge, over HTTP
    /// (`[::]:80`); nothing: it is not an edge.
    #[arg(long, env = "HOSTRIX_NODE_EDGE_HTTP")]
    edge_http: Option<std::net::SocketAddr>,
    /// The same over HTTPS (`[::]:443`), with the certificates its server
    /// gives it.
    #[arg(long, env = "HOSTRIX_NODE_EDGE_HTTPS")]
    edge_https: Option<std::net::SocketAddr>,
    /// The memory for what it gives again as an edge, in MiB.
    #[arg(long, env = "HOSTRIX_NODE_EDGE_CACHE_MIB", default_value_t = 512)]
    edge_cache_mib: u64,
    /// Seconds the program of an update has to be welcomed by the Control
    /// Plane before the one before it runs again.
    #[arg(long, default_value_t = 240)]
    trial_secs: u64,
}

/// Its version, as one text in the program: what `hostrix-node/` names is
/// what it says of itself.
static SOFTWARE: &str = concat!("hostrix-node/", env!("CARGO_PKG_VERSION"));

fn version() -> &'static str {
    std::hint::black_box(SOFTWARE).trim_start_matches("hostrix-node/")
}

/// How long its instances have to stop before it starts on another program.
const INSTANCES_STOP: Duration = Duration::from_secs(10);

/// The longest wait between two connections: less than the time after which
/// the Control Plane moves what the node runs (`[cluster]
/// heartbeat_timeout_secs`, 30 by default).
const RECONNECT_MAX: Duration = Duration::from_secs(10);

/// What the node does once it is done.
enum End {
    /// Refused by the Control Plane, saying why.
    Refused(String),
    /// It starts again on this program.
    Start(PathBuf),
    /// systemd is to start it again: the ports it keeps open for it go to
    /// the program it starts, which goes on to the one of the update.
    Again,
}

/// What this machine has, read by sysinfo.
struct ThisMachine {
    probe: Mutex<hostrix_metrics::SystemProbe>,
    data: PathBuf,
    node: Arc<dyn DataPlane>,
    cores: u64,
}

impl CapacityProbe for ThisMachine {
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

    fn machine(&self) -> Option<Machine> {
        use hostrix_metrics::Probe as _;
        let mut probe = self.probe.lock().unwrap_or_else(PoisonError::into_inner);
        let (cpu, system, kernel) = probe.names();
        let sample = probe.host(&self.data);
        Some(Machine {
            cpu,
            cores: u32::try_from(self.cores).unwrap_or(u32::MAX),
            memory_mib: sample.memory_total >> 20,
            disk_mib: sample.disk_total >> 20,
            system,
            kernel,
        })
    }

    fn usage(&self, instances: &[NodeInstance]) -> Vec<InstanceUsage> {
        use hostrix_metrics::Probe as _;
        let pids: Vec<(InstanceId, u32)> = instances
            .iter()
            .filter(|i| i.status.state.is_alive())
            .filter_map(|i| Some((i.id, i.status.handle.as_deref()?.parse().ok()?)))
            .collect();
        if pids.is_empty() {
            return Vec::new();
        }
        let asked: Vec<u32> = pids.iter().map(|(_, pid)| *pid).collect();
        let used = self
            .probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .processes(&asked);
        pids.into_iter()
            .filter_map(|(instance, pid)| {
                used.get(&pid).map(|u| InstanceUsage {
                    instance,
                    cpu_percent: u.cpu_percent,
                    memory_bytes: u.memory_bytes,
                })
            })
            .collect()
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

/// Past this, a server that does not answer is left for the next one.
const CONNECT_WITHIN: Duration = Duration::from_secs(10);

/// Connects once and talks until the connection ends.
async fn session(agent: &NodeAgent, control: &Controls) -> HostrixResult<Ended> {
    // Made each time: the certificate is replaced while this runs.
    let connector = tokio_rustls::TlsConnector::from(agent.credentials.client()?);
    // A machine that stopped may take the connection still, and never go on.
    let connecting = async {
        let socket = tokio::net::TcpStream::connect(control.current()).await?;
        let stream = connector.connect(tls::control_server_name(), socket).await;
        stream.map_err(|e| HostrixError::Unavailable(format!("the handshake failed: {e}")))
    };
    let stream = tokio::time::timeout(CONNECT_WITHIN, connecting)
        .await
        .map_err(|_| HostrixError::Timeout(format!("{control} does not answer")))??;
    agent.run(stream).await
}

fn enrollment(cli: &Cli) -> HostrixResult<Enrollment> {
    let text = std::fs::read_to_string(&cli.enrollment)?;
    serde_json::from_str(&text).map_err(|e| {
        HostrixError::Config(format!(
            "{}: not an enrollment ({e})",
            cli.enrollment.display()
        ))
    })
}

/// What systemd starts again (`Restart=on-failure`).
const AGAIN: u8 = 4;

/// This node as an edge, when it is told to be one, and whether systemd
/// gave it its ports.
fn edge(
    cli: &Cli,
    dialer: Dialer,
    node: &Arc<dyn DataPlane>,
    stopped: &tokio::sync::watch::Receiver<bool>,
) -> HostrixResult<(Option<Arc<dyn hostrix_nodes::agent::NodeEdge>>, bool)> {
    if cli.edge_http.is_none() && cli.edge_https.is_none() {
        return Ok((None, false));
    }
    let mut inherited = edge::inherited();
    let given = !inherited.is_empty();
    let edge = edge::Edge::open(
        &cli.data_dir.join("edge"),
        dialer,
        Arc::clone(node),
        hostrix_proxy::Limits {
            cache: cli.edge_cache_mib.saturating_mul(1024 * 1024),
            ..hostrix_proxy::Limits::default()
        },
    )?;
    let http = edge::listener(cli.edge_http, &mut inherited)?;
    let https = edge::listener(cli.edge_https, &mut inherited)?;
    edge.serve(http, https, stopped)?;
    Ok((Some(edge), given))
}

/// Its program, and those of its updates.
fn software(cli: &Cli, enrollment: &Enrollment) -> HostrixResult<Software> {
    let keys = [enrollment.release_keys.as_slice(), &cli.release_keys].concat();
    Ok(Software::new(
        &cli.data_dir.join("software"),
        hostrix_update::Keys::parse(&keys)?,
        version(),
    ))
}

async fn run(cli: Cli) -> HostrixResult<End> {
    let enrollment = enrollment(&cli)?;
    let software = Arc::new(software(&cli, &enrollment)?);
    if let Some(program) = software.chosen() {
        return Ok(End::Start(program));
    }
    let trial_ends = software
        .on_trial()
        .then(|| tokio::time::Instant::now() + Duration::from_secs(cli.trial_secs));
    let key = enrollment.protocol_key()?;
    let control = Controls::parse(&cli.control)?;
    let clock: SharedClock = Arc::new(SystemClock);
    // What it keeps to go on alone: what it runs, what happened.
    let state = cli.data_dir.join("state");
    let journal = Arc::new(Journal::open(&state)?);
    // The certificate of its enrollment, or the last one it was given.
    let credentials = Credentials::open(&state, enrollment.identity(), &enrollment.ca_pem)?;
    let credentials = Arc::new(credentials);
    // What the instances of the deployments run: received, installed.
    let logs = cli.data_dir.join("logs");
    let runtimes = cli.data_dir.join("runtimes");
    let dialer = Dialer::new(control.clone(), Arc::clone(&credentials));
    let databases = databases::databases(&cli, &enrollment.node, &dialer)?;
    let to_origin = dialer.clone();
    let outpost = Outpost::new(
        hostrix_artifacts::ArtifactStore::new(cli.data_dir.join("artifacts"), Arc::clone(&clock)),
        &runtimes,
        &logs,
        dialer,
    )
    .with_runtimes(Arc::new(hostrix_dependency::Installer::published(
        &runtimes,
        &cli.rythme_facile_url,
    )?));
    let machine = hostrix_deploy::node::this_machine(
        &logs,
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
            // They are built by hostrixd.
            builds: hostrix_container::BuildLimits::default(),
        },
    )?;
    let node: Arc<dyn DataPlane> = Arc::new(machine.node);
    let (_serving, stopped) = tokio::sync::watch::channel(false);
    let (edge, given) = edge(&cli, to_origin, &node, &stopped)?;
    let probe = hostrix_metrics::SystemProbe::new()
        .ok_or_else(|| HostrixError::Unavailable("the machine cannot be measured".into()))?;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
    let agent = NodeAgent {
        name: enrollment.node.clone(),
        key,
        capacity: Arc::new(ThisMachine {
            probe: Mutex::new(probe),
            data: cli.data_dir.clone(),
            node: Arc::clone(&node),
            cores,
        }),
        node,
        clock,
        heartbeat: Duration::from_secs(cli.heartbeat_secs.max(1)),
        quiet: hostrix_nodes::agent::QUIET,
        software: version().to_owned(),
        journal,
        updates: Some(Arc::clone(&software)),
        credentials,
        outpost: Some(Arc::new(outpost)),
        databases,
        edge,
    };
    // Its applications go on, with or without the Control Plane.
    match agent.restore().await {
        Ok(0) => {}
        Ok(started) => tracing::info!(started, "instances started again from the journal"),
        Err(error) => tracing::warn!(%error, "the journal was not read"),
    }
    tracing::info!(node = %agent.name, version = version(), control = %cli.control, "hostrix-node starts");
    let talking = async {
        match talk(&agent, &control).await {
            End::Start(_) if given => End::Again,
            end => end,
        }
    };
    tokio::pin!(talking);
    if let Some(ends) = trial_ends {
        // The program of an update: kept once welcomed, or not at all.
        loop {
            tokio::select! {
                end = &mut talking => match end {
                    End::Refused(reason) if software.on_trial() => {
                        software.refuse();
                        return Err(HostrixError::Unavailable(format!(
                            "the program of the update is refused by the Control Plane: {reason}"
                        )));
                    }
                    end => return Ok(end),
                },
                () = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            if !software.on_trial() {
                break;
            }
            if tokio::time::Instant::now() >= ends {
                software.refuse();
                return Err(HostrixError::Timeout(
                    "the program of the update was not welcomed by the Control Plane in time"
                        .into(),
                ));
            }
        }
    }
    Ok(talking.await)
}

/// Talks with the Control Plane until it refuses the node, or gives it
/// another program: its instances are then stopped, for it to start them.
async fn talk(agent: &NodeAgent, control: &Controls) -> End {
    let mut wait = Duration::from_secs(1);
    loop {
        match session(agent, control).await {
            Ok(Ended::Refused(reason)) => return End::Refused(reason),
            // Revoked while it was away, or while it was speaking.
            Err(error) if tls::revoked(&error) => {
                return End::Refused("the certificate of this node is revoked".into());
            }
            Ok(Ended::Updated) => {
                let program = agent.updates.as_ref().and_then(|updates| updates.chosen());
                let Some(program) = program else {
                    tracing::error!("the program of the update is not there: this one goes on");
                    continue;
                };
                // Kept in the journal: the next program starts them again.
                let mut stopping = tokio::task::JoinSet::new();
                for instance in agent.node.all_instances() {
                    let node = Arc::clone(&agent.node);
                    stopping.spawn(async move {
                        node.retire(instance.id, INSTANCES_STOP).await;
                    });
                }
                while stopping.join_next().await.is_some() {}
                return End::Start(program);
            }
            Ok(Ended::Closed) => {
                tracing::warn!("the Control Plane closed the connection");
                wait = Duration::from_secs(1);
            }
            Err(error) => {
                tracing::warn!(%error, %control, "no connection to the Control Plane");
                // Only one of the servers listens: the next one, at once.
                if !control.advance() {
                    continue;
                }
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(RECONNECT_MAX);
    }
}

/// Runs `program` in the place of this one, with the same arguments. Only
/// comes back when it cannot.
fn start(program: &std::path::Path) -> ExitCode {
    tracing::info!(program = %program.display(), "starting on the program of the update");
    let mut command = std::process::Command::new(program);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    let error = std::os::unix::process::CommandExt::exec(&mut command);
    #[cfg(not(unix))]
    let error = std::io::Error::other("only on Unix");
    eprintln!("hostrix-node: {}: {error}", program.display());
    ExitCode::from(1)
}

fn main() -> ExitCode {
    // Asked to host a function, inside the confinement of an instance, this
    // program does nothing else.
    if let Some(code) = hostrix_functions::asked() {
        return code;
    }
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
    let next = runtime.block_on(async {
        tokio::select! {
            outcome = run(cli) => match outcome {
                Ok(End::Start(program)) => Ok(program),
                Ok(End::Again) => {
                    tracing::info!("starting again on the program of the update");
                    Err(ExitCode::from(AGAIN))
                }
                Ok(End::Refused(reason)) => {
                    eprintln!("hostrix-node: refused by the Control Plane: {reason}");
                    Err(ExitCode::from(3))
                }
                Err(error) => {
                    eprintln!("hostrix-node: {error}");
                    Err(ExitCode::from(2))
                }
            },
            _ = tokio::signal::ctrl_c() => Err(ExitCode::SUCCESS),
        }
    });
    // Its ports, its files and its threads given back first.
    runtime.shutdown_timeout(Duration::from_secs(5));
    match next {
        Ok(program) => start(&program),
        Err(code) => code,
    }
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
