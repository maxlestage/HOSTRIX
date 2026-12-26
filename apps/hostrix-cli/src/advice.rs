//! `hostrix recommendations`, `forecast`, `estimate` and `simulate`: what
//! could be better, where it is going, and what would happen if.

use std::collections::BTreeMap;

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    AddedNodes, Besides, Estimate, Fits, Order, Outlook, Recommendation, Scale, Scenario, Simulated,
};

use crate::bills::paid;
use crate::{Done, Failure, Out, WRONG, table};

/// What a person answers to a recommendation.
#[derive(Debug, Subcommand)]
pub enum Answer {
    /// Does what is recommended, as it was read.
    Approve {
        /// Its number.
        id: i64,
        /// What it held for when it was read: `hostrix recommendations 12`
        /// says it. Refused if it changed since.
        #[arg(long = "as", value_name = "CONDITIONS")]
        read: String,
        /// Why, for those who read it later.
        #[arg(long)]
        note: Option<String>,
    },
    /// Leaves things as they are: not asked again for 30 days.
    Refuse {
        /// Its number.
        id: i64,
        /// Why, for those who read it later.
        #[arg(long)]
        note: Option<String>,
    },
}

/// What is tried on the nodes.
#[derive(Debug, Args)]
pub struct Tried {
    /// A node lost, or a whole region: `region:eu`; again for more.
    #[arg(long, value_name = "NODE")]
    lose: Vec<String>,
    /// Nodes added, as many as MEMORY and CPU of one: `2x8192/4000`.
    #[arg(long, value_name = "COUNTxMIB/MILLIS", value_parser = much)]
    add: Vec<(u16, u64, u64)>,
    /// A label of the nodes added: `region=eu`; again for more.
    #[arg(long, value_name = "NAME=VALUE", value_parser = label, requires = "add")]
    label: Vec<(String, String)>,
    /// Instances placed besides what runs: `3x512/250`.
    #[arg(long, value_name = "COUNTxMIB/MILLIS", value_parser = much)]
    place: Option<(u16, u64, u64)>,
    /// A region they may run in, the one preferred first; again for more.
    #[arg(long, value_name = "REGION", requires = "place")]
    region: Vec<String>,
}

/// `3x512/250`: how many, the memory of one, its CPU.
fn much(text: &str) -> Result<(u16, u64, u64), String> {
    let read = || {
        let (count, one) = text.split_once('x')?;
        let (memory, cpu) = one.split_once('/')?;
        let count = count.parse().ok().filter(|count| *count > 0)?;
        Some((count, memory.parse().ok()?, cpu.parse().ok()?))
    };
    read().ok_or_else(|| "as `3x512/250`: how many, MiB of memory, thousandths of a CPU".into())
}

fn label(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), value.to_owned())),
        _ => Err("as `region=eu`".into()),
    }
}

/// What approving `one` does.
fn does(order: Option<&Order>) -> String {
    match order {
        Some(Order::Scale {
            instances,
            memory_mib,
            cpu_millis,
        }) => {
            let given = [
                instances.map(|n| format!("{n} instance(s)")),
                memory_mib.map(|n| format!("{n} MiB of memory each")),
                cpu_millis.map(|n| format!("{n} thousandths of a CPU each")),
            ];
            let given: Vec<String> = given.into_iter().flatten().collect();
            format!("runs it with {}", given.join(", "))
        }
        Some(Order::Restart) => {
            "places its instances again, a new version of the same build".into()
        }
        _ => "nothing by itself: it says that you take it up".into(),
    }
}

/// What it changes to what is paid: `-3.20 EUR a month at most`.
fn costs(one: &Recommendation) -> Option<String> {
    let (cost, currency) = (one.monthly_cost?, one.currency.as_deref()?);
    let sign = if cost > 0 { "+" } else { "" };
    Some(format!("{sign}{} {currency} a month", paid(cost, currency)))
}

fn whole(one: &Recommendation) -> String {
    let day = |at: chrono::DateTime<chrono::Utc>| at.format("%Y-%m-%d %H:%M UTC").to_string();
    let mut text = format!(
        "{} ({}, {}): {}\n{}\n",
        one.id, one.kind, one.state, one.subject, one.cause
    );
    for seen in &one.evidence {
        text += &format!("- {seen}\n");
    }
    text += &format!("Sure at: {} %\n", one.confidence);
    text += &format!("Approving: {}\n", does(one.action.as_ref()));
    text += &format!("Risk: {}\n", one.risk);
    if let Some(cost) = costs(one) {
        text += &format!("Cost: {cost}\n");
    }
    text += &format!("To go back: {}\n", one.rollback);
    if one.state == "open" {
        text += &format!("Until: {}\n", day(one.expires_at));
        if one.answerable {
            let read = one.conditions.replace('\'', "'\\''");
            text += &format!(
                "\nhostrix recommendations approve {} --as '{read}'\n",
                one.id
            );
        } else {
            text += &format!("Answered by a role with `{}`\n", one.needs);
        }
    }
    if let Some(at) = one.decided_at {
        let note = one.note.as_deref();
        let note = note.map(|note| format!(": {note}")).unwrap_or_default();
        text += &format!("Answered: {}{note}\n", day(at));
    }
    if let Some(outcome) = &one.outcome {
        text += &format!("Outcome: {outcome}\n");
    }
    if let Some(result) = &one.result {
        let note = one.result_note.as_deref().unwrap_or_default();
        text += &format!("What it gave: {} ({note})\n", result.replace('_', " "));
    }
    text
}

