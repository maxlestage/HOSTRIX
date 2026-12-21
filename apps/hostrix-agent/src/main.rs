//! hostrix-agent — the part of HOSTRIX that runs as root, kept small so
//! that `hostrixd`, and the applications it starts, need no privilege.
//!
//! - it applies the firewall of the server (`[firewall]` in `hostrix.toml`):
//!   the nftables table `inet hostrix`, then the journal of the SSH server
//!   read as it is written, the addresses failing to come in banned;
//! - it updates HOSTRIX, itself included (`[updates]`, [`update`]): by
//!   hand, or every `check_every_hours` when `auto` is on;
//! - with `[deployments] native_isolation = "systemd"`, it makes the
//!   services of the applications for hostrixd ([`units`]), each by its own
//!   rules.
//!
//! ```text
//! hostrix-agent --config /etc/hostrix/hostrix.toml
//! hostrix-agent --print-firewall          # the rules it would apply, nothing applied
//! hostrix-agent --unban 203.0.113.5       # lifts a ban (then: systemctl reload hostrix-agent)
//! hostrix-agent --check-update            # says whether a newer release is out
//! hostrix-agent --update                  # installs it
//! ```
//!
//! `systemctl reload hostrix-agent` (SIGHUP) reads the configuration and
//! the bans again and applies them. When it stops, the rules stay.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use hostrix_config::HostrixConfig;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::{SharedClock, SystemClock};
use hostrix_firewall::{Cidr, Firewall, GuardPolicy, NftCommand, Policy};
use tokio::io::BufReader;

mod units;
mod update;

/// The configuration read when none is given, if it exists.
const DEFAULT_CONFIG: &str = "/etc/hostrix/hostrix.toml";

#[derive(Parser, Debug)]
#[command(
    name = "hostrix-agent",
    about = "HOSTRIX agent: the firewall of the server",
    version
)]
struct Cli {
    /// The configuration (`/etc/hostrix/hostrix.toml` if it exists).
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Where the agent keeps its state (the bans).
    #[arg(long, default_value = "/var/lib/hostrix-agent")]
    state_dir: PathBuf,
    /// Prints the rules it would apply, and exits.
    #[arg(long)]
    print_firewall: bool,
    /// Lifts the ban of this address, and exits.
    #[arg(long)]
    unban: Option<IpAddr>,
    /// Says whether a newer release is out, and exits.
    #[arg(long)]
    check_update: bool,
    /// Installs the latest release if newer, and exits.
    #[arg(long)]
    update: bool,
    /// RUST_LOG-style log filter.
    #[arg(short, long, default_value = "info")]
    log: String,
}

/// What the firewall lets in, from the configuration: SSH, the ports of
/// the proxy, that of the API when it listens beyond the loopback, and
/// what `[firewall]` opens.
fn policy(config: &HostrixConfig) -> HostrixResult<Policy> {
    let f = &config.firewall;
    let mut tcp_ports = vec![config.proxy.http_port, config.proxy.https_port];
    if !config.api.listen.ip().is_loopback() {
        tcp_ports.push(config.api.listen.port());
    }
    tcp_ports.extend(&f.open_tcp);
    let trusted = f
        .trusted
        .iter()
        .map(|network| network.parse::<Cidr>())
        .collect::<HostrixResult<Vec<_>>>()?;
    Ok(Policy {
        ssh_ports: f.ssh_ports.clone(),
        tcp_ports,
        udp_ports: f.open_udp.clone(),
        ssh_connections_per_minute: f.ssh_connections_per_minute,
        ping: f.ping,
        trusted,
        trusted_interfaces: f.trusted_interfaces.clone(),
    })
}

fn guard_policy(config: &HostrixConfig) -> GuardPolicy {
    let f = &config.firewall;
    GuardPolicy {
        failures: f.ban_after_failures,
        window: Duration::from_secs(f.failure_window_secs),
        ban: Duration::from_secs(f.ban_secs),
        max_ban: Duration::from_secs(f.max_ban_secs),
    }
}

