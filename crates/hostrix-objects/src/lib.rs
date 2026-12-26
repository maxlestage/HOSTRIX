//! # HOSTRIX objects
//!
//! Files kept by name in buckets, for the programs that speak S3
//! ([`s3::app`]) and for the API.
//!
//! - **What a bucket is** is a resource like the others: written in the
//!   common store, which checks the quota of the organisation. Its size is
//!   the most it may hold.
//! - **Nothing is in clear on the disk** ([`blob`](self)): each bucket has
//!   its key, wrapped by the master key of the secrets. A bucket removed is
//!   unreadable, in the backups of its files too.
//! - **What is answered is kept**: an object is there once its file and its
//!   record are on the disk. Stopped in the middle, only files nothing
//!   refers to are left; [`Objects::sweep`] takes them away.
//! - **Every object is read again** from time to time ([`Objects::check`]):
//!   one that is not right is said, never given.
//! - **Copied elsewhere** as they are written ([`CopySource`]): what is
//!   lost or damaged here comes back from there ([`Objects::mend`]).
//! - **What is kept cannot go**: with [`Settings::keep_days`], no version is
//!   removed before, by anyone who has a key.

mod blob;
mod copies;
mod keys;
pub mod s3;
mod uploads;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::{Stream, StreamExt as _};
use hostrix_contracts::cloud::{
    Applied, Capacity, Change, CopySource, Filter, NewResource, Operation, Resource, ResourceId,
    ResourceKind, ResourceStore,
};
use hostrix_contracts::prelude::*;
use hostrix_contracts::usage::{Carried, Carries};
pub use hostrix_database::models::{ObjectKey, StoredObject};
use hostrix_database::stores::Stores;
use hostrix_database::stores::objects::{NULL_VERSION, Page, after_all};
use hostrix_secrets::Vault;
use md5::{Digest as _, Md5};
use serde::{Deserialize, Serialize};

pub use crate::keys::{NewKey, Signed};
pub use crate::uploads::{PartSent, UploadView};

/// The longest key of an object, in bytes.
pub const MAX_KEY: usize = 1024;
/// The most that is written at once; beyond, in parts.
pub const MAX_PUT: u64 = 5 << 30;
/// The most keys answered at once.
pub const MAX_LISTED: u64 = 1000;
/// How old a file nothing refers to is, when it goes away.
const ORPHAN: Duration = Duration::from_secs(24 * 3600);

/// What comes in, or goes out.
pub type Bytestream = Pin<Box<dyn Stream<Item = HostrixResult<Bytes>> + Send>>;

/// What a bucket does with what it is given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Whether anyone may read its objects, without a key.
    pub public: bool,
    /// Whether what is replaced or deleted is kept, as an older version.
    pub versions: bool,
    /// For how many days a version cannot be removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_days: Option<u32>,
    /// After how many days an object is deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expire_days: Option<u32>,
    /// For how many days a version replaced is still kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_days: Option<u32>,
}

impl Settings {
    /// Whether they hold together.
    pub fn check(&self) -> HostrixResult<()> {
        let days = [self.keep_days, self.expire_days, self.old_days];
        if days.iter().flatten().any(|&d| d == 0 || d > 36_500) {
            return Err(HostrixError::invalid(
                "a number of days is between 1 and 36500",
            ));
        }
        if !self.versions && (self.keep_days.is_some() || self.old_days.is_some()) {
            return Err(HostrixError::invalid(
                "only a bucket that keeps the versions can say for how long",
            ));
        }
        if let (Some(keep), Some(old)) = (self.keep_days, self.old_days)
            && old < keep
        {
            return Err(HostrixError::invalid(format!(
                "a version cannot go after {old} days when it is kept for {keep}"
            )));
        }
        Ok(())
    }
}

/// A bucket.
#[derive(Debug, Clone)]
pub struct Bucket {
    /// Its resource.
    pub resource: Resource,
    /// The organisation it belongs to.
    pub organization: OrganizationId,
    /// What it does with what it is given.
    pub settings: Settings,
}

impl Bucket {
    /// Its name, that no other bucket of the installation has.
    pub fn name(&self) -> &str {
        &self.resource.name
    }

