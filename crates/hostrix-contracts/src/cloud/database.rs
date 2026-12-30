//! The managed databases: resources of the kind
//! [`Database`](super::ResourceKind::Database), and what runs them.
//!
//! A database is an engine there is already (PostgreSQL, MariaDB, MySQL,
//! Valkey, Redis), at an exact version, for one organisation. It is
//! described by its [`DatabaseSpec`]: what its owner wants of it, and apart,
//! in [`DatabaseSeen`], what the control plane last saw. What runs it is a
//! [`DatabaseHost`]: containers on a server, or the simulator of the tests.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};

use super::{Capacity, CopyFile, Power, ResourceId};

/// The most applications a database is given to.
const MAX_APPS: usize = 50;

/// The name the server has in the address of a database: replaced, for each
/// instance, by the one it reaches the server by.
pub const SERVER_NAME: &str = "server.hostrix.internal";

/// The password in the address of a database HOSTRIX gave, when `value` is
/// one.
pub fn password_in(value: &str) -> Option<&str> {
    let (before, _) = value.split_once(&format!("@{SERVER_NAME}:"))?;
    let (_, password) = before.rsplit_once(':')?;
    Some(password)
}

/// What keeps the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// PostgreSQL.
    Postgresql,
    /// MariaDB.
    Mariadb,
    /// MySQL.
    Mysql,
    /// Valkey, which goes on from Redis under a free license.
    Valkey,
    /// Redis.
    Redis,
}

impl Engine {
    /// What a database made for an application is given: enough to start,
    /// and more whenever it is asked.
    pub const fn modest(self) -> Capacity {
        let (memory_mib, disk_mib) = match self {
            Engine::Postgresql | Engine::Mariadb => (384, 4096),
            Engine::Mysql => (768, 4096),
            Engine::Valkey | Engine::Redis => (128, 512),
        };
        Capacity {
            cpu_millis: 500,
            memory_mib,
            disk_mib,
            gpus: 0,
        }
    }

    /// Every engine.
    pub const ALL: [Engine; 5] = [
        Engine::Postgresql,
        Engine::Mariadb,
        Engine::Mysql,
        Engine::Valkey,
        Engine::Redis,
    ];

    /// Its name, for the commands and the database.
    pub const fn text(self) -> &'static str {
        match self {
            Engine::Postgresql => "postgresql",
            Engine::Mariadb => "mariadb",
            Engine::Mysql => "mysql",
            Engine::Valkey => "valkey",
            Engine::Redis => "redis",
        }
    }

    /// Its name, for people.
    pub const fn title(self) -> &'static str {
        match self {
            Engine::Postgresql => "PostgreSQL",
            Engine::Mariadb => "MariaDB",
            Engine::Mysql => "MySQL",
            Engine::Valkey => "Valkey",
            Engine::Redis => "Redis",
        }
    }

    /// The secret an application reads the address in, unless it is said
    /// otherwise.
    pub const fn variable(self) -> &'static str {
        match self {
            Engine::Valkey | Engine::Redis => "REDIS_URL",
            _ => "DATABASE_URL",
        }
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl FromStr for Engine {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|engine| engine.text() == s)
            .ok_or_else(|| HostrixError::not_found("database engine", s))
    }
}

/// What is particular to a database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSpec {
    /// What keeps the data.
    pub engine: Engine,
    /// Its exact version (`18.7`): it changes when it is asked to.
    pub version: String,
    /// Whether it is to run.
    #[serde(default)]
    pub power: Power,
    /// How many times it was asked to start again.
    #[serde(default)]
    pub restarts: u64,
    /// How many times its password was replaced.
    #[serde(default)]
    pub password: u64,
    /// How many times a backup was asked for, besides those of each day.
    #[serde(default)]
    pub backups: u64,
    /// How many times it was asked to be as it was before.
    #[serde(default)]
    pub restores: u64,
    /// The instant it goes back to; none: the last one there is.
    #[serde(default)]
    pub restore_to: Option<DateTime<Utc>>,
    /// How many times it was asked to take what another one holds.
    #[serde(default)]
    pub imports: u64,
    /// Where that one is, without its password.
    #[serde(default)]
    pub import_from: Option<String>,
    /// How many times another version was asked for.
    #[serde(default)]
    pub updates: u64,
    /// The version it goes to; [`version`](Self::version) once it is there.
    #[serde(default)]
    pub update_to: Option<String>,
    /// On how many other servers a copy follows it, to take its place.
    #[serde(default)]
    pub standbys: u32,
    /// How many times one of them was asked to take its place.
    #[serde(default)]
    pub switches: u64,
    /// The server it goes to; none: the one that is the least behind.
    #[serde(default)]
    pub switch_to: Option<String>,
    /// The one it is a copy of: the first thing it takes is what that one
    /// holds, on the same server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<ResourceId>,
    /// The applications it is given to, and the secret each reads its
    /// address in.
    #[serde(default)]
    pub apps: BTreeMap<AppId, String>,
    /// What was last seen of it.
    #[serde(default)]
    pub seen: DatabaseSeen,
}

