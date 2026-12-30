//! `hostrixd`, the HOSTRIX daemon: it reads its configuration, opens the
//! database, starts the event bus, the task queue, the scheduler and the API,
//! then runs until SIGTERM or Ctrl-C and stops cleanly, letting the running
//! tasks finish.
//!
//! ```text
//! hostrixd                        # /etc/hostrix/hostrix.toml, if it exists
//! hostrixd --config hostrix.toml
//! hostrixd --check-config         # says what is wrong, exits with 2 if anything is
//! hostrixd --print-config         # the configuration in effect, secrets hidden
//! hostrixd --restore /mnt/backup/hostrix   # restores a backup into an empty data_dir/db
//! hostrixd --backup-now           # a backup now (hostrixd stopped), proved to restore
//! hostrixd --list-backups         # the backups of the server, the newest first
//! hostrixd --restore-backup hostrix-20261220T030000Z-snp_….hxb   # database and volumes
//! hostrixd --setup-link           # a link that makes the first account in a browser
//! echo "$PASSWORD" | hostrixd --create-owner max@example.com --name Max   # the first account
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

mod address;
mod certify;
mod copies;
mod databases;
mod destination;
mod doctor;
mod home;
#[cfg(all(test, unix))]
mod journey;
mod machines;
mod marketplace;
mod objects;
mod plugins;
mod provider;
mod quorum;
mod registries;
mod repair;
mod services;
mod stopping;
mod told;

use clap::Parser;
use hostrix_api::ApiState;
use hostrix_config::{HostrixConfig, LogFormat};
use hostrix_contracts::prelude::*;
use hostrix_database::audit::archive::AuditArchive;
use hostrix_database::audit::{Actor, AuditHead, NewEntry};
use hostrix_database::stores::Stores;
use hostrix_database::{BackupSettings, Database, DatabaseOptions};
use hostrix_events::EventBus;
use hostrix_github::{AppKey, CheckReporter, DeploymentTarget, Deployments, GitHubApp, Link};
use hostrix_plugins::{CERTIFICATES, CHANNELS, DESTINATIONS};
use hostrix_repository::{CachePolicy, RepositoryCache};
use hostrix_scheduler::Scheduler;
use hostrix_tasks::{MemoryTaskStore, TaskQueue};
use tokio::sync::watch;

/// The default place of the configuration.
/// Why hostrixd stops, for a choice made from the dashboard.
const AGAIN: &str = "another choice of services";
const DEFAULT_CONFIG: &str = "/etc/hostrix/hostrix.toml";
/// The folder of the configuration, hidden from builds.
const DEFAULT_CONFIG_DIR: &str = "/etc/hostrix";

#[derive(Parser, Debug)]
#[command(name = "hostrixd", about = "The HOSTRIX daemon", version)]
struct Cli {
    /// The configuration file (default: /etc/hostrix/hostrix.toml, if it exists).
    #[arg(short, long, env = "HOSTRIX_CONFIG")]
    config: Option<PathBuf>,
    /// Checks the configuration and exits: 0 when it is valid, 2 otherwise.
    #[arg(long)]
    check_config: bool,
    /// Prints the configuration in effect (secrets hidden) and exits.
    #[arg(long)]
    print_config: bool,
    /// Restores the database backup in this directory into the database
    /// directory, which must be empty, then exits.
    #[arg(long, value_name = "BACKUP_DIR")]
    restore: Option<PathBuf>,
    /// Lists the backups of the server (on the first destination that
    /// answers), then exits.
    #[arg(long)]
    list_backups: bool,
    /// Backs the server up now (database and volumes, to every destination),
    /// proves the backup restores, then exits. hostrixd must be stopped.
    #[arg(long)]
    backup_now: bool,
    /// Restores the whole server (database and volumes) from this backup of
    /// --list-backups, the database directory being empty, then exits.
    #[arg(long, value_name = "NAME")]
    restore_backup: Option<String>,
    /// Puts the whole server into this folder, to move it to another one:
    /// the database, the volumes, the virtual machines (hostrix-machines
    /// stopped), the configuration, and the keys sealed
    /// under a passphrase, read from HOSTRIX_MOVE_PASSPHRASE or else from the
    /// first line of the input. hostrixd must be stopped.
    #[arg(long, value_name = "FOLDER", conflicts_with = "move_in")]
    move_out: Option<PathBuf>,
    /// Brings back, on a new server, the folder made by --move-out, with the
    /// same passphrase, then exits.
    #[arg(long, value_name = "FOLDER")]
    move_in: Option<PathBuf>,
    /// With --restore-backup: only the volumes of this application, which
    /// must exist; the database and the other applications are left as they
    /// are. From one of its backups, one of the server, or one of an
    /// application deleted since. hostrixd must be stopped.
    #[arg(long, value_name = "APP", requires = "restore_backup")]
    into: Option<String>,
    /// With --into: only this volume.
    #[arg(long, value_name = "NAME", requires = "into")]
    volume: Option<String>,
    /// Lists the copies of the audit log kept beside the backups (on the
    /// first destination that answers), then exits.
    #[arg(long)]
    audit_copies: bool,
    /// Brings back one copy of the audit log of --audit-copies, decrypted,
    /// into the folder backups/audit-fetched of the data, then exits.
    #[arg(long, value_name = "NAME")]
    fetch_audit_copy: Option<String>,
    /// Checks the data of the server (hostrixd stopped): every page of the
    /// database, the chain of the audit log, the volumes. Exits with 0 when
    /// all is sound, 1 otherwise.
    #[arg(long)]
    check_integrity: bool,
    /// Puts the last snapshot of the database back in place of a damaged
    /// one (moved aside, not deleted), then exits. hostrixd must be stopped.
    #[arg(long)]
    restore_snapshot: bool,
    /// The other servers of the quorum being lost for good: this one goes on
    /// alone from what it has, then exits. None of the others may start
    /// again before it is emptied and added anew. hostrixd must be stopped.
    #[arg(long)]
    quorum_alone: bool,
    /// Starts the virtual machines hostrixd asks for, and nothing else: the
    /// service hostrix-machines, which an update of hostrixd does not stop.
    /// Stopped, it has them all shut down.
    #[arg(long)]
    machines: bool,
    /// Gives a link that makes the first account in a browser, then exits. It
    /// works once, for a day, while there is no account; asked again, the one
    /// before works no more. hostrixd may be running.
    #[arg(long, conflicts_with = "create_owner")]
    setup_link: bool,
    /// Creates the owner, the first account, then exits. The password is read
    /// from HOSTRIX_OWNER_PASSWORD, or else from the first line of the input.
    #[arg(long, value_name = "EMAIL")]
    create_owner: Option<String>,
    /// The name of the owner made by --create-owner.
    #[arg(long, default_value = "Owner", requires = "create_owner")]
    name: String,
    /// Turns off the two-factor authentication of an account whose owner lost
    /// both their phone and their recovery codes, then exits: the password
    /// is still asked, the sessions end. hostrixd must be stopped.
    #[arg(long, value_name = "EMAIL")]
    reset_two_factor: Option<String>,
    /// Suspends every rule of access, then exits: for whoever locked
    /// themselves out with one. They stay written, and are enabled again one
    /// by one. hostrixd must be stopped.
    #[arg(long)]
    suspend_access_rules: bool,
    /// Examines the server and says what is wrong, then exits: the
    /// configuration, who may read what, the ports, systemd, Docker, the
    /// disk, the database, the certificates, the backups, the plugins, the
    /// agent and the nodes, the versions. Changes nothing, holds no secret;
    /// hostrixd may run or be stopped. Exits with 0 without a problem, 1
    /// with one.
    #[arg(long)]
    doctor: bool,
    /// With --doctor: the report as JSON.
    #[arg(long, requires = "doctor")]
    json: bool,
    /// Writes a project ready to deploy into a folder, then stops:
    /// `--template rust-api ./api` (`--template list` lists them).
    #[arg(long, value_names = ["NAME", "FOLDER"], num_args = 1..=2)]
    template: Option<Vec<String>>,
}

fn main() -> ExitCode {
    // Asked to host a function, inside the confinement of an instance, this
    // program does nothing else.
    if let Some(code) = hostrix_functions::asked() {
        return code;
    }
    let cli = Cli::parse();
    if let Some(args) = &cli.template {
        return template_command(args);
    }
    let path = cli.config.clone().or_else(|| {
        let default = PathBuf::from(DEFAULT_CONFIG);
        default.exists().then_some(default)
    });
    let chosen = |file: &HostrixConfig| -> HostrixResult<HostrixConfig> {
        let vars = hostrix_config::variables(path.as_deref())?;
        let chosen = hostrix_config::Chosen::read(&file.paths.data_dir)?;
        let config = file.with(&chosen, &vars);
        config.validate().with_context(|| {
            let file = file.chosen_file();
            format!(
                "with what was chosen from the dashboard ({})",
                file.display()
            )
        })?;
        Ok(config)
    };
    let loaded =
        HostrixConfig::load(path.as_deref()).and_then(|written| Ok((chosen(&written)?, written)));
    let (mut config, written) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("hostrixd: {e}");
            return ExitCode::from(2);
        }
    };
    if cli.doctor {
        return doctor_command(&config, path.as_deref(), cli.json);
    }
    if cli.check_config {
        // A key that cannot be read is a configuration error too.
        if let Err(e) = github_key(&config) {
            eprintln!("hostrixd: {e}");
            return ExitCode::from(2);
        }
        println!(
            "hostrixd: the configuration{} is valid",
            path.map(|p| format!(" {}", p.display()))
                .unwrap_or_default()
        );
        return ExitCode::SUCCESS;
    }
    if cli.print_config {
        return match config.to_toml() {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("hostrixd: {e}");
                ExitCode::FAILURE
            }
        };
    }

    init_logs(&config);
    if let Some(backup) = &cli.restore {
        return match Database::restore(backup, database_options(&config)) {
            Ok(()) => {
                tracing::info!(from = %backup.display(), to = %config.paths.database().display(), "database restored: start hostrixd");
                ExitCode::SUCCESS
            }
            Err(e) => {
                tracing::error!(error = %e, "the restore failed");
                ExitCode::FAILURE
            }
        };
    }
    if cli.check_integrity {
        return integrity_command(&config);
    }
    if cli.restore_snapshot {
        return restore_snapshot_command(&config);
    }
    if cli.audit_copies || cli.fetch_audit_copy.is_some() {
        return audit_copies_command(&config, path.as_deref(), cli.fetch_audit_copy.as_deref());
    }
    if let (Some(name), Some(app)) = (&cli.restore_backup, &cli.into) {
        return restore_into_command(&config, name, app, cli.volume.as_deref());
    }
    if let Some(folder) = &cli.move_out {
        return move_command(config, path.as_deref(), folder, true);
    }
    if let Some(folder) = &cli.move_in {
        return move_command(config, path.as_deref(), folder, false);
    }
    if cli.list_backups || cli.backup_now || cli.restore_backup.is_some() {
        return backup_command(
            &config,
            path.as_deref(),
            cli.backup_now,
            cli.restore_backup.as_deref(),
        );
    }
    if cli.quorum_alone {
        return quorum_alone_command(&config);
    }
    if cli.machines {
        return machines::command(&config);
    }
    if cli.setup_link {
        return setup_link(&config);
    }
    if let Some(email) = &cli.create_owner {
        return create_owner(&config, email, &cli.name);
    }
    if let Some(email) = &cli.reset_two_factor {
        return reset_two_factor(&config, email);
    }
    if cli.suspend_access_rules {
        return suspend_access_rules(&config);
    }
    // The last choice made from the dashboard, when hostrixd did not start
    // with it.
    match hostrix_config::Chosen::taken_back(&config.paths.data_dir) {
        Ok(true) => {
            tracing::error!(
                "hostrixd did not start with what was last chosen from the dashboard: taken back"
            );
            if let Ok(before) = chosen(&written) {
                config = before;
            }
        }
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "what was last chosen is not followed"),
    }
    // Allowed by an owner before hostrixd stopped for it. It is not tried
    // twice: refused, hostrixd starts on the database as it is.
    if repair::RestoreRequest::taken(&restore_marker(&config)) {
        match restore_snapshot(&config) {
            Ok(said) => tracing::warn!("{said}"),
            Err(error) => tracing::error!(%error, "the snapshot was not put back"),
        }
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Taken before any thread starts: the variables are read then removed.
    let inherited = inherited_listeners();
    let ended = runtime.block_on(run(config, path, inherited));
    // A thread that still waits for something does not keep it here.
    runtime.shutdown_timeout(std::time::Duration::from_secs(1));
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "hostrixd stopped on an error");
            ExitCode::FAILURE
        }
    }
}

/// `--quorum-alone`: this server without the others.
fn quorum_alone_command(config: &HostrixConfig) -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(quorum::go_on_alone(config)) {
        Ok(objects) => {
            tracing::warn!(
                objects,
                "this server goes on alone: start hostrixd. Empty each of the others before it starts again, then add it"
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "this server does not go on alone");
            ExitCode::FAILURE
        }
    }
}

