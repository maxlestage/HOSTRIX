//! The copies of the disks, of the buckets and of the databases (`[copies]`), on destinations
//! of the backups.

use std::sync::Arc;
use std::time::Duration;

use hostrix_backup::{BackupKey, BackupTarget, Copies, CopyPlan, Destination, Retention};
use hostrix_compute::Compute;
use hostrix_config::{DestinationSettings, HostrixConfig};
use hostrix_contracts::cloud::CopySource;
use hostrix_contracts::events::EventSink;
use hostrix_contracts::prelude::*;
use hostrix_core::clock::Clock;
use hostrix_databases::Databases;
use hostrix_objects::Objects;

/// The same destination, beside the backups: never listed with them.
fn beside(mut place: DestinationSettings) -> DestinationSettings {
    place.dir = place.dir.map(|dir| dir.join("copies"));
    if let Some(s3) = &mut place.s3 {
        s3.prefix = match s3.prefix.trim_matches('/') {
            "" => "copies".to_owned(),
            prefix => format!("{prefix}-copies"),
        };
    }
    place
}

/// What copies them; none: nothing is to be copied, or there is nothing.
pub fn copies(
    config: &HostrixConfig,
    compute: Option<&Compute>,
    buckets: Option<&Objects>,
    databases: Option<&Databases>,
    build: impl Fn(&DestinationSettings) -> HostrixResult<Arc<dyn BackupTarget>>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
) -> HostrixResult<Option<Copies>> {
    let wanted = &config.copies;
    let mut sources: Vec<Arc<dyn CopySource>> = Vec::new();
    sources.extend(compute.map(|all| Arc::new(all.clone()) as _));
    sources.extend(buckets.map(|all| Arc::new(all.clone()) as _));
    sources.extend(databases.map(|all| Arc::new(all.clone()) as _));
    if sources.is_empty() {
        return Ok(None);
    }
    if wanted.to.is_empty() {
        tracing::warn!(
            "the disks, the buckets and the databases are on this server only: [copies] to says where"
        );
        return Ok(None);
    }
    let all = config.backups.every_destination().into_iter();
    let places = all
        .filter(|place| wanted.to.contains(&place.name))
        .map(|place| {
            let place = beside(place);
            Ok(Destination {
                target: build(&place)?,
                name: place.name,
            })
        })
        .collect::<HostrixResult<Vec<_>>>()?;
    let minutes = |minutes: u32| Duration::from_secs(u64::from(minutes) * 60);
    let count = |count: u32| usize::try_from(count).unwrap_or(usize::MAX);
    let check = config.backups.check_every_hours;
    let plan = CopyPlan {
        buckets_every: minutes(wanted.buckets_every_minutes),
        disks_every: minutes(wanted.disks_every_hours.saturating_mul(60)),
        keep: Retention {
            last: count(wanted.keep),
            daily: count(wanted.keep_daily),
            weekly: count(wanted.keep_weekly),
            monthly: 0,
        },
        keep_removed_days: wanted.keep_removed_days,
        check_every: (check > 0).then(|| minutes(check.saturating_mul(60))),
    };
    let key = BackupKey::load_or_create(&config.paths.secrets().join("backup.key"))?;
    let folder = config.paths.data_dir.join("copies");
    Copies::open(sources, places, key, folder, plan, events, clock).map(Some)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_copies_are_beside_the_backups() {
        let config = HostrixConfig::from_toml_str(
            "[backups]\ndir = \"/mnt/b\"\n[backups.s3]\nendpoint = \"https://s3.example.com\"\n\
             bucket = \"b\"\naccess_key_id = \"id\"\nsecret_access_key = \"secret\"\n\
             [[backups.destinations]]\nname = \"far\"\n[backups.destinations.s3]\n\
             endpoint = \"https://s3.example.com\"\nbucket = \"b\"\nprefix = \"server-1/\"\n\
             access_key_id = \"id\"\nsecret_access_key = \"secret\"",
        )
        .unwrap();
        let mut all = config.backups.every_destination().into_iter().map(beside);
        let folder = all.next().unwrap().dir.unwrap();
        assert_eq!(folder, std::path::Path::new("/mnt/b/copies"));
        let prefixes: Vec<String> = all.map(|place| place.s3.unwrap().prefix).collect();
        assert_eq!(prefixes, ["copies", "server-1-copies"]);
    }
}