/// `hostrix recommendations`.
pub async fn recommendations(
    hostrix: &Client,
    out: &Out,
    id: Option<i64>,
    all: bool,
    answer: Option<Answer>,
) -> Done {
    match (answer, id) {
        (Some(Answer::Approve { id, read, note }), _) => {
            let mut one = hostrix.recommendation(id).await?;
            one.conditions = read;
            let one = hostrix.approve_recommendation(&one, note.as_deref());
            out.show(&one.await?, whole)
        }
        (Some(Answer::Refuse { id, note }), _) => {
            let one = hostrix.refuse_recommendation(id, note.as_deref()).await?;
            out.show(&one, whole)
        }
        (None, Some(id)) => out.show(&hostrix.recommendation(id).await?, whole),
        (None, None) => out.show(&hostrix.recommendations(all, None).await?, |found| {
            if found.is_empty() {
                return "Nothing is recommended.\n".into();
            }
            let row = |one: &Recommendation| {
                vec![
                    one.id.to_string(),
                    one.state.clone(),
                    one.kind.clone(),
                    format!("{} %", one.confidence),
                    costs(one).unwrap_or_else(|| "-".into()),
                    one.subject.clone(),
                    one.cause.clone(),
                ]
            };
            let rows: Vec<_> = found.iter().map(row).collect();
            let headers = ["N", "STATE", "KIND", "SURE", "COST", "ABOUT", "WHY"];
            table(&headers, &rows)
        }),
    }
}

fn going(all: &[Outlook]) -> String {
    let one = |one: &Outlook| {
        let (name, unit) = match one.setting.as_str() {
            "memory_mib" => ("Memory", "MiB"),
            _ => ("CPU", "thousandths"),
        };
        let limit = one.limit.map_or_else(
            || "no limit".to_owned(),
            |limit| format!("{limit} {unit} at most"),
        );
        let last = one.days.last().map_or_else(
            || "not measured yet".to_owned(),
            |day| format!("{} {unit} the last whole day", day.peak),
        );
        let then = match (one.grows, one.in_30_days) {
            (true, Some(then)) => {
                let full = one.reaches_limit_on;
                let full = full.map(|at| at.format(", its limit on %Y-%m-%d").to_string());
                let full = full.unwrap_or_default();
                format!("{then} {unit} in 30 days if it goes on{full}")
            }
            (_, Some(_)) => "it does not grow".to_owned(),
            (_, None) => "too few days to say where it goes".to_owned(),
        };
        format!("{name} of one instance: {limit}, {last}; {then}\n")
    };
    all.iter().map(one).collect()
}

/// `hostrix forecast`.
pub async fn forecast(hostrix: &Client, out: &Out, app: &str, env: &str) -> Done {
    out.show(&hostrix.forecast(app, env).await?, |all| going(all))
}

fn fitting(fits: &Fits) -> String {
    if !fits.fits {
        return format!("No room: {}\n", fits.refused.join("; "));
    }
    let on: Vec<String> = fits
        .nodes
        .iter()
        .map(|(node, count)| format!("{count} on {node}"))
        .collect();
    let more = match fits.more {
        1000.. => "1000 or more".to_owned(),
        more => format!("{more} more"),
    };
    format!("Room: {}; {more} would fit\n", on.join(", "))
}