/// `--doctor`: the server examined, said on the output.
fn doctor_command(config: &HostrixConfig, file: Option<&Path>, json: bool) -> ExitCode {
    use doctor::Host;
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let machine = doctor::Machine;
    // Its database is not opened under a hostrixd that runs.
    let busy = machine.listens(config.api.listen.port())
        || machine
            .run("systemctl", &["is-active", "hostrixd.service"])
            .is_some_and(|(_, said)| said == "active");
    let base = runtime.block_on(doctor::read_base(config, database_options(config), busy));
    let report = doctor::examine(
        &doctor::Subject {
            config,
            file,
            github_key: github_key(config).map(|_| ()).map_err(|e| e.to_string()),
            base: &base,
            plugins: doctor::installed_plugins(config),
            now: chrono::Utc::now(),
        },
        &machine,
    );
    if json {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("hostrixd: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{}", report.text());
    }
    if report.verdict == doctor::Verdict::Problem {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn init_logs(config: &HostrixConfig) {
    // The election says each step of its own: only when it is asked to.
    let level = &config.log.level;
    let level = if level.contains("openraft") {
        level.clone()
    } else {
        format!("{level},openraft=error")
    };
    let filter = tracing_subscriber::EnvFilter::try_new(level)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,openraft=error"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match config.log.format {
        LogFormat::Json => builder.json().init(),
        LogFormat::Text => builder.init(),
    }
}

/// A password, from the variable `name` or the first line of the input:
/// never from the command line, which `ps` shows.
fn password_given(name: &str) -> std::io::Result<String> {
    if let Ok(password) = std::env::var(name) {
        return Ok(password);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// `--move-out` and `--move-in`: a backup of the whole server in a folder,
/// wherever the others go, its keys always beside it.
fn move_command(
    mut config: HostrixConfig,
    config_file: Option<&std::path::Path>,
    folder: &std::path::Path,
    out: bool,
) -> ExitCode {
    let passphrase = match password_given("HOSTRIX_MOVE_PASSPHRASE") {
        Ok(passphrase) => passphrase,
        Err(e) => {
            eprintln!("hostrixd: reading the passphrase: {e}");
            return ExitCode::from(2);
        }
    };
    if passphrase.chars().count() < 12 {
        eprintln!("hostrixd: the passphrase of a move has 12 characters or more");
        return ExitCode::from(2);
    }
    if config.database.encryption_key.is_some() {
        tracing::warn!(
            "the key of the database is in the configuration, not in the folder: the new server \
             needs the same [database] encryption_key before --move-in"
        );
    }
    config.backups.dir = Some(folder.to_path_buf());
    config.backups.s3 = None;
    config.backups.destinations = Vec::new();
    config.backups.passphrase = Some(Secret::new(passphrase));
    if out {
        if let Err(error) = machines::move_out(&config, folder) {
            eprintln!("hostrixd: the machines: {error}");
            return ExitCode::FAILURE;
        }
        if let Err(error) = databases::move_out(&config, folder) {
            eprintln!("hostrixd: the databases: {error}");
            return ExitCode::FAILURE;
        }
        if let Err(error) = objects::move_out(&config, folder) {
            eprintln!("hostrixd: the buckets: {error}");
            return ExitCode::FAILURE;
        }
        let done = backup_command(&config, config_file, true, None);
        if done == ExitCode::SUCCESS {
            println!(
                "hostrixd: the server is in {}: copy this folder to the new one",
                folder.display()
            );
        }
        return done;
    }
    // Their names say when they were made: the last is the newest.
    let newest = std::fs::read_dir(folder).map(|files| {
        files
            .filter_map(|file| file.ok()?.file_name().into_string().ok())
            .filter(|name| name.starts_with("hostrix-") && name.ends_with(".hxb"))
            .max()
    });
    match newest {
        Ok(Some(name)) => {
            let done = backup_command(&config, config_file, false, Some(&name));
            if done == ExitCode::SUCCESS
                && let Err(error) = objects::move_in(&config, folder)
            {
                eprintln!("hostrixd: the server is here, its buckets are not: {error}");
                return ExitCode::FAILURE;
            }
            if done == ExitCode::SUCCESS
                && let Err(error) = databases::move_in(&config, folder)
            {
                eprintln!("hostrixd: the server is here, its databases are not: {error}");
                return ExitCode::FAILURE;
            }
            if done == ExitCode::SUCCESS
                && let Err(error) = machines::move_in(&config, folder)
            {
                eprintln!("hostrixd: the server is here, its machines are not: {error}");
                return ExitCode::FAILURE;
            }
            done
        }
        Ok(None) => {
            eprintln!(
                "hostrixd: {} holds no server: it is made by hostrixd --move-out",
                folder.display()
            );
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("hostrixd: reading {}: {e}", folder.display());
            ExitCode::from(2)
        }
    }
}

/// What makes the first account in a browser.
fn first_account(config: &HostrixConfig) -> hostrix_auth::setup::FirstAccount {
    hostrix_auth::setup::FirstAccount::new(config.paths.secrets().join("first-account.json"))
}

/// `--setup-link`: only its hash is kept, and the service, that has the
/// database open, reads it when someone comes with it.
fn setup_link(config: &HostrixConfig) -> ExitCode {
    let token = match first_account(config).make(SystemClock.now()) {
        Ok(token) => token,
        Err(e) => {
            eprintln!("hostrixd: {e}");
            return ExitCode::FAILURE;
        }
    };
    let at = match &config.api.public_url {
        Some(url) => url.trim_end_matches('/').to_owned(),
        None => format!("http://localhost:{}", config.api.listen.port()),
    };
    println!("{at}/#setup={token}");
    ExitCode::SUCCESS
}

/// `--create-owner`: the first account.
fn create_owner(config: &HostrixConfig, email: &str, name: &str) -> ExitCode {
    let password = match password_given("HOSTRIX_OWNER_PASSWORD") {
        Ok(password) => password,
        Err(e) => {
            eprintln!("hostrixd: reading the password: {e}");
            return ExitCode::from(2);
        }
    };
    let made = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(HostrixError::from)
        .and_then(|rt| {
            rt.block_on(async {
                std::fs::create_dir_all(config.paths.secrets())?;
                let database = Arc::new(Database::open(database_options(config))?);
                hostrix_database::migrations::migrate(&database).await?;
                let stores = Stores::new(Arc::clone(&database), Arc::new(SystemClock));
                let user = hostrix_auth::Auth::new(stores)
                    .bootstrap_owner(email, name, &password)
                    .await?;
                database.close()?;
                Ok::<_, HostrixError>(user)
            })
        });
    match made {
        Ok(user) => {
            println!(
                "hostrixd: the owner {} is created; sign in at the dashboard or POST /v1/auth/sign-in",
                user.email
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hostrixd: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Does `work` on the database of a server that is stopped, and says what
/// was done.
fn offline<F>(config: &HostrixConfig, work: impl FnOnce(Stores) -> F) -> ExitCode
where
    F: std::future::Future<Output = HostrixResult<String>>,
{
    let done = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(HostrixError::from)
        .and_then(|rt| {
            rt.block_on(async {
                let database = Arc::new(Database::open(database_options(config))?);
                hostrix_database::migrations::migrate(&database).await?;
                let stores = Stores::new(Arc::clone(&database), Arc::new(SystemClock));
                let said = work(stores).await?;
                database.close()?;
                Ok(said)
            })
        });
    match done {
        Ok(said) => {
            println!("hostrixd: {said}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hostrixd: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--reset-two-factor EMAIL`: whoever is root on the server vouches for them.
fn reset_two_factor(config: &HostrixConfig, email: &str) -> ExitCode {
    offline(config, async |stores| {
        let user = stores.users().by_email(email).await?;
        let root = hostrix_database::audit::Actor::System("hostrixd".into());
        hostrix_auth::Auth::new(stores)
            .reset_totp(user.id, root)
            .await?;
        Ok(format!(
            "two-factor authentication is off for {email}; sign in with the password, then turn \
             it on again"
        ))
    })
}

/// `--suspend-access-rules`: whoever is root on the server opens the door
/// one of them shut.
fn suspend_access_rules(config: &HostrixConfig) -> ExitCode {
    offline(config, async |stores| {
        let stopped = stores.rules().suspend().await?;
        if stopped == 0 {
            return Ok("no rule of access was in force".to_owned());
        }
        let root = hostrix_database::audit::Actor::System("hostrixd".into());
        let entry = hostrix_database::audit::NewEntry::new(root, "access_rule.suspend")
            .details(serde_json::json!({ "rules": stopped }));
        stores.audit().record(entry).await?;
        Ok(format!(
            "{stopped} rule(s) of access suspended; put them right, then enable them again"
        ))
    })
}

/// How to open the database, from the configuration.
fn database_options(config: &HostrixConfig) -> DatabaseOptions {
    let paths = &config.paths;
    let mut options = DatabaseOptions::new(paths.database(), paths.database_key());
    options.encryption_key = config.database.encryption_key.clone();
    options.cache_mb = config.database.cache_mb;
    options.backup = config.database_backup_dir().map(|dir| BackupSettings {
        dir,
        snapshot_every: std::time::Duration::from_secs(
            u64::from(config.database.snapshot_every_minutes) * 60,
        ),
        keep_snapshots: usize::try_from(config.database.keep_snapshots).unwrap_or(7),
        restore_required: config.database.restore_required,
    });
    options
}

/// The end of the audit chain, kept next to the backups at each stop: a
/// database put back without its last entries is found at the next start.
fn audit_head_file(config: &HostrixConfig) -> PathBuf {
    config.paths.backups().join("audit-head.json")
}

/// The copy of the audit log, kept apart from the database: files of their
/// own next to the backups, only ever added to.
fn audit_archive(config: &HostrixConfig) -> AuditArchive {
    AuditArchive::new(config.paths.backups().join("audit"))
}

fn read_audit_head(config: &HostrixConfig) -> Option<AuditHead> {
    let text = std::fs::read_to_string(audit_head_file(config)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_audit_head(config: &HostrixConfig, head: &AuditHead) -> HostrixResult<()> {
    let file = audit_head_file(config);
    let tmp = file.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(head)
        .map_err(|e| HostrixError::other(format!("the audit head: {e}")))?;
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &file).with_context(|| format!("writing {}", file.display()))?;
    Ok(())
}

/// The deployments, as the database knows them, for GitHub.
struct DbDeployments {
    stores: Stores,
    public_url: Option<String>,
}

#[async_trait::async_trait]
impl Deployments for DbDeployments {
    async fn target(&self, id: DeploymentId) -> HostrixResult<Option<DeploymentTarget>> {
        let deployment = self.stores.deployments().get(id).await?;
        let app = self.stores.apps().get(deployment.app).await?;
        // The App writes where it was asked to, not where anybody may ask.
        if !self.stores.apps().repository_given(&app).await? {
            return Ok(None);
        }
        let Some(repository) = app.repository else {
            return Ok(None);
        };
        let environment = self
            .stores
            .environments()
            .get(deployment.environment)
            .await?;
        let details_url = self.public_url.as_ref().map(|url| {
            format!(
                "{}/apps/{}/deployments/{id}",
                url.trim_end_matches('/'),
                app.name
            )
        });
        let preview = self
            .stores
            .previews()
            .of_app(app.id)
            .await?
            .into_iter()
            .find(|preview| preview.environment == environment.id);
        let preview = match preview.map(|p| (p.url, u64::try_from(p.number))) {
            Some((Some(host), Ok(number))) => {
                let domain = self.stores.domains().by_hostname(&host).await?;
                let scheme = match domain.tls {
                    hostrix_database::models::TlsStatus::Active => "https",
                    _ => "http",
                };
                Some(hostrix_github::checks::PreviewTarget {
                    number,
                    url: format!("{scheme}://{host}"),
                })
            }
            _ => None,
        };
        Ok(Some(DeploymentTarget {
            repository,
            commit: deployment.commit,
            app: app.name,
            environment: environment.name,
            details_url,
            preview,
        }))
    }
}

/// How long the incidents over, and their repairs, are kept.
const INCIDENTS_KEPT_DAYS: i64 = 365;
/// How often the audit log is copied apart from the database (and at each
/// stop).
const AUDIT_COPY_EVERY: std::time::Duration = std::time::Duration::from_secs(300);
/// How long the last copy may take to be sent away at a stop.
const AUDIT_COPY_AT_STOP: std::time::Duration = std::time::Duration::from_secs(10);

/// Every day at 04:17 UTC.
const CLEANUP_SCHEDULE: &str = "17 4 * * *";
/// How long a device nobody signs in from any more is remembered.
const DEVICES_KEPT_DAYS: i64 = 180;
/// How long an invitation used or expired is remembered.
const INVITATIONS_KEPT_DAYS: i64 = 30;
/// How long a webhook delivery is remembered against replays.
const DELIVERIES_KEPT_DAYS: i64 = 30;

/// Forgets what is no longer needed: old webhook deliveries, sessions that
/// ended or expired a while ago, cached repositories no build uses.
struct Cleanup {
    stores: Stores,
    repositories: RepositoryCache,
    policy: CachePolicy,
    dependencies: hostrix_dependency::DependencyCache,
    dependencies_most: u64,
}

/// The cache policy the configuration asks for.
fn cache_policy(config: &HostrixConfig) -> CachePolicy {
    CachePolicy {
        keep_unused: std::time::Duration::from_secs(
            u64::from(config.repositories.keep_unused_days) * 24 * 3600,
        ),
        max_bytes: config
            .repositories
            .max_cache_mib
            .saturating_mul(1024 * 1024),
    }
}

#[async_trait::async_trait]
impl hostrix_scheduler::Job for Cleanup {
    async fn run(&self) -> HostrixResult<()> {
        let now = self.stores.now();
        let deliveries = self
            .stores
            .deliveries()
            .purge(now - chrono::Duration::days(DELIVERIES_KEPT_DAYS))
            .await?;
        let sessions = self
            .stores
            .sessions()
            .purge(now - chrono::Duration::days(1))
            .await?;
        let tokens = self
            .stores
            .tokens()
            .purge(now - chrono::Duration::days(1))
            .await?;
        let devices = self
            .stores
            .devices()
            .purge(now - chrono::Duration::days(DEVICES_KEPT_DAYS))
            .await?;
        let incidents = self
            .stores
            .incidents()
            .purge(now - chrono::Duration::days(INCIDENTS_KEPT_DAYS))
            .await?;
        let invitations = self
            .stores
            .organizations()
            .purge_invitations(now - chrono::Duration::days(INVITATIONS_KEPT_DAYS))
            .await?;
        let operations = self.stores.resources().forget_operations().await?;
        let repositories = self.repositories.cleanup(self.policy).await?;
        let dependencies = self.dependencies.cleanup(self.dependencies_most).await?;
        tracing::info!(
            deliveries,
            sessions,
            tokens,
            devices,
            incidents,
            invitations,
            operations,
            repositories = repositories.removed.len(),
            dependencies = dependencies.removed.len(),
            "cleanup done"
        );
        Ok(())
    }
}

/// When the age of the keys is looked at: every night.
const KEYS_SCHEDULE: &str = "47 3 * * *";

/// Replaces the master key of the secrets once it is old, and forgets those
/// it replaced once no backup needs them, as `[keys]` says.
struct KeyCare {
    stores: Stores,
    vault: hostrix_secrets::Vault,
    settings: hostrix_config::KeysSettings,
}

#[async_trait::async_trait]
impl hostrix_scheduler::Job for KeyCare {
    async fn run(&self) -> HostrixResult<()> {
        use hostrix_database::audit::{Actor, NewEntry};

        let now = self.stores.now();
        let days = |days: u32| now - chrono::Duration::days(i64::from(days));
        let note = async |action: &str, details: serde_json::Value| {
            let entry = NewEntry::new(Actor::System("keys".into()), action)
                .target("secrets")
                .details(details);
            self.stores.audit().record(entry).await
        };
        let every = self.settings.rotate_secrets_days;
        let active = self.vault.master_keys().await?;
        let active = active.into_iter().find(|key| key.active);
        if every > 0 && active.is_some_and(|key| key.since < days(every)) {
            let done = self.vault.rotate_master_key(None).await?;
            let said = serde_json::json!({
                "id": done.id, "before": done.before, "wrapped": done.wrapped,
            });
            note("key.rotate", said).await?;
        }
        let before = days(self.settings.keep_retired_days);
        let ids = self.vault.forget_retired(Some(before)).await?;
        if !ids.is_empty() {
            note("key.forget", serde_json::json!({ "ids": ids })).await?;
        }
        Ok(())
    }
}

/// When the vulnerabilities of what runs are looked up.
const VULNERABILITIES_SCHEDULE: &str = "23 4 * * *";

/// Looks up the vulnerabilities of what runs.
struct Lookup(hostrix_security::watch::Watch);

#[async_trait::async_trait]
impl hostrix_scheduler::Job for Lookup {
    async fn run(&self) -> HostrixResult<()> {
        self.0.look_everywhere().await
    }
}

/// Who watches the vulnerabilities, as `[security]` says.
fn watch_of(
    config: &HostrixConfig,
    stores: &Stores,
    events: Arc<dyn hostrix_contracts::events::EventSink>,
) -> HostrixResult<hostrix_security::watch::Watch> {
    use hostrix_security::advisories::{Advisories, Rating};

    let settings = &config.security;
    let source = match settings.vulnerabilities.as_str() {
        "osv" => {
            let osv = hostrix_security::osv::Osv::new(&settings.osv_url)?;
            Some(Arc::new(osv) as Arc<dyn Advisories>)
        }
        _ => None,
    };
    let from = Rating::named(&settings.alert_from).unwrap_or(Rating::High);
    Ok(hostrix_security::watch::Watch::new(
        stores.clone(),
        source,
        events,
        from,
    ))
}

/// When what the installation asks of itself is checked: after the
/// vulnerabilities.
const COMPLIANCE_SCHEDULE: &str = "53 4 * * *";

/// Checks what the installation asks of itself.
struct Follow(Arc<hostrix_security::compliance::Compliance>);

#[async_trait::async_trait]
impl hostrix_scheduler::Job for Follow {
    async fn run(&self) -> HostrixResult<()> {
        self.0.look().await.map(|_| ())
    }
}

/// What the installation asks of itself, as `[compliance]` says.
fn compliance_of(
    config: &HostrixConfig,
    stores: &Stores,
    watching: &hostrix_security::watch::Watch,
    events: Arc<dyn hostrix_contracts::events::EventSink>,
) -> Arc<hostrix_security::compliance::Compliance> {
    use hostrix_security::advisories::Rating;
    use hostrix_security::compliance::{Compliance, Policy};

    let asked = &config.compliance;
    let role = |name: &String| serde_json::from_value(serde_json::json!(name)).ok();
    let policy = Policy {
        second_factor: asked.second_factor.iter().filter_map(role).collect(),
        token_days: asked.token_days,
        backup_hours: asked.backup_hours,
        vulnerabilities: asked.vulnerabilities.as_deref().and_then(Rating::named),
        fix_days: asked.fix_days,
        block: asked.block,
        audit_forwarded: asked.audit_forwarded,
    };
    Arc::new(Compliance::new(
        stores.clone(),
        policy,
        watching.clone(),
        config.audit.forward_url.is_some(),
        events,
    ))
}

/// Who sends the audit log on, as `[audit]` says.
async fn forwarder_of(
    config: &HostrixConfig,
    stores: &Stores,
    secrets: &hostrix_secrets::Vault,
    events: Arc<dyn hostrix_contracts::events::EventSink>,
) -> HostrixResult<Option<Arc<hostrix_security::forward::Forwarder>>> {
    use hostrix_security::{bill::Signer, forward};

    let Some(url) = &config.audit.forward_url else {
        return Ok(None);
    };
    let authorization = match &config.audit.authorization_file {
        Some(file) => {
            let text = std::fs::read_to_string(file).map_err(|e| {
                let file = file.display();
                HostrixError::Config(format!("audit.authorization_file: {file}: {e}"))
            })?;
            Some(hostrix_core::secret::Secret::new(text.trim().to_owned()))
        }
        None => None,
    };
    let host = || {
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname");
        name.map_or_else(|_| "hostrix".into(), |name| name.trim().to_owned())
    };
    let source = config.audit.source.clone().unwrap_or_else(host);
    let signer = Signer::new(secrets.data_key("audit").await?.expose())?;
    let collector = Arc::new(forward::Http::new(url, authorization)?);
    let forwarder = forward::Forwarder::new(stores.clone(), collector, signer, events, source);
    Ok(Some(Arc::new(forwarder)))
}

/// Looks up the vulnerabilities of each application deployed.
async fn look_at_deployments(
    watching: hostrix_security::watch::Watch,
    events: Arc<hostrix_events::EventBus>,
    mut stop: watch::Receiver<bool>,
) {
    let mut live = events.subscribe(hostrix_events::Filter::default());
    loop {
        let event = tokio::select! {
            event = live.next() => event,
            _ = stop.wait_for(|s| *s) => return,
        };
        let Some(event) = event else { return };
        let deployed = matches!(
            event.kind,
            hostrix_contracts::events::EventKind::DeploymentSucceeded { .. }
        );
        if let (true, Some(app)) = (deployed, event.app)
            && let Err(error) = watching.look(&[app]).await
        {
            tracing::warn!(%app, %error, "the vulnerabilities of an application are not looked up");
        }
    }
}

/// Where the executions find the applications.
struct CallPlaces {
    network: Option<hostrix_network::Network>,
    vault: hostrix_secrets::Vault,
}

#[async_trait::async_trait]
impl hostrix_executions::Places for CallPlaces {
    fn port(&self, app: AppId) -> Option<u16> {
        self.network.as_ref().and_then(|network| network.port(app))
    }

    async fn token(
        &self,
        app: AppId,
    ) -> HostrixResult<Option<hostrix_core::secret::Secret<String>>> {
        self.vault.call_token(app).await.map(Some)
    }
}

/// The names the logs are sent elsewhere under.
struct LogNames(Stores);

#[async_trait::async_trait]
impl hostrix_logs::elsewhere::Named for LogNames {
    async fn names(&self) -> HostrixResult<std::collections::HashMap<AppId, String>> {
        let apps = self.0.apps().list().await?;
        Ok(apps.into_iter().map(|app| (app.id, app.name)).collect())
    }
}

/// How often what the instances write is collected.
const COLLECTED_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// How many of the last lines of a command are its answer.
const SAID: usize = 200;

/// Calls the applications, and runs their commands.
struct Calls {
    http: hostrix_executions::Http<CallPlaces>,
    deployer: hostrix_deploy::Deployer,
    /// Where what they say is read.
    logs: hostrix_logs::LogStore,
    /// The commands that run.
    running: std::sync::Mutex<std::collections::BTreeSet<(AppId, String)>>,
}

/// A command that runs, until it is dropped.
struct Runs<'a>(&'a Calls, (AppId, String));

impl Calls {
    fn runs(&self, app: AppId, command: &str) -> Option<Runs<'_>> {
        let one = (app, command.to_owned());
        let mut running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        running.insert(one.clone()).then(|| Runs(self, one))
    }

    /// The last lines that `instance`, that has just ended, wrote.
    async fn said(&self, app: AppId, instance: hostrix_core::id::InstanceId) -> Vec<String> {
        // They are collected every second.
        tokio::time::sleep(COLLECTED_EVERY + COLLECTED_EVERY / 2).await;
        let logs = self.logs.clone();
        let query = hostrix_logs::Query {
            instance: Some(instance),
            limit: Some(SAID),
            ..hostrix_logs::Query::default()
        };
        let read = tokio::task::spawn_blocking(move || logs.search(app, &query)).await;
        let lines = read.ok().and_then(Result::ok).unwrap_or_default();
        lines.into_iter().map(|line| line.line).collect()
    }
}

impl Drop for Runs<'_> {
    fn drop(&mut self) {
        let mut running = (self.0.running)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        running.remove(&self.1);
    }
}

#[async_trait::async_trait]
impl hostrix_executions::Caller for Calls {
    async fn call(
        &self,
        execution: &hostrix_database::models::Execution,
    ) -> HostrixResult<hostrix_executions::Answer> {
        let Some(command) = hostrix_contracts::execution::command_in(&execution.path) else {
            return self.http.call(execution).await;
        };
        let _runs = self.runs(execution.app, command).ok_or_else(|| {
            hostrix_core::error::HostrixError::Conflict(
                "not run: the one before it still runs".into(),
            )
        })?;
        let within = u64::try_from(execution.timeout_secs).unwrap_or(900);
        let within = std::time::Duration::from_secs(within);
        let instance = hostrix_core::id::InstanceId::new();
        let done = self
            .deployer
            .run_command(execution.app, instance, command, within)
            .await;
        let said = self.said(execution.app, instance).await;
        let (first, failed) = match done {
            Ok(done) => (done, None),
            Err(error) => (String::new(), Some(error.to_string())),
        };
        let lines = std::iter::once(first).chain(said);
        let lines: Vec<String> = lines.filter(|line| !line.is_empty()).collect();
        Ok(hostrix_executions::Answer {
            status: 200,
            body: lines.join("\n"),
            cut: false,
            failed,
        })
    }
}

/// What the deployer shares with the rest of `hostrixd`.
struct Parts {
    secrets: hostrix_secrets::Vault,
    proxy: hostrix_proxy::HttpProxy,
    storage: hostrix_storage::Storage,
    /// Where the builds are limited ([`cgroups`]).
    cgroups: Option<PathBuf>,
    /// The nodes of the cluster, when there is one, and what stops the
    /// server.
    nodes: Option<(hostrix_nodes::Registry, watch::Receiver<bool>)>,
    /// Those that answer the visitors near them.
    edges: Option<hostrix_nodes::edges::Edges>,
    /// What the installation asks of a build.
    compliance: Option<Arc<hostrix_security::compliance::Compliance>>,
}

/// The internal network of the applications; kept apart when the
/// configuration says so, `hostrix-agent` having the kernel refuse what an
/// application was not given.
fn network(config: &HostrixConfig) -> HostrixResult<hostrix_network::Network> {
    let network = hostrix_network::Network::new(
        hostrix_network::ServicePorts::open(
            &config.paths.data_dir.join("network/services.json"),
            config.network.service_port_start..=config.network.service_port_end,
        )?,
        config
            .network
            .listen
            .iter()
            .filter_map(|a| a.parse().ok())
            .collect(),
    );
    Ok(
        match hostrix_network::Between::parse(&config.network.between_apps)? {
            hostrix_network::Between::Open => network,
            hostrix_network::Between::Restricted => network.restricted(Some(Arc::new(
                hostrix_native::broker::AgentUnits::new(hostrix_native::broker::SOCKET),
            ))),
        },
    )
}

/// At the start, when applications are kept apart: what each was given is
/// read from the database, and the agent told. Says what does not hold.
async fn keep_apps_apart(
    config: &HostrixConfig,
    stores: &Stores,
    network: &hostrix_network::Network,
) -> HostrixResult<()> {
    let mut given: std::collections::BTreeMap<AppId, std::collections::BTreeSet<AppId>> =
        std::collections::BTreeMap::new();
    for link in stores.links().all().await? {
        given.entry(link.from_app).or_default().insert(link.to_app);
    }
    let links: usize = given.values().map(std::collections::BTreeSet::len).sum();
    network.set_links(given);
    if network.between() != hostrix_network::Between::Restricted {
        return Ok(());
    }
    if config.deployments.native_isolation != "systemd" {
        tracing::warn!(
            "applications are kept apart ([network] between_apps = \"restricted\") but native \
             applications run as hostrixd itself ([deployments] native_isolation = \"process\"): \
             each learns only what it was given, and nothing stops one from connecting to another"
        );
    }
    match network.enforce().await {
        Ok(()) => tracing::info!(
            links,
            "applications are kept apart: each reaches its own instances and what it was given"
        ),
        Err(error) => tracing::warn!(
            %error,
            links,
            "applications are kept apart in what each learns only: hostrix-agent does not have \
             the kernel refuse the rest ([firewall] enabled = true, and the same \
             [network] between_apps for the agent)"
        ),
    }
    Ok(())
}

/// Where the containers find their secrets, while they run.
fn instance_secrets(config: &HostrixConfig) -> PathBuf {
    config.paths.data_dir.join("run/secrets")
}

/// What deploys pushes (the Control Plane), and this machine as the node that
/// runs the instances (the Data Plane, [`hostrix_deploy::node::LocalNode`]):
/// the deployment engine reaches the node only through
/// [`hostrix_contracts::node::DataPlane`]. The node is returned too, for what
/// watches its instances on this machine (logs, metrics, monitoring).
fn deployer(
    config: &HostrixConfig,
    stores: &Stores,
    repositories: RepositoryCache,
    events: &Arc<EventBus>,
    clock: SharedClock,
    parts: Parts,
) -> HostrixResult<(hostrix_deploy::Deployer, hostrix_deploy::node::LocalNode)> {
    let Parts {
        secrets,
        proxy,
        storage,
        cgroups,
        nodes,
        edges,
        compliance,
    } = parts;
    let paths = &config.paths;
    let logs = paths.logs().join("instances");
    let artifacts = hostrix_artifacts::ArtifactStore::new(paths.artifacts(), Arc::clone(&clock))
        .with_retention(retention(&config.deployments))
        // A service sees its files read-only.
        .sealed(config.deployments.native_isolation == "systemd");
    // Each application a service of its own, made by hostrix-agent.
    let mut native = (config.deployments.native_isolation == "systemd").then(|| {
        let agent = hostrix_native::broker::AgentUnits::new(hostrix_native::broker::SOCKET);
        // The agent makes the files of their logs, where it has a folder for them.
        let agent = if Path::new(hostrix_native::systemd::APPS_LOGS).is_dir() {
            agent
        } else {
            agent.with_logs(&logs)
        };
        Arc::new(hostrix_native::systemd::SystemdRuntime::new(
            Arc::new(agent),
            Arc::clone(&clock),
        )) as Arc<dyn hostrix_contracts::ports::Runtime>
    });
    // In a cluster, the applications that ask for the nodes run there.
    if let Some((registry, stopped)) = nodes {
        let here = native.unwrap_or_else(|| {
            Arc::new(hostrix_native::NativeRuntime::new(
                logs.clone(),
                Arc::clone(&clock),
            ))
        });
        let cluster = hostrix_nodes::cluster::ClusterRuntime::new(
            here,
            registry,
            hostrix_nodes::cluster::Sources {
                artifacts: artifacts.clone(),
                runtimes: paths.runtimes(),
                logs: logs.clone(),
                scratch: paths.builds().join("bundles"),
            },
        );
        tokio::spawn(cluster.clone().follow(stopped));
        if let Some(edges) = &edges {
            edges.with_instances_of(cluster.clone());
        }
        native = Some(Arc::new(cluster));
    }
    let hostrix_deploy::node::ThisMachine { node, engine } = hostrix_deploy::node::this_machine(
        &logs,
        config.proxy.app_port_start..=config.proxy.app_port_end,
        Some(storage),
        events.clone(),
        Arc::clone(&clock),
        native,
        hostrix_deploy::node::ContainerSettings {
            secrets_dir: Some(instance_secrets(config)),
            apart: config.network.between_apps == "restricted",
            builds: hostrix_container::BuildLimits {
                cpu_millis: config.builds.cpu_millis,
                memory_mib: Some(config.builds.memory_mib),
                timeout: Some(std::time::Duration::from_secs(u64::from(
                    config.builds.timeout_secs,
                ))),
                cgroups: cgroups.clone(),
                offline: config.builds.network == "none",
                fresh: false,
            },
        },
    )?;
    forget_shared_caches(config);
    let toolbox = hostrix_buildpacks::Toolbox {
        installer: installer(config)?,
        cache: Some(dependencies(config)),
        artifacts: paths.builds().join("packaged"),
        build_timeout: std::time::Duration::from_secs(u64::from(config.builds.timeout_secs)),
        fresh: false,
        build_cache: Some(hostrix_buildpacks::BuildCache::new(
            paths.builds().join("compiled"),
        )),
        confiner: confiner(config, cgroups)?,
    };
    // What brings requests to the applications says which are used.
    let activity = proxy.activity().clone();
    let network = network(config)?.with_activity(activity.clone());
    let deployer = hostrix_deploy::Deployer {
        stores: stores.clone(),
        repositories,
        url_of: {
            let github = config.github.clone();
            Arc::new(move |repository: &str| github.clone_url(repository))
        },
        toolbox,
        workspaces: paths.builds().join("workspaces"),
        artifacts,
        node: Arc::new(node.clone()),
        events: events.clone(),
        clock: Arc::clone(&clock),
        default_grace: std::time::Duration::from_secs(60),
        probe: Arc::new(hostrix_dependency::choice::SystemProbe),
        sent: hostrix_artifacts::sent::Sent::new(hostrix_artifacts::ArtifactStore::new(
            paths.sent(),
            Arc::clone(&clock),
        )),
        registries: match &engine {
            Some(_) => Some(Arc::new(hostrix_container::registries::Registries::open(
                &paths.secrets(),
            )?)),
            None => None,
        },
        engine,
        // Its routes and its purges go to the edges too.
        proxy: Some(match edges {
            Some(edges) => Arc::new(edges),
            None => Arc::new(proxy),
        }),
        turns: Arc::default(),
        drain: std::time::Duration::from_secs(5),
        secrets: Some(secrets),
        auto_rollback: config.deployments.auto_rollback,
        room: hostrix_metrics::SystemProbe::new().map(|probe| {
            Arc::new(HostRoom {
                probe: std::sync::Mutex::new(probe),
                data: paths.data_dir.clone(),
            }) as Arc<dyn hostrix_deploy::room::Room>
        }),
        compliance,
        min_free_disk_mib: config.deployments.min_free_disk_mib,
        caches: hostrix_deploy::cache::Caches::new(usize::from(config.builds.max_parallel)),
        previews: hostrix_deploy::previews::PreviewSettings {
            enabled: config.deployments.previews,
            ttl: std::time::Duration::from_secs(
                u64::from(config.deployments.preview_ttl_hours) * 3600,
            ),
            base: config.domains.base.clone(),
        },
        safeguard: None,
        canaries: Default::default(),
        kept_in: kept_in(config),
        activity,
        blue_green: hostrix_deploy::bluegreen::BlueGreen::new(std::time::Duration::from_secs(
            u64::from(config.deployments.blue_green_keep_mins) * 60,
        )),
        network: Some(network),
    };
    Ok((deployer, node))
}

/// The backups of the server: snapshots (containers paused while their
/// volumes are archived), encrypted, sent to the folder and the bucket
/// configured.
/// The load of the applications, as the metrics measured it.
struct Measured(Arc<hostrix_metrics::Metrics>);

impl hostrix_deploy::autoscale::LoadSource for Measured {
    fn load(
        &self,
        app: AppId,
        window: std::time::Duration,
    ) -> Vec<hostrix_deploy::autoscale::Load> {
        self.0
            .app(app, window)
            .points
            .into_iter()
            .map(|p| hostrix_deploy::autoscale::Load {
                at: p.at,
                instances: p.instances.saturating_sub(p.beside.instances),
                cpu_percent: (p.cpu_percent - p.beside.cpu_percent).max(0.0),
                memory_bytes: p.memory_bytes.saturating_sub(p.beside.memory_bytes),
                beside: p.beside.instances,
            })
            .collect()
    }

    fn free_memory_mib(&self) -> Option<u64> {
        self.0
            .host(std::time::Duration::from_secs(60))
            .latest
            .and_then(|h| h.available_memory_mib())
    }
}

/// The backups of the server, made before a change of runtime.
struct BackupFirst {
    backups: hostrix_backup::Backups,
    database: Arc<Database>,
}

#[async_trait::async_trait]
impl hostrix_deploy::Safeguard for BackupFirst {
    async fn save(&self, why: &str) -> HostrixResult<String> {
        tracing::info!(%why, "backing up");
        let report = self.backups.run(&self.database).await?;
        if report.sent_to.is_empty() {
            return Err(HostrixError::Unavailable(format!(
                "the backup {} reached no destination",
                report.name
            )));
        }
        Ok(report.name)
    }
}

/// What is done before an update of HOSTRIX: the backup of the server, or,
/// without a destination, a snapshot kept on it.
enum BeforeUpdate {
    Backup(Arc<BackupFirst>),
    Snapshot(hostrix_snapshot::Snapshots, Arc<Database>),
}

#[async_trait::async_trait]
impl hostrix_nodes::rollout::Precaution for BeforeUpdate {
    async fn take(&self) -> HostrixResult<String> {
        use hostrix_deploy::Safeguard as _;
        match self {
            BeforeUpdate::Backup(backups) => backups.save("before the update of HOSTRIX").await,
            BeforeUpdate::Snapshot(snapshots, database) => {
                tracing::warn!("no backup destination: a snapshot is kept on this server only");
                let taken = snapshots.take(database).await?;
                Ok(format!("the snapshot {} on this server", taken.id))
            }
        }
    }
}

/// The disk and the memory of the server, read by sysinfo.
#[derive(Debug)]
struct HostRoom {
    probe: std::sync::Mutex<hostrix_metrics::SystemProbe>,
    data: PathBuf,
}

impl HostRoom {
    fn sample(&self) -> hostrix_metrics::HostSample {
        use hostrix_metrics::Probe as _;
        self.probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .host(&self.data)
    }
}

impl hostrix_nodes::agent::CapacityProbe for HostRoom {
    fn capacity(&self) -> hostrix_agent_protocol::Capacity {
        let sample = self.sample();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let busy = (sample.cpu_percent.clamp(0.0, 100.0) * 10.0) as u64;
        hostrix_agent_protocol::Capacity {
            cpu_millis: cores * (1000 - busy.min(1000)),
            memory_mib: sample.available_memory_mib().unwrap_or(0),
            disk_mib: sample.free_disk_mib().unwrap_or(0),
            ports: 0,
        }
    }
}

impl hostrix_deploy::room::Room for HostRoom {
    fn free_disk_mib(&self) -> Option<u64> {
        self.sample().free_disk_mib()
    }

    fn available_memory_mib(&self) -> Option<u64> {
        self.sample().available_memory_mib()
    }
}

/// What confines the commands of builds: bubblewrap, HOSTRIX's data and
/// configuration hidden, the shared download caches writable.
/// What installs the runtimes the server lacks: Node.js and Go from their
/// official indexes, Rythme and Facile from where they are published.
fn installer(
    config: &HostrixConfig,
) -> HostrixResult<Option<Arc<dyn hostrix_dependency::RuntimeProvider>>> {
    if !config.runtimes.install {
        tracing::info!("runtimes: only those of the server ([runtimes] install = false)");
        return Ok(None);
    }
    Ok(Some(Arc::new(runtimes(config)?)))
}

/// Where the runtimes are installed, and from where: nowhere when
/// `[runtimes] install` is off, and then it only says what is there.
fn runtimes(config: &HostrixConfig) -> HostrixResult<hostrix_dependency::Installer> {
    let root = config.paths.runtimes();
    if config.runtimes.install {
        hostrix_dependency::Installer::published(root, &config.runtimes.rythme_facile_url)
    } else {
        let fetch = hostrix_dependency::install::HttpFetch::new()?;
        Ok(hostrix_dependency::Installer::new(root, Arc::new(fetch)))
    }
}

/// Whether systemd started this very process: what a service starts has its
/// variables too, with the number of another process.
fn by_systemd(invocation: Option<&std::ffi::OsStr>, started: Option<&str>) -> bool {
    invocation.is_some() && started.is_none_or(|pid| pid == std::process::id().to_string())
}

/// [`by_systemd`], from the variables of this process.
fn started_by_systemd() -> bool {
    let started = std::env::var("SYSTEMD_EXEC_PID").ok();
    by_systemd(
        std::env::var_os("INVOCATION_ID").as_deref(),
        started.as_deref(),
    )
}

/// The cgroup systemd delegated to the service (`Delegate=`), where the
/// builds and the plugins are limited; none when systemd did not start
/// hostrixd. To be asked for once: hostrixd moves to a cgroup of its own.
fn cgroups() -> Option<PathBuf> {
    if !started_by_systemd() {
        return None;
    }
    match hostrix_build_isolation::Delegated::detect() {
        Ok(delegated) => {
            tracing::info!(cgroup = %delegated.root().display(), "builds limited in their cgroups");
            Some(delegated.root().to_owned())
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "builds not limited in processor, memory and processes; no external plugin runs"
            );
            None
        }
    }
}

/// The dependencies kept from one build to the next, each application having
/// its own; its downloads take at most half of what a build may write, as
/// they count in it.
fn dependencies(config: &HostrixConfig) -> hostrix_dependency::DependencyCache {
    hostrix_dependency::DependencyCache::new(config.paths.builds().join("downloads"))
        .with_downloads(u64::from(config.builds.disk_mib) * 1024 * 1024 / 2)
}

/// Takes away the caches of 0.2.0, that every application shared.
fn forget_shared_caches(config: &HostrixConfig) {
    let builds = config.paths.builds();
    tokio::task::spawn_blocking(move || {
        for shared in ["dependencies", "incremental"] {
            if let Err(error) = hostrix_core::tree::remove(&builds.join(shared)) {
                tracing::warn!(shared, %error, "an old cache stays");
            }
        }
    });
}

fn confiner(
    config: &HostrixConfig,
    cgroups: Option<PathBuf>,
) -> HostrixResult<Option<Arc<dyn hostrix_build::Confiner>>> {
    let network = match config.builds.network.as_str() {
        "none" => hostrix_build_isolation::Network::None,
        _ => hostrix_build_isolation::Network::Open,
    };
    // Without the sandbox, the limits still hold.
    let found = if config.builds.sandbox {
        hostrix_build_isolation::Jail::find()
    } else {
        tracing::warn!("builds run without a sandbox ([builds] sandbox = false)");
        None
    };
    let jail = match found {
        Some(bwrap) => {
            let paths = &config.paths;
            let mut jail = hostrix_build_isolation::Jail::new(bwrap, network)?
                .hiding(&paths.data_dir)
                .reading(paths.runtimes());
            if std::path::Path::new(DEFAULT_CONFIG_DIR).is_dir() {
                jail = jail.hiding(DEFAULT_CONFIG_DIR);
            }
            Some(jail)
        }
        None => {
            if config.builds.sandbox {
                tracing::warn!(
                    "bubblewrap is missing: builds run without a sandbox (install the package bubblewrap)"
                );
            }
            None
        }
    };
    let mut jailer = hostrix_build_isolation::Jailer::new(jail)
        .with_disk_limit(u64::from(config.builds.disk_mib));
    // The limits of processor, memory and processes.
    if let Some(root) = cgroups {
        jailer = jailer.with_cgroups(
            root,
            hostrix_build_isolation::Limits {
                cpu_millis: config.builds.cpu_millis,
                memory_mib: Some(config.builds.memory_mib),
                pids: 4096,
                timeout: std::time::Duration::from_secs(u64::from(config.builds.timeout_secs)),
            },
        );
    }
    Ok(Some(Arc::new(jailer)))
}

/// What an adapter is built from, on the command line too: without the
/// plugins, a backup restores whatever became of them.
fn without_plugins(config: &HostrixConfig) -> hostrix_plugins::Context<'_> {
    hostrix_plugins::Context {
        config,
        plugins: None,
    }
}

/// Where the backups go, and in which country.
fn kept_in(config: &HostrixConfig) -> Vec<hostrix_contracts::model::KeptIn> {
    let places = config.backups.every_destination().into_iter();
    places
        .map(|place| hostrix_contracts::model::KeptIn {
            name: place.name,
            country: place.country,
        })
        .collect()
}

/// Where the backups go, each place by its name.
fn backup_destinations(config: &HostrixConfig) -> HostrixResult<Vec<hostrix_backup::Destination>> {
    let destinations = config.backups.every_destination();
    let built = destinations.iter().map(|said| {
        Ok(hostrix_backup::Destination {
            name: said.name.clone(),
            target: destination(config, said)?,
        })
    });
    built.collect()
}

fn destination(
    config: &HostrixConfig,
    said: &hostrix_config::DestinationSettings,
) -> HostrixResult<Arc<dyn hostrix_backup::BackupTarget>> {
    DESTINATIONS.build(said.kind(), said, &without_plugins(config))
}

/// The same places, for the backups of the whole server: all of them.
fn backup_targets(
    config: &HostrixConfig,
) -> HostrixResult<Vec<Arc<dyn hostrix_backup::BackupTarget>>> {
    Ok(backup_destinations(config)?
        .into_iter()
        .map(|d| d.target)
        .collect())
}

fn backups(
    config: &HostrixConfig,
    config_file: Option<&std::path::Path>,
    storage: hostrix_storage::Storage,
    freezer: Arc<dyn hostrix_snapshot::Freezer>,
    events: &Arc<EventBus>,
    clock: &SharedClock,
) -> HostrixResult<hostrix_backup::Backups> {
    let data = &config.paths.data_dir;
    let targets = backup_targets(config)?;
    let count = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
    // Each backup is restored once away from the server, to prove it.
    let drill_config = config.clone();
    let drill: hostrix_backup::DrillOptions = Arc::new(move |dir: &std::path::Path| {
        let mut options = database_options(&drill_config);
        options.dir = dir.to_path_buf();
        options.backup = None;
        options
    });
    let backups = hostrix_backup::Backups::new(
        hostrix_snapshot::Snapshots::new(data.join("snapshots"), storage, freezer),
        targets,
        hostrix_backup::BackupKey::load_or_create(&data.join("secrets/backup.key"))?,
        data.join("backups/work"),
        count(config.backups.keep),
        events.clone(),
        Arc::clone(clock),
    )
    .with_retention(hostrix_backup::Retention {
        last: count(config.backups.keep),
        daily: count(config.backups.keep_daily),
        weekly: count(config.backups.keep_weekly),
        monthly: count(config.backups.keep_monthly),
    })
    .with_drill(drill)
    .with_state(data.clone(), quorum::SAVED);
    // The configuration, kept in each backup.
    let mut backups = match config_file.filter(|file| file.is_file()) {
        Some(file) => backups.with_file("hostrix.toml", file),
        None => backups,
    };
    // And what it does not go without: its file of secrets, the key of the
    // GitHub App.
    let beside = [
        (
            hostrix_backup::SETTINGS_ENV,
            config_file.map(|file| file.with_extension("env")),
        ),
        (
            hostrix_backup::SETTINGS_GITHUB_KEY,
            config.github.private_key_path.clone(),
        ),
    ];
    for (name, file) in beside {
        if let Some(file) = file.filter(|file| file.is_file()) {
            backups = backups.with_file(name, file);
        }
    }
    // The keys, sealed under the passphrase beside each backup.
    Ok(match &config.backups.passphrase {
        Some(passphrase) => backups.with_sealed_keys(passphrase.clone(), config.paths.secrets()),
        None => backups,
    })
}

/// What to do with a damaged database: its last snapshot, or the backups.
fn damaged_database(config: &HostrixConfig, reason: &str) -> String {
    let snapshot = config
        .database_backup_dir()
        .and_then(|dir| Database::inspect_backup(&dir).ok().flatten());
    match snapshot {
        Some(summary) => format!(
            "the database is damaged ({reason}). Its last snapshot is from {}: run \
             `hostrixd --restore-snapshot` (the damaged database is moved aside, not deleted), \
             then start hostrixd; what was written after it is lost. Or restore a backup: \
             hostrixd --list-backups, --restore-backup",
            summary.snapshot_at.map_or_else(
                || "an unknown date".to_owned(),
                |at| at.format("%Y-%m-%d %H:%M UTC").to_string()
            )
        ),
        None => format!(
            "the database is damaged ({reason}), and it has no snapshot: restore a backup \
             (hostrixd --list-backups, then --restore-backup into an empty database directory)"
        ),
    }
}

/// `--check-integrity`: the database page by page, the audit log, the
/// volumes, said line by line.
fn integrity_command(config: &HostrixConfig) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut sound = true;
    runtime.block_on(async {
        let mut options = database_options(config);
        // Checked as it is: never restored from its snapshot meanwhile.
        options.backup = None;
        match Database::open(options) {
            Err(error) => {
                sound = false;
                println!("database: cannot be opened: {error}");
            }
            Ok(database) => {
                let database = Arc::new(database);
                match database.check_integrity() {
                    Ok(Ok(())) => println!("database: sound"),
                    Ok(Err(reason)) => {
                        sound = false;
                        println!("database: damaged: {}", damaged_database(config, &reason));
                    }
                    Err(error) => {
                        sound = false;
                        println!("database: not checked: {error}");
                    }
                }
                let stores = Stores::new(Arc::clone(&database), Arc::new(SystemClock));
                let kept = read_audit_head(config).unwrap_or(AuditHead {
                    seq: 0,
                    hash: hostrix_database::audit::GENESIS.into(),
                });
                match stores.audit().verify_against(&kept).await {
                    Ok(v) => println!("audit log: intact ({} entries)", v.entries),
                    Err(error) => {
                        sound = false;
                        println!("audit log: broken: {error}");
                    }
                }
                match audit_archive(config).matches(stores.audit()).await {
                    Ok(v) if v.entries == 0 => println!("audit copy: none yet"),
                    Ok(v) => println!("audit copy: matches the log ({} entries)", v.entries),
                    Err(error) => {
                        sound = false;
                        println!("audit copy: differs: {error}");
                    }
                }
                let _ = database.close();
            }
        }
    });
    let unreadable = storage_of(config).unreadable();
    if unreadable.is_empty() {
        println!("volumes: readable");
    } else {
        sound = false;
        println!("volumes: {} entries cannot be read:", unreadable.len());
        for problem in unreadable.iter().take(20) {
            println!("  {problem}");
        }
    }
    if sound {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The file that asks for [`restore_snapshot`] at the next start.
fn restore_marker(config: &HostrixConfig) -> PathBuf {
    config.paths.data_dir.join("restore-snapshot")
}

/// Puts the last snapshot of the database in its place: the damaged one is
/// moved aside, never deleted, and comes back if the snapshot is no better.
fn restore_snapshot(config: &HostrixConfig) -> HostrixResult<String> {
    let backup_dir = config.database_backup_dir().ok_or_else(|| {
        HostrixError::Config("the database keeps no snapshot ([database] backup = false)".into())
    })?;
    let summary = Database::inspect_backup(&backup_dir)?
        .ok_or_else(|| HostrixError::not_found("snapshot of the database", backup_dir.display()))?;
    let dir = config.paths.database();
    let aside = dir.with_file_name(format!(
        "db.damaged-{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
    ));
    let had_one = dir.exists();
    if had_one {
        std::fs::rename(&dir, &aside)?;
    }
    let restored = (|| {
        Database::restore(&backup_dir, database_options(config))?;
        let mut options = database_options(config);
        options.backup = None;
        let database = Database::open(options)?;
        let checked = database.check_integrity()?;
        database.close()?;
        checked.map_err(|reason| {
            HostrixError::Conflict(format!(
                "the snapshot is damaged too ({reason}): restore a backup (hostrixd \
                 --list-backups, --restore-backup)"
            ))
        })
    })();
    if let Err(error) = restored {
        if had_one {
            // What was just restored is of no use; what was there is all
            // there is.
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            std::fs::rename(&aside, &dir)?;
        }
        return Err(error);
    }
    Ok(format!(
        "the database is back as it was on {}; the damaged one is kept in {}",
        summary.snapshot_at.map_or_else(
            || "an unknown date".to_owned(),
            |at| at.format("%Y-%m-%d %H:%M UTC").to_string()
        ),
        aside.display()
    ))
}

/// `--restore-snapshot`.
fn restore_snapshot_command(config: &HostrixConfig) -> ExitCode {
    match restore_snapshot(config) {
        Ok(said) => {
            println!("hostrixd: {said}: start hostrixd");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("hostrixd: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Writes `content` into `file`, readable by its owner only, unless the
/// file is there already.
fn write_private(file: &std::path::Path, content: &[u8]) -> HostrixResult<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(file)?, content)?;
    Ok(())
}

/// The channels and the rules of the alerts, from the configuration.
fn alerter(
    config: &HostrixConfig,
    plugins: Arc<hostrix_plugins::Plugins>,
) -> HostrixResult<hostrix_alerts::Alerter> {
    use hostrix_alerts::Rule;
    use hostrix_contracts::events::Severity;
    let a = &config.alerts;
    let context = hostrix_plugins::Context {
        config,
        plugins: Some(plugins),
    };
    let channels = a
        .channels
        .iter()
        .map(|c| CHANNELS.build(&c.kind, c, &context))
        .collect::<HostrixResult<Vec<_>>>()?;
    let rules = a
        .rules
        .iter()
        .map(|r| Rule {
            min_severity: match r.min_severity.as_str() {
                "info" => Severity::Info,
                "critical" => Severity::Critical,
                _ => Severity::Warning,
            },
            apps: r.apps.clone(),
            channels: r.channels.clone(),
        })
        .collect();
    hostrix_alerts::Alerter::new(
        &a.server_name,
        channels,
        rules,
        std::time::Duration::from_secs(u64::from(a.cooldown_minutes) * 60),
    )
}

/// What tells people on their own devices; `None` when it is off, or when
/// the dashboard has no address of its own: browsers ask for one in HTTPS,
/// and the push services who answers for the messages.
async fn push(
    config: &HostrixConfig,
    secrets: &hostrix_secrets::Vault,
) -> HostrixResult<Option<hostrix_api::push::Push>> {
    use hostrix_alerts::push::{Key, WebPush};
    let address = config.api.public_url.as_deref();
    let Some(address) = address.filter(|a| config.alerts.push && a.starts_with("https://")) else {
        return Ok(None);
    };
    let key = Key::from_seed(&secrets.data_key("notifications on the devices").await?)?;
    let post = WebPush::new(key, address, &config.alerts.push_services)?;
    Ok(Some(hostrix_api::push::Push::new(
        Arc::new(post),
        &config.alerts.server_name,
        std::time::Duration::from_secs(u64::from(config.alerts.cooldown_minutes) * 60),
    )))
}

/// The volumes of the applications, in `data_dir/volumes`.
fn storage_of(config: &HostrixConfig) -> hostrix_storage::Storage {
    hostrix_storage::Storage::new(
        config.paths.data_dir.join("volumes"),
        config.storage.volume_quota_mib * 1024 * 1024,
    )
    .keeping_deleted(config.storage.keep_deleted_days)
    .owned_by(10001, 10001)
}

/// `--list-backups`, `--backup-now` and `--restore-backup`, `hostrixd`
/// stopped.
fn backup_command(
    config: &HostrixConfig,
    config_file: Option<&std::path::Path>,
    now: bool,
    restore: Option<&str>,
) -> ExitCode {
    if !config.backups.is_configured() {
        tracing::error!("no backup destination is configured ([backups] dir, s3 or destinations)");
        return ExitCode::from(2);
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let done = runtime.block_on(async {
        let mut new_here = false;
        // A new server: the keys come from beside the backup, opened with the
        // passphrase, in place of those of a first start.
        if let (Some(name), Some(passphrase)) = (restore, &config.backups.passphrase) {
            let keys = hostrix_backup::Backups::fetch_keys(
                &backup_targets(config)?,
                &config.paths.data_dir.join("backups/work"),
                name,
                passphrase.expose(),
            )
            .await;
            match keys {
                Ok(keys) => new_here = take_keys(config, &keys).await?,
                // Those of this server may be the right ones.
                Err(error) if config.paths.database_key().exists() => {
                    tracing::warn!(%error, "the keys beside the backup were not read: those of this server are kept");
                }
                Err(error) => return Err(error),
            }
        }
        // Without the key of the database, a restore cannot go on: refused
        // before anything is made (a new backup key would be in the way).
        if restore.is_some()
            && config.database.encryption_key.is_none()
            && !config.paths.database_key().exists()
        {
            return Err(HostrixError::Config(format!(
                "the key of the database is missing: give [backups] passphrase (the keys are kept \
                 beside the backups under it), or copy the folder secrets/ of the server the \
                 backup comes from (database.key, backup.key, master.key) into {}",
                config.paths.secrets().display()
            )));
        }
        let backups = backups(
            config,
            config_file,
            storage_of(config),
            Arc::new(hostrix_snapshot::NoFreezer),
            &EventBus::new(16, 16),
            &clock,
        )?;
        if now {
            let database = Arc::new(Database::open(database_options(config))?);
            let made = backups.run(&database).await;
            // The audit log goes with it, beside the backup.
            let copied = hostrix_backup::AuditCopy::new(
                audit_archive(config),
                Stores::new(Arc::clone(&database), Arc::clone(&clock)),
                EventBus::new(16, 16),
                Arc::clone(&clock),
            )
            .sent_with(backups.clone())
            .sync()
            .await;
            database.close()?;
            let report = made?;
            match copied {
                Ok(copied) => {
                    tracing::info!(entries = copied.head.seq, sent = copied.sent, "audit log copied");
                }
                Err(e) => tracing::error!(error = %e, "the audit log was not copied"),
            }
            let drill = backups
                .drill(&report.name, &|dir: &std::path::Path| {
                    let mut options = database_options(config);
                    options.dir = dir.to_path_buf();
                    options.backup = None;
                    options
                })
                .await?;
            println!("{}", report.name);
            tracing::info!(
                backup = %report.name,
                bytes = report.bytes,
                apps = drill.apps,
                volumes = drill.volumes,
                "backup made and proved to restore"
            );
            return HostrixResult::Ok(());
        }
        match restore {
            None => {
                for stored in backups.list().await? {
                    println!("{}\t{} MiB", stored.name, stored.bytes / (1024 * 1024));
                }
            }
            Some(name) => {
                // The database of a backup stays encrypted with the key of the
                // server it comes from: without it, nothing can be read.
                let secrets = config.paths.secrets();
                let needed = || {
                    format!(
                        "give [backups] passphrase (the keys are kept beside the backups under it), \
                         or copy the folder secrets/ of the server the backup comes from \
                         (database.key, backup.key, master.key) into {}",
                        secrets.display()
                    )
                };
                let restored = backups
                    .restore_full(name, database_options(config))
                    .await
                    .map_err(|e| {
                        if e.to_string().contains("wrong encryption key") {
                            HostrixError::Config(format!(
                                "this backup was made with another database key: {}",
                                needed()
                            ))
                        } else {
                            e
                        }
                    })?;
                if let Some(kept) = &restored.configuration {
                    let into = config.paths.data_dir.join("restored-hostrix.toml");
                    std::fs::copy(kept, &into)?;
                    tracing::info!(
                        file = %into.display(),
                        "the configuration of the server the backup comes from: compare it with yours"
                    );
                }
                // The copy of the database of a first start is of another one:
                // nothing would be written there any more.
                if new_here
                    && let Some(old) = config.database_backup_dir().filter(|dir| dir.exists())
                {
                    set_aside(&old)?;
                }
                if let Some(state) = &restored.state {
                    put_back(state, &config.paths.data_dir, new_here)?;
                }
                for (name, kept) in &restored.settings {
                    let into = config.paths.data_dir.join(format!("restored-{name}"));
                    match std::fs::remove_file(&into) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                        _ => {}
                    }
                    write_private(&into, &std::fs::read(kept)?)?;
                    tracing::info!(file = %into.display(), "what goes with that configuration");
                }
                tracing::info!(
                    backup = %restored.name,
                    volumes = restored.volumes,
                    "server restored: start hostrixd"
                );
            }
        }
        HostrixResult::Ok(())
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "the backup command failed");
            ExitCode::FAILURE
        }
    }
}

/// Puts the keys that go with a backup where this server reads its own.
/// Those of a first start, and the database made with them, are set aside; a
/// server that is used is left as it is. Whether this server is a new one.
async fn take_keys(
    config: &HostrixConfig,
    keys: &std::collections::BTreeMap<String, Vec<u8>>,
) -> HostrixResult<bool> {
    let secrets = config.paths.secrets();
    let keys: Vec<_> = keys
        .iter()
        .filter(|(file, _)| hostrix_backup::is_key_file(file))
        .collect();
    let mut missing = false;
    let mut others = false;
    for (file, content) in &keys {
        match std::fs::read(secrets.join(file)) {
            Ok(kept) => others |= kept != **content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing = true,
            Err(e) => return Err(e.into()),
        }
    }
    if !others && !missing {
        return Ok(false);
    }
    let theirs = |file: &&(&String, &Vec<u8>)| file.0 == "database.key";
    let new_here = match (
        keys.iter().find(theirs),
        std::fs::read(config.paths.database_key()),
    ) {
        (Some((_, content)), Ok(kept)) => kept != **content,
        (None, Ok(_)) => false,
        (_, Err(_)) => true,
    };
    let database = config.paths.database();
    let started = std::fs::read_dir(&database).is_ok_and(|mut files| files.next().is_some());
    if started {
        if !never_used(config).await? {
            return Err(HostrixError::Conflict(
                "this server has applications, accounts or nodes of its own: a backup of the \
                 whole server is restored on one that has none"
                    .into(),
            ));
        }
        set_aside(&database)?;
        for file in [
            audit_head_file(config),
            config.paths.backups().join("audit"),
        ] {
            if file.exists() {
                set_aside(&file)?;
            }
        }
    }
    if others {
        set_aside(&secrets)?;
    }
    std::fs::create_dir_all(&secrets)?;
    #[cfg(unix)]
    std::fs::set_permissions(
        &secrets,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )?;
    for (file, content) in &keys {
        if !secrets.join(file).exists() {
            write_private(&secrets.join(file), content)?;
        }
    }
    tracing::info!(keys = keys.len(), dir = %secrets.display(), "the keys of the backup restored");
    Ok(new_here)
}

/// Whether nothing was done with this server but starting it: no application,
/// no node, no region, and the first account at most.
async fn never_used(config: &HostrixConfig) -> HostrixResult<bool> {
    use hostrix_contracts::cloud::{Filter, ResourceKind, ResourceStore as _};
    let mut options = database_options(config);
    options.backup = None;
    let database = Arc::new(Database::open(options)?);
    hostrix_database::migrations::migrate(&database).await?;
    let stores = Stores::new(Arc::clone(&database), Arc::new(SystemClock));
    let resources = stores.resources().list(&Filter::default()).await?;
    let placed = |kind| matches!(kind, ResourceKind::Region | ResourceKind::AvailabilityZone);
    let unused = stores.apps().list().await?.is_empty()
        && stores.users().list().await?.len() <= 1
        && stores.nodes().list().await?.is_empty()
        && stores.clusters().list().await?.is_empty()
        && resources.iter().all(|r| placed(r.kind()));
    database.close()?;
    Ok(unused)
}

/// Renames `what`, of a first start of this server, beside itself.
fn set_aside(what: &std::path::Path) -> HostrixResult<()> {
    let mut aside = what.as_os_str().to_owned();
    aside.push(
        chrono::Utc::now()
            .format(".before-%Y%m%dT%H%M%SZ")
            .to_string(),
    );
    std::fs::rename(what, &aside)?;
    tracing::info!(
        what = %what.display(),
        aside = %std::path::Path::new(&aside).display(),
        "what this server had is set aside"
    );
    Ok(())
}

/// Puts what a backup had beside the database in `data`. What is there
/// already is more recent on the server the backup comes from, and stays; on
/// another one (`new_here`) it is of a first start, and is set aside.
fn put_back(state: &std::path::Path, data: &std::path::Path, new_here: bool) -> HostrixResult<()> {
    fn copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        if !from.is_dir() {
            return std::fs::copy(from, to).map(drop);
        }
        std::fs::create_dir_all(to)?;
        #[cfg(unix)]
        std::fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    }
    for part in quorum::SAVED {
        let (from, to) = (state.join(part), data.join(part));
        if !from.exists() {
            continue;
        }
        if to.exists() {
            if !new_here {
                tracing::warn!(part, "it is there already: that of the backup is left");
                continue;
            }
            set_aside(&to)?;
        }
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder)?;
        }
        copy(&from, &to)?;
        tracing::info!(part, "back, with the database");
    }
    Ok(())
}

/// `--restore-backup <name> --into <app>`: the volumes of one application,
/// `hostrixd` stopped.
fn restore_into_command(
    config: &HostrixConfig,
    name: &str,
    app: &str,
    volume: Option<&str>,
) -> ExitCode {
    if !config.backups.is_configured() {
        tracing::error!("no backup destination is configured ([backups] dir, s3 or destinations)");
        return ExitCode::from(2);
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let done = runtime.block_on(async {
        let database = Arc::new(Database::open(database_options(config))?);
        let stores = Stores::new(Arc::clone(&database), Arc::clone(&clock));
        let restored = async {
            // A database older than this hostrixd: it gets its tables first.
            hostrix_database::migrations::migrate(&database).await?;
            let backups = backups(
                config,
                None,
                storage_of(config),
                Arc::new(hostrix_snapshot::NoFreezer),
                &EventBus::new(16, 16),
                &clock,
            )?;
            let own = hostrix_backup::AppBackups::new(
                &backups,
                backup_destinations(config)?,
                stores.clone(),
            );
            let app = stores.apps().by_name(app).await?;
            // One of an application deleted since holds the volumes of that
            // one; one of the server, those of every application.
            let from = hostrix_backup::app_of(name).unwrap_or(app.id);
            own.restore_from(from, app.id, name, volume).await
        }
        .await;
        database.close()?;
        restored
    });
    match done {
        Ok(restored) => {
            tracing::info!(
                backup = %restored.name,
                volumes = %restored.volumes.join(", "),
                before = restored.before.as_deref().unwrap_or("nothing was there"),
                "volumes restored: start hostrixd"
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "the volumes were not restored");
            ExitCode::FAILURE
        }
    }
}

/// Starts again what runs of an application whose volumes were restored.
struct StartAgain(hostrix_deploy::Deployer);

#[async_trait::async_trait]
impl hostrix_backup::Restarter for StartAgain {
    async fn restart(&self, app: hostrix_core::id::AppId) -> HostrixResult<usize> {
        self.0.restart_running(app).await
    }
}

/// `--audit-copies` and `--fetch-audit-copy`: the copies of the audit log
/// kept beside the backups, listed, or one brought back decrypted.
fn audit_copies_command(
    config: &HostrixConfig,
    config_file: Option<&std::path::Path>,
    fetch: Option<&str>,
) -> ExitCode {
    if !config.backups.is_configured() {
        tracing::error!("no backup destination is configured ([backups] dir, s3 or destinations)");
        return ExitCode::from(2);
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
    let done = runtime.block_on(async {
        let backups = backups(
            config,
            config_file,
            storage_of(config),
            Arc::new(hostrix_snapshot::NoFreezer),
            &EventBus::new(16, 16),
            &clock,
        )?;
        match fetch {
            None => {
                for stored in backups.list_aside().await? {
                    println!("{}\t{} KiB", stored.name, stored.bytes.div_ceil(1024));
                }
            }
            Some(name) => {
                // A name of --audit-copies, never a path.
                let plain = name.starts_with("audit-")
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
                if !plain {
                    return Err(HostrixError::invalid(format!(
                        "`{name}` is not a copy of the audit log: see --audit-copies"
                    )));
                }
                let dir = config.paths.backups().join("audit-fetched");
                std::fs::create_dir_all(&dir)?;
                let to = dir.join(name);
                backups.fetch_aside(name, &to).await?;
                println!("{}", to.display());
            }
        }
        HostrixResult::Ok(())
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "the copies of the audit log were not read");
            ExitCode::FAILURE
        }
    }
}

/// Follows what was approved every minute and, when `looking`, looks every
/// hour for what to recommend.
async fn advising(
    advisor: Arc<hostrix_healing::Advisor>,
    looking: bool,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    for minute in 0u64.. {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.wait_for(|s| *s) => break,
        }
        if let Err(error) = advisor.follow().await {
            tracing::warn!(%error, "what was approved was not followed: the next time will");
        }
        // Not at once: what runs is being started again.
        if looking && minute % 60 == 5 {
            match advisor.look().await {
                Ok(open) => tracing::debug!(open, "recommendations looked for"),
                Err(error) => {
                    tracing::warn!(%error, "nothing was looked for: the next time will");
                }
            }
        }
    }
}

/// Looks at the branches the applications follow `every` so often.
async fn looking(
    deployer: hostrix_deploy::Deployer,
    bus: Arc<EventBus>,
    every: std::time::Duration,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Not at once: what runs is being started again.
    tick.tick().await;
    let mut tips = hostrix_deploy::branches::Tips::default();
    // The registries count what they are asked: once an hour is enough.
    const IMAGES: std::time::Duration = std::time::Duration::from_secs(3600);
    let mut images = std::time::Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.wait_for(|s| *s) => break,
        }
        if images.elapsed() >= IMAGES {
            images = std::time::Instant::now();
            if let Err(error) = deployer.look_at_images().await {
                tracing::warn!(%error, "the images were not looked at: the next time will");
            }
        }
        if let Err(error) = deployer.look_at_branches(&bus, &mut tips).await {
            tracing::warn!(%error, "the branches were not looked at: the next time will");
        }
    }
}

/// Checks the volumes against their quota every ten minutes (an alert
/// when an application nears or passes it), sets aside the volumes of the
/// applications deleted until their time has come, and deletes their logs.
async fn watch_storage(
    stores: Stores,
    storage: hostrix_storage::Storage,
    logs: hostrix_logs::LogStore,
    metrics: Option<Arc<hostrix_metrics::Metrics>>,
    traces: hostrix_traces::Traces,
    events: Arc<EventBus>,
    mut stop: watch::Receiver<bool>,
) {
    use hostrix_contracts::events::{Event, EventKind, Severity};
    let clock = stores.clock().clone();
    let mut deleted = events.every(hostrix_events::Filter::all().kind("app_deleted"));
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
    enum Next {
        Check,
        Deleted(Option<AppId>),
        Stop,
    }
    loop {
        let next = tokio::select! {
            _ = tick.tick() => Next::Check,
            event = deleted.next() => event.map_or(Next::Stop, |e| Next::Deleted(e.app)),
            _ = stop.wait_for(|s| *s) => Next::Stop,
        };
        match next {
            Next::Stop => break,
            Next::Deleted(None) => {}
            Next::Deleted(Some(app)) => {
                // Set aside already, under its name, by who deleted it.
                volumes_aside(&storage, &[app], clock.now());
                if let Err(error) = logs.remove_app(app) {
                    tracing::warn!(%app, %error, "logs of a deleted application not removed");
                }
                if let Some(metrics) = &metrics {
                    metrics.forget(app);
                }
                traces.forget(app);
            }
            Next::Check => match storage.check() {
                Ok(worse) => {
                    // What a stop kept from being set aside. The folders
                    // first: one made meanwhile is of an application made
                    // before the list was read.
                    let mut left = storage.apps();
                    match stores.apps().list().await {
                        Ok(apps) => {
                            left.retain(|app| apps.iter().all(|one| one.id != *app));
                            volumes_aside(&storage, &left, clock.now());
                        }
                        Err(error) => tracing::warn!(%error, "the applications were not read"),
                    }
                    for (app, state) in worse {
                        let over = state.level == hostrix_storage::Level::Over;
                        events.publish(Event::new(
                            clock.as_ref(),
                            Some(app),
                            EventKind::Alert {
                                severity: if over {
                                    Severity::Critical
                                } else {
                                    Severity::Warning
                                },
                                message: format!(
                                    "the volumes hold {} MiB of {} MiB{}",
                                    state.used / (1024 * 1024),
                                    state.quota / (1024 * 1024),
                                    if over { ": past the quota" } else { "" }
                                ),
                            },
                        ));
                    }
                }
                Err(error) => tracing::warn!(%error, "volumes not measured"),
            },
        }
    }
}

/// Sets aside the volumes of `apps`, which are no more, and deletes those
/// whose time has come.
fn volumes_aside(
    storage: &hostrix_storage::Storage,
    apps: &[AppId],
    now: chrono::DateTime<chrono::Utc>,
) {
    for app in apps {
        let until = Some(storage.until(now));
        if let Err(error) = storage.set_aside(*app, &app.to_string(), now, until) {
            tracing::warn!(%app, %error, "volumes of a deleted application not set aside");
        }
    }
    if let Err(error) = storage.delete_due(now) {
        tracing::warn!(%error, "volumes whose time has come are still there");
    }
}

/// A listener on `port` of every address: IPv6 (and IPv4 with it), or IPv4
/// alone; shared with the next `hostrixd`, which takes it over without a
/// client refused.
async fn bind_any(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    match hostrix_proxy::listen((std::net::Ipv6Addr::UNSPECIFIED, port).into()) {
        Ok(listener) => Ok(listener),
        Err(_) => hostrix_proxy::listen((std::net::Ipv4Addr::UNSPECIFIED, port).into()),
    }
}

/// The listening sockets handed over by systemd (`hostrixd.socket`, the
/// ports of the proxy). systemd keeps them open while `hostrixd` restarts
/// (an update): a client connecting meanwhile waits in their queue, for
/// the next `hostrixd`, instead of being refused.
fn inherited_listeners() -> Vec<std::net::TcpListener> {
    let mut fds = listenfd::ListenFd::from_env();
    (0..fds.len())
        .filter_map(|index| match fds.take_tcp_listener(index) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("hostrixd: socket {index} from systemd not taken: {error}");
                None
            }
        })
        .collect()
}

/// A listener on `port`: the one systemd handed over for it, or one of
/// our own.
async fn listener_for(
    port: u16,
    inherited: &mut Vec<std::net::TcpListener>,
) -> std::io::Result<tokio::net::TcpListener> {
    let handed = inherited
        .iter()
        .position(|listener| listener.local_addr().is_ok_and(|addr| addr.port() == port));
    match handed {
        Some(index) => {
            let listener = inherited.swap_remove(index);
            listener.set_nonblocking(true)?;
            tracing::debug!(port, "listening on the socket kept by systemd");
            tokio::net::TcpListener::from_std(listener)
        }
        None => bind_any(port).await,
    }
}

/// The private key of the GitHub App, when the App is configured.
fn github_key(config: &HostrixConfig) -> HostrixResult<Option<(u64, AppKey)>> {
    match (&config.github.app_id, &config.github.private_key_path) {
        (Some(id), Some(path)) if config.github.is_configured() => {
            Ok(Some((*id, AppKey::from_file(path)?)))
        }
        _ => Ok(None),
    }
}

/// The GitHub App: that of the configuration, or that made from the
/// dashboard, now or later. GitHub is asked in the background whether the App
/// and its key are right: HOSTRIX starts without it.
fn github_app(
    config: &HostrixConfig,
    clock: SharedClock,
) -> HostrixResult<(GitHubApp, Option<Link>)> {
    let transport = hostrix_github::HttpTransport::new(config.github.api_url.as_str())?;
    let app = GitHubApp::waiting(Arc::new(transport), clock);
    let link = if let Some((id, key)) = github_key(config)? {
        app.connect(id, key);
        None
    } else {
        Some(Link::open(
            app.clone(),
            &config.paths.secrets(),
            &config.github.url,
            config.api.public_url.clone(),
        )?)
    };
    if !app.is_connected() {
        tracing::info!("no GitHub App connected: deployments on push are off");
        return Ok((app, link));
    }
    let check = app.clone();
    tokio::spawn(async move {
        match check.app().await {
            Ok(info) => tracing::info!(app = %info.slug, "GitHub App ready"),
            Err(e) => tracing::warn!(error = %e, "the GitHub App does not answer as expected"),
        }
    });
    Ok((app, link))
}

async fn run(
    config: HostrixConfig,
    config_file: Option<PathBuf>,
    mut inherited: Vec<std::net::TcpListener>,
) -> HostrixResult<()> {
    let paths = &config.paths;
    for dir in [
        paths.data_dir.clone(),
        paths.database(),
        paths.repositories(),
        paths.builds(),
        paths.artifacts(),
        paths.logs(),
        paths.backups(),
        paths.secrets(),
    ] {
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // The keys are for hostrixd alone, whatever the umask it was started with.
    std::fs::set_permissions(
        paths.secrets(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .with_context(|| format!("closing {} to the others", paths.secrets().display()))?;

    // What HOSTRIX relies on in nuage and memoire, checked on a database of its
    // own before the real one is opened: an engine that lacks it is refused.
    let capabilities =
        hostrix_database::capabilities::check(&paths.data_dir.join(".database-check")).await?;
    tracing::info!(%capabilities, "database engine checked");
    // On several servers, this one waits here until it leads.
    let chosen = match quorum::wait(&config, &inherited).await? {
        None => None,
        Some(Some(chosen)) => Some(chosen),
        Some(None) => return Ok(()),
    };
    // Waiting, it listened for the signals: one that comes while it starts to
    // lead is not lost.
    let early = chosen.is_some().then(Shutdown::listen).transpose()?;
    let mut options = database_options(&config);
    if let Some(chosen) = &chosen {
        options = chosen.options(options)?;
        tracing::info!(
            from_the_others = chosen.rebuilt(),
            "the state of the quorum"
        );
    }
    let opening = tokio::task::spawn_blocking(move || Database::open(options));
    let database = Arc::new(
        opening
            .await
            .map_err(|e| HostrixError::other(format!("opening the database stopped: {e}")))??,
    );
    // A damaged database is not written to: hostrixd stops, saying what to do.
    if let Err(reason) = database.check_integrity()? {
        let _ = database.close();
        return Err(HostrixError::Conflict(damaged_database(&config, &reason)));
    }
    let migrated = hostrix_database::migrations::migrate(&database).await?;
    let leader = match chosen {
        Some(chosen) => Some(chosen.lead(&config, Arc::clone(&database)).await?),
        None => None,
    };
    // The region and the zone of this server: nothing to say for them.
    Stores::new(Arc::clone(&database), Arc::new(SystemClock))
        .resources()
        .ensure_local()
        .await?;
    // What else is not sound is said, and alerted once the events run.
    let mut unsound: Vec<String> = Vec::new();
    let unreadable = storage_of(&config).unreadable();
    if !unreadable.is_empty() {
        tracing::error!(count = unreadable.len(), first = %unreadable[0], "VOLUMES UNREADABLE: the disk may be failing");
        unsound.push(format!(
            "{} entries of the volumes cannot be read (the first: {})",
            unreadable.len(),
            unreadable[0]
        ));
    }

    let clock: SharedClock = Arc::new(SystemClock);
    let stores = Stores::new(Arc::clone(&database), Arc::clone(&clock));
    // A broken audit log is reported loudly but does not stop the platform:
    // the applications keep running while the owner looks into it.
    let kept = read_audit_head(&config).unwrap_or(AuditHead {
        seq: 0,
        hash: hostrix_database::audit::GENESIS.into(),
    });
    match stores.audit().verify_against(&kept).await {
        Ok(v) => tracing::info!(entries = v.entries, head = %v.head.hash, "audit log intact"),
        Err(e) => {
            tracing::error!(error = %e, "AUDIT LOG BROKEN: entries were changed or removed");
            unsound.push(format!("the audit log is broken: {e}"));
        }
    }
    // The copy kept apart: a log that is no longer the one that was copied
    // is said, and its copy kept aside as the proof of what it held.
    let audit_archive = audit_archive(&config);
    match hostrix_backup::audit::at_start(&audit_archive, &stores).await {
        Ok(None) => {}
        Ok(Some(aside)) => {
            tracing::error!(reason = %aside.reason, kept = ?aside.kept, "AUDIT LOG DOES NOT MATCH ITS COPY");
            unsound.push(aside.to_string());
        }
        Err(e) => tracing::error!(error = %e, "the copy of the audit log was not checked"),
    }
    stores
        .audit()
        .record(
            NewEntry::new(Actor::System("hostrixd".into()), "system.start")
                .details(serde_json::json!({ "version": hostrix_core::version() })),
        )
        .await?;
    let (github, github_link) = github_app(&config, Arc::clone(&clock))?;
    // The cache of repositories, fetching private ones with the App's tokens, or
    // with that of their server.
    let readers = Arc::new(hostrix_repository::servers::Readers::open(
        github.clone(),
        &config.paths.secrets(),
    )?);
    let repositories = RepositoryCache::new(config.paths.repositories(), Arc::clone(&clock))
        .with_credentials(readers.clone());
    let events = EventBus::new(1024, 10_000);
    for problem in unsound {
        events.publish(Event::new(
            clock.as_ref(),
            None,
            EventKind::Alert {
                severity: Severity::Critical,
                message: problem,
            },
        ));
    }
    // The tasks are kept in memory until the nuage store (phase 2).
    let tasks = TaskQueue::builder(Arc::new(MemoryTaskStore::default()), Arc::clone(&clock))
        .concurrency(usize::from(config.builds.max_parallel))
        .build();
    let resumed = tasks.start()?;
    let scheduler = Arc::new(Scheduler::new(Arc::clone(&clock)));
    scheduler.add(
        "cleanup",
        CLEANUP_SCHEDULE,
        Cleanup {
            stores: stores.clone(),
            repositories: repositories.clone(),
            policy: cache_policy(&config),
            dependencies: dependencies(&config),
            // Of all the applications together.
            dependencies_most: u64::from(config.builds.disk_mib) * 1024 * 1024 * 2,
        },
    )?;
    let (stop, stopped) = watch::channel(false);
    let mut api_stopped = stopped.clone();
    let scheduling = tokio::spawn(Arc::clone(&scheduler).run(stopped.clone()));

    let mut api_state = ApiState::new(stores.clone());
    let (compute, networks) = machines::compute(&config, &stores).await?.unzip();
    let looking_after = compute
        .clone()
        .map(|compute| tokio::spawn(compute.run(stopped.clone())));
    api_state.compute = compute;
    api_state.quorum = leader.as_ref().map(quorum::Leader::leading);
    api_state.runtimes = Some(runtimes(&config)?);
    api_state.engine = Some(capabilities);
    api_state.key_files = Some(config.paths.secrets());
    api_state.audit_copy = Some(audit_archive.clone());
    api_state.public_url = config.api.public_url.clone();
    api_state.rate_limit = (
        config.api.rate_limit_per_second,
        config.api.rate_limit_burst,
    );
    api_state.trust_proxy = config.api.trust_proxy;
    api_state.providers = Some(Arc::new(provider::Kept::read(
        config.clone(),
        Arc::clone(&clock),
        api_state.sign_on.clone(),
    )?));
    // The dashboard, when it is installed.
    if config.api.dashboard_dir.join("index.html").is_file() {
        api_state.dashboard_dir = Some(config.api.dashboard_dir.clone());
    } else {
        tracing::info!(
            dir = %config.api.dashboard_dir.display(),
            "no dashboard there (scripts/build-dashboard.sh builds it): the API alone is served"
        );
    }
    api_state.events = Arc::clone(&events);
    let source = Arc::new(DbDeployments {
        stores: stores.clone(),
        public_url: config.api.public_url.clone(),
    });
    let reporter = Arc::new(CheckReporter::new(
        github.clone(),
        source,
        Arc::clone(&clock),
    ));
    tokio::spawn(reporter.follow(&events));
    // The secrets, sealed by a master key kept beside the data, in its own
    // file, out of the database and its backups.
    // What the instances are given is hidden in the lines they write.
    let masks = hostrix_core::secret::Masks::default();
    let secrets = hostrix_secrets::Vault::new(
        stores.clone(),
        hostrix_secrets::Keyring::open(&config.paths.data_dir.join("secrets"))?,
    )
    .masking(masks.clone());
    // A replacement of the master key that a stop interrupted, or what a
    // backup brought back.
    match secrets.settle().await? {
        0 => {}
        wrapped => tracing::info!(wrapped, "wrapped again with the master key of now"),
    }
    scheduler.add(
        "keys",
        KEYS_SCHEDULE,
        KeyCare {
            stores: stores.clone(),
            vault: secrets.clone(),
            settings: config.keys.clone(),
        },
    )?;
    let watching = watch_of(&config, &stores, events.clone())?;
    if watching.source().is_some() {
        scheduler.add(
            "vulnerabilities",
            VULNERABILITIES_SCHEDULE,
            Lookup(watching.clone()),
        )?;
        tokio::spawn(look_at_deployments(
            watching.clone(),
            events.clone(),
            stopped.clone(),
        ));
    }
    let compliance = compliance_of(&config, &stores, &watching, events.clone());
    scheduler.add(
        "compliance",
        COMPLIANCE_SCHEDULE,
        Follow(Arc::clone(&compliance)),
    )?;
    api_state.compliance = Some(Arc::clone(&compliance));
    if config.security.anomalies {
        let anomalies = hostrix_security::anomalies::Anomalies::new(stores.clone(), events.clone())
            .through(api_state.incidents.clone());
        tokio::spawn(anomalies.follow(stopped.clone()));
    }
    api_state.watch = Some(watching);
    if let Some(forwarder) = forwarder_of(&config, &stores, &secrets, events.clone()).await? {
        tokio::spawn(Arc::clone(&forwarder).follow(stopped.clone()));
        api_state.forwarder = Some(forwarder);
    }
    // Instances may run already, started before this server was.
    match secrets.mask_what_runs().await {
        Ok(hidden) => tracing::debug!(hidden, "the secrets given are hidden in the logs"),
        Err(error) => tracing::warn!(%error, "the secrets given are not hidden in the logs yet"),
    }
    api_state.secrets = Some(secrets.clone());
    if let Some(networks) = networks {
        let networks = machines::with_vpn(&config, networks, &secrets).await?;
        tokio::spawn(networks.clone().run(stopped.clone()));
        api_state.networks = Some(networks);
    }
    // The buckets, and what answers S3.
    let buckets = objects::objects(&config, &stores, &secrets);
    api_state.buckets = buckets
        .clone()
        .map(|objects| hostrix_api::buckets::Buckets {
            objects,
            url: config.objects.url(),
        });
    // Where the builds and the plugins are limited.
    let cgroups = cgroups();
    // The external plugins. Without what isolates them none runs, and
    // hostrixd does all the rest.
    let plugins = plugins::open(&config, cgroups.clone(), stores.clone()).await?;
    api_state.plugins = Some(Arc::clone(&plugins));
    let following_plugins = tokio::spawn(Arc::clone(&plugins).follow(stopped.clone()));
    // What the configuration says, without what was chosen from the dashboard.
    let file = HostrixConfig::load(config_file.as_deref())?;
    // The persistent volumes: folders of the server, given to the user of
    // the containers (10001).
    let storage = storage_of(&config);
    // The logs of the applications, collected from their instances.
    let logs = hostrix_logs::LogStore::new(config.paths.logs().join("apps")).masking(masks);
    api_state.logs = Some(logs.clone());
    // They go elsewhere too, when someone says where.
    let elsewhere = Arc::new(hostrix_logs::elsewhere::Elsewhere::open(
        logs.clone(),
        &config.paths.secrets(),
        Arc::new(LogNames(stores.clone())),
        Arc::new(hostrix_logs::elsewhere::Http::new()?),
    )?);
    api_state.elsewhere = Some(Arc::clone(&elsewhere));
    let sending_logs = tokio::spawn(elsewhere.run(stopped.clone()));
    api_state.storage = Some(storage.clone());
    // The domains: verified by the DNS of the system, sub-domains under
    // the base domain.
    let addresses = config
        .domains
        .server_addresses
        .iter()
        .filter_map(|a| a.parse().ok())
        .collect();
    let domains = hostrix_domains::Domains::new(
        stores.clone(),
        Arc::new(hostrix_domains::SystemResolver),
        addresses,
        config.domains.base.as_deref(),
    )?
    .with_home(config.home())
    .with_home(file.home())
    .with_home(config.objects_home());
    let base = config.domains.base.as_deref();
    address::under_a_new_domain(&config.paths.data_dir, base, &domains).await?;
    api_state.domains = Some(domains);
    // Certificates from Let's Encrypt, once an address is given for it; or
    // from the authority of the server (`certificates = "local"`).
    let ssl = config.paths.data_dir.join("ssl");
    let local = config.proxy.certificates == "local";
    let certificates = if local || config.proxy.acme_email.is_some() {
        let context = without_plugins(&config);
        let issuer = CERTIFICATES.build(&config.proxy.certificates, &config.proxy, &context)?;
        if local {
            tracing::info!(
                root = %ssl.join("local-authority.pem").display(),
                "certificates from the local authority: trust its root"
            );
        }
        let store = hostrix_ssl::CertificateStore::new(ssl.join("certificates"));
        Some(hostrix_ssl::Certificates::new(store, issuer))
    } else {
        None
    };
    // The reverse proxy in front of the applications, on the HTTP port,
    // and on the HTTPS port once there are certificates.
    let mut proxy = hostrix_proxy::HttpProxy::with_limits(hostrix_proxy_ha::limits(&config.proxy));
    // Every request it forwards is in a trace; the spans recorded are
    // kept in memory, the newest, and sent to a collector when one is said.
    let traces = hostrix_traces::Traces::new(config.tracing.keep);
    proxy = proxy.with_spans(Arc::new(traces.clone()));
    proxy.set_tracing(hostrix_proxy::Tracing {
        sample_percent: config.tracing.sample_percent,
        continue_incoming: config.tracing.continue_incoming,
    });
    let grace = std::time::Duration::from_secs(10);
    let mut proxying = Vec::new();
    // Without certificates at all, none is known: no route forces HTTPS.
    proxy = proxy.with_certificates(
        certificates
            .as_ref()
            .map(|c| c.resolver().clone())
            .unwrap_or_default(),
    );
    if let Some(certificates) = &certificates {
        proxy = proxy.with_challenges(certificates.challenges().clone());
        match certificates.load_all() {
            Ok(count) => tracing::info!(count, "certificates loaded"),
            Err(error) => tracing::warn!(%error, "certificates not loaded"),
        }
    }
    // Until the recovery is over, below.
    proxy.starting();
    match listener_for(config.proxy.http_port, &mut inherited).await {
        Ok(listener) => {
            tracing::info!(port = config.proxy.http_port, "reverse proxy listening");
            proxying.push(tokio::spawn(proxy.clone().serve(
                listener,
                stopped.clone(),
                grace,
            )));
        }
        Err(error) => tracing::warn!(
            port = config.proxy.http_port,
            %error,
            "the reverse proxy cannot listen: the applications answer on their local ports only"
        ),
    }
    if let Some(certificates) = &certificates {
        match (
            listener_for(config.proxy.https_port, &mut inherited).await,
            certificates.resolver().server_config(),
        ) {
            (Ok(listener), Ok(tls)) => {
                tracing::info!(port = config.proxy.https_port, "HTTPS listening");
                proxying.push(tokio::spawn(proxy.clone().serve_tls(
                    listener,
                    tls,
                    stopped.clone(),
                    grace,
                )));
            }
            (Err(error), _) => {
                tracing::warn!(port = config.proxy.https_port, %error, "HTTPS cannot listen");
            }
            (_, Err(error)) => tracing::warn!(%error, "HTTPS cannot be set up"),
        }
    }
    api_state.home = config.home();
    if config.cluster.is_on() {
        let fence = leader.as_ref().map_or(0, |leader| leader.leading().fence());
        api_state.nodes = Some(
            start_cluster(
                &config,
                &proxy,
                fence,
                &stores,
                &clock,
                &events,
                stopped.clone(),
            )
            .await?,
        );
    }
    if let Some(enrollment) = &config.region.enrollment {
        api_state.uplink = Some(start_uplink(
            &config,
            enrollment,
            &stores,
            &clock,
            &events,
            api_state.nodes.clone(),
            stopped.clone(),
        )?);
    }
    // The nodes that answer the visitors near them.
    let edges = api_state
        .nodes
        .as_ref()
        .map(|registry| edges(registry, &proxy, certificates.as_ref(), &stopped));
    api_state.edges = edges.clone();
    api_state.proxy = Some(hostrix_api::edge::Front(match &edges {
        Some(edges) => Arc::new(edges.clone()),
        None => Arc::new(proxy.clone()),
    }));
    // Pushes marked to deploy become running applications.
    let (mut deployer, node) = deployer(
        &config,
        &stores,
        repositories.clone(),
        &events,
        Arc::clone(&clock),
        Parts {
            secrets: secrets.clone(),
            proxy: proxy.clone(),
            storage: storage.clone(),
            cgroups,
            nodes: api_state
                .nodes
                .clone()
                .map(|nodes| (nodes, stopped.clone())),
            edges: edges.clone(),
            compliance: Some(compliance),
        },
    )?;
    // The backups of the whole server, when a destination is configured.
    let mut server_backups = None;
    let mut backed_up: Option<Arc<dyn hostrix_monitor::BackupSource>> = None;
    let mut app_backups: Option<hostrix_backup::AppBackups> = None;
    let mut audit_copy = hostrix_backup::AuditCopy::new(
        audit_archive.clone(),
        stores.clone(),
        events.clone(),
        Arc::clone(&clock),
    );
    let freezer: Arc<dyn hostrix_snapshot::Freezer> = match &deployer.engine {
        Some(engine) => Arc::new(hostrix_snapshot::ContainerFreezer::new(Arc::clone(engine))),
        None => Arc::new(hostrix_snapshot::NoFreezer),
    };
    let snapshots = hostrix_snapshot::Snapshots::new(
        config.paths.data_dir.join("snapshots"),
        storage.clone(),
        Arc::clone(&freezer),
    );
    let mut before_update = BeforeUpdate::Snapshot(snapshots.clone(), Arc::clone(&database));
    if config.backups.is_configured() {
        let every = std::time::Duration::from_secs(u64::from(config.backups.every_hours) * 3600);
        let backups = backups(
            &config,
            config_file.as_deref(),
            storage.clone(),
            freezer,
            &events,
            &clock,
        )?
        .with_every(every);
        backed_up = Some(Arc::new(backups.clone()));
        server_backups = Some((backups.clone(), Arc::clone(&database)));
        // The applications that have a policy of their own.
        let own = hostrix_backup::AppBackups::new(
            &backups,
            backup_destinations(&config)?,
            stores.clone(),
        )
        .with_restarter(Arc::new(StartAgain(deployer.clone())))
        .with_checks(
            std::time::Duration::from_secs(u64::from(config.backups.check_every_hours) * 3600),
            match deployer.room.clone() {
                Some(room) => Arc::new(move || room.free_disk_mib().map(|mib| mib << 20)),
                None => Arc::new(|| None),
            },
        )
        .with_objectives(hostrix_backup::Objectives {
            rpo_hours: config.backups.rpo_hours,
            rto_minutes: config.backups.rto_minutes,
        });
        own.clear_scratch();
        tokio::spawn(own.clone().follow(stopped.clone()));
        tokio::spawn(own.clone().follow_checks(stopped.clone()));
        api_state.backups = Some(own.clone());
        app_backups = Some(own);
        // The copy of the audit log goes where the backups go.
        audit_copy = audit_copy.sent_with(backups.clone());
        // A change of runtime is preceded by a backup.
        let first = Arc::new(BackupFirst {
            backups: backups.clone(),
            database: Arc::clone(&database),
        });
        deployer.safeguard = Some(first.clone());
        // So is an update of HOSTRIX itself.
        before_update = BeforeUpdate::Backup(first);
        tokio::spawn(backups.run_every(Arc::clone(&database), every, stopped.clone()));
    }
    let audit_copy = Arc::new(audit_copy);
    tokio::spawn(Arc::clone(&audit_copy).run(AUDIT_COPY_EVERY, stopped.clone()));
    // Volumes over their quota are said; those of a deleted application go.
    // What the server and its applications use, and the requests the
    // proxy counted for each application, every 15 seconds; added up
    // hour by hour in the database, kept `[metrics] keep_days`.
    let metrics = hostrix_metrics::SystemProbe::new().map(|probe| {
        Arc::new(
            hostrix_metrics::Metrics::new(
                Box::new(probe),
                node.instances().clone(),
                deployer.engine.clone(),
                Some(storage.clone()),
                config.paths.data_dir.clone(),
            )
            .with_proxy(Arc::new(proxy.clone()))
            .with_history(stores.clone(), config.metrics.keep_days),
        )
    });
    let measuring = match &metrics {
        Some(metrics) => Some(tokio::spawn(Arc::clone(metrics).run(stopped.clone()))),
        None => {
            tracing::warn!("the system cannot be read: no metrics");
            None
        }
    };
    if let Some(metrics) = &metrics {
        api_state.meter.measuring(metrics.clone());
    }
    api_state.metrics = metrics.clone();
    api_state.traces = Some(traces.clone());
    // The spans go to the OpenTelemetry collector, when one is said.
    let exporting = if config.tracing.otlp_endpoint.trim().is_empty() {
        None
    } else {
        let collector = hostrix_traces::HttpCollector::new(&config.tracing.otlp_endpoint)?;
        tracing::info!(to = collector.url(), "traces exported");
        let exporter = hostrix_traces::Exporter::new(
            traces.clone(),
            Arc::new(collector),
            &config.alerts.server_name,
        );
        // The spans say the names of the applications, as they are now.
        let (naming, stores) = (exporter.clone(), stores.clone());
        let mut stop = stopped.clone();
        tokio::spawn(async move {
            loop {
                for app in stores.apps().list().await.unwrap_or_default() {
                    naming.name(app.id, &app.name);
                }
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                    _ = stop.wait_for(|s| *s) => return,
                }
            }
        });
        Some(tokio::spawn(exporter.run(
            std::time::Duration::from_secs(config.tracing.export_every_secs),
            stopped.clone(),
        )))
    };
    api_state.canaries = deployer.canaries.clone();
    api_state.network = deployer.network.clone();
    if let Some(network) = &deployer.network {
        keep_apps_apart(&config, &stores, network).await?;
    }
    // The databases, brought to the applications by that network.
    let databases = databases::databases(
        &config,
        &stores,
        &secrets,
        deployer.network.clone(),
        api_state.nodes.as_ref(),
        events.clone(),
        Arc::clone(&clock),
    )?;
    if let Some(databases) = databases.clone() {
        tokio::spawn(databases.run(stopped.clone()));
    }
    api_state.databases = databases;
    // What is installed from the catalogue.
    let marketplace = marketplace::open(
        &config,
        &deployer,
        snapshots,
        secrets.clone(),
        api_state.databases.clone(),
        api_state.domains.clone(),
        events.clone(),
    )?;
    tokio::spawn(marketplace.clone().run(stopped.clone()));
    api_state.marketplace = Some(marketplace);
    // What is called of the applications without a visitor.
    let executions = hostrix_executions::Executions::new(
        stores.clone(),
        events.clone(),
        Arc::new(Calls {
            http: hostrix_executions::Http::new(CallPlaces {
                network: deployer.network.clone(),
                vault: secrets.clone(),
            })?,
            deployer: deployer.clone(),
            logs: logs.clone(),
            running: std::sync::Mutex::default(),
        }),
    );
    api_state.executions = Some(executions.clone());
    tokio::spawn(executions.run(Arc::clone(&events), stopped.clone()));
    // Those nobody uses sleep, when they ask for it; a request wakes them.
    deployer.activity.woken_by(Arc::new(deployer.clone()));
    tokio::spawn(
        deployer
            .clone()
            .put_to_sleep(std::time::Duration::from_secs(15), stopped.clone()),
    );
    // The copies elsewhere of the disks, the buckets and the databases.
    let copies = copies::copies(
        &config,
        api_state.compute.as_ref(),
        buckets.as_ref(),
        api_state.databases.as_ref(),
        |place| destination(&config, place),
        events.clone(),
        Arc::clone(&clock),
    )?;
    if let Some(copies) = copies.clone() {
        tracing::info!(to = ?copies.places(), "the disks, the buckets and the databases are copied there");
        tokio::spawn(copies.run(stopped.clone()));
    }
    if let Some(copies) = &copies {
        api_state.meter.keeping(Arc::new(copies.clone()));
    }
    if let Some(databases) = &api_state.databases {
        api_state.meter.keeping(Arc::new(databases.clone()));
    }
    if let Some(buckets) = &buckets {
        api_state.meter.carrying(Arc::new(buckets.clone()));
    }
    api_state.copies = copies.clone();
    // Automatic scaling, as the policies say, on what the metrics measure.
    if let Some(metrics) = &metrics
        && config.autoscaling.enabled
    {
        let autoscaler = hostrix_deploy::autoscale::Autoscaler::new(
            deployer.clone(),
            Arc::new(Measured(Arc::clone(metrics))),
            hostrix_deploy::autoscale::Limits {
                max_instances: usize::try_from(config.autoscaling.max_instances).unwrap_or(32),
                memory_reserve_mib: config.autoscaling.memory_reserve_mib,
            },
        );
        tokio::spawn(autoscaler.run(
            std::time::Duration::from_secs(u64::from(config.autoscaling.every_secs)),
            stopped.clone(),
        ));
    }
    // The state of the whole server, checked every minute: alerts when it
    // gets worse, and when it is fine again.
    let mut monitor = hostrix_monitor::Monitor::new(
        stores.clone(),
        node.instances().clone(),
        events.clone(),
        Arc::clone(&clock),
    );
    monitor = monitor.with_activity(deployer.activity.clone());
    if let Some(supervisor) = node.supervisor() {
        monitor = monitor.with_supervisor(supervisor.clone());
    }
    if let Some(backups) = backed_up {
        monitor = monitor.with_backups(backups);
    }
    if let Some(own) = &app_backups {
        monitor = monitor.with_app_backups(own.clone());
    }
    if let Some(metrics) = &metrics {
        monitor = monitor.with_metrics(Arc::clone(metrics));
    }
    monitor = monitor.with_plugins(Arc::new(plugins::Watched::new(
        Arc::clone(&plugins),
        &config,
    )));
    monitor = monitor.with_copies(kept_in(&config));
    // The alerts people added: a measure that stays at a level for a while.
    monitor = monitor.with_rules(
        config
            .alerts
            .thresholds
            .iter()
            .map(|t| {
                hostrix_monitor::rules::Rule::new(
                    &t.name,
                    &t.on,
                    &t.metric,
                    t.above,
                    t.for_minutes,
                    &t.severity,
                )
            })
            .collect::<Result<_, _>>()?,
    );
    monitor = monitor
        .with_proxy(
            Arc::new(proxy.clone()),
            config.proxy.http_port,
            certificates.is_some().then_some(config.proxy.https_port),
        )
        .with_integrity(hostrix_monitor::Integrity {
            database: Arc::clone(&database),
            stores: stores.clone(),
            artifacts: deployer.artifacts.clone(),
            audit_copy: Some(audit_archive.clone()),
        });
    let monitor = Arc::new(monitor);
    api_state.monitor = Some(Arc::clone(&monitor));
    // Who is told what happens.
    let alerter = Arc::new(alerter(&config, Arc::clone(&plugins))?.with_stores(stores.clone()));
    api_state.channels = Some(Arc::new(told::Told::read(
        config.clone(),
        Arc::clone(&alerter),
    )?));
    Arc::clone(&alerter).follow(&events, stopped.clone());
    api_state.alerts = Some(alerter);
    let certifier = certificates.clone().map(|certificates| certify::Certifier {
        certificates,
        stores: stores.clone(),
        proxy: proxy.clone(),
        events: events.clone(),
        clock: Arc::clone(&clock),
    });
    // What the monitor finds is repaired, within the policies.
    let restarting = Arc::new(tokio::sync::Notify::new());
    let healer = hostrix_healing::Healer::new(
        stores.clone(),
        hostrix_healing::Policies::from(&config),
        Arc::new(repair::Repairs {
            deployer: deployer.clone(),
            certifier: certifier.clone(),
            repositories: repositories.clone(),
            app_backups,
            restore: repair::RestoreRequest {
                marker: restore_marker(&config),
                snapshots: config.database_backup_dir(),
                stop: Arc::clone(&restarting),
            },
        }),
        events.clone(),
    );
    let cut = healer.resume().await?;
    if cut > 0 {
        tracing::warn!(cut, "repairs were cut short by the restart");
    }
    api_state.healer = Some(Arc::clone(&healer));
    tokio::spawn(healer.follow(monitor.reports(), stopped.clone()));
    // What could be better is recommended; a person decides.
    let advisor = Arc::new(hostrix_healing::Advisor {
        stores: stores.clone(),
        metrics: metrics.clone(),
        instances: Some(node.instances().clone()),
        nodes: api_state.nodes.clone(),
        costs: Arc::new(hostrix_billing::books::Books::new(
            stores.clone(),
            events.clone(),
        )),
        events: events.clone(),
        valid: chrono::Duration::days(i64::from(config.healing.advice_days)),
        deciding: tokio::sync::Mutex::default(),
    });
    api_state.advisor = Some(Arc::clone(&advisor));
    // The databases and the buckets, turned on from the dashboard. systemd
    // starts hostrixd again; without it, a person does.
    let again = Arc::new(tokio::sync::Notify::new());
    api_state.services = Some(Arc::new(services::Decided {
        config: config.clone(),
        file: file.clone(),
        certificates: certificates.clone(),
        sent: destination::Sent {
            by: server_backups,
            running: Arc::default(),
        },
        vars: hostrix_config::variables(config_file.as_deref())?,
        again: started_by_systemd().then(|| Arc::clone(&again)),
        probe: std::sync::Mutex::new(hostrix_metrics::SystemProbe::new()),
        docker: || {
            let docker = hostrix_container::DockerEngine::connect(hostrix_container::DOCKER_SOCKET);
            Some(Arc::new(docker.ok()?) as Arc<dyn hostrix_container::ContainerEngine>)
        },
    }));
    api_state.first_account = Some(Arc::new(first_account(&config)));
    tokio::spawn(advising(advisor, config.healing.advice, stopped.clone()));
    if config.deployments.look_every_secs > 0 {
        let every = std::time::Duration::from_secs(config.deployments.look_every_secs.into());
        tokio::spawn(looking(
            deployer.clone(),
            events.clone(),
            every,
            stopped.clone(),
        ));
    }
    // And what went wrong is kept, with what was measured and said then.
    let recorder = hostrix_healing::Recorder {
        stores: stores.clone(),
        instances: node.instances().clone(),
        metrics: metrics.clone(),
        logs: Some(logs.clone()),
        node: deployer.node.node().name,
        events: events.clone(),
    };
    tokio::spawn(recorder.follow(monitor.reports(), Arc::clone(&events), stopped.clone()));
    tokio::spawn(monitor.run(std::time::Duration::from_secs(60), stopped.clone()));
    // Those hostrixd runs itself, and those that are services of their own.
    for folder in [
        config.paths.logs().join("instances"),
        PathBuf::from(hostrix_native::systemd::APPS_LOGS),
    ] {
        tokio::spawn(
            hostrix_logs::Collector::new(folder, node.instances().clone(), logs.clone())
                .run(COLLECTED_EVERY, stopped.clone()),
        );
    }
    tokio::spawn(watch_storage(
        stores.clone(),
        storage.clone(),
        logs.clone(),
        metrics,
        traces.clone(),
        Arc::clone(&events),
        stopped.clone(),
    ));
    // Crashed instances start again, crash loops are left alone.
    let supervising = node
        .supervisor()
        .cloned()
        .map(|supervisor| tokio::spawn(supervisor.run(stopped.clone())));
    // The domains of the applications that go live get their certificates;
    // they are renewed every day. Listening before the recovery: what it
    // starts again on a new server gets its certificates too.
    let certifying = certifier.map(|certifier| {
        certifier.run(
            &events,
            std::time::Duration::from_secs(24 * 3600),
            stopped.clone(),
        )
    });
    // What ran before the restart runs again; the API answers meanwhile.
    let recovering = deployer.clone();
    let answering = proxy.clone();
    tokio::spawn(async move {
        match hostrix_recovery::recover(&recovering).await {
            Ok(report) => tracing::info!(
                restored = report.restored.len(),
                failed = report.failed.len(),
                interrupted = report.interrupted_deployments + report.interrupted_builds,
                orphans = report.orphans_removed,
                "recovery done"
            ),
            Err(error) => tracing::error!(%error, "the recovery failed"),
        }
        answering.started();
        // The routes are what they were: the edges kept theirs until now.
        if let Some(edges) = edges {
            edges.ready();
        }
    });
    // SIGHUP: the configuration of the proxy is read again and applied
    // without closing a connection, the certificates and routes with it.
    #[cfg(unix)]
    {
        let mut reloader = hostrix_proxy_ha::Reloader::new(
            config_file.as_deref(),
            config.proxy.clone(),
            proxy.clone(),
            certificates.clone(),
        );
        let deployer = deployer.clone();
        let stores = stores.clone();
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
            Ok(mut hangups) => {
                tokio::spawn(async move {
                    while hangups.recv().await.is_some() {
                        match reloader.reload() {
                            Ok(reloaded) => tracing::info!(
                                certificates = reloaded.certificates,
                                restart_needed = reloaded.needs_restart.join(", "),
                                "configuration reloaded"
                            ),
                            Err(error) => {
                                tracing::error!(%error, "configuration not reloaded: the running one stays");
                                continue;
                            }
                        }
                        for app in stores.apps().list().await.unwrap_or_default() {
                            if let Err(error) = deployer.reroute(app.id).await {
                                tracing::warn!(app = %app.name, %error, "routes not reloaded");
                            }
                        }
                    }
                });
            }
            Err(error) => tracing::warn!(%error, "SIGHUP not listened to"),
        }
    }
    #[cfg(not(unix))]
    let _ = &config_file;
    if config.deployments.previews {
        // The previews nothing was pushed to for their time go.
        let deployer = deployer.clone();
        let mut stop = stopped.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(600));
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = stop.wait_for(|s| *s) => break,
                }
                match deployer.expire_previews().await {
                    Ok(0) => {}
                    Ok(closed) => tracing::info!(closed, "expired previews deleted"),
                    Err(error) => tracing::warn!(%error, "the previews were not checked"),
                }
            }
        });
    }
    {
        // What blue-green kept ready past its time stops.
        let deployer = deployer.clone();
        let mut stop = stopped.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = stop.wait_for(|s| *s) => break,
                }
                let stopped = deployer.expire_standby().await;
                if stopped > 0 {
                    tracing::info!(stopped, "the release kept ready is no longer needed");
                }
            }
        });
    }
    {
        // What is used is counted.
        let (meter, books) = (
            api_state.meter.clone(),
            hostrix_billing::books::Books::new(api_state.stores.clone(), api_state.events.clone()),
        );
        let mut stop = stopped.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let stopping = tokio::select! {
                    _ = tick.tick() => false,
                    _ = stop.wait_for(|s| *s) => true,
                };
                if let Err(error) = meter.measure(stopping).await {
                    tracing::warn!(%error, "what is used was not counted: the next time will");
                }
                if stopping {
                    break;
                }
                if let Err(error) = books.look().await {
                    tracing::warn!(%error, "the budgets were not looked at: the next time will");
                }
            }
        });
    }
    let registries = registries::accounts(&deployer);
    let sent = deployer.sent.clone();
    tokio::spawn(deployer.follow(&events));
    // What hostrix-agent asks before it replaces hostrixd.
    let mut rollout = hostrix_nodes::rollout::Rollout::new(
        hostrix_update::releases(&config.updates.url)?,
        hostrix_update::Keys::parse(&config.updates.public_keys)?,
        hostrix_core::version(),
        Arc::new(before_update),
        Arc::clone(&clock),
    );
    if let Some(registry) = &api_state.nodes {
        rollout = rollout.with_nodes(
            registry.clone(),
            std::time::Duration::from_secs(config.updates.node_timeout_secs),
        );
    }
    api_state.updates = Some(hostrix_api::updates::Updates::open(
        rollout,
        &config.paths.data_dir.join(hostrix_update::AGENT_TOKEN),
    )?);
    api_state.github = Some(github);
    api_state.repositories = Some(hostrix_api::repositories::Repositories {
        cache: repositories.clone(),
        url_of: {
            let github = config.github.clone();
            Arc::new(move |repository: &str| github.clone_url(repository))
        },
        github: config.github.url.clone(),
        readers,
    });
    api_state.registries = registries;
    api_state.sent = Some(sent);
    api_state.github_link = github_link.map(Arc::new);
    if let Some(link) = api_state.github_link.clone() {
        let (data, clock) = (config.paths.data_dir.clone(), Arc::clone(&clock));
        let events = events.clone();
        tokio::spawn(async move {
            if let Some(message) = address::pushes_follow(&data, &link).await {
                let severity = Severity::Warning;
                let alert = EventKind::Alert { severity, message };
                events.publish(Event::new(clock.as_ref(), None, alert));
            }
        });
    }
    if config.github.is_configured() {
        api_state.webhook_secret = config.github.webhook_secret.clone();
    }
    // The dashboard, the API and the webhooks at the address of HOSTRIX.
    let at_home = match (config.home(), &certificates) {
        (Some(host), Some(certificates)) => Some((host, home::proof()?, certificates.clone())),
        _ => None,
    };
    api_state.proxy_proof = at_home.as_ref().map(|(_, proof, _)| proof.clone());
    // Another name was chosen since: who has the one of the configuration, or
    // the name no longer being theirs, still comes in there.
    let also = file
        .home()
        .filter(|host| Some(host) != config.home().as_ref());
    api_state.also_at = also.iter().map(|host| format!("https://{host}")).collect();
    // Who comes in to the applications that ask it.
    if let Some(url) = &api_state.public_url {
        let issuer = hostrix_api::keys::issuer(&secrets, url, clock.clone()).await?;
        api_state.issuer = Some(Arc::new(issuer));
    }
    // And each person, on their own devices, of what they may see.
    api_state.push = push(&config, &secrets).await?;
    if let Some(push) = api_state.push.clone() {
        hostrix_api::push::follow(api_state.clone(), push, stopped.clone());
    }
    proxy.set_gate(Arc::new(hostrix_api::doors::Door::new(api_state.clone())));
    let server = hostrix_api::bind(hostrix_api::app(api_state), config.api.listen).await?;
    let api_addr = server.local_addr();
    if let Some((host, proof, certificates)) = at_home {
        for host in std::iter::once(host).chain(also) {
            proxy.publish_home(&host, home::reached_at(api_addr), proof.expose())?;
            tracing::info!(%host, "HOSTRIX itself is published there, in HTTPS");
            tokio::spawn(home::keep_certificate(
                certificates.clone(),
                host,
                events.clone(),
                Arc::clone(&clock),
                stopped.clone(),
            ));
        }
    }
    let api = tokio::spawn(server.with_graceful_shutdown(async move {
        let _ = api_stopped.wait_for(|stopped| *stopped).await;
    }));
    let giving_objects = match buckets {
        Some(buckets) => {
            let app = hostrix_objects::s3::app(buckets.clone());
            let server = app.bind(config.objects.listen).await.map_err(|e| {
                let listen = config.objects.listen;
                HostrixError::from(e)
                    .context(format!("opening the port of the buckets on {listen}"))
            })?;
            if let (Some(host), Some(certificates)) = (config.objects_home(), &certificates) {
                proxy.publish_objects(&host, home::reached_at(server.local_addr()));
                tracing::info!(%host, "the buckets are published there, in HTTPS");
                tokio::spawn(home::keep_certificate(
                    certificates.clone(),
                    host,
                    events.clone(),
                    Arc::clone(&clock),
                    stopped.clone(),
                ));
            }
            tokio::spawn(objects::look_after(
                buckets,
                copies,
                config.objects.check_days,
                events.clone(),
                Arc::clone(&clock),
                stopped.clone(),
            ));
            let mut stopped = stopped.clone();
            Some(tokio::spawn(server.with_graceful_shutdown(async move {
                let _ = stopped.wait_for(|stopped| *stopped).await;
            })))
        }
        None => None,
    };

    events.publish(Event::new(
        clock.as_ref(),
        None,
        EventKind::Alert {
            severity: Severity::Info,
            message: format!("hostrixd {} started", hostrix_core::version()),
        },
    ));
    // Listening for the signals before saying so: a stop asked as soon as
    // hostrixd is ready is a clean one.
    let shutdown = match early {
        Some(early) => early,
        None => Shutdown::listen()?,
    };
    tracing::info!(
        version = hostrix_core::version(),
        data_dir = %paths.data_dir.display(),
        api = %api_addr,
        database = %paths.database().display(),
        migrations = ?migrated,
        resumed_tasks = resumed,
        "hostrixd is ready"
    );
    hostrix_config::Chosen::works(&paths.data_dir)?;

    let (signal, restoring) = tokio::select! {
        signal = shutdown.asked() => (signal?, false),
        () = restarting.notified() => ("restore of the database", true),
        () = again.notified() => (AGAIN, false),
    };
    tracing::info!(signal, "stopping: the running tasks finish first");
    stop.send_replace(true);
    let stopping = stopping::Stopping::within(stopping::TIME);
    if let Some(Err(error)) = stopping.end("the API", api).await {
        tracing::error!(%error, "the API stopped on an error");
    }
    if let Some(giving) = giving_objects
        && let Some(Err(error)) = stopping.end("the buckets", giving).await
    {
        tracing::error!(%error, "the buckets stopped on an error");
    }
    // The ones not ended are taken up again at the next start.
    stopping.done("the tasks", tasks.shutdown()).await;
    stopping.end("the schedules", scheduling).await;
    if let Some(looking_after) = looking_after {
        stopping.end("the machines", looking_after).await;
    }
    if let Some(supervising) = supervising {
        stopping.end("the applications", supervising).await;
    }
    for proxying in proxying {
        stopping.end("the proxy", proxying).await;
    }
    if let Some(certifying) = certifying {
        stopping.end("the certificates", certifying).await;
    }
    // The hours of use measured since the last writing are written.
    if let Some(measuring) = measuring {
        stopping.end("the measures", measuring).await;
    }
    // The spans not sent yet are sent.
    if let Some(exporting) = exporting {
        stopping.end("the traces", exporting).await;
    }
    // How far the logs went elsewhere is kept.
    stopping.end("the logs sent elsewhere", sending_logs).await;
    // What the plugins did today is written before the last entry.
    stopping.end("the plugins", following_plugins).await;
    stores
        .audit()
        .record(
            NewEntry::new(Actor::System("hostrixd".into()), "system.stop")
                .details(serde_json::json!({ "signal": signal })),
        )
        .await?;
    write_audit_head(&config, &stores.audit().head().await?)?;
    // The last entries reach the copy before the server is gone.
    match tokio::time::timeout(AUDIT_COPY_AT_STOP, audit_copy.sync()).await {
        Ok(Ok(copied)) => {
            tracing::info!(
                entries = copied.head.seq,
                sent = copied.sent,
                "audit log copied"
            );
        }
        Ok(Err(e)) => tracing::error!(error = %e, "the audit log was not copied"),
        Err(_) => tracing::warn!("the copy of the audit log was not sent in time"),
    }
    // Not when it is damaged: it would replace the snapshot to put back.
    if database.backup_report().target.is_some() && !restoring {
        match database.backup_now().await {
            Ok(()) => tracing::info!("database backed up"),
            Err(e) => tracing::error!(error = %e, "the last backup failed"),
        }
    }
    if let Some(leader) = leader {
        leader.retire().await?;
    }
    database.close()?;
    if restoring {
        // An error for systemd, which starts hostrixd again.
        return Err(HostrixError::Unavailable(
            "stopped to put the database back from its snapshot, at the next start".into(),
        ));
    }
    if signal == AGAIN {
        return Err(HostrixError::Unavailable(
            "stopped to start again with the services chosen from the dashboard".into(),
        ));
    }
    tracing::info!("hostrixd stopped");
    Ok(())
}

