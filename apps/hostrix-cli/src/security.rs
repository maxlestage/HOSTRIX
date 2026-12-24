//! `hostrix audit`: who did what. `hostrix vulnerabilities`, `hostrix sbom`
//! and `hostrix provenance`: what the applications are made of.

use clap::Subcommand;
use hostrix_sdk::Client;
use hostrix_sdk::models::{AppVulnerabilities, AuditEntry};

use crate::{Done, Failure, Out, WRONG, or_dash, table};

/// What to do about the vulnerabilities of an application.
#[derive(Debug, Subcommand)]
pub enum Vulnerabilities {
    /// Looks them up now, without waiting for the night.
    Look {
        /// The application.
        app: String,
    },
    /// The application lives with one, for a time: it is no longer told.
    Accept {
        /// The application.
        app: String,
        /// The vulnerability, like `CVE-2021-44906` or `GHSA-…`.
        advisory: String,
        /// Why.
        #[arg(long)]
        reason: String,
        /// For how many days.
        #[arg(long, default_value_t = 90)]
        days: i64,
    },
    /// It no longer does.
    Refuse {
        /// The application.
        app: String,
        /// The vulnerability.
        advisory: String,
    },
}

fn shown(all: &AppVulnerabilities) -> String {
    let mut text = String::new();
    if all.source.is_none() {
        text.push_str("Nobody is asked: `[security] vulnerabilities` is \"off\" on this server.\n");
    }
    if all.environments.is_empty() {
        text.push_str("Nothing runs.\n");
    }
    for environment in &all.environments {
        let name = &environment.environment;
        let state = match (environment.parts, &environment.looked_at) {
            (None, _) => "its libraries are read at its next deployment".to_owned(),
            (Some(0), _) => "no lock file names its libraries".to_owned(),
            (Some(parts), None) => format!("{parts} libraries, not looked up yet"),
            (Some(parts), Some(at)) => format!(
                "{} known in {parts} libraries, on {}",
                environment.vulnerabilities.len(),
                at.format("%Y-%m-%d")
            ),
        };
        text.push_str(&format!("{name}: {state}\n"));
        if environment.vulnerabilities.is_empty() {
            continue;
        }
        let rows: Vec<_> = environment
            .vulnerabilities
            .iter()
            .map(|one| {
                let waived = one.waived.as_ref();
                vec![
                    one.advisory.rating.clone(),
                    format!("{} {}", one.part.name, one.part.version),
                    or_dash(one.fixed.as_deref()),
                    one.advisory.id.clone(),
                    or_dash(
                        waived
                            .map(|w| w.until.format("%Y-%m-%d").to_string())
                            .as_deref(),
                    ),
                    one.advisory.summary.clone(),
                ]
            })
            .collect();
        let columns = [
            "RATING",
            "LIBRARY",
            "FIXED IN",
            "NAME",
            "ACCEPTED UNTIL",
            "WHAT",
        ];
        text.push_str(&table(&columns, &rows));
    }
    text
}

/// The vulnerabilities of `app`, or how many each application has.
pub async fn vulnerabilities(
    hostrix: &Client,
    out: &Out,
    app: Option<String>,
    action: Option<Vulnerabilities>,
) -> Done {
    match (action, app) {
        (Some(Vulnerabilities::Look { app }), _) => {
            out.show(&hostrix.look_vulnerabilities_up(&app).await?, shown)
        }
        (
            Some(Vulnerabilities::Accept {
                app,
                advisory,
                reason,
                days,
            }),
            _,
        ) => {
            let waiver = hostrix.waive_vulnerability(&app, &advisory, &reason, days);
            out.show(&waiver.await?, |waiver| {
                let until = waiver.until.format("%Y-%m-%d");
                format!("{app} lives with {} until {until}\n", waiver.advisory)
            })
        }
        (Some(Vulnerabilities::Refuse { app, advisory }), _) => {
            hostrix.unwaive_vulnerability(&app, &advisory).await?;
            out.show(&serde_json::json!({ "removed": advisory }), |_| {
                format!("{app} no longer lives with {advisory}\n")
            })
        }
        (None, Some(app)) => out.show(&hostrix.vulnerabilities(&app).await?, shown),
        (None, None) => out.show(&hostrix.all_vulnerabilities().await?, |apps| {
            if apps.is_empty() {
                return "No application.\n".into();
            }
            let columns = [
                "APP",
                "CRITICAL",
                "HIGH",
                "MEDIUM",
                "LOW",
                "UNKNOWN",
                "ACCEPTED",
                "LOOKED UP",
            ];
            let rows: Vec<_> = apps
                .iter()
                .map(|app| {
                    let mut row = vec![app.name.clone()];
                    for rating in ["critical", "high", "medium", "low", "unknown"] {
                        row.push(app.counts.get(rating).copied().unwrap_or(0).to_string());
                    }
                    row.push(app.waived.to_string());
                    let at = app.looked_at.map(|at| at.format("%Y-%m-%d").to_string());
                    row.push(or_dash(at.as_deref()));
                    row
                })
                .collect();
            table(&columns, &rows)
        }),
    }
}

