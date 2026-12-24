//! The databases, as something that is copied elsewhere: their archive, from
//! which any second of the last days comes back there too.

use std::path::Path;

use async_trait::async_trait;
use hostrix_contracts::cloud::{CopyFile, CopySource};

use super::*;

#[async_trait]
impl CopySource for Databases {
    fn kinds(&self) -> &'static [ResourceKind] {
        &[ResourceKind::Database]
    }

    async fn to_copy(&self) -> HostrixResult<Vec<Resource>> {
        let mut all = self.list(None).await?;
        // One that does not answer has written nothing since its last copy.
        all.retain(|one| {
            let ready = one.spec::<DatabaseSpec>().is_ok_and(|spec| {
                let host = spec.seen.host.and_then(|host| self.host(&host).ok());
                spec.seen.ready && host.is_some_and(|host| host.copies())
            });
            ready && one.state != ResourceState::Deleting
        });
        Ok(all)
    }

    async fn one(&self, id: ResourceId) -> HostrixResult<Resource> {
        self.0.parts.store.get(id).await
    }

    async fn take(&self, of: &Resource, work: &Path) -> HostrixResult<Vec<CopyFile>> {
        let spec: DatabaseSpec = of.spec()?;
        let host = self.host(&spec.seen.host.unwrap_or_default())?;
        // A new one is not backed up yet: that first.
        while !lock(&self.0.saving).insert(of.id) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let saved = host.back_up(of.id, self.0.parts.keep_days, false).await;
        lock(&self.0.saving).remove(&of.id);
        // It may be stopped for a moment, or going back to an instant.
        let end = Instant::now() + START;
        let _busy = loop {
            let busy = self.alone(of.id).await;
            let now: DatabaseSpec = self.one(of.id).await?.spec()?;
            // What was written of it may be from before the server started.
            let all = host.databases().await?;
            let runs = |it: &DatabaseStatus| it.id == of.id && it.state == DatabaseState::Ready;
            let ready = all.iter().any(runs);
            if (now.seen.ready && ready) || Instant::now() > end {
                break busy;
            }
            drop(busy);
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        if saved.is_err() {
            host.back_up(of.id, self.0.parts.keep_days, false).await?;
        }
        host.copy_out(of.id, work).await
    }

    /// In place of what it holds: it is what it was then, and starts again
    /// when it is to run.
    async fn put_back(&self, of: &Resource, from: &Path) -> HostrixResult<()> {
        let _busy = self.alone(of.id).await;
        let now = self.0.parts.store.get(of.id).await?;
        let spec: DatabaseSpec = now.spec()?;
        let host =
            spec.seen.host.as_deref().ok_or_else(|| {
                HostrixError::Conflict(format!("`{}` is on no server yet", now.name))
            })?;
        let plan = self.plan(&now, &spec).await?;
        self.host(host)?.copy_in(&plan, from).await?;
        // The next round starts it.
        let other = |seen: &mut DatabaseSeen| {
            seen.ready = false;
            seen.epoch += 1;
        };
        self.say(of.id, other, None).await;
        let now = self.0.parts.store.get(of.id).await?;
        // It was lost: it is there again.
        if now.state == ResourceState::Failed {
            let key = format!("copy-back-{}-{}", now.id, now.version);
            self.ask(key, None, &now, None, Ask::Retry).await?;
        }
        self.0.asked.notify_one();
        Ok(())
    }
}
