//! A report to take away: what the applications used and what went wrong
//! over a period, in a form that opens elsewhere.
//!
//! - `GET /v1/report?days=&format=&section=`: the last `days` (30 by
//!   default, 1 to 730) as JSON, as Markdown (`format=markdown`) or as CSV
//!   (`format=csv`; `section=apps`, the default, or `section=incidents`).
//!
//! For each application the caller may see the metrics of: the hours
//! measured, its processor, memory and instances, its requests, errors,
//! availability and time to answer, how many incidents it had, and what
//! would be lost of it ([`crate::recovery`]). Then
//! the incidents themselves, those of the server included for who sees the
//! whole installation.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use hostrix_backup::Recovery;
use hostrix_contracts::prelude::*;
use hostrix_database::models::IncidentRecord;
use hostrix_metrics::{Step, UsagePoint, usage};
use hostrix_permissions::{Permission, Place};
use paquets::vitesse::{App, IntoResponse, Json, Request, Response};
use serde::Serialize;

use crate::auth::require_somewhere;
use crate::{ApiError, state};

/// What one application did over the period.
#[derive(Debug, Serialize)]
struct AppReport {
    /// Its name.
    app: String,
    /// What it used; null when the hours of use are not kept, or when
    /// nothing was kept of it.
    usage: Option<UsagePoint>,
    /// Its incidents going on in the period.
    incidents: usize,
    /// Among them, the critical ones.
    critical: usize,
    /// How long they lasted within the period, in seconds.
    incident_secs: i64,
    /// What would be lost of it, and how long it would take to be back;
    /// null without a backup destination.
    recovery: Option<Recovery>,
}

/// One incident of the period.
#[derive(Debug, Serialize)]
struct IncidentLine {
    id: i64,
    subject: String,
    /// The application it was about, if any.
    app: Option<String>,
    level: String,
    fault: String,
    message: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    /// How long it lasted within the period, in seconds.
    secs: i64,
    how: Option<String>,
}

/// The report.
#[derive(Debug, Serialize)]
struct Report {
    days: i64,
    /// From when: the start of the first day (UTC).
    since: DateTime<Utc>,
    /// Until when: the end of the hour under way.
    until: DateTime<Utc>,
    /// Whether the hours of use are kept on this server.
    usage_kept: bool,
    /// What would be lost of the server, for who sees all of it.
    recovery: Option<Recovery>,
    apps: Vec<AppReport>,
    incidents: Vec<IncidentLine>,
}

/// How long `incident` went on from `since` to `until`, in seconds.
fn within(incident: &IncidentRecord, since: DateTime<Utc>, until: DateTime<Utc>) -> i64 {
    let from = incident.started_at.max(since);
    let to = incident.ended_at.unwrap_or(until).min(until);
    (to - from).num_seconds().max(0)
}

async fn gather(req: &Request, days: i64) -> Result<Report, ApiError> {
    let caller = require_somewhere(req, Permission::ViewMetrics).await?;
    let stores = &state(req).stores;
    let now = Utc::now();
    let since = usage::day_of(now) - chrono::Duration::days(days - 1);
    let until = usage::hour_of(now) + chrono::Duration::hours(1);
    let everything = caller
        .access
        .allows(Permission::ViewMetrics, &Place::INSTALLATION);
    let visible: Vec<_> = stores
        .apps()
        .list()
        .await?
        .into_iter()
        .filter(|app| {
            caller
                .access
                .allows(Permission::ViewMetrics, &Place::app(app.id))
        })
        .collect();
    let all = stores.incidents().between(since, now).await?;
    let metrics = state(req).metrics.clone();
    let backups = state(req).backups.clone();
    let recovery = match &backups {
        Some(own) if everything => Some(own.recovery(None, days).await?),
        _ => None,
    };
    let mut usage_kept = false;
    let mut apps = Vec::new();
    for app in &visible {
        let used = match &metrics {
            Some(metrics) => metrics.usage(app.id, since, until, Step::Day).await?,
            None => None,
        };
        usage_kept |= used.is_some();
        let theirs: Vec<&IncidentRecord> = all.iter().filter(|i| i.app == Some(app.id)).collect();
        apps.push(AppReport {
            app: app.name.clone(),
            usage: used.and_then(|history| history.total),
            incidents: theirs.len(),
            critical: theirs.iter().filter(|i| i.level == "critical").count(),
            incident_secs: theirs.iter().map(|i| within(i, since, now)).sum(),
            recovery: match &backups {
                Some(own) => Some(own.recovery(Some(app.id), days).await?),
                None => None,
            },
        });
    }
    let incidents = all
        .iter()
        .filter_map(|incident| {
            let app = match incident.app {
                Some(id) => Some(visible.iter().find(|app| app.id == id)?.name.clone()),
                // Of the server: for who sees all of it.
                None if everything => None,
                None => return None,
            };
            Some(IncidentLine {
                id: incident.id,
                subject: incident.subject.clone(),
                app,
                level: incident.level.clone(),
                fault: incident.fault.clone(),
                message: incident.message.clone(),
                started_at: incident.started_at,
                ended_at: incident.ended_at,
                secs: within(incident, since, now),
                how: incident.how.clone(),
            })
        })
        .collect();
    Ok(Report {
        days,
        since,
        until,
        usage_kept,
        recovery,
        apps,
        incidents,
    })
}

