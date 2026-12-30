//! A page that says to everybody, without an account, how some applications
//! of an organisation go.
//!
//! - `GET /v1/organizations/:org/status-pages`: its pages, and the
//!   applications that may be on one.
//! - `PUT /v1/organizations/:org/status-pages/:page` `{title?, apps, notice?}`:
//!   writes one.
//! - `DELETE /v1/organizations/:org/status-pages/:page`: removes it.
//! - `GET /status/:page`: the page, in the language of who reads it.
//!
//! Of an incident, it says when and how bad: never what was seen, which is for
//! those who repair it.

use std::fmt::Write as _;

use chrono::{DateTime, Duration, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::{IncidentRecord, StatusPage};
use hostrix_permissions::Permission;
use paquets::vitesse::{App, IntoResponse as _, Json, Request, Response};
use serde::{Deserialize, Serialize};

use crate::auth::body;
use crate::organizations::{audit, on_org};
use crate::{ApiError, state};

/// How many days it says.
const DAYS: i64 = 30;
/// The most applications on a page.
const MOST: usize = 50;
/// The most of its past incidents.
const PAST: usize = 20;
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'";

/// An application of a page, as it is kept and said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Shown {
    /// Its name; its id where it is kept.
    app: String,
    /// How it is called there; its name, unless said.
    #[serde(default)]
    title: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageBody {
    #[serde(default)]
    title: String,
    apps: Vec<Shown>,
    notice: Option<String>,
}

#[derive(Debug, Serialize)]
struct PageView {
    name: String,
    title: String,
    path: String,
    apps: Vec<Shown>,
    notice: Option<String>,
    noticed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct PagesView {
    pages: Vec<PageView>,
    /// The applications of the organisation, by name.
    apps: Vec<String>,
}

fn short(what: &str, text: &str, most: usize) -> HostrixResult<String> {
    let text = text.trim();
    let odd = |c: char| c.is_control() && c != '\n';
    if text.chars().count() > most || text.chars().any(odd) {
        return Err(HostrixError::invalid(format!(
            "{what}: {most} characters at most"
        )));
    }
    Ok(text.to_owned())
}

/// The applications of `organization`: their names, by id.
async fn apps_of(
    req: &Request,
    organization: OrganizationId,
) -> HostrixResult<Vec<(AppId, String)>> {
    let stores = &state(req).stores;
    let mut all = Vec::new();
    for home in stores.organizations().apps_of(organization).await? {
        all.push((home.app, stores.apps().get(home.app).await?.name));
    }
    all.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(all)
}

fn kept(page: &StatusPage) -> Vec<Shown> {
    serde_json::from_str(&page.apps).unwrap_or_default()
}

async fn views(req: &Request, organization: OrganizationId) -> Result<Json<PagesView>, ApiError> {
    let apps = apps_of(req, organization).await?;
    let pages = state(req).stores.organizations();
    let pages = pages.status_pages(organization).await?.into_iter();
    let view = |page: StatusPage| PageView {
        path: format!("/status/{}", page.name),
        // Those deleted or moved elsewhere are no longer there.
        apps: kept(&page)
            .into_iter()
            .filter_map(|one| {
                let (_, name) = apps.iter().find(|(id, _)| id.to_string() == one.app)?;
                Some(Shown {
                    app: name.clone(),
                    title: one.title,
                })
            })
            .collect(),
        name: page.name,
        title: page.title,
        notice: page.notice,
        noticed_at: page.noticed_at,
    };
    Ok(Json(PagesView {
        pages: pages.map(view).collect(),
        apps: apps.iter().map(|(_, name)| name.clone()).collect(),
    }))
}

async fn list(req: Request) -> Result<Json<PagesView>, ApiError> {
    let (_, organization) = on_org(&req, Permission::ViewApps).await?;
    views(&req, organization.id).await
}

async fn write(req: Request) -> Result<Json<PagesView>, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let input: PageBody = body(&req).await?;
    let known = apps_of(&req, organization.id).await?;
    if input.apps.is_empty() || input.apps.len() > MOST {
        return Err(
            HostrixError::invalid(format!("a page says how 1 to {MOST} applications go")).into(),
        );
    }
    let mut apps: Vec<Shown> = Vec::new();
    for one in &input.apps {
        let found = known.iter().find(|(_, name)| *name == one.app);
        let (id, _) = found.ok_or_else(|| {
            HostrixError::invalid(format!(
                "{} is not an application of {}",
                one.app, organization.name
            ))
        })?;
        let app = id.to_string();
        if !apps.iter().any(|there| there.app == app) {
            let title = short("the name of an application", &one.title, 80)?;
            apps.push(Shown { app, title });
        }
    }
    let stores = &state(&req).stores;
    let name = req.param("page").unwrap_or_default().to_owned();
    let notice = short(
        "what is said",
        input.notice.as_deref().unwrap_or_default(),
        1000,
    )?;
    let notice = Some(notice).filter(|notice| !notice.is_empty());
    let before = stores.organizations().status_page(&name).await?;
    // The same words: since they were first said.
    let since = before
        .filter(|page| page.notice == notice)
        .and_then(|page| page.noticed_at);
    let page = StatusPage {
        organization: organization.id,
        title: input.title.trim().to_owned(),
        apps: serde_json::to_string(&apps).map_err(|e| HostrixError::other(e.to_string()))?,
        noticed_at: notice.as_ref().map(|_| since.unwrap_or(stores.now())),
        notice,
        updated_at: stores.now(),
        name,
    };
    let said = serde_json::json!({
        "page": page.name,
        "title": page.title,
        "apps": input.apps,
        "notice": page.notice,
    });
    stores.organizations().set_status_page(page).await?;
    let who = caller.who.user.id;
    audit(&req, who, "organization.status_page", &organization, said).await;
    views(&req, organization.id).await
}

async fn remove(req: Request) -> Result<Json<PagesView>, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ManageApps).await?;
    let name = req.param("page").unwrap_or_default();
    let organizations = state(&req).stores.organizations();
    let there = organizations.status_page(name).await?;
    if there.is_none_or(|page| page.organization != organization.id) {
        return Err(HostrixError::not_found("page", name).into());
    }
    organizations.forget_status_page(name).await?;
    let said = serde_json::json!({ "page": name });
    let who = caller.who.user.id;
    let action = "organization.status_page.remove";
    audit(&req, who, action, &organization, said).await;
    views(&req, organization.id).await
}

