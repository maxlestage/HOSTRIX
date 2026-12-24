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

use std::collections::BTreeMap;
use std::io::Write as _;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use hostrix_container::{ContainerEngine, ContainerSpec, Ran};
use hostrix_contracts::cloud::{
    Capacity, DatabaseHost, DatabasePlan, DatabaseState, DatabaseStatus, DatabaseUse, Engine,
    ResourceId, ResourceKind,
};
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::catalog;
use crate::engines::{self, ARCHIVE, CONF, DATA, Order};

/// The network of the databases: they do not reach each other there.
pub const NETWORK: &str = "hostrix-databases";
/// The label naming the database of a container.
pub const LABEL: &str = "dev.hostrix.database";
/// The most processes of one.
const PIDS: u32 = 1024;
/// How long an engine has to answer.
const ANSWER: Duration = Duration::from_secs(5);

/// What this server gives to its databases.
#[derive(Debug, Clone)]
pub struct ServerSettings {
    /// Where they are, one folder each.
    pub folder: PathBuf,
    /// What it gives them, all together.
    pub offers: Capacity,
    /// The ports of the loopback they listen on.
    pub ports: RangeInclusive<u16>,
}

/// What is kept of a database beside its data.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct About {
    name: String,
    engine: Engine,
    version: String,
    capacity: Capacity,
    port: u16,
    /// Whether it answered once: its files are whole.
    #[serde(default)]
    made: bool,
}

/// The databases of this server.
#[derive(Debug)]
pub struct Server {
    settings: ServerSettings,
    engine: Arc<dyn ContainerEngine>,
    /// Held while a port is chosen.
    choosing: Mutex<()>,
}

fn container(id: ResourceId) -> String {
    format!("hostrix-db-{}", id.as_uuid().simple())
}

/// Writes a file whole, readable by its owner alone.
fn write(path: &Path, content: &[u8]) -> HostrixResult<()> {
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
fn empty(dir: &Path) -> HostrixResult<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(std::fs::create_dir_all(dir)?)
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
        })
    }

    fn folder(&self, id: ResourceId) -> PathBuf {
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

    fn known(&self, id: ResourceId) -> HostrixResult<About> {
        self.about(id)?
            .ok_or_else(|| HostrixError::not_found("database here", id))
    }

    fn keep(&self, id: ResourceId, about: &About) -> HostrixResult<()> {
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

    /// Runs an order beside the engine.
    async fn run(&self, id: ResourceId, order: &Order) -> HostrixResult<Ran> {
        let name = container(id);
        self.engine
            .run_in(&name, &order.command, order.input.as_bytes())
            .await
    }

    /// The same, an error when it did not end well.
    async fn done(&self, id: ResourceId, order: &Order) -> HostrixResult<String> {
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

    async fn answers(&self, id: ResourceId, about: &About) -> bool {
        let (order, says) = engines::ready(about.engine, about.port);
        let asked = tokio::time::timeout(ANSWER, self.run(id, &order)).await;
        let Ok(Ok(ran)) = asked else { return false };
        ran.code == 0 && String::from_utf8_lossy(&ran.out).contains(says)
    }

    async fn state(&self, id: ResourceId, about: &mut About) -> HostrixResult<DatabaseState> {
        let info = match self.engine.inspect(&container(id)).await {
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
    fn tell(&self, dir: &Path, files: &BTreeMap<String, String>) -> HostrixResult<()> {
        let conf = dir.join("conf");
        std::fs::create_dir_all(conf.join("init"))?;
        for (name, content) in files {
            write(&conf.join(name), content.as_bytes())?;
        }
        Ok(())
    }

    /// The password of who administers a database, made once.
    fn root(&self, dir: &Path) -> HostrixResult<String> {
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
        for part in ["data", "conf", "archive/logs"] {
            std::fs::create_dir_all(dir.join(part))?;
        }
        let about = About {
            name: plan.name.clone(),
            engine: plan.engine,
            version: plan.version.clone(),
            capacity: plan.capacity,
            port: self.free_port(&self.all()?)?,
            made: false,
        };
        self.keep(plan.id, &about)
    }

    async fn start(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let mut about = self.known(plan.id)?;
        let dir = self.folder(plan.id);
        let image = catalog::image(plan.engine, &plan.version)?;
        if !self.engine.has_image(&image).await? {
            tracing::info!(%image, "fetched");
            self.engine.pull(&image).await?;
        }
        let name = container(plan.id);
        self.engine.remove(&name).await?;
        if !about.made {
            // Its first start was stopped in the middle.
            empty(&dir.join("data"))?;
        }
        let launch = engines::launch(plan, about.port, &self.root(&dir)?);
        self.tell(&dir, &launch.files)?;
        about.version.clone_from(&plan.version);
        about.capacity = plan.capacity;
        self.keep(plan.id, &about)?;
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
            name,
            image,
            command: Some(launch.command),
            env: launch.env,
            port: Some(about.port),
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

    async fn stop(&self, id: ResourceId, grace_secs: u32) -> HostrixResult<()> {
        let name = container(id);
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
        let launch = engines::launch(plan, about.port, &self.root(&dir)?);
        self.tell(&dir, &launch.files)?;
        match refused {
            Some(error) if !self.answers(plan.id, &about).await => Err(error),
            _ => Ok(()),
        }
    }

    async fn remove(&self, id: ResourceId) -> HostrixResult<()> {
        self.engine.remove(&container(id)).await?;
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
        let Ok(stats) = self.engine.stats(&container(id)).await else {
            return Ok(used);
        };
        used.cpu_percent = stats.cpu_percent;
        used.memory_bytes = stats.memory_bytes;
        let order = engines::ask_use(about.engine, about.port);
        if let Ok(said) = self.done(id, &order).await {
            engines::read_use(about.engine, &said, &mut used);
        }
        Ok(used)
    }
}
