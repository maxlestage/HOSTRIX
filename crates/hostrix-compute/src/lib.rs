//! # HOSTRIX compute
//!
//! Virtual machines, for what is not an application: a system of one's own,
//! opened by SSH. HOSTRIX writes no hypervisor: a
//! [`Hypervisor`] runs them (QEMU, [`simulated`] in the tests).
//!
//! - **What is wanted is written, then done.** [`Compute`] writes a
//!   [`MachineSpec`] in the common store of resources, which checks the quota
//!   of the organisation, the key and the version; [`Compute::settle`]
//!   compares it with what the hosts say and brings them to it. Stopped in
//!   the middle, the next round goes on: every call can be made again.
//! - **A disk is never made twice.** The host is written before anything is
//!   made on it. A machine whose disk is gone fails, and says so: it is not
//!   made again, empty, in silence.
//! - **Nothing goes over what a host gives.** Without room, a machine waits,
//!   and says it.
//! - **From a catalogue** ([`catalog`]): the images the distributions
//!   publish, checked.
//! - **Disks apart** ([`NewVolume`]): one machine has them, then another,
//!   without being stopped; they outlive it.
//! - **Copied elsewhere** ([`CopySource`](hostrix_contracts::cloud::CopySource)),
//!   as they are at one moment, while the machines run.
//! - **What costs money is asked for by name**: no machine goes to a
//!   provider of servers ([`hetzner`]) unless its owner said so.

pub mod catalog;
mod console;
mod copies;
pub mod hetzner;
pub mod images;
pub mod launcher;
pub mod moving;
pub mod qemu;
mod qmp;
mod seed;
pub mod simulated;
mod volumes;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

pub use crate::seed::user_data;
pub use crate::volumes::{AskVolume, NewVolume};
pub use hostrix_contracts::cloud::Applied;
use hostrix_contracts::cloud::{
    Capacity, Change, Filter, Hypervisor, Image, MachinePlan, MachineSnapshot, MachineSpec,
    MachineState, MachineStatus, MachineUse, NewResource, Operation, Plugged, Power, Resource,
    ResourceId, ResourceKind, ResourceState, ResourceStore, Seen, VolumeSpec, VolumeStatus,
};
use hostrix_contracts::prelude::*;
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::catalog::Catalog;

/// Between two rounds, when nothing is asked.
const ROUND: Duration = Duration::from_secs(5);
/// How long a machine has to stop by itself.
const GRACE_SECS: u64 = 90;
/// Between two tries of what fails: doubled each time, up to the second.
const WAIT: (Duration, Duration) = (Duration::from_secs(2), Duration::from_secs(300));
/// After this long without a failure, the next one is the first again.
const FORGIVEN: Duration = Duration::from_secs(600);

/// How long something new on a console is waited for.
const CONSOLE_WAIT: Duration = Duration::from_secs(10);
/// How long what is being done to a machine is waited for.
const ALONE_WAIT: Duration = Duration::from_secs(20);
/// The most snapshots of a disk: each may take as much as its disk.
const MAX_SNAPSHOTS: usize = 5;

/// A machine to make.
#[derive(Debug, Clone, Default)]
pub struct NewMachine {
    /// The organisation it belongs to.
    pub organization: Option<OrganizationId>,
    /// Its name, and its host name.
    pub name: String,
    /// The image of the catalogue.
    pub image: String,
    /// What it is given.
    pub capacity: Capacity,
    /// The public SSH keys that open it.
    pub keys: Vec<String>,
    /// What it runs at its first start.
    pub setup: String,
    /// The host it is to be on; none: the one with the most room, among
    /// those that cost nothing more.
    pub host: Option<String>,
}

/// What is asked of a machine there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// To run.
    Start,
    /// To stop; its disk is kept.
    Stop,
    /// To stop then start.
    Restart,
    /// To have another size; one that runs starts again with it.
    Resize(Capacity),
    /// To be tried again, once it failed.
    Retry,
    /// To go away with its disk.
    Remove,
}

/// What failed last of a machine, and when to try again.
#[derive(Debug, Clone, Copy)]
struct Trouble {
    times: u32,
    until: Instant,
}

/// The machines of an installation. A clone is the same one.
#[derive(Clone)]
pub struct Compute(Arc<Inner>);

struct Inner {
    store: Arc<dyn ResourceStore>,
    hosts: BTreeMap<String, Arc<dyn Hypervisor>>,
    catalog: Catalog,
    asked: Notify,
    /// The machines something is being done to, and whether a round passed
    /// them by meanwhile.
    busy: Mutex<HashMap<InstanceId, bool>>,
    troubles: Mutex<HashMap<InstanceId, Trouble>>,
}