/// How an application goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Fine,
    Never,
    Works,
    Trouble,
    Down,
}

/// The words of the page, in the languages it speaks.
struct Words {
    lang: &'static str,
    all_fine: &'static str,
    not_all: &'static str,
    states: [&'static str; 5],
    days: &'static str,
    up: &'static str,
    past: &'static str,
    none: &'static str,
    going_on: &'static str,
    minutes: &'static str,
    at: &'static str,
}

const WORDS: [Words; 3] = [
    Words {
        lang: "en",
        all_fine: "Everything works.",
        not_all: "Not everything works.",
        states: [
            "Works",
            "Not online yet",
            "Closed for works",
            "In trouble",
            "Down",
        ],
        days: "The last 30 days",
        up: "up",
        past: "Past incidents",
        none: "None in the last 30 days.",
        going_on: "still going on",
        minutes: "min",
        at: "Times are in UTC. Renewed every minute, last at",
    },
    Words {
        lang: "fr",
        all_fine: "Tout fonctionne.",
        not_all: "Tout ne fonctionne pas.",
        states: [
            "Fonctionne",
            "Pas encore en ligne",
            "Fermé pour travaux",
            "En difficulté",
            "En panne",
        ],
        days: "Les 30 derniers jours",
        up: "en ligne",
        past: "Incidents passés",
        none: "Aucun ces 30 derniers jours.",
        going_on: "toujours en cours",
        minutes: "min",
        at: "Les heures sont en UTC. Page renouvelée chaque minute, la dernière fois à",
    },
    Words {
        lang: "es",
        all_fine: "Todo funciona.",
        not_all: "No todo funciona.",
        states: [
            "Funciona",
            "Aún no en línea",
            "Cerrado por obras",
            "Con dificultades",
            "Caído",
        ],
        days: "Los últimos 30 días",
        up: "en línea",
        past: "Incidentes pasados",
        none: "Ninguno en los últimos 30 días.",
        going_on: "aún en curso",
        minutes: "min",
        at: "Las horas están en UTC. Se renueva cada minuto, la última vez a las",
    },
];

/// The words for who prefers `accept` (`Accept-Language`).
fn words(accept: &str) -> &'static Words {
    let mut best = (&WORDS[0], 0.0_f32);
    for item in accept.split(',').take(20) {
        let mut parts = item.split(';');
        let tag = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        let mut parts = parts.filter_map(|part| part.trim().strip_prefix("q=")?.parse().ok());
        let weight = parts.next().unwrap_or(1.0);
        let primary = tag.split('-').next().unwrap_or_default();
        if let Some(words) = WORDS.iter().find(|words| words.lang == primary)
            && weight > best.1
        {
            best = (words, weight);
        }
    }
    best.0
}

