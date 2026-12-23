//! The objects of the buckets, the keys that reach them, and the keys that
//! encrypt them.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, missing};
use crate::db_error;
use crate::models::{DataKey, ObjectKey, StoredObject};

/// The version of what is written while a bucket keeps no versions.
pub const NULL_VERSION: &str = "null";

/// The objects of the buckets.
#[derive(Debug, Clone, Copy)]
pub struct ObjectStore<'a>(pub(super) &'a Stores);

/// Which objects of a bucket, in the order of their keys.
#[derive(Debug, Clone, Default)]
pub struct Page {
    /// Those whose key begins so.
    pub prefix: String,
    /// Those after this key.
    pub after: Option<String>,
    /// The versions of the key `after` older than this one too.
    pub under: Option<i64>,
    /// Those from this key on.
    pub from: Option<String>,
    /// Every version, the ones deleted too; else what is there now.
    pub versions: bool,
    /// How many, at most.
    pub limit: u64,
}

impl ObjectStore<'_> {
    /// Writes a version; it is the one there from now on. Those it takes
    /// the place of are answered: nothing refers to their files any more.
    /// `absent`: only if there is nothing at this key now; none otherwise.
    pub async fn write(
        &self,
        object: StoredObject,
        absent: bool,
    ) -> HostrixResult<Option<Vec<StoredObject>>> {
        let now = self.0.now();
        self.0
            .database()
            .transaction(|tx| {
                let mut object = object.clone();
                Box::pin(async move {
                    let there = StoredObject::query()
                        .filter(StoredObject::BUCKET.eq(object.bucket.as_str()))
                        .filter(StoredObject::KEY.eq(object.key.as_str()))
                        .all(tx)
                        .await?;
                    if absent && there.iter().any(|o| o.latest && !o.deleted) {
                        return Ok(None);
                    }
                    let mut gone = Vec::new();
                    for mut old in there {
                        if old.version == object.version {
                            StoredObject::delete_many()
                                .filter(StoredObject::ID.eq(old.id))
                                .execute(tx)
                                .await?;
                            gone.push(old);
                        } else if old.latest {
                            old.latest = false;
                            old.replaced_at = Some(now);
                            old.update(tx).await?;
                        }
                    }
                    object.latest = true;
                    object.insert(tx).await?;
                    Ok(Some(gone))
                })
            })
            .await
            .map_err(db_error)
    }

    /// What is at a key: this version, or the one there now.
    pub async fn get(
        &self,
        bucket: &str,
        key: &str,
        version: Option<&str>,
    ) -> HostrixResult<Option<StoredObject>> {
        let query = StoredObject::query()
            .filter(StoredObject::BUCKET.eq(bucket))
            .filter(StoredObject::KEY.eq(key));
        let query = match version {
            Some(version) => query.filter(StoredObject::VERSION.eq(version)),
            None => query.filter(StoredObject::LATEST.eq(true)),
        };
        query.first(self.0.db()).await.map_err(db_error)
    }

    /// Takes a version away; the newest of those left is there from now on.
    pub async fn remove(&self, object: &StoredObject) -> HostrixResult<()> {
        self.0
            .database()
            .transaction(|tx| {
                let object = object.clone();
                Box::pin(async move {
                    StoredObject::delete_many()
                        .filter(StoredObject::ID.eq(object.id))
                        .execute(tx)
                        .await?;
                    let newest = StoredObject::query()
                        .filter(StoredObject::BUCKET.eq(object.bucket.as_str()))
                        .filter(StoredObject::KEY.eq(object.key.as_str()))
                        .order_by(StoredObject::ID.desc())
                        .first(tx)
                        .await?;
                    if let Some(mut newest) = newest
                        && !newest.latest
                    {
                        newest.latest = true;
                        newest.replaced_at = None;
                        newest.update(tx).await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// Some of the objects of a bucket, by key; the versions of a key, the
    /// newest first.
    pub async fn page(&self, bucket: &str, page: &Page) -> HostrixResult<Vec<StoredObject>> {
        let mut query = StoredObject::query().filter(StoredObject::BUCKET.eq(bucket));
        if !page.prefix.is_empty() {
            query = query.filter(StoredObject::KEY.ge(page.prefix.as_str()));
            if let Some(end) = after_all(&page.prefix) {
                query = query.filter(StoredObject::KEY.lt(end));
            }
        }
        if let Some(after) = &page.after {
            let mut next = StoredObject::KEY.gt(after.as_str());
            if let Some(under) = page.under {
                let same = StoredObject::KEY.eq(after.as_str());
                next = next.or(same.and(StoredObject::ID.lt(under)));
            }
            query = query.filter(next);
        }
        if let Some(from) = &page.from {
            query = query.filter(StoredObject::KEY.ge(from.as_str()));
        }
        if !page.versions {
            query = query
                .filter(StoredObject::LATEST.eq(true))
                .filter(StoredObject::DELETED.eq(false));
        }
        query
            .order_by(StoredObject::KEY.asc())
            .order_by(StoredObject::ID.desc())
            .limit(page.limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// How many objects a bucket has, every version, and their bytes.
    pub async fn used(&self, bucket: &str) -> HostrixResult<(u64, u64)> {
        let of = || StoredObject::query().filter(StoredObject::BUCKET.eq(bucket));
        let count = of().count(self.0.db()).await.map_err(db_error)?;
        if count == 0 {
            return Ok((0, 0));
        }
        let bytes: Option<Option<i64>> = of()
            .select_exprs([StoredObject::SIZE.sum()])
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        let bytes = bytes.flatten().unwrap_or(0);
        Ok((count, u64::try_from(bytes).unwrap_or(0)))
    }

    /// The objects written before `before`, that are still there; or, when
    /// `replaced`, the versions another one took the place of before it.
    pub async fn older(
        &self,
        bucket: &str,
        before: DateTime<Utc>,
        replaced: bool,
        limit: u64,
    ) -> HostrixResult<Vec<StoredObject>> {
        let query = StoredObject::query().filter(StoredObject::BUCKET.eq(bucket));
        let query = match replaced {
            true => query
                .filter(StoredObject::LATEST.eq(false))
                .filter(StoredObject::REPLACED_AT.lt(before)),
            false => query
                .filter(StoredObject::LATEST.eq(true))
                .filter(StoredObject::DELETED.eq(false))
                .filter(StoredObject::WRITTEN_AT.lt(before)),
        };
        query
            .order_by(StoredObject::ID.asc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// What says that an object was deleted, when no older version of it is
    /// left: after `after`, in the order they were written.
    pub async fn markers(
        &self,
        bucket: &str,
        after: i64,
        limit: u64,
    ) -> HostrixResult<Vec<StoredObject>> {
        StoredObject::query()
            .filter(StoredObject::BUCKET.eq(bucket))
            .filter(StoredObject::DELETED.eq(true))
            .filter(StoredObject::LATEST.eq(true))
            .filter(StoredObject::ID.gt(after))
            .order_by(StoredObject::ID.asc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The other versions there are of a key than `version`.
    pub async fn others(&self, bucket: &str, key: &str, version: &str) -> HostrixResult<u64> {
        StoredObject::query()
            .filter(StoredObject::BUCKET.eq(bucket))
            .filter(StoredObject::KEY.eq(key))
            .filter(StoredObject::VERSION.ne(version))
            .count(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The objects whose files were not read since `before`, the ones never
    /// read first.
    pub async fn unchecked(
        &self,
        before: DateTime<Utc>,
        limit: u64,
    ) -> HostrixResult<Vec<StoredObject>> {
        StoredObject::query()
            .filter(StoredObject::DELETED.eq(false))
            .filter(
                StoredObject::CHECKED_AT
                    .is_null()
                    .or(StoredObject::CHECKED_AT.lt(before)),
            )
            .order_by(StoredObject::CHECKED_AT.asc().nulls_first())
            .order_by(StoredObject::ID.asc())
            .limit(limit)
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps what reading the files of an object said, if it is still there.
    pub async fn checked(&self, id: i64, broken: Option<&str>) -> HostrixResult<()> {
        let now = self.0.now();
        self.0
            .database()
            .transaction(|tx| {
                let broken = broken.map(str::to_owned);
                Box::pin(async move {
                    let found = StoredObject::query()
                        .filter(StoredObject::ID.eq(id))
                        .first(tx)
                        .await?;
                    if let Some(mut object) = found {
                        object.checked_at = Some(now);
                        object.broken = broken;
                        object.update(tx).await?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(db_error)
    }

    /// The objects whose files are not right.
    pub async fn broken(&self, bucket: &str) -> HostrixResult<Vec<StoredObject>> {
        StoredObject::query()
            .filter(StoredObject::BUCKET.eq(bucket))
            .filter(StoredObject::BROKEN.is_not_null())
            .order_by(StoredObject::KEY.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Writes again a version a copy has, unless there is one of that name.
    /// It is the one there now when it was, and none is. False: nothing was
    /// written.
    pub async fn bring(&self, object: StoredObject) -> HostrixResult<bool> {
        self.0
            .database()
            .transaction(|tx| {
                let mut object = object.clone();
                Box::pin(async move {
                    let there = StoredObject::query()
                        .filter(StoredObject::BUCKET.eq(object.bucket.as_str()))
                        .filter(StoredObject::KEY.eq(object.key.as_str()))
                        .all(tx)
                        .await?;
                    if there.iter().any(|o| o.version == object.version) {
                        return Ok(false);
                    }
                    if object.latest && there.iter().any(|o| o.latest) {
                        object.latest = false;
                        object.replaced_at = there.iter().map(|o| o.written_at).max();
                    }
                    object.insert(tx).await?;
                    Ok(true)
                })
            })
            .await
            .map_err(db_error)
    }

    /// What the objects of a bucket say of their files.
    pub async fn parts(&self, bucket: &str) -> HostrixResult<Vec<String>> {
        StoredObject::query()
            .filter(StoredObject::BUCKET.eq(bucket))
            .filter(StoredObject::DELETED.eq(false))
            .select_exprs([StoredObject::PARTS.expr()])
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps a key programs use.
    pub async fn add_key(&self, mut key: ObjectKey) -> HostrixResult<ObjectKey> {
        key.created_at = self.0.now();
        key.insert(self.0.db()).await.map_err(db_error)?;
        Ok(key)
    }

    /// The key of this identifier.
    pub async fn key(&self, id: &str) -> HostrixResult<Option<ObjectKey>> {
        ObjectKey::query()
            .filter(ObjectKey::ID.eq(id))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The keys of an organisation, the oldest first.
    pub async fn keys(&self, organization: OrganizationId) -> HostrixResult<Vec<ObjectKey>> {
        ObjectKey::query()
            .filter(ObjectKey::ORGANIZATION.eq(organization))
            .order_by(ObjectKey::CREATED_AT.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Revokes a key of an organisation.
    pub async fn revoke_key(&self, organization: OrganizationId, id: &str) -> HostrixResult<()> {
        let gone = ObjectKey::delete_many()
            .filter(ObjectKey::ORGANIZATION.eq(organization))
            .filter(ObjectKey::ID.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        match gone {
            0 => Err(missing("object key", id)),
            _ => Ok(()),
        }
    }

    /// The key that encrypts `name`.
    pub async fn data_key(&self, name: &str) -> HostrixResult<Option<DataKey>> {
        DataKey::query()
            .filter(DataKey::NAME.eq(name))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Every key that encrypts something.
    pub async fn data_keys(&self) -> HostrixResult<Vec<DataKey>> {
        DataKey::query().all(self.0.db()).await.map_err(db_error)
    }

    /// Keeps a new key; one of that name made meanwhile is a conflict.
    pub async fn add_data_key(&self, mut key: DataKey) -> HostrixResult<()> {
        key.created_at = self.0.now();
        match key.insert(self.0.db()).await {
            Ok(()) => Ok(()),
            Err(e) if e.is_unique_violation() => {
                Err(HostrixError::Conflict("the key was made meanwhile".into()))
            }
            Err(e) => Err(db_error(e)),
        }
    }

    /// Keeps a key wrapped again.
    pub async fn rewrap_data_key(&self, key: DataKey) -> HostrixResult<()> {
        key.update(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// Forgets a key: nothing reads what it encrypted any more.
    pub async fn forget_data_key(&self, name: &str) -> HostrixResult<()> {
        DataKey::delete_many()
            .filter(DataKey::NAME.eq(name))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(())
    }
}

/// The first text after all those that begin with `prefix`.
pub fn after_all(prefix: &str) -> Option<String> {
    let mut letters: Vec<char> = prefix.chars().collect();
    while let Some(last) = letters.pop() {
        let next = (u32::from(last) + 1..=u32::from(char::MAX)).find_map(char::from_u32);
        if let Some(next) = next {
            letters.push(next);
            return Some(letters.into_iter().collect());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn object(key: &str, version: &str, size: i64) -> StoredObject {
        StoredObject {
            id: 0,
            bucket: "bkt_1".into(),
            key: key.into(),
            version: version.into(),
            latest: false,
            deleted: false,
            size,
            etag: "e".into(),
            content_type: None,
            headers: "{}".into(),
            parts: "[]".into(),
            written_at: Utc::now(),
            replaced_at: None,
            checked_at: None,
            broken: None,
        }
    }

    #[tokio::test]
    async fn the_newest_version_is_there_until_it_goes() {
        let (_dir, _clock, stores) = super::super::tests::stores().await;
        let objects = stores.objects();
        assert_eq!(objects.used("bkt_1").await.unwrap(), (0, 0));
        assert!(
            objects
                .write(object("a", "1", 10), false)
                .await
                .unwrap()
                .unwrap()
                .is_empty()
        );
        assert!(
            objects
                .write(object("a", "2", 20), false)
                .await
                .unwrap()
                .unwrap()
                .is_empty()
        );
        let gone = objects
            .write(object("a", "2", 25), false)
            .await
            .unwrap()
            .unwrap();
        assert!(
            objects
                .write(object("a", "3", 1), true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(objects.others("bkt_1", "a", "2").await.unwrap(), 1);
        assert_eq!(gone[0].size, 20);
        assert_eq!(objects.used("bkt_1").await.unwrap(), (2, 35));
        let now = objects.get("bkt_1", "a", None).await.unwrap().unwrap();
        assert_eq!(now.version, "2");
        objects.remove(&now).await.unwrap();
        let now = objects.get("bkt_1", "a", None).await.unwrap().unwrap();
        assert_eq!((now.version.as_str(), now.latest), ("1", true));
        assert_eq!(objects.unchecked(Utc::now(), 9).await.unwrap().len(), 1);
        objects.checked(now.id, Some("cut")).await.unwrap();
        assert_eq!(objects.broken("bkt_1").await.unwrap().len(), 1);
        let long_ago = Utc::now() - chrono::Duration::days(9999);
        assert!(objects.unchecked(long_ago, 9).await.unwrap().is_empty());
        assert_eq!(objects.parts("bkt_1").await.unwrap(), ["[]"]);
    }

    #[tokio::test]
    async fn the_keys_are_in_the_order_of_their_bytes() {
        let (_dir, _clock, stores) = super::super::tests::stores().await;
        let objects = stores.objects();
        let keys = ["b", "a/2", "a/1", "a.b", "a/é", "a0", "B", "a/%_"];
        for key in keys {
            objects
                .write(object(key, NULL_VERSION, 1), false)
                .await
                .unwrap();
        }
        let list = async |page: Page| {
            let found = objects.page("bkt_1", &page).await.unwrap();
            found.into_iter().map(|o| o.key).collect::<Vec<_>>()
        };
        let all = Page {
            limit: 100,
            ..Page::default()
        };
        let mut sorted = keys.to_vec();
        sorted.sort_unstable();
        assert_eq!(list(all.clone()).await, sorted);
        let under = Page {
            prefix: "a/".into(),
            ..all.clone()
        };
        assert_eq!(list(under.clone()).await, ["a/%_", "a/1", "a/2", "a/é"]);
        let after = Page {
            after: Some("a/1".into()),
            limit: 1,
            ..under
        };
        assert_eq!(list(after).await, ["a/2"]);
        let last = Page {
            prefix: "\u{10ffff}".into(),
            ..all
        };
        assert!(list(last).await.is_empty());
        assert_eq!(after_all("a\u{d7ff}").unwrap(), "a\u{e000}");
    }
}
