//! `hostrix quorum`: the servers the Control Plane goes on with.

use std::path::PathBuf;

use clap::Args;
use hostrix_sdk::Client;
use hostrix_sdk::models::{QuorumServer, QuorumState};

use crate::clusters::given_once;
use crate::{Done, Out, table, write};

/// What is asked of the quorum.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Quorum {
    /// Adds this server, and writes what it needs to join.
    #[arg(long, value_name = "SERVER", requires_all = ["address", "save"])]
    #[arg(conflicts_with_all = ["remove", "lead"])]
    add: Option<String>,
    /// Where the others reach it (`cloud-2.example.com:7444`).
    #[arg(long, requires = "add")]
    address: Option<String>,
    /// The file to write: it holds a private key, for that server only.
    #[arg(long, value_name = "FILE", requires = "add")]
    save: Option<PathBuf>,
    /// Sends this server away: it is refused from now on.
    #[arg(long, value_name = "SERVER", conflicts_with = "lead")]
    remove: Option<String>,
    /// Gives the lead to this server, before the one that leads is stopped.
    #[arg(long, value_name = "SERVER")]
    lead: Option<String>,
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Quorum) -> Done {
    if let (Some(name), Some(address), Some(file)) = (&asked.add, &asked.address, &asked.save) {
        given_once(file, hostrix.add_quorum_server(name, address)).await?;
        return write(&format!(
            "{name} may join.\n{} holds its private key: put it on that server, give its path to `ticket` in [quorum], start hostrixd there, then delete this copy.\n",
            file.display()
        ));
    }
    if let Some(name) = &asked.remove {
        hostrix.remove_quorum_server(name).await?;
        return write(&format!("{name} is away: it is refused from now on.\n"));
    }
    if let Some(name) = &asked.lead {
        hostrix.give_quorum_lead(name).await?;
        return write(&format!(
            "{name} is asked to lead: the API answers there in some seconds.\n"
        ));
    }
    out.show(&hostrix.quorum().await?, text)
}

fn role(server: &QuorumServer, leader: Option<u64>) -> &'static str {
    match server {
        s if Some(s.id) == leader => "leads",
        s if s.reached == Some(false) => "away",
        s if s.votes => "waits",
        _ => "joins",
    }
}

fn text(state: &QuorumState) -> String {
    let Some(quorum) = &state.quorum else {
        return "This server is alone: no other goes on when it is lost.\n".into();
    };
    let rows: Vec<Vec<String>> = quorum
        .members
        .iter()
        .map(|s| {
            vec![
                s.name.clone(),
                s.address.clone(),
                role(s, quorum.leader).to_owned(),
                if s.votes { "yes" } else { "no" }.to_owned(),
                s.behind.map_or_else(|| "-".into(), |b| b.to_string()),
            ]
        })
        .collect();
    let mut text = table(&["SERVER", "ADDRESS", "STATE", "VOTES", "BEHIND"], &rows);
    text.push_str(&match quorum.spare {
        0 => "The loss of one more server would stop the Control Plane.\n".to_owned(),
        1 => "One more server may be lost.\n".to_owned(),
        spare => format!("{spare} more servers may be lost.\n"),
    });
    text
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_quorum_says_who_leads_and_what_may_be_lost() {
        let server = |id: u64, votes: bool, behind: Option<u64>, reached: bool| {
            serde_json::json!({
                "id": id, "name": format!("cloud-{id}"), "address": format!("c{id}:7444"),
                "votes": votes, "behind": behind, "reached": reached,
            })
        };
        let state = serde_json::json!({ "quorum": {
            "id": 1, "role": "leader", "term": 3, "leader": 1, "applied": 12, "fence": 9,
            "spare": 0,
            "members": [
                server(1, true, Some(0), true),
                server(2, true, Some(5), false),
                server(3, true, Some(0), true),
                server(4, false, None, true),
            ],
        } });
        let text = text(&serde_json::from_value(state).unwrap());
        let line = |name: &str| text.lines().find(|l| l.starts_with(name)).unwrap();
        assert!(line("cloud-1").contains("leads"), "{text}");
        assert!(line("cloud-2").contains("away"), "{text}");
        assert!(line("cloud-3").contains("waits"), "{text}");
        assert!(line("cloud-4").contains("joins"), "{text}");
        assert!(text.contains("would stop"), "{text}");
        let alone = QuorumState { quorum: None };
        assert!(super::text(&alone).contains("alone"));
    }
}
