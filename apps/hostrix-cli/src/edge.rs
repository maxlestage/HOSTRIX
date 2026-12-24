//! `hostrix edges`, `hostrix edge` and `hostrix purge`: what answers before
//! the instances.

use hostrix_sdk::Client;
use hostrix_sdk::models::{EdgeHour, Purge};

use crate::{Done, Out, or_dash, table};

const HOUR: [&str; 5] = ["REQUESTS/H", "5XX", "P50", "P95", "FROM CACHE"];

fn hour(hour: &EdgeHour) -> Vec<String> {
    let ms = |ms: Option<u64>| or_dash(ms.map(|ms| format!("{ms} ms")).as_deref());
    let kept = hour.cache.from_cache().map(|share| format!("{share}%"));
    vec![
        hour.requests.to_string(),
        hour.errors.to_string(),
        ms(hour.p50_ms),
        ms(hour.p95_ms),
        or_dash(kept.as_deref()),
    ]
}

/// The edges.
pub async fn list(hostrix: &Client, out: &Out) -> Done {
    out.show(&hostrix.edges().await?, |edges| {
        if edges.is_empty() {
            return "No edge: this server answers every visitor.\n".into();
        }
        let mut rows = Vec::new();
        for edge in edges {
            let state = match (edge.connected, edge.synchronized) {
                (false, _) => "away",
                (true, false) => "late",
                (true, true) => "up to date",
            };
            let mut row = vec![edge.node.clone(), edge.region.clone(), state.into()];
            row.extend(hour(&edge.hour));
            rows.push(row);
        }
        let mut text = table(&[&["NAME", "REGION", "STATE"][..], &HOUR].concat(), &rows);
        for edge in edges {
            for problem in &edge.problems {
                text.push_str(&format!("{}: {problem}\n", edge.node));
            }
        }
        text
    })
}

/// What answers before the instances of `app`.
pub async fn of(hostrix: &Client, out: &Out, app: &str) -> Done {
    out.show(&hostrix.app_edge(app).await?, |edge| {
        let policy = edge.policy.as_object().filter(|p| !p.is_empty());
        let mut text = match policy {
            Some(policy) => policy
                .iter()
                .map(|(what, value)| format!("{what}: {value}\n"))
                .collect(),
            None => "Nothing asked for: no [edge] in hostrix.toml.\n".to_owned(),
        };
        let here = &edge.here;
        text.push_str(&format!(
            "This server: {} from the cache, {} asked of it, {} refused\n",
            here.hits + here.stale,
            here.misses + here.passed,
            here.refused
        ));
        if !edge.regions.is_empty() {
            let rows: Vec<Vec<String>> = edge
                .regions
                .iter()
                .map(|region| {
                    let mut row = vec![region.region.clone(), region.edges.join(", ")];
                    row.extend(hour(&region.hour));
                    row
                })
                .collect();
            text.push_str(&table(&[&["REGION", "EDGES"][..], &HOUR].concat(), &rows));
        }
        text
    })
}

/// Asks `app` again for `what`.
pub async fn purge(hostrix: &Client, out: &Out, app: &str, what: &Purge) -> Done {
    out.show(&hostrix.purge(app, what).await?, |purged| {
        let mut text = format!("{app}: {} answers no longer kept here\n", purged.removed);
        if !purged.waiting.is_empty() {
            text.push_str(&format!(
                "Not yet at: {} (done as soon as they answer)\n",
                purged.waiting.join(", ")
            ));
        }
        text
    })
}
