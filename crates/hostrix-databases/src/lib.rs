//! # HOSTRIX databases
//!
//! Databases made and looked after for the applications: PostgreSQL,
//! MariaDB, MySQL, Valkey and Redis, as their publishers make them
//! ([`catalog`]). HOSTRIX writes no engine: each has its adapter
//! ([`engines`]).
//!
//! - **What is wanted is written, then done**, as for the machines:
//!   [`Databases`] writes a [`DatabaseSpec`] in the common store of
//!   resources; [`Databases::settle`] compares it with what the hosts say
//!   and brings them to it. Every call can be made again.
//! - **An application is given its address as a secret**, never shown: who
//!   writes the application needs to know no password. Taken back, the
//!   secret goes away.
//! - **Of one organisation**: only its applications are given it, and where
//!   the applications are kept apart, the kernel refuses the others.
//! - **Data is never made again in silence**: a database whose files are
//!   gone fails, and says so.
//! - **Any second of the last days**: each is copied whole every day, and
//!   what it writes is kept as it writes it ([`archive`]). Put back, it is
//!   what it was at the end of that second; when that fails, it is what it
//!   was before.
//! - **Followed** ([`relief`]): a copy on another server does what it does,
//!   as it does it, and takes its place when that server is lost, at the
//!   same address.
//! - **Watched**: what each takes, each minute, for a day; one that fills
//!   up, or that ended, is said.

pub mod archive;
pub mod catalog;
pub mod copies;
pub mod engines;
pub mod import;
pub mod moving;
pub mod relief;
pub mod remote;
pub mod server;
pub mod simulated;
pub mod standby;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
pub use hostrix_contracts::cloud::Applied;
use hostrix_contracts::cloud::{
    Capacity, Change, DatabaseArrived, DatabaseBackups, DatabaseHost, DatabaseImported,
    DatabasePlan, DatabaseRestored, DatabaseSeen, DatabaseSpec, DatabaseState, DatabaseStatus,
    DatabaseUpdated, DatabaseUse, Engine, Filter, NewResource, Operation, Power, Resource,
    ResourceId, ResourceKind, ResourceState, ResourceStore, SERVER_NAME,
};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::*;
use hostrix_contracts::usage::{Keeps, Kept};
use hostrix_core::clock::Clock;
use hostrix_core::secret::Secret;
use hostrix_network::Network;
use hostrix_secrets::Vault;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// Between two rounds, when nothing is asked.
const ROUND: Duration = Duration::from_secs(5);
/// Between two looks at what they take.
const LOOK: Duration = Duration::from_secs(60);
/// How many looks are kept: a day of them.
const LOOKS: usize = 24 * 60;
/// How long a database has to write its data before it is stopped.
const GRACE_SECS: u32 = 60;
/// How long one that starts is waited for before the next round.
const START: Duration = Duration::from_secs(60);
/// Between two tries of what fails: doubled each time, up to the second.
const WAIT: (Duration, Duration) = (Duration::from_secs(2), Duration::from_secs(300));
/// After this long without a failure, the next one is the first again.
const FORGIVEN: Duration = Duration::from_secs(600);
/// Beyond this share of what it may take, in percent, it is said.
const NEARLY: u64 = 90;

/// A database to make.
#[derive(Debug, Clone)]
pub struct NewDatabase {
    /// The organisation it belongs to.
    pub organization: OrganizationId,
    /// Its name, that of its user and of what it opens too.
    pub name: String,
    /// What keeps the data.
    pub engine: Engine,
    /// Its version, or its series; none: the one advised.
    pub version: Option<String>,
    /// What it is given.
    pub capacity: Capacity,
}

/// What is asked of a database there is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// To run.
    Start,
    /// To stop; its data is kept.
    Stop,
    /// To stop then start.
    Restart,
    /// To have another size: it starts again with it.
    Resize(Capacity),
    /// To be tried again, once it failed.
    Retry,
    /// To go away with its data.
    Remove,
    /// To be given to an application, its address in this secret.
    Give(AppId, String),
    /// To be taken back from it.
    TakeBack(AppId),
    /// To have another password; the applications are given it.
    NewPassword,
    /// To be copied whole now, besides each day.
    BackUp,
    /// To be what it was at the end of this second; none: as it was last
    /// kept.
    Restore(Option<DateTime<Utc>>),
    /// To take, empty, what the one at this address holds.
    Import(Secret<String>),
    /// To have a later version, or the newest of a series; none: the
    /// newest of its own.
    Update(Option<String>),
    /// To be followed by a copy on this many other servers.
    Standbys(u32),
    /// To go to one of these servers; none: the least behind.
    Switch(Option<String>),
}

/// What failed last, and when to try again.
#[derive(Debug, Clone, Copy)]
struct Trouble {
    times: u32,
    until: Instant,
}

/// The databases of an installation. A clone is the same one.
#[derive(Clone)]
pub struct Databases(Arc<Inner>);

/// What [`Databases`] is made of.
pub struct Parts {
    /// Where what is wanted is written.
    pub store: Arc<dyn ResourceStore>,
    /// What runs them, by name.
    pub hosts: BTreeMap<String, Arc<dyn DatabaseHost>>,
    /// The other servers there are now, for the copies that follow.
    pub others: Option<Arc<dyn relief::Others>>,
    /// Their passwords, and the secrets of the applications.
    pub vault: Vault,
    /// What brings the applications to them.
    pub network: Option<Network>,
    /// For how many days one can go back to any second.
    pub keep_days: u32,
    /// Where what goes wrong is said.
    pub events: Arc<dyn EventSink>,
    /// The time.
    pub clock: Arc<dyn Clock>,
}

struct Inner {
    parts: Parts,
    asked: Notify,
    /// Those something is being done to, and whether a round passed them by
    /// meanwhile.
    busy: Mutex<HashMap<ResourceId, bool>>,
    troubles: Mutex<HashMap<ResourceId, Trouble>>,
    looks: Mutex<HashMap<ResourceId, VecDeque<DatabaseUse>>>,
    /// What was said of each, until it is no longer so.
    said: Mutex<HashSet<(ResourceId, &'static str)>>,
    /// The addresses of those whose data is to be brought, and which time:
    /// nowhere else, they have their passwords.
    origins: Mutex<HashMap<ResourceId, (u64, Secret<String>)>>,
    /// Those being backed up.
    saving: Mutex<HashSet<ResourceId>>,
    /// Those whose copies that follow are looked after.
    standing: Mutex<HashSet<ResourceId>>,
    /// Since when each does not run, or a copy does not follow.
    since: Mutex<HashMap<(ResourceId, String), Instant>>,
    /// The servers that answered since the start.
    met: Mutex<HashSet<String>>,
    /// What is taken out of them, for their owners.
    exports: Mutex<HashMap<ResourceId, Export>>,
}

/// How much of that file is read at once: what another server sends in one
/// message.
const PART: u32 = 512 * 1024;

/// All a database holds, in one file its owner takes away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    /// When it was asked.
    pub at: DateTime<Utc>,
    /// Its size, once it is there; or why it is not.
    pub done: Option<Result<u64, String>>,
}