impl DatabaseSpec {
    /// One to make.
    pub fn new(engine: Engine, version: impl Into<String>) -> Self {
        Self {
            engine,
            version: version.into(),
            power: Power::On,
            restarts: 0,
            password: 0,
            backups: 0,
            restores: 0,
            restore_to: None,
            imports: 0,
            import_from: None,
            copy_of: None,
            updates: 0,
            update_to: None,
            standbys: 0,
            switches: 0,
            switch_to: None,
            apps: BTreeMap::new(),
            seen: DatabaseSeen::default(),
        }
    }

    /// Checks what its owner wrote.
    pub fn check(&self) -> HostrixResult<()> {
        if self.standbys > MAX_STANDBYS {
            return Err(HostrixError::invalid(format!(
                "a database is followed on {MAX_STANDBYS} other servers at most"
            )));
        }
        if self.apps.len() > MAX_APPS {
            return Err(HostrixError::invalid(format!(
                "a database is given to {MAX_APPS} applications at most"
            )));
        }
        let fine = |name: &String| {
            // Of one environment: `DATABASE_URL@staging`.
            let (name, of) = name.split_once('@').unwrap_or((name, "production"));
            !of.is_empty()
                && of
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && (1..=100).contains(&name.len())
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        };
        if let Some(name) = self.apps.values().find(|name| !fine(name)) {
            return Err(HostrixError::invalid(format!(
                "`{name}` is not the name of a secret: capital letters, digits and `_`"
            )));
        }
        let version = &self.version;
        let numbers = version
            .split('.')
            .all(|part| (1..=4).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()));
        if !numbers || version.split('.').count() > 4 {
            return Err(HostrixError::invalid(format!(
                "`{version}` is not a version"
            )));
        }
        Ok(())
    }
}

/// What the control plane last saw of a database: never what is wanted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseSeen {
    /// The host it is on: its data is there.
    pub host: Option<String>,
    /// Whether it answers.
    pub ready: bool,
    /// The version that runs.
    pub version: Option<String>,
    /// The port of the server it is reached at.
    pub port: Option<u16>,
    /// How many of the [`restarts`](DatabaseSpec::restarts) asked were done.
    pub restarts: u64,
    /// Which of its [`password`](DatabaseSpec::password)s it has.
    pub password: u64,
    /// How many of the [`backups`](DatabaseSpec::backups) asked were made.
    pub backups: u64,
    /// Why its last backup was not made.
    pub unsaved: Option<String>,
    /// How many of the [`restores`](DatabaseSpec::restores) asked were done.
    pub restores: u64,
    /// The last time it was to go back.
    pub restored: Option<DatabaseRestored>,
    /// How many of the [`imports`](DatabaseSpec::imports) asked were tried.
    pub imports: u64,
    /// The last time it was to take what another one holds.
    pub imported: Option<DatabaseImported>,
    /// How many of the [`updates`](DatabaseSpec::updates) asked were tried.
    pub updates: u64,
    /// The last time it was to have another version.
    pub updated: Option<DatabaseUpdated>,
    /// Its copies that follow it, by host.
    pub standbys: BTreeMap<String, DatabaseStandby>,
    /// How many times its data became other than what it wrote: each copy
    /// that follows it is then made anew.
    pub epoch: u64,
    /// How many of the [`switches`](DatabaseSpec::switches) asked were tried.
    pub switches: u64,
    /// The last time a copy took its place, or was to.
    pub switched: Option<DatabaseSwitched>,
    /// The applications that have its address, and the secret it is in.
    pub given: BTreeMap<AppId, String>,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

/// The most copies that follow a database.
pub const MAX_STANDBYS: u32 = 2;

/// A copy of a database that follows it on another host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseStandby {
    /// Which it is, from 1.
    pub nth: u32,
    /// How many times it was made anew as it could not go on.
    pub again: u32,
    /// How it was when it was last looked at.
    pub follows: DatabaseFollows,
    /// When that was.
    pub at: Option<DateTime<Utc>>,
    /// Why it is not as it should be.
    pub note: Option<String>,
}

/// How a copy taking the place of a database went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSwitched {
    /// The host it was on.
    pub from: String,
    /// The host it is on since; none: it stayed.
    pub to: Option<String>,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// Whether it was asked; else it was lost there.
    pub asked: bool,
    /// Why it stayed.
    pub error: Option<String>,
}

