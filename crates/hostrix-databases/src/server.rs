//! The databases of this server: each in its container, its data in a
//! folder of HOSTRIX.
//!
//! - **As who runs HOSTRIX, never as root**: the container has the user of
//!   the folder, no capability, and its limits. HOSTRIX reads its files
//!   without any privilege.
//! - **On the loopback only**: what reaches it from the applications is the
//!   internal network, which gives it to those it was given to.
//! - **Apart from the applications**: its containers are on a network of
//!   their own, where they do not reach each other.
//! - **Made once**: an engine stopped in the middle of its very first start
//!   begins it again; after that its files are never made again.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_container::{ContainerEngine, ContainerSpec, Ran};
use hostrix_contracts::cloud::{
    Capacity, CopyFile, DatabaseArrived, DatabaseBackups, DatabaseHost, DatabasePlan,
    DatabaseSource, DatabaseState, DatabaseStatus, DatabaseUse, Engine, ResourceId, ResourceKind,
};
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::archive::{self, Archive, Base};
use crate::catalog;
use crate::engines::{self, ARCHIVE, CONF, DATA, Launch, Order};
use crate::import::{self, Origin};
use crate::standby::{Follows, Relay};

/// The network of the databases: they do not reach each other there.
pub const NETWORK: &str = "hostrix-databases";
/// The label naming the database of a container.
pub const LABEL: &str = "dev.hostrix.database";
/// The most processes of one.
const PIDS: u32 = 1024;
/// How long an engine has to answer.
const ANSWER: Duration = Duration::from_secs(5);
/// The file of a copy that says what it is.
const COPIED: &str = "about.json";
/// The folder of what is taken out of a database, in its archive.
const EXPORT: &str = "export";
/// How long it is kept.
const EXPORT_KEPT: Duration = Duration::from_secs(24 * 3600);
/// How old the newest base of a database gets.
const BASE_HOURS: i64 = 24;
/// Valkey and Redis read all they were asked since their last base when
/// they start: beyond this, and four times the base, another one is made.
const MUCH: u64 = 256 << 20;
/// How long one that goes back to an instant has to stop.
pub(crate) const GRACE_SECS: u32 = 60;

/// What this server gives to its databases.
#[derive(Debug, Clone)]
pub struct ServerSettings {
    /// Where they are, one folder each.
    pub folder: PathBuf,
    /// What it gives them, all together.
    pub offers: Capacity,
    /// The ports of the loopback they listen on.
    pub ports: RangeInclusive<u16>,
    /// What the names of their containers end with: that of the server,
    /// when several share a Docker; else nothing.
    pub suffix: String,
}

/// What is kept of a database beside its data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct About {
    pub(crate) name: String,
    pub(crate) engine: Engine,
    pub(crate) version: String,
    pub(crate) capacity: Capacity,
    pub(crate) port: u16,
    /// Whether it answered once: its files are whole.
    #[serde(default)]
    pub(crate) made: bool,
    /// The line of its archive it writes.
    pub(crate) line: u32,
    /// The line it begins, while it goes back to an instant: what it was is
    /// in `before`.
    #[serde(default)]
    pub(crate) restoring: Option<u32>,
    /// What it follows; none: it is the one written to.
    #[serde(default)]
    pub(crate) follows: Option<Follows>,
    /// The last time it took what another one holds; loading, it is not whole
    /// yet.
    #[serde(default)]
    pub(crate) import: Option<Import>,
}

/// Which time a database takes what another one holds, and how far it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Import {
    nth: u64,
    whole: bool,
}

/// The databases of this server.
#[derive(Debug)]
pub struct Server {
    settings: ServerSettings,
    pub(crate) engine: Arc<dyn ContainerEngine>,
    /// Held while a port is chosen.
    choosing: Mutex<()>,
    /// Held while the archive of a database is written.
    pub(crate) archiving: Mutex<()>,
    /// What brings those that follow to the ones they follow.
    pub(crate) relays: std::sync::Mutex<BTreeMap<ResourceId, Relay>>,
    /// Those that take now what another one holds.
    importing: std::sync::Mutex<BTreeSet<ResourceId>>,
}

/// One that takes what another one holds, until it is dropped.
struct Importing<'a>(&'a Server, ResourceId);

impl Drop for Importing<'_> {
    fn drop(&mut self) {
        crate::lock(&self.0.importing).remove(&self.1);
        // The address of the other one goes with it.
        let dir = self.0.folder(self.1);
        let _ = std::fs::remove_file(dir.join("conf").join(import::FILE));
        let _ = std::fs::remove_dir_all(dir.join("archive").join(import::FOLDER));
    }
}

/// Writes a file whole, readable by its owner alone.
pub(crate) fn write(path: &Path, content: &[u8]) -> HostrixResult<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let partial = path.with_extension("partial");
    let _ = std::fs::remove_file(&partial);
    let mut options = std::fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(content)?;
    file.sync_all()?;
    Ok(std::fs::rename(partial, path)?)
}

/// The bytes a folder takes on the disk.
fn weight(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let of = |entry: std::fs::DirEntry| match entry.metadata() {
        Ok(it) if it.is_dir() => weight(&entry.path()),
        Ok(it) => it.blocks() * 512,
        Err(_) => 0,
    };
    entries.map(of).sum()
}

/// Empties a folder: nothing of it is a link that is followed.
pub(crate) fn empty(dir: &Path) -> HostrixResult<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(std::fs::create_dir_all(dir)?)
}

/// What a copy is of.
#[derive(Serialize, Deserialize)]
struct Copied {
    engine: Engine,
    name: String,
    archive: Archive,
}

/// Unpacks a base of PostgreSQL in `into`, ready to read the logs after
/// it.
async fn unpack(base: PathBuf, into: PathBuf) -> HostrixResult<()> {
    let unpacked = tokio::task::spawn_blocking(move || {
        use std::os::unix::fs::PermissionsExt as _;
        for (file, into) in [
            ("base.tar.gz", into.clone()),
            ("pg_wal.tar.gz", into.join("pg_wal")),
        ] {
            std::fs::create_dir_all(&into)?;
            let file = std::fs::File::open(base.join(file))?;
            let mut files = tar::Archive::new(flate2::read::GzDecoder::new(file));
            files.set_preserve_permissions(true);
            files.unpack(into)?;
        }
        std::fs::set_permissions(&into, std::fs::Permissions::from_mode(0o700))?;
        std::fs::File::create(into.join("recovery.signal")).map(drop)
    });
    let unpacked = unpacked.await;
    Ok(unpacked.map_err(|e| HostrixError::other(e.to_string()))??)
}