    /// The most bytes it holds.
    pub fn limit(&self) -> u64 {
        self.resource.capacity.disk_mib << 20
    }

    fn id(&self) -> String {
        self.resource.id.to_string()
    }
}

/// A bucket to make.
#[derive(Debug, Clone)]
pub struct NewBucket {
    /// The organisation it belongs to.
    pub organization: OrganizationId,
    /// Its name.
    pub name: String,
    /// The most it holds, in MiB.
    pub limit_mib: u64,
    /// What it does with what it is given.
    pub settings: Settings,
}

/// What a bucket holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Held {
    /// How many objects, every version of them.
    pub objects: u64,
    /// Their bytes.
    pub bytes: u64,
    /// The bytes of what is being sent.
    pub arriving: u64,
}

/// A file of an object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Part {
    file: String,
    size: u64,
}

/// An object to write.
#[derive(Debug, Clone, Default)]
pub struct NewObject {
    /// Its key.
    pub key: String,
    /// Its bytes.
    pub size: u64,
    /// Its type.
    pub content_type: Option<String>,
    /// The other headers it is given back with.
    pub headers: BTreeMap<String, String>,
    /// The MD5 its content must have.
    pub md5: Option<[u8; 16]>,
    /// Only if there is nothing at this key.
    pub absent: bool,
}

/// What is listed of a bucket.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    /// The keys that begin so.
    pub prefix: String,
    /// What comes after it in a key is a folder: told once.
    pub delimiter: String,
    /// After this key, or this folder.
    pub after: Option<String>,
    /// The versions of the key `after` older than this one too.
    pub after_version: Option<String>,
    /// Every version.
    pub versions: bool,
    /// How many at most.
    pub limit: u64,
}

/// What was found in a bucket.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    /// The objects.
    pub objects: Vec<StoredObject>,
    /// The folders.
    pub folders: Vec<String>,
    /// From where to go on, when there is more: a key or a folder, and the
    /// version of it.
    pub next: Option<(String, Option<String>)>,
}

/// What [`Objects::sweep`] took away.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    /// Objects and versions whose time had come.
    pub objects: u64,
    /// Uploads nobody finished.
    pub uploads: u64,
    /// Files nothing referred to.
    pub files: u64,
}

/// The buckets of an installation. A clone is the same one.
#[derive(Clone)]
pub struct Objects(Arc<Inner>);

struct Inner {
    store: Arc<dyn ResourceStore>,
    stores: Stores,
    vault: Vault,
    root: PathBuf,
    keys: Mutex<HashMap<ResourceId, [u8; 32]>>,
    held: Mutex<HashMap<ResourceId, Held>>,
    /// What went through each bucket, that nobody counted yet.
    carried: Mutex<HashMap<String, Carried>>,
    /// One at a time: making a bucket, counting what one holds.
    alone: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for Objects {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Objects")
            .field("root", &self.0.root)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn days(now: DateTime<Utc>, days: u32) -> DateTime<Utc> {
    now - chrono::Duration::days(days.into())
}

fn json<T: Serialize>(value: &T) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(e.to_string()))
}

fn parts(object: &StoredObject) -> HostrixResult<Vec<Part>> {
    serde_json::from_str(&object.parts)
        .map_err(|e| HostrixError::other(format!("the files of `{}`: {e}", object.key)))
}

/// Room taken in a bucket for what arrives, given back when it is dropped.
struct Room {
    inner: Arc<Inner>,
    id: ResourceId,
    bytes: u64,
}

impl Room {
    /// What arrived stays, counted apart until it is an object.
    fn keep(mut self) {
        self.bytes = 0;
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.inner.count(self.id, |held| {
            held.arriving = held.arriving.saturating_sub(self.bytes);
        });
    }
}

impl Inner {
    fn count(&self, id: ResourceId, change: impl FnOnce(&mut Held)) {
        if let Some(held) = lock(&self.held).get_mut(&id) {
            change(held);
        }
    }
}

impl Carries for Objects {
    fn take(&self) -> Vec<Carried> {
        std::mem::take(&mut *lock(&self.0.carried))
            .into_values()
            .collect()
    }