fn firewall(config: &HostrixConfig, state_dir: &Path) -> HostrixResult<Firewall> {
    let clock: SharedClock = Arc::new(SystemClock);
    let nft = Arc::new(NftCommand::new(&config.firewall.nft));
    Firewall::new(policy(config)?, guard_policy(config), nft, clock)?
        .with_state_file(&state_dir.join("bans.json"))
}

fn updater(
    config: &HostrixConfig,
    path: Option<&Path>,
    state_dir: &Path,
) -> HostrixResult<update::Updater> {
    let services = Arc::new(update::Systemd::new(config.api.listen)?);
    let config_file = path.unwrap_or(Path::new(DEFAULT_CONFIG));
    Ok(update::Updater::new(
        update::releases(&config.updates.url)?,
        services,
        update::Layout::system(state_dir),
        hostrix_core::version(),
        config_file,
    )
    .with_health_timeout(Duration::from_secs(config.updates.health_timeout_secs)))
}

/// Updates HOSTRIX every `check_every_hours` (the first look ten minutes
/// after the start); returns once updated, for the agent to restart on its
/// new program.
async fn update_every(updater: update::Updater, every: Duration) {
    tokio::time::sleep(Duration::from_secs(600).min(every)).await;
    loop {
        match updater.update(false).await {
            Ok(update::Outcome::Updated { from, to }) => {
                tracing::info!(%from, %to, "HOSTRIX updated: the agent restarts on its new program");
                return;
            }
            Ok(update::Outcome::UpToDate(_)) => {}
            Err(error) => tracing::error!(%error, "the update failed"),
        }
        tokio::time::sleep(every).await;
    }
}

fn load(path: Option<&Path>) -> HostrixResult<HostrixConfig> {
    HostrixConfig::load(path)
}

