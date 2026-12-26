//! What each thing took, day by day.
//!
//! - **Of what was given** for a machine, a database or a disk: it is kept
//!   for them, used or not. A machine that is stopped takes its disk alone.
//! - **Of what was measured** for an application and a bucket.
//! - **What was not seen is not counted**: neither the time this server was
//!   down, nor what does not work.
//! - **Never twice**: each row says until when it counted, and what was
//!   measured of an application is given once.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{
    Capacity, DatabaseSpec, Filter, MachineSpec, Power, Resource, ResourceKind, ResourceState,
    ResourceStore, VolumeSpec,
};
use hostrix_contracts::prelude::*;
pub use hostrix_contracts::usage::{
    Carried, Carries, Keeps, Kept, Measured, Measures, Quantities, day_of,
};
use hostrix_database::models::{App, UsageDay};
use hostrix_database::stores::Stores;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

/// The longest time counted at once: past it, nobody was looking.
const GAP: chrono::Duration = chrono::Duration::minutes(15);

/// The objects of a bucket, and the backups, are added up once an hour, not
/// more.
const HOURLY: chrono::Duration = chrono::Duration::hours(1);

/// A row counted later than this after now was written by a clock that was
/// wrong.
const AHEAD: chrono::Duration = chrono::Duration::hours(1);

const MIB: i128 = 1024 * 1024;

/// The resources of the cloud that are counted.
pub(crate) const COUNTED: [ResourceKind; 4] = [
    ResourceKind::Instance,
    ResourceKind::Volume,
    ResourceKind::Database,
    ResourceKind::Bucket,
];

/// Counts what is used. A clone is the same one.
#[derive(Debug, Clone)]
pub struct Meter {
    stores: Stores,
    apps: Arc<OnceLock<Arc<dyn Measures>>>,
    carriers: Arc<RwLock<Vec<Arc<dyn Carries>>>>,
    keepers: Arc<RwLock<Vec<Arc<dyn Keeps>>>>,
    /// One look at a time, and what the last ones saw.
    looks: Arc<Mutex<Looks>>,
    /// An application does not go elsewhere while it is counted.
    turn: Arc<Mutex<()>>,
}

/// When the backups were last looked at, and those there were, each with
/// when it was last counted.
type Shelf = (DateTime<Utc>, HashMap<String, DateTime<Utc>>);

#[derive(Debug, Default)]
struct Looks {
    /// Since when this server looks without a break, and its last look.
    since: Option<(DateTime<Utc>, DateTime<Utc>)>,
    /// What did not work, and when it was last seen so.
    absent: HashMap<String, DateTime<Utc>>,
    /// The backups there were.
    kept: Option<Shelf>,
}

/// What a row counted.
pub(crate) fn taken(row: &UsageDay) -> Quantities {
    Quantities {
        cpu_milli_secs: row.cpu_milli_secs,
        memory_mib_secs: row.memory_mib_secs,
        disk_mib_secs: row.disk_mib_secs,
        rx_bytes: row.rx_bytes,
        tx_bytes: row.tx_bytes,
        requests: row.requests,
    }
}

