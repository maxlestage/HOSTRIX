//! The virtual machines of this server (`[compute]`).
//!
//! hostrixd looks after them; the service hostrix-machines, which is
//! `hostrixd --machines`, starts them and is the one they end with.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use hostrix_backup::BackupKey;
use hostrix_compute::Compute;
use hostrix_compute::catalog::Catalog;
use hostrix_compute::hetzner::{HetznerHost, HetznerSettings};
use hostrix_compute::images::Images;
use hostrix_compute::launcher::{Served, serve};
use hostrix_compute::moving;
use hostrix_compute::qemu::{QemuHost, QemuSettings};
use hostrix_config::{HostrixConfig, ProviderKind};
use hostrix_contracts::cloud::{Capacity, Checksum, Hypervisor, Image};
use hostrix_contracts::prelude::*;
use hostrix_database::stores::Stores;
use hostrix_dependency::install::HttpFetch;
use hostrix_network::private::{Networks, VpnSettings};
use hostrix_secrets::Vault;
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

/// What looks after the machines, and their private networks; none: this
/// server makes none.
pub async fn compute(
    config: &HostrixConfig,
    stores: &Stores,
) -> HostrixResult<Option<(Compute, Networks)>> {
    let wanted = &config.compute;
    if !wanted.enabled {
        return Ok(None);
    }
    let catalog = catalog(config)?;
    let mut hosts: Vec<(String, Arc<dyn Hypervisor>)> = Vec::new();
    if wanted.cpus > 0 {
        let (name, host) = here(config).await?;
        tracing::info!(host = %name, about = %host.about(), "virtual machines");
        hosts.push((name, Arc::new(host)));
    }
    for (name, provider) in &wanted.providers {
        if hosts.iter().any(|(other, _)| other == name) {
            return Err(HostrixError::Config(format!(
                "compute.providers.{name}: this server has that name among those that run machines"
            )));
        }
        let host: Arc<dyn Hypervisor> = match provider.kind {
            ProviderKind::Hetzner => Arc::new(HetznerHost::new(HetznerSettings {
                token: provider.token.clone(),
                location: provider.location.clone(),
                arch: provider.arch.clone(),
                offers: Capacity {
                    cpu_millis: u64::from(provider.cpus) * 1000,
                    memory_mib: provider.memory_mib,
                    disk_mib: provider.disk_mib,
                    gpus: 0,
                },
            })?),
        };
        tracing::info!(host = %name, about = %host.about(), "virtual machines, paid for");
        hosts.push((name.clone(), host));
    }
    let store = Arc::new(stores.resources());
    let openings = wanted.entrances.iter().map(|opening| opening.parse());
    let openings = openings.collect::<HostrixResult<_>>()?;
    let networks = Networks::open(store.clone(), hosts.clone(), openings);
    Ok(Some((Compute::new(store, hosts, catalog), networks)))
}

/// Lets phones, computers and other networks come in the private networks,
/// when `[compute] vpn` says where. Their keys follow the server: they are
/// made of one that its database keeps, wrapped.
pub async fn with_vpn(
    config: &HostrixConfig,
    networks: Networks,
    secrets: &Vault,
) -> HostrixResult<Networks> {
    let (Some(address), Some(port)) = (&config.compute.vpn, config.compute.vpn_port()) else {
        return Ok(networks);
    };
    let any: IpAddr = match address.starts_with('[') {
        true => Ipv6Addr::UNSPECIFIED.into(),
        false => Ipv4Addr::UNSPECIFIED.into(),
    };
    tracing::info!(%address, "the private networks are open to WireGuard");
    Ok(networks.with_vpn(VpnSettings {
        secret: *secrets.data_key("private networks").await?.expose(),
        address: address.clone(),
        listen: (any, port).into(),
    }))
}

/// This server, as one that runs machines, and its name.
async fn here(config: &HostrixConfig) -> HostrixResult<(String, QemuHost)> {
    let wanted = &config.compute;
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
        microvm: wanted.microvm,
    };
    let images = Images::new(folder.join("images"), Arc::new(HttpFetch::new()?));
    let launcher = Arc::new(Served(socket(config)));
    let host = QemuHost::new(settings, images, launcher)?;
    // The applications do not wait for the machines: hostrixd starts all the
    // same, and says why there are none.
    if let Err(error) = host.offers().await {
        tracing::error!(%error, "this server runs no machines");
    }
    Ok((host_name(config)?, host))
}

/// `--move-out`: puts the machines in `to`, sealed under the key of the
/// backups.
pub fn move_out(config: &HostrixConfig, to: &std::path::Path) -> HostrixResult<()> {
    if !folder(config).is_dir() {
        return Ok(());
    }
    let key = BackupKey::load_or_create(&config.paths.secrets().join("backup.key"))?;
    let seal = |name: &str, from: &std::path::Path, to: &std::path::Path| {
        hostrix_backup::crypt::seal_file(&key, name, from, to)
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let folder = folder(config);
    let (gone, volumes) = runtime.block_on(moving::take_out(&folder, to, &seal))?;
    if !gone.is_empty() {
        println!("hostrixd: with its machines: {}", gone.join(", "));
    }
    if volumes > 0 {
        println!("hostrixd: with its disks apart: {volumes}");
    }
    Ok(())
}

/// `--move-in`: brings here the machines that are in `from`.
pub fn move_in(config: &HostrixConfig, from: &std::path::Path) -> HostrixResult<()> {
    let key = BackupKey::load_or_create(&config.paths.secrets().join("backup.key"))?;
    let open = |name: &str, from: &std::path::Path, to: &std::path::Path| {
        hostrix_backup::crypt::open_file(&key, name, from, to)
    };
    let moved = moving::bring_in(from, &folder(config), &open)?;
    if !moved.here.is_empty() {
        println!("hostrixd: its machines are here: {}", moved.here.join(", "));
    }
    if moved.volumes > 0 {
        println!("hostrixd: its disks apart are here: {}", moved.volumes);
    }
    if !moved.left.is_empty() {
        println!(
            "hostrixd: left behind, this server cannot run them (made for another architecture): \
             {}",
            moved.left.join(", ")
        );
    }
    Ok(())
}

/// `--machines`: the service that starts them.
pub fn command(config: &HostrixConfig) -> ExitCode {
    if !config.compute.enabled || config.compute.cpus == 0 {
        tracing::info!("this server makes no machines here: [compute] says so");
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
