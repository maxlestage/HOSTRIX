//! The calls HOSTRIX makes to the applications, kept until they succeed,
//! then for their history.

use chrono::{DateTime, Utc};
use hostrix_contracts::execution::{ExecutionState, Source};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, missing};
use crate::db_error;
use crate::models::Execution;

/// The executions of the applications.
#[derive(Debug, Clone, Copy)]
pub struct ExecutionStore<'a>(pub(super) &'a Stores);

/// Which executions of an application, the newest first.
#[derive(Debug, Clone, Default)]
pub struct Which {
    /// In this state.
    pub state: Option<ExecutionState>,
    /// Started by this.
    pub source: Option<Source>,
    /// Of this queue, event, schedule or workflow.
    pub name: Option<String>,
    /// Older than this one.
    pub before: Option<ExecutionId>,
    /// How many, at most.
    pub limit: u64,
}

impl ExecutionStore<'_> {
    /// Keeps a new one. One with the same `dedup`, if there is one, is
    /// answered instead: whether it is new.
    pub async fn add(&self, new: Execution) -> HostrixResult<(Execution, bool)> {
        self.0
            .database()
            .transaction(|tx| {
                let mut new = new.clone();
                Box::pin(async move {
                    if let Some(dedup) = &new.dedup
                        && let Some(there) = Execution::query()
                            .filter(Execution::APP.eq(new.app))
                            .filter(Execution::DEDUP.eq(dedup.as_str()))
                            .first(tx)
                            .await?
                    {
                        return Ok((there, false));
                    }
                    new.insert(tx).await?;
                    Ok((new, true))
                })
            })
            .await
            .map_err(db_error)
    }

    /// One of `app`.
    pub async fn get(&self, app: AppId, id: ExecutionId) -> HostrixResult<Execution> {
        Execution::query()
            .filter(Execution::ID.eq(id))
            .filter(Execution::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("execution", id))
    }

    /// Writes what became of `execution`, unless it is no longer in the
    /// state `from`: whether it was.
    pub async fn change(&self, execution: &Execution, from: ExecutionState) -> HostrixResult<bool> {
        self.0
            .database()
            .transaction(|tx| {
                let execution = execution.clone();
                Box::pin(async move {
                    let there = Execution::query()
                        .filter(Execution::ID.eq(execution.id))
                        .filter(Execution::STATE.eq(from))
                        .first(tx)
                        .await?
                        .is_some();
                    if there {
                        execution.update(tx).await?;
                    }
                    Ok(there)
                })
            })
            .await
            .map_err(db_error)
    }

    /// Those whose turn has come, but those of `busy` lanes: the oldest
    /// first, `limit` at most.
    pub async fn due(&self, busy: &[String], limit: u64) -> HostrixResult<Vec<Execution>> {
        let mut query = Execution::query()
            .filter(Execution::STATE.eq(ExecutionState::Waiting))
            .filter(Execution::DUE_AT.le(self.0.now()));
        if !busy.is_empty() {
            query = query.filter(Execution::LANE.not_in(busy.iter().map(String::as_str)));
        }
        query
            .order_by(Execution::DUE_AT.asc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// When the next one is due, among those that wait, but those of `busy`
    /// lanes.
    pub async fn next_due(&self, busy: &[String]) -> HostrixResult<Option<DateTime<Utc>>> {
        let mut query = Execution::query().filter(Execution::STATE.eq(ExecutionState::Waiting));
        if !busy.is_empty() {
            query = query.filter(Execution::LANE.not_in(busy.iter().map(String::as_str)));
        }
        Ok(query
            .order_by(Execution::DUE_AT.asc())
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .map(|execution| execution.due_at))
    }

    /// Every one under way: of a HOSTRIX that just started, those it was
    /// stopped in the middle of.
    pub async fn under_way(&self) -> HostrixResult<Vec<Execution>> {
        Execution::query()
            .filter(Execution::STATE.eq(ExecutionState::Running))
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The steps of the workflow `parent`, in the order they started.
    pub async fn steps(&self, parent: ExecutionId) -> HostrixResult<Vec<Execution>> {
        Execution::query()
            .filter(Execution::PARENT.eq(parent))
            .order_by(Execution::CREATED_AT.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Those of `app`, the newest first, workflows without their steps.
    pub async fn list(&self, app: AppId, which: &Which) -> HostrixResult<Vec<Execution>> {
        let mut query = Execution::query()
            .filter(Execution::APP.eq(app))
            .filter(Execution::PARENT.is_null());
        if let Some(state) = which.state {
            query = query.filter(Execution::STATE.eq(state));
        }
        if let Some(source) = which.source {
            query = query.filter(Execution::SOURCE.eq(source));
        }
        if let Some(name) = &which.name {
            query = query.filter(Execution::NAME.eq(name.as_str()));
        }
        if let Some(before) = which.before {
            query = query.filter(Execution::ID.lt(before));
        }
        query
            // Their identifiers are made in the order of time.
            .order_by(Execution::ID.desc())
            .limit(which.limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// How many of `app` are in `state`, those of `name` only when it is
    /// given.
    pub async fn count(
        &self,
        app: AppId,
        state: ExecutionState,
        lane: Option<&str>,
    ) -> HostrixResult<u64> {
        let mut query = Execution::query()
            .filter(Execution::APP.eq(app))
            .filter(Execution::STATE.eq(state));
        if let Some(lane) = lane {
            query = query.filter(Execution::LANE.eq(lane));
        }
        query.count(self.0.db()).await.map_err(db_error)
    }

    /// Forgets those that ended before `before`: how many.
    pub async fn prune(&self, before: DateTime<Utc>) -> HostrixResult<u64> {
        Execution::delete_many()
            .filter(Execution::FINISHED_AT.lt(before))
            .execute(self.0.db())
            .await
            .map_err(db_error)
    }
}
