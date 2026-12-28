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
//! hostrix-agent --update                  # backs up, updates the nodes, installs it
//!
//! hostrix-agent --new-release-key FILE    # who publishes: a key to sign with
//! hostrix-agent --describe-release DIR    # writes DIR/RELEASE, signed with
//!                                         # RELEASE_KEY when it is given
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
use hostrix_firewall::safe::{Confirmation, Outcome};
use hostrix_firewall::{Cidr, Firewall, GuardPolicy, Nft, NftCommand, Policy};
use tokio::io::BufReader;

mod ports;
mod segments;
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
    /// Keeps the rules a reload just changed (`[firewall] confirm_secs`),
    /// and exits.
    #[arg(long)]
    confirm_firewall: bool,
    /// Sets the ports HOSTRIX gives aside in the kernel, for no
    /// connection to take one, and exits (what its service does first).
    #[arg(long)]
    set_ports_aside: bool,
    /// Says whether a newer release is out, and exits.
    #[arg(long)]
    check_update: bool,
    /// Installs the latest release if newer, and exits.
    #[arg(long)]
    update: bool,
    /// With `--update`: takes a release nobody signed, when the
    /// configuration gives no key (`[updates] public_keys`).
    #[arg(long, requires = "update")]
    allow_unsigned: bool,
    /// With `--update`: does not ask hostrixd to back up nor to update the
    /// nodes first, for a server where it no longer runs.
    #[arg(long, requires = "update")]
    alone: bool,
    /// Makes a key to sign releases with, kept in this new file, and prints
    /// its public key.
    #[arg(long, value_name = "FILE")]
    new_release_key: Option<PathBuf>,
    /// Writes what the release in this folder is (`RELEASE`), and its
    /// signature when RELEASE_KEY holds the key.
    #[arg(long, value_name = "DIR")]
    describe_release: Option<PathBuf>,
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
        metadata: f.cloud_metadata,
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
    firewall_with(
        config,
        state_dir,
        Arc::new(NftCommand::new(&config.firewall.nft)),
    )
}

fn firewall_with(
    config: &HostrixConfig,
    state_dir: &Path,
    nft: Arc<dyn Nft>,
) -> HostrixResult<Firewall> {
    let clock: SharedClock = Arc::new(SystemClock);
    Firewall::new(policy(config)?, guard_policy(config), nft, clock)?
        .with_state_file(&state_dir.join("bans.json"))
}

/// The file `hostrix-agent --confirm-firewall` writes, in the state of the
/// agent.
const CONFIRMED: &str = "firewall-confirmed";

/// How a reload that changed what comes in is confirmed, when it must be.
fn confirmation(config: &HostrixConfig, state_dir: &Path) -> Option<Confirmation> {
    let secs = config.firewall.confirm_secs;
    (secs > 0).then(|| Confirmation::new(state_dir.join(CONFIRMED), Duration::from_secs(secs)))
}

/// Applies the firewall of `config` without ever leaving the server worse
/// than it was: checked by the kernel, applied in one transaction, read
/// back, and taken back when it does not hold. When a reload changes what
/// comes in (`in_use` is what the rules in place were written from) and
/// `[firewall] confirm_secs` is set, the new rules wait that long to be
/// confirmed, then the ones before come back.
///
/// An error means the rules before are in place.
async fn settle(
    config: &HostrixConfig,
    in_use: Option<&HostrixConfig>,
    state_dir: &Path,
    nft: Arc<dyn Nft>,
) -> HostrixResult<Arc<Firewall>> {
    let firewall = Arc::new(firewall_with(config, state_dir, nft)?);
    let changed = in_use.is_some_and(|before| {
        before.firewall.enabled && policy(before).ok().as_ref() != Some(firewall.policy())
    });
    let confirmation = confirmation(config, state_dir).filter(|_| changed);
    if let Some(confirmation) = &confirmation {
        // One given for other rules does not count for these.
        confirmation.open()?;
    }
    match firewall.apply_safely().await? {
        Outcome::RolledBack { why } => Err(HostrixError::Unavailable(format!(
            "the new rules did not hold and were taken back: {why}"
        ))),
        Outcome::Applied(undo) => {
            if let Some(confirmation) = confirmation {
                let secs = confirmation.within().as_secs();
                tracing::warn!(
                    secs,
                    "what comes in changed: run `hostrix-agent --confirm-firewall` within {secs} s, or the rules before come back"
                );
                if !confirmation.wait(firewall.nft().as_ref(), &undo).await? {
                    return Err(HostrixError::Unavailable(format!(
                        "nobody confirmed the new rules within {secs} s: the ones before are back in place"
                    )));
                }
                tracing::info!("the new rules were confirmed: kept");
            }
            Ok(firewall)
        }
    }
}