impl Server {
    /// The databases kept in the folder of `settings`, run by `engine`.
    pub fn new(settings: ServerSettings, engine: Arc<dyn ContainerEngine>) -> HostrixResult<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(&settings.folder)?;
        let closed = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&settings.folder, closed)?;
        Ok(Self {
            settings,
            engine,
            choosing: Mutex::default(),
            archiving: Mutex::default(),
            importing: std::sync::Mutex::default(),
            relays: std::sync::Mutex::default(),
        })
    }

    pub(crate) fn container(&self, id: ResourceId) -> String {
        format!(
            "hostrix-db-{}{}",
            id.as_uuid().simple(),
            self.settings.suffix
        )
    }

    pub(crate) fn folder(&self, id: ResourceId) -> PathBuf {
        self.settings.folder.join(id.to_string())
    }

    fn about(&self, id: ResourceId) -> HostrixResult<Option<About>> {
        match std::fs::read(self.folder(id).join("about.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| HostrixError::other(format!("what is kept of {id}: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn known(&self, id: ResourceId) -> HostrixResult<About> {
        self.about(id)?
            .ok_or_else(|| HostrixError::not_found("database here", id))
    }

    pub(crate) fn keep(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
        let text = serde_json::to_vec_pretty(about)
            .map_err(|e| HostrixError::other(format!("writing what is kept of {id}: {e}")))?;
        write(&self.folder(id).join("about.json"), &text)
    }

    /// Those that have a folder here.
    fn all(&self) -> HostrixResult<Vec<(ResourceId, About)>> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir(&self.settings.folder)? {
            let name = entry?.file_name();
            let id = name.to_str().and_then(|n| n.parse::<ResourceId>().ok());
            let Some(id) = id.filter(|id| id.kind() == ResourceKind::Database) else {
                continue;
            };
            if let Some(about) = self.about(id)? {
                all.push((id, about));
            }
        }
        all.sort_by_key(|(id, _)| *id);
        Ok(all)
    }

    /// The names of those that are here.
    pub(crate) fn names(&self) -> HostrixResult<Vec<(ResourceId, String)>> {
        let all = self.all()?.into_iter();
        Ok(all.map(|(id, about)| (id, about.name)).collect())
    }

    /// One whose folder came from another server; its name.
    pub(crate) fn arrived(&self, id: ResourceId) -> HostrixResult<String> {
        let about = self.known(id)?;
        self.link(id, &about)?;
        Ok(about.name)
    }

    /// Runs an order beside the engine.
    async fn run(&self, id: ResourceId, order: &Order) -> HostrixResult<Ran> {
        let name = self.container(id);
        self.engine
            .run_in(&name, &order.command, order.input.as_bytes())
            .await
    }

    /// The same, an error when it did not end well.
    pub(crate) async fn done(&self, id: ResourceId, order: &Order) -> HostrixResult<String> {
        let ran = self.run(id, order).await?;
        let out = String::from_utf8_lossy(&ran.out).into_owned();
        // The programs of Valkey and of Redis say errors as answers.
        if ran.code == 0 && !out.starts_with("ERR") && !out.starts_with("NOAUTH") {
            return Ok(out);
        }
        let said = if ran.err.trim().is_empty() {
            &out
        } else {
            &ran.err
        };
        Err(HostrixError::Unavailable(format!(
            "it refused: {}",
            said.trim()
        )))
    }

    pub(crate) async fn answers(&self, id: ResourceId, about: &About) -> bool {
        let (order, says) = engines::ready(about.engine, about.port);
        let asked = tokio::time::timeout(ANSWER, self.run(id, &order)).await;
        let Ok(Ok(ran)) = asked else { return false };
        ran.code == 0 && String::from_utf8_lossy(&ran.out).contains(says)
    }

    pub(crate) async fn state(
        &self,
        id: ResourceId,
        about: &mut About,
    ) -> HostrixResult<DatabaseState> {
        if about.restoring.is_some() || self.cut(id, about) {
            return Ok(DatabaseState::Stopped);
        }
        let info = match self.engine.inspect(&self.container(id)).await {
            Ok(info) => info,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(DatabaseState::Stopped),
            Err(e) => return Err(e),
        };
        if info.running {
            if !self.answers(id, about).await {
                return Ok(DatabaseState::Starting);
            }
            if !about.made {
                about.made = true;
                self.keep(id, about)?;
            }
            return Ok(DatabaseState::Ready);
        }
        match info.exit_code {
            Some(0) | None => Ok(DatabaseState::Stopped),
            Some(code) => {
                let said = self.engine.said(&info.id, 5).await.unwrap_or_default();
                let said = said.trim().lines().last().unwrap_or_default().trim();
                Ok(DatabaseState::Crashed(format!("code {code}: {said}")))
            }
        }
    }

    /// Whether what it was taking from another one was cut in the middle.
    fn cut(&self, id: ResourceId, about: &About) -> bool {
        about.import.is_some_and(|import| !import.whole)
            && !crate::lock(&self.importing).contains(&id)
    }

    /// Says how far one is with what it takes from another.
    fn imports(&self, id: ResourceId, import: Option<Import>) -> HostrixResult<()> {
        let mut about = self.known(id)?;
        about.import = import;
        self.keep(id, &about)
    }

    /// Takes away what did not arrive whole.
    async fn clear(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
        if let Some(order) = import::clear(about.engine, &about.name) {
            self.done(id, &order).await?;
        }
        self.imports(id, None)
    }

    /// What one holds, and the extensions left out of it.
    async fn arrived_with(
        &self,
        id: ResourceId,
        about: &About,
        left_out: Vec<String>,
    ) -> HostrixResult<DatabaseArrived> {
        let said = self
            .done(id, &import::count(about.engine, &about.name))
            .await?;
        let (tables, _) = import::read_count(&said)?;
        Ok(DatabaseArrived { tables, left_out })
    }

    /// Brings here what the one at `origin` holds.
    async fn bring(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        origin: &Origin,
    ) -> HostrixResult<DatabaseArrived> {
        let (id, engine) = (plan.id, plan.engine);
        let about = self.known(id)?;
        let said = self.done(id, &import::count(engine, &plan.name)).await?;
        let (_, all) = import::read_count(&said)?;
        if all > 0 {
            return Err(HostrixError::Conflict(format!(
                "`{}` is not empty: what is elsewhere is brought in a new database",
                plan.name
            )));
        }
        let dir = self.folder(id);
        write(
            &dir.join("conf").join(import::FILE),
            origin.file(engine)?.as_bytes(),
        )?;
        empty(&dir.join("archive").join(import::FOLDER))?;
        let seen = import::Seen::read(&self.done(id, &origin.look(engine)).await?)?;
        let series = catalog::numbers(&about.version).first().copied();
        if series.is_some_and(|series| seen.series > series) {
            return Err(HostrixError::Conflict(format!(
                "the other one is a {} {}, later than this one: give this one that version first",
                engine.title(),
                seen.series
            )));
        }
        let mib = seen.bytes >> 20;
        if mib > about.capacity.disk_mib {
            return Err(HostrixError::Conflict(format!(
                "the other one takes {mib} MiB, and this one is given {}: give it more first",
                about.capacity.disk_mib
            )));
        }
        let mut with = seen.extensions;
        let mut left_out = Vec::new();
        if !with.is_empty() {
            let here = self.done(id, &import::available()).await?;
            let here: BTreeSet<&str> = here.lines().collect();
            with.retain(|(_, name)| {
                let known = here.contains(name.as_str());
                if !known {
                    left_out.push(name.clone());
                }
                known
            });
        }
        self.done(id, &origin.fetch(engine)).await?;
        self.imports(id, Some(Import { nth, whole: false }))?;
        if let Err(error) = self
            .done(id, &import::load(engine, &plan.name, &with))
            .await
        {
            self.clear(id, &about).await?;
            let left = match left_out.is_empty() {
                true => String::new(),
                false => format!(" (not here: {})", left_out.join(", ")),
            };
            return Err(HostrixError::Unavailable(format!("{error}{left}")));
        }
        self.imports(id, Some(Import { nth, whole: true }))?;
        self.arrived_with(id, &about, left_out).await
    }

    /// Brings here what `from`, of this server, holds.
    async fn duplicate(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: ResourceId,
    ) -> HostrixResult<DatabaseArrived> {
        let (id, engine) = (plan.id, plan.engine);
        let (about, source) = (self.known(id)?, self.known(from)?);
        let said = self.done(id, &import::count(engine, &plan.name)).await?;
        if import::read_count(&said)?.1 > 0 {
            return Err(HostrixError::invalid(format!(
                "`{}` is not empty: a copy is made in a new database",
                plan.name
            )));
        }
        let mut with = Vec::new();
        if engine == Engine::Postgresql {
            let said = self.done(from, &import::extensions(&source.name)).await?;
            let all = said.lines().filter_map(|line| line.split_once('/'));
            with = all.map(|(at, name)| (at.into(), name.into())).collect();
        }
        // Written beside the data of the other, whose container sees no more
        // than its own folder, then given to this one.
        let beside = format!("copy-{id}");
        let written = self.folder(from).join("archive").join(&beside);
        empty(&written)?;
        let file = format!("{ARCHIVE}/{beside}/all");
        let fetch = import::fetch_here(engine, &source.name, source.port, &file);
        let mine = self.folder(id).join("archive").join(import::FOLDER);
        let moved = match self.done(from, &fetch).await {
            Ok(_) => empty(&mine)
                .and_then(|()| Ok(std::fs::rename(written.join("all"), mine.join("all"))?)),
            Err(error) => Err(error),
        };
        std::fs::remove_dir_all(&written)?;
        moved?;
        self.imports(id, Some(Import { nth, whole: false }))?;
        let load = import::load(engine, &plan.name, &with);
        if let Err(error) = self.done(id, &load).await {
            self.clear(id, &about).await?;
            return Err(HostrixError::Unavailable(error.to_string()));
        }
        self.imports(id, Some(Import { nth, whole: true }))?;
        self.arrived_with(id, &about, Vec::new()).await
    }

    /// A port no other database has.
    fn free_port(&self, all: &[(ResourceId, About)]) -> HostrixResult<u16> {
        let taken = |port: &u16| all.iter().any(|(_, about)| about.port == *port);
        let free = |port: &u16| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok();
        let mut ports = self.settings.ports.clone();
        ports
            .find(|port| !taken(port) && free(port))
            .ok_or_else(|| {
                HostrixError::LimitExceeded(format!(
                    "every port from {} to {} is taken",
                    self.settings.ports.start(),
                    self.settings.ports.end()
                ))
            })
    }

    /// The user and the group the folders are of.
    fn user(&self) -> HostrixResult<String> {
        use std::os::unix::fs::MetadataExt as _;
        let of = std::fs::metadata(&self.settings.folder)?;
        Ok(format!("{}:{}", of.uid(), of.gid()))
    }

    /// Writes what the engine is told, in [`CONF`].
    pub(crate) fn tell(&self, dir: &Path, files: &BTreeMap<String, String>) -> HostrixResult<()> {
        let conf = dir.join("conf");
        std::fs::create_dir_all(conf.join("init"))?;
        for (name, content) in files {
            write(&conf.join(name), content.as_bytes())?;
        }
        Ok(())
    }

    /// Starts an engine in its container; `open`: reached from the server.
    pub(crate) async fn begin(
        &self,
        plan: &DatabasePlan,
        about: &About,
        launch: Launch,
        open: bool,
    ) -> HostrixResult<()> {
        let dir = self.folder(plan.id);
        let image = catalog::image(plan.engine, &plan.version)?;
        if !self.engine.has_image(&image).await? {
            tracing::info!(%image, "fetched");
            self.engine.pull(&image).await?;
        }
        let name = self.container(plan.id);
        self.engine.remove(&name).await?;
        self.tell(&dir, &launch.files)?;
        self.engine.ensure_network(NETWORK, true).await?;
        let here = |part: &str| dir.join(part).display().to_string();
        let mut volumes = vec![
            (here("data"), DATA.to_owned()),
            (here("conf"), format!("{CONF}:ro")),
            (here("archive"), ARCHIVE.to_owned()),
        ];
        if let Some(init) = launch.init {
            volumes.push((here("conf/init"), format!("{init}:ro")));
        }
        let limit = |much: u64| u32::try_from(much).ok().filter(|much| *much > 0);
        let spec = ContainerSpec {
            inside: None,
            group: None,
            name,
            image,
            command: Some(launch.command),
            env: launch.env,
            port: open.then_some(about.port),
            labels: BTreeMap::from([(LABEL.to_owned(), plan.id.to_string())]),
            network: Some(NETWORK.to_owned()),
            restart_on_failure: false,
            user: Some(self.user()?),
            memory_mib: limit(plan.capacity.memory_mib),
            cpu_millis: limit(plan.capacity.cpu_millis),
            pids: Some(PIDS),
            volumes,
            hardened: true,
            extra_hosts: Vec::new(),
        };
        let id = self.engine.create(&spec).await?;
        self.engine.start(&id).await
    }

    /// The archive of a database, in its folder.
    pub(crate) fn archive(&self, id: ResourceId) -> HostrixResult<(PathBuf, Archive)> {
        let dir = self.folder(id).join("archive");
        let archive = Archive::read(&dir)?;
        Ok((dir, archive))
    }

    /// Keeps the logs an engine wrote: those still written are kept too, as
    /// they are the same files. PostgreSQL does it itself.
    pub(crate) fn link(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
        let from = match about.engine {
            Engine::Postgresql => return Ok(()),
            Engine::Mariadb | Engine::Mysql => "data/db",
            Engine::Valkey | Engine::Redis => "data/appendonlydir",
        };
        let dir = self.folder(id);
        let to = dir.join(format!("archive/{}/logs", about.line));
        archive::keep(about.engine, &dir.join(from), &to)
    }

    /// Makes a whole copy of a database, and writes it down.
    async fn base(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
        let name = archive::named(Utc::now());
        let here = format!("{}/bases/{name}", about.line);
        let dir = self.folder(id).join("archive").join(&here);
        empty(&dir)?;
        let made = self.copied(id, about, &dir, &here).await;
        let kept = match made {
            Ok((first, position)) => {
                let base = Base {
                    at: Utc::now(),
                    name,
                    version: about.version.clone(),
                    first,
                    position,
                    bytes: weight(&dir),
                };
                self.note(id, about.line, base).await
            }
            Err(error) => Err(error),
        };
        if kept.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        kept
    }

    /// Writes down a base of the line it is still on.
    async fn note(&self, id: ResourceId, line: u32, base: Base) -> HostrixResult<()> {
        let _archiving = self.archiving.lock().await;
        let now = self.known(id)?;
        if now.line != line || now.restoring.is_some() {
            return Err(HostrixError::Conflict("it went back meanwhile".into()));
        }
        let (dir, mut archive) = self.archive(id)?;
        archive.line(line).bases.push(base);
        write(&dir.join("about.json"), &archive.text()?)
    }

    /// Has a database copied in `dir`, which its engine knows as `here` in
    /// [`ARCHIVE`]: the first log to read after it, and from where.
    async fn copied(
        &self,
        id: ResourceId,
        about: &About,
        dir: &Path,
        here: &str,
    ) -> HostrixResult<(u64, u64)> {
        let (engine, port) = (about.engine, about.port);
        let order = engines::base(engine, &about.name, port, &format!("{ARCHIVE}/{here}"));
        let said = self.done(id, &order).await?;
        match engine {
            Engine::Postgresql => {
                let first = said.lines().next().unwrap_or_default().trim();
                let first = archive::number(engine, first);
                let first = first.ok_or_else(|| {
                    HostrixError::other(format!("where its logs go on is not said: {said}"))
                })?;
                Ok((first, 0))
            }
            Engine::Mariadb | Engine::Mysql => archive::dumped_at(&dir.join("dump.gz")),
            Engine::Valkey | Engine::Redis => {
                let info = engines::ask_use(engine, port);
                loop {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if !engines::rewriting(&self.done(id, &info).await?)? {
                        break;
                    }
                }
                self.link(id, about)?;
                let from = self.folder(id).join("data/appendonlydir");
                let manifest = std::fs::read_to_string(from.join("appendonly.aof.manifest"))?;
                let (base, first) = archive::listed(&manifest)
                    .ok_or_else(|| HostrixError::other("what it wrote is not listed"))?;
                // Not the same file: what damages one leaves the other.
                std::fs::copy(from.join(base), dir.join("base"))?;
                Ok((first, 0))
            }
        }
    }

    /// Whether a database is due for another base.
    fn due(&self, id: ResourceId, about: &About, archive: &Archive) -> bool {
        let Some(newest) = archive.newest(about.line) else {
            return true;
        };
        if Utc::now() - newest.at >= chrono::Duration::hours(BASE_HOURS) {
            return true;
        }
        if !matches!(about.engine, Engine::Valkey | Engine::Redis) {
            return false;
        }
        let logs = self.folder(id).join("data/appendonlydir");
        let logs = archive::logs(about.engine, &logs, newest.first).unwrap_or_default();
        let size = |log: &PathBuf| std::fs::metadata(log).map_or(0, |it| it.len());
        let much: u64 = logs.iter().map(|(_, log)| size(log)).sum();
        much > MUCH + 4 * newest.bytes
    }

    /// Forgets what is older than `days`.
    async fn forget(&self, id: ResourceId, engine: Engine, days: u32) -> HostrixResult<()> {
        let _archiving = self.archiving.lock().await;
        if self.known(id)?.restoring.is_some() {
            return Ok(());
        }
        let (dir, mut archive) = self.archive(id)?;
        let gone = archive.forget(archive::oldest(Utc::now(), days));
        if !gone.is_empty() {
            // Forgotten first: what is listed is always there.
            write(&dir.join("about.json"), &archive.text()?)?;
        }
        for folder in gone {
            std::fs::remove_dir_all(dir.join(folder))?;
        }
        for line in &archive.lines {
            let Some(first) = line.bases.iter().map(|base| base.first).min() else {
                continue;
            };
            let logs = dir.join(format!("{}/logs", line.number));
            for (number, log) in archive::logs(engine, &logs, 0)? {
                if number < first {
                    std::fs::remove_file(log)?;
                }
            }
        }
        Ok(())
    }

    /// Puts back what one was before it began to go back to an instant.
    fn undo(&self, id: ResourceId, about: &mut About) -> HostrixResult<()> {
        let Some(next) = about.restoring else {
            return Ok(());
        };
        let dir = self.folder(id);
        if dir.join("before").exists() {
            empty(&dir.join("data"))?;
            std::fs::remove_dir(dir.join("data"))?;
            std::fs::rename(dir.join("before"), dir.join("data"))?;
        }
        let (kept, mut archive) = self.archive(id)?;
        archive.lines.retain(|line| line.number != next);
        archive.line(about.line).until = None;
        write(&kept.join("about.json"), &archive.text()?)?;
        let _ = std::fs::remove_dir_all(kept.join(next.to_string()));
        about.restoring = None;
        self.keep(id, about)
    }

    /// Waits for an engine that reads what it is put back from, however
    /// long that takes.
    pub(crate) async fn awaited(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
        let name = self.container(id);
        loop {
            let info = self.engine.inspect(&name).await?;
            if !info.running {
                let said = self.engine.said(&name, 6).await.unwrap_or_default();
                return Err(HostrixError::Unavailable(format!(
                    "it ended: {}",
                    said.trim()
                )));
            }
            if self.answers(id, about).await {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Makes the data of a database again, as `line` of its archive has it
    /// from `base` to `to`. It is left running, or not.
    async fn rebuild(
        &self,
        plan: &DatabasePlan,
        about: &About,
        (line, base): (u32, &Base),
        to: Option<DateTime<Utc>>,
    ) -> HostrixResult<()> {
        let (id, engine) = (plan.id, plan.engine);
        let series = |version| catalog::series_of(engine, version).map(|series| series.name);
        let dir = self.folder(id);
        if engine == Engine::Postgresql && series(&base.version) != series(&plan.version) {
            // Its files are read by its series only: put back there, then
            // written for the other to read.
            let mut old = plan.clone();
            old.version.clone_from(&base.version);
            Box::pin(self.rebuild(&old, about, (line, base), to)).await?;
            return self.cross(plan, about).await;
        }
        let kept = dir.join(format!("archive/{line}/logs"));
        let logs = archive::logs(engine, &kept, base.first)?;
        let root = self.root(&dir)?;
        let next = about.restoring.unwrap_or(about.line);
        let copy = dir.join(format!("archive/{line}/bases/{}", base.name));
        let mut launch = engines::launch(plan, about.port, &root, next);
        match engine {
            Engine::Postgresql => {
                let whole = archive::whole(engine, base.first, &logs);
                unpack(copy.clone(), dir.join("data/pg")).await?;
                engines::restoring(engine, &mut launch, line, to);
                self.begin(plan, about, launch, false).await?;
                let done = self.awaited(id, about).await;
                let short = |e: &HostrixError| {
                    let short = "recovery ended before configured recovery target";
                    e.to_string().contains(short)
                };
                match done {
                    // Nothing was written since: all of it is what it was.
                    Err(error) if to.is_some() && short(&error) => {
                        whole?;
                        empty(&dir.join("data"))?;
                        unpack(copy, dir.join("data/pg")).await?;
                        let mut launch = engines::launch(plan, about.port, &root, next);
                        engines::restoring(engine, &mut launch, line, None);
                        self.begin(plan, about, launch, false).await?;
                        self.awaited(id, about).await
                    }
                    Ok(()) if to.is_none() => whole,
                    done => done,
                }
            }
            Engine::Mariadb | Engine::Mysql => {
                archive::whole(engine, base.first, &logs)?;
                engines::restoring(engine, &mut launch, line, to);
                self.begin(plan, about, launch, false).await?;
                self.awaited(id, about).await?;
                let dump = format!("{ARCHIVE}/{line}/bases/{}/dump.gz", base.name);
                self.done(id, &engines::load(engine, &dump)).await?;
                self.replay(id, about, base, logs, to).await
            }
            Engine::Valkey | Engine::Redis => {
                archive::whole(engine, base.first, &logs)?;
                let into = dir.join("data/appendonlydir");
                std::fs::create_dir_all(&into)?;
                std::fs::copy(copy.join("base"), into.join("appendonly.aof.1.base.rdb"))?;
                let mut manifest = "file appendonly.aof.1.base.rdb seq 1 type b\n".to_owned();
                for (number, log) in logs {
                    let name = format!("appendonly.aof.{number}.incr.aof");
                    let until = to.unwrap_or(DateTime::<Utc>::MAX_UTC);
                    let more = archive::cut_commands(&log, &into.join(&name), until)?;
                    manifest.push_str(&format!("file {name} seq {number} type i\n"));
                    if more {
                        break;
                    }
                }
                write(&into.join("appendonly.aof.manifest"), manifest.as_bytes())?;
                self.begin(plan, about, launch, false).await?;
                self.awaited(id, about).await
            }
        }
    }

    /// Has all that a PostgreSQL of another series, which runs, holds read
    /// by the one of `plan`, in its place.
    async fn cross(&self, plan: &DatabasePlan, about: &About) -> HostrixResult<()> {
        let id = plan.id;
        let next = about.restoring.unwrap_or(about.line);
        let dir = self.folder(id);
        let logs = dir.join(format!("archive/{next}/logs"));
        let file = format!("{ARCHIVE}/{next}/all.gz");
        self.done(id, &engines::dump(&plan.name, &file)).await?;
        DatabaseHost::stop(self, id, GRACE_SECS).await?;
        // Its logs are not those of the other.
        empty(&logs)?;
        empty(&dir.join("data"))?;
        let launch = engines::launch(plan, about.port, &self.root(&dir)?, next);
        self.begin(plan, about, launch, false).await?;
        self.awaited(id, about).await?;
        self.done(id, &engines::load_dump(&plan.name, &file))
            .await?;
        Ok(std::fs::remove_file(
            dir.join(format!("archive/{next}/all.gz")),
        )?)
    }

    /// Starts one on the data it has, seen by nobody, until it answers;
    /// then stops it.
    async fn tried(&self, plan: &DatabasePlan, about: &About) -> HostrixResult<()> {
        let root = self.root(&self.folder(plan.id))?;
        let launch = engines::launch(plan, about.port, &root, about.line);
        self.begin(plan, about, launch, false).await?;
        self.awaited(plan.id, about).await?;
        DatabaseHost::stop(self, plan.id, GRACE_SECS).await
    }

    /// Has MariaDB or MySQL, which has a base, read the logs after it.
    async fn replay(
        &self,
        id: ResourceId,
        about: &About,
        base: &Base,
        logs: Vec<(u64, PathBuf)>,
        to: Option<DateTime<Utc>>,
    ) -> HostrixResult<()> {
        let dir = self.folder(id);
        let mysql = about.engine == Engine::Mysql;
        // Copies: what is kept stays as it was written.
        let (into, prefix) = match mysql {
            true => (dir.join("data/db"), "relay"),
            false => (dir.join("data/replay"), "binlog"),
        };
        std::fs::create_dir_all(&into)?;
        let mut names = Vec::new();
        let mut last = None;
        for (number, log) in logs {
            let name = format!("{prefix}.{number:06}");
            let until = to.unwrap_or(DateTime::<Utc>::MAX_UTC);
            let to = into.join(&name);
            let cut = tokio::task::spawn_blocking(move || archive::cut_binlog(&log, &to, until));
            let cut = cut
                .await
                .map_err(|e| HostrixError::other(e.to_string()))??;
            names.push(name);
            let begins = if number == base.first {
                base.position
            } else {
                0
            };
            if let Some(ends) = cut.ends.filter(|ends| *ends > begins) {
                last = Some((number, ends));
            }
            if cut.more {
                break;
            }
        }
        if let Some(last) = last {
            if mysql {
                let index: String = names.iter().map(|name| format!("./{name}\n")).collect();
                write(&into.join("relay.index"), index.as_bytes())?;
                self.done(id, &engines::relay(base.first, base.position))
                    .await?;
                loop {
                    let said = self.done(id, &engines::relayed()).await?;
                    if engines::read_relayed(&said)? >= last {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                self.done(id, &engines::relay_done()).await?;
            } else {
                let names: Vec<String> = names
                    .iter()
                    .map(|name| format!("{DATA}/replay/{name}"))
                    .collect();
                self.done(id, &engines::replay(&names, base.position))
                    .await?;
            }
        }
        for name in names {
            let _ = std::fs::remove_file(into.join(name));
        }
        if !mysql {
            std::fs::remove_dir_all(into)?;
        }
        Ok(())
    }

    /// Makes one what `line` has from `base` to `to`, on a line of its own
    /// from there on.
    async fn go_back(
        &self,
        plan: &DatabasePlan,
        mut about: About,
        chosen: (u32, &Base),
        to: Option<DateTime<Utc>>,
    ) -> HostrixResult<()> {
        let id = plan.id;
        // It writes the last of its logs as it stops.
        DatabaseHost::stop(self, id, GRACE_SECS).await?;
        self.link(id, &about)?;
        let stopped = Utc::now();
        let (kept, archive) = self.archive(id)?;
        let next = archive.last_number().max(about.line) + 1;
        let dir = self.folder(id);
        empty(&kept.join(next.to_string()))?;
        std::fs::create_dir_all(kept.join(format!("{next}/logs")))?;
        {
            // From now on nobody writes its archive.
            let _archiving = self.archiving.lock().await;
            about.restoring = Some(next);
            self.keep(id, &about)?;
        }
        std::fs::rename(dir.join("data"), dir.join("before"))?;
        std::fs::create_dir_all(dir.join("data"))?;
        let mut done = self.rebuild(plan, &about, chosen, to).await;
        if done.is_ok() {
            // It has the password of then.
            let password = engines::give_password(plan, about.port);
            done = self.done(id, &password).await.map(drop);
        }
        let ended = DatabaseHost::stop(self, id, GRACE_SECS).await;
        if let Err(error) = done.and(ended) {
            self.engine.remove(&self.container(id)).await?;
            self.undo(id, &mut about)?;
            return Err(error);
        }
        let (kept, mut archive) = self.archive(id)?;
        archive.line(about.line).until = Some(stopped);
        archive.line(next);
        write(&kept.join("about.json"), &archive.text()?)?;
        (about.line, about.restoring, about.made) = (next, None, true);
        about.version.clone_from(&plan.version);
        self.keep(id, &about)?;
        Ok(std::fs::remove_dir_all(dir.join("before"))?)
    }

    /// The password of who administers a database, made once.
    /// What was taken out of a database.
    fn export_file(&self, id: ResourceId) -> PathBuf {
        self.folder(id).join("archive").join(EXPORT).join("all")
    }

    pub(crate) fn root(&self, dir: &Path) -> HostrixResult<String> {
        let file = dir.join("conf/root");
        match std::fs::read_to_string(&file) {
            Ok(root) if !root.is_empty() => Ok(root),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => {
                let root = engines::password()?;
                std::fs::create_dir_all(dir.join("conf"))?;
                write(&file, root.as_bytes())?;
                Ok(root)
            }
        }
    }
}

#[async_trait]
impl DatabaseHost for Server {
    fn about(&self) -> String {
        "containers on this server".into()
    }

    async fn offers(&self) -> HostrixResult<Capacity> {
        self.engine.info().await?;
        Ok(self.settings.offers)
    }

    async fn bridge(&self) -> HostrixResult<Option<std::net::IpAddr>> {
        self.engine.bridge().await
    }

    async fn databases(&self) -> HostrixResult<Vec<DatabaseStatus>> {
        let of = async |(id, mut about): (ResourceId, About)| {
            Ok(DatabaseStatus {
                id,
                state: self.state(id, &mut about).await?,
                follows: self.how_follows(id, &mut about).await?,
                version: about.version,
                capacity: about.capacity,
                port: about.port,
            })
        };
        let all = self.all()?.into_iter().map(of);
        futures_util::future::try_join_all(all).await
    }

    async fn prepare(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let _choosing = self.choosing.lock().await;
        if self.about(plan.id)?.is_some() {
            return Ok(());
        }
        catalog::image(plan.engine, &plan.version)?;
        let dir = self.folder(plan.id);
        for part in ["data", "conf", "archive/1/logs"] {
            std::fs::create_dir_all(dir.join(part))?;
        }
        let about = About {
            name: plan.name.clone(),
            engine: plan.engine,
            version: plan.version.clone(),
            capacity: plan.capacity,
            port: self.free_port(&self.all()?)?,
            made: false,
            line: 1,
            restoring: None,
            follows: None,
            import: None,
        };
        self.keep(plan.id, &about)
    }

    async fn start(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let mut about = self.known(plan.id)?;
        if about.follows.is_some() {
            return Err(HostrixError::Conflict("it follows another one".into()));
        }
        let dir = self.folder(plan.id);
        self.engine.remove(&self.container(plan.id)).await?;
        self.undo(plan.id, &mut about)?;
        if !about.made {
            // Its first start was stopped in the middle.
            empty(&dir.join("data"))?;
        }
        about.version.clone_from(&plan.version);
        about.capacity = plan.capacity;
        self.keep(plan.id, &about)?;
        let launch = engines::launch(plan, about.port, &self.root(&dir)?, about.line);
        self.begin(plan, &about, launch, true).await?;
        if self.cut(plan.id, &about) {
            // What was loading ended with its container.
            self.awaited(plan.id, &about).await?;
            self.clear(plan.id, &about).await?;
            drop(Importing(self, plan.id));
        }
        Ok(())
    }

    async fn stop(&self, id: ResourceId, grace_secs: u32) -> HostrixResult<()> {
        let name = self.container(id);
        match self.engine.stop(&name, grace_secs).await {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            // What is left of it would say that it crashed.
            _ => self.engine.remove(&name).await.map(drop),
        }
    }

    async fn give_password(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let about = self.known(plan.id)?;
        let dir = self.folder(plan.id);
        let order = engines::give_password(plan, about.port);
        let refused = self.done(plan.id, &order).await.err();
        // The files say it from now on; one that had it already, as it was
        // stopped in between, answers with them.
        let launch = engines::launch(plan, about.port, &self.root(&dir)?, about.line);
        self.tell(&dir, &launch.files)?;
        match refused {
            Some(error) if !self.answers(plan.id, &about).await => Err(error),
            _ => Ok(()),
        }
    }

    async fn back_up(&self, id: ResourceId, days: u32, now: bool) -> HostrixResult<()> {
        let about = self.known(id)?;
        if !about.made || about.restoring.is_some() {
            return Err(HostrixError::Conflict("it does not answer yet".into()));
        }
        self.link(id, &about)?;
        let old = std::fs::metadata(self.export_file(id))
            .and_then(|it| it.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= EXPORT_KEPT));
        if old {
            self.unexport(id).await?;
        }
        let (_, archive) = self.archive(id)?;
        if now || self.due(id, &about, &archive) {
            self.base(id, &about).await?;
        }
        self.forget(id, about.engine, days).await
    }

    async fn backups(&self, id: ResourceId) -> HostrixResult<DatabaseBackups> {
        self.known(id)?;
        let (dir, archive) = self.archive(id)?;
        let bytes = tokio::task::spawn_blocking(move || weight(&dir)).await;
        Ok(DatabaseBackups {
            bytes: bytes.map_err(|e| HostrixError::other(e.to_string()))?,
            ..archive.told()
        })
    }

    async fn restore(&self, plan: &DatabasePlan, to: Option<DateTime<Utc>>) -> HostrixResult<()> {
        let mut about = self.known(plan.id)?;
        if about.restoring.is_some() {
            self.engine.remove(&self.container(plan.id)).await?;
            self.undo(plan.id, &mut about)?;
        }
        let (_, archive) = self.archive(plan.id)?;
        let (line, base) = archive.choose(to)?;
        self.go_back(plan, about, (line.number, base), to).await
    }

    async fn import(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: Option<&Secret<String>>,
    ) -> HostrixResult<DatabaseArrived> {
        let about = self.known(plan.id)?;
        if about.import == Some(Import { nth, whole: true }) {
            return self.arrived_with(plan.id, &about, Vec::new()).await;
        }
        let from = from.ok_or_else(import::interrupted)?;
        let origin = Origin::read(plan.engine, from.expose())?;
        if !about.made || about.restoring.is_some() || about.follows.is_some() {
            return Err(HostrixError::Conflict("it does not answer yet".into()));
        }
        if !crate::lock(&self.importing).insert(plan.id) {
            return Err(HostrixError::Conflict(
                "it takes another one already".into(),
            ));
        }
        let _importing = Importing(self, plan.id);
        self.bring(plan, nth, &origin).await
    }

    async fn copy(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: ResourceId,
    ) -> HostrixResult<DatabaseArrived> {
        let about = self.known(plan.id)?;
        if about.import == Some(Import { nth, whole: true }) {
            return self.arrived_with(plan.id, &about, Vec::new()).await;
        }
        let source = self.known(from)?;
        if source.engine != plan.engine {
            return Err(HostrixError::invalid("they are not of the same engine"));
        }
        for one in [&about, &source] {
            if !one.made || one.restoring.is_some() || one.follows.is_some() {
                return Err(HostrixError::Conflict("it does not answer yet".into()));
            }
        }
        if !crate::lock(&self.importing).insert(plan.id) {
            return Err(HostrixError::Conflict(
                "it takes another one already".into(),
            ));
        }
        let _importing = Importing(self, plan.id);
        self.duplicate(plan, nth, from).await
    }

    async fn update(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let id = plan.id;
        let mut about = self.known(id)?;
        if !about.made || about.restoring.is_some() {
            return Err(HostrixError::Conflict("it does not answer yet".into()));
        }
        // Before it is stopped: what takes long, or fails, stops nothing.
        let image = catalog::image(plan.engine, &plan.version)?;
        if !self.engine.has_image(&image).await? {
            self.engine.pull(&image).await?;
        }
        self.base(id, &about).await?;
        let (_, archive) = self.archive(id)?;
        let base = archive.newest(about.line).cloned();
        let base = base.ok_or_else(|| HostrixError::other("its copy is not there"))?;
        let line = about.line;
        let series = |version| catalog::series_of(plan.engine, version).map(|series| series.name);
        if series(&about.version) != series(&plan.version) {
            return self.go_back(plan, about, (line, &base), None).await;
        }
        // The same files are read by all of a series.
        DatabaseHost::stop(self, id, GRACE_SECS).await?;
        let Err(error) = self.tried(plan, &about).await else {
            about.version.clone_from(&plan.version);
            return self.keep(id, &about);
        };
        tracing::warn!(%id, %error, "the version before is put back");
        let mut old = plan.clone();
        old.version.clone_from(&about.version);
        self.engine.remove(&self.container(id)).await?;
        if self.tried(&old, &about).await.is_err() {
            self.go_back(&old, about, (line, &base), None).await?;
        }
        Err(error)
    }

    async fn lead(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        match engines::lead(plan) {
            Some(order) => self.done(plan.id, &order).await.map(drop),
            None => Ok(()),
        }
    }

    async fn follow(&self, plan: &DatabasePlan, from: &DatabaseSource) -> HostrixResult<()> {
        self.begin_following(plan, from).await
    }

    async fn hold(&self, id: ResourceId) -> HostrixResult<Option<u64>> {
        let about = self.known(id)?;
        let Some(order) = engines::hold(about.engine, about.port) else {
            DatabaseHost::stop(self, id, GRACE_SECS).await?;
            return Ok(None);
        };
        let said = self.done(id, &order).await?;
        let written = engines::read_hold(about.engine, &said);
        let written = written.ok_or_else(|| HostrixError::other("how far it wrote is not said"));
        written.map(Some)
    }

    async fn promote(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.take_over(plan).await
    }

    async fn copy_out(&self, id: ResourceId, work: &Path) -> HostrixResult<Vec<CopyFile>> {
        let about = self.known(id)?;
        if !about.made || about.restoring.is_some() {
            return Err(HostrixError::Conflict("it does not answer yet".into()));
        }
        // What it wrote until now, in a log it writes no more.
        let engine = about.engine;
        let writes = match engines::next_log(engine) {
            Some(order) => Some(self.done(id, &order).await?),
            None => None,
        };
        let logs = self.folder(id).join(format!("archive/{}/logs", about.line));
        if engine == Engine::Postgresql {
            let last = logs.join(format!("{}.gz", writes.unwrap_or_default().trim()));
            let end = Instant::now() + ANSWER;
            while !last.is_file() && Instant::now() < end {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        self.link(id, &about)?;
        let _archiving = self.archiving.lock().await;
        let (dir, mut archive) = self.archive(id)?;
        if archive.newest(about.line).is_none() {
            return Err(HostrixError::Conflict("it is not backed up yet".into()));
        }
        let mut files = Vec::new();
        for line in &archive.lines {
            let mut all: Vec<PathBuf> = Vec::new();
            for base in &line.bases {
                let base = dir.join(format!("{}/bases/{}", line.number, base.name));
                for file in std::fs::read_dir(base)? {
                    all.push(file?.path());
                }
            }
            let logs = archive::logs(engine, &dir.join(format!("{}/logs", line.number)), 0)?;
            let mut logs: Vec<PathBuf> = logs.into_iter().map(|(_, log)| log).collect();
            let writes = match engine {
                _ if line.number != about.line => None,
                Engine::Postgresql => None,
                _ => logs.pop(),
            };
            all.extend(logs);
            for path in all {
                let name = archive::flat(&dir, &path)?;
                // Of its own: it may be forgotten meanwhile.
                let mine = work.join(&name);
                let linked = std::fs::hard_link(&path, &mine).is_ok();
                files.push(CopyFile {
                    path: if linked { mine } else { path },
                    name,
                    fixed: true,
                });
            }
            // Valkey and Redis write one for days.
            if let Some(path) = writes.filter(|_| matches!(engine, Engine::Valkey | Engine::Redis))
            {
                let name = archive::flat(&dir, &path)?;
                let mine = work.join(&name);
                std::fs::copy(&path, &mine)?;
                files.push(CopyFile {
                    path: mine,
                    name,
                    fixed: false,
                });
            }
        }
        archive.line(about.line).until = Some(Utc::now());
        let copied = Copied {
            engine,
            name: about.name,
            archive,
        };
        let text = serde_json::to_vec_pretty(&copied);
        let text = text.map_err(|e| HostrixError::other(format!("writing the copy: {e}")))?;
        let path = work.join(COPIED);
        std::fs::write(&path, text)?;
        files.push(CopyFile {
            name: COPIED.to_owned(),
            path,
            fixed: false,
        });
        Ok(files)
    }

    async fn copy_in(&self, plan: &DatabasePlan, from: &Path) -> HostrixResult<()> {
        let id = plan.id;
        let copied: Copied = serde_json::from_slice(&std::fs::read(from.join(COPIED))?)
            .map_err(|e| HostrixError::other(format!("the copy: {e}")))?;
        if copied.engine != plan.engine || copied.name != plan.name {
            return Err(HostrixError::Conflict(format!(
                "the copy is one of `{}`, {}",
                copied.name,
                copied.engine.title()
            )));
        }
        // On a new server, it is not there.
        DatabaseHost::prepare(self, plan).await?;
        let mut about = self.known(id)?;
        if about.restoring.is_some() {
            self.engine.remove(&self.container(id)).await?;
            self.undo(id, &mut about)?;
        }
        // Its lines come after those there are, each with another number.
        let archiving = self.archiving.lock().await;
        let (dir, mut archive) = self.archive(id)?;
        let after = archive.last_number().max(about.line);
        let files = archive::files(from)?;
        for (name, path) in files {
            let Some((line, rest)) = archive::unflat(&name) else {
                continue;
            };
            let to = dir.join((line + after).to_string()).join(rest);
            std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
            let _ = std::fs::remove_file(&to);
            if std::fs::rename(&path, &to).is_err() {
                std::fs::copy(&path, &to)?;
            }
        }
        for mut line in copied.archive.lines {
            line.number += after;
            std::fs::create_dir_all(dir.join(format!("{}/logs", line.number)))?;
            archive.lines.push(line);
        }
        let chosen = archive.lines.iter().rev();
        let mut chosen = chosen.filter_map(|line| Some((line.number, line.bases.last()?.clone())));
        let (line, base) = chosen
            .next()
            .ok_or_else(|| HostrixError::other("the copy has no backup"))?;
        write(&dir.join("about.json"), &archive.text()?)?;
        drop(archiving);
        self.go_back(plan, about, (line, &base), None).await
    }

    async fn remove(&self, id: ResourceId) -> HostrixResult<()> {
        self.unrelay(id);
        self.engine.remove(&self.container(id)).await?;
        let dir = self.folder(id);
        // Without this, it is no longer one of them, whatever is left.
        let about = dir.join("about.json");
        match std::fs::remove_file(about) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    async fn export(&self, id: ResourceId) -> HostrixResult<u64> {
        let about = self.known(id)?;
        if !about.made || about.restoring.is_some() {
            return Err(HostrixError::Conflict("it does not answer yet".into()));
        }
        empty(&self.folder(id).join("archive").join(EXPORT))?;
        let file = format!("{ARCHIVE}/{EXPORT}/all");
        let order = engines::export(about.engine, &about.name, about.port, &file);
        let done = self.done(id, &order).await;
        let size = done.and_then(|_| Ok(std::fs::metadata(self.export_file(id))?.len()));
        if size.is_err() {
            self.unexport(id).await?;
        }
        size
    }

    async fn exported(&self, id: ResourceId, from: u64, most: u32) -> HostrixResult<Vec<u8>> {
        use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
        self.known(id)?;
        let mut file = match tokio::fs::File::open(self.export_file(id)).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(HostrixError::not_found("export of", id));
            }
            file => file?,
        };
        file.seek(std::io::SeekFrom::Start(from)).await?;
        let mut part = Vec::new();
        file.take(u64::from(most)).read_to_end(&mut part).await?;
        Ok(part)
    }

    async fn unexport(&self, id: ResourceId) -> HostrixResult<()> {
        match std::fs::remove_dir_all(self.folder(id).join("archive").join(EXPORT)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    async fn used(&self, id: ResourceId) -> HostrixResult<DatabaseUse> {
        let about = self.known(id)?;
        let data = self.folder(id).join("data");
        let disk = tokio::task::spawn_blocking(move || weight(&data));
        let mut used = DatabaseUse {
            disk_bytes: disk
                .await
                .map_err(|e| HostrixError::other(format!("measuring {id}: {e}")))?,
            at: Utc::now(),
            ..DatabaseUse::default()
        };
        // What does not answer is measured the next time: who measures, and
        // who stops HOSTRIX, waits for this.
        let container = self.container(id);
        let stats = tokio::time::timeout(ANSWER, self.engine.stats(&container)).await;
        let Ok(Ok(stats)) = stats else {
            return Ok(used);
        };
        used.cpu_percent = stats.cpu_percent;
        used.memory_bytes = stats.memory_bytes;
        let order = engines::ask_use(about.engine, about.port);
        if let Ok(Ok(said)) = tokio::time::timeout(ANSWER, self.done(id, &order)).await {
            engines::read_use(about.engine, &said, &mut used);
        }
        Ok(used)
    }
}