/// The signals that stop hostrixd, listened for from the moment it is made:
/// made before hostrixd says it is ready, so that a stop asked right then is
/// a clean one.
struct Shutdown {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}

impl Shutdown {
    fn listen() -> HostrixResult<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Shutdown {
                term: signal(SignalKind::terminate()).context("listening for SIGTERM")?,
                interrupt: signal(SignalKind::interrupt()).context("listening for Ctrl-C")?,
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Shutdown {})
        }
    }

    /// Waits for SIGTERM (systemd) or Ctrl-C, and says which.
    async fn asked(mut self) -> HostrixResult<&'static str> {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.term.recv() => Ok("SIGTERM"),
                _ = self.interrupt.recv() => Ok("SIGINT"),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = &mut self;
            tokio::signal::ctrl_c()
                .await
                .map(|()| "Ctrl-C")
                .context("listening for Ctrl-C")
        }
    }
}

/// The nodes of the cluster: their registry, where they connect (mutual
/// TLS), and the lost ones found every ten seconds.
async fn start_cluster(
    config: &HostrixConfig,
    proxy: &hostrix_proxy::HttpProxy,
    fence: u64,
    stores: &Stores,
    clock: &SharedClock,
    events: &Arc<EventBus>,
    mut stop: watch::Receiver<bool>,
) -> HostrixResult<hostrix_nodes::Registry> {
    let registry = hostrix_nodes::Registry::open(
        &config.paths.data_dir.join("cluster"),
        stores.clone(),
        Arc::clone(clock),
        Arc::clone(events) as Arc<dyn hostrix_contracts::events::EventSink>,
        std::time::Duration::from_secs(u64::from(config.cluster.heartbeat_timeout_secs)),
    )?
    .with_release_keys(hostrix_update::Keys::parse(&config.updates.public_keys)?)
    .with_fence(fence);
    // On the port of HTTPS, that is open already: they ask for a name that is
    // no domain.
    let taking = registry.clone();
    proxy.set_aside(
        hostrix_agent_protocol::tls::CONTROL_NAME,
        move |hello, address| taking.take(hello, address),
    );
    if let Some(listen) = config.cluster.listen {
        let listener = tokio::net::TcpListener::bind(listen).await?;
        tracing::info!(%listen, "the nodes of the cluster connect here (mutual TLS)");
        let accepting = registry.clone();
        tokio::spawn(async move { accepting.accept(listener).await });
    }
    let sweeping = registry.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.wait_for(|s| *s) => break,
            }
            if let Err(error) = sweeping.sweep().await {
                tracing::warn!(%error, "the nodes were not checked");
            }
        }
    });
    Ok(registry)
}

