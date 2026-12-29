//! What this server gives beside the applications, decided from the
//! dashboard: the databases, the buckets, its nodes, and who is asked about
//! the vulnerabilities. The choice is kept in the data
//! of hostrixd ([`hostrix_config::Chosen`]), which starts again with it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_api::address::Address;
use hostrix_api::destination::{Kept, NewBucket, ServerBackups};
use hostrix_api::services::{Room, Service, Services, Wanted};
use hostrix_config::{
    Chosen, ChosenBackups, ChosenDatabases, ChosenService, HostrixConfig, fixed, variable,
};
use hostrix_container::ContainerEngine;
use hostrix_contracts::prelude::*;
use hostrix_metrics::{Probe, SystemProbe};
use tokio::sync::Notify;

use crate::destination::{self, Sent};

/// The most proposed to the databases of a server, and the least they are
/// given, in MiB: memory, disk.
const MOST: (u64, u64) = (2048, 20_480);
const LEAST: (u64, u64) = (256, 1024);

/// Those of this server.
pub struct Decided {
    /// The configuration this hostrixd runs with.
    pub config: HostrixConfig,
    /// The same, without what was chosen from the dashboard.
    pub file: HostrixConfig,
    /// The backups of the server.
    pub sent: Sent,
    /// What has the certificates, when it has some.
    pub certificates: Option<hostrix_ssl::Certificates>,
    /// The variables it was started with.
    pub vars: BTreeMap<String, String>,
    /// Told to stop hostrixd, which systemd starts again; `None`: nobody would.
    pub again: Option<Arc<Notify>>,
    /// What the server has.
    pub probe: Mutex<Option<SystemProbe>>,
    /// The way to Docker, that may be installed meanwhile.
    pub docker: fn() -> Option<Arc<dyn ContainerEngine>>,
}

/// What is proposed out of `all`: half of it, and no more than `most`.
fn half(all: u64, most: u64) -> u64 {
    (all / 2).min(most)
}

impl Decided {
    /// The memory of the server and what its disk has free, in MiB.
    fn server(&self) -> Option<(u64, u64)> {
        let mut probe = self.probe.lock().unwrap_or_else(PoisonError::into_inner);
        let now = probe.as_mut()?.host(&self.config.paths.data_dir);
        Some((now.memory_total >> 20, now.free_disk_mib()?))
    }

    /// What `[databases]` has, or is proposed.
    fn room(&self) -> Option<Room> {
        let (memory, disk) = self.server()?;
        let given = &self.config.databases;
        let (memory_mib, disk_mib) = if given.enabled {
            (given.memory_mib, given.disk_mib)
        } else {
            (half(memory, MOST.0), half(disk, MOST.1))
        };
        Some(Room {
            memory_mib,
            disk_mib,
            server_memory_mib: memory,
            free_disk_mib: disk,
        })
    }

    /// The configuration once `name` is as `wanted`, checked, and the choice.
    fn with(&self, name: &str, wanted: Wanted) -> HostrixResult<Chosen> {
        let mut chosen = Chosen::read(&self.config.paths.data_dir)?;
        if name == "databases" {
            let room = self.room();
            let now = &self.config.databases;
            let memory = room.map_or(now.memory_mib, |room| room.memory_mib);
            let disk = room.map_or(now.disk_mib, |room| room.disk_mib);
            let one = ChosenDatabases {
                enabled: wanted.enabled,
                memory_mib: wanted.memory_mib.unwrap_or(memory),
                disk_mib: wanted.disk_mib.unwrap_or(disk),
            };
            if one.enabled {
                fits(
                    "memory",
                    one.memory_mib,
                    LEAST.0,
                    room.map(|r| r.server_memory_mib),
                )?;
                fits(
                    "disk",
                    one.disk_mib,
                    LEAST.1,
                    room.map(|r| r.free_disk_mib.max(now.disk_mib)),
                )?;
            }
            chosen.databases = Some(one);
        } else {
            let one = Some(ChosenService {
                enabled: wanted.enabled,
            });
            match name {
                "cluster" => chosen.cluster = one,
                "vulnerabilities" => chosen.vulnerabilities = one,
                "previews" => chosen.previews = one,
                _ => chosen.objects = one,
            }
        }
        self.file.with(&chosen, &self.vars).validate()?;
        Ok(chosen)
    }

