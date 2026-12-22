//! What each application used, hour by hour.
//!
//! One row an application and an hour: what is gathered of an hour adds
//! to its row, so the measures of a server that restarted in the middle
//! of an hour are not lost, nor counted twice.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::{AppUsage, InstancePeak};

/// The hours of use of the applications.
#[derive(Debug, Clone, Copy)]
pub struct AppUsageStore<'a>(pub(super) &'a Stores);

impl AppUsageStore<'_> {
    /// Adds what `more` gathered to the hour it is of. An application
    /// deleted since is refused (not found): nothing is kept of it.
    pub async fn add(&self, more: &AppUsage) -> HostrixResult<AppUsage> {
        self.0.apps().get(more.app).await?;
        let known = AppUsage::query()
            .filter(AppUsage::APP.eq(more.app))
            .filter(AppUsage::HOUR.eq(more.hour))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        match known {
            Some(mut hour) => {
                hour.add(more);
                hour.update(self.0.db()).await.map_err(db_error)?;
                Ok(hour)
            }
            None => {
                let mut hour = AppUsage::nothing(more.app, more.hour);
                hour.add(more);
                hour.insert(self.0.db()).await.map_err(db_error)?;
                Ok(hour)
            }
        }
    }

    /// The hours of `app` from `since` (included) to `until` (excluded),
    /// the oldest first.
    pub async fn of(
        &self,
        app: AppId,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> HostrixResult<Vec<AppUsage>> {
        AppUsage::query()
            .filter(AppUsage::APP.eq(app))
            .filter(AppUsage::HOUR.ge(since))
            .filter(AppUsage::HOUR.lt(until))
            .order_by(AppUsage::HOUR.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Forgets the hours that started before `before`; how many.
    pub async fn prune(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        AppUsage::delete_many()
            .filter(AppUsage::HOUR.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}

/// The hours of the instances of the environments.
#[derive(Debug, Clone, Copy)]
pub struct InstancePeakStore<'a>(pub(super) &'a Stores);

impl InstancePeakStore<'_> {
    /// Adds what `more` measured to the hour it is of. An environment
    /// deleted since is refused (not found): nothing is kept of it.
    pub async fn add(&self, more: &InstancePeak) -> HostrixResult<InstancePeak> {
        self.0.environments().get(more.environment).await?;
        let known = InstancePeak::query()
            .filter(InstancePeak::ENVIRONMENT.eq(more.environment))
            .filter(InstancePeak::HOUR.eq(more.hour))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        match known {
            Some(mut hour) => {
                hour.add(more);
                hour.update(self.0.db()).await.map_err(db_error)?;
                Ok(hour)
            }
            None => {
                let mut hour = InstancePeak::nothing(more.app, more.environment, more.hour);
                hour.add(more);
                hour.insert(self.0.db()).await.map_err(db_error)?;
                Ok(hour)
            }
        }
    }

    /// The hours of `environment` from `since` (included) to `until`
    /// (excluded), the oldest first.
    pub async fn of(
        &self,
        environment: EnvironmentId,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> HostrixResult<Vec<InstancePeak>> {
        InstancePeak::query()
            .filter(InstancePeak::ENVIRONMENT.eq(environment))
            .filter(InstancePeak::HOUR.ge(since))
            .filter(InstancePeak::HOUR.lt(until))
            .order_by(InstancePeak::HOUR.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Forgets the hours that started before `before`; how many.
    pub async fn prune(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        InstancePeak::delete_many()
            .filter(InstancePeak::HOUR.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}