/// `text`, that no page can take for its own.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn level(incident: &IncidentRecord) -> State {
    match incident.level.as_str() {
        "critical" => State::Down,
        _ => State::Trouble,
    }
}

/// How long `incidents` lasted between `since` and `now`, those at once
/// counted once.
fn lasted(incidents: &[&IncidentRecord], since: DateTime<Utc>, now: DateTime<Utc>) -> Duration {
    let mut spans: Vec<(DateTime<Utc>, DateTime<Utc>)> = incidents
        .iter()
        .map(|one| (one.started_at.max(since), one.ended_at.unwrap_or(now)))
        .filter(|(from, to)| to > from)
        .collect();
    spans.sort();
    let mut total = Duration::zero();
    let mut reached = since;
    for (from, to) in spans {
        if to > reached {
            total += to - from.max(reached);
            reached = to;
        }
    }
    total
}

/// An application, as the page says it.
struct Line {
    title: String,
    state: State,
    /// Since when it is counted.
    since: DateTime<Utc>,
    incidents: Vec<IncidentRecord>,
}

fn html(page: &StatusPage, lines: &[Line], words: &Words, now: DateTime<Utc>) -> String {
    let mut out = String::new();
    let title = escaped(&page.title);
    let _ = write!(
        out,
        "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <meta http-equiv=\"refresh\" content=\"60\"><title>{title}</title><style>\
         body{{margin:0;font:1rem/1.5 system-ui,sans-serif}}\
         main{{padding:1.5rem 1rem;max-width:42rem;margin:auto;overflow-wrap:anywhere}}\
         h1{{font-size:1.5rem;margin:0 0 1rem}}h2{{font-size:1.1rem;margin:2rem 0 .5rem}}\
         .now{{padding:.75rem 1rem;border-radius:.5rem;color:#fff;font-weight:600}}\
         .said{{border-left:.25rem solid #b45309;padding:.25rem 1rem;margin:1rem 0;\
         white-space:pre-line}}\
         .app{{padding:.75rem 0;border-bottom:1px solid #8884}}\
         .app p{{display:flex;flex-wrap:wrap;gap:0 .75rem;justify-content:space-between;margin:0}}\
         .days{{display:flex;gap:2px;height:1.5rem;margin:.35rem 0}}\
         .days i{{flex:1;border-radius:2px}}\
         .s0{{background:#15803d}}.s1,.s2{{background:#6b7280}}.s3{{background:#b45309}}\
         .s4{{background:#b91c1c}}.s9{{background:#8884}}\
         ul{{padding:0;list-style:none}}li{{padding:.35rem 0}}small{{opacity:.75}}\
         </style></head><body><main><h1>{title}</h1>",
        words.lang
    );
    let worst = lines.iter().map(|line| line.state).max();
    let worst = worst.unwrap_or(State::Fine);
    let said = match worst {
        State::Fine | State::Never => words.all_fine,
        _ => words.not_all,
    };
    let _ = write!(out, "<div class=\"now s{}\">{said}</div>", worst as u8);
    if let Some(notice) = &page.notice {
        let at = page
            .noticed_at
            .map(|at| at.format("%Y-%m-%d %H:%M").to_string());
        let _ = write!(
            out,
            "<div class=\"said\">{}<br><small>{}</small></div>",
            escaped(notice),
            at.unwrap_or_default()
        );
    }
    let _ = write!(out, "<h2>{}</h2>", words.days);
    for line in lines {
        let begun = line.since.max(now - Duration::days(DAYS));
        let down = line.incidents.iter();
        let down: Vec<_> = down.filter(|one| level(one) == State::Down).collect();
        let whole = (now - begun).num_seconds().max(1);
        let share = lasted(&down, begun, now).num_seconds() * 10_000 / whole;
        // Rounded down: 100 % is for what never stopped.
        let up = (10_000 - share.clamp(0, 10_000)).min(if share == 0 && !down.is_empty() {
            9_999
        } else {
            10_000
        });
        let _ = write!(
            out,
            "<div class=\"app\"><p><strong>{}</strong><span>{}</span></p><div class=\"days\">",
            escaped(&line.title),
            words.states[line.state as usize]
        );
        for day in (0..DAYS).rev() {
            let to = now - Duration::days(day);
            let from = to - Duration::days(1);
            let of_it = line.incidents.iter();
            let of_it = of_it
                .filter(|one| one.started_at < to && one.ended_at.is_none_or(|ended| ended > from));
            let class = match of_it.map(level).max() {
                Some(state) => state as u8,
                None if to < line.since => 9,
                None => 0,
            };
            let _ = write!(out, "<i class=\"s{class}\"></i>");
        }
        let _ = write!(
            out,
            "</div><small>{} % {}</small></div>",
            match (up % 100, words.lang) {
                (0, _) => (up / 100).to_string(),
                (part, "en") => format!("{}.{part:02}", up / 100),
                (part, _) => format!("{},{part:02}", up / 100),
            },
            words.up
        );
    }
    let _ = write!(out, "<h2>{}</h2>", words.past);
    let mut past: Vec<(&Line, &IncidentRecord)> = lines
        .iter()
        .flat_map(|line| line.incidents.iter().map(move |one| (line, one)))
        .collect();
    past.sort_by_key(|(_, one)| std::cmp::Reverse(one.started_at));
    if past.is_empty() {
        let _ = write!(out, "<p>{}</p>", words.none);
    }
    out.push_str("<ul>");
    for (line, one) in past.into_iter().take(PAST) {
        let took = match one.ended_at {
            Some(ended) => {
                let minutes = ((ended - one.started_at).num_seconds() + 59) / 60;
                format!("{} {}", minutes.max(1), words.minutes)
            }
            None => words.going_on.to_owned(),
        };
        let _ = write!(
            out,
            "<li>{} · <strong>{}</strong><br><small>{} · {took}</small></li>",
            one.started_at.format("%Y-%m-%d %H:%M"),
            escaped(&line.title),
            words.states[level(one) as usize]
        );
    }
    let _ = writeln!(
        out,
        "</ul><p><small>{} {}</small></p></main></body></html>",
        words.at,
        now.format("%H:%M")
    );
    out
}

