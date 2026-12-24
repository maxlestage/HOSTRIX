//! The databases of the node, when it is told what to give them
//! (`--databases`): copies that follow those of hostrixd, ready to take
//! their place, and those that took it.

use std::sync::Arc;

use async_trait::async_trait;
use hostrix_contracts::cloud::{Capacity, ResourceId};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_databases::remote::{Dial, Served, Wire};
use hostrix_databases::server::{Server, ServerSettings};
use hostrix_nodes::agent::NodeDatabases;
use hostrix_nodes::outpost::Dialer;
use serde_json::Value;

/// Reads `cpus=2,memory-mib=4096,disk-mib=20480`.
pub fn gives(text: &str) -> Result<Capacity, String> {
    let (mut cpus, mut memory_mib, mut disk_mib) = (0, 0, 0);
    for part in text.split(',') {
        let bad = || format!("{part:?}: like cpus=2,memory-mib=4096,disk-mib=20480");
        let (name, value) = part.split_once('=').ok_or_else(bad)?;
        let value: u64 = value.trim().parse().map_err(|_| bad())?;
        match name.trim() {
            "cpus" => cpus = value,
            "memory-mib" => memory_mib = value,
            "disk-mib" => disk_mib = value,
            _ => return Err(bad()),
        }
    }
    if cpus == 0 || memory_mib == 0 || disk_mib == 0 {
        return Err("it takes cpus, memory-mib and disk-mib".into());
    }
    Ok(Capacity {
        cpu_millis: cpus.saturating_mul(1000),
        memory_mib,
        disk_mib,
        gpus: 0,
    })
}

struct Dials(Dialer);

#[async_trait]
impl Dial for Dials {
    async fn dial(&self, ticket: &str) -> HostrixResult<Wire> {
        Ok(Box::new(self.0.dial(ticket).await?))
    }
}

struct Here(Served);

#[async_trait]
impl NodeDatabases for Here {
    async fn call(&self, call: Value) -> HostrixResult<Value> {
        self.0.call(call).await
    }

    async fn port(&self, id: ResourceId) -> HostrixResult<u16> {
        self.0.port(id).await
    }
}

/// Those of the node `name`, when it gives them something.
pub fn databases(
    cli: &crate::Cli,
    name: &str,
    dialer: &Dialer,
) -> HostrixResult<Option<Arc<dyn NodeDatabases>>> {
    let Some(offers) = cli.databases else {
        return Ok(None);
    };
    let socket = hostrix_container::DOCKER_SOCKET;
    let engine = hostrix_container::DockerEngine::connect(socket).map_err(|e| {
        HostrixError::Unavailable(format!("--databases needs Docker ({socket}): {e}"))
    })?;
    let settings = ServerSettings {
        folder: cli.data_dir.join("databases"),
        offers,
        ports: crate::ports(&cli.database_ports)?,
        suffix: format!("-{name}"),
    };
    let server = Server::new(settings, Arc::new(engine))?;
    let served = Served::new(Arc::new(server), Arc::new(Dials(dialer.clone())));
    Ok(Some(Arc::new(Here(served))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_it_gives_reads() {
        let gives_it = gives("cpus=2,memory-mib=4096, disk-mib=20480").unwrap();
        assert_eq!((gives_it.cpu_millis, gives_it.disk_mib), (2000, 20_480));
        for bad in ["", "cpus=2", "cpus=x,memory-mib=1,disk-mib=1", "ram=3"] {
            assert!(gives(bad).is_err(), "{bad}");
        }
    }
}
