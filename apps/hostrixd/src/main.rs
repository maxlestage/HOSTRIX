//! `hostrixd`, the HOSTRIX daemon: it reads its configuration, starts the event
//! bus, the task queue and the scheduler, then runs until SIGTERM or Ctrl-C and
//! stops cleanly, letting the running tasks finish.
//!
//! ```text
//! hostrixd                        # /etc/hostrix/hostrix.toml, if it exists
//! hostrixd --config hostrix.toml
//! hostrixd --check-config         # says what is wrong, exits with 2 if anything is
//! hostrixd --print-config         # the configuration in effect, secrets hidden
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use hostrix_config::{HostrixConfig, LogFormat};
use hostrix_core::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_events::EventBus;
use hostrix_scheduler::Scheduler;
use hostrix_tasks::{MemoryTaskStore, TaskQueue};
use tokio::sync::watch;

/// The default place of the configuration.
const DEFAULT_CONFIG: &str = "/etc/hostrix/hostrix.toml";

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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let path = cli.config.clone().or_else(|| {
        let default = PathBuf::from(DEFAULT_CONFIG);
        default.exists().then_some(default)
    });
    let config = match HostrixConfig::load(path.as_deref()) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("hostrixd: {e}");
            return ExitCode::from(2);
        }
    };
    if cli.check_config {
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
    match runtime.block_on(run(config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "hostrixd stopped on an error");
            ExitCode::FAILURE
        }
    }
}

fn init_logs(config: &HostrixConfig) {
    let filter = tracing_subscriber::EnvFilter::try_new(&config.log.level)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match config.log.format {
        LogFormat::Json => builder.json().init(),
        LogFormat::Text => builder.init(),
    }
}

async fn run(config: HostrixConfig) -> HostrixResult<()> {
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

    let mut db_options = DatabaseOptions::new(paths.database(), paths.database_key());
    db_options.encryption_key = config.database.encryption_key.clone();
    db_options.cache_mb = config.database.cache_mb;
    let database = Database::open(db_options)?;
    let migrated = hostrix_database::migrations::migrate(&database).await?;

    let clock: SharedClock = Arc::new(SystemClock);
    let stores = Stores::new(Arc::new(database), Arc::clone(&clock));
    // A broken audit log is reported loudly but does not stop the platform:
    // the applications keep running while the owner looks into it.
    match stores.audit().verify().await {
        Ok(v) => tracing::info!(entries = v.entries, head = %v.head.hash, "audit log intact"),
        Err(e) => tracing::error!(error = %e, "AUDIT LOG BROKEN: entries were changed or removed"),
    }
    stores
        .audit()
        .record(
            NewEntry::new(Actor::System("hostrixd".into()), "system.start")
                .details(serde_json::json!({ "version": hostrix_core::version() })),
        )
        .await?;
    let events = EventBus::new(1024, 10_000);
    // The tasks are kept in memory until the nuage store (phase 2).
    let tasks = TaskQueue::builder(Arc::new(MemoryTaskStore::default()), Arc::clone(&clock))
        .concurrency(usize::from(config.builds.max_parallel))
        .build();
    let resumed = tasks.start()?;
    let scheduler = Arc::new(Scheduler::new(Arc::clone(&clock)));
    let (stop, stopped) = watch::channel(false);
    let scheduling = tokio::spawn(Arc::clone(&scheduler).run(stopped));

    events.publish(Event::new(
        clock.as_ref(),
        None,
        EventKind::Alert {
            severity: Severity::Info,
            message: format!("hostrixd {} started", hostrix_core::version()),
        },
    ));
    tracing::info!(
        version = hostrix_core::version(),
        data_dir = %paths.data_dir.display(),
        api = %config.api.listen,
        database = %paths.database().display(),
        migrations = ?migrated,
        resumed_tasks = resumed,
        "hostrixd is ready"
    );

    let signal = shutdown_signal().await?;
    tracing::info!(signal, "stopping: the running tasks finish first");
    stop.send_replace(true);
    tasks.shutdown().await;
    let _ = scheduling.await;
    tracing::info!("hostrixd stopped");
    Ok(())
}

/// Waits for SIGTERM (systemd) or Ctrl-C, and says which.
async fn shutdown_signal() -> HostrixResult<&'static str> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
        tokio::select! {
            _ = term.recv() => Ok("SIGTERM"),
            r = tokio::signal::ctrl_c() => r.map(|()| "SIGINT").context("listening for Ctrl-C"),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .map(|()| "Ctrl-C")
            .context("listening for Ctrl-C")
    }
}