/// The days (UTC) between `from` and `to`, and the seconds of each.
fn days(from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<(DateTime<Utc>, i64, DateTime<Utc>)> {
    let mut out = Vec::new();
    let mut at = from;
    while at < to {
        let day = day_of(at);
        let end = (day + chrono::Duration::days(1)).min(to);
        out.push((day, (end - at).num_seconds(), end));
        at = end;
    }
    out
}

fn whole(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn kept(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Whether what is in this state is there, and works.
fn works(state: ResourceState) -> bool {
    matches!(
        state,
        ResourceState::Active | ResourceState::Degraded | ResourceState::Draining
    )
}

fn spec<T: DeserializeOwned>(resource: &Resource) -> HostrixResult<T> {
    serde_json::from_value(resource.spec.clone())
        .map_err(|e| HostrixError::other(format!("{}: {e}", resource.id)))
}

/// What is given to `resource` now, its copies counted.
fn given(resource: &Resource) -> HostrixResult<Capacity> {
    let mut given = resource.capacity;
    let (on, runs, times) = match resource.kind() {
        ResourceKind::Instance => {
            let spec: MachineSpec = spec(resource)?;
            given = spec.seen.given.unwrap_or(given);
            (spec.power == Power::On, !spec.seen.down, 1)
        }
        ResourceKind::Database => {
            let spec: DatabaseSpec = spec(resource)?;
            let copies = u64::try_from(spec.seen.standbys.len()).unwrap_or(0);
            (spec.power == Power::On, spec.seen.ready, copies + 1)
        }
        ResourceKind::Volume => {
            let spec: VolumeSpec = spec(resource)?;
            given.disk_mib = spec.seen.given_mib.unwrap_or(given.disk_mib);
            (false, false, 1)
        }
        _ => (false, false, 1),
    };
    // What is off, or does not start, takes its disk alone.
    if !on || (resource.state == ResourceState::Degraded && !runs) {
        (given.cpu_millis, given.memory_mib) = (0, 0);
    }
    given.cpu_millis = given.cpu_millis.saturating_mul(times);
    given.memory_mib = given.memory_mib.saturating_mul(times);
    given.disk_mib = given.disk_mib.saturating_mul(times);
    Ok(given)
}

impl Meter {
    /// Counts what `stores` says.
    pub fn new(stores: Stores) -> Self {
        Self {
            stores,
            apps: Arc::default(),
            carriers: Arc::default(),
            keepers: Arc::default(),
            looks: Arc::default(),
            turn: Arc::default(),
        }
    }

    /// Counts the applications too, which `apps` measures: said once.
    pub fn measuring(&self, apps: Arc<dyn Measures>) {
        let _ = self.apps.set(apps);
    }

    /// Counts what goes through `carrier` too.
    pub fn carrying(&self, carrier: Arc<dyn Carries>) {
        let mut all = self
            .carriers
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        all.push(carrier);
    }

    /// Counts the backups of `keeper` too.
    pub fn keeping(&self, keeper: Arc<dyn Keeps>) {
        let mut all = self.keepers.write().unwrap_or_else(PoisonError::into_inner);
        all.push(keeper);
    }

    /// Counts what was used since the last time; `last`: this server stops,
    /// what is looked at from time to time is looked at now. One that cannot
    /// be counted does not keep the others from being.
    pub async fn measure(&self, last: bool) -> HostrixResult<()> {
        let mut looks = self.looks.lock().await;
        // Whole seconds: what is left of one is not lost at each turn.
        let now = self.stores.now();
        let now = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
        let since = match looks.since {
            Some((since, before)) if now >= before && now - before <= GAP => since,
            _ => now,
        };
        looks.since = Some((since, now));
        let mut failed = self.apps(None).await.err();
        let mut there = Vec::new();
        for kind in COUNTED {
            there.extend(self.stores.resources().list(&Filter::kind(kind)).await?);
        }
        let known: std::collections::HashSet<String> =
            there.iter().map(|r| r.id.to_string()).collect();
        looks.absent.retain(|id, _| known.contains(id));
        if let Err(error) = self.carried(&there, now).await {
            failed = Some(error);
        }
        if let Err(error) = self.backups(&mut looks, now, last).await {
            failed = Some(error);
        }
        for resource in there {
            let id = resource.id.to_string();
            // Not there, or broken: nobody pays for it.
            if !works(resource.state) {
                looks.absent.insert(id, now);
                continue;
            }
            let absent = looks.absent.get(&id).copied();
            let from = (since - GAP).max(absent.unwrap_or(DateTime::UNIX_EPOCH));
            match self.resource(&resource, from, now, last).await {
                Ok(()) => {
                    looks.absent.remove(&id);
                }
                Err(error) => {
                    tracing::warn!(resource = %id, %error, "not counted this time");
                    failed = Some(error);
                }
            }
            tokio::task::yield_now().await;
        }
        failed.map_or(Ok(()), Err)
    }

    /// Counts what went through `there`. What is gone is not written.
    async fn carried(&self, there: &[Resource], now: DateTime<Utc>) -> HostrixResult<()> {
        let carriers = self
            .carriers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut failed = None;
        for carrier in carriers {
            for carried in carrier.take() {
                let resource = there.iter().find(|r| r.id.to_string() == carried.of);
                let Some(resource) = resource else { continue };
                let kind = name_of(resource.kind());
                // It says nothing of when it was last counted.
                let never = DateTime::UNIX_EPOCH;
                let row = UsageDay {
                    rx_bytes: carried.rx_bytes,
                    tx_bytes: carried.tx_bytes,
                    requests: carried.requests,
                    organization: resource.organization,
                    ..UsageDay::nothing(&carried.of, kind, &resource.name, day_of(now), never)
                };
                if let Err(error) = self.stores.ledger().add(row).await {
                    carrier.put_back(carried);
                    failed = Some(error);
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Counts the backups there are, once an hour, each since the last time
    /// it was seen.
    async fn backups(
        &self,
        looks: &mut Looks,
        now: DateTime<Utc>,
        last: bool,
    ) -> HostrixResult<()> {
        let (before, mut seen) = looks.kept.take().unwrap_or_default();
        if !last && now >= before && now - before < HOURLY {
            looks.kept = Some((before, seen));
            return Ok(());
        }
        let mut all: BTreeMap<String, (Kept, Option<ProjectId>)> = BTreeMap::new();
        for (app, bytes) in self.stores.backups().bytes().await? {
            let home = self.stores.organizations().home_of(app).await?;
            let app = match self.stores.apps().get(app).await {
                Ok(app) => app,
                Err(HostrixError::NotFound { .. }) => continue,
                Err(error) => return Err(error),
            };
            let kept = Kept {
                of: app.id.to_string(),
                name: app.name,
                organization: home.as_ref().map(|home| home.organization),
                bytes: Some(bytes),
            };
            all.insert(kept.of.clone(), (kept, home.map(|home| home.project)));
        }
        let keepers = self
            .keepers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for keeper in keepers {
            for kept in keeper.kept().await {
                match all.entry(kept.of.clone()) {
                    std::collections::btree_map::Entry::Vacant(none) => {
                        none.insert((kept, None));
                    }
                    // Kept by two: known once both say so.
                    std::collections::btree_map::Entry::Occupied(mut one) => {
                        let one = &mut one.get_mut().0;
                        one.bytes = one.bytes.zip(kept.bytes).map(|(a, b)| a.saturating_add(b));
                    }
                }
            }
        }
        seen.retain(|of, _| all.contains_key(of));
        let mut failed = None;
        for (of, (kept, project)) in all {
            let Some(bytes) = kept.bytes else { continue };
            let id = format!("backups:{of}");
            let from = match seen.get(&of) {
                Some(from) => Some(*from),
                // Before this server started; new otherwise.
                None => {
                    let counted = self.stores.ledger().last(&id, now + AHEAD).await?;
                    counted.map(|row| row.until).filter(|at| now - *at <= GAP)
                }
            };
            let from = from.unwrap_or(now).max(now - HOURLY - GAP);
            let mut counted = Ok(());
            for (day, seconds, until) in days(from, now) {
                let row = UsageDay {
                    disk_mib_secs: whole(i128::from(bytes) * i128::from(seconds) / MIB),
                    counted_secs: seconds,
                    organization: kept.organization,
                    project,
                    ..UsageDay::nothing(&id, "backups", &kept.name, day, until)
                };
                counted = self.stores.ledger().add(row).await;
                if counted.is_err() {
                    break;
                }
                seen.insert(of.clone(), until);
            }
            match counted {
                Ok(()) => {
                    seen.insert(of, now);
                }
                Err(error) => failed = Some(error),
            }
        }
        looks.kept = Some((now, seen));
        failed.map_or(Ok(()), Err)
    }

    /// Counts what `app` used up to now, where it is: it is about to be
    /// deleted, or to go to another project.
    pub async fn leaves(&self, app: AppId) -> HostrixResult<()> {
        self.apps(Some(app)).await
    }

    /// Counts what was measured of the applications, or of one.
    async fn apps(&self, only: Option<AppId>) -> HostrixResult<()> {
        let Some(measures) = self.apps.get() else {
            return Ok(());
        };
        let _turn = self.turn.lock().await;
        let mut failed = None;
        for measured in measures.take(only) {
            match self.app(&measured).await {
                Ok(()) => {}
                // Deleted since.
                Err(HostrixError::NotFound { .. }) => {}
                Err(error) => {
                    measures.put_back(measured);
                    failed = Some(error);
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    async fn app(&self, measured: &Measured) -> HostrixResult<()> {
        let app: App = self.stores.apps().get(measured.app).await?;
        let home = self.stores.organizations().home_of(app.id).await?;
        let (id, now) = (app.id.to_string(), self.stores.now());
        let Quantities {
            cpu_milli_secs,
            memory_mib_secs,
            disk_mib_secs,
            rx_bytes,
            tx_bytes,
            requests,
        } = measured.quantities;
        let row = UsageDay {
            cpu_milli_secs,
            memory_mib_secs,
            disk_mib_secs,
            rx_bytes,
            tx_bytes,
            requests,
            counted_secs: measured.secs,
            organization: home.as_ref().map(|home| home.organization),
            project: home.as_ref().map(|home| home.project),
            ..UsageDay::nothing(&id, "application", &app.name, measured.day, now)
        };
        self.stores.ledger().add(row).await
    }

    /// Counts what `resource` took up to `now`, since the last time and
    /// `from` at the earliest.
    async fn resource(
        &self,
        resource: &Resource,
        from: DateTime<Utc>,
        now: DateTime<Utc>,
        last: bool,
    ) -> HostrixResult<()> {
        let ledger = self.stores.ledger();
        let id = resource.id.to_string();
        let kind = resource.kind();
        let counted = ledger.last(&id, now + AHEAD).await?.map(|row| row.until);
        let bucket = kind == ResourceKind::Bucket;
        if bucket && !last && counted.is_some_and(|counted| now - counted < HOURLY) {
            return Ok(());
        }
        let from = from
            .max(counted.unwrap_or(resource.audit.created_at))
            .max(resource.audit.created_at);
        if from >= now {
            return Ok(());
        }
        let given = given(resource)?;
        let disk = if bucket {
            i128::from(self.stores.objects().used(&id).await?.1)
        } else {
            i128::from(given.disk_mib) * MIB
        };
        for (day, seconds, until) in days(from, now) {
            ledger
                .add(UsageDay {
                    cpu_milli_secs: kept(given.cpu_millis).saturating_mul(seconds),
                    memory_mib_secs: kept(given.memory_mib).saturating_mul(seconds),
                    disk_mib_secs: whole(disk * i128::from(seconds) / MIB),
                    counted_secs: seconds,
                    organization: resource.organization,
                    ..UsageDay::nothing(&id, name_of(kind), &resource.name, day, until)
                })
                .await?;
        }
        Ok(())
    }
}

/// What people call it.
pub(crate) fn name_of(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Instance => "machine",
        kind => kind.text(),
    }
}

/// What one thing took over a period.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Used {
    /// Which one, by its identifier.
    pub resource: String,
    /// What it is: `application`, `machine`, `database`, `volume`, `bucket`,
    /// `backups`.
    pub kind: String,
    /// Its last name.
    pub name: String,
    /// Whose it was; null: the installation.
    pub organization: Option<OrganizationId>,
    /// In which project.
    pub project: Option<ProjectId>,
    /// The seconds it was seen for.
    pub counted_secs: i64,
    /// How much.
    #[serde(flatten)]
    pub quantities: Quantities,
}

/// What was taken in one day.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfDay {
    /// When it starts (UTC).
    pub day: DateTime<Utc>,
    /// How much, all together.
    #[serde(flatten)]
    pub quantities: Quantities,
}

/// What was taken over a period.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Consumption {
    /// From when, included.
    pub from: DateTime<Utc>,
    /// Until when, excluded.
    pub to: DateTime<Utc>,
    /// All together.
    pub total: Quantities,
    /// Thing by thing; one that changed owner is there once for each.
    pub resources: Vec<Used>,
    /// Day by day, those without anything left out.
    pub days: Vec<OfDay>,
}

impl Consumption {
    /// Gathers `rows`, the oldest first.
    pub fn of(from: DateTime<Utc>, to: DateTime<Utc>, rows: &[UsageDay]) -> Self {
        let mut total = Quantities::default();
        let mut resources: Vec<Used> = Vec::new();
        let mut at = HashMap::new();
        let mut days: Vec<OfDay> = Vec::new();
        for row in rows {
            let quantities = taken(row);
            total = total.plus(quantities);
            match days.last_mut() {
                Some(last) if last.day == row.day => {
                    last.quantities = last.quantities.plus(quantities);
                }
                _ => days.push(OfDay {
                    day: row.day,
                    quantities,
                }),
            }
            let place = *at
                .entry((&row.resource, row.organization, row.project))
                .or_insert_with(|| {
                    resources.push(Used {
                        resource: row.resource.clone(),
                        kind: row.kind.clone(),
                        name: row.name.clone(),
                        organization: row.organization,
                        project: row.project,
                        counted_secs: 0,
                        quantities: Quantities::default(),
                    });
                    resources.len() - 1
                });
            if let Some(used) = resources.get_mut(place) {
                used.name.clone_from(&row.name);
                used.counted_secs = used.counted_secs.saturating_add(row.counted_secs);
                used.quantities = used.quantities.plus(quantities);
            }
        }
        resources.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
        Self {
            from,
            to,
            total,
            resources,
            days,
        }
    }
}
