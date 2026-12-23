//! What is sent in parts, each of them a file. What an upload is and has is
//! written beside the files of its bucket until it ends:
//! `uploads/<upload>/upload.json`, and one `<number>.json` for each part.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_database::models::StoredObject;
use hostrix_database::stores::objects::Page;
use md5::{Digest as _, Md5};
use serde::{Deserialize, Serialize};

use crate::{
    Bucket, Bytestream, DIGEST, MAX_LISTED, MAX_PUT, NewObject, Objects, Part, blob, check_key,
    json,
};

/// The most parts of an object.
pub(crate) const MAX_PARTS: u32 = 10_000;
/// The most uploads there are at once in a bucket.
const MAX_UPLOADS: usize = 1000;
/// How long an upload nobody goes on with is kept.
const ABANDONED: Duration = Duration::from_secs(7 * 24 * 3600);

/// An upload that goes on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadView {
    /// Its identifier.
    #[serde(skip)]
    pub id: String,
    /// The key of the object to come.
    pub key: String,
    content_type: Option<String>,
    headers: BTreeMap<String, String>,
    /// When it began.
    pub started_at: DateTime<Utc>,
}

/// A part that came.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartSent {
    /// Its number.
    #[serde(skip)]
    pub number: u32,
    /// Its MD5.
    pub etag: String,
    /// Its bytes.
    pub size: u64,
    file: String,
    /// When it came.
    pub sent_at: DateTime<Utc>,
}

async fn entries(dir: &Path) -> HostrixResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(e) => return Err(e.into()),
    };
    while let Some(entry) = entries.next_entry().await? {
        found.push(entry.path());
    }
    Ok(found)
}