/// A document of a build, as it is.
pub fn document(document: &serde_json::Value, out: &Out) -> Done {
    out.show(document, |document| format!("{document:#}\n"))
}

fn entry(entry: &AuditEntry) -> Vec<String> {
    let actor = entry.actor.as_object().and_then(|a| a.iter().next());
    let actor = actor.map(|(kind, who)| format!("{kind} {}", who.as_str().unwrap_or("?")));
    vec![
        entry.seq.to_string(),
        entry.at.format("%Y-%m-%d %H:%M:%S").to_string(),
        entry.action.clone(),
        or_dash(entry.target.as_deref()),
        or_dash(actor.as_deref()),
        or_dash(entry.ip.as_deref()),
    ]
}

const ENTRY: [&str; 6] = ["N", "WHEN (UTC)", "WHAT", "TO", "WHO", "FROM"];

/// The audit log of the server, or those of its regions.
pub async fn audit(
    hostrix: &Client,
    out: &Out,
    action: Option<String>,
    region: Option<String>,
    before: Option<i64>,
    limit: u64,
) -> Done {
    let action = action.as_deref();
    let Some(region) = region else {
        let list = hostrix.audit(action, before, limit).await?;
        return out.show(&list, |list| {
            table(&ENTRY, &list.iter().map(entry).collect::<Vec<_>>())
        });
    };
    let cluster = Some(region.as_str()).filter(|name| !name.is_empty());
    let list = hostrix.collected_audit(cluster, action, before, limit);
    out.show(&list.await?, |list| {
        if list.is_empty() {
            return "Nothing collected: a region gives its log with `[region] audit = true`.\n"
                .into();
        }
        let rows = list.iter().map(|one| {
            let mut row = vec![one.id.to_string(), one.cluster.clone()];
            row.extend(entry(&one.entry));
            row
        });
        table(
            &[&["ID", "SERVER"][..], &ENTRY].concat(),
            &rows.collect::<Vec<_>>(),
        )
    })
}

/// How far the audit logs were collected and sent on.
pub async fn collection(hostrix: &Client, out: &Out) -> Done {
    out.show(&hostrix.audit_collection().await?, |all| {
        let mut text = match &all.forward {
            None => "Sent nowhere: `[audit] forward_url` says no address.\n".to_owned(),
            Some(forward) => {
                let mut text = format!(
                    "Sent to {}: up to entry {}, {} waiting\n",
                    forward.to, forward.upto, forward.waiting
                );
                if let Some((since, why)) = &forward.failing {
                    let since = since.format("%Y-%m-%d %H:%M UTC");
                    text.push_str(&format!("It does not go since {since}: {why}\n"));
                }
                text
            }
        };
        if let Some(key) = &all.key {
            text.push_str(&format!("Signed with the key {}:\n{}", key.id, key.pem));
        }
        for region in &all.regions {
            text.push_str(&format!(
                "{}: collected up to entry {}, on {}\n",
                region.cluster,
                region.upto,
                region.at.format("%Y-%m-%d %H:%M UTC")
            ));
        }
        text
    })
}

/// What the installation asks of itself, and who does not follow it.
pub async fn compliance(hostrix: &Client, out: &Out, look: bool) -> Done {
    let rules = if look {
        hostrix.look_at_compliance().await?
    } else {
        hostrix.compliance().await?
    };
    out.show(&rules, |rules| {
        if rules.is_empty() {
            return "Nothing is asked: `[compliance]` says no rule.\n".into();
        }
        let mut text = String::new();
        for rule in rules {
            let since = rule
                .since
                .map(|at| at.format(" since %Y-%m-%d").to_string());
            let since = since.unwrap_or_default();
            text.push_str(&format!("{}{since}: {}\n", rule.state, rule.wanted));
            for finding in &rule.findings {
                let sure = if finding.sure { "" } else { "not known: " };
                text.push_str(&format!("  {}: {sure}{}\n", finding.subject, finding.why));
            }
        }
        text
    })?;
    match rules.iter().filter(|rule| rule.state == "failing").count() {
        0 => Ok(()),
        failing => Err(Failure {
            code: WRONG,
            message: format!("{failing} rule(s) not followed"),
        }),
    }
}