/// Reads the journal of the SSH server for ever, starting it again when it
/// stops.
async fn watch(firewall: Arc<Firewall>) {
    loop {
        let child = hostrix_firewall::journal_command()
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take()
                    && let Err(error) = firewall.follow(BufReader::new(stdout)).await
                {
                    tracing::warn!(%error, "the journal of the SSH server could not be read");
                }
                let _ = child.kill().await;
            }
            Err(error) => tracing::warn!(%error, "journalctl cannot run: SSH failures not watched"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn run(path: Option<PathBuf>, state_dir: PathBuf) -> HostrixResult<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut config = load(path.as_deref())?;
    loop {
        let watching = if config.firewall.enabled {
            let firewall = Arc::new(firewall(&config, &state_dir)?);
            firewall.apply().await?;
            tracing::info!(
                ssh = ?firewall.policy().ssh_ports,
                tcp = ?firewall.policy().tcp_ports,
                bans = firewall.bans().len(),
                "firewall applied"
            );
            Some(tokio::spawn(watch(firewall)))
        } else {
            tracing::info!("firewall off ([firewall] enabled = false): nothing applied");
            None
        };
        let services = if config.deployments.native_isolation == "systemd" {
            Some(units::start(
                &config,
                Path::new(hostrix_native::broker::SOCKET),
            )?)
        } else {
            None
        };
        let mut updating = if config.updates.auto {
            let every = Duration::from_secs(u64::from(config.updates.check_every_hours) * 3600);
            tokio::spawn(update_every(
                updater(&config, path.as_deref(), &state_dir)?,
                every,
            ))
        } else {
            tokio::spawn(std::future::pending())
        };
        let reload = tokio::select! {
            _ = hangup.recv() => true,
            _ = terminate.recv() => false,
            _ = tokio::signal::ctrl_c() => false,
            // Updated: out, for systemd to start the new program.
            _ = &mut updating => false,
        };
        updating.abort();
        if let Some(watching) = watching {
            watching.abort();
        }
        if let Some(services) = services {
            services.abort();
        }
        if !reload {
            tracing::info!("stopped: the rules stay in place");
            return Ok(());
        }
        match load(path.as_deref()) {
            Ok(new) => config = new,
            Err(error) => tracing::error!(%error, "the configuration kept: the new one is wrong"),
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let filter = tracing_subscriber::EnvFilter::try_new(&cli.log)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let path = cli.config.clone().or_else(|| {
        let default = PathBuf::from(DEFAULT_CONFIG);
        default.exists().then_some(default)
    });
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrix-agent: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        if cli.print_firewall {
            let config = load(path.as_deref())?;
            print!("{}", firewall(&config, &cli.state_dir)?.ruleset());
            return Ok(());
        }
        if let Some(address) = cli.unban {
            let config = load(path.as_deref())?;
            let had = firewall(&config, &cli.state_dir)?.unban(address).await?;
            println!(
                "{address}: {}; then `systemctl reload hostrix-agent`",
                if had { "ban lifted" } else { "was not banned" }
            );
            return Ok(());
        }
        if cli.check_update || cli.update {
            let config = load(path.as_deref())?;
            let updater = updater(&config, path.as_deref(), &cli.state_dir)?;
            if cli.check_update {
                match updater.newer().await? {
                    Some(version) => println!(
                        "HOSTRIX {version} is out (this is {}): hostrix-agent --update",
                        hostrix_core::version()
                    ),
                    None => println!("HOSTRIX {} is the latest", hostrix_core::version()),
                }
                return Ok(());
            }
            match updater.update(true).await? {
                update::Outcome::Updated { from, to } => println!("HOSTRIX updated: {from} → {to}"),
                update::Outcome::UpToDate(version) => println!("HOSTRIX {version} is the latest"),
            }
            return Ok(());
        }
        tracing::info!(version = %hostrix_core::version(), "hostrix-agent starting");
        run(path, cli.state_dir).await
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hostrix-agent: {error}");
            match error {
                HostrixError::Config(_) => ExitCode::from(2),
                _ => ExitCode::FAILURE,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_comes_from_the_configuration() {
        let config = HostrixConfig::from_toml_str(
            "[firewall]\nenabled = true\nssh_ports = [2222]\nopen_tcp = [25]\nopen_udp = [443]\n\
             trusted = [\"198.51.100.0/24\"]\nping = false\n\
             [proxy]\nhttp_port = 8080\nhttps_port = 8443",
        )
        .unwrap();
        let policy = policy(&config).unwrap();
        assert_eq!(policy.ssh_ports, [2222]);
        assert_eq!(policy.tcp_ports, [8080, 8443, 25]);
        assert_eq!(policy.udp_ports, [443]);
        assert_eq!(policy.trusted[0].to_string(), "198.51.100.0/24");
        assert!(!policy.ping);
        assert_eq!(policy.trusted_interfaces, ["docker0"]);
        let script = policy.ruleset(&[], chrono::Utc::now());
        assert!(
            script.contains("tcp dport { 25, 2222, 8080, 8443 } accept"),
            "{script}"
        );

        // The API, on the loopback by default, stays closed; open when it
        // listens beyond.
        let config = HostrixConfig::from_toml_str("[api]\nlisten = \"0.0.0.0:7070\"").unwrap();
        assert_eq!(policy_ports(&config), [80, 443, 7070]);
        assert_eq!(policy_ports(&HostrixConfig::default()), [80, 443]);

        let guard = guard_policy(&HostrixConfig::default());
        assert_eq!(guard, GuardPolicy::default());
    }

    fn policy_ports(config: &HostrixConfig) -> Vec<u16> {
        policy(config).unwrap().tcp_ports
    }

    #[tokio::test]
    async fn bans_are_kept_in_the_state_directory() {
        let dir = tempfile::tempdir().unwrap();
        let config = HostrixConfig::default();
        let firewall = firewall(&config, dir.path()).unwrap();
        assert!(firewall.bans().is_empty());
        assert!(firewall.ruleset().contains("table inet hostrix {"));
        std::fs::write(dir.path().join("bans.json"), "[").unwrap();
        assert!(super::firewall(&config, dir.path()).is_err());
    }
}
