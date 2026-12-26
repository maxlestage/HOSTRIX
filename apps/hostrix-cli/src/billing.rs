//! `hostrix consumption`: what was used, thing by thing.

use clap::Args;
use hostrix_sdk::Client;
use hostrix_sdk::models::{Consumption, Period, Quantities};

use crate::{Done, Out, table};

/// What was used, thing by thing: hours of a core, of a GiB of memory and of
/// a GiB of disk, and what came in and went out. What is gone since is there
/// too.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Used {
    /// Of this organisation; the whole installation otherwise.
    #[arg(long, value_name = "ORGANISATION")]
    org: Option<String>,
    /// A month (`2026-11`); the one under way when nothing is said.
    #[arg(long, conflicts_with_all = ["from", "to"])]
    month: Option<String>,
    /// From this day (`2026-11-01`).
    #[arg(long, value_name = "DAY")]
    from: Option<String>,
    /// To this day, included; today when not said.
    #[arg(long, value_name = "DAY", requires = "from")]
    to: Option<String>,
    /// Day by day rather than thing by thing.
    #[arg(long)]
    days: bool,
}

#[allow(clippy::cast_precision_loss)]
fn gib(bytes: i64) -> String {
    format!("{:.2}", bytes as f64 / 1_073_741_824.0)
}

fn row(q: &Quantities) -> [String; 6] {
    [
        format!("{:.2}", q.cpu_hours),
        format!("{:.2}", q.memory_gib_hours),
        format!("{:.2}", q.disk_gib_hours),
        gib(q.rx_bytes),
        gib(q.tx_bytes),
        q.requests.to_string(),
    ]
}

fn shown(used: &Consumption, days: bool) -> String {
    let last = used.to - chrono::Duration::days(1);
    let period = format!(
        "From {} to {} (UTC)\n",
        used.from.format("%Y-%m-%d"),
        last.format("%Y-%m-%d")
    );
    if used.resources.is_empty() {
        return period + "Nothing was used.\n";
    }
    let what: &[&str] = if days { &["DAY"] } else { &["KIND", "NAME"] };
    let much = [
        "CORE-HOURS",
        "GIB-HOURS OF MEMORY",
        "GIB-HOURS OF DISK",
        "GIB IN",
        "GIB OUT",
        "REQUESTS",
    ];
    let head: Vec<&str> = what.iter().copied().chain(much).collect();
    let mut rows: Vec<Vec<String>> = if days {
        let line = |d: &hostrix_sdk::models::UsedDay| {
            let mut cells = vec![d.day.format("%Y-%m-%d").to_string()];
            cells.extend(row(&d.quantities));
            cells
        };
        used.days.iter().map(line).collect()
    } else {
        let line = |r: &hostrix_sdk::models::UsedResource| {
            let mut cells = vec![r.kind.clone(), r.name.clone()];
            cells.extend(row(&r.quantities));
            cells
        };
        used.resources.iter().map(line).collect()
    };
    let mut total = vec!["TOTAL".to_owned()];
    if !days {
        total.push(String::new());
    }
    total.extend(row(&used.total));
    rows.push(total);
    period + &table(&head, &rows)
}

/// Shows it.
pub async fn run(hostrix: &Client, out: &Out, asked: Used) -> Done {
    let period = Period {
        month: asked.month,
        from: asked.from,
        to: asked.to,
    };
    let used = hostrix.consumption(asked.org.as_deref(), &period).await?;
    out.show(&used, |used| shown(used, asked.days))
}
