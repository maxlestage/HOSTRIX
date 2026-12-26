//! What was used, day by day, kept for good.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::UsageDay;

/// What each thing took, a row a day.
#[derive(Debug, Clone, Copy)]
pub struct LedgerStore<'a>(pub(super) &'a Stores);

impl LedgerStore<'_> {
    /// The last day `resource` was counted, `by` at the latest: what a clock
    /// that was ahead once wrote is not looked at.
    pub async fn last(&self, resource: &str, by: DateTime<Utc>) -> HostrixResult<Option<UsageDay>> {
        let rows = UsageDay::query()
            .filter(UsageDay::RESOURCE.eq(resource.to_owned()))
            .order_by(UsageDay::ID.desc())
            .limit(16)
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        let rows = rows.into_iter().filter(|row| row.until <= by);
        Ok(rows.max_by_key(|row| row.until))
    }

    /// The first day anything was counted, for anyone.
    pub async fn first(&self) -> HostrixResult<Option<DateTime<Utc>>> {
        let first = UsageDay::query()
            .order_by(UsageDay::DAY.asc())
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(first.map(|row| row.day))
    }

    /// Adds what was counted to the row of its day and of its owner.
    pub async fn add(&self, more: UsageDay) -> HostrixResult<()> {
        self.0
            .database()
            .transaction(|tx| {
                let mut more = more.clone();
                Box::pin(async move {
                    let rows = UsageDay::query()
                        .filter(UsageDay::RESOURCE.eq(more.resource.clone()))
                        .filter(UsageDay::DAY.eq(more.day))
                        .all(tx)
                        .await?;
                    let same = rows.into_iter().find(|row| {
                        row.organization == more.organization && row.project == more.project
                    });
                    match same {
                        Some(mut row) => {
                            row.add(&more);
                            row.update(tx).await
                        }
                        None => more.insert(tx).await,
                    }
                })
            })
            .await
            .map_err(db_error)
    }

    /// `days` (each by its start), the oldest first; of one organisation
    /// only when it is given.
    pub async fn of(
        &self,
        days: Vec<DateTime<Utc>>,
        organization: Option<OrganizationId>,
    ) -> HostrixResult<Vec<UsageDay>> {
        // One by one, and first: the index serves equality only.
        UsageDay::query()
            .filter(UsageDay::DAY.is_in(days))
            .when_some(organization, |q, organization| {
                q.filter(UsageDay::ORGANIZATION.eq(organization))
            })
            .order_by(UsageDay::DAY.asc())
            .order_by(UsageDay::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }
}