async fn show(req: Request) -> Result<Response, ApiError> {
    let state = state(&req);
    let stores = &state.stores;
    let name = req.param("page").unwrap_or_default();
    let page = stores.organizations().status_page(name).await?;
    let page = page.ok_or_else(|| HostrixError::not_found("page", name))?;
    let now = stores.now();
    let since = now - Duration::days(DAYS);
    let theirs = apps_of(&req, page.organization).await?;
    let ids: Vec<AppId> = theirs.iter().map(|(id, _)| *id).collect();
    let all = stores.incidents().of_apps(&ids, since).await?;
    let mut lines = Vec::new();
    for one in kept(&page) {
        // Those deleted or moved elsewhere are no longer said.
        let Some((id, name)) = theirs.iter().find(|(id, _)| id.to_string() == one.app) else {
            continue;
        };
        let environments = stores.environments();
        let production = environments.production(*id).await?;
        let incidents: Vec<IncidentRecord> = all
            .iter()
            .filter(|incident| incident.app == Some(*id))
            .cloned()
            .collect();
        let going_on = incidents.iter().filter(|one| one.ended_at.is_none());
        let state = match going_on.map(level).max() {
            _ if environments.closed(production.id).await?.is_some() => State::Works,
            _ if production.current_release.is_none() => State::Never,
            Some(state) => state,
            None => State::Fine,
        };
        lines.push(Line {
            title: match one.title.is_empty() {
                true => name.clone(),
                false => one.title,
            },
            state,
            since: production.created_at,
            incidents,
        });
    }
    let words = words(req.header("accept-language").unwrap_or_default());
    Ok(Response::new()
        .content_type("text/html; charset=utf-8")
        .header("content-security-policy", POLICY)
        .header("cache-control", "public, max-age=30")
        .header("vary", "Accept-Language")
        .header("referrer-policy", "no-referrer")
        .header("x-content-type-options", "nosniff")
        .send(html(&page, &lines, words, now))
        .into_response())
}