fn estimated(made: &Estimate) -> String {
    let given = |scale: &Scale| {
        let or = |value: Option<u64>, unit: &str| {
            value.map_or_else(|| "no limit".to_owned(), |v| format!("{v} {unit}"))
        };
        format!(
            "{} instance(s), {} and {} each",
            scale.instances.unwrap_or(1),
            or(scale.memory_mib, "MiB"),
            or(scale.cpu_millis, "thousandths of a CPU")
        )
    };
    let mut text = String::new();
    if let Some(now) = &made.given {
        text += &format!("Now: {}\n", given(now));
    }
    text += &format!("Then: {}\n", given(&made.wanted));
    match &made.currency {
        None => text += "No price was set: what is used costs nothing.\n",
        Some(currency) => {
            let say = |amount: Option<i64>, none: &str| {
                amount.map_or_else(
                    || none.to_owned(),
                    |amount| format!("{} {currency}", paid(amount, currency)),
                )
            };
            if let Some(usual) = made.now.as_ref().and_then(|now| now.usual) {
                text += &format!("It costs: {} a month\n", say(Some(usual), ""));
            }
            text += &format!(
                "It would cost: {} a month if it goes on so, {} at most\n",
                say(made.then.usual, "not known"),
                say(made.then.most, "without a limit")
            );
            text += "Its CPU and memory only, before any plan, discount or tax.\n";
        }
    }
    text + &made.room.as_ref().map(fitting).unwrap_or_default()
}

/// `hostrix estimate`.
pub async fn estimate(hostrix: &Client, out: &Out, app: &str, env: &str, with: &Scale) -> Done {
    let made = hostrix.estimate(app, env, with).await?;
    out.show(&made, estimated)?;
    match made.room.is_none_or(|room| room.fits) {
        true => Ok(()),
        false => Err(Failure {
            code: WRONG,
            message: "there is no room for it".into(),
        }),
    }
}

fn then(after: &Simulated) -> String {
    let mut text = String::new();
    for one in &after.moved {
        let to: Vec<String> = one.to.iter().map(|(n, c)| format!("{c} on {n}")).collect();
        let to = match to.is_empty() {
            true => String::new(),
            false => format!(", {}", to.join(", ")),
        };
        text += &format!(
            "{}: {} instance(s) lost, {} go on elsewhere{to}\n",
            one.name, one.instances, one.kept
        );
        if one.kept < one.instances {
            text += &format!("  no place: {}\n", one.refused.join("; "));
        }
    }
    text += &after.placed.as_ref().map(fitting).unwrap_or_default();
    let row = |left: &hostrix_sdk::models::LeftOn| {
        vec![
            left.name.clone(),
            left.memory_mib.to_string(),
            left.cpu_millis.to_string(),
            if left.takes { "yes" } else { "no" }.to_owned(),
        ]
    };
    let rows: Vec<_> = after.left.iter().map(row).collect();
    text + &table(&["NODE", "MIB LEFT", "CPU LEFT", "TAKES"], &rows)
}

/// `hostrix simulate`: exits with 1 when something would have no place.
pub async fn simulate(hostrix: &Client, out: &Out, tried: Tried) -> Done {
    let labels: BTreeMap<String, String> = tried.label.into_iter().collect();
    let scenario = Scenario {
        lose: tried.lose,
        add: tried
            .add
            .into_iter()
            .map(|(count, memory_mib, cpu_millis)| AddedNodes {
                count,
                memory_mib,
                cpu_millis,
                labels: labels.clone(),
            })
            .collect(),
        place: tried
            .place
            .map(|(instances, memory_mib, cpu_millis)| Besides {
                instances,
                memory_mib,
                cpu_millis,
                regions: tried.region,
                ..Besides::default()
            }),
    };
    if scenario == Scenario::default() {
        return Err(Failure::usage("say what changes: --lose, --add or --place"));
    }
    let after = hostrix.simulate_capacity(&scenario).await?;
    out.show(&after, then)?;
    let homeless = after.moved.iter().any(|one| one.kept < one.instances);
    if homeless || after.placed.is_some_and(|fits| !fits.fits) {
        return Err(Failure {
            code: WRONG,
            message: "something would have no place".into(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn how_much_is_read_and_what_is_not_is_refused() {
        assert_eq!(much("3x512/250").unwrap(), (3, 512, 250));
        for wrong in ["", "3", "3x512", "0x512/250", "3x/250", "x5/5", "3x5/a"] {
            assert!(much(wrong).is_err(), "{wrong}");
        }
        assert_eq!(label("region=eu").unwrap().1, "eu");
        assert!(label("=eu").is_err() && label("region").is_err());
    }

    #[test]
    fn what_has_no_place_is_said_with_why() {
        let fits = |fits: bool, more: u32| Fits {
            fits,
            nodes: BTreeMap::from([("n1".to_owned(), 2)]),
            refused: vec!["n1: 3 MiB of memory left".into()],
            more,
        };
        assert_eq!(
            fitting(&fits(true, 1000)),
            "Room: 2 on n1; 1000 or more would fit\n"
        );
        assert!(fitting(&fits(false, 0)).starts_with("No room: n1: 3 MiB"));
        assert_eq!(
            does(serde_json::from_str(r#"{"do":"later"}"#).ok().as_ref()),
            "nothing by itself: it says that you take it up"
        );
    }
}
