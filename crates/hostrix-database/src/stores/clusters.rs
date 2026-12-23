//! The clusters of the regions: what each said last, what happened there,
//! and what was asked of it.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, missing};
use crate::db_error;
use crate::models::{ClusterEvent, ClusterOrder, ClusterRecord};

/// How many events of each cluster are kept.
pub const EVENTS_KEPT: u64 = 1000;

/// How many orders of a cluster may wait at once.
pub const MAX_WAITING: usize = 100;

/// The state of an order not done yet.
pub const WAITING: &str = "waiting";

/// The clusters of the regions.
#[derive(Debug, Clone, Copy)]
pub struct ClusterStore<'a>(pub(super) &'a Stores);

impl ClusterStore<'_> {
    /// Registers the cluster `name` of `region`, never heard from yet.
    pub async fn register(
        &self,
        name: &str,
        region: &str,
        resource: String,
        by: Option<UserId>,
    ) -> HostrixResult<ClusterRecord> {
        let mut cluster = ClusterRecord {
            id: 0,
            name: name.to_owned(),
            region: region.to_owned(),
            resource,
            state: "registered".to_owned(),
            software: None,
            protocol: None,
            orders: false,
            capacity: "{}".to_owned(),
            report: "{}".to_owned(),
            reported_at: None,
            events_upto: 0,
            registered_at: self.0.now(),
            registered_by: by,
            last_seen_at: None,
        };
        match cluster.insert(self.0.db()).await {
            Ok(()) => Ok(cluster),
            Err(e) if e.is_unique_violation() => Err(HostrixError::Conflict(format!(
                "the cluster {name} is already registered"
            ))),
            Err(e) => Err(db_error(e)),
        }
    }

    /// The cluster `name`.
    pub async fn get(&self, name: &str) -> HostrixResult<ClusterRecord> {
        ClusterRecord::query()
            .filter(ClusterRecord::NAME.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("cluster", name))
    }

    /// Every cluster, by name.
    pub async fn list(&self) -> HostrixResult<Vec<ClusterRecord>> {
        ClusterRecord::query()
            .order_by(ClusterRecord::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Changes the cluster `name`, read and written in one transaction.
    pub async fn change(
        &self,
        name: &str,
        change: impl Fn(&mut ClusterRecord) + Send + Sync + 'static,
    ) -> HostrixResult<ClusterRecord> {
        let change = Arc::new(change);
        self.0
            .database()
            .transaction(|tx| {
                let (name, change) = (name.to_owned(), Arc::clone(&change));
                Box::pin(async move {
                    let found = ClusterRecord::query()
                        .filter(ClusterRecord::NAME.eq(name.as_str()))
                        .first(tx)
                        .await?;
                    let Some(mut cluster) = found else {
                        return Ok(None);
                    };
                    change(&mut cluster);
                    cluster.update(tx).await?;
                    Ok(Some(cluster))
                })
            })
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("cluster", name))
    }

    /// Forgets the cluster `name`, its events and its orders.
    pub async fn delete(&self, name: &str) -> HostrixResult<()> {
        self.get(name).await?;
        self.0
            .database()
            .transaction(|tx| {
                let name = name.to_owned();
                Box::pin(async move {
                    ClusterEvent::delete_many()
                        .filter(ClusterEvent::CLUSTER.eq(name.as_str()))
                        .execute(tx)
                        .await?;
                    ClusterOrder::delete_many()
                        .filter(ClusterOrder::CLUSTER.eq(name.as_str()))
                        .execute(tx)
                        .await?;
                    ClusterRecord::delete_many()
                        .filter(ClusterRecord::NAME.eq(name.as_str()))
                        .execute(tx)
                        .await?;
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Keeps the `events` of the cluster `name` (their numbers there, and
    /// what they are) not known yet: the new ones, and up to which number
    /// they are known now. The oldest go past [`EVENTS_KEPT`].
    pub async fn take_events(
        &self,
        name: &str,
        events: &[(u64, serde_json::Value)],
    ) -> HostrixResult<(Vec<serde_json::Value>, u64)> {
        let rows: Vec<(ClusterEvent, serde_json::Value)> = events
            .iter()
            .map(|(seq, event)| {
                let said = |name: &str| event.get(name).and_then(|v| v.as_str());
                let row = ClusterEvent {
                    id: 0,
                    cluster: name.to_owned(),
                    seq: number(*seq),
                    at: said("at")
                        .and_then(|at| at.parse().ok())
                        .unwrap_or_else(|| self.0.now()),
                    kind: said("type").unwrap_or("unknown").chars().take(64).collect(),
                    event: event.to_string(),
                };
                (row, event.clone())
            })
            .collect();
        let rows = Arc::new(rows);
        let taken = self
            .0
            .database()
            .transaction(|tx| {
                let (name, rows) = (name.to_owned(), Arc::clone(&rows));
                Box::pin(async move {
                    let found = ClusterRecord::query()
                        .filter(ClusterRecord::NAME.eq(name.as_str()))
                        .first(tx)
                        .await?;
                    let Some(mut cluster) = found else {
                        return Ok(None);
                    };
                    let mut new = Vec::new();
                    for (row, event) in rows.iter() {
                        if row.seq <= cluster.events_upto {
                            continue;
                        }
                        cluster.events_upto = row.seq;
                        row.clone().insert(tx).await?;
                        new.push(event.clone());
                    }
                    if !new.is_empty() {
                        cluster.update(tx).await?;
                        let oldest = ClusterEvent::query()
                            .filter(ClusterEvent::CLUSTER.eq(name.as_str()))
                            .order_by(ClusterEvent::ID.desc())
                            .limit(EVENTS_KEPT)
                            .all(tx)
                            .await?;
                        if let Some(oldest) = oldest.last() {
                            ClusterEvent::delete_many()
                                .filter(ClusterEvent::CLUSTER.eq(name.as_str()))
                                .filter(ClusterEvent::ID.lt(oldest.id))
                                .execute(tx)
                                .await?;
                        }
                    }
                    Ok(Some((new, cluster.events_upto)))
                })
            })
            .await
            .map_err(db_error)?;
        let (new, upto) = taken.ok_or_else(|| missing("cluster", name))?;
        Ok((new, u64::try_from(upto).unwrap_or(0)))
    }

    /// The last events of the cluster `name`, the newest first.
    pub async fn events(&self, name: &str, limit: u64) -> HostrixResult<Vec<ClusterEvent>> {
        ClusterEvent::query()
            .filter(ClusterEvent::CLUSTER.eq(name))
            .order_by(ClusterEvent::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps `order` for its cluster. Asked again with the same key, the
    /// first is answered, with `true`; the key of another work is refused.
    pub async fn ask(&self, mut order: ClusterOrder) -> HostrixResult<(ClusterOrder, bool)> {
        self.get(&order.cluster).await?;
        if let Some(first) = self.asked(&order).await? {
            return Ok((first, true));
        }
        if self.waiting(&order.cluster).await?.len() >= MAX_WAITING {
            return Err(HostrixError::LimitExceeded(format!(
                "{MAX_WAITING} orders wait for {} already",
                order.cluster
            )));
        }
        match order.insert(self.0.db()).await {
            Ok(()) => Ok((order, false)),
            // Asked twice at the same time.
            Err(e) if e.is_unique_violation() => match self.asked(&order).await? {
                Some(first) => Ok((first, true)),
                None => Err(db_error(e)),
            },
            Err(e) => Err(db_error(e)),
        }
    }

    /// The order already asked with the key of `order`.
    async fn asked(&self, order: &ClusterOrder) -> HostrixResult<Option<ClusterOrder>> {
        let first = ClusterOrder::query()
            .filter(ClusterOrder::KEY.eq(order.key.as_str()))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        match first {
            Some(first) if first.work != order.work || first.cluster != order.cluster => Err(
                HostrixError::Conflict("this key was given for another order".into()),
            ),
            first => Ok(first),
        }
    }

    /// The orders of the cluster `name` not done yet, the oldest first.
    pub async fn waiting(&self, name: &str) -> HostrixResult<Vec<ClusterOrder>> {
        ClusterOrder::query()
            .filter(ClusterOrder::CLUSTER.eq(name))
            .filter(ClusterOrder::STATE.eq(WAITING))
            .order_by(ClusterOrder::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The last orders of the cluster `name`, the newest first.
    pub async fn orders(&self, name: &str, limit: u64) -> HostrixResult<Vec<ClusterOrder>> {
        ClusterOrder::query()
            .filter(ClusterOrder::CLUSTER.eq(name))
            .order_by(ClusterOrder::ID.desc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Changes the order `id` of the cluster `name`, read and written in one
    /// transaction, when `change` says it did: `false` when not.
    pub async fn change_order(
        &self,
        name: &str,
        id: &str,
        change: impl Fn(&mut ClusterOrder) -> bool + Send + Sync + 'static,
    ) -> HostrixResult<(ClusterOrder, bool)> {
        let change = Arc::new(change);
        self.0
            .database()
            .transaction(|tx| {
                let (name, id) = (name.to_owned(), id.to_owned());
                let change = Arc::clone(&change);
                Box::pin(async move {
                    let found = ClusterOrder::query()
                        .filter(ClusterOrder::CLUSTER.eq(name.as_str()))
                        .filter(ClusterOrder::ID.eq(id.as_str()))
                        .first(tx)
                        .await?;
                    let Some(mut order) = found else {
                        return Ok(None);
                    };
                    let changed = change(&mut order);
                    if changed {
                        order.update(tx).await?;
                    }
                    Ok(Some((order, changed)))
                })
            })
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("order", id))
    }

    /// Ends the orders past their end at `now`; how many.
    pub async fn expire(&self, now: DateTime<Utc>) -> HostrixResult<usize> {
        let late = ClusterOrder::query()
            .filter(ClusterOrder::STATE.eq(WAITING))
            .filter(ClusterOrder::UNTIL.lt(now))
            .all(self.0.db())
            .await
            .map_err(db_error)?;
        let mut ended = 0;
        for order in late {
            let end = self.change_order(&order.cluster, &order.id, move |order| {
                if order.state != WAITING {
                    return false;
                }
                order.state = "expired".to_owned();
                order.ended_at = Some(now);
                true
            });
            ended += usize::from(end.await?.1);
        }
        Ok(ended)
    }
}

fn number(seq: u64) -> i64 {
    i64::try_from(seq).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::tests::stores;
    use super::*;

    fn order(key: &str, work: &str, at: DateTime<Utc>) -> ClusterOrder {
        ClusterOrder {
            id: TaskId::new().to_string(),
            cluster: "paris".into(),
            key: key.into(),
            work: work.into(),
            expect: None,
            state: WAITING.into(),
            said: None,
            asked_by: None,
            asked_at: at,
            until: at + chrono::Duration::hours(1),
            sent_at: None,
            ended_at: None,
        }
    }

    #[tokio::test]
    async fn events_are_taken_once_in_order_and_the_oldest_go() {
        let (_dir, _, stores) = stores().await;
        let clusters = stores.clusters();
        let event = |seq: u64| (seq, serde_json::json!({ "type": "teleported", "n": seq }));
        assert!(clusters.take_events("paris", &[event(1)]).await.is_err());
        clusters
            .register("paris", "france", "clu_1".into(), None)
            .await
            .unwrap();
        let again = clusters.register("paris", "france", "clu_1".into(), None);
        assert_eq!(again.await.unwrap_err().kind(), ErrorKind::Conflict);

        let first: Vec<_> = (1..=3).map(event).collect();
        let (new, upto) = clusters.take_events("paris", &first).await.unwrap();
        assert_eq!((new.len(), upto), (3, 3));
        // Sent again with one more: the acknowledgement was lost.
        let again: Vec<_> = (2..=4).map(event).collect();
        let (new, upto) = clusters.take_events("paris", &again).await.unwrap();
        assert_eq!((new.len(), upto), (1, 4));

        let many: Vec<_> = (5..=EVENTS_KEPT + 10).map(event).collect();
        clusters.take_events("paris", &many).await.unwrap();
        let kept = clusters.events("paris", 5000).await.unwrap();
        assert_eq!(kept.len(), 1000);
        assert_eq!((kept[0].seq, kept[999].seq), (1010, 11));
        assert_eq!(kept[0].kind, "teleported");
    }

    #[tokio::test]
    async fn an_order_is_kept_once_for_its_key_and_ends_once() {
        let (_dir, clock, stores) = stores().await;
        let clusters = stores.clusters();
        let now = stores.now();
        assert!(clusters.ask(order("k", "restart", now)).await.is_err());
        for name in ["paris", "lyon"] {
            clusters
                .register(name, "france", "clu_1".into(), None)
                .await
                .unwrap();
        }
        let (first, again) = clusters.ask(order("k", "restart", now)).await.unwrap();
        assert!(!again);
        let (same, again) = clusters.ask(order("k", "restart", now)).await.unwrap();
        assert!(again);
        assert_eq!(same.id, first.id);
        let other = clusters.ask(order("k", "deploy", now)).await;
        assert_eq!(other.unwrap_err().kind(), ErrorKind::Conflict);

        for n in 1..MAX_WAITING {
            let next = order(&format!("k{n}"), "restart", now);
            clusters.ask(next).await.unwrap();
        }
        let over = clusters.ask(order("over", "restart", now)).await;
        assert!(over.is_err(), "too many wait");
        let same = clusters.ask(order("k", "restart", now)).await.unwrap();
        assert!(same.1, "known already: not refused");

        // Another cluster does not end it.
        let end = |o: &mut ClusterOrder| {
            o.state = "done".into();
            true
        };
        assert!(clusters.change_order("lyon", &first.id, end).await.is_err());
        clusters
            .change_order("paris", &first.id, end)
            .await
            .unwrap();
        clock.advance(std::time::Duration::from_secs(7200));
        assert_eq!(clusters.expire(stores.now()).await.unwrap(), 99);
        assert_eq!(clusters.expire(stores.now()).await.unwrap(), 0, "once");
        assert!(clusters.waiting("paris").await.unwrap().is_empty());

        clusters.delete("paris").await.unwrap();
        assert!(clusters.orders("paris", 10).await.unwrap().is_empty());
        assert_eq!(clusters.list().await.unwrap().len(), 1);
    }
}
