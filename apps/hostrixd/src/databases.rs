//! The databases of the applications, on this server (`[databases]`).

use std::collections::BTreeMap;
use std::sync::Arc;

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
    let socket = hostrix_container::DOCKER_SOCKET;
    let engine = hostrix_container::DockerEngine::connect(socket).map_err(|e| {
        HostrixError::Unavailable(format!("[databases] needs Docker ({socket}): {e}"))
    })?;
    let settings = ServerSettings {
        folder: config.paths.data_dir.join("databases"),
        offers: Capacity {
            cpu_millis: u64::from(wanted.cpus) * 1000,
            memory_mib: wanted.memory_mib,
            disk_mib: wanted.disk_mib,
            gpus: 0,
        },
        ports: wanted.port_start..=wanted.port_end,
    };
    let server: Arc<dyn DatabaseHost> = Arc::new(Server::new(settings, Arc::new(engine))?);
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