impl std::fmt::Debug for Compute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hosts: Vec<&String> = self.0.hosts.keys().collect();
        f.debug_struct("Compute").field("hosts", &hosts).finish()
    }
}

/// A machine something is being done to, until it is dropped.
struct Busy(Arc<Inner>, InstanceId);

impl Drop for Busy {
    fn drop(&mut self) {
        // Something may have been asked of it meanwhile.
        if lock(&self.0.busy).remove(&self.1) == Some(true) {
            self.0.asked.notify_one();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The larger of each measure.
fn most(a: &Capacity, b: &Capacity) -> Capacity {
    Capacity {
        cpu_millis: a.cpu_millis.max(b.cpu_millis),
        memory_mib: a.memory_mib.max(b.memory_mib),
        disk_mib: a.disk_mib.max(b.disk_mib),
        gpus: a.gpus.max(b.gpus),
    }
}

fn instance(resource: &Resource) -> InstanceId {
    InstanceId::from_uuid(*resource.id.as_uuid())
}

/// Refuses the name of the snapshot the copies are made from.
fn reserved(name: &str) -> HostrixResult<()> {
    match name == copies::COPY {
        true => Err(HostrixError::invalid(format!(
            "`{name}` is the snapshot the copies are made from"
        ))),
        false => Ok(()),
    }
}

/// Whether trying again would change nothing.
fn is_final(error: &HostrixError) -> bool {
    matches!(
        error.kind(),
        ErrorKind::InvalidInput | ErrorKind::NotFound | ErrorKind::NotImplemented
    )
}

/// A machine, and what its host says of it.
struct Found {
    resource: Resource,
    spec: MachineSpec,
    status: Option<MachineStatus>,
    /// Whether its host gives less than what is asked of it.
    full: bool,
    /// The disks to give it, when they are not those it has.
    plug: Option<Vec<Plugged>>,
}

/// What the hosts have, at a round.
struct Room {
    /// What each has left, for the hosts that answered.
    free: BTreeMap<String, Capacity>,
    /// Those asked for more than they give.
    full: HashSet<String>,
    there: BTreeMap<String, HostrixResult<Vec<MachineStatus>>>,
    /// The disks apart they keep.
    volumes: BTreeMap<String, HostrixResult<Vec<VolumeStatus>>>,
}

impl Compute {
    /// The machines kept in `store`, on `hosts`, made from `catalog`.
    pub fn new(
        store: Arc<dyn ResourceStore>,
        hosts: impl IntoIterator<Item = (String, Arc<dyn Hypervisor>)>,
        catalog: Catalog,
    ) -> Self {
        Self(Arc::new(Inner {
            store,
            hosts: hosts.into_iter().collect(),
            catalog,
            asked: Notify::new(),
            busy: Mutex::default(),
            troubles: Mutex::default(),
        }))
    }

    /// The images machines are made from here: those a host can run.
    pub fn images(&self) -> Vec<&Image> {
        let made = |image: &&Image| self.0.hosts.values().any(|h| h.makes(image));
        self.0.catalog.all().iter().filter(made).collect()
    }

    /// Whether the machines of the host `name` are paid for; an error when
    /// there is no such host.
    pub fn is_paid(&self, name: &str) -> HostrixResult<bool> {
        let host = self.0.hosts.get(name);
        Ok(host
            .ok_or_else(|| HostrixError::not_found("host", name))?
            .paid())
    }

    /// The hosts: their name, what they are and what they give.
    pub async fn hosts(&self) -> Vec<(String, String, HostrixResult<Capacity>)> {
        let mut hosts = Vec::new();
        for (name, host) in &self.0.hosts {
            // One that does not say what it has gives nothing.
            let offers = match host.machines().await {
                Ok(_) => host.offers().await,
                Err(error) => Err(error),
            };
            hosts.push((name.clone(), host.about(), offers));
        }
        hosts
    }

    /// The machines of an organisation; all of them without one.
    pub async fn list(&self, of: Option<OrganizationId>) -> HostrixResult<Vec<Resource>> {
        let filter = Filter {
            organization: of,
            ..Filter::kind(ResourceKind::Instance)
        };
        self.0.store.list(&filter).await
    }

    /// Makes a machine: written now, there in a moment.
    pub async fn create(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        new: NewMachine,
    ) -> HostrixResult<Applied> {
        self.fits(&new.image, &new.capacity, new.host.as_deref())
            .await?;
        let spec = MachineSpec {
            image: new.image,
            keys: new.keys,
            setup: new.setup,
            host: new.host,
            ..MachineSpec::default()
        };
        let mut resource = NewResource::new(ResourceKind::Instance, new.name)
            .pending()
            .taking(new.capacity)
            .spec(&spec)?;
        resource.organization = new.organization;
        let operation = Operation::create(key, resource).by(by);
        let made = self.0.store.apply(&operation).await?;
        self.0.asked.notify_one();
        Ok(made)
    }

    /// Whether a machine of this image can have this size: enough for the
    /// image, and a host that gives as much, empty: `on`, when it is chosen.
    async fn fits(&self, image: &str, capacity: &Capacity, on: Option<&str>) -> HostrixResult<()> {
        if let Some(name) = on {
            self.is_paid(name)?;
        }
        let mut images = self.0.catalog.named(image).peekable();
        let Some(first) = images.peek() else {
            return Err(HostrixError::not_found("image", image));
        };
        let (memory, disk) = (first.min_memory_mib, first.min_disk_mib);
        if capacity.memory_mib < memory || capacity.disk_mib < disk {
            return Err(HostrixError::invalid(format!(
                "{image} takes {memory} MiB of memory and {disk} MiB of disk at least"
            )));
        }
        if capacity.cpu_millis < 100 {
            return Err(HostrixError::invalid(
                "a machine takes a tenth of a processor at least (100)",
            ));
        }
        let images: Vec<&Image> = images.collect();
        let mut largest = None;
        for (name, host) in &self.0.hosts {
            let may = on.map_or(!host.paid(), |on| on == name);
            if !may || !images.iter().any(|image| host.makes(image)) {
                continue;
            }
            host.allows(capacity)?;
            // One that does not answer now may be large enough.
            let Ok(offers) = host.offers().await else {
                return Ok(());
            };
            if offers.less(capacity).is_some() {
                return Ok(());
            }
            largest = Some(offers);
        }
        Err(match largest {
            Some(offers) => HostrixError::LimitExceeded(format!(
                "no host gives that much: {} thousandths of a processor, {} MiB of memory and {} MiB of disk at most",
                offers.cpu_millis, offers.memory_mib, offers.disk_mib
            )),
            None => match on {
                Some(name) => HostrixError::invalid(format!("{name} does not make {image}")),
                None => HostrixError::Unavailable(format!("no host runs {image}")),
            },
        })
    }

    /// Asks something of a machine; `expect`: the version it was decided on.
    pub async fn ask(
        &self,
        key: impl Into<String>,
        by: Option<UserId>,
        machine: &Resource,
        expect: Option<u64>,
        ask: Ask,
    ) -> HostrixResult<Applied> {
        let id = machine.id;
        // Without a version given, it is still the one read here: what is
        // written replaces all of what it was.
        let expect = Some(expect.unwrap_or(machine.version));
        let mut spec: MachineSpec = machine.spec()?;
        let mut capacity = None;
        let moved = |to| Change::Move { id, expect, to };
        let change = match ask {
            Ask::Remove => Some(moved(ResourceState::Deleting)),
            Ask::Retry => Some(moved(ResourceState::Pending)),
            _ if machine.state == ResourceState::Failed => {
                return Err(HostrixError::Conflict(format!(
                    "`{}` failed: try it again, or remove it",
                    machine.name
                )));
            }
            Ask::Start => {
                spec.power = Power::On;
                None
            }
            Ask::Stop => {
                spec.power = Power::Off;
                None
            }
            Ask::Restart if spec.power == Power::Off => {
                return Err(HostrixError::Conflict(format!(
                    "`{}` is stopped: start it",
                    machine.name
                )));
            }
            Ask::Restart => {
                spec.restarts += 1;
                None
            }
            Ask::Resize(wanted) => {
                let on = spec.seen.host.as_deref().or(spec.host.as_deref());
                self.fits(&spec.image, &wanted, on).await?;
                if wanted.disk_mib < machine.capacity.disk_mib {
                    return Err(HostrixError::invalid(format!(
                        "a disk only grows: it has {} MiB",
                        machine.capacity.disk_mib
                    )));
                }
                capacity = Some(wanted);
                None
            }
        };
        let change = match change {
            Some(change) => change,
            None => Change::Update {
                id,
                expect,
                spec: Some(written(&spec)?),
                capacity,
            },
        };
        let done = self
            .0
            .store
            .apply(&Operation::new(key, change).by(by))
            .await?;
        // Asked by someone: at once, whatever failed before.
        lock(&self.0.troubles).remove(&instance(machine));
        self.0.asked.notify_one();
        Ok(done)
    }

    /// The host of a machine, or of a disk, that is there, and its
    /// identifier.
    fn on(&self, machine: &Resource) -> HostrixResult<(&Arc<dyn Hypervisor>, InstanceId)> {
        let host = match machine.kind() {
            ResourceKind::Volume => machine.spec::<VolumeSpec>()?.seen.host,
            _ => machine.spec::<MachineSpec>()?.seen.host,
        };
        let host = host.as_ref().ok_or_else(|| {
            HostrixError::Conflict(format!("`{}` is not there yet", machine.name))
        })?;
        let host = self.0.hosts.get(host);
        let host = host.ok_or_else(|| {
            HostrixError::Unavailable(format!("the host of `{}` is not there", machine.name))
        })?;
        Ok((host, instance(machine)))
    }

    /// What a machine takes of its host now.
    pub async fn used(&self, machine: &Resource) -> HostrixResult<MachineUse> {
        let (host, id) = self.on(machine)?;
        host.used(id).await
    }

    /// What the console of a machine said after the byte `after`, waited
    /// for a while when there is nothing yet, and from where to go on.
    pub async fn console(&self, machine: &Resource, after: u64) -> HostrixResult<(String, u64)> {
        let (host, id) = self.on(machine)?;
        let end = Instant::now() + CONSOLE_WAIT;
        loop {
            let (said, last) = host.console(id, after).await?;
            let (text, read) = console::plain(&said);
            let next = last - (said.len() - read) as u64;
            // Another console than the one read so far: it is told too.
            if !text.is_empty() || last < after || Instant::now() >= end {
                return Ok((text, next));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Types on the console of a machine.
    pub async fn type_in(&self, machine: &Resource, text: &str) -> HostrixResult<()> {
        if text.len() > 4096 {
            return Err(HostrixError::invalid(
                "4096 bytes are typed at once, at most",
            ));
        }
        let (host, id) = self.on(machine)?;
        host.type_in(id, text.as_bytes()).await
    }

    /// The snapshots of a machine, or of a disk, the oldest first.
    pub async fn snapshots(&self, of: &Resource) -> HostrixResult<Vec<MachineSnapshot>> {
        let (host, _) = self.on(of)?;
        let mut all = host.snapshots(of.id).await?;
        all.retain(|snapshot| snapshot.name != copies::COPY);
        Ok(all)
    }

    /// Nothing else is done to the machine meanwhile.
    async fn alone(&self, id: InstanceId) -> HostrixResult<Busy> {
        let end = Instant::now() + ALONE_WAIT;
        loop {
            if let Some(busy) = self.take(id) {
                return Ok(busy);
            }
            if Instant::now() >= end {
                return Err(HostrixError::Conflict(
                    "something is being done to it: try again in a moment".into(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Keeps the disk of a machine, or a disk, as it is now, under `name`.
    pub async fn snapshot(&self, of: &Resource, name: &str) -> HostrixResult<()> {
        let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        // A number would be read as the one QEMU gives them.
        let fine = name.len() <= 40
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name.bytes().all(word);
        if !fine {
            return Err(HostrixError::invalid(
                "a snapshot is named with lower-case letters, digits and dashes, a letter first, 40 at most",
            ));
        }
        reserved(name)?;
        let (host, id) = self.on(of)?;
        let _busy = self.alone(id).await?;
        if self.snapshots(of).await?.len() >= MAX_SNAPSHOTS {
            return Err(HostrixError::LimitExceeded(format!(
                "a disk has {MAX_SNAPSHOTS} snapshots at most: let one go"
            )));
        }
        host.snapshot(of.id, name).await
    }

    /// Puts the disk of a machine back as it was, and starts it again when
    /// it is to run. What it holds since is lost. A disk apart: its machine
    /// is to be stopped, or without it.
    pub async fn restore(&self, machine: &Resource, name: &str) -> HostrixResult<()> {
        reserved(name)?;
        let (host, id) = self.on(machine)?;
        let _busy = self.alone(id).await?;
        // Before it is cut.
        if !host
            .snapshots(machine.id)
            .await?
            .iter()
            .any(|s| s.name == name)
        {
            return Err(HostrixError::not_found("snapshot", name));
        }
        if machine.kind() == ResourceKind::Volume {
            return host.restore(machine.id, name).await;
        }
        // What it would write as it stops goes away with the rest.
        host.stop(id, 0).await?;
        host.restore(machine.id, name).await?;
        let spec: MachineSpec = self.0.store.get(machine.id).await?.spec()?;
        if spec.power == Power::On {
            host.start(id).await?;
        }
        Ok(())
    }

    /// Lets a snapshot go.
    pub async fn forget_snapshot(&self, of: &Resource, name: &str) -> HostrixResult<()> {
        reserved(name)?;
        let (host, id) = self.on(of)?;
        let _busy = self.alone(id).await?;
        host.forget_snapshot(of.id, name).await
    }

    /// Brings the machines to what is wanted, again and again, until `stop`.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut doing = JoinSet::new();
        let mut said = false;
        while !*stop.borrow() {
            match self.round(&mut doing).await {
                Ok(()) => said = false,
                Err(error) if !said => {
                    said = true;
                    tracing::warn!(%error, "the machines are not looked after for now");
                }
                Err(_) => {}
            }
            while doing.try_join_next().is_some() {}
            tokio::select! {
                () = self.0.asked.notified() => {}
                () = tokio::time::sleep(ROUND) => {}
                changed = stop.changed() => if changed.is_err() { break },
            }
        }
        // What is being done can be done again: it is not waited for.
    }

    /// One round, until everything it began is done.
    pub async fn settle(&self) -> HostrixResult<()> {
        let mut doing = JoinSet::new();
        self.round(&mut doing).await?;
        while doing.join_next().await.is_some() {}
        Ok(())
    }

    /// Begins, in `doing`, what is to be done to the machines nothing is
    /// done to yet.
    async fn round(&self, doing: &mut JoinSet<()>) -> HostrixResult<()> {
        let machines = self.list(None).await?;
        let volumes = self.volumes(None).await?;
        let mut room = self.room(&machines, &volumes).await;
        self.round_volumes(&volumes, &machines, &mut room, doing)
            .await;
        for resource in machines {
            let id = instance(&resource);
            let quiet = lock(&self.0.troubles)
                .get(&id)
                .is_some_and(|t| t.until > Instant::now());
            if quiet {
                continue;
            }
            let Some(busy) = self.take(id) else { continue };
            let Some((host, mut found)) = self.found(resource, &mut room).await else {
                continue;
            };
            let on = found.spec.seen.host.as_ref();
            if let Some(Ok(there)) = on.and_then(|on| room.volumes.get(on)) {
                found.plug = volumes::to_plug(found.resource.id, &volumes, there);
            }
            let this = self.clone();
            doing.spawn(async move {
                let _busy = busy;
                this.care(host, found).await;
            });
        }
        Ok(())
    }

    /// Takes a machine to do something to it, alone.
    fn take(&self, id: InstanceId) -> Option<Busy> {
        let mut busy = lock(&self.0.busy);
        if let Some(passed) = busy.get_mut(&id) {
            *passed = true;
            return None;
        }
        busy.insert(id, false);
        Some(Busy(Arc::clone(&self.0), id))
    }

    /// What each host has, and has left beside `machines` and `volumes`.
    async fn room(&self, machines: &[Resource], volumes: &[Resource]) -> Room {
        let mut room = Room {
            free: BTreeMap::new(),
            full: HashSet::new(),
            there: BTreeMap::new(),
            volumes: BTreeMap::new(),
        };
        let specs = machines.iter().filter_map(|m| m.spec::<MachineSpec>().ok());
        let mut on: Vec<Option<String>> = specs.map(|spec| spec.seen.host.or(spec.host)).collect();
        on.extend(volumes.iter().map(volumes::host_of));
        for (name, host) in &self.0.hosts {
            // One nobody asks for is left alone: to ask it is a call to a
            // provider, which counts them.
            let asked = on
                .iter()
                .any(|on| on.as_ref().map_or(!host.paid(), |on| on == name));
            if !asked {
                continue;
            }
            let there = host.machines().await;
            let disks = host.volumes().await;
            if let (Ok(there), Ok(disks), Ok(offers)) = (&there, &disks, host.offers().await) {
                let mut free = offers;
                for machine in machines {
                    let on = machine.spec::<MachineSpec>().ok().and_then(|s| s.seen.host);
                    if on.as_ref() != Some(name) {
                        continue;
                    }
                    let status = there.iter().find(|s| s.id == instance(machine));
                    let has = status.map(|s| s.capacity).unwrap_or_default();
                    // Until its new size is there, both count.
                    let takes = most(&has, &machine.capacity);
                    if free.less(&takes).is_none() {
                        room.full.insert(name.clone());
                    }
                    free = free.beyond(&takes);
                }
                for volume in volumes {
                    if volumes::host_of(volume).as_ref() != Some(name) {
                        continue;
                    }
                    let takes = volumes::takes(volume, disks);
                    if free.less(&takes).is_none() {
                        room.full.insert(name.clone());
                    }
                    free = free.beyond(&takes);
                }
                room.free.insert(name.clone(), free);
            }
            room.volumes.insert(name.clone(), disks);
            room.there.insert(name.clone(), there);
        }
        room
    }

    /// The host of a machine, chosen now when it has none, and what it says
    /// of it. None: nothing can be done for now; it was said why.
    async fn found(
        &self,
        resource: Resource,
        room: &mut Room,
    ) -> Option<(Arc<dyn Hypervisor>, Found)> {
        let id = resource.id;
        let mut spec: MachineSpec = match resource.spec() {
            Ok(spec) => spec,
            Err(error) => {
                tracing::error!(%id, %error, "a machine does not read");
                return None;
            }
        };
        let name = match spec.seen.host.clone() {
            Some(name) => name,
            None if resource.state == ResourceState::Deleting => {
                self.forget(id).await;
                return None;
            }
            None if resource.state == ResourceState::Failed => return None,
            None => {
                let name = self.place(&resource, &spec, room).await?;
                spec.seen.host = Some(name.clone());
                name
            }
        };
        let unreachable = |why: String| async move {
            let note = |seen: &mut Seen| seen.note = Some(why.clone());
            self.say(id, note, Some(ResourceState::Unreachable)).await;
        };
        let Some(host) = self.0.hosts.get(&name) else {
            unreachable(format!("it is on {name}, which is not one of the hosts")).await;
            return None;
        };
        match room.there.get(&name) {
            Some(Ok(there)) => {
                let status = there.iter().find(|s| s.id == instance(&resource)).cloned();
                let found = Found {
                    resource,
                    spec,
                    status,
                    full: room.full.contains(&name),
                    plug: None,
                };
                Some((Arc::clone(host), found))
            }
            Some(Err(error)) => {
                unreachable(format!("{name}: {error}")).await;
                None
            }
            None => None,
        }
    }

    /// Chooses the host of a machine, the one with the most memory left, and
    /// writes it before anything is made there.
    async fn place(
        &self,
        resource: &Resource,
        spec: &MachineSpec,
        room: &mut Room,
    ) -> Option<String> {
        let runs = |name: &String| {
            let Some(host) = self.0.hosts.get(name) else {
                return false;
            };
            spec.host.as_ref().map_or(!host.paid(), |on| on == name)
                && self
                    .0
                    .catalog
                    .named(&spec.image)
                    .any(|image| host.makes(image))
        };
        let fits = room.free.iter().filter_map(|(name, free)| {
            let left = free.less(&resource.capacity).filter(|_| runs(name))?;
            Some((left.memory_mib, name.clone(), left))
        });
        let Some((_, name, left)) = fits.max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1))) else {
            let none = self.0.catalog.named(&spec.image).next().is_none();
            let (why, to) = if none {
                let why = format!("the image {} is no longer in the catalogue", spec.image);
                (why, Some(ResourceState::Failed))
            } else {
                let why = match &spec.host {
                    None => "no host has room for it: it waits".to_owned(),
                    Some(name) => match room.there.get(name) {
                        Some(Err(error)) => format!("{name}: {error}"),
                        Some(Ok(_)) => format!("{name} has no room for it: it waits"),
                        None => format!("it is to be on {name}, which is not one of the hosts"),
                    },
                };
                (why, None)
            };
            let note = |seen: &mut Seen| seen.note = Some(why.clone());
            self.say(resource.id, note, to).await;
            return None;
        };
        let chosen = |seen: &mut Seen| {
            seen.host = Some(name.clone());
            seen.note = None;
        };
        if !self.say(resource.id, chosen, None).await {
            return None;
        }
        room.free.insert(name.clone(), left);
        Some(name)
    }

    /// Brings one machine to what is wanted, and writes what it became.
    async fn care(&self, host: Arc<dyn Hypervisor>, found: Found) {
        let resource = &found.resource;
        let (id, machine) = (resource.id, instance(resource));
        if resource.state == ResourceState::Deleting {
            match host.remove(machine).await {
                Ok(()) => self.forget(id).await,
                Err(error) => {
                    self.trouble(machine);
                    tracing::warn!(machine = %resource.name, %error, "not removed: tried again");
                }
            }
            return;
        }
        if resource.state == ResourceState::Failed {
            return;
        }
        let new = resource.state == ResourceState::Pending;
        let given = found.status.as_ref().map(|status| status.capacity);
        let given = given.filter(|given| *given != resource.capacity);
        match self.bring(host.as_ref(), &found).await {
            Ok(did) => {
                self.recovered(machine);
                let state = match did.note {
                    Some(_) if did.wrong => ResourceState::Degraded,
                    _ => ResourceState::Active,
                };
                let note = |seen: &mut Seen| {
                    seen.running = did.running;
                    seen.down = false;
                    seen.given = given.filter(|_| did.waits);
                    seen.ssh.clone_from(&did.ssh);
                    seen.restarts = seen.restarts.max(did.restarts);
                    seen.note.clone_from(&did.note);
                };
                if did.off {
                    self.turned_off(id).await;
                }
                self.say(id, note, Some(state)).await;
            }
            Err(error) => {
                let state = if is_final(&error) && (new || found.status.is_none()) {
                    Some(ResourceState::Failed)
                } else {
                    self.trouble(machine);
                    (!new).then_some(ResourceState::Degraded)
                };
                tracing::warn!(machine = %resource.name, %error, "a machine is not as asked");
                let why = error.to_string();
                let note = |seen: &mut Seen| {
                    seen.note = Some(why.clone());
                    seen.down = true;
                    seen.given = given;
                };
                self.say(id, note, state).await;
            }
        }
    }

    async fn bring(&self, host: &dyn Hypervisor, found: &Found) -> HostrixResult<Did> {
        let (resource, spec) = (&found.resource, &found.spec);
        let id = instance(resource);
        let mut did = Did {
            restarts: spec.restarts,
            ..Did::default()
        };
        let mut running = false;
        match &found.status {
            None if resource.state == ResourceState::Pending => {
                let mut images = self.0.catalog.named(&spec.image);
                let image = images.find(|image| host.makes(image));
                let image = image.ok_or_else(|| HostrixError::not_found("image", &spec.image))?;
                let plan = MachinePlan {
                    id,
                    name: resource.name.clone(),
                    image: image.clone(),
                    capacity: resource.capacity,
                    keys: spec.keys.clone(),
                    setup: spec.setup.clone(),
                };
                host.prepare(&plan).await?;
            }
            // Never made again, empty, without being asked to. Looked at
            // twice: what is said now is said for good.
            None => {
                if host.machines().await?.iter().any(|m| m.id == id) {
                    return Err(HostrixError::Unavailable(
                        "its host no longer had it, then had it again".into(),
                    ));
                }
                return Err(HostrixError::not_found(
                    "disk",
                    format!("{} is no longer on its host", resource.name),
                ));
            }
            Some(status) => {
                did.ssh.clone_from(&status.ssh);
                match &status.state {
                    MachineState::Running => running = true,
                    MachineState::Stopped => {}
                    // It is off because someone inside said so.
                    MachineState::TurnedOff => {
                        did.off = spec.seen.running && spec.power == Power::On;
                        if did.off || spec.power == Power::Off {
                            did.note = Some("turned off from inside".to_owned());
                        }
                        if did.off {
                            return Ok(did);
                        }
                    }
                    MachineState::Crashed(why) => {
                        did.wrong = true;
                        did.note = Some(format!("it ended by itself ({why}): started again"));
                        self.trouble(id);
                    }
                }
                let again = spec.restarts > spec.seen.restarts;
                let mut other = status.capacity != resource.capacity;
                let more = resource.capacity.beyond(&status.capacity);
                if other && found.full && more != Capacity::default() {
                    other = false;
                    did.waits = true;
                    did.wrong = true;
                    did.note = Some("its host has no room for its new size: it waits".to_owned());
                }
                if running && (again || other || spec.power == Power::Off) {
                    host.stop(id, GRACE_SECS).await?;
                    running = false;
                }
                if other {
                    host.resize(id, &resource.capacity).await?;
                }
            }
        }
        if let Some(volumes) = &found.plug {
            match host.plug(id, volumes).await {
                // It has them now: they are told of it.
                Ok(()) => self.0.asked.notify_one(),
                // It works on with those it has. It would not start without
                // one it is to have.
                Err(error) if running => {
                    did.wrong = true;
                    did.note = Some(format!("its disks: {error}"));
                    self.trouble(id);
                }
                Err(error) => return Err(error),
            }
        }
        if spec.power == Power::On && !running {
            host.start(id).await?;
            running = true;
        }
        did.running = running;
        if did.ssh.is_none() {
            let all = host.machines().await?;
            did.ssh = all.into_iter().find(|m| m.id == id).and_then(|m| m.ssh);
        }
        Ok(did)
    }

    /// Notes that something failed: the next try is later each time.
    fn trouble(&self, id: InstanceId) {
        let mut troubles = lock(&self.0.troubles);
        let times = troubles.get(&id).map_or(0, |t| t.times);
        let wait = WAIT.0.saturating_mul(1 << times.min(10)).min(WAIT.1);
        let trouble = Trouble {
            times: times + 1,
            until: Instant::now() + wait,
        };
        troubles.insert(id, trouble);
    }

    /// Forgets the troubles of a machine that has gone well for long.
    fn recovered(&self, id: InstanceId) {
        let mut troubles = lock(&self.0.troubles);
        if troubles
            .get(&id)
            .is_some_and(|t| t.until + FORGIVEN < Instant::now())
        {
            troubles.remove(&id);
        }
    }

    /// It was turned off from inside: that is what is wanted now.
    async fn turned_off(&self, id: ResourceId) {
        let off = |spec: &mut MachineSpec| spec.power = Power::Off;
        self.write(id, off, None).await;
    }

    /// Writes what was seen of a machine, when it changed, and the state it
    /// goes to, when it may. False: it was not written.
    async fn say(
        &self,
        id: ResourceId,
        note: impl Fn(&mut Seen),
        to: Option<ResourceState>,
    ) -> bool {
        let seen = |spec: &mut MachineSpec| note(&mut spec.seen);
        self.write(id, seen, to).await
    }

    async fn write<S: Spec>(
        &self,
        id: ResourceId,
        change: impl Fn(&mut S),
        to: Option<ResourceState>,
    ) -> bool {
        // Its owner may write at the same time: what they wanted stays.
        for _ in 0..5 {
            match self.write_once(id, &change, to).await {
                Ok(()) => return true,
                Err(HostrixError::Conflict(_)) => {}
                Err(HostrixError::NotFound { .. }) => return false,
                Err(error) => {
                    tracing::warn!(%id, %error, "what was seen of it is not written");
                    return false;
                }
            }
        }
        false
    }

    async fn write_once<S: Spec>(
        &self,
        id: ResourceId,
        change: impl Fn(&mut S),
        to: Option<ResourceState>,
    ) -> HostrixResult<()> {
        let mut now = self.0.store.get(id).await?;
        if now.state == ResourceState::Deleting {
            return Ok(());
        }
        let before: S = now.spec()?;
        let mut after = before.clone();
        change(&mut after);
        if after != before {
            let change = Change::Update {
                id,
                expect: Some(now.version),
                spec: Some(written(&after)?),
                capacity: None,
            };
            now = self.0.store.apply(&own(change)).await?.resource;
        }
        if let Some(to) = to
            && now.state.may_become(to)
        {
            let change = Change::Move {
                id,
                expect: Some(now.version),
                to,
            };
            self.0.store.apply(&own(change)).await?;
        }
        Ok(())
    }

    async fn forget(&self, id: ResourceId) {
        let remove = Change::Remove { id, expect: None };
        match self.0.store.apply(&own(remove)).await {
            Ok(gone) => {
                lock(&self.0.troubles).remove(&instance(&gone.resource));
                tracing::info!(%id, name = %gone.resource.name, "removed");
            }
            Err(HostrixError::NotFound { .. }) => {}
            Err(error) => tracing::warn!(%id, %error, "what is gone is still listed"),
        }
    }
}

/// What a round did to a machine.
#[derive(Debug, Default)]
struct Did {
    running: bool,
    ssh: Option<String>,
    restarts: u64,
    note: Option<String>,
    /// Whether the note is of something wrong.
    wrong: bool,
    /// Turned off from inside.
    off: bool,
    /// Whether it waits for room to have its new size.
    waits: bool,
}

/// An operation of HOSTRIX itself, asked once.
fn own(change: Change) -> Operation {
    Operation::new(format!("once:{}", TaskId::new()), change)
}

/// What is written of a machine, or of a disk.
trait Spec: Clone + PartialEq + Serialize + DeserializeOwned {}
impl<S: Clone + PartialEq + Serialize + DeserializeOwned> Spec for S {}

fn written(spec: &impl Spec) -> HostrixResult<serde_json::Value> {
    serde_json::to_value(spec).map_err(|e| HostrixError::other(format!("writing it: {e}")))
}
