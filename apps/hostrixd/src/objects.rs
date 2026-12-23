//! The buckets of this server (`[objects]`): what answers S3, and what is
//! done with time.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hostrix_backup::Copies;
use hostrix_config::HostrixConfig;
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::Clock;
use hostrix_database::stores::Stores;
use hostrix_objects::{Objects, StoredObject};
use hostrix_secrets::Vault;
use tokio::sync::watch;

/// Between two rounds.
const ROUND: Duration = Duration::from_secs(600);
/// How many objects are read again at a round, at most.
const READ: u64 = 500;
/// How many rounds between two times what is over goes away.
const SWEEP_EVERY: u32 = 6;

fn folder(config: &HostrixConfig) -> PathBuf {
    config.paths.data_dir.join("objects")
}

/// The buckets, when this server has some.
pub fn objects(config: &HostrixConfig, stores: &Stores, secrets: &Vault) -> Option<Objects> {
    config.objects.enabled.then(|| {
        Objects::new(
            Arc::new(stores.resources()),
            stores.clone(),
            secrets.clone(),
            folder(config),
        )
    })
}

/// Puts a damaged object back from the copies.
async fn mend(objects: &Objects, copies: &Copies, object: &StoredObject) -> HostrixResult<()> {
    let files = objects.files(object)?;
    let from = copies.files(object.bucket.parse()?, &files).await?;
    objects.mend(object, &from).await
}

/// Takes away what is over and reads again what was not for `check_days`,
/// until `stop` turns true.
pub async fn look_after(
    objects: Objects,
    copies: Option<Copies>,
    check_days: u32,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    mut stop: watch::Receiver<bool>,
) {
    let mut round = 0;
    loop {
        tokio::select! {
            () = tokio::time::sleep(ROUND) => {}
            _ = stop.wait_for(|s| *s) => return,
        }
        let work = async {
            if round % SWEEP_EVERY == 0 {
                match objects.sweep().await {
                    Ok(swept) if swept != Default::default() => tracing::info!(
                        objects = swept.objects,
                        uploads = swept.uploads,
                        files = swept.files,
                        "what was over in the buckets went away"
                    ),
                    Ok(_) => {}
                    Err(error) => tracing::error!(%error, "the buckets are not swept"),
                }
            }
            let since = clock.now() - chrono::Duration::days(check_days.into());
            match objects.check(since, READ).await {
                Ok((_, broken)) => {
                    for object in broken {
                        let mended = match &copies {
                            Some(copies) => mend(&objects, copies, &object).await,
                            None => Err(HostrixError::not_found("copy", "none")),
                        };
                        if mended.is_ok() {
                            tracing::warn!(bucket = %object.bucket, key = %object.key, "a damaged object was mended from its copy");
                            continue;
                        }
                        let why = object.broken.unwrap_or_default();
                        tracing::error!(bucket = %object.bucket, key = %object.key, why, "an object is not right");
                        events.publish(Event::new(
                            clock.as_ref(),
                            None,
                            EventKind::Alert {
                                severity: Severity::Critical,
                                message: format!(
                                    "the object {} of a bucket is damaged on the disk: {why}",
                                    object.key
                                ),
                            },
                        ));
                    }
                }
                Err(error) => tracing::error!(%error, "the objects are not read again"),
            }
        };
        // What is read or erased can be again: a stop does not wait for it.
        tokio::select! {
            () = work => {}
            _ = stop.wait_for(|s| *s) => return,
        }
        round += 1;
    }
}

/// `--move-out`, `--move-in`: their files, encrypted as they are; the keys
/// go with those of the server.
pub fn carry(from: &Path, to: &Path) -> HostrixResult<u64> {
    let entries = match std::fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    std::fs::create_dir_all(to)?;
    let mut count = 0;
    for entry in entries {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            count += carry(&entry.path(), &to)?;
            continue;
        }
        // Whole, or not under its name.
        let partial = to.with_extension("partial");
        std::fs::copy(entry.path(), &partial)?;
        std::fs::File::open(&partial)?.sync_all()?;
        std::fs::rename(partial, to)?;
        count += 1;
    }
    Ok(count)
}

/// Takes them to `to`.
pub fn move_out(config: &HostrixConfig, to: &Path) -> HostrixResult<()> {
    told(carry(&folder(config), &to.join("objects"))?);
    Ok(())
}

/// Brings here those of `from`.
pub fn move_in(config: &HostrixConfig, from: &Path) -> HostrixResult<()> {
    told(carry(&from.join("objects"), &folder(config))?);
    Ok(())
}

fn told(files: u64) {
    if files > 0 {
        println!("hostrixd: with the {files} files of its buckets");
    }
}