/// The edges among the nodes of `registry`: told what they answer for, with
/// its certificates; what they do not have is asked of `proxy`.
fn edges(
    registry: &hostrix_nodes::Registry,
    proxy: &hostrix_proxy::HttpProxy,
    certificates: Option<&hostrix_ssl::Certificates>,
    stopped: &watch::Receiver<bool>,
) -> hostrix_nodes::edges::Edges {
    let answering = proxy.clone();
    registry.answer_edges(move |stream| {
        tokio::spawn(answering.clone().serve_edge(stream));
    });
    let store = certificates.map(|c| c.store().clone());
    let certificate = move |domain: &str| {
        // Its own, or that of all the sub-domains of its parent.
        let parent = domain
            .split_once('.')
            .map(|(_, parent)| format!("*.{parent}"));
        let store = store.as_ref()?;
        let (of, issued) = std::iter::once(domain.to_owned())
            .chain(parent)
            .find_map(|of| Some((of.clone(), store.load(&of).ok().flatten()?.1)))?;
        Some(hostrix_contracts::edge::EdgeCertificate {
            domain: of,
            chain_pem: issued.chain_pem,
            key_pem: issued.key_pem,
        })
    };
    let edges = hostrix_nodes::edges::Edges::new(
        registry.clone(),
        Arc::new(proxy.clone()),
        Arc::new(certificate),
    );
    tokio::spawn(edges.clone().follow(stopped.clone()));
    edges
}