/// What was unusual in the audit log; `expected`: that one was.
pub async fn anomalies(hostrix: &Client, out: &Out, all: bool, expected: Option<i64>) -> Done {
    if let Some(id) = expected {
        let seen = hostrix.answer_anomaly(id, true).await?;
        return out.show(&seen, |seen| format!("Expected: {}\n", seen.message));
    }
    out.show(&hostrix.anomalies(!all).await?, |seen| {
        if seen.is_empty() {
            return "Nothing unusual.\n".into();
        }
        let row = |one: &hostrix_sdk::models::Anomaly| {
            vec![
                one.id.to_string(),
                one.at.format("%Y-%m-%d %H:%M").to_string(),
                one.level.clone(),
                one.state.clone(),
                one.message.clone(),
            ]
        };
        let rows: Vec<Vec<String>> = seen.iter().map(row).collect();
        table(&["NUMBER", "WHEN (UTC)", "LEVEL", "STATE", "WHAT"], &rows)
    })
}

/// What to do about a security incident.
#[derive(Debug, Subcommand)]
pub enum Incidents {
    /// Opens one by hand.
    Open {
        /// What happened.
        title: String,
        /// The e-mail address of the account it is about.
        #[arg(long)]
        account: Option<String>,
    },
    /// Does what is proposed.
    Approve {
        /// The incident.
        incident: i64,
        /// The number of the measure.
        measure: i64,
    },
    /// Does not.
    Refuse {
        /// The incident.
        incident: i64,
        /// The number of the measure.
        measure: i64,
    },
    /// Gives a locked account back.
    Undo {
        /// The incident.
        incident: i64,
        /// The number of the measure.
        measure: i64,
    },
    /// It is over.
    Close {
        /// The incident.
        incident: i64,
        /// What it was.
        cause: String,
    },
}

fn whole(incident: &hostrix_sdk::models::SecurityIncident) -> String {
    let mut text = format!("{} ({}): {}\n", incident.id, incident.state, incident.title);
    if let Some(account) = &incident.account {
        text.push_str(&format!("Account: {account}\n"));
    }
    if let Some(sure) = incident.confidence {
        text.push_str(&format!("An attack: {sure}% sure\n"));
    }
    if let Some(cause) = &incident.cause {
        text.push_str(&format!("It was: {cause}\n"));
    }
    for moment in &incident.timeline {
        let at = moment.at.format("%Y-%m-%d %H:%M");
        text.push_str(&format!("  {at}  {}\n", moment.what));
    }
    for one in &incident.measures {
        text.push_str(&format!(
            "\nMeasure {}, {}: {}\n",
            one.id, one.state, one.measure
        ));
        match &one.outcome {
            Some(outcome) => text.push_str(&format!("  {outcome}\n")),
            None => text.push_str(&format!(
                "  Why: {}\n  Costs: {}\n  Back: {}\n  Until: {} UTC\n",
                one.why,
                one.costs,
                one.undone,
                one.expires_at.format("%Y-%m-%d %H:%M")
            )),
        }
    }
    text
}

/// The security incidents, or what `action` does about one.
pub async fn incidents(
    hostrix: &Client,
    out: &Out,
    number: Option<i64>,
    all: bool,
    action: Option<Incidents>,
) -> Done {
    let answer = async |incident, measure, decision: &str| {
        let answered = hostrix.answer_security_measure(incident, measure, decision);
        out.show(&answered.await?, whole)
    };
    match (action, number) {
        (Some(Incidents::Open { title, account }), _) => {
            let made = hostrix.open_security_incident(&title, account.as_deref());
            out.show(&made.await?, whole)
        }
        (Some(Incidents::Approve { incident, measure }), _) => {
            answer(incident, measure, "approve").await
        }
        (Some(Incidents::Refuse { incident, measure }), _) => {
            answer(incident, measure, "refuse").await
        }
        (Some(Incidents::Undo { incident, measure }), _) => answer(incident, measure, "undo").await,
        (Some(Incidents::Close { incident, cause }), _) => {
            let over = hostrix.close_security_incident(incident, &cause);
            out.show(&over.await?, whole)
        }
        (None, Some(number)) => out.show(&hostrix.security_incident(number).await?, whole),
        (None, None) => out.show(&hostrix.security_incidents(!all).await?, |incidents| {
            if incidents.is_empty() {
                return "No security incident.\n".into();
            }
            let row = |one: &hostrix_sdk::models::SecurityIncident| {
                let waits = one.measures.iter().filter(|m| m.state == "asked").count();
                vec![
                    one.id.to_string(),
                    one.opened_at.format("%Y-%m-%d %H:%M").to_string(),
                    one.state.clone(),
                    or_dash(one.account.as_deref()),
                    waits.to_string(),
                    one.title.clone(),
                ]
            };
            let rows: Vec<Vec<String>> = incidents.iter().map(row).collect();
            let head = [
                "NUMBER",
                "OPENED (UTC)",
                "STATE",
                "ACCOUNT",
                "TO ANSWER",
                "WHAT",
            ];
            table(&head, &rows)
        }),
    }
}
