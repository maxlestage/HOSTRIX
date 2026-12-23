//! `hostrix clusters`: the servers of the other regions, what they run and
//! what is asked of them.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use clap::Args;
use hostrix_sdk::Client;
use hostrix_sdk::models::{Cluster, ClusterDetail, ClusterOrder, ClusterWork, Uplink};

use crate::{Done, Failure, Out, day_time, or_dash, table, write};

/// What is asked of the clusters.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Clusters {
    /// The cluster, to see what it runs or to ask something of it.
    cluster: Option<String>,
    /// Registers it in this region, and writes what it needs to join.
    #[arg(long, value_name = "REGION", requires_all = ["cluster", "save"])]
    #[arg(conflicts_with_all = ["remove", "deploy", "restart", "scale", "cancel"])]
    register: Option<String>,
    /// The file to write: it holds a private key, for the server of the
    /// region only.
    #[arg(long, value_name = "FILE", requires = "register")]
    save: Option<PathBuf>,
    /// Removes it: cut and refused from now on. What it runs goes on.
    #[arg(long, requires = "cluster")]
    #[arg(conflicts_with_all = ["deploy", "restart", "scale", "cancel"])]
    remove: bool,
    /// Deploys this application there.
    #[arg(long, value_name = "APP", requires = "cluster")]
    #[arg(conflicts_with_all = ["restart", "scale", "cancel"])]
    deploy: Option<String>,
    /// The commit to deploy; the last of its branch otherwise.
    #[arg(long, requires = "deploy")]
    commit: Option<String>,
    /// Starts this application again there.
    #[arg(long, value_name = "APP", requires = "cluster")]
    #[arg(conflicts_with_all = ["scale", "cancel", "environment"])]
    restart: Option<String>,
    /// Changes how many instances this application has there.
    #[arg(long, value_name = "APP", requires_all = ["cluster", "instances"])]
    #[arg(conflicts_with = "cancel")]
    scale: Option<String>,
    /// How many.
    #[arg(long, requires = "scale")]
    instances: Option<u16>,
    /// The environment to deploy or to scale.
    #[arg(long, short, default_value = "production")]
    environment: String,
    /// Cancels this order, not given to the cluster yet.
    #[arg(long, value_name = "ORDER", requires = "cluster")]
    cancel: Option<String>,
    /// How this server is joined to a global one.
    #[arg(long, exclusive = true)]
    uplink: bool,
}

impl Clusters {
    fn work(&self) -> Option<ClusterWork> {
        let environment = self.environment.clone();
        if let Some(app) = self.deploy.clone() {
            return Some(ClusterWork::Deploy {
                app,
                environment,
                commit: self.commit.clone(),
            });
        }
        if let Some(app) = self.restart.clone() {
            return Some(ClusterWork::Restart { app });
        }
        Some(ClusterWork::Scale {
            app: self.scale.clone()?,
            environment,
            instances: self.instances?,
        })
    }
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Clusters) -> Done {
    if asked.uplink {
        return out.show(&hostrix.uplink().await?, uplink_text);
    }
    let Some(name) = &asked.cluster else {
        return out.show(&hostrix.clusters().await?, |clusters| {
            clusters_text(clusters)
        });
    };
    if let (Some(region), Some(file)) = (&asked.register, &asked.save) {
        return register(hostrix, name, region, file).await;
    }
    if asked.remove {
        hostrix.remove_cluster(name).await?;
        return write(&format!("{name} is removed. What it runs goes on.\n"));
    }
    if let Some(order) = &asked.cancel {
        let order = hostrix.cancel_order(name, order).await?;
        return out.show(&order, |order| format!("{} is cancelled.\n", order.id));
    }
    if let Some(work) = asked.work() {
        let order = hostrix.ask_cluster(name, &work).await?;
        return out.show(&order, |order| {
            format!(
                "{name} is asked to {}: order {}, not done past {} UTC.\n",
                work_text(order),
                order.id,
                day_time(order.until)
            )
        });
    }
    out.show(&hostrix.cluster(name).await?, detail_text)
}

async fn register(hostrix: &Client, name: &str, region: &str, file: &Path) -> Done {
    given_once(file, hostrix.register_cluster(name, region)).await?;
    write(&format!(
        "{name} is registered in {region}.\n{} holds its private key: put it on that server, give its path to `enrollment` in [region], then delete this copy.\n",
        file.display()
    ))
}

/// Writes in `file`, for this user only, what the server gives once.
pub(crate) async fn given_once<T: serde::Serialize>(
    file: &Path,
    asked: impl Future<Output = hostrix_sdk::Result<T>>,
) -> Done {
    let failed = |e: std::io::Error| Failure::usage(format!("{}: {e}", file.display()));
    // Made first: the key is given once, and a file is never written over.
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map_err(failed)?;
    let given = match asked.await {
        Ok(given) => given,
        Err(error) => {
            let _ = std::fs::remove_file(file);
            return Err(error.into());
        }
    };
    let text = serde_json::to_string_pretty(&given).map_err(|e| Failure::usage(e.to_string()))?;
    writeln!(to, "{text}")
        .and_then(|()| to.sync_all())
        .map_err(failed)
}

/// Text said by another server, without what a terminal would obey.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn short(commit: Option<&str>) -> String {
    commit.map_or_else(|| "-".into(), |c| c.chars().take(7).collect())
}

fn clusters_text(clusters: &[Cluster]) -> String {
    if clusters.is_empty() {
        return "No cluster: no region has a server of its own.\n".into();
    }
    let rows: Vec<Vec<String>> = clusters
        .iter()
        .map(|c| {
            vec![
                c.name.clone(),
                c.region.clone(),
                c.state.clone(),
                c.apps.to_string(),
                c.nodes.len().to_string(),
                or_dash(c.software.as_deref()),
                c.last_seen_at.map_or_else(|| "never".into(), day_time),
            ]
        })
        .collect();
    let titles = [
        "NAME",
        "REGION",
        "STATE",
        "APPS",
        "NODES",
        "VERSION",
        "LAST SEEN (UTC)",
    ];
    table(&titles, &rows)
}

