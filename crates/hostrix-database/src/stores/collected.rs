//! The audit logs of the regions, collected here, and how far what is
//! forwarded outside has gone.
//!
//! What a region says is checked as it comes: each entry has its number, the
//! hash of the one before and its own. A region whose log was replaced (a
//! backup restored, another server under its name) starts a new series; what
//! was collected before stays.

use std::sync::Arc;

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::audit::{AuditEntry, AuditHead, GENESIS};
use crate::db_error;
use crate::models::{AuditCursor, CollectedAudit, CollectedEntry};

/// The audit logs of the regions.
#[derive(Debug, Clone, Copy)]
pub struct CollectedStore<'a>(pub(super) &'a Stores);

fn broken(cluster: &str, why: impl std::fmt::Display) -> HostrixError {
    HostrixError::Conflict(format!("the audit log of {cluster} is not taken: {why}"))
}

impl CollectedStore<'_> {
    /// How far the log of `cluster` was collected; `None`: nothing was.
    pub async fn of(&self, cluster: &str) -> HostrixResult<Option<CollectedAudit>> {
        CollectedAudit::find(self.0.db(), cluster.to_owned())
            .await
            .map_err(db_error)
    }

    /// How far each log was collected.
    pub async fn all(&self) -> HostrixResult<Vec<CollectedAudit>> {
        CollectedAudit::query()
            .order_by(CollectedAudit::CLUSTER.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps `entries` of the log of `cluster`, those known already left out;
    /// from its first one with `restarted`: its log no longer goes on from
    /// what was collected. How far it is collected now.
    pub async fn take(
        &self,
        cluster: &str,
        entries: Vec<AuditEntry>,
        restarted: bool,
    ) -> HostrixResult<AuditHead> {
        let known = self.of(cluster).await?;
        let mut series = known.as_ref().map_or(1, |known| known.series);
        let mut head = match known {
            Some(known) if !restarted => AuditHead {
                seq: known.seq,
                hash: known.hash,
            },
            known => {
                series += i64::from(known.is_some());
                AuditHead {
                    seq: 0,
                    hash: GENESIS.into(),
                }
            }
        };
        let from = head.seq;
        let mut rows = Vec::new();
        for entry in entries.into_iter().filter(|entry| entry.seq > from) {
            let next = head.seq + 1;
            if entry.seq != next {
                let why = format!("entry {} comes after entry {}", entry.seq, head.seq);
                return Err(broken(cluster, why));
            }
            if entry.prev_hash != head.hash {
                let why = format!("entry {next} does not follow the one collected before");
                return Err(broken(cluster, why));
            }
            if entry.hash != entry.expected_hash() {
                let why = format!("the content of entry {next} was changed");
                return Err(broken(cluster, why));
            }
            head = AuditHead {
                seq: entry.seq,
                hash: entry.hash.clone(),
            };
            rows.push(CollectedEntry {
                id: 0,
                cluster: cluster.to_owned(),
                series,
                seq: entry.seq,
                action: entry.action.clone(),
                entry: serde_json::to_string(&entry)
                    .map_err(|e| HostrixError::other(e.to_string()))?,
            });
        }
        if rows.is_empty() {
            return Ok(head);
        }
        let now = CollectedAudit {
            cluster: cluster.to_owned(),
            series,
            seq: head.seq,
            hash: head.hash.clone(),
            at: self.0.now(),
        };
        let rows = Arc::new(rows);
        self.0
            .database()
            .transaction(|tx| {
                let (mut now, rows) = (now.clone(), Arc::clone(&rows));
                Box::pin(async move {
                    for row in rows.iter() {
                        row.clone().insert(tx).await?;
                    }
                    CollectedAudit::delete_by_key(tx, now.cluster.clone()).await?;
                    now.insert(tx).await
                })
            })
            .await
            .map_err(db_error)?;
        Ok(head)
    }

    /// The entries of `cluster` (all of them without), the newest first:
    /// those whose action starts with `action`, before the row `before`.
    pub async fn list(
        &self,
        cluster: Option<&str>,
        action: Option<&str>,
        before: Option<i64>,
        limit: u64,
    ) -> HostrixResult<Vec<CollectedEntry>> {
        CollectedEntry::query()
            .when_some(cluster, |q, c| q.filter(CollectedEntry::CLUSTER.eq(c)))
            .when_some(action, |q, a| {
                q.filter(CollectedEntry::ACTION.starts_with(a))
            })
            .when_some(before, |q, id| q.filter(CollectedEntry::ID.lt(id)))
            .order_by(CollectedEntry::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The entries collected after the row `id`, in order.
    pub async fn after(&self, id: i64, limit: u64) -> HostrixResult<Vec<CollectedEntry>> {
        CollectedEntry::query()
            .filter(CollectedEntry::ID.gt(id))
            .order_by(CollectedEntry::ID.asc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// How far `name` has gone; the start when it never went.
    pub async fn cursor(&self, name: &str) -> HostrixResult<AuditCursor> {
        let kept = AuditCursor::find(self.0.db(), name.to_owned())
            .await
            .map_err(db_error)?;
        Ok(kept.unwrap_or_else(|| AuditCursor {
            name: name.to_owned(),
            seq: 0,
            hash: GENESIS.into(),
            at: None,
        }))
    }

    /// `cursor` has gone there.
    pub async fn move_cursor(&self, mut cursor: AuditCursor) -> HostrixResult<()> {
        cursor.at = Some(self.0.now());
        self.0
            .database()
            .transaction(|tx| {
                let mut cursor = cursor.clone();
                Box::pin(async move {
                    AuditCursor::delete_by_key(tx, cursor.name.clone()).await?;
                    cursor.insert(tx).await
                })
            })
            .await
            .map_err(db_error)
    }
}
