//! `hostrix incident` and `hostrix approvals`: who sees to what went wrong,
//! what is said of it, and what waits for an answer.

use clap::Subcommand;
use hostrix_sdk::Client;
use hostrix_sdk::models::{Approval, IncidentDetail};

use crate::{Done, Out, day_time, table};

/// What one does of an incident.
#[derive(Debug, Subcommand)]
pub enum Doing {
    /// Sees to it: the others are shown who does.
    Take {
        /// What is going to be done.
        #[arg(default_value = "")]
        text: String,
    },
    /// No longer sees to it: someone else may.
    Release {
        /// Where it stands.
        #[arg(default_value = "")]
        text: String,
    },
    /// Says something of it.
    Note {
        /// What.
        text: String,
    },
}

/// One incident, or what `doing` does of it.
pub async fn incident(client: &Client, out: &Out, id: i64, doing: Option<Doing>) -> Done {
    let whole = match doing {
        None => client.incident(id).await?,
        Some(Doing::Take { text }) => client.act_on_incident(id, "take", &text).await?,
        Some(Doing::Release { text }) => client.act_on_incident(id, "release", &text).await?,
        Some(Doing::Note { text }) => client.act_on_incident(id, "note", &text).await?,
    };
    out.show(&whole, told)
}

fn told(whole: &IncidentDetail) -> String {
    let one = &whole.incident;
    let since = day_time(one.started_at);
    let mut out = format!(
        "{} · {} · {}\n{}\nbegan {since} (UTC)",
        one.id, one.level, one.subject, one.message
    );
    match (one.ended_at, &one.outcome) {
        (Some(at), Some(outcome)) => out += &format!(", over {}: {outcome}", day_time(at)),
        (Some(at), None) => out += &format!(", over {}", day_time(at)),
        (None, _) => out += ", going on",
    }
    out.push('\n');
    if one.ended_at.is_none() {
        out += &match (&one.taken_by, &one.taken_by_name) {
            (Some(id), name) => format!("{} sees to it\n", name.as_ref().unwrap_or(id)),
            (None, _) => format!("nobody sees to it: hostrix incident {} take\n", one.id),
        };
    }
    for note in &whole.notes {
        let who = note.by_name.as_ref().unwrap_or(&note.by);
        let did = match note.kind.as_str() {
            "take" => "sees to it",
            "release" => "no longer sees to it",
            _ => "says",
        };
        out += &format!("  {} {who} {did}", day_time(note.at));
        if !note.text.is_empty() {
            out += &format!(": {}", note.text);
        }
        out.push('\n');
    }
    out
}

/// What waits for the answer of who asks.
pub async fn approvals(client: &Client, out: &Out) -> Done {
    out.show(&client.approvals().await?, |all: &Vec<Approval>| {
        if all.is_empty() {
            return "Nothing waits for your answer.\n".into();
        }
        let rows: Vec<Vec<String>> = all
            .iter()
            .map(|one| {
                vec![
                    one.kind.clone(),
                    one.id.to_string(),
                    one.action.clone(),
                    one.subject.clone(),
                    one.risk.clone(),
                    day_time(one.expires_at),
                    one.why.clone(),
                ]
            })
            .collect();
        let head = ["KIND", "N°", "DOES", "WHAT", "RISK", "UNTIL (UTC)", "WHY"];
        table(&head, &rows)
    })
}
