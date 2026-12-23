//! The buckets, as something that is copied elsewhere: the files of their
//! objects, encrypted as they are, and what is said of each.
//!
//! Putting a copy back takes nothing away: what is missing comes back, what
//! is there stays.

use std::io::{BufRead as _, Write as _};

use async_trait::async_trait;
use hostrix_contracts::cloud::CopyFile;

use super::*;

/// The file of a copy that says what the objects are, one a line.
const OBJECTS: &str = "objects.jsonl";

fn read(line: &str) -> HostrixResult<StoredObject> {
    serde_json::from_str(line).map_err(|e| HostrixError::other(format!("a copied object: {e}")))
}

impl Objects {
    /// The files of an object, by the name they have in the copies too.
    pub fn files(&self, object: &StoredObject) -> HostrixResult<Vec<String>> {
        Ok(parts(object)?.into_iter().map(|part| part.file).collect())
    }

    /// Puts the files of a damaged object back from `from`, then reads it
    /// again. An error: they are not right either.
    pub async fn mend(&self, object: &StoredObject, from: &Path) -> HostrixResult<()> {
        let mut buckets = self.buckets(None).await?.into_iter();
        let bucket = buckets
            .find(|bucket| bucket.id() == object.bucket)
            .ok_or_else(|| HostrixError::not_found("bucket", &object.bucket))?;
        for part in parts(object)? {
            self.bring(&bucket, &from.join(&part.file), &part.file)
                .await?;
        }
        self.whole(&bucket, object).await?;
        self.0.stores.objects().checked(object.id, None).await
    }

    /// Puts a file where it is to be, whole.
    async fn bring(&self, bucket: &Bucket, from: &Path, name: &str) -> HostrixResult<()> {
        let to = blob::path(&self.dir(bucket.resource.id), name);
        let folder = to.parent().unwrap_or(Path::new("."));
        tokio::fs::create_dir_all(folder).await?;
        let partial = to.with_extension("partial");
        tokio::fs::copy(from, &partial).await?;
        tokio::fs::File::open(&partial).await?.sync_all().await?;
        tokio::fs::rename(partial, &to).await?;
        Ok(tokio::fs::File::open(folder).await?.sync_all().await?)
    }
}

#[async_trait]
impl CopySource for Objects {
    fn kinds(&self) -> &'static [ResourceKind] {
        &[ResourceKind::Bucket]
    }

    async fn to_copy(&self) -> HostrixResult<Vec<Resource>> {
        let all = self.buckets(None).await?.into_iter();
        Ok(all.map(|bucket| bucket.resource).collect())
    }

    async fn one(&self, id: ResourceId) -> HostrixResult<Resource> {
        self.0.store.get(id).await
    }

    async fn take(&self, of: &Resource, work: &Path) -> HostrixResult<Vec<CopyFile>> {
        let (id, dir) = (of.id.to_string(), self.dir(of.id));
        let said = work.join(OBJECTS);
        let mut file = std::io::BufWriter::new(std::fs::File::create(&said)?);
        let mut files = Vec::new();
        let mut page = Page {
            versions: true,
            limit: MAX_LISTED,
            ..Page::default()
        };
        loop {
            let objects = self.0.stores.objects().page(&id, &page).await?;
            let Some(last) = objects.last() else { break };
            (page.after, page.under) = (Some(last.key.clone()), Some(last.id));
            for mut object in objects {
                for part in parts(&object)? {
                    files.push(CopyFile {
                        path: blob::path(&dir, &part.file),
                        name: part.file,
                        fixed: true,
                    });
                }
                // What is only true here.
                object.id = 0;
                (object.checked_at, object.broken) = (None, None);
                writeln!(file, "{}", json(&object)?)?;
            }
        }
        file.flush()?;
        files.push(CopyFile {
            name: OBJECTS.to_owned(),
            path: said,
            fixed: false,
        });
        Ok(files)
    }

    fn has(&self, of: &Resource, file: &str) -> bool {
        file != OBJECTS && blob::path(&self.dir(of.id), file).is_file()
    }

    async fn put_back(&self, of: &Resource, from: &Path) -> HostrixResult<()> {
        let bucket = bucket(of.clone())?;
        // It is not removed meanwhile.
        let _alone = self.0.alone.lock().await;
        self.count(&bucket).await?;
        let said = std::io::BufReader::new(std::fs::File::open(from.join(OBJECTS))?);
        // The versions of a key come the newest first: they are written the
        // oldest first.
        let mut same: Vec<StoredObject> = Vec::new();
        for line in said.lines() {
            let object = read(&line?)?;
            if same.first().is_some_and(|first| first.key != object.key) {
                self.write_again(&bucket, from, &mut same).await?;
            }
            same.push(object);
        }
        self.write_again(&bucket, from, &mut same).await?;
        Ok(())
    }
}

impl Objects {
    /// Brings back the files an object has lost, as on a new server where
    /// only the database came back.
    async fn refill(
        &self,
        bucket: &Bucket,
        from: &Path,
        there: &StoredObject,
    ) -> HostrixResult<()> {
        let mut brought = false;
        for name in self.files(there)? {
            let came = from.join(&name);
            if !self.has(&bucket.resource, &name) && came.is_file() {
                self.bring(bucket, &came, &name).await?;
                brought = true;
            }
        }
        if brought && self.whole(bucket, there).await.is_ok() {
            self.0.stores.objects().checked(there.id, None).await?;
        }
        Ok(())
    }

    /// Brings back the versions of one key, but those that are there.
    async fn write_again(
        &self,
        bucket: &Bucket,
        from: &Path,
        same: &mut Vec<StoredObject>,
    ) -> HostrixResult<()> {
        let objects = self.0.stores.objects();
        let id = bucket.id();
        for object in same.drain(..).rev() {
            if object.bucket != id {
                continue;
            }
            let there = objects.get(&id, &object.key, Some(&object.version));
            if let Some(there) = there.await? {
                self.refill(bucket, from, &there).await?;
                continue;
            }
            let mut whole = true;
            for part in parts(&object)? {
                let came = from.join(&part.file);
                if came.is_file() {
                    self.bring(bucket, &came, &part.file).await?;
                }
                whole &= self.has(&bucket.resource, &part.file);
            }
            // It was going away as the copy was made.
            let size = object.size.cast_unsigned();
            if whole && objects.bring(object).await? {
                self.0.count(bucket.resource.id, |held| {
                    held.objects += 1;
                    held.bytes += size;
                });
            }
        }
        Ok(())
    }
}
