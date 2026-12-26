//! The virtual machines: resources of the kind
//! [`Instance`](super::ResourceKind::Instance), and what runs them.
//!
//! A machine is described by its [`MachineSpec`]: what its owner wants of
//! it, and apart, in [`Seen`], what the control plane last saw. What runs
//! them is a [`Hypervisor`]: QEMU on a server, a provider of servers, the
//! simulator of the tests. HOSTRIX writes none of its own.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::InstanceId;
use serde::{Deserialize, Serialize};

use super::{Capacity, ResourceId, Wire};

/// The most keys a machine is given.
const MAX_KEYS: usize = 20;
/// The longest script of the first start, as the clouds have it.
const MAX_SETUP: usize = 16 * 1024;

/// Whether a machine is to run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Power {
    /// Runs, and starts again with its server.
    #[default]
    On,
    /// Stopped; its disk is kept.
    Off,
}

/// What is particular to a machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineSpec {
    /// The image of the catalogue it was made from.
    pub image: String,
    /// The host its owner chose; none: HOSTRIX chooses, among those that
    /// cost nothing more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Whether it is to run.
    pub power: Power,
    /// The public SSH keys that open it.
    pub keys: Vec<String>,
    /// What it runs at its first start: a script (`#!`) or `#cloud-config`.
    pub setup: String,
    /// How many times it was asked to start again.
    pub restarts: u64,
    /// What was last seen of it.
    pub seen: Seen,
}

/// What the control plane last saw of a machine: never what is wanted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// The host it is on, chosen once: its disk is there.
    pub host: Option<String>,
    /// Whether it runs.
    pub running: bool,
    /// Whether it could not be brought to what is wanted the last time: it
    /// may not run, whatever [`running`](Self::running) says.
    pub down: bool,
    /// What it is given, while that is not yet what was asked.
    pub given: Option<Capacity>,
    /// Where SSH answers, `host:port`.
    pub ssh: Option<String>,
    /// How many of the [`restarts`](MachineSpec::restarts) asked were done.
    pub restarts: u64,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

impl MachineSpec {
    /// Checks what its owner wrote.
    pub fn check(&self) -> HostrixResult<()> {
        if self.keys.len() > MAX_KEYS {
            return Err(HostrixError::invalid(format!(
                "a machine has {MAX_KEYS} SSH keys at most"
            )));
        }
        for key in &self.keys {
            check_key(key)?;
        }
        if self.setup.len() > MAX_SETUP {
            return Err(HostrixError::invalid(format!(
                "the script of the first start has {MAX_SETUP} bytes at most"
            )));
        }
        let known = ["#!", "#cloud-config"];
        if !self.setup.is_empty() && !known.iter().any(|k| self.setup.starts_with(k)) {
            return Err(HostrixError::invalid(
                "the script of the first start begins with `#!` or `#cloud-config`",
            ));
        }
        Ok(())
    }
}

/// One line of `authorized_keys`, without options: they would be obeyed.
fn check_key(key: &str) -> HostrixResult<()> {
    let mut words = key.split(' ');
    let kind = words.next().unwrap_or_default();
    let body = words.next().unwrap_or_default();
    let kinds = ["ssh-", "ecdsa-sha2-", "sk-ssh-", "sk-ecdsa-"];
    let fine = kinds.iter().any(|k| kind.starts_with(k))
        && (40..=4096).contains(&body.len())
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        && !key.chars().any(char::is_control);
    if fine {
        return Ok(());
    }
    let said: String = key.chars().take(20).filter(|c| !c.is_control()).collect();
    Err(HostrixError::invalid(format!(
        "`{said}…` is not a public SSH key: one line, as in a file `.pub`"
    )))
}

/// The checksum of a file, as its publisher gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checksum {
    /// SHA-256, in hexadecimal.
    Sha256(String),
    /// SHA-512, in hexadecimal.
    Sha512(String),
    /// In the list its publisher keeps beside it (`SHA256SUMS`, `CHECKSUM`):
    /// its address, over HTTPS.
    Listed(String),
}

/// An image machines are made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    /// Its name in the catalogue (`debian-13`).
    pub name: String,
    /// Its name for people.
    pub title: String,
    /// The processor it is for (`x86_64`, `aarch64`).
    pub arch: String,
    /// Where it comes from: a disk (qcow2 or raw) with cloud-init.
    pub url: String,
    /// What it must be.
    pub checksum: Checksum,
    /// The user its keys open.
    pub user: String,
    /// The least memory it runs with.
    pub min_memory_mib: u64,
    /// The least disk it takes.
    pub min_disk_mib: u64,
}

