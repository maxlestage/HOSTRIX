//! What is recommended, what was answered, and what it gave.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::RecommendationRecord;

/// The recommendations, those of before included.
#[derive(Debug, Clone, Copy)]
pub struct RecommendationStore<'a>(pub(super) &'a Stores);

impl RecommendationStore<'_> {
    /// Keeps a new one.
    pub async fn create(
        &self,
        mut new: RecommendationRecord,
    ) -> HostrixResult<RecommendationRecord> {
        new.id = 0;
        new.insert(self.0.db()).await.map_err(db_error)?;
        Ok(new)
    }

    /// The one numbered `id`.
    pub async fn get(&self, id: i64) -> HostrixResult<RecommendationRecord> {
        RecommendationRecord::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| HostrixError::not_found("recommendation", id))
    }

    /// Records what became of one.
    pub async fn save(&self, one: &RecommendationRecord) -> HostrixResult<()> {
        one.update(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// Those in one of these `states`, the oldest first.
    pub async fn in_states(&self, states: &[&str]) -> HostrixResult<Vec<RecommendationRecord>> {
        let states: Vec<String> = states.iter().map(|state| (*state).to_owned()).collect();
        RecommendationRecord::query()
            .filter(RecommendationRecord::STATE.is_in(states))
            .order_by(RecommendationRecord::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The last `limit`, before the one numbered `before`; the newest first.
    pub async fn recent(
        &self,
        before: Option<i64>,
        limit: u64,
    ) -> HostrixResult<Vec<RecommendationRecord>> {
        let mut query = RecommendationRecord::query();
        if let Some(before) = before {
            query = query.filter(RecommendationRecord::ID.lt(before));
        }
        query
            .order_by(RecommendationRecord::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The last one about `key` a person answered.
    pub async fn answered(&self, key: &str) -> HostrixResult<Option<RecommendationRecord>> {
        let all = RecommendationRecord::query()
            .filter(RecommendationRecord::KEY.eq(key.to_owned()))
            .order_by(RecommendationRecord::ID.desc())
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(all.into_iter().find(|one| one.decided_at.is_some()))
    }

    /// Forgets those over before `before`; how many.
    pub async fn prune(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        RecommendationRecord::delete_many()
            .filter(RecommendationRecord::ENDED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}