/// The link with the global Control Plane this server is in a region of:
/// what happens here is said there, once it is connected.
fn start_uplink(
    config: &HostrixConfig,
    enrollment: &Path,
    stores: &Stores,
    clock: &SharedClock,
    events: &Arc<EventBus>,
    nodes: Option<hostrix_nodes::Registry>,
    stop: watch::Receiver<bool>,
) -> HostrixResult<Arc<hostrix_nodes::uplink::Uplink>> {
    use hostrix_nodes::uplink::{ThisRegion, Uplink, UplinkOptions};
    let wrong = |e: &dyn std::fmt::Display| {
        HostrixError::Config(format!("region.enrollment: {}: {e}", enrollment.display()))
    };
    let text = std::fs::read_to_string(enrollment).map_err(|e| wrong(&e))?;
    let enrollment = serde_json::from_str(&text).map_err(|e| wrong(&e))?;
    let probe = hostrix_metrics::SystemProbe::new()
        .ok_or_else(|| HostrixError::Unavailable("the machine cannot be measured".into()))?;
    let work = ThisRegion {
        stores: stores.clone(),
        events: Arc::clone(events) as Arc<dyn hostrix_contracts::events::EventSink>,
        capacity: Arc::new(HostRoom {
            probe: std::sync::Mutex::new(probe),
            data: config.paths.data_dir.clone(),
        }),
        audit: config.region.audit,
    };
    let options = UplinkOptions {
        control: config.region.control.clone().unwrap_or_default(),
        orders: config.region.orders,
        heartbeat: std::time::Duration::from_secs(10),
        software: hostrix_core::version().to_owned(),
    };
    let uplink = Arc::new(Uplink::open(
        &config.paths.data_dir.join("region"),
        enrollment,
        options,
        Arc::new(work),
        Arc::clone(clock),
    )?);
    let said = hostrix_nodes::uplink::SAID;
    let filter = said
        .iter()
        .fold(hostrix_events::Filter::all(), |all, kind| all.kind(kind));
    let mut happening = events.every(filter);
    let queueing = Arc::clone(&uplink);
    tokio::spawn(async move {
        while let Some(event) = happening.next().await {
            // What a region of this server said is not said back to it.
            if !nodes
                .as_ref()
                .is_some_and(|n| n.told_for_a_region(event.id))
            {
                queueing.queue(&event);
            }
        }
    });
    let following = Arc::clone(&uplink);
    tokio::spawn(async move { following.follow(stop).await });
    Ok(uplink)
}

