//! hostrix-agent — the Hostrix node agent.
//!
//! Runs on each managed node and reports to the central `hostrixd` daemon.
//! This is a scaffolded entry point; the agent loop is work in progress.

use clap::Parser;
use hostrix_core::HostrixResult;
use hostrix_runtime::status as runtime_status;

#[derive(Parser, Debug)]
#[command(name = "hostrix-agent", about = "Hostrix node agent", version)]
struct Cli {
    /// Node identifier reported to the daemon.
    #[arg(short, long, default_value = "local")]
    node: String,
    /// RUST_LOG-style log filter.
    #[arg(short, long, default_value = "info")]
    log: String,
}

#[tokio::main]
async fn main() -> HostrixResult<()> {
    let filter = tracing_subscriber::EnvFilter::try_from(Cli::parse().log.as_str())
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cli = Cli::parse();
    tracing::info!(
        agent = "starting",
        node = %cli.node,
        runtime = %runtime_status().unwrap_or("unknown"),
    );
    Ok(())
}