    /// Has hostrixd start again, once the answer has left. `false`: nobody
    /// would start it.
    pub(crate) fn start_again(&self) -> bool {
        let Some(again) = self.again.clone() else {
            return false;
        };
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            again.notify_one();
        });
        true
    }

    /// Why nodes cannot join here, or that is not decided here.
    fn no_nodes(&self) -> Option<String> {
        if self.file.cluster.listen.is_some() {
            return Some(
                "decided in the configuration file of this server, in [cluster]".to_owned(),
            );
        }
        if self.config.home().is_some() {
            return None;
        }
        // What is missing for its address is what is missing here.
        let why = self.placed().why_not;
        Some(why.unwrap_or_else(|| {
            "HOSTRIX needs its own https:// address first: the page Server gives it one".to_owned()
        }))
    }

    async fn why_not(&self, name: &str) -> Option<String> {
        if fixed(&self.vars, name) {
            return Some(format!(
                "decided by the variable {} of this server",
                variable(name)
            ));
        }
        if name == "cluster" {
            return self.no_nodes();
        }
        let docker = match (self.docker)() {
            Some(docker) => docker.info().await.is_ok(),
            None => false,
        };
        if name == "databases" && !docker {
            return Some(
                "Docker does not answer on this server: the installer brings it, with HOSTRIX_DOCKER=1"
                    .to_owned(),
            );
        }
        let on = Wanted {
            enabled: true,
            memory_mib: None,
            disk_mib: None,
        };
        self.with(name, on).err().map(|error| error.to_string())
    }
}

/// Whether `asked` MiB of `what` is between the least and what there is.
fn fits(what: &str, asked: u64, least: u64, most: Option<u64>) -> HostrixResult<()> {
    let most = most.unwrap_or(u64::MAX);
    if (least..=most).contains(&asked) {
        return Ok(());
    }
    Err(HostrixError::InvalidInput(if most < least {
        format!("too little {what} on this server: {most} MiB, and {least} are needed")
    } else {
        format!("the {what} of the databases is from {least} to {most} MiB on this server")
    }))
}

#[async_trait]
impl Services for Decided {
    async fn all(&self) -> Vec<Service> {
        vec![
            Service {
                name: "databases",
                enabled: self.config.databases.enabled,
                why_not: self.why_not("databases").await,
                room: self.room(),
            },
            Service {
                name: "objects",
                enabled: self.config.objects.enabled,
                why_not: self.why_not("objects").await,
                room: None,
            },
            Service {
                name: "cluster",
                enabled: self.config.cluster.is_on(),
                why_not: self.why_not("cluster").await,
                room: None,
            },
            Service {
                name: "vulnerabilities",
                enabled: self.config.security.vulnerabilities != "off",
                why_not: self.why_not("vulnerabilities").await,
                room: None,
            },
            Service {
                name: "previews",
                enabled: self.config.deployments.previews,
                why_not: self.why_not("previews").await,
                room: None,
            },
        ]
    }

    async fn choose(&self, name: &str, wanted: Wanted) -> HostrixResult<bool> {
        if (fixed(&self.vars, name) || wanted.enabled)
            && let Some(why) = self.why_not(name).await
        {
            return Err(HostrixError::Conflict(why));
        }
        self.with(name, wanted)?.keep(&self.config.paths.data_dir)?;
        Ok(self.start_again())
    }

    async fn backups(&self) -> ServerBackups {
        let chosen = Chosen::read(&self.config.paths.data_dir).unwrap_or_default();
        self.sent
            .seen(&self.file, &self.config, chosen.backups.as_ref())
            .await
    }

    async fn send_backups(&self, to: Option<NewBucket>) -> HostrixResult<Kept> {
        if self.file.backups.is_configured() {
            return Err(HostrixError::Conflict(
                "decided in the configuration file of this server, in [backups]".into(),
            ));
        }
        let data = &self.config.paths.data_dir;
        let mut chosen = Chosen::read(data)?;
        let mut kept = Kept::default();
        chosen.backups = match to {
            None => None,
            Some(new) => {
                let s3 = destination::in_order(&new)?;
                let was = chosen.backups.as_ref();
                let same = was.is_some_and(|was| {
                    (&was.s3.endpoint, &was.s3.bucket, &was.s3.prefix)
                        == (&s3.endpoint, &s3.bucket, &s3.prefix)
                });
                let (passphrase, said) = destination::passphrase(&new, was)?;
                destination::tried(&s3, new.mine || same, data).await?;
                // The one of the configuration goes before.
                kept.passphrase = said.filter(|_| self.file.backups.passphrase.is_none());
                Some(ChosenBackups { s3, passphrase })
            }
        };
        self.file.with(&chosen, &self.vars).validate()?;
        chosen.keep(data)?;
        kept.restarts = self.start_again();
        Ok(kept)
    }

    async fn address(&self) -> Address {
        self.placed()
    }

    async fn move_to(&self, name: Option<String>) -> HostrixResult<bool> {
        self.put_at(name).await
    }

    async fn name_applications(&self, domain: Option<String>) -> HostrixResult<bool> {
        self.name_under(domain).await
    }

    async fn back_up(&self) -> HostrixResult<()> {
        self.sent.back_up()
    }
}
