//! The databases of the applications, on this server (`[databases]`).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_backup::{BackupKey, crypt};
use hostrix_config::HostrixConfig;
use hostrix_contracts::cloud::{Capacity, DatabaseHost, ResourceId};
use hostrix_contracts::events::EventSink;
use hostrix_contracts::prelude::*;
use hostrix_core::clock::Clock;
use hostrix_database::stores::Stores;
use hostrix_databases::relief::Others;
use hostrix_databases::remote::{Link, Remote, Wire};
use hostrix_databases::server::{Server, ServerSettings};
use hostrix_databases::{Databases, Parts};
use hostrix_network::Network;
use hostrix_nodes::Registry;
use hostrix_secrets::Vault;
use serde_json::Value;

/// Between two looks at which nodes run databases.
const LOOK: Duration = Duration::from_secs(5);

/// What links this server to a node.
struct NodeLink {
    registry: Registry,
    node: String,
}

#[async_trait]
impl Link for NodeLink {
    fn name(&self) -> &str {
        &self.node
    }

    async fn call(&self, call: Value, within: Duration) -> HostrixResult<Value> {
        self.registry.ask_databases(&self.node, call, within).await
    }

    async fn open(&self, id: ResourceId) -> HostrixResult<Wire> {
        let stream = self.registry.connect_database(&self.node, id).await?;
        Ok(Box::new(stream))
    }

    fn standing(&self, id: ResourceId, to: SocketAddr) -> HostrixResult<String> {
        self.registry.standing(&self.node, id, to)
    }

    fn ended(&self, id: ResourceId) {
        self.registry.ended(&self.node, id);
    }
}

/// The nodes that run databases: those that did stay, for the databases
/// that are there.
#[derive(Default)]
struct Nodes(Mutex<BTreeMap<String, Arc<dyn DatabaseHost>>>);

impl Others for Nodes {
    fn hosts(&self) -> BTreeMap<String, Arc<dyn DatabaseHost>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Nodes {
    async fn find(&self, registry: &Registry, ports: &RangeInclusive<u16>) {
        for node in registry.with_databases() {
            if self.hosts().contains_key(&node) {
                continue;
            }
            let link = NodeLink {
                registry: registry.clone(),
                node: node.clone(),
            };
            let remote = Remote::new(Arc::new(link), ports.clone());
            // One that runs none refuses.
            if remote.offers().await.is_ok() {
                tracing::info!(%node, "it runs databases");
                let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                all.insert(node, Arc::new(remote));
            }
        }
    }
}

/// Those of the nodes of `registry`, looked for until the program ends.
pub fn nodes(registry: Registry, ports: RangeInclusive<u16>) -> Arc<dyn Others> {
    let nodes = Arc::new(Nodes::default());
    let all = Arc::clone(&nodes);
    tokio::spawn(async move {
        loop {
            all.find(&registry, &ports).await;
            tokio::time::sleep(LOOK).await;
        }
    });
    nodes
}

/// The databases, when this server runs some.
pub fn databases(
    config: &HostrixConfig,
    stores: &Stores,
    vault: &Vault,
    network: Option<Network>,
    registry: Option<&Registry>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
) -> HostrixResult<Option<Databases>> {
    let wanted = &config.databases;
    if !wanted.enabled {
        return Ok(None);
    }
    // Without Docker, everything else goes on.
    let server: Arc<dyn DatabaseHost> = match server(config) {
        Ok(server) => Arc::new(server),
        Err(error) => {
            tracing::error!(%error, "this server runs no databases");
            return Ok(None);
        }
    };
    let host = hostrix_contracts::cloud::LOCAL_ZONE.to_owned();
    Ok(Some(Databases::new(Parts {
        store: Arc::new(stores.resources()),
        hosts: BTreeMap::from([(host, server)]),
        others: registry
            .map(|registry| nodes(registry.clone(), wanted.port_start..=wanted.port_end)),
        vault: vault.clone(),
        network,
        keep_days: wanted.keep_days,
        events,
        clock,
    })))
}

fn folder(config: &HostrixConfig) -> PathBuf {
    config.paths.data_dir.join("databases")
}

/// Those of this server.
fn server(config: &HostrixConfig) -> HostrixResult<Server> {
    let wanted = &config.databases;
    let socket = hostrix_container::DOCKER_SOCKET;
    let engine = hostrix_container::DockerEngine::connect(socket).map_err(|e| {
        HostrixError::Unavailable(format!("[databases] needs Docker ({socket}): {e}"))
    })?;
    let settings = ServerSettings {
        folder: folder(config),
        offers: Capacity {
            cpu_millis: u64::from(wanted.cpus) * 1000,
            memory_mib: wanted.memory_mib,
            disk_mib: wanted.disk_mib,
            gpus: 0,
        },
        ports: wanted.port_start..=wanted.port_end,
        suffix: String::new(),
    };
    Server::new(settings, Arc::new(engine))
}

/// The key of the backups, which goes with the server.
fn key(config: &HostrixConfig) -> HostrixResult<BackupKey> {
    BackupKey::load_or_create(&config.paths.secrets().join("backup.key"))
}

/// `--move-out`: puts the databases in `to`, sealed; they stop.
pub fn move_out(config: &HostrixConfig, to: &Path) -> HostrixResult<()> {
    let there = std::fs::read_dir(folder(config));
    if !there.is_ok_and(|mut there| there.next().is_some()) {
        return Ok(());
    }
    let key = key(config)?;
    let gone = tokio::runtime::Runtime::new()?.block_on(
        server(config)?.take_out(to, &|name, from, to| crypt::seal(&key, name, from, to)),
    )?;
    if !gone.is_empty() {
        println!("hostrixd: with its databases: {}", gone.join(", "));
    }
    Ok(())
}

/// `--move-in`: brings here the databases that are in `from`.
pub fn move_in(config: &HostrixConfig, from: &Path) -> HostrixResult<()> {
    if !from.join("databases").is_dir() {
        return Ok(());
    }
    let key = key(config)?;
    let here =
        server(config)?.bring_in(from, &|name, from, to| crypt::open(&key, name, from, to))?;
    if !here.is_empty() {
        println!("hostrixd: its databases are here: {}", here.join(", "));
    }
    Ok(())
}
