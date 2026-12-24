//! `hostrix copies`: the disks and the buckets, copied away from the server.

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::CopiesOf;

use crate::machines::organization;
use crate::{Done, Failure, Out, or_dash, table};

/// What is copied away from the server, and put back from there.
#[derive(Debug, Args)]
#[group(skip)]
pub struct Copies {
    /// The organisation; not needed when you are in one only.
    #[arg(long, value_name = "ORGANISATION", global = true)]
    org: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Each copy there is of a machine, of a disk, of a bucket or of a
    /// database.
    Show {
        /// Its name, or its identifier.
        name: String,
    },
    /// Copies it now: only what changed is sent.
    Now {
        /// Its name, or its identifier.
        name: String,
    },
    /// Puts a copy back. What a disk holds since is lost; in a bucket, only
    /// what is missing comes back; a database is as it was then.
    Restore {
        /// Its name, or its identifier.
        name: String,
        /// Which copy, by its date as `show` gives it; the newest without
        /// it.
        #[arg(long, value_name = "DATE")]
        at: Option<String>,
        /// The disk apart, or for a database the other one of the same name
        /// and engine, it goes into, rather than back where it was.
        #[arg(long, value_name = "DISK")]
        into: Option<String>,
        /// The name of what is written over: nothing is without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

/// Does what is asked.
pub async fn run(hostrix: &Client, out: &Out, asked: Copies) -> Done {
    let org = organization(hostrix, asked.org).await?;
    let of = match asked.action {
        None => return out.show(&hostrix.copies(&org).await?, |all| copies(all)),
        Some(Action::Show { name }) => {
            let all = hostrix.copies(&org).await?;
            let its: Vec<CopiesOf> = all
                .into_iter()
                .filter(|of| of.name == name || of.id == name)
                .collect();
            if its.is_empty() {
                return Err(Failure::usage(format!("nothing copied is named {name}")));
            }
            return out.show(&its, |all| all.iter().map(dates).collect());
        }
        Some(Action::Now { name }) => hostrix.copy_now(&org, &name).await?,
        Some(Action::Restore {
            name,
            at,
            into,
            confirm,
        }) => {
            let over = into.as_deref().unwrap_or(&name);
            if over != confirm {
                return Err(Failure::usage(format!(
                    "nothing is put back: say --confirm {over}"
                )));
            }
            hostrix
                .restore_copy(&org, &name, at.as_deref(), into.as_deref())
                .await?
        }
    };
    out.show(&of, |of| {
        copies(std::slice::from_ref(of)) + "Asked: `hostrix copies` says how far it is.\n"
    })
}

fn size(bytes: u64) -> String {
    match bytes {
        0..0x10_0000 => format!("{} KiB", bytes.div_ceil(1024)),
        _ => format!("{} MiB", bytes.div_ceil(1 << 20)),
    }
}

/// What is to be known of it first.
fn note(of: &CopiesOf) -> Option<String> {
    let said = |what: &str, why: &Option<String>| Some(format!("{what}: {}", why.as_ref()?));
    let done = |at: &Option<String>| at.as_ref().map(|at| format!("put back at {at}"));
    said("copy", &of.error)
        .or_else(|| said("check", &of.proof_error))
        .or_else(|| said("restore", &of.restore_error))
        .or_else(|| done(&of.restored_at))
}

fn copies(all: &[CopiesOf]) -> String {
    if all.is_empty() {
        return "Nothing is copied yet: a moment after it is made, a disk or a bucket is.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|of| {
            vec![
                of.name.clone(),
                of.kind.clone(),
                of.doing.clone().unwrap_or_else(|| match of.error {
                    Some(_) => "failed".into(),
                    None => "copied".into(),
                }),
                size(of.bytes),
                of.copies.len().to_string(),
                or_dash(of.same_at.as_deref()),
                or_dash(of.proved_at.as_deref()),
                or_dash(note(of).as_deref()),
            ]
        })
        .collect();
    table(
        &[
            "NAME",
            "KIND",
            "STATE",
            "SIZE",
            "COPIES",
            "AS IT WAS AT",
            "CHECKED AT",
            "NOTE",
        ],
        &rows,
    )
}

fn dates(of: &CopiesOf) -> String {
    let rows: Vec<Vec<String>> = of
        .copies
        .iter()
        .map(|copy| vec![copy.at.clone(), copy.places.join(", ")])
        .collect();
    format!("{} ({}, {})\n", of.name, of.kind, of.id) + &table(&["AT", "WHERE"], &rows)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn what_went_wrong_is_said_first() {
        let of = |error: Option<&str>, doing: Option<&str>| {
            let json = serde_json::json!({
                "id": "vol_1", "kind": "disk", "name": "data", "bytes": 5 << 20,
                "copies": [{ "at": "2026-12-23T03:00:00Z", "places": ["near", "offsite"] }],
                "same_at": "2026-12-23T03:00:00Z", "doing": doing, "error": error,
                "proved_at": null, "proof_error": null, "restored_at": "2026-12-23T04:00:00Z",
                "restore_error": null,
            });
            serde_json::from_value::<CopiesOf>(json).unwrap()
        };
        let text = copies(&[of(Some("offsite: refused"), None)]);
        assert!(text.contains("failed") && text.contains("copy: offsite: refused"));
        let text = copies(&[of(None, Some("restoring"))]);
        assert!(
            text.contains("restoring") && text.contains("5 MiB"),
            "{text}"
        );
        assert!(text.contains("put back at"), "{text}");
        assert!(dates(&of(None, None)).contains("near, offsite"));
    }
}
