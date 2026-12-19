//! hostrixd — the Hostrix management daemon.
//!
//! Wires together the API surface and the runtime lifecycle. This is a
//! scaffolded entry point; subsystem wiring is work in progress.

use clap::Parser;
use hostrix_api::status as api_status;
use hostrix_core::HostrixResult;
use hostrix_runtime::status as runtime_status;

#[derive(Parser, Debug)]
#[command(name = "hostrixd", about = "Hostrix management daemon", version)]
struct Cli {
    /// Address the daemon binds to.
    #[arg(short, long, default_value = "0.0.0.0:8080")]
    bind: String,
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
        hostrixd = "starting",
        bind = %cli.bind,
        api = %api_status().unwrap_or("unknown"),
        runtime = %runtime_status().unwrap_or("unknown"),
    );
    Ok(())
}