/// A machine to make on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachinePlan {
    /// Its identifier, the same on the host.
    pub id: InstanceId,
    /// Its name, which it takes as its host name.
    pub name: String,
    /// What it is made from.
    pub image: Image,
    /// What it is given.
    pub capacity: Capacity,
    /// The public SSH keys that open it.
    pub keys: Vec<String>,
    /// What it runs at its first start.
    pub setup: String,
}

/// How a machine is, on its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineState {
    /// It runs.
    Running,
    /// Stopped, with its host or because it was asked to.
    Stopped,
    /// It was turned off from inside.
    TurnedOff,
    /// It ended without being asked to: why, when it is known.
    Crashed(String),
}

/// A machine there is on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineStatus {
    /// Which one.
    pub id: InstanceId,
    /// How it is.
    pub state: MachineState,
    /// What it was given.
    pub capacity: Capacity,
    /// Where SSH answers, `host:port`.
    pub ssh: Option<String>,
}

/// The disk of a machine as it was, kept beside it on its host: to go back,
/// never a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSnapshot {
    /// Its name, one for each machine.
    pub name: String,
    /// When it was taken.
    pub taken_at: hostrix_core::clock::Timestamp,
}

/// The most disks a machine has beside its own.
pub const MAX_VOLUMES: usize = 4;

/// What is particular to a disk apart from the machines, a resource of the
/// kind [`Volume`](super::ResourceKind::Volume): one of them has it, then
/// another. Its size is its capacity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VolumeSpec {
    /// The machine that is to have it; none: it is kept, on its own.
    pub machine: Option<ResourceId>,
    /// What was last seen of it.
    pub seen: VolumeSeen,
}

/// What the control plane last saw of a disk: never what is wanted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VolumeSeen {
    /// The host it is on, chosen once.
    pub host: Option<String>,
    /// The machine that has it now.
    pub machine: Option<ResourceId>,
    /// Its size, while that is not yet what was asked.
    pub given_mib: Option<u64>,
    /// What it waits for, or why it is not as it should be.
    pub note: Option<String>,
}

/// A disk there is on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeStatus {
    /// Which one.
    pub id: ResourceId,
    /// Its size.
    pub size_mib: u64,
    /// The machine that has it.
    pub machine: Option<InstanceId>,
}

/// A disk given to a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugged {
    /// Which one.
    pub id: ResourceId,
    /// Its name, which the machine reads as its serial number
    /// (`/dev/disk/by-id/virtio-<name>`): 20 characters at most.
    pub name: String,
}

/// What a machine takes of its host at a moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineUse {
    /// Of one processor, in percent: 200 for two that are busy.
    pub cpu_percent: f64,
    /// The seconds of processor since it started.
    pub cpu_secs: f64,
    /// The memory it takes, in bytes: what it touched, freed since or not.
    pub memory_bytes: u64,
    /// What its disk takes beside the image it was made from, which is
    /// shared; its snapshots too, in bytes.
    pub disk_bytes: u64,
}

fn not_here(what: &str) -> HostrixError {
    HostrixError::NotImplemented(format!("the host of this machine {what}"))
}

/// What runs machines, on a host. Each call can be made again: done already,
/// it changes nothing.
#[async_trait]
pub trait Hypervisor: Send + Sync {
    /// What it is, for people (`QEMU 10.0 with KVM`).
    fn about(&self) -> String;

    /// The processor its machines have.
    fn arch(&self) -> String;

    /// Whether it can make a machine from this image.
    fn makes(&self, image: &Image) -> bool {
        image.arch == self.arch()
    }

    /// Whether each of its machines is paid for, to someone else: no machine
    /// goes there without its owner saying so.
    fn paid(&self) -> bool {
        false
    }

    /// Refuses a size its machines cannot have, whatever is left.
    fn allows(&self, _capacity: &Capacity) -> HostrixResult<()> {
        Ok(())
    }

    /// What it gives to machines, all together.
    async fn offers(&self) -> HostrixResult<Capacity>;

    /// The machines there, running or not.
    async fn machines(&self) -> HostrixResult<Vec<MachineStatus>>;

    /// Makes the disk of a machine from its image; it does not run yet.
    async fn prepare(&self, plan: &MachinePlan) -> HostrixResult<()>;

    /// Starts it.
    async fn start(&self, id: InstanceId) -> HostrixResult<()>;

    /// Asks it to stop, as its power button does; cuts it when it still runs
    /// after `grace_secs`.
    async fn stop(&self, id: InstanceId, grace_secs: u64) -> HostrixResult<()>;

    /// Gives it another size, stopped. A disk only grows.
    async fn resize(&self, id: InstanceId, capacity: &Capacity) -> HostrixResult<()>;