/// A field of a CSV line: quoted when it must be, and never read as a
/// formula by a spreadsheet.
fn field(text: &str) -> String {
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn number<T: ToString>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn rounded(value: f64) -> String {
    format!("{value:.1}")
}

const MIB: u64 = 1 << 20;

const APPS_HEADER: &str = "app,hours,instances_max,cpu_percent_avg,cpu_percent_max,memory_mib_avg,\
memory_mib_max,disk_mib,requests,errors,unanswered,availability_percent,p95_ms,incidents,critical,\
incident_secs,rpo_objective_hours,rpo_worst_secs,rto_objective_minutes,rto_last_secs";

/// The applications, a line each.
fn apps_csv(report: &Report) -> String {
    let mut out = format!("{APPS_HEADER}\n");
    for app in &report.apps {
        let used = app.usage.as_ref();
        let cells = [
            field(&app.app),
            number(used.map(|u| u.hours)),
            number(used.map(|u| u.instances_max)),
            number(used.map(|u| rounded(u.cpu_percent_avg))),
            number(used.map(|u| rounded(u.cpu_percent_max))),
            number(used.map(|u| u.memory_bytes_avg / MIB)),
            number(used.map(|u| u.memory_bytes_max / MIB)),
            number(used.map(|u| u.disk_bytes / MIB)),
            number(used.map(|u| u.requests)),
            number(used.map(|u| u.errors)),
            number(used.map(|u| u.unanswered)),
            number(
                used.and_then(|u| u.availability_percent)
                    .map(|a| format!("{a:.3}")),
            ),
            number(used.and_then(|u| u.p95_ms)),
            app.incidents.to_string(),
            app.critical.to_string(),
            app.incident_secs.to_string(),
            number(app.recovery.as_ref().and_then(|r| r.rpo.objective_hours)),
            number(app.recovery.as_ref().and_then(|r| r.rpo.worst_secs)),
            number(app.recovery.as_ref().and_then(|r| r.rto.objective_minutes)),
            number(app.recovery.as_ref().and_then(|r| r.rto.last_secs)),
        ];
        let _ = writeln!(out, "{}", cells.join(","));
    }
    out
}

/// The incidents, a line each.
fn incidents_csv(report: &Report) -> String {
    let mut out = "id,subject,app,level,fault,started_at,ended_at,secs,how,message\n".to_owned();
    for incident in &report.incidents {
        let cells = [
            incident.id.to_string(),
            field(&incident.subject),
            field(incident.app.as_deref().unwrap_or("")),
            field(&incident.level),
            field(&incident.fault),
            incident.started_at.to_rfc3339(),
            number(incident.ended_at.map(|at| at.to_rfc3339())),
            incident.secs.to_string(),
            field(incident.how.as_deref().unwrap_or("")),
            field(&incident.message),
        ];
        let _ = writeln!(out, "{}", cells.join(","));
    }
    out
}

/// A cell of a Markdown table.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn lasted(secs: i64) -> String {
    match secs {
        s if s >= 3600 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        s if s >= 60 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// One line of the recovery; what goes over its objective says so.
fn recovery_line(one: &Recovery) -> String {
    let measure = |secs: Option<i64>, allowed: Option<i64>| match secs {
        None => "not measured".to_owned(),
        Some(secs) if allowed.is_some_and(|allowed| secs > allowed) => {
            format!("**{}, over**", lasted(secs))
        }
        Some(secs) => lasted(secs),
    };
    let allowed = |value: Option<i64>, unit: &str| {
        value.map_or_else(|| "-".to_owned(), |value| format!("{value} {unit}"))
    };
    format!(
        "| {} | {} | {} | {} | {} |",
        cell(one.app.as_deref().unwrap_or("(the server)")),
        measure(
            one.rpo.worst_secs,
            one.rpo.objective_hours.map(|hours| hours * 3600)
        ),
        allowed(one.rpo.objective_hours, "h"),
        measure(
            one.rto.last_secs,
            one.rto.objective_minutes.map(|minutes| minutes * 60)
        ),
        allowed(one.rto.objective_minutes, "min"),
    )
}

/// The report, to read.
fn markdown(report: &Report) -> String {
    let day = |at: DateTime<Utc>| at.format("%Y-%m-%d").to_string();
    let mut out = format!(
        "# HOSTRIX report\n\nFrom {} to {} ({} day(s), UTC).\n\n## Applications\n\n",
        day(report.since),
        day(report.until - chrono::Duration::seconds(1)),
        report.days
    );
    if !report.usage_kept {
        out.push_str(
            "The hours of use are not kept on this server: only the incidents are known.\n\n",
        );
    }
    out.push_str(
        "| Application | Hours | CPU avg / max (%) | Memory avg / max (MiB) | Requests | Errors | Availability | p95 (ms) | Incidents |\n\
         | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
    );
    for app in &report.apps {
        let line = match &app.usage {
            Some(u) => format!(
                "| {} | {} | {} / {} | {} / {} | {} | {} | {} | {} | {} |",
                cell(&app.app),
                u.hours,
                rounded(u.cpu_percent_avg),
                rounded(u.cpu_percent_max),
                u.memory_bytes_avg / MIB,
                u.memory_bytes_max / MIB,
                u.requests,
                u.errors,
                u.availability_percent
                    .map_or("-".to_owned(), |a| format!("{a:.3} %")),
                u.p95_ms.map_or("-".to_owned(), |ms| ms.to_string()),
                app.incidents,
            ),
            None => format!(
                "| {} | - | - | - | - | - | - | - | {} |",
                cell(&app.app),
                app.incidents
            ),
        };
        let _ = writeln!(out, "{line}");
    }
    if report.apps.is_empty() {
        out.push_str("| (none) | | | | | | | | |\n");
    }
    out.push_str("\n## Recovery\n\n");
    let measured: Vec<&Recovery> = report
        .recovery
        .iter()
        .chain(report.apps.iter().filter_map(|app| app.recovery.as_ref()))
        .collect();
    if measured.is_empty() {
        out.push_str("No backup destination is configured: nothing would come back.\n");
    } else {
        out.push_str(
            "What could have been lost at worst over the period, and how long the last restore \
             took, against what is allowed.\n\n\
             | What | Lost at worst | Allowed (RPO) | Last restore | Allowed (RTO) |\n\
             | --- | ---: | ---: | ---: | ---: |\n",
        );
        for one in measured {
            let _ = writeln!(out, "{}", recovery_line(one));
        }
    }
    out.push_str("\n## Incidents\n\n");
    if report.incidents.is_empty() {
        out.push_str("None in the period.\n");
    } else {
        out.push_str("| Started (UTC) | Lasted | Level | What | Message | Ended by |\n| --- | ---: | --- | --- | --- | --- |\n");
        for incident in &report.incidents {
            let _ = writeln!(
                out,
                "| {} | {}{} | {} | {} | {} | {} |",
                incident.started_at.format("%Y-%m-%d %H:%M"),
                lasted(incident.secs),
                if incident.ended_at.is_none() {
                    ", going on"
                } else {
                    ""
                },
                cell(&incident.level),
                cell(&incident.subject),
                cell(&incident.message),
                cell(incident.how.as_deref().unwrap_or("-")),
            );
        }
    }
    out
}

async fn report(req: Request) -> Result<Response, ApiError> {
    let days = match req.query("days") {
        None => 30,
        Some(text) => text
            .parse::<i64>()
            .ok()
            .filter(|days| (1..=730).contains(days))
            .ok_or_else(|| HostrixError::invalid("`days` is a number from 1 to 730"))?,
    };
    let format = req
        .query("format")
        .map_or("json".to_owned(), |f| f.into_owned());
    let section = req
        .query("section")
        .map_or("apps".to_owned(), |s| s.into_owned());
    if !matches!(format.as_str(), "json" | "csv" | "markdown") {
        return Err(HostrixError::invalid("`format` is json, csv or markdown").into());
    }
    if !matches!(section.as_str(), "apps" | "incidents") {
        return Err(HostrixError::invalid("`section` is apps or incidents").into());
    }
    let report = gather(&req, days).await?;
    let stamp = Utc::now().format("%Y-%m-%d");
    Ok(match format.as_str() {
        "csv" => Response::new()
            .content_type("text/csv; charset=utf-8")
            .attachment(&format!("hostrix-{section}-{stamp}.csv"))
            .send(if section == "incidents" {
                incidents_csv(&report)
            } else {
                apps_csv(&report)
            }),
        "markdown" => Response::new()
            .content_type("text/markdown; charset=utf-8")
            .attachment(&format!("hostrix-report-{stamp}.md"))
            .send(markdown(&report)),
        _ => Json(report).into_response(),
    })
}

/// Adds the route of the report.
pub fn routes(app: &mut App) {
    app.get("/v1/report", report)
        .doc(crate::openapi::operation("GET", "/v1/report"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_never_breaks_a_line_nor_runs_in_a_spreadsheet() {
        assert_eq!(field("shop"), "shop");
        assert_eq!(field("a, b"), "\"a, b\"");
        assert_eq!(field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(field("two\nlines"), "\"two\nlines\"");
        assert_eq!(field("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(field("+1"), "'+1");
        assert_eq!(field("-1,5"), "\"'-1,5\"");
        assert_eq!(field("@cmd"), "'@cmd");
        assert_eq!(cell("a | b\nc"), "a \\| b c");
        assert_eq!(
            (lasted(42), lasted(125), lasted(7384)),
            ("42 s".into(), "2 min".into(), "2 h 3 min".into())
        );
    }
}