/// The firewall in place for `config`, or none when it is off. A reload
/// whose rules do not hold, or that nobody confirms, keeps the rules and
/// the configuration before.
async fn firewall_of(
    config: &mut HostrixConfig,
    in_use: Option<&HostrixConfig>,
    state_dir: &Path,
) -> HostrixResult<Option<Arc<Firewall>>> {
    if !config.firewall.enabled {
        tracing::info!("firewall off ([firewall] enabled = false): nothing applied");
        return Ok(None);
    }
    let nft = Arc::new(NftCommand::new(&config.firewall.nft));
    match settle(config, in_use, state_dir, nft).await {
        Ok(firewall) => Ok(Some(firewall)),
        Err(error) => {
            // At the first start there is nothing to fall back on.
            let Some(before) = in_use else {
                return Err(error);
            };
            tracing::error!(%error, "the firewall before stays, and the configuration before stays in use until the next reload");
            *config = before.clone();
            if !config.firewall.enabled {
                return Ok(None);
            }
            Ok(Some(Arc::new(firewall(config, state_dir)?)))
        }
    }
}

/// Makes a key to sign releases with, in the new file `file`, readable by
/// its owner only: its public key.
fn new_release_key(file: &Path) -> HostrixResult<String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let (key, secret) = hostrix_update::ReleaseKey::generate()?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map_err(|e| HostrixError::Config(format!("{}: {e}", file.display())))?;
    writeln!(out, "{secret}")?;
    out.sync_all()?;
    Ok(key.public())
}