/// How a database going back to an instant went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseRestored {
    /// The instant; none: the last one there was.
    pub to: Option<DateTime<Utc>>,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// Why it was not, the database left as it was.
    pub error: Option<String>,
}

/// What arrived from a database hosted elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseArrived {
    /// How many tables.
    pub tables: u64,
    /// The extensions the other one has, that are not made here.
    pub left_out: Vec<String>,
}

/// How a database taking what another one holds went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseImported {
    /// Where the other one is.
    pub from: String,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// What arrived.
    #[serde(flatten)]
    pub arrived: DatabaseArrived,
    /// Why it was not, the database left empty.
    pub error: Option<String>,
}

/// How a database going to another version went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseUpdated {
    /// The version it had.
    pub from: String,
    /// The one it was to have.
    pub to: String,
    /// When it was done.
    pub at: DateTime<Utc>,
    /// Why it was not, the database left as it was.
    pub error: Option<String>,
}

/// What a database can be put back from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseBackups {
    /// When it can go back to, the oldest first: any second of each.
    pub spans: Vec<DatabaseSpan>,
    /// Its whole copies, the oldest first.
    pub bases: Vec<DatabaseBase>,
    /// What all of it takes on the disk.
    pub bytes: u64,
}

/// A time a database is kept as it was in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSpan {
    /// From when.
    pub from: DateTime<Utc>,
    /// Until when; none: until now.
    pub to: Option<DateTime<Utc>>,
}

/// A whole copy of a database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseBase {
    /// When it was made.
    pub at: DateTime<Utc>,
    /// The version that made it.
    pub version: String,
    /// What it takes on the disk.
    pub bytes: u64,
}

/// What a host needs to run a database.
#[derive(Debug, Clone)]
pub struct DatabasePlan {
    /// The database.
    pub id: ResourceId,
    /// Its name, that of its user and of what it opens too.
    pub name: String,
    /// What keeps the data.
    pub engine: Engine,
    /// At which version.
    pub version: String,
    /// What it is given.
    pub capacity: Capacity,
    /// What opens it.
    pub password: Secret<String>,
}

/// How a database is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DatabaseState {
    /// It answers.
    Ready,
    /// It starts, or does not answer yet.
    Starting,
    /// It does not run, its data is there.
    Stopped,
    /// It ended by itself, and what it said last.
    Crashed(String),
}

/// How a copy of a database that follows it, on another server, is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseFollows {
    /// Whether it had all of it once: it can take over.
    pub whole: bool,
    /// How far behind it is, in seconds; none: it does not follow now.
    pub behind_secs: Option<u64>,
    /// Where it is in what the other writes, as [`DatabaseHost::hold`] says
    /// it; none: the engine sends all of it before it stops.
    pub position: Option<u64>,
}

/// What a copy of a database that follows it is made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSource {
    /// Where the other one listens, for the host itself.
    pub at: std::net::SocketAddr,
    /// Which it is among those that follow, from 1.
    pub nth: u32,
    /// What its data is of: another mark, and it is copied anew.
    pub mark: String,
}

/// What a host says of a database it keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseStatus {
    /// The database.
    pub id: ResourceId,
    /// How it is.
    pub state: DatabaseState,
    /// Its version.
    pub version: String,
    /// What it was given.
    pub capacity: Capacity,
    /// The port it listens on, on the loopback of its host.
    pub port: u16,
    /// It follows the one of another server; none: it is the one written to.
    pub follows: Option<DatabaseFollows>,
}

/// What a database takes now, and what it says of itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DatabaseUse {
    /// Processor, in percent of one.
    pub cpu_percent: f64,
    /// Memory, in bytes.
    pub memory_bytes: u64,
    /// Its data on the disk, in bytes.
    pub disk_bytes: u64,
    /// The programs that are connected.
    pub connections: Option<u64>,
    /// The most that may be.
    pub max_connections: Option<u64>,
    /// What was asked of it since it started: transactions, queries or
    /// commands.
    pub queries: Option<u64>,
    /// For how long it runs, in seconds.
    pub up_secs: Option<u64>,
    /// When this was looked at.
    pub at: DateTime<Utc>,
}

/// What runs databases. Every call can be made again.
#[async_trait]
pub trait DatabaseHost: Send + Sync {
    /// What it is, for people.
    fn about(&self) -> String;

    /// What it gives, all together.
    async fn offers(&self) -> HostrixResult<Capacity>;

    /// Where the containers of this server reach its ports: the bridge of
    /// Docker. `None`: nowhere.
    async fn bridge(&self) -> HostrixResult<Option<std::net::IpAddr>> {
        Ok(None)
    }

