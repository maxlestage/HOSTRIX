//! What was used, thing by thing and day by day.
//!
//! - `GET /v1/consumption`: of the whole installation;
//! - `GET /v1/organizations/:org/consumption`: of an organisation.
//!
//! Both of the month under way, of another (`?month=2026-11`), or of the
//! days asked for (`?from=2026-11-01&to=2026-11-15`, both included).

use std::collections::HashMap;

use chrono::{DateTime, Days, Months, NaiveDate, NaiveTime, Utc};
use hostrix_billing::books::Spot;
use hostrix_billing::meter::Consumption;
use hostrix_billing::price::Bill;
use hostrix_contracts::prelude::*;
use hostrix_permissions::{Access, Permission, Place};
use paquets::vitesse::{App, Json, Request};
use serde::Deserialize;

use crate::auth::{Caller, require_role};
use crate::organizations::on_org;
use crate::{ApiError, state};

/// The most days in one answer.
const MOST: i64 = 731;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Period {
    month: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

fn day(what: &str, text: &str) -> HostrixResult<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| {
        HostrixError::invalid(format!("`{what}`: a day such as 2026-11-30, not `{text}`"))
    })
}

impl Period {
    /// From when, included, and until when, excluded.
    fn span(&self, now: DateTime<Utc>) -> HostrixResult<(DateTime<Utc>, DateTime<Utc>)> {
        let far = || HostrixError::invalid("such a period is out of what can be counted");
        let (from, to) = match (&self.month, &self.from, &self.to) {
            (month, None, None) => {
                let month = match month {
                    Some(month) => month.clone(),
                    None => now.format("%Y-%m").to_string(),
                };
                let first = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d");
                let first = first.map_err(|_| {
                    HostrixError::invalid(format!(
                        "`month`: a month such as 2026-11, not `{month}`"
                    ))
                })?;
                let next = first.checked_add_months(Months::new(1));
                (first, next.ok_or_else(far)?)
            }
            (None, Some(from), to) => {
                let last = match to {
                    Some(to) => day("to", to)?,
                    None => now.date_naive(),
                };
                let next = last.checked_add_days(Days::new(1));
                (day("from", from)?, next.ok_or_else(far)?)
            }
            _ => {
                return Err(HostrixError::invalid(
                    "say either `month`, or `from` and `to`",
                ));
            }
        };
        if from >= to {
            return Err(HostrixError::invalid("`from` is after `to`"));
        }
        if (to - from).num_days() > MOST {
            return Err(HostrixError::invalid(format!(
                "{MOST} days at most at once"
            )));
        }
        let at = |day: NaiveDate| day.and_time(NaiveTime::MIN).and_utc();
        Ok((at(from), at(to)))
    }
}

/// Every day from `from` to `to`, that one not included.
fn days(from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let next = |day: &DateTime<Utc>| day.checked_add_days(Days::new(1));
    std::iter::successors(Some(from), next)
        .take_while(|day| *day < to)
        .collect()
}

/// Where what is billed is.
fn place(spot: Spot<'_>) -> Place {
    Place {
        organization: spot.organization,
        project: spot.project,
        // Its backups are where it is.
        app: match spot.kind {
            "application" => spot.resource.parse().ok(),
            "backups" => spot
                .resource
                .strip_prefix("backups:")
                .and_then(|of| of.parse().ok()),
            _ => None,
        },
        environment: None,
    }
}

/// Whether `access` may see what is used there.
pub(crate) fn seen(access: &Access, spot: Spot<'_>) -> bool {
    access.allows(Permission::ViewMetrics, &place(spot))
}

/// Whether `access` may see all that an organisation uses.
pub(crate) fn seen_whole(access: &Access, organization: OrganizationId) -> bool {
    let place = hostrix_permissions::Scope::Organization(organization).place();
    access.whole(Permission::ViewMetrics, &place)
}

/// Whether `access` may see `bill`, of `organization`: all that is there,
/// and all that was, gone or moved since.
pub(crate) fn seen_billed(access: &Access, organization: OrganizationId, bill: &Bill) -> bool {
    seen_whole(access, organization)
        && bill.lines.iter().all(|line| {
            let spot = Spot {
                organization: Some(organization),
                project: line.project,
                kind: &line.kind,
                resource: &line.resource,
            };
            seen(access, spot)
        })
}

async fn consumption_of(
    req: &Request,
    caller: &Caller,
    organization: Option<OrganizationId>,
) -> Result<Json<Consumption>, ApiError> {
    let stores = &state(req).stores;
    let period: Period = req
        .query_as()
        .map_err(|e| HostrixError::invalid(e.to_string()))?;
    let (from, to) = period.span(stores.now())?;
    let mut rows = stores.ledger().of(days(from, to), organization).await?;
    // A rule may keep them from what is inside of what they see.
    let mut known = HashMap::new();
    rows.retain(|row| {
        *known
            .entry((row.organization, row.resource.clone()))
            .or_insert_with(|| seen(&caller.access, Spot::of(row)))
    });
    Ok(Json(Consumption::of(from, to, &rows)))
}

async fn of_all(req: Request) -> Result<Json<Consumption>, ApiError> {
    let caller = require_role(&req, Permission::ViewMetrics).await?;
    consumption_of(&req, &caller, None).await
}

async fn of_organization(req: Request) -> Result<Json<Consumption>, ApiError> {
    let (caller, organization) = on_org(&req, Permission::ViewMetrics).await?;
    consumption_of(&req, &caller, Some(organization.id)).await
}

/// Counts what `app` used where it is, before it is deleted or goes to
/// another project. What cannot be counted does not keep it from going.
pub(crate) async fn leaves(req: &Request, app: AppId) {
    if let Err(error) = state(req).meter.leaves(app).await {
        tracing::warn!(%error, %app, "what it used last was not counted");
    }
}

/// Its routes.
pub fn routes(app: &mut App) {
    app.get("/v1/consumption", of_all)
        .doc(crate::openapi::operation("GET", "/v1/consumption"));
    app.get("/v1/organizations/:org/consumption", of_organization)
        .doc(crate::openapi::operation(
            "GET",
            "/v1/organizations/:org/consumption",
        ));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn span(month: Option<&str>, from: Option<&str>, to: Option<&str>) -> HostrixResult<String> {
        let period = Period {
            month: month.map(Into::into),
            from: from.map(Into::into),
            to: to.map(Into::into),
        };
        let now = "2026-12-24T15:00:00Z".parse().unwrap();
        let (from, to) = period.span(now)?;
        Ok(format!("{} {}", from.format("%F"), to.format("%F")))
    }

    #[test]
    fn a_period_is_a_month_or_days() {
        assert_eq!(span(None, None, None).unwrap(), "2026-12-01 2027-01-01");
        assert_eq!(
            span(Some("2026-02"), None, None).unwrap(),
            "2026-02-01 2026-03-01"
        );
        assert_eq!(
            span(None, Some("2026-11-01"), Some("2026-11-15")).unwrap(),
            "2026-11-01 2026-11-16"
        );
        assert_eq!(
            span(None, Some("2026-12-20"), None).unwrap(),
            "2026-12-20 2026-12-25"
        );
        for wrong in [
            span(Some("2026-13"), None, None),
            span(Some("2026-11"), Some("2026-11-01"), None),
            span(None, None, Some("2026-11-01")),
            span(None, Some("2026-11-02"), Some("2026-11-01")),
            span(None, Some("2020-01-01"), Some("2026-11-01")),
            span(None, Some("hier"), None),
        ] {
            assert!(matches!(wrong, Err(HostrixError::InvalidInput(_))));
        }
    }
}