    fn put_back(&self, carried: Carried) {
        self.carry(&carried.of, |now| {
            now.rx_bytes += carried.rx_bytes;
            now.tx_bytes += carried.tx_bytes;
            now.requests += carried.requests;
        });
    }
}

impl Objects {
    /// Counts what goes through the bucket `of`.
    fn carry(&self, of: &str, change: impl FnOnce(&mut Carried)) {
        let mut all = lock(&self.0.carried);
        change(all.entry(of.to_owned()).or_insert_with(|| Carried {
            of: of.to_owned(),
            rx_bytes: 0,
            tx_bytes: 0,
            requests: 0,
        }));
    }

    /// The buckets kept in `store`, their objects in the folder `root`.
    pub fn new(store: Arc<dyn ResourceStore>, stores: Stores, vault: Vault, root: PathBuf) -> Self {
        Self(Arc::new(Inner {
            store,
            stores,
            vault,
            root,
            keys: Mutex::default(),
            held: Mutex::default(),
            carried: Mutex::default(),
            alone: tokio::sync::Mutex::default(),
        }))
    }

    fn dir(&self, id: ResourceId) -> PathBuf {
        self.0.root.join(id.to_string())
    }

    /// The key of a bucket.
    async fn key(&self, id: ResourceId) -> HostrixResult<[u8; 32]> {
        if let Some(key) = lock(&self.0.keys).get(&id) {
            return Ok(*key);
        }
        let key = self.0.vault.data_key(&id.to_string()).await?;
        lock(&self.0.keys).insert(id, *key.expose());
        Ok(*key.expose())
    }

    // ----- the buckets ----------------------------------------------------

    /// The buckets of an organisation, by name; all of them without one.
    pub async fn buckets(&self, of: Option<OrganizationId>) -> HostrixResult<Vec<Bucket>> {
        let filter = Filter {
            organization: of,
            ..Filter::kind(ResourceKind::Bucket)
        };
        let mut found = Vec::new();
        for resource in self.0.store.list(&filter).await? {
            found.push(bucket(resource)?);
        }
        found.sort_by(|a, b| a.name().cmp(b.name()));
        Ok(found)
    }

    /// The bucket of this name.
    pub async fn bucket(&self, name: &str) -> HostrixResult<Bucket> {
        let mut all = self.buckets(None).await?.into_iter();
        all.find(|b| b.name() == name)
            .ok_or_else(|| HostrixError::not_found("bucket", name))
    }

    /// Makes a bucket.
    pub async fn create(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        new: NewBucket,
    ) -> HostrixResult<Applied> {
        let fine = (3..=63).contains(&new.name.len())
            && new.name.starts_with(|c: char| c.is_ascii_alphanumeric());
        if !fine {
            return Err(HostrixError::invalid(
                "the name of a bucket has 3 to 63 lower-case letters, digits and dashes",
            ));
        }
        limit(new.limit_mib)?;
        new.settings.check()?;
        let _alone = self.0.alone.lock().await;
        let taken = self.bucket(&new.name).await;
        if taken.is_ok_and(|b| b.organization != new.organization) {
            return Err(HostrixError::Conflict(format!(
                "there is already a bucket `{}` on this installation",
                new.name
            )));
        }
        let resource = NewResource::new(ResourceKind::Bucket, new.name)
            .of(new.organization)
            .taking(room(new.limit_mib))
            .spec(&new.settings)?;
        let operation = Operation::create(key, resource).by(by);
        self.0.store.apply(&operation).await
    }

    /// Changes what a bucket does, or the most it holds; `expect`: the
    /// version of it this was decided on.
    pub async fn change(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        bucket: &Bucket,
        expect: Option<u64>,
        settings: Settings,
        limit_mib: Option<u64>,
    ) -> HostrixResult<Applied> {
        settings.check()?;
        if let Some(mib) = limit_mib {
            limit(mib)?;
        }
        // Who holds a key could shorten it, else, then delete.
        if settings.keep_days < bucket.settings.keep_days {
            return Err(HostrixError::Conflict(format!(
                "what is in `{}` is kept for {} days: this only grows",
                bucket.name(),
                bucket.settings.keep_days.unwrap_or(0)
            )));
        }
        let change = Change::Update {
            id: bucket.resource.id,
            expect: Some(expect.unwrap_or(bucket.resource.version)),
            spec: Some(
                serde_json::to_value(&settings).map_err(|e| HostrixError::other(e.to_string()))?,
            ),
            capacity: limit_mib.map(room),
        };
        let operation = Operation::new(key, change).by(by);
        self.0.store.apply(&operation).await
    }