/// `--template NAME FOLDER` and `--template list`.
fn template_command(args: &[String]) -> ExitCode {
    match args {
        [list] if list == "list" => {
            for template in hostrix_templates::TEMPLATES {
                println!("{:<12} {}", template.name, template.title);
            }
            ExitCode::SUCCESS
        }
        [name, folder] => match hostrix_templates::write(name, Path::new(folder)) {
            Ok(written) => {
                for path in written {
                    println!("{}", Path::new(folder).join(path).display());
                }
                println!("Push it to a repository, then link the repository to an application.");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("hostrixd: {error}");
                ExitCode::from(1)
            }
        },
        _ => {
            eprintln!("hostrixd: --template NAME FOLDER, or --template list");
            ExitCode::from(2)
        }
    }
}

/// What the artifacts of each application keep, from `[deployments]`.
fn retention(deployments: &hostrix_config::Deployments) -> hostrix_artifacts::Retention {
    hostrix_artifacts::Retention {
        keep: usize::try_from(deployments.artifacts_kept).unwrap_or(5),
        max_age: (deployments.artifacts_max_age_days > 0).then(|| {
            std::time::Duration::from_secs(u64::from(deployments.artifacts_max_age_days) * 86_400)
        }),
        max_bytes: (deployments.artifacts_max_mib > 0)
            .then(|| deployments.artifacts_max_mib.saturating_mul(1024 * 1024)),
    }
}