impl Export {
    /// How long it is kept.
    pub const KEPT: chrono::Duration = chrono::Duration::hours(24);
}

impl std::fmt::Debug for Databases {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hosts: Vec<&String> = self.0.parts.hosts.keys().collect();
        f.debug_struct("Databases").field("hosts", &hosts).finish()
    }
}

/// One something is being done to, until it is dropped.
struct Busy(Arc<Inner>, ResourceId);

impl Drop for Busy {
    fn drop(&mut self) {
        // Something may have been asked of it meanwhile.
        if lock(&self.0.busy).remove(&self.1) == Some(true) {
            self.0.asked.notify_one();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a database is for the internal network, where each has the
/// identifier of an application.
fn on_network(id: ResourceId) -> AppId {
    AppId::from_uuid(*id.as_uuid())
}

/// Writes what was `seen` of a database, asked as `spec`, and its version
/// once it has another.
fn told(now: &mut DatabaseSpec, spec: &DatabaseSpec, seen: &DatabaseSeen) {
    // Written apart, meanwhile.
    let before = std::mem::replace(&mut now.seen, seen.clone());
    (now.seen.backups, now.seen.unsaved) = (before.backups, before.unsaved);
    if seen.host == spec.seen.host {
        now.seen.standbys = before.standbys;
    }
    let new = seen.updates != spec.seen.updates;
    if let Some(updated) = seen.updated.as_ref().filter(|_| new)
        && updated.error.is_none()
    {
        now.version.clone_from(&updated.to);
    }
}

fn written(spec: &DatabaseSpec) -> HostrixResult<serde_json::Value> {
    serde_json::to_value(spec).map_err(|e| HostrixError::other(format!("writing it: {e}")))
}

/// An operation of HOSTRIX itself, asked once.
fn own(change: Change) -> Operation {
    Operation::new(format!("once:{}", TaskId::new()), change)
}

/// Whether trying again would change nothing.
fn is_final(error: &HostrixError) -> bool {
    matches!(
        error.kind(),
        ErrorKind::InvalidInput | ErrorKind::NotFound | ErrorKind::NotImplemented
    )
}

/// The name each password of a database is kept under.
fn key(id: ResourceId, nth: u64) -> String {
    format!("database/{id}/{nth}")
}

/// Refuses less than what an engine starts with.
fn enough(engine: Engine, capacity: &Capacity) -> HostrixResult<()> {
    let (memory, disk) = engines::least(engine);
    if capacity.memory_mib < memory || capacity.disk_mib < disk || capacity.cpu_millis < 100 {
        return Err(HostrixError::invalid(format!(
            "{} takes a tenth of a processor, {memory} MiB of memory and {disk} MiB of disk at least",
            engine.title()
        )));
    }
    Ok(())
}

#[async_trait::async_trait]
impl Keeps for Databases {
    async fn kept(&self) -> Vec<Kept> {
        let all = self.list(None).await.unwrap_or_default();
        let mut kept = Vec::new();
        for one in all {
            // A host that does not answer: not known now.
            let bytes = self.backups(&one).await.ok().map(|backups| backups.bytes);
            if bytes != Some(0) {
                kept.push(Kept {
                    of: one.id.to_string(),
                    name: one.name,
                    organization: one.organization,
                    bytes,
                });
            }
        }
        kept
    }
}

impl Databases {
    /// The databases of `parts`.
    pub fn new(parts: Parts) -> Self {
        Self(Arc::new(Inner {
            parts,
            asked: Notify::new(),
            busy: Mutex::default(),
            troubles: Mutex::default(),
            looks: Mutex::default(),
            said: Mutex::default(),
            origins: Mutex::default(),
            saving: Mutex::default(),
            standing: Mutex::default(),
            since: Mutex::default(),
            met: Mutex::default(),
            exports: Mutex::default(),
        }))
    }

    /// Those of an organisation; all of them without one.
    pub async fn list(&self, of: Option<OrganizationId>) -> HostrixResult<Vec<Resource>> {
        let filter = Filter {
            organization: of,
            ..Filter::kind(ResourceKind::Database)
        };
        self.0.parts.store.list(&filter).await
    }

    /// Makes one: written now, there in a moment.
    pub async fn create(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        new: NewDatabase,
    ) -> HostrixResult<Applied> {
        let version = catalog::version(new.engine, new.version.as_deref())?;
        enough(new.engine, &new.capacity)?;
        self.fits(&new.capacity).await?;
        if new.name.len() > 40 {
            return Err(HostrixError::invalid("a name has 40 characters at most"));
        }
        let mut resource = NewResource::new(ResourceKind::Database, new.name)
            .of(new.organization)
            .pending()
            .taking(new.capacity)
            .spec(&DatabaseSpec::new(new.engine, version))?;
        resource.organization = Some(new.organization);
        let operation = Operation::create(key, resource).by(by);
        let made = self.0.parts.store.apply(&operation).await?;
        self.0.asked.notify_one();
        Ok(made)
    }

    /// Makes `name`, that will hold what `source` holds when it is there:
    /// of its version and of its size, on its server. What is written in one
    /// after is not in the other.
    pub async fn copy(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        source: &Resource,
        name: String,
    ) -> HostrixResult<Applied> {
        let of: DatabaseSpec = source.spec()?;
        let theirs = &source.name;
        if matches!(of.engine, Engine::Valkey | Engine::Redis) {
            return Err(HostrixError::invalid(format!(
                "what {} keeps is not copied: the applications write it again",
                of.engine.title()
            )));
        }
        if !of.seen.ready || of.imports > of.seen.imports {
            return Err(HostrixError::Conflict(format!(
                "`{theirs}` does not answer now: start it, or ask again in a moment"
            )));
        }
        if name.len() > 40 {
            return Err(HostrixError::invalid("a name has 40 characters at most"));
        }
        let version = of.seen.version.unwrap_or(of.version);
        let mut spec = DatabaseSpec::new(of.engine, version);
        spec.copy_of = Some(source.id);
        spec.imports = 1;
        spec.import_from = Some(theirs.clone());
        let mut resource = NewResource::new(ResourceKind::Database, name)
            .pending()
            .taking(source.capacity)
            .spec(&spec)?;
        resource.organization = source.organization;
        let operation = Operation::create(key, resource).by(by);
        let made = self.0.parts.store.apply(&operation).await?;
        self.0.asked.notify_one();
        Ok(made)
    }

    /// Whether a host gives as much, empty.
    async fn fits(&self, capacity: &Capacity) -> HostrixResult<()> {
        let mut most = None;
        for host in self.0.parts.hosts.values() {
            // One that does not answer now may be large enough.
            let Ok(offers) = host.offers().await else {
                return Ok(());
            };
            if offers.less(capacity).is_some() {
                return Ok(());
            }
            most = Some(offers);
        }
        Err(match most {
            Some(most) => HostrixError::LimitExceeded(format!(
                "no server gives that much: {} thousandths of a processor, {} MiB of memory and {} MiB of disk at most",
                most.cpu_millis, most.memory_mib, most.disk_mib
            )),
            None => HostrixError::Unavailable("no server runs databases".into()),
        })
    }

    /// Asks something of one; `expect`: the version it was decided on.
    pub async fn ask(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        database: &Resource,
        expect: Option<u64>,
        ask: Ask,
    ) -> HostrixResult<Applied> {
        let id = database.id;
        let expect = Some(expect.unwrap_or(database.version));
        let mut spec: DatabaseSpec = database.spec()?;
        let mut capacity = None;
        let moved = |to| Some(Change::Move { id, expect, to });
        let conflict = |why: String| Err(HostrixError::Conflict(why));
        let name = &database.name;
        let brings = matches!(ask, Ask::Import(_));
        let change = match ask {
            Ask::Remove if !spec.apps.is_empty() => {
                return conflict(format!(
                    "`{name}` is given to {} application(s): take it back first",
                    spec.apps.len()
                ));
            }
            Ask::Remove => moved(ResourceState::Deleting),
            Ask::Retry => moved(ResourceState::Pending),
            Ask::TakeBack(app) => {
                if spec.apps.remove(&app).is_none() {
                    return Err(HostrixError::not_found("application given it", app));
                }
                None
            }
            _ if database.state == ResourceState::Failed => {
                return conflict(format!("`{name}` failed: try it again, or remove it"));
            }
            Ask::Start => {
                spec.power = Power::On;
                None
            }
            Ask::Stop => {
                spec.power = Power::Off;
                None
            }
            Ask::Restart if spec.power == Power::Off => {
                return conflict(format!("`{name}` is stopped: start it"));
            }
            Ask::Restart => {
                spec.restarts += 1;
                None
            }
            Ask::Resize(wanted) => {
                enough(spec.engine, &wanted)?;
                self.fits(&wanted).await?;
                capacity = Some(wanted);
                None
            }
            Ask::Give(app, secret) => {
                self.free(app, &secret, &spec).await?;
                spec.apps.insert(app, secret);
                None
            }
            Ask::NewPassword => {
                spec.password += 1;
                None
            }
            Ask::BackUp if spec.power == Power::Off => {
                return conflict(format!("`{name}` is stopped: start it"));
            }
            Ask::BackUp => {
                spec.backups += 1;
                None
            }
            Ask::Update(wanted) => {
                let own = catalog::series_of(spec.engine, &spec.version).map(|series| series.name);
                let to = catalog::version(spec.engine, wanted.as_deref().or(own))?;
                if catalog::numbers(&to) <= catalog::numbers(&spec.version) {
                    return conflict(format!("`{name}` has {} already", spec.version));
                }
                if spec.power == Power::Off {
                    return conflict(format!("`{name}` is stopped: start it"));
                }
                spec.updates += 1;
                spec.update_to = Some(to);
                None
            }
            Ask::Standbys(count) => {
                if count > 0
                    && !self
                        .hosts()
                        .keys()
                        .any(|name| spec.seen.host.as_ref() != Some(name))
                {
                    return conflict(
                        "no other server runs databases: a node does, with HOSTRIX_NODE_DATABASES"
                            .into(),
                    );
                }
                spec.standbys = count;
                None
            }
            Ask::Switch(to) => {
                let whole = |host: &String| {
                    let standby = spec.seen.standbys.get(host);
                    standby.is_some_and(|standby| standby.follows.whole)
                };
                let there = match &to {
                    Some(to) => whole(to),
                    None => spec.seen.standbys.keys().any(whole),
                };
                if !there {
                    return conflict(format!(
                        "`{name}` has no copy that follows it there and could take its place"
                    ));
                }
                if spec.power == Power::Off {
                    return conflict(format!("`{name}` is stopped: start it"));
                }
                spec.switches += 1;
                spec.switch_to = to;
                None
            }
            Ask::Import(from) => {
                let origin = import::Origin::read(spec.engine, from.expose())?;
                if spec.power == Power::Off {
                    return conflict(format!("`{name}` is stopped: start it"));
                }
                if !spec.seen.ready {
                    return conflict(format!(
                        "`{name}` does not answer yet: ask again in a moment"
                    ));
                }
                if spec.imports > spec.seen.imports {
                    return conflict(format!("`{name}` takes another one already"));
                }
                spec.imports += 1;
                spec.import_from = Some(origin.name());
                lock(&self.0.origins).insert(id, (spec.imports, from));
                None
            }
            Ask::Restore(to) => {
                let kept = self.backups(database).await?;
                let now = self.0.parts.clock.now();
                let has = |at: DateTime<Utc>| {
                    let mut spans = kept.spans.iter();
                    spans.any(|span| span.from <= at && at <= span.to.unwrap_or(now))
                };
                if kept.spans.is_empty() || to.is_some_and(|to| !has(to)) {
                    return conflict(format!(
                        "`{name}` is not kept as it was then: its backups say since when"
                    ));
                }
                spec.restores += 1;
                spec.restore_to = to;
                None
            }
        };
        let change = match change {
            Some(change) => change,
            None => Change::Update {
                id,
                expect,
                spec: Some(written(&spec)?),
                capacity,
            },
        };
        let store = &self.0.parts.store;
        let done = store.apply(&Operation::new(key, change).by(by)).await;
        if done.is_err() && brings {
            lock(&self.0.origins).remove(&id);
        }
        let done = done?;
        // Asked by someone: at once, whatever failed before.
        lock(&self.0.troubles).remove(&id);
        self.0.asked.notify_one();
        Ok(done)
    }

    /// Refuses to write over a secret of an application that is not the
    /// address of this database.
    async fn free(&self, app: AppId, secret: &str, spec: &DatabaseSpec) -> HostrixResult<()> {
        if spec.seen.given.get(&app).is_some_and(|name| name == secret) {
            return Ok(());
        }
        match self.0.parts.vault.get(app, secret).await {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) if e.kind() != ErrorKind::Conflict => Err(e),
            _ => Err(HostrixError::Conflict(format!(
                "the application has a secret {secret} already: remove it, or choose another name"
            ))),
        }
    }

    async fn password(&self, id: ResourceId, nth: u64) -> HostrixResult<Secret<String>> {
        let bytes = self.0.parts.vault.data_key(&key(id, nth)).await?;
        Ok(Secret::new(engines::hex(&bytes.expose()[..24])))
    }

    /// The address of a database, for a program of the server: `host` is
    /// the name it gives the server. It opens everything in it.
    pub async fn address(&self, database: &Resource, host: &str) -> HostrixResult<Secret<String>> {
        let spec: DatabaseSpec = database.spec()?;
        let port = spec.seen.port.ok_or_else(|| {
            HostrixError::Conflict(format!("`{}` is not there yet", database.name))
        })?;
        let password = self.password(database.id, spec.seen.password).await?;
        let (engine, name) = (spec.engine, &database.name);
        let address = engines::address(engine, name, password.expose(), host, port);
        Ok(Secret::new(address))
    }

    /// What one takes now.
    pub async fn used(&self, database: &Resource) -> HostrixResult<DatabaseUse> {
        let spec: DatabaseSpec = database.spec()?;
        let name = spec.seen.host.ok_or_else(|| {
            HostrixError::Conflict(format!("`{}` is not there yet", database.name))
        })?;
        self.host(&name)?.used(database.id).await
    }

    /// What it took, each minute of the last day, the oldest first.
    pub fn history(&self, id: ResourceId) -> Vec<DatabaseUse> {
        let looks = lock(&self.0.looks);
        looks.get(&id).into_iter().flatten().cloned().collect()
    }

    /// What one can be put back from.
    pub async fn backups(&self, database: &Resource) -> HostrixResult<DatabaseBackups> {
        let spec: DatabaseSpec = database.spec()?;
        match spec.seen.host {
            Some(name) => self.host(&name)?.backups(database.id).await,
            None => Ok(DatabaseBackups::default()),
        }
    }

    /// Has all that one holds written in one file, to be taken away: it
    /// takes a while, [`Databases::export_of`] says when it is there.
    pub fn export(&self, database: &Resource) -> HostrixResult<Export> {
        let spec: DatabaseSpec = database.spec()?;
        let host = spec.seen.host.as_deref().filter(|_| spec.seen.ready);
        let host = host
            .ok_or_else(|| HostrixError::Conflict(format!("`{}` does not run", database.name)))?;
        let host = self.host(host)?;
        let export = Export {
            at: Utc::now(),
            done: None,
        };
        {
            let mut all = lock(&self.0.exports);
            if all.get(&database.id).is_some_and(|one| one.done.is_none()) {
                return Err(HostrixError::Conflict("it is being done already".into()));
            }
            all.insert(database.id, export.clone());
        }
        let (this, id) = (self.clone(), database.id);
        tokio::spawn(async move {
            let done = host.export(id).await.map_err(|error| error.to_string());
            if let Some(export) = lock(&this.0.exports).get_mut(&id) {
                export.done = Some(done);
            }
        });
        Ok(export)
    }

    /// What was last taken out of one, as long as it is kept.
    pub fn export_of(&self, id: ResourceId) -> Option<Export> {
        let all = lock(&self.0.exports);
        let one = all
            .get(&id)
            .filter(|one| one.done.is_none() || Utc::now() - one.at < Export::KEPT);
        one.cloned()
    }

    /// The name of that file.
    pub fn export_name(database: &Resource) -> HostrixResult<String> {
        let spec: DatabaseSpec = database.spec()?;
        let ending = engines::exported_as(spec.engine);
        Ok(format!("{}.{ending}", database.name))
    }

    /// What that file holds after its `from` first bytes: a part of it.
    pub async fn exported(&self, database: &Resource, from: u64) -> HostrixResult<Vec<u8>> {
        let spec: DatabaseSpec = database.spec()?;
        let host = spec.seen.host.unwrap_or_default();
        self.host(&host)?.exported(database.id, from, PART).await
    }

    /// Keeps what each wrote since the last time, and copies whole those
    /// that are due, or asked to be.
    pub async fn back_up(&self) {
        let Ok(all) = self.list(None).await else {
            return;
        };
        let mut doing = JoinSet::new();
        for one in all {
            let Ok(spec) = one.spec::<DatabaseSpec>() else {
                continue;
            };
            let gone = one.state == ResourceState::Deleting;
            if !spec.seen.ready || gone || !lock(&self.0.saving).insert(one.id) {
                continue;
            }
            let this = self.clone();
            doing.spawn(async move {
                this.save(&one, &spec).await;
                lock(&this.0.saving).remove(&one.id);
            });
        }
        while doing.join_next().await.is_some() {}
    }

    async fn save(&self, one: &Resource, spec: &DatabaseSpec) {
        let Some(host) = spec.seen.host.as_deref().and_then(|h| self.host(h).ok()) else {
            return;
        };
        let asked = spec.backups > spec.seen.backups;
        let done = host.back_up(one.id, self.0.parts.keep_days, asked).await;
        let name = &one.name;
        let unsaved = match done {
            Ok(()) => {
                self.calm(one.id, "backup", || {
                    format!("the database {name} is backed up again")
                });
                None
            }
            // It stopped, or went back to an instant, in the middle.
            Err(error) if error.kind() == ErrorKind::Conflict => return,
            Err(error) => {
                self.alert(one.id, "backup", Severity::Critical, || {
                    format!("the database {name} is not backed up: {error}")
                });
                Some(error.to_string())
            }
        };
        if asked || unsaved != spec.seen.unsaved {
            let note = |seen: &mut DatabaseSeen| {
                seen.backups = spec.backups;
                seen.unsaved.clone_from(&unsaved);
            };
            self.say(one.id, note, None).await;
        }
    }

    /// The servers there are now, by name.
    fn hosts(&self) -> BTreeMap<String, Arc<dyn DatabaseHost>> {
        let parts = &self.0.parts;
        let others = parts.others.as_ref().map(|others| others.hosts());
        let mut all = others.unwrap_or_default();
        all.extend(parts.hosts.clone());
        all
    }

    fn host(&self, name: &str) -> HostrixResult<Arc<dyn DatabaseHost>> {
        self.hosts().remove(name).ok_or_else(|| {
            HostrixError::Unavailable(format!("{name} is not one of the servers of databases"))
        })
    }

    /// Brings them to what is wanted, again and again, until `stop`.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut doing = JoinSet::new();
        let mut said = false;
        let mut looked = Instant::now();
        while !*stop.borrow() {
            match self.round(&mut doing).await {
                Ok(()) => said = false,
                Err(error) if !said => {
                    said = true;
                    tracing::warn!(%error, "the databases are not looked after for now");
                }
                Err(_) => {}
            }
            if looked.elapsed() >= LOOK {
                looked = Instant::now();
                let this = self.clone();
                doing.spawn(async move { this.look().await });
                let this = self.clone();
                doing.spawn(async move { this.back_up().await });
            }
            while doing.try_join_next().is_some() {}
            tokio::select! {
                () = self.0.asked.notified() => {}
                () = tokio::time::sleep(ROUND) => {}
                changed = stop.changed() => if changed.is_err() { break },
            }
        }
        // They run on without HOSTRIX, and what is being done can be done
        // again: neither is waited for.
    }

    /// One round, until everything it began is done.
    pub async fn settle(&self) -> HostrixResult<()> {
        let mut doing = JoinSet::new();
        self.round(&mut doing).await?;
        while doing.join_next().await.is_some() {}
        Ok(())
    }

    /// Begins, in `doing`, what is to be done to those nothing is done to
    /// yet.
    async fn round(&self, doing: &mut JoinSet<()>) -> HostrixResult<()> {
        let all = self.list(None).await?;
        if all.is_empty() {
            return Ok(());
        }
        let mut there = BTreeMap::new();
        let mut free = BTreeMap::new();
        let asked = self.hosts().into_iter().map(async |(name, host)| {
            let has = host.databases().await;
            (name, has, host.offers().await)
        });
        for (name, has, offers) in futures_util::future::join_all(asked).await {
            if let (Ok(_), Ok(offers)) = (&has, offers) {
                let on = |one: &&Resource| {
                    let seen = one.spec::<DatabaseSpec>().map(|spec| spec.seen);
                    seen.is_ok_and(|seen| {
                        seen.host.as_ref() == Some(&name) || seen.standbys.contains_key(&name)
                    })
                };
                let taken = all.iter().filter(on);
                let left = taken.fold(offers, |left, one| left.beyond(&one.capacity));
                free.insert(name.clone(), left);
                lock(&self.0.met).insert(name.clone());
            }
            there.insert(name, has);
        }
        self.tidy(&all, &there, doing);
        for resource in all {
            let id = resource.id;
            let quiet = lock(&self.0.troubles)
                .get(&id)
                .is_some_and(|t| t.until > Instant::now());
            if quiet {
                continue;
            }
            let Some(busy) = self.hold(id) else { continue };
            let Some((name, mut spec)) = self.placed(&resource, &mut free).await else {
                continue;
            };
            if self.relieved(&resource, &spec, &name, &there).await {
                continue;
            }
            self.stand(&resource, &spec, &there, &mut free, doing);
            let status = match there.get(&name) {
                Some(Ok(all)) => all.iter().find(|status| status.id == id).cloned(),
                away => {
                    let why = match away {
                        Some(Err(error)) => format!("{name}: {error}"),
                        _ => format!("it is on {name}, which is not one of the servers"),
                    };
                    let note = |seen: &mut DatabaseSeen| seen.note = Some(why.clone());
                    self.say(id, note, Some(ResourceState::Unreachable)).await;
                    continue;
                }
            };
            spec.seen.host = Some(name.clone());
            let this = self.clone();
            doing.spawn(async move {
                let _busy = busy;
                if let Ok(host) = this.host(&name) {
                    this.care(host.as_ref(), &resource, spec, status).await;
                }
            });
        }
        Ok(())
    }

    /// Takes one to do something to it, alone.
    fn hold(&self, id: ResourceId) -> Option<Busy> {
        let mut busy = lock(&self.0.busy);
        if let Some(passed) = busy.get_mut(&id) {
            *passed = true;
            return None;
        }
        busy.insert(id, false);
        Some(Busy(Arc::clone(&self.0), id))
    }

    /// The same, once nothing else is done to it.
    async fn alone(&self, id: ResourceId) -> Busy {
        loop {
            if let Some(busy) = self.hold(id) {
                return busy;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The server a database is on, if it is there.
    async fn beside(&self, id: ResourceId) -> Option<String> {
        let one = self.0.parts.store.get(id).await.ok()?;
        one.spec::<DatabaseSpec>().ok()?.seen.host
    }

    /// The host of one, chosen now when it has none and written before
    /// anything is made there. None: nothing can be done for now.
    async fn placed(
        &self,
        resource: &Resource,
        free: &mut BTreeMap<String, Capacity>,
    ) -> Option<(String, DatabaseSpec)> {
        let spec: DatabaseSpec = match resource.spec() {
            Ok(spec) => spec,
            Err(error) => {
                tracing::error!(id = %resource.id, %error, "a database does not read");
                return None;
            }
        };
        if let Some(name) = &spec.seen.host {
            return Some((name.clone(), spec));
        }
        if resource.state == ResourceState::Deleting {
            self.forget(resource.id, &spec).await;
            return None;
        }
        if resource.state == ResourceState::Failed {
            return None;
        }
        // On this server; what copies another, on that of the other one.
        let beside = match spec.copy_of {
            Some(source) => self.beside(source).await,
            None => None,
        };
        let here = |name: &String| match &beside {
            Some(there) => name == there,
            None => self.0.parts.hosts.contains_key(name),
        };
        let fits = free.iter().filter(|it| here(it.0));
        let fits = fits.filter_map(|(name, free)| {
            let left = free.less(&resource.capacity)?;
            Some((left.memory_mib, name.clone(), left))
        });
        let Some((_, name, left)) = fits.max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1))) else {
            let why = match &beside {
                Some(_) => "the server of the one it copies has no room for it: it waits",
                None => "no server has room for it: it waits",
            };
            let note = |seen: &mut DatabaseSeen| seen.note = Some(why.to_owned());
            self.say(resource.id, note, None).await;
            return None;
        };
        let chosen = |seen: &mut DatabaseSeen| {
            seen.host = Some(name.clone());
            seen.note = None;
        };
        if !self.say(resource.id, chosen, None).await {
            return None;
        }
        free.insert(name.clone(), left);
        Some((name, spec))
    }

    /// Brings one to what is wanted, and writes what it became.
    async fn care(
        &self,
        host: &dyn DatabaseHost,
        resource: &Resource,
        spec: DatabaseSpec,
        status: Option<DatabaseStatus>,
    ) {
        let id = resource.id;
        if resource.state == ResourceState::Deleting {
            for (name, host) in self.hosts() {
                // Away, it is taken away once back.
                if spec.seen.standbys.contains_key(&name) {
                    let _ = host.remove(id).await;
                }
            }
            match host.remove(id).await {
                Ok(()) => self.forget(id, &spec).await,
                Err(error) => {
                    self.trouble(id);
                    tracing::warn!(database = %resource.name, %error, "not removed: tried again");
                }
            }
            return;
        }
        if resource.state == ResourceState::Failed {
            return;
        }
        let new = resource.state == ResourceState::Pending;
        let mut seen = spec.seen.clone();
        let there = status.is_some();
        match self.bring(host, resource, &spec, status, &mut seen).await {
            Ok(wrong) => {
                self.recovered(id);
                let state = match (wrong, seen.ready || spec.power == Power::Off) {
                    (true, _) => Some(ResourceState::Degraded),
                    (false, true) => Some(ResourceState::Active),
                    // It starts.
                    (false, false) => None,
                };
                self.mark(id, |now| told(now, &spec, &seen), state).await;
                let back = seen.restores != spec.seen.restores;
                if seen.switches != spec.seen.switches {
                    self.0.asked.notify_one();
                }
                if seen.ready && (back || !spec.seen.ready) {
                    // New, or as it was before: it is not kept yet.
                    let this = self.clone();
                    tokio::spawn(async move { this.back_up().await });
                }
            }
            Err(error) => {
                let state = if is_final(&error) && (new || !there) {
                    Some(ResourceState::Failed)
                } else {
                    self.trouble(id);
                    (!new).then_some(ResourceState::Degraded)
                };
                tracing::warn!(database = %resource.name, %error, "a database is not as asked");
                seen.ready = false;
                seen.note = Some(error.to_string());
                if !new {
                    self.alert(id, "ends", Severity::Critical, || {
                        format!("the database {} does not run: {error}", resource.name)
                    });
                }
                self.mark(id, |now| told(now, &spec, &seen), state).await;
            }
        }
    }

    async fn plan(&self, resource: &Resource, spec: &DatabaseSpec) -> HostrixResult<DatabasePlan> {
        Ok(DatabasePlan {
            id: resource.id,
            name: resource.name.clone(),
            engine: spec.engine,
            version: spec.version.clone(),
            capacity: resource.capacity,
            password: self.password(resource.id, spec.password).await?,
        })
    }

    /// Answers whether something is wrong, said in the note of `seen`.
    async fn bring(
        &self,
        host: &dyn DatabaseHost,
        resource: &Resource,
        spec: &DatabaseSpec,
        status: Option<DatabaseStatus>,
        seen: &mut DatabaseSeen,
    ) -> HostrixResult<bool> {
        let id = resource.id;
        let mut plan = self.plan(resource, spec).await?;
        let to = spec.update_to.as_ref();
        let to = to.filter(|_| spec.updates > seen.updates).cloned();
        let has = status.as_ref().map(|status| &status.version);
        if let Some(to) = to.as_ref().filter(|to| has == Some(*to)) {
            // Done, and not written before HOSTRIX stopped.
            plan.version.clone_from(to);
        }
        let mut wrong = false;
        seen.note = None;
        let mut ready = false;
        let mut runs = false;
        match status {
            None if resource.state == ResourceState::Pending => {
                host.prepare(&plan).await?;
                // Its first password is the one it is made with.
                seen.password = spec.password;
            }
            None => {
                return Err(HostrixError::not_found(
                    "data",
                    format!("{} is no longer on its server", resource.name),
                ));
            }
            Some(status) if status.follows.is_some() => {
                // It took the place of the one it followed.
                host.promote(&plan).await?;
                let before = std::mem::replace(&mut seen.password, spec.password);
                if before != spec.password {
                    self.0.parts.vault.forget_data_key(&key(id, before)).await?;
                }
            }
            Some(status) => {
                match &status.state {
                    DatabaseState::Ready => (runs, ready) = (true, true),
                    DatabaseState::Starting => {
                        runs = true;
                        seen.note = Some("it starts".to_owned());
                    }
                    DatabaseState::Stopped => {}
                    DatabaseState::Crashed(why) if spec.power == Power::On => {
                        wrong = true;
                        let what = format!("it ended by itself ({why}): started again");
                        self.alert(id, "ends", Severity::Critical, || {
                            format!("the database {}: {what}", resource.name)
                        });
                        seen.note = Some(what);
                        self.trouble(id);
                    }
                    DatabaseState::Crashed(_) => {}
                }
                let other = status.capacity != resource.capacity
                    || status.version != plan.version
                    || spec.restarts > seen.restarts;
                if runs && (other || spec.power == Power::Off) {
                    host.stop(id, GRACE_SECS).await?;
                    (runs, ready) = (false, false);
                }
            }
        }
        if spec.restores > seen.restores && resource.state != ResourceState::Pending {
            (runs, ready) = (false, false);
            let to = spec.restore_to;
            let error = host.restore(&plan, to).await.err().map(|e| e.to_string());
            let name = &resource.name;
            let said = match (&error, to) {
                (Some(error), _) => {
                    format!("the database {name} was not put back, and is as it was: {error}")
                }
                (None, Some(to)) => format!(
                    "the database {name} is again as it was on {}",
                    to.format("%Y-%m-%d at %H:%M:%S UTC")
                ),
                (None, None) => format!("the database {name} is again as it was last kept"),
            };
            let severity = if error.is_some() {
                Severity::Critical
            } else {
                Severity::Info
            };
            self.publish(severity, said);
            let at = self.0.parts.clock.now();
            seen.epoch += u64::from(error.is_none());
            seen.restored = Some(DatabaseRestored { to, at, error });
            seen.restores = spec.restores;
        }
        if let Some(to) = to
            && (ready || plan.version == to)
        {
            let mut error = None;
            if plan.version != to {
                let mut new = plan.clone();
                new.version.clone_from(&to);
                (runs, ready) = (false, false);
                error = host.update(&new).await.err().map(|e| e.to_string());
            }
            let (name, engine) = (&resource.name, spec.engine.title());
            let (severity, said) = match &error {
                Some(error) => (
                    Severity::Critical,
                    format!(
                        "the database {name} did not go to {engine} {to}, and is as it was: {error}"
                    ),
                ),
                None => (
                    Severity::Info,
                    format!("the database {name} is at {engine} {to}"),
                ),
            };
            self.publish(severity, said);
            if error.is_none() {
                plan.version.clone_from(&to);
                seen.epoch += 1;
            }
            seen.updated = Some(DatabaseUpdated {
                from: spec.version.clone(),
                to,
                at: self.0.parts.clock.now(),
                error,
            });
            seen.updates = spec.updates;
        }
        let arrives = |seen: &mut DatabaseSeen| {
            seen.note = Some("what it takes from another one still arrives".to_owned());
            seen.ready = true;
            Ok(false)
        };
        if ready && spec.imports > seen.imports && !self.import(host, &plan, spec, seen).await {
            return arrives(seen);
        }
        if ready && spec.switches > seen.switches {
            seen.switches = spec.switches;
            if self.hand_over(host, resource, spec, seen).await {
                seen.ready = false;
                return Ok(false);
            }
            (runs, ready) = (false, false);
        }
        if spec.power == Power::On && !runs {
            host.start(&plan).await?;
            ready = self.wait(host, id, seen).await?;
            // A copy is never seen empty.
            let copies = ready && spec.copy_of.is_some() && spec.imports > seen.imports;
            if copies && !self.import(host, &plan, spec, seen).await {
                return arrives(seen);
            }
        }
        seen.restarts = spec.restarts;
        seen.ready = ready;
        if ready {
            if seen.password != spec.password {
                host.give_password(&plan).await?;
                let before = std::mem::replace(&mut seen.password, spec.password);
                self.0.parts.vault.forget_data_key(&key(id, before)).await?;
            }
            seen.version = Some(plan.version.clone());
            let all = host.databases().await?;
            let port = all.into_iter().find(|status| status.id == id);
            self.give(resource, spec, seen, port.map(|status| status.port))
                .await?;
            if !wrong {
                self.calm(id, "ends", || {
                    format!("the database {} runs again", resource.name)
                });
            }
        } else if spec.power == Power::Off {
            seen.note = None;
            // Stopped on purpose.
            lock(&self.0.said).remove(&(id, "ends"));
        }
        Ok(wrong)
    }

    /// Has one take what another holds; false: it is still doing so, asked
    /// before HOSTRIX started again.
    async fn import(
        &self,
        host: &dyn DatabaseHost,
        plan: &DatabasePlan,
        spec: &DatabaseSpec,
        seen: &mut DatabaseSeen,
    ) -> bool {
        let nth = spec.imports;
        let origin = lock(&self.0.origins).remove(&plan.id);
        let origin = origin.filter(|one| one.0 == nth).map(|one| one.1);
        // The first thing a copy takes; it needs no address.
        let done = match spec.copy_of.filter(|_| nth == 1) {
            Some(source) => host.copy(plan, nth, source).await,
            None => host.import(plan, nth, origin.as_ref()).await,
        };
        let (arrived, error) = match done {
            Ok(arrived) => (arrived, None),
            Err(HostrixError::Conflict(_)) if origin.is_none() => return false,
            Err(error) => (DatabaseArrived::default(), Some(error.to_string())),
        };
        let from = spec.import_from.clone().unwrap_or_default();
        let name = &plan.name;
        match &error {
            None => self.publish(
                Severity::Info,
                format!(
                    "the database {name} has what {from} held: {} table(s)",
                    arrived.tables
                ),
            ),
            Some(error) => self.publish(
                Severity::Warning,
                format!(
                    "the database {name} did not take what {from} holds, and is empty: {error}"
                ),
            ),
        }
        let at = self.0.parts.clock.now();
        seen.imported = Some(DatabaseImported {
            from,
            at,
            arrived,
            error,
        });
        seen.imports = nth;
        true
    }

    /// Waits for one that was just started; false: the next round looks
    /// again.
    async fn wait(
        &self,
        host: &dyn DatabaseHost,
        id: ResourceId,
        seen: &mut DatabaseSeen,
    ) -> HostrixResult<bool> {
        let end = Instant::now() + START;
        loop {
            let all = host.databases().await?;
            match all.into_iter().find(|status| status.id == id) {
                Some(status) => match status.state {
                    DatabaseState::Ready => return Ok(true),
                    DatabaseState::Crashed(why) => {
                        return Err(HostrixError::Unavailable(format!(
                            "it ends as it starts ({why})"
                        )));
                    }
                    _ => {}
                },
                None => return Err(HostrixError::not_found("data", id)),
            }
            if Instant::now() > end {
                seen.note = Some("it starts".to_owned());
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Gives its address to the applications it is given to, in place of
    /// the one before, and takes it back from the others.
    async fn give(
        &self,
        resource: &Resource,
        spec: &DatabaseSpec,
        seen: &mut DatabaseSeen,
        listens: Option<u16>,
    ) -> HostrixResult<()> {
        let Some(listens) = listens else {
            return Ok(());
        };
        let (id, name) = (resource.id, &resource.name);
        let port = match &self.0.parts.network {
            None => listens,
            Some(network) => {
                let to = SocketAddr::from(([127, 0, 0, 1], listens));
                // An application in a container knows this server by the
                // address of its bridge, not by the loopback.
                let bridge = match self.0.parts.hosts.values().next() {
                    Some(host) => host.bridge().await.unwrap_or_default(),
                    None => None,
                };
                let of = on_network(id);
                network.expose_apart(of, name, vec![to], bridge).await?
            }
        };
        seen.port = Some(port);
        let gone: Vec<(AppId, String)> = seen
            .given
            .iter()
            .filter(|(app, secret)| spec.apps.get(app) != Some(secret))
            .map(|(app, secret)| (*app, secret.clone()))
            .collect();
        for (app, secret) in gone {
            self.take_back(id, app, &secret).await?;
            seen.given.remove(&app);
        }
        let password = self.password(id, seen.password).await?;
        let address = engines::address_given(spec.engine, name, password.expose(), port);
        let vault = &self.0.parts.vault;
        for (app, secret) in &spec.apps {
            if let Some(network) = &self.0.parts.network {
                network.allow(*app, on_network(id));
            }
            let has = vault.get(*app, secret).await;
            if has.is_ok_and(|has| *has.expose() == address) {
                seen.given.insert(*app, secret.clone());
                continue;
            }
            match vault
                .set(*app, secret, &Secret::new(address.clone()), None)
                .await
            {
                Ok(_) => {
                    let before = seen.given.insert(*app, secret.clone());
                    // Another environment has it from its next deployment.
                    if before.as_ref() == Some(secret) && !secret.contains('@') {
                        // The one its instances have opens nothing now.
                        let clock = self.0.parts.clock.as_ref();
                        let again = Event::new(
                            clock,
                            Some(*app),
                            EventKind::RestartRequested {
                                environment: "production".into(),
                            },
                        );
                        self.0.parts.events.publish(again);
                    }
                }
                // It was deleted meanwhile, its secrets with it.
                Err(error) => {
                    tracing::warn!(database = %name, %app, %error, "its address is not given");
                    seen.note = Some(format!("its address is not given to {app}: {error}"));
                }
            }
        }
        if let Some(network) = &self.0.parts.network {
            network.enforce().await?;
        }
        Ok(())
    }

    /// Takes the address back from an application, when it is still ours.
    async fn take_back(&self, id: ResourceId, app: AppId, secret: &str) -> HostrixResult<()> {
        let parts = &self.0.parts;
        if let Some(network) = &parts.network {
            network.deny(app, on_network(id));
        }
        let has = parts.vault.get(app, secret).await;
        if has.is_ok_and(|has| has.expose().contains(SERVER_NAME)) {
            parts.vault.delete(app, secret, None).await?;
        }
        Ok(())
    }

    /// Says something once, until [`Databases::calm`].
    fn alert(
        &self,
        id: ResourceId,
        what: &'static str,
        severity: Severity,
        message: impl FnOnce() -> String,
    ) {
        if lock(&self.0.said).insert((id, what)) {
            self.publish(severity, message());
        }
    }

    fn calm(&self, id: ResourceId, what: &'static str, message: impl FnOnce() -> String) {
        if lock(&self.0.said).remove(&(id, what)) {
            self.publish(Severity::Info, message());
        }
    }

    fn publish(&self, severity: Severity, message: String) {
        let kind = EventKind::Alert { severity, message };
        let clock = self.0.parts.clock.as_ref();
        self.0.parts.events.publish(Event::new(clock, None, kind));
    }

    /// Looks at what each takes, keeps it, and says what fills up.
    pub async fn look(&self) {
        let Ok(all) = self.list(None).await else {
            return;
        };
        let there: HashSet<ResourceId> = all.iter().map(|one| one.id).collect();
        lock(&self.0.looks).retain(|id, _| there.contains(id));
        for one in all {
            let ready = one.spec::<DatabaseSpec>().is_ok_and(|spec| spec.seen.ready);
            if !ready {
                continue;
            }
            let Ok(used) = self.used(&one).await else {
                continue;
            };
            let share = |much: u64, most: u64| much.saturating_mul(100) / most.max(1);
            let disk = share(used.disk_bytes >> 20, one.capacity.disk_mib);
            let full = used.connections.zip(used.max_connections);
            let full = full.map_or(0, |(now, most)| share(now, most));
            let name = &one.name;
            for (what, percent, of) in [
                ("disk", disk, "the disk it is given"),
                ("connections", full, "the connections it takes"),
            ] {
                if percent >= NEARLY {
                    self.alert(one.id, what, Severity::Warning, || {
                        format!("the database {name} uses {percent} % of {of}")
                    });
                } else {
                    self.calm(one.id, what, || {
                        format!("the database {name} uses {percent} % of {of}: fine again")
                    });
                }
            }
            let mut looks = lock(&self.0.looks);
            let its = looks.entry(one.id).or_default();
            if its.len() >= LOOKS {
                its.pop_front();
            }
            its.push_back(used);
        }
    }

    /// Notes that something failed: the next try is later each time.
    fn trouble(&self, id: ResourceId) {
        let mut troubles = lock(&self.0.troubles);
        let times = troubles.get(&id).map_or(0, |t| t.times);
        let wait = WAIT.0.saturating_mul(1 << times.min(10)).min(WAIT.1);
        let trouble = Trouble {
            times: times + 1,
            until: Instant::now() + wait,
        };
        troubles.insert(id, trouble);
    }

    /// Forgets the troubles of one that has gone well for long.
    fn recovered(&self, id: ResourceId) {
        let mut troubles = lock(&self.0.troubles);
        if troubles
            .get(&id)
            .is_some_and(|t| t.until + FORGIVEN < Instant::now())
        {
            troubles.remove(&id);
        }
    }

    /// Writes what was seen of one, when it changed, and the state it goes
    /// to, when it may. False: it was not written.
    async fn say(
        &self,
        id: ResourceId,
        note: impl Fn(&mut DatabaseSeen),
        to: Option<ResourceState>,
    ) -> bool {
        self.mark(id, |spec| note(&mut spec.seen), to).await
    }

    /// The same, of all that is written of it.
    async fn mark(
        &self,
        id: ResourceId,
        note: impl Fn(&mut DatabaseSpec),
        to: Option<ResourceState>,
    ) -> bool {
        // Its owner may write at the same time: what they wanted stays.
        for _ in 0..5 {
            match self.say_once(id, &note, to).await {
                Ok(()) => return true,
                Err(HostrixError::Conflict(_)) => {}
                Err(HostrixError::NotFound { .. }) => return false,
                Err(error) => {
                    tracing::warn!(%id, %error, "what was seen of it is not written");
                    return false;
                }
            }
        }
        false
    }

    async fn say_once(
        &self,
        id: ResourceId,
        note: impl Fn(&mut DatabaseSpec),
        to: Option<ResourceState>,
    ) -> HostrixResult<()> {
        let store = &self.0.parts.store;
        let mut now = store.get(id).await?;
        if now.state == ResourceState::Deleting {
            return Ok(());
        }
        let before: DatabaseSpec = now.spec()?;
        let mut after = before.clone();
        note(&mut after);
        if after != before {
            let change = Change::Update {
                id,
                expect: Some(now.version),
                spec: Some(written(&after)?),
                capacity: None,
            };
            now = store.apply(&own(change)).await?.resource;
        }
        if let Some(to) = to
            && now.state.may_become(to)
        {
            let change = Change::Move {
                id,
                expect: Some(now.version),
                to,
            };
            store.apply(&own(change)).await?;
        }
        Ok(())
    }

    /// One that is gone: nothing of it is left anywhere.
    async fn forget(&self, id: ResourceId, spec: &DatabaseSpec) {
        for (app, secret) in &spec.seen.given {
            if let Err(error) = self.take_back(id, *app, secret).await {
                tracing::warn!(%id, %app, %error, "the address of what is gone is still a secret");
            }
        }
        if let Some(network) = &self.0.parts.network
            && let Err(error) = network.forget(on_network(id))
        {
            tracing::warn!(%id, %error, "the port of what is gone is still taken");
        }
        for nth in spec.seen.password..=spec.password {
            if let Err(error) = self.0.parts.vault.forget_data_key(&key(id, nth)).await {
                tracing::warn!(%id, %error, "the password of what is gone is still kept");
            }
        }
        let remove = Change::Remove { id, expect: None };
        match self.0.parts.store.apply(&own(remove)).await {
            Ok(gone) => {
                lock(&self.0.troubles).remove(&id);
                lock(&self.0.looks).remove(&id);
                lock(&self.0.origins).remove(&id);
                lock(&self.0.exports).remove(&id);
                lock(&self.0.since).retain(|(of, _), _| *of != id);
                lock(&self.0.said).retain(|(of, _)| *of != id);
                tracing::info!(%id, name = %gone.resource.name, "removed");
            }
            Err(HostrixError::NotFound { .. }) => {}
            Err(error) => tracing::warn!(%id, %error, "what is gone is still listed"),
        }
    }
}