/// Adds the routes.
pub fn routes(app: &mut App) {
    const ALL: &str = "/v1/organizations/:org/status-pages";
    const ONE: &str = "/v1/organizations/:org/status-pages/:page";
    const AT: &str = "/status/:page";
    app.get(ALL, list)
        .doc(crate::openapi::operation("GET", ALL));
    app.put(ONE, write)
        .doc(crate::openapi::operation("PUT", ONE));
    app.delete(ONE, remove)
        .doc(crate::openapi::operation("DELETE", ONE));
    app.get(AT, show).doc(crate::openapi::operation("GET", AT));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_lasted_at_once_counts_once() {
        let now = Utc::now();
        let ago = |minutes: i64| now - Duration::minutes(minutes);
        let one = |from: i64, to: Option<i64>| IncidentRecord {
            id: 0,
            subject: String::new(),
            app: None,
            node: String::new(),
            fault: String::new(),
            symptom: String::new(),
            level: "critical".into(),
            message: String::new(),
            confidence: 0,
            suggested: String::new(),
            timeline: String::new(),
            metrics: String::new(),
            logs: String::new(),
            times: 0,
            started_at: ago(from),
            ended_at: to.map(ago),
            how: None,
            outcome: None,
        };
        let all = [
            one(90, Some(50)),
            one(40, Some(20)),
            one(30, Some(25)),
            one(5, None),
        ];
        let all: Vec<&IncidentRecord> = all.iter().collect();
        assert_eq!(lasted(&all, ago(60), now).num_minutes(), 10 + 20 + 5);
        assert_eq!(lasted(&[], ago(60), now), Duration::zero());
    }

    #[test]
    fn it_speaks_the_language_of_who_reads() {
        for (accept, lang) in [
            ("", "en"),
            ("de", "en"),
            ("fr-FR,fr;q=0.9,en;q=0.8", "fr"),
            ("en;q=0.3, es-MX;q=0.7", "es"),
        ] {
            assert_eq!(words(accept).lang, lang, "{accept}");
        }
    }
}