/// Writes the `RELEASE` of the archives in `dir`, and its signature with
/// `key`: what it says.
fn describe_release(dir: &Path, key: Option<&str>) -> HostrixResult<String> {
    let mut archives = Vec::new();
    let mut versions = std::collections::BTreeSet::new();
    for (arch, name) in hostrix_update::ARCHIVES {
        let archive = match std::fs::read(dir.join(format!("{name}.tar.gz"))) {
            Ok(archive) => archive,
            // Built on another machine: it is not there yet.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let version = hostrix_update::program(&archive, "VERSION")?;
        versions.insert(String::from_utf8_lossy(&version).trim().to_owned());
        archives.push((arch, archive));
    }
    let mut versions = versions.into_iter();
    let (Some(version), None) = (versions.next(), versions.next()) else {
        return Err(HostrixError::invalid(format!(
            "{}: the archives of one version are needed",
            dir.display()
        )));
    };
    let archives: Vec<(&str, &[u8])> = archives.iter().map(|(a, b)| (*a, b.as_slice())).collect();
    let release =
        hostrix_update::Release::describe(&version, &archives, hostrix_agent_protocol::VERSIONS)?;
    let mut text =
        serde_json::to_string_pretty(&release).map_err(|e| HostrixError::other(e.to_string()))?;
    text.push('\n');
    std::fs::write(dir.join(hostrix_update::MANIFEST), &text)?;
    let signature = dir.join(hostrix_update::SIGNATURE);
    match key.filter(|key| !key.trim().is_empty()) {
        Some(key) => {
            let key = hostrix_update::ReleaseKey::parse(key)?;
            std::fs::write(&signature, format!("{}\n", key.sign(&text).signature))?;
            Ok(format!("{version}, signed by {}", key.public()))
        }
        None => {
            // One left from another build would not be of this one.
            if signature.exists() {
                std::fs::remove_file(&signature)?;
            }
            Ok(format!("{version}, not signed"))
        }
    }
}

fn updater(
    config: &HostrixConfig,
    path: Option<&Path>,
    state_dir: &Path,
) -> HostrixResult<update::Updater> {
    let services = Arc::new(update::Systemd::new(
        config.api.listen,
        &config.paths.data_dir.join(hostrix_update::AGENT_TOKEN),
    )?);
    let config_file = path.unwrap_or(Path::new(DEFAULT_CONFIG));
    Ok(update::Updater::new(
        hostrix_update::releases(&config.updates.url)?,
        services,
        update::Layout::system(state_dir),
        hostrix_core::version(),
        config_file,
    )
    .with_keys(hostrix_update::Keys::parse(&config.updates.public_keys)?)
    .with_health_timeout(Duration::from_secs(config.updates.health_timeout_secs)))
}

/// Updates HOSTRIX every `check_every_hours` (the first look ten minutes
/// after the start); returns once updated, for the agent to restart on its
/// new program.
async fn update_every(updater: update::Updater, every: Duration) {
    tokio::time::sleep(Duration::from_secs(600).min(every)).await;
    loop {
        match updater.update(false).await {
            Ok(update::Outcome::Updated { from, to, .. }) => {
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
    // What the rules in place were written from.
    let mut in_use: Option<HostrixConfig> = None;
    loop {
        let watching = firewall_of(&mut config, in_use.as_ref(), &state_dir)
            .await?
            .map(|firewall| {
                tracing::info!(
                    ssh = ?firewall.policy().ssh_ports,
                    tcp = ?firewall.policy().tcp_ports,
                    bans = firewall.bans().len(),
                    "firewall applied"
                );
                tokio::spawn(watch(firewall))
            });
        in_use = Some(config.clone());
        let kept_apart = segments::wanted(&config);
        let services = if config.apps_need_agent() {
            Some(
                units::start(
                    &config,
                    Path::new(hostrix_native::broker::SOCKET),
                    &state_dir,
                )
                .await?,
            )
        } else {
            None
        };
        if !kept_apart {
            // Open again: rules left from before would refuse what hostrixd
            // now tells every application it may reach.
            let nft = NftCommand::new(&config.firewall.nft);
            match segments::Apps::remove(&nft).await {
                Ok(true) => tracing::info!(
                    "the applications are no longer kept apart ([network] between_apps): their rules are removed"
                ),
                Ok(false) => {}
                Err(error) => tracing::debug!(%error, "no rules between applications to look for"),
            }
        }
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
        if cli.set_ports_aside {
            let config = load(path.as_deref())?;
            if ports::set_aside(&config, Path::new(ports::RESERVED))? {
                println!("the ports HOSTRIX gives set aside in the kernel");
            }
            return Ok(());
        }
        if cli.confirm_firewall {
            let config = load(path.as_deref())?;
            return match confirmation(&config, &cli.state_dir) {
                Some(confirmation) => {
                    confirmation.confirm()?;
                    println!("confirmed: the rules in place are kept");
                    Ok(())
                }
                None => Err(HostrixError::Config(
                    "[firewall] confirm_secs is 0: the rules are kept without being confirmed"
                        .into(),
                )),
            };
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
        if let Some(file) = &cli.new_release_key {
            let public = new_release_key(file)?;
            println!(
                "{} holds the key of the releases: keep it away from the servers.\n\
                 Its public key, for theirs:\n\n[updates]\npublic_keys = [\"{public}\"]",
                file.display()
            );
            return Ok(());
        }
        if let Some(dir) = &cli.describe_release {
            let key = std::env::var("RELEASE_KEY").ok();
            println!("RELEASE: {}", describe_release(dir, key.as_deref())?);
            return Ok(());
        }
        if cli.check_update || cli.update {
            let config = load(path.as_deref())?;
            let updater = updater(&config, path.as_deref(), &cli.state_dir)?
                .asked(cli.allow_unsigned, cli.alone);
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
                update::Outcome::Updated { from, to, before } => {
                    if let Some(before) = before {
                        println!("before: {before}");
                    }
                    println!("HOSTRIX updated: {from} → {to}");
                }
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
    fn who_publishes_makes_a_key_and_signs_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("release.key");
        let public = new_release_key(&file).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&file).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        assert!(new_release_key(&file).is_err(), "never written over");
        let secret = std::fs::read_to_string(&file).unwrap();

        // Both architectures, described and signed together.
        let pack = |folder: &str, version: &str| {
            let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut tar = tar::Builder::new(gz);
            for (name, text) in [("VERSION", version), ("hostrix-node", folder)] {
                let mut header = tar::Header::new_gnu();
                header.set_size(text.len() as u64);
                header.set_cksum();
                tar.append_data(&mut header, format!("{folder}/{name}"), text.as_bytes())
                    .unwrap();
            }
            let archive = tar.into_inner().unwrap().finish().unwrap();
            std::fs::write(dir.path().join(format!("{folder}.tar.gz")), &archive).unwrap();
            archive
        };
        assert!(describe_release(dir.path(), None).is_err(), "no archive");
        for (_, folder) in hostrix_update::ARCHIVES {
            pack(folder, "0.1.9\n");
        }
        pack(hostrix_update::ARCHIVES[0].1, "0.2.0\n");
        let error = describe_release(dir.path(), None).unwrap_err().to_string();
        assert!(error.contains("of one version"), "{error}");
        pack(hostrix_update::ARCHIVES[1].1, "0.2.0\n");
        let archive = pack(hostrix_update::ARCHIVE, "0.2.0\n");
        let said = describe_release(dir.path(), Some(&secret)).unwrap();
        assert_eq!(said, format!("0.2.0, signed by {public}"));
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        let signed = hostrix_update::Signed {
            manifest: read("RELEASE"),
            signature: read("RELEASE.sig"),
        };
        let keys = hostrix_update::Keys::parse(&[&public]).unwrap();
        let release = signed.verify(&keys).unwrap();
        release.holds(&archive).unwrap();
        for (arch, folder) in hostrix_update::ARCHIVES {
            assert_eq!(
                release.programs[arch].node_sha256,
                hostrix_update::sha256(folder.as_bytes())
            );
        }
        assert_eq!(release.protocols, hostrix_agent_protocol::VERSIONS);
        // The script of the CI signs the same, without any program built here.
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/sign-release.sh");
        let sign = |key: &str| {
            std::process::Command::new(script)
                .arg(dir.path())
                .env("RELEASE_KEY", key)
                .output()
                .unwrap()
        };
        assert!(describe_release(dir.path(), None).is_ok());
        let said = sign(&format!("{secret}\n"));
        assert!(said.status.success(), "{said:?}");
        assert_eq!(read("RELEASE.sig"), signed.signature);
        assert_eq!(read("SIGNER"), format!("{public}\n"));
        // A key badly copied is refused, and not shown.
        let said = sign(&secret[1..]);
        assert!(!said.status.success() && !dir.path().join("RELEASE.sig").exists());
        let shown = [said.stdout, said.stderr].concat();
        assert!(!String::from_utf8_lossy(&shown).contains(&secret[1..]));
        // Another archive than the one described is refused.
        pack(hostrix_update::ARCHIVE, "0.2.1\n");
        assert!(!sign(&secret).status.success());
        pack(hostrix_update::ARCHIVE, "0.2.0\n");
        assert!(sign(&secret).status.success());
        // Without the key, no signature is left from before.
        let said = describe_release(dir.path(), None).unwrap();
        assert_eq!(said, "0.2.0, not signed");
        assert!(!dir.path().join("RELEASE.sig").exists());
    }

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

    fn config(toml: &str) -> HostrixConfig {
        HostrixConfig::from_toml_str(toml).unwrap()
    }

    #[tokio::test]
    async fn rules_a_reload_changed_wait_to_be_confirmed() {
        use hostrix_firewall::{Recorder, TABLE};

        let dir = tempfile::tempdir().unwrap();
        let kernel = Arc::new(Recorder::default());
        let first = config("[firewall]\nenabled = true\nconfirm_secs = 1");
        // At the start nobody is asked: a reboot must not wait for someone.
        let started = std::time::Instant::now();
        settle(&first, None, dir.path(), kernel.clone())
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(900));
        let before = kernel.table(TABLE).await.unwrap().unwrap();
        assert!(
            before.contains("tcp dport { 22, 80, 443 } accept"),
            "{before}"
        );

        // A reload that changes nothing of what comes in: not asked either.
        let started = std::time::Instant::now();
        settle(&first, Some(&first), dir.path(), kernel.clone())
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(900));

        // SSH moved, and nobody confirms: the rules before come back.
        let moved = config("[firewall]\nenabled = true\nconfirm_secs = 1\nssh_ports = [2222]");
        let error = settle(&moved, Some(&first), dir.path(), kernel.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("nobody confirmed"), "{error}");
        assert_eq!(kernel.table(TABLE).await.unwrap().unwrap(), before);

        // Confirmed from another terminal (still reachable, then): kept.
        let confirming = confirmation(&moved, dir.path()).unwrap();
        let other = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            confirming.confirm().unwrap();
        });
        let firewall = settle(&moved, Some(&first), dir.path(), kernel.clone())
            .await
            .unwrap();
        other.await.unwrap();
        assert_eq!(firewall.policy().ssh_ports, [2222]);
        let kept = kernel.table(TABLE).await.unwrap().unwrap();
        assert!(
            kept.contains("tcp dport { 80, 443, 2222 } accept"),
            "{kept}"
        );

        // Rules the kernel refuses change nothing, with or without waiting.
        kernel.refuse_holding("tcp dport { 80, 443, 2200 } accept");
        let refused = config("[firewall]\nenabled = true\nssh_ports = [2200]");
        let error = settle(&refused, Some(&moved), dir.path(), kernel.clone())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("refused before anything changed"),
            "{error}"
        );
        assert_eq!(kernel.table(TABLE).await.unwrap().unwrap(), kept);

        // Without `confirm_secs` there is nothing to confirm.
        assert!(confirmation(&HostrixConfig::default(), dir.path()).is_none());
        let too_long = HostrixConfig::from_toml_str("[firewall]\nconfirm_secs = 7200");
        assert!(
            too_long
                .unwrap_err()
                .to_string()
                .contains("firewall.confirm_secs")
        );
        let unknown = HostrixConfig::from_toml_str("[network]\nbetween_apps = \"closed\"");
        assert!(
            unknown
                .unwrap_err()
                .to_string()
                .contains("network.between_apps")
        );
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