    /// Takes it away with its disk and its snapshots, running or not.
    async fn remove(&self, id: InstanceId) -> HostrixResult<()>;

    /// What it takes, measured over about a second; nothing but its disk
    /// when it does not run.
    async fn used(&self, _id: InstanceId) -> HostrixResult<MachineUse> {
        Err(not_here("does not say what it takes: the provider does"))
    }

    /// What its console said after the byte `after`, as far as it is kept,
    /// and the number of its last byte. From the beginning when it said less
    /// than that: it is another one.
    async fn console(&self, _id: InstanceId, _after: u64) -> HostrixResult<(Vec<u8>, u64)> {
        Err(not_here("gives no console: use that of the provider"))
    }

    /// Types on its console.
    async fn type_in(&self, _id: InstanceId, _text: &[u8]) -> HostrixResult<()> {
        Err(not_here("gives no console: use that of the provider"))
    }

    /// Whether its machines have a card for a private network.
    fn wires(&self) -> bool {
        false
    }

    /// Where the frames of the private card of a machine pass, from now on;
    /// asked again, it is there and no longer where it was.
    async fn wire(&self, _id: InstanceId) -> HostrixResult<Arc<dyn Wire>> {
        Err(not_here("gives no private network"))
    }

    /// Plugs the private card of a machine, `to` its network with its
    /// address in it, or unplugs it; for the next time when it does not
    /// run. Plugged elsewhere, it asks for its address again.
    async fn connect(&self, _id: InstanceId, _to: Option<&str>) -> HostrixResult<()> {
        Err(not_here("gives no private network"))
    }

    /// Whether it keeps disks apart from its machines.
    fn keeps_volumes(&self) -> bool {
        false
    }

    /// The disks there, that a machine has them or not.
    async fn volumes(&self) -> HostrixResult<Vec<VolumeStatus>> {
        Ok(Vec::new())
    }

    /// Makes a disk, empty.
    async fn make_volume(&self, _id: ResourceId, _size_mib: u64) -> HostrixResult<()> {
        Err(not_here("keeps no disk apart"))
    }

    /// Makes a disk larger, even while a machine has it.
    async fn grow_volume(&self, _id: ResourceId, _size_mib: u64) -> HostrixResult<()> {
        Err(not_here("keeps no disk apart"))
    }

    /// Takes a disk away with what it holds. A machine has it: a conflict.
    async fn remove_volume(&self, _id: ResourceId) -> HostrixResult<()> {
        Err(not_here("keeps no disk apart"))
    }

    /// Gives a machine these disks and no other, while it runs too: the
    /// ones it no longer has are taken back.
    async fn plug(&self, _id: InstanceId, _volumes: &[Plugged]) -> HostrixResult<()> {
        Err(not_here("keeps no disk apart"))
    }

    /// The snapshots of its disk, the oldest first; `of` a machine, or a
    /// disk apart.
    async fn snapshots(&self, _of: ResourceId) -> HostrixResult<Vec<MachineSnapshot>> {
        Err(not_here("takes no snapshot"))
    }

    /// Takes one, running or not: running, as if its power had been cut
    /// then. One of that name is there already: a conflict. What changes
    /// since is all it takes.
    async fn snapshot(&self, _of: ResourceId, _name: &str) -> HostrixResult<()> {
        Err(not_here("takes no snapshot"))
    }

    /// Puts its disk back as it was, stopped. What it holds since is lost;
    /// the snapshot stays.
    async fn restore(&self, _of: ResourceId, _name: &str) -> HostrixResult<()> {
        Err(not_here("takes no snapshot"))
    }

    /// Lets a snapshot go.
    async fn forget_snapshot(&self, _of: ResourceId, _name: &str) -> HostrixResult<()> {
        Err(not_here("takes no snapshot"))
    }

    /// Whether what its disks hold can be read out, for a copy elsewhere.
    fn gives_copies(&self) -> bool {
        false
    }

    /// Writes in the folder `to` a disk as it was at the snapshot `name`,
    /// and all it takes to have it back, while its machine runs too.
    async fn copy_out(&self, _of: ResourceId, _name: &str, _to: &Path) -> HostrixResult<()> {
        Err(not_here("does not give what its disks hold"))
    }

    /// Puts back what [`copy_out`](Hypervisor::copy_out) wrote, in `from`,
    /// in place of what the disk holds, its snapshots included; made again
    /// when it is no longer there. A machine that runs has it: a conflict.
    async fn copy_in(&self, _of: ResourceId, _from: &Path) -> HostrixResult<()> {
        Err(not_here("does not take back what its disks held"))
    }
}