async fn read<T: serde::de::DeserializeOwned>(path: &Path) -> HostrixResult<Option<T>> {
    match tokio::fs::read(path).await {
        Ok(text) => serde_json::from_slice(&text)
            .map(Some)
            .map_err(|e| HostrixError::other(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Written whole or not at all.
async fn write<T: Serialize>(path: &Path, value: &T) -> HostrixResult<()> {
    use tokio::io::AsyncWriteExt as _;
    let partial = path.with_extension(format!("{}.partial", blob::hex(&blob::random::<4>()?)));
    let mut file = tokio::fs::File::create(&partial).await?;
    file.write_all(json(value)?.as_bytes()).await?;
    file.sync_all().await?;
    tokio::fs::rename(partial, path).await?;
    Ok(())
}

/// The parts of the upload in the folder `dir`, by number.
async fn sent(dir: &Path) -> HostrixResult<BTreeMap<u32, PartSent>> {
    let mut parts = BTreeMap::new();
    for path in entries(dir).await? {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let number = name.strip_suffix(".json").and_then(|n| n.parse().ok());
        if let Some(number) = number
            && let Some(part) = read::<PartSent>(&path).await?
        {
            parts.insert(number, PartSent { number, ..part });
        }
    }
    Ok(parts)
}

/// The bytes of the parts there are in the folder of a bucket.
pub(crate) async fn arrived(dir: &Path) -> HostrixResult<u64> {
    let mut bytes = 0;
    for upload in entries(&dir.join("uploads")).await? {
        bytes += sent(&upload).await?.values().map(|p| p.size).sum::<u64>();
    }
    Ok(bytes)
}

/// The files of these parts.
pub(crate) async fn files(dir: &Path) -> HostrixResult<HashSet<String>> {
    let mut files = HashSet::new();
    for upload in entries(&dir.join("uploads")).await? {
        files.extend(sent(&upload).await?.into_values().map(|p| p.file));
    }
    Ok(files)
}

impl Objects {
    fn upload_dir(&self, bucket: &Bucket, id: &str) -> HostrixResult<PathBuf> {
        // It is the name of a folder: only one made here.
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HostrixError::not_found("upload", id));
        }
        Ok(self.dir(bucket.resource.id).join("uploads").join(id))
    }

    /// Begins to send an object in parts: the identifier of the upload.
    pub async fn begin(&self, bucket: &Bucket, new: NewObject) -> HostrixResult<String> {
        check_key(&new.key)?;
        self.held(bucket).await?;
        if self.uploads(bucket).await?.len() >= MAX_UPLOADS {
            return Err(HostrixError::LimitExceeded(format!(
                "{MAX_UPLOADS} uploads go on in `{}` already",
                bucket.name()
            )));
        }
        let id = blob::hex(&blob::random::<16>()?);
        let dir = self.upload_dir(bucket, &id)?;
        tokio::fs::create_dir_all(&dir).await?;
        let upload = UploadView {
            id: id.clone(),
            key: new.key,
            content_type: new.content_type,
            headers: new.headers,
            started_at: self.0.stores.now(),
        };
        write(&dir.join("upload.json"), &upload).await?;
        Ok(id)
    }

    /// The uploads that go on in a bucket, by key.
    pub async fn uploads(&self, bucket: &Bucket) -> HostrixResult<Vec<UploadView>> {
        let mut found = Vec::new();
        let dir = self.dir(bucket.resource.id).join("uploads");
        for path in entries(&dir).await? {
            let id = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if let Some(upload) = read::<UploadView>(&path.join("upload.json")).await? {
                let id = id.to_owned();
                found.push(UploadView { id, ..upload });
            }
        }
        found.sort_by(|a, b| (&a.key, a.started_at).cmp(&(&b.key, b.started_at)));
        Ok(found)
    }

    async fn upload(&self, bucket: &Bucket, key: &str, id: &str) -> HostrixResult<UploadView> {
        let path = self.upload_dir(bucket, id)?.join("upload.json");
        read::<UploadView>(&path)
            .await?
            .filter(|upload| upload.key == key)
            .ok_or_else(|| HostrixError::not_found("upload", id))
    }

    /// Writes a part; one of the same number is replaced.
    pub async fn send(
        &self,
        bucket: &Bucket,
        (key, upload): (&str, &str),
        number: u32,
        size: u64,
        md5: Option<[u8; 16]>,
        body: Bytestream,
    ) -> HostrixResult<PartSent> {
        if !(1..=MAX_PARTS).contains(&number) {
            return Err(HostrixError::invalid(format!(
                "the number of a part is between 1 and {MAX_PARTS}"
            )));
        }
        if size > MAX_PUT {
            return Err(HostrixError::LimitExceeded(format!(
                "a part has {MAX_PUT} bytes at most"
            )));
        }
        self.upload(bucket, key, upload).await?;
        let room = self.take(bucket, size).await?;
        let (file, found) = self.receive(bucket, body, size).await?;
        if md5.is_some_and(|said| said != found) {
            self.erase(bucket, &[file]).await;
            return Err(HostrixError::invalid(DIGEST));
        }
        let part = PartSent {
            number,
            etag: blob::hex(&found),
            size,
            file: file.file.clone(),
            sent_at: self.0.stores.now(),
        };
        let path = self
            .upload_dir(bucket, upload)?
            .join(format!("{number}.json"));
        // One at a time: what is replaced is counted out once.
        let _alone = self.0.alone.lock().await;
        if let Err(error) = self.upload(bucket, key, upload).await {
            // Ended meanwhile.
            self.erase(bucket, &[file]).await;
            return Err(error);
        }
        let before = read::<PartSent>(&path).await?;
        write(&path, &part).await?;
        room.keep();
        if let Some(before) = before {
            self.forget(bucket, &[before]).await;
        }
        Ok(part)
    }

    /// Erases parts nothing uses, and gives their room back.
    async fn forget(&self, bucket: &Bucket, parts: &[PartSent]) {
        let bytes: u64 = parts.iter().map(|p| p.size).sum();
        self.0.count(bucket.resource.id, |held| {
            held.arriving = held.arriving.saturating_sub(bytes);
        });
        let files: Vec<Part> = parts.iter().map(PartSent::part).collect();
        self.erase(bucket, &files).await;
    }

    /// The parts that came, by number.
    pub async fn sent(
        &self,
        bucket: &Bucket,
        key: &str,
        upload: &str,
    ) -> HostrixResult<Vec<PartSent>> {
        self.upload(bucket, key, upload).await?;
        let parts = sent(&self.upload_dir(bucket, upload)?).await?;
        Ok(parts.into_values().collect())
    }

    /// Makes the object from these parts, in this order: their numbers, and
    /// the digest each was answered with.
    pub async fn complete(
        &self,
        bucket: &Bucket,
        key: &str,
        upload: &str,
        wanted: &[(u32, String)],
        absent: bool,
    ) -> HostrixResult<StoredObject> {
        let _alone = self.0.alone.lock().await;
        let about = self.upload(bucket, key, upload).await?;
        let dir = self.upload_dir(bucket, upload)?;
        let mut there = sent(&dir).await?;
        if wanted.is_empty() || !wanted.is_sorted_by(|a, b| a.0 < b.0) {
            return Err(HostrixError::invalid(ORDER));
        }
        let mut md5 = Md5::new();
        let mut used = Vec::new();
        for (number, etag) in wanted {
            let refused = || HostrixError::invalid(format!("{PART} {number}"));
            let part = there
                .remove(number)
                .filter(|p| p.etag == etag.trim_matches('"'))
                .ok_or_else(refused)?;
            // Completed before, then stopped, its object replaced since.
            let file = blob::path(&self.dir(bucket.resource.id), &part.file);
            if !tokio::fs::try_exists(file).await? {
                return Err(refused());
            }
            md5.update(bytes_of(&part.etag));
            used.push(part);
        }
        let etag = format!("{}-{}", blob::hex(&md5.finalize()), used.len());
        let new = NewObject {
            key: about.key,
            content_type: about.content_type,
            headers: about.headers,
            ..NewObject::default()
        };
        let parts: Vec<Part> = used.iter().map(PartSent::part).collect();
        let mut object = self.object(bucket, &new, etag, &parts)?;
        if bucket.settings.versions {
            // Asked again after a stop, it is the same version.
            upload.clone_into(&mut object.version);
        }
        // Written as an object first: stopped here, the upload is still
        // there, to be completed again or taken away at the sweep.
        let object = self.write(bucket, object, absent).await?;
        let object = object.ok_or_else(|| HostrixError::Conflict(crate::THERE.into()))?;
        let bytes: u64 = used.iter().map(|p| p.size).sum();
        self.0.count(bucket.resource.id, |held| {
            held.arriving = held.arriving.saturating_sub(bytes);
        });
        tokio::fs::remove_dir_all(&dir).await?;
        let unused: Vec<PartSent> = there.into_values().collect();
        self.forget(bucket, &unused).await;
        Ok(object)
    }

    /// Ends an upload without an object.
    pub async fn abort(&self, bucket: &Bucket, key: &str, upload: &str) -> HostrixResult<()> {
        self.held(bucket).await?;
        let _alone = self.0.alone.lock().await;
        self.upload(bucket, key, upload).await?;
        self.end(bucket, key, upload).await
    }

    async fn end(&self, bucket: &Bucket, key: &str, upload: &str) -> HostrixResult<()> {
        let dir = self.upload_dir(bucket, upload)?;
        let mut parts: Vec<PartSent> = sent(&dir).await?.into_values().collect();
        // Some may be those of an object, when it was stopped as it
        // completed.
        let page = Page {
            prefix: key.to_owned(),
            versions: true,
            limit: MAX_LISTED,
            ..Page::default()
        };
        let there = self.0.stores.objects().page(&bucket.id(), &page).await?;
        for object in there.iter().filter(|object| object.key == key) {
            let used = crate::parts(object)?;
            parts.retain(|part| !used.contains(&part.part()));
        }
        tokio::fs::remove_dir_all(&dir).await?;
        self.forget(bucket, &parts).await;
        Ok(())
    }

    /// Ends the uploads nobody goes on with.
    pub(crate) async fn abandoned(&self, bucket: &Bucket) -> HostrixResult<u64> {
        let long_ago = self.0.stores.now()
            - chrono::Duration::from_std(ABANDONED).unwrap_or(chrono::Duration::days(7));
        let mut count = 0;
        for upload in self.uploads(bucket).await? {
            let _alone = self.0.alone.lock().await;
            let dir = self.upload_dir(bucket, &upload.id)?;
            let sent = sent(&dir).await?;
            let last = sent.values().map(|p| p.sent_at).max();
            if last.unwrap_or(upload.started_at).max(upload.started_at) < long_ago {
                self.end(bucket, &upload.key, &upload.id).await?;
                count += 1;
            }
        }
        Ok(count)
    }
}

/// The parts of an object are not said in their order.
pub(crate) const ORDER: &str = "the parts are said by number, each one once";
/// A part is not there.
pub(crate) const PART: &str = "not a part that came, with that digest:";

impl PartSent {
    fn part(&self) -> Part {
        Part {
            file: self.file.clone(),
            size: self.size,
        }
    }
}

fn bytes_of(hex: &str) -> Vec<u8> {
    let digit = |at: usize| hex.get(at..at + 2);
    (0..hex.len())
        .step_by(2)
        .filter_map(|at| u8::from_str_radix(digit(at)?, 16).ok())
        .collect()
}
