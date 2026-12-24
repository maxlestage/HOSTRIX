//! `hostrix vulnerabilities`, `hostrix sbom` and `hostrix provenance`: what
//! the applications are made of.

use clap::Subcommand;
use hostrix_sdk::Client;
use hostrix_sdk::models::AppVulnerabilities;

use crate::{Done, Out, or_dash, table};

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