#[cfg(test)]
mod tests {
    use hostrix_core::clock::ManualClock;
    use hostrix_database::models::Trigger;
    use hostrix_database::stores::NewApp;

    use super::*;

    #[test]
    fn systemd_starts_again_the_process_it_started_and_no_other() {
        let given = Some(std::ffi::OsStr::new("0123456789abcdef"));
        let own = std::process::id().to_string();
        assert!(by_systemd(given, Some(&own)));
        // An older systemd does not say which one.
        assert!(by_systemd(given, None));
        assert!(!by_systemd(given, Some("1")), "a child of a service");
        assert!(!by_systemd(None, None));
    }

    #[test]
    fn the_cache_policy_follows_the_configuration() {
        let config =
            HostrixConfig::from_toml_str("[repositories]\nkeep_unused_days = 2\nmax_cache_mib = 3")
                .unwrap();
        assert_eq!(
            cache_policy(&config),
            CachePolicy {
                keep_unused: std::time::Duration::from_secs(2 * 24 * 3600),
                max_bytes: 3 * 1024 * 1024,
            }
        );
    }

    #[tokio::test]
    async fn github_learns_the_repository_and_commit_of_a_deployment() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        options.sync = false;
        let db = Database::open(options).unwrap();
        hostrix_database::migrations::migrate(&db).await.unwrap();
        let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
        let shop = stores
            .apps()
            .create(NewApp::new("shop").repository("max/shop"))
            .await
            .unwrap();
        let local = stores.apps().create(NewApp::new("local")).await.unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let deploy = |app: AppId| {
            let stores = stores.clone();
            async move {
                let env = stores.environments().production(app).await.unwrap();
                stores
                    .deployments()
                    .create(env.id, commit, Trigger::Push, None)
                    .await
                    .unwrap()
            }
        };
        let source = DbDeployments {
            stores: stores.clone(),
            public_url: Some("https://hostrix.example.com/".into()),
        };
        // Nothing is told of a repository that was not given to it.
        let shown = deploy(shop.id).await;
        assert_eq!(source.target(shown.id).await.unwrap(), None);
        stores.apps().give_repository(&shop).await.unwrap();
        let target = source.target(shown.id).await.unwrap().unwrap();
        assert_eq!(target.repository, "max/shop");
        assert_eq!(target.commit, commit);
        assert_eq!(
            (target.app.as_str(), target.environment.as_str()),
            ("shop", "production")
        );
        assert_eq!(
            target.details_url.unwrap(),
            format!(
                "https://hostrix.example.com/apps/shop/deployments/{}",
                shown.id
            )
        );
        // An application without a repository is not shown on GitHub.
        let hidden = deploy(local.id).await;
        assert!(source.target(hidden.id).await.unwrap().is_none());
    }
}
