//! The databases of the applications, on this server (`[databases]`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hostrix_backup::{BackupKey, crypt};
use hostrix_config::HostrixConfig;
use hostrix_contracts::cloud::{Capacity, DatabaseHost};
use hostrix_contracts::events::EventSink;
use hostrix_contracts::prelude::*;
use hostrix_core::clock::Clock;
use hostrix_database::stores::Stores;
use hostrix_databases::server::{Server, ServerSettings};
use hostrix_databases::{Databases, Parts};
use hostrix_network::Network;
use hostrix_secrets::Vault;

/// The databases, when this server runs some.
pub fn databases(
    config: &HostrixConfig,
    stores: &Stores,
    vault: &Vault,
    network: Option<Network>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
) -> HostrixResult<Option<Databases>> {
    let wanted = &config.databases;
    if !wanted.enabled {
        return Ok(None);
    }
    let server: Arc<dyn DatabaseHost> = Arc::new(server(config)?);
    let host = hostrix_contracts::cloud::LOCAL_ZONE.to_owned();
    Ok(Some(Databases::new(Parts {
        store: Arc::new(stores.resources()),
        hosts: BTreeMap::from([(host, server)]),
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