    /// Takes away a bucket that holds nothing any more, and its key.
    pub async fn remove(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        bucket: &Bucket,
    ) -> HostrixResult<Applied> {
        let id = bucket.resource.id;
        let _alone = self.0.alone.lock().await;
        let held = self.count(bucket).await?;
        if held.objects > 0 || held.arriving > 0 {
            return Err(HostrixError::Conflict(format!(
                "`{}` is not empty: {} objects, every version counted, and {} bytes being sent",
                bucket.name(),
                held.objects,
                held.arriving
            )));
        }
        let change = Change::Remove { id, expect: None };
        let operation = Operation::new(key, change).by(by);
        let done = self.0.store.apply(&operation).await?;
        lock(&self.0.held).remove(&id);
        lock(&self.0.keys).remove(&id);
        self.0.vault.forget_data_key(&id.to_string()).await?;
        match tokio::fs::remove_dir_all(self.dir(id)).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(done),
        }
    }

    /// What a bucket holds.
    pub async fn held(&self, bucket: &Bucket) -> HostrixResult<Held> {
        if let Some(held) = lock(&self.0.held).get(&bucket.resource.id) {
            return Ok(*held);
        }
        let _alone = self.0.alone.lock().await;
        self.count(bucket).await
    }

    /// The same, nothing else being counted meanwhile. Nothing is written in
    /// a bucket before it was counted.
    async fn count(&self, bucket: &Bucket) -> HostrixResult<Held> {
        let id = bucket.resource.id;
        if let Some(held) = lock(&self.0.held).get(&id) {
            return Ok(*held);
        }
        let (objects, bytes) = self.0.stores.objects().used(&id.to_string()).await?;
        let held = Held {
            objects,
            bytes,
            arriving: uploads::arrived(&self.dir(id)).await?,
        };
        lock(&self.0.held).insert(id, held);
        Ok(held)
    }

    /// Takes room for `bytes`, if there is.
    async fn take(&self, bucket: &Bucket, bytes: u64) -> HostrixResult<Room> {
        self.held(bucket).await?;
        let id = bucket.resource.id;
        let mut all = lock(&self.0.held);
        let held = all
            .get_mut(&id)
            .ok_or_else(|| HostrixError::not_found("bucket", bucket.name()))?;
        let used = held.bytes.saturating_add(held.arriving);
        if used.saturating_add(bytes) > bucket.limit() {
            return Err(HostrixError::LimitExceeded(format!(
                "`{}` holds {used} of {} bytes: {bytes} more do not fit",
                bucket.name(),
                bucket.limit()
            )));
        }
        held.arriving += bytes;
        Ok(Room {
            inner: Arc::clone(&self.0),
            id,
            bytes,
        })
    }

    // ----- the objects ----------------------------------------------------

    /// Writes what comes in a file: its part, and its MD5.
    async fn receive(
        &self,
        bucket: &Bucket,
        mut body: Bytestream,
        size: u64,
    ) -> HostrixResult<(Part, [u8; 16])> {
        let id = bucket.resource.id;
        let mut writer = blob::Writer::new(&self.dir(id), &self.key(id).await?).await?;
        let mut md5 = Md5::new();
        while let Some(bytes) = body.next().await {
            let bytes = bytes?;
            if writer.size() + bytes.len() as u64 > size {
                return Err(HostrixError::invalid(format!(
                    "more came than the {size} bytes said"
                )));
            }
            md5.update(&bytes);
            writer.write(&bytes).await?;
        }
        if writer.size() != size {
            return Err(HostrixError::invalid(format!(
                "{} bytes came of the {size} said",
                writer.size()
            )));
        }
        let file = writer.finish().await?;
        Ok((Part { file, size }, md5.finalize().into()))
    }

    /// Writes an object.
    pub async fn put(
        &self,
        bucket: &Bucket,
        new: NewObject,
        body: Bytestream,
    ) -> HostrixResult<StoredObject> {
        check_key(&new.key)?;
        if new.size > MAX_PUT {
            return Err(HostrixError::LimitExceeded(format!(
                "{MAX_PUT} bytes are written at once, at most: send it in parts"
            )));
        }
        let _room = self.take(bucket, new.size).await?;
        let (part, md5) = self.receive(bucket, body, new.size).await?;
        if new.md5.is_some_and(|said| said != md5) {
            self.erase(bucket, std::slice::from_ref(&part)).await;
            return Err(HostrixError::invalid(DIGEST));
        }
        let parts = [part];
        let made = self.object(bucket, &new, blob::hex(&md5), &parts)?;
        let written = self.write(bucket, made, new.absent).await?;
        if written.is_none() {
            self.erase(bucket, &parts).await;
        }
        written.ok_or_else(|| HostrixError::Conflict(THERE.into()))
    }

    fn object(
        &self,
        bucket: &Bucket,
        new: &NewObject,
        etag: String,
        parts: &[Part],
    ) -> HostrixResult<StoredObject> {
        Ok(StoredObject {
            id: 0,
            bucket: bucket.id(),
            key: new.key.clone(),
            version: version(bucket)?,
            latest: true,
            deleted: false,
            size: parts.iter().map(|p| p.size).sum::<u64>().cast_signed(),
            etag,
            content_type: new.content_type.clone(),
            headers: json(&new.headers)?,
            parts: json(&parts)?,
            written_at: self.0.stores.now(),
            replaced_at: None,
            checked_at: None,
            broken: None,
        })
    }

    /// Keeps the record of an object whose files are there; none when
    /// something is at its key, and nothing was to be.
    async fn write(
        &self,
        bucket: &Bucket,
        object: StoredObject,
        absent: bool,
    ) -> HostrixResult<Option<StoredObject>> {
        // On an error it may be written all the same: the files are left to
        // the sweep, which knows.
        let objects = self.0.stores.objects();
        let Some(gone) = objects.write(object.clone(), absent).await? else {
            return Ok(None);
        };
        self.0.count(bucket.resource.id, |held| {
            held.objects += 1;
            held.bytes += object.size.cast_unsigned();
        });
        self.gone(bucket, &gone, &parts(&object)?).await?;
        Ok(Some(object))
    }

    /// Counts out objects whose record is gone, and erases their files but
    /// those `kept`.
    async fn gone(
        &self,
        bucket: &Bucket,
        objects: &[StoredObject],
        kept: &[Part],
    ) -> HostrixResult<()> {
        for object in objects {
            self.0.count(bucket.resource.id, |held| {
                held.objects = held.objects.saturating_sub(1);
                held.bytes = held.bytes.saturating_sub(object.size.cast_unsigned());
            });
            let mut files = parts(object)?;
            files.retain(|part| !kept.contains(part));
            self.erase(bucket, &files).await;
        }
        Ok(())
    }

    /// Erases files nothing refers to; one that stays goes at the sweep.
    async fn erase(&self, bucket: &Bucket, parts: &[Part]) {
        for part in parts {
            let path = blob::path(&self.dir(bucket.resource.id), &part.file);
            if let Err(error) = tokio::fs::remove_file(&path).await {
                tracing::warn!(path = %path.display(), %error, "a file of an object stays");
            }
        }
    }

    /// The object at a key: this version, or the one there now.
    pub async fn get(
        &self,
        bucket: &Bucket,
        key: &str,
        version: Option<&str>,
    ) -> HostrixResult<StoredObject> {
        let found = self
            .0
            .stores
            .objects()
            .get(&bucket.id(), key, version)
            .await?;
        found.ok_or_else(|| HostrixError::not_found("object", key))
    }

    /// The bytes `from` to `to` (that one not included) of an object.
    pub async fn read(
        &self,
        bucket: &Bucket,
        object: &StoredObject,
        from: u64,
        to: u64,
    ) -> HostrixResult<Bytestream> {
        let id = bucket.resource.id;
        let (dir, key) = (self.dir(id), self.key(id).await?);
        // What of each file is in between.
        let mut start = 0;
        let mut wanted = Vec::new();
        for part in parts(object)? {
            let end = start + part.size;
            if from < end && to > start {
                wanted.push((part.clone(), from.max(start) - start, to.min(end) - start));
            }
            start = end;
        }
        let mut wanted = wanted.into_iter();
        // The first one now: an object that cannot be read is said to be.
        let mut open = match wanted.next() {
            Some((part, from, to)) => Some(
                blob::Reader::open(&dir, &key, &part.file, part.size, from, to)
                    .await
                    .map_err(|e| HostrixError::from(e).context(unreadable(object)))?,
            ),
            None => None,
        };
        let what = unreadable(object);
        let first = match &mut open {
            Some(reader) => reader
                .next()
                .await
                .map_err(|e| HostrixError::from(e).context(what.clone()))?,
            None => None,
        };
        let rest = futures_util::stream::try_unfold(
            (open, wanted, dir, key),
            move |(mut open, mut wanted, dir, key)| {
                let what = what.clone();
                async move {
                    let failed = |e: std::io::Error| HostrixError::from(e).context(what.clone());
                    loop {
                        let Some(reader) = &mut open else {
                            return Ok(None);
                        };
                        if let Some(bytes) = reader.next().await.map_err(failed)? {
                            return Ok(Some((bytes, (open, wanted, dir, key))));
                        }
                        open = match wanted.next() {
                            Some((part, from, to)) => Some(
                                blob::Reader::open(&dir, &key, &part.file, part.size, from, to)
                                    .await
                                    .map_err(failed)?,
                            ),
                            None => None,
                        };
                    }
                }
            },
        );
        let first = futures_util::stream::iter(first.map(Ok));
        Ok(Box::pin(first.chain(rest)))
    }

    /// Deletes what is at a key. Without a version, a bucket that keeps them
    /// only writes that it was deleted: that is answered. With one, it is
    /// gone for good, and answered too.
    pub async fn delete(
        &self,
        bucket: &Bucket,
        key: &str,
        version: Option<&str>,
    ) -> HostrixResult<Option<StoredObject>> {
        check_key(key)?;
        self.held(bucket).await?;
        let objects = self.0.stores.objects();
        let id = bucket.id();
        let there = objects.get(&id, key, version).await?;
        if version.is_none() {
            let others = objects.others(&id, key, NULL_VERSION).await?;
            if bucket.settings.versions || others > 0 {
                let marker = StoredObject {
                    deleted: true,
                    checked_at: None,
                    ..self.object(
                        bucket,
                        &NewObject {
                            key: key.to_owned(),
                            ..NewObject::default()
                        },
                        String::new(),
                        &[],
                    )?
                };
                return self.write(bucket, marker, false).await;
            }
        }
        let Some(object) = there else {
            return Ok(None);
        };
        self.may_go(bucket, &object)?;
        objects.remove(&object).await?;
        self.gone(bucket, std::slice::from_ref(&object), &[])
            .await?;
        Ok(Some(object))
    }

    /// Whether the time a version is kept for is over.
    fn may_go(&self, bucket: &Bucket, object: &StoredObject) -> HostrixResult<()> {
        let Some(keep) = bucket.settings.keep_days else {
            return Ok(());
        };
        if object.deleted || object.written_at <= days(self.0.stores.now(), keep) {
            return Ok(());
        }
        let until = object.written_at + chrono::Duration::days(keep.into());
        Err(HostrixError::Permission(format!(
            "this version of `{}` is kept until {}",
            object.key,
            until.format("%Y-%m-%d %H:%M UTC")
        )))
    }

    /// What there is in a bucket, by key.
    pub async fn list(&self, bucket: &Bucket, wanted: &Wanted) -> HostrixResult<Listing> {
        let id = bucket.id();
        let limit = wanted.limit.min(MAX_LISTED) as usize;
        let mut listing = Listing::default();
        if limit == 0 {
            return Ok(listing);
        }
        let mut page = Page {
            prefix: wanted.prefix.clone(),
            after: wanted.after.clone(),
            versions: wanted.versions,
            limit: limit as u64 + 1,
            ..Page::default()
        };
        if let (Some(after), Some(version)) = (&wanted.after, &wanted.after_version) {
            page.under = Some(self.get(bucket, after, Some(version)).await?.id);
        }
        let mut last = None;
        'pages: loop {
            let found = self.0.stores.objects().page(&id, &page).await?;
            let more = found.len() as u64 == page.limit;
            for object in found {
                let folder = folder(&object.key, wanted);
                // Told already, by who asked for what is after it.
                let told = folder.is_some_and(|f| wanted.after.as_deref() >= Some(f));
                if !told && listing.objects.len() + listing.folders.len() == limit {
                    listing.next = last;
                    break 'pages;
                }
                if let Some(folder) = folder {
                    let folder = folder.to_owned();
                    // All that is in it at once, however much there is.
                    page.from = after_all(&folder);
                    (page.after, page.under) = (None, None);
                    if !told {
                        last = Some((folder.clone(), None));
                        listing.folders.push(folder);
                    }
                    if page.from.is_none() {
                        break 'pages;
                    }
                    continue 'pages;
                }
                let version = wanted.versions.then(|| object.version.clone());
                last = Some((object.key.clone(), version));
                page.after = Some(object.key.clone());
                page.under = wanted.versions.then_some(object.id);
                listing.objects.push(object);
            }
            if !more {
                break;
            }
        }
        Ok(listing)
    }

    // ----- what time does -------------------------------------------------

    /// Takes away what has no reason to be any more: the objects whose time
    /// came, the uploads nobody finished, the files nothing refers to.
    pub async fn sweep(&self) -> HostrixResult<Swept> {
        let mut swept = Swept::default();
        for bucket in self.buckets(None).await? {
            self.held(&bucket).await?;
            swept.objects += self.expire(&bucket).await?;
            swept.uploads += self.abandoned(&bucket).await?;
            swept.files += self.orphans(&bucket).await?;
        }
        Ok(swept)
    }

    async fn expire(&self, bucket: &Bucket) -> HostrixResult<u64> {
        let (objects, id) = (self.0.stores.objects(), bucket.id());
        let mut count = 0;
        if let Some(after) = bucket.settings.expire_days {
            let before = days(self.0.stores.now(), after);
            loop {
                let old = objects.older(&id, before, false, MAX_LISTED).await?;
                if old.is_empty() {
                    break;
                }
                for object in old {
                    self.delete(bucket, &object.key, None).await?;
                    count += 1;
                }
            }
        }
        if let Some(after) = bucket.settings.old_days {
            let before = days(self.0.stores.now(), after);
            loop {
                let old = objects.older(&id, before, true, MAX_LISTED).await?;
                if old.is_empty() {
                    break;
                }
                for object in old {
                    objects.remove(&object).await?;
                    self.gone(bucket, &[object], &[]).await?;
                    count += 1;
                }
            }
            // What says that something was deleted, once nothing of it is
            // left.
            let mut last = 0;
            loop {
                let markers = objects.markers(&id, last, MAX_LISTED).await?;
                let Some(end) = markers.last() else {
                    break;
                };
                last = end.id;
                for marker in markers {
                    if objects.others(&id, &marker.key, &marker.version).await? == 0 {
                        objects.remove(&marker).await?;
                        self.gone(bucket, &[marker], &[]).await?;
                    }
                }
            }
        }
        Ok(count)
    }

    /// Erases the files nothing refers to since a day.
    async fn orphans(&self, bucket: &Bucket) -> HostrixResult<u64> {
        let dir = self.dir(bucket.resource.id);
        let old = old_files(&dir.join("files"), ORPHAN).await?;
        if old.is_empty() {
            return Ok(0);
        }
        // In this order: an upload that ends meanwhile is an object then.
        let mut used: HashSet<String> = uploads::files(&dir).await?;
        for said in self.0.stores.objects().parts(&bucket.id()).await? {
            let parts: Vec<Part> = serde_json::from_str(&said)
                .map_err(|e| HostrixError::other(format!("the files of an object: {e}")))?;
            used.extend(parts.into_iter().map(|p| p.file));
        }
        let mut count = 0;
        for path in old {
            let name = path.file_name().and_then(|n| n.to_str());
            if name.is_some_and(|name| !used.contains(name)) {
                tokio::fs::remove_file(&path).await?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Reads again `limit` of the objects not read since `since`, and keeps
    /// what is found: how many were read, and those that are not right.
    pub async fn check(
        &self,
        since: DateTime<Utc>,
        limit: u64,
    ) -> HostrixResult<(u64, Vec<StoredObject>)> {
        let buckets = self.buckets(None).await?;
        let mut broken = Vec::new();
        let mut read = 0;
        for mut object in self.0.stores.objects().unchecked(since, limit).await? {
            let Some(bucket) = buckets.iter().find(|b| b.id() == object.bucket) else {
                continue;
            };
            let found = self.whole(bucket, &object).await;
            read += 1;
            // Replaced or deleted meanwhile: its files went with it.
            let now = self.0.stores.objects();
            let there = now
                .get(&object.bucket, &object.key, Some(&object.version))
                .await?;
            if there.is_none_or(|now| now.id != object.id) {
                continue;
            }
            let said = found.err().map(|e| e.to_string());
            now.checked(object.id, said.as_deref()).await?;
            if said.is_some() {
                object.broken = said;
                broken.push(object);
            }
        }
        Ok((read, broken))
    }

    async fn whole(&self, bucket: &Bucket, object: &StoredObject) -> HostrixResult<()> {
        let size = object.size.cast_unsigned();
        let mut body = self.read(bucket, object, 0, size).await?;
        while let Some(bytes) = body.next().await {
            bytes?;
        }
        Ok(())
    }

    /// The objects of a bucket found altered.
    pub async fn broken(&self, bucket: &Bucket) -> HostrixResult<Vec<StoredObject>> {
        self.0.stores.objects().broken(&bucket.id()).await
    }
}

/// What came is not what was said.
pub(crate) const DIGEST: &str = "what came does not have the digest that was said";
/// Something is at the key, and nothing was to be.
pub(crate) const THERE: &str = "there is already an object at this key";

fn unreadable(object: &StoredObject) -> String {
    format!("reading `{}`", object.key)
}

fn bucket(resource: Resource) -> HostrixResult<Bucket> {
    let organization = resource.organization.ok_or_else(|| {
        HostrixError::other(format!("the bucket `{}` belongs to nobody", resource.name))
    })?;
    Ok(Bucket {
        settings: resource.spec()?,
        organization,
        resource,
    })
}

fn limit(mib: u64) -> HostrixResult<()> {
    match mib {
        1..=0xFFFF_FFFF => Ok(()),
        _ => Err(HostrixError::invalid("a bucket holds 1 MiB or more")),
    }
}

fn room(mib: u64) -> Capacity {
    Capacity {
        disk_mib: mib,
        ..Capacity::default()
    }
}

/// The version of what is written now.
fn version(bucket: &Bucket) -> HostrixResult<String> {
    Ok(match bucket.settings.versions {
        true => blob::hex(&blob::random::<16>()?),
        false => NULL_VERSION.to_owned(),
    })
}

/// Whether an object can have this key: what XML cannot say is refused.
pub fn check_key(key: &str) -> HostrixResult<()> {
    let said = |c: char| !(c.is_control() && !matches!(c, '\t' | '\n' | '\r'));
    if key.is_empty() || key.len() > MAX_KEY || !key.chars().all(said) {
        return Err(HostrixError::invalid(format!(
            "the key of an object has 1 to {MAX_KEY} bytes, without control characters"
        )));
    }
    Ok(())
}

/// The folder a key is in, when it is told instead of the key.
fn folder<'a>(key: &'a str, wanted: &Wanted) -> Option<&'a str> {
    if wanted.delimiter.is_empty() {
        return None;
    }
    let rest = key.strip_prefix(wanted.prefix.as_str())?;
    let at = rest.find(&wanted.delimiter)?;
    key.get(..wanted.prefix.len() + at + wanted.delimiter.len())
}

/// The files under `dir` not written since `age`.
async fn old_files(dir: &Path, age: Duration) -> HostrixResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let mut entries = match tokio::fs::read_dir(&folder).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        while let Some(entry) = entries.next_entry().await? {
            // Gone since it was listed.
            let Ok(about) = entry.metadata().await else {
                continue;
            };
            if about.is_dir() {
                folders.push(entry.path());
            } else if about.modified()?.elapsed().is_ok_and(|e| e >= age) {
                found.push(entry.path());
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