    /// The databases it keeps.
    async fn databases(&self) -> HostrixResult<Vec<DatabaseStatus>>;

    /// Makes the place of a database, empty. Done already: nothing.
    async fn prepare(&self, plan: &DatabasePlan) -> HostrixResult<()>;

    /// Starts it as `plan` says, on the data it has. It answers a moment
    /// later. It does not run already.
    async fn start(&self, plan: &DatabasePlan) -> HostrixResult<()>;

    /// Stops it, its data written. Stopped already: nothing.
    async fn stop(&self, id: ResourceId, grace_secs: u32) -> HostrixResult<()>;

    /// Gives it the password of `plan`, in place of the one before. It
    /// answers.
    async fn give_password(&self, plan: &DatabasePlan) -> HostrixResult<()>;

    /// Keeps what it wrote since the last time, forgets what is older than
    /// `days`, and makes a whole copy of it when the newest one is a day
    /// old, or `now`. It answers.
    async fn back_up(&self, id: ResourceId, days: u32, now: bool) -> HostrixResult<()>;

    /// What it can be put back from.
    async fn backups(&self, id: ResourceId) -> HostrixResult<DatabaseBackups>;

    /// Makes its data what it was at the end of the second `to`, or last:
    /// stopped first, and left stopped. When that fails, its data is what
    /// it was before.
    async fn restore(&self, plan: &DatabasePlan, to: Option<DateTime<Utc>>) -> HostrixResult<()>;

    /// Has it take what the one at the address `from` holds, the `nth` time
    /// it is asked: it answers, and is empty before. When that fails, it is
    /// empty again. Done already: what arrived. Without `from`, it was asked
    /// before, and is an error unless it was done.
    async fn import(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: Option<&Secret<String>>,
    ) -> HostrixResult<DatabaseArrived>;

    /// Has it take what `from`, on this host and of its engine, holds now:
    /// as [`import`](Self::import), but for the address. `from` goes on
    /// meanwhile; when one of them does not answer yet, it is a conflict.
    async fn copy(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: ResourceId,
    ) -> HostrixResult<DatabaseArrived>;

    /// Brings its data to the version of `plan`, later than its own, a
    /// whole copy of it made first. It answers, and is left stopped. When
    /// that fails, it is what it was before, at the version it had.
    async fn update(&self, plan: &DatabasePlan) -> HostrixResult<()>;

    /// Lets others follow it, with its password. It answers. Done already:
    /// nothing changes.
    async fn lead(&self, plan: &DatabasePlan) -> HostrixResult<()>;

    /// Makes a copy of the one that listens there, which follows it from
    /// then on, in place of what this host had of it: what was kept of that
    /// stays. Done already: nothing.
    async fn follow(&self, plan: &DatabasePlan, from: &DatabaseSource) -> HostrixResult<()>;

    /// Has it write nothing more until it is stopped, and says where those
    /// that follow it have to be; none: they have all of it.
    async fn hold(&self, id: ResourceId) -> HostrixResult<Option<u64>>;

    /// Has one that follows another be the one written to: it is left
    /// stopped, with all it was sent. It is already: nothing.
    async fn promote(&self, plan: &DatabasePlan) -> HostrixResult<()>;

    /// Whether [`DatabaseHost::copy_out`] and [`DatabaseHost::copy_in`] can
    /// be asked of it.
    fn copies(&self) -> bool {
        true
    }

    /// The files of a copy of it, as it is now: those made for the copy are
    /// written in `work`. It answers.
    async fn copy_out(&self, id: ResourceId, work: &Path) -> HostrixResult<Vec<CopyFile>>;

    /// Makes it what a copy has, the files of [`DatabaseHost::copy_out`]
    /// being in `from`: stopped first, and left stopped. When that fails,
    /// its data is what it was before.
    async fn copy_in(&self, plan: &DatabasePlan, from: &Path) -> HostrixResult<()>;

    /// Takes it away with its data. Gone already: nothing.
    async fn remove(&self, id: ResourceId) -> HostrixResult<()>;

    /// Writes all it holds now in one file that another server of its engine
    /// reads, in place of the one before; its size. It answers.
    async fn export(&self, id: ResourceId) -> HostrixResult<u64>;

    /// What that file holds after its `from` first bytes, `most` of them at
    /// most; nothing at its end.
    async fn exported(&self, id: ResourceId, from: u64, most: u32) -> HostrixResult<Vec<u8>>;

    /// Forgets that file; without one, does nothing.
    async fn unexport(&self, id: ResourceId) -> HostrixResult<()>;

    /// What it takes now.
    async fn used(&self, id: ResourceId) -> HostrixResult<DatabaseUse>;
}