/// What an order asks, in words.
fn work_text(order: &ClusterOrder) -> String {
    match serde_json::from_value(order.work.clone()) {
        Ok(ClusterWork::Deploy {
            app,
            environment,
            commit,
        }) => {
            let commit = commit.map_or_else(String::new, |c| format!(" at {}", short(Some(&c))));
            format!("deploy {app} to {environment}{commit}")
        }
        Ok(ClusterWork::Restart { app }) => format!("restart {app}"),
        Ok(ClusterWork::Scale {
            app,
            environment,
            instances,
        }) => format!("scale {app} to {instances} in {environment}"),
        Err(_) => order.work.to_string(),
    }
}

fn detail_text(detail: &ClusterDetail) -> String {
    let mut text = clusters_text(std::slice::from_ref(&detail.cluster));
    if !detail.cluster.orders && detail.cluster.reported_at.is_some() {
        text.push_str("It takes no orders.\n");
    }
    if !detail.apps.is_empty() {
        let rows: Vec<Vec<String>> = detail
            .apps
            .iter()
            .map(|a| {
                vec![
                    a.name.clone(),
                    a.environment.clone(),
                    short(a.commit.as_deref()),
                    a.version.map_or_else(|| "-".into(), |v| format!("v{v}")),
                ]
            })
            .collect();
        text.push('\n');
        text.push_str(&table(&["APP", "ENVIRONMENT", "COMMIT", "RELEASE"], &rows));
    }
    if !detail.orders.is_empty() {
        let rows: Vec<Vec<String>> = detail
            .orders
            .iter()
            .take(20)
            .map(|o| {
                vec![
                    day_time(o.asked_at),
                    o.id.clone(),
                    o.state.clone(),
                    work_text(o),
                    plain(o.said.as_deref().unwrap_or("-")),
                ]
            })
            .collect();
        text.push('\n');
        text.push_str(&table(
            &["ASKED (UTC)", "ORDER", "STATE", "WHAT", "SAID"],
            &rows,
        ));
    }
    if !detail.events.is_empty() {
        let rows: Vec<Vec<String>> = detail
            .events
            .iter()
            .take(20)
            .map(|e| {
                let said = ["message", "error", "state"]
                    .iter()
                    .find_map(|name| e.event.get(name)?.as_str());
                vec![
                    day_time(e.at),
                    plain(&e.kind),
                    or_dash(e.app.as_deref()),
                    plain(said.unwrap_or("-")),
                ]
            })
            .collect();
        text.push('\n');
        text.push_str(&table(&["AT (UTC)", "WHAT", "APP", "SAID"], &rows));
    }
    text
}

fn uplink_text(uplink: &Uplink) -> String {
    let Some(link) = &uplink.link else {
        return "This server is not in a region of another.\n".into();
    };
    let mut text = format!(
        "{} in {}, of {}: {} since {} UTC\n",
        link.cluster,
        link.region,
        link.control,
        link.state,
        day_time(link.since)
    );
    if let Some(why) = &link.why {
        text.push_str(&format!("{}\n", plain(why)));
    }
    if link.waiting > 0 {
        text.push_str(&format!("{} events wait to be said\n", link.waiting));
    }
    if !link.orders {
        text.push_str("This server takes no orders\n");
    }
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_cluster_is_told_with_what_was_asked_of_it() {
        let detail = serde_json::json!({
            "cluster": {
                "name": "paris", "region": "france", "state": "online", "connected": true,
                "software": "0.2.0", "protocol": 1, "orders": false,
                "capacity": { "cpu_millis": 1, "memory_mib": 1, "disk_mib": 1, "ports": 0 },
                "apps": 1, "nodes": [], "registered_at": "2026-01-01T00:00:00Z",
                "last_seen_at": null, "reported_at": "2026-01-01T00:00:00Z"
            },
            "apps": [{ "id": "app_1", "name": "shop", "environment": "production",
                "commit": "1111111111111111111111111111111111111111", "version": 3 }],
            "events": [{ "seq": 1, "at": "2026-01-01T00:00:00Z", "kind": "alert", "app": null,
                "event": { "message": "disk\u{1b}[2J full" } }],
            "orders": [{ "id": "tsk_1", "work": { "do": "scale", "app": "shop",
                "environment": "production", "instances": 3 }, "state": "conflict",
                "said": "no", "expect": null, "asked_by": null,
                "asked_at": "2026-01-01T00:00:00Z", "until": "2026-01-02T00:00:00Z",
                "sent_at": null, "ended_at": null }]
        });
        let text = detail_text(&serde_json::from_value(detail).unwrap());
        for said in [
            "paris",
            "It takes no orders",
            "1111111 ",
            "v3",
            "scale shop to 3 in production",
            "disk[2J full",
        ] {
            assert!(text.contains(said), "{said}: {text}");
        }
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn the_link_says_since_when_it_is_cut() {
        let link = serde_json::json!({ "link": {
            "cluster": "paris", "region": "france", "control": "cloud.example.com:7443",
            "state": "alone", "since": "2026-01-01T00:00:00Z", "why": "does not answer",
            "waiting": 12, "orders": true
        } });
        let text = uplink_text(&serde_json::from_value(link).unwrap());
        assert!(
            text.contains("alone since") && text.contains("12 events wait"),
            "{text}"
        );
        let none = uplink_text(&Uplink { link: None });
        assert!(none.contains("not in a region"));
    }
}
