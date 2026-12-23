//! The virtual machines of this server (`[compute]`).
//!
//! hostrixd looks after them; the service hostrix-machines, which is
//! `hostrixd --machines`, starts them and is the one they end with.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use hostrix_compute::Compute;
use hostrix_compute::catalog::Catalog;
use hostrix_compute::images::Images;
use hostrix_compute::launcher::{Served, serve};
use hostrix_compute::qemu::{QemuHost, QemuSettings};
use hostrix_config::HostrixConfig;
use hostrix_contracts::cloud::{Capacity, Checksum, Hypervisor, Image};
use hostrix_contracts::prelude::*;
use hostrix_database::stores::Stores;
use hostrix_dependency::install::HttpFetch;
use tokio::sync::watch;

use crate::Shutdown;

fn folder(config: &HostrixConfig) -> PathBuf {
    config.paths.data_dir.join("machines")
}

fn socket(config: &HostrixConfig) -> PathBuf {
    folder(config).join("start.sock")
}

/// The name of this server among those that run machines. Kept beside their
/// disks: where these are is what it says, whatever the server is called.
fn host_name(config: &HostrixConfig) -> HostrixResult<String> {
    let file = folder(config).join("host");
    match std::fs::read_to_string(&file) {
        Ok(name) if !name.trim().is_empty() => return Ok(name.trim().to_owned()),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let name = match config.quorum.name.trim() {
        "" => "server",
        name => name,
    };
    std::fs::create_dir_all(folder(config))?;
    std::fs::write(file, name)?;
    Ok(name.to_owned())
}

fn catalog(config: &HostrixConfig) -> HostrixResult<Catalog> {
    let mut catalog = Catalog::default();
    for own in &config.compute.images {
        let sum = own.checksum.to_ascii_lowercase();
        catalog = catalog.with(Image {
            name: own.name.clone(),
            title: own.name.clone(),
            arch: own.arch.clone(),
            url: own.url.clone(),
            checksum: match sum.len() {
                128 => Checksum::Sha512(sum),
                _ => Checksum::Sha256(sum),
            },
            user: own.user.clone(),
            min_memory_mib: 256,
            min_disk_mib: 1024,
        })?;
    }
    Ok(catalog)
}

/// What looks after the machines; none: this server makes none.
pub async fn compute(config: &HostrixConfig, stores: &Stores) -> HostrixResult<Option<Compute>> {
    let wanted = &config.compute;
    if !wanted.enabled {
        return Ok(None);
    }
    let catalog = catalog(config)?;
    let folder = folder(config);
    let settings = QemuSettings {
        folder: folder.clone(),
        offers: Capacity {
            cpu_millis: u64::from(wanted.cpus) * 1000,
            memory_mib: wanted.memory_mib,
            disk_mib: wanted.disk_mib,
            gpus: 0,
        },
        listen: wanted.listen,
        ports: wanted.ssh_port_start..=wanted.ssh_port_end,
        emulate: wanted.emulate,
    };
    let images = Images::new(folder.join("images"), Arc::new(HttpFetch::new()?));
    let launcher = Arc::new(Served(socket(config)));
    let host = QemuHost::new(settings, images, launcher)?;
    // The applications do not wait for the machines: hostrixd starts all the
    // same, and says why there are none.
    if let Err(error) = host.offers().await {
        tracing::error!(%error, "this server runs no machines");
    }
    let name = host_name(config)?;
    tracing::info!(host = %name, about = %host.about(), "virtual machines");
    let host: Arc<dyn Hypervisor> = Arc::new(host);
    let store = Arc::new(stores.resources());
    Ok(Some(Compute::new(store, [(name, host)], catalog)))
}

/// `--machines`: the service that starts them.
pub fn command(config: &HostrixConfig) -> ExitCode {
    if !config.compute.enabled {
        tracing::info!("this server makes no machines: [compute] enabled is off");
        return ExitCode::SUCCESS;
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrixd: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let served = runtime.block_on(async {
        let shutdown = Shutdown::listen()?;
        std::fs::create_dir_all(folder(config))?;
        let (stop, stopped) = watch::channel(false);
        tokio::spawn(async move {
            let signal = shutdown.asked().await;
            tracing::info!(?signal, "the machines are shut down");
            stop.send_replace(true);
        });
        tracing::info!("the machines of this server start here");
        serve(folder(config), socket(config), stopped).await
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "the machines are not started here anymore");
            ExitCode::FAILURE
        }
    }
}
