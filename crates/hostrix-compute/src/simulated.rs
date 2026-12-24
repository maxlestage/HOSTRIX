//! A host whose machines are only told: what the tests and a try without a
//! virtual machine use. It has the same rules as a real one, and does what
//! it is told to do wrong.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::cloud::{
    COPY_DISK, Capacity, Hypervisor, MachinePlan, MachineSnapshot, MachineState, MachineStatus,
    MachineUse, Plugged, ResourceId, ResourceKind, VolumeStatus, Wire,
};
use hostrix_contracts::prelude::*;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// A host in memory. A clone is the same one.
#[derive(Clone)]
pub struct SimulatedHost {
    offers: Capacity,
    paid: bool,
    kept: Arc<Mutex<Kept>>,
}

#[derive(Default)]
struct Kept {
    machines: BTreeMap<InstanceId, MachineStatus>,
    plans: BTreeMap<InstanceId, MachinePlan>,
    calls: Vec<String>,
    /// What the next calls answer, by their name.
    wrong: BTreeMap<String, Vec<HostrixError>>,
    said: BTreeMap<InstanceId, Vec<u8>>,
    snapshots: BTreeMap<ResourceId, Vec<MachineSnapshot>>,
    volumes: BTreeMap<ResourceId, VolumeStatus>,
    plugged: BTreeMap<InstanceId, Vec<Plugged>>,
    /// What the disks hold, and held at their snapshots.
    disks: BTreeMap<ResourceId, Vec<u8>>,
    held: BTreeMap<(ResourceId, String), Vec<u8>>,
    /// The private cards: what each is plugged in, and its machine's end.
    networks: BTreeMap<InstanceId, String>,
    cards: BTreeMap<InstanceId, SimulatedCard>,
    slow: Duration,
    next_port: u16,
}

/// The end of a private card that the machine has.
#[derive(Debug)]
pub struct SimulatedCard {
    /// What it sends.
    pub sends: UnboundedSender<Vec<u8>>,
    /// What it receives.
    pub receives: UnboundedReceiver<Vec<u8>>,
}

struct SimulatedWire {
    sends: UnboundedSender<Vec<u8>>,
    receives: tokio::sync::Mutex<UnboundedReceiver<Vec<u8>>>,
}

#[async_trait]
impl Wire for SimulatedWire {
    async fn receive(&self, frame: &mut Vec<u8>) -> std::io::Result<()> {
        match self.receives.lock().await.recv().await {
            Some(sent) => *frame = sent,
            None => std::future::pending().await,
        }
        Ok(())
    }

    fn send(&self, frame: &[u8]) {
        let _ = self.sends.send(frame.to_vec());
    }

    /// Its machine is no more, or has another one.
    fn is_there(&self) -> bool {
        !self.sends.is_closed()
    }
}

impl SimulatedHost {
    /// A host that gives `offers` to machines.
    pub fn new(offers: Capacity) -> Self {
        Self {
            offers,
            paid: false,
            kept: Arc::default(),
        }
    }

    /// The same, whose machines are paid for.
    pub fn costly(mut self) -> Self {
        self.paid = true;
        self
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next call of `what` fails with `error`.
    pub fn fail(&self, what: &str, error: HostrixError) {
        let mut kept = self.kept();
        kept.wrong.entry(what.to_owned()).or_default().push(error);
    }

    /// Each call takes this long.
    pub fn slow(&self, by: Duration) {
        self.kept().slow = by;
    }

    /// What was asked of it, in order (`start web`).
    pub fn calls(&self) -> Vec<String> {
        self.kept().calls.clone()
    }

    /// What a machine was made with.
    pub fn plan(&self, id: InstanceId) -> Option<MachinePlan> {
        self.kept().plans.get(&id).cloned()
    }

    /// The names of the disks a machine has.
    pub fn plugged(&self, id: InstanceId) -> Vec<String> {
        let kept = self.kept();
        let all = kept.plugged.get(&id).into_iter().flatten();
        all.map(|volume| volume.name.clone()).collect()
    }

    /// What the private card of a machine is plugged in.
    pub fn network(&self, id: InstanceId) -> Option<String> {
        self.kept().networks.get(&id).cloned()
    }

    /// The end a machine has of its private card; taken once.
    pub fn card(&self, id: InstanceId) -> Option<SimulatedCard> {
        self.kept().cards.remove(&id)
    }

    /// Something is written on a disk, in place of what it holds.
    pub fn writes(&self, disk: ResourceId, what: &[u8]) {
        self.kept().disks.insert(disk, what.to_vec());
    }

    /// What a disk holds.
    pub fn holds(&self, disk: ResourceId) -> Vec<u8> {
        self.kept().disks.get(&disk).cloned().unwrap_or_default()
    }

    /// The names of the snapshots there are of a disk.
    pub fn snapshots_of(&self, disk: ResourceId) -> Vec<String> {
        let kept = self.kept();
        let all = kept.snapshots.get(&disk).into_iter().flatten();
        all.map(|snapshot| snapshot.name.clone()).collect()
    }

    /// Whether a machine runs.
    pub fn runs(&self, id: InstanceId) -> bool {
        let kept = self.kept();
        let machine = kept.machines.get(&id);
        machine.is_some_and(|machine| machine.state == MachineState::Running)
    }

    /// The machine says `text` on its console.
    pub fn says(&self, id: InstanceId, text: &str) {
        let mut kept = self.kept();
        kept.said.entry(id).or_default().extend(text.as_bytes());
    }

    /// The machine becomes `state` by itself.
    pub fn becomes(&self, id: InstanceId, state: MachineState) {
        if let Some(machine) = self.kept().machines.get_mut(&id) {
            machine.state = state;
        }
    }

    /// The host starts again: nothing runs on it any more.
    pub fn reboot(&self) {
        for machine in self.kept().machines.values_mut() {
            if machine.state == MachineState::Running {
                machine.state = MachineState::Stopped;
            }
        }
    }

    /// Everything on it is lost.
    pub fn wipe(&self) {
        let mut kept = self.kept();
        kept.machines.clear();
        kept.volumes.clear();
        kept.snapshots.clear();
        kept.plugged.clear();
        kept.disks.clear();
    }

    async fn call(&self, what: &str, id: InstanceId) -> HostrixResult<()> {
        let name = self.plan(id).map(|plan| plan.name);
        self.call_on(what, name.unwrap_or_default()).await
    }

    async fn call_of(&self, what: &str, of: ResourceId) -> HostrixResult<()> {
        let machine = InstanceId::from_uuid(*of.as_uuid());
        let name = self.plan(machine).map(|plan| plan.name);
        self.call_on(what, name.unwrap_or_else(|| of.to_string()))
            .await
    }

    async fn call_on(&self, what: &str, name: String) -> HostrixResult<()> {
        let slow = {
            let mut kept = self.kept();
            kept.calls.push(format!("{what} {name}"));
            if let Some(errors) = kept.wrong.get_mut(what)
                && !errors.is_empty()
            {
                return Err(errors.remove(0));
            }
            kept.slow
        };
        if !slow.is_zero() {
            tokio::time::sleep(slow).await;
        }
        Ok(())
    }

    fn change<T>(
        &self,
        id: InstanceId,
        f: impl FnOnce(&mut MachineStatus) -> HostrixResult<T>,
    ) -> HostrixResult<T> {
        let mut kept = self.kept();
        let machine = kept.machines.get_mut(&id);
        f(machine.ok_or_else(|| HostrixError::not_found("machine", id))?)
    }
}

#[async_trait]
impl Hypervisor for SimulatedHost {
    fn about(&self) -> String {
        "simulated".into()
    }

    fn arch(&self) -> String {
        "x86_64".into()
    }

    fn paid(&self) -> bool {
        self.paid
    }

    async fn offers(&self) -> HostrixResult<Capacity> {
        Ok(self.offers)
    }

    async fn machines(&self) -> HostrixResult<Vec<MachineStatus>> {
        let mut kept = self.kept();
        if let Some(errors) = kept.wrong.get_mut("machines")
            && !errors.is_empty()
        {
            return Err(errors.remove(0));
        }
        Ok(kept.machines.values().cloned().collect())
    }

    async fn prepare(&self, plan: &MachinePlan) -> HostrixResult<()> {
        self.kept().plans.insert(plan.id, plan.clone());
        self.call("prepare", plan.id).await?;
        let mut kept = self.kept();
        kept.next_port += 1;
        let port = 2200 + kept.next_port;
        kept.machines.entry(plan.id).or_insert(MachineStatus {
            id: plan.id,
            state: MachineState::Stopped,
            capacity: plan.capacity,
            ssh: Some(format!("127.0.0.1:{port}")),
        });
        Ok(())
    }

    async fn start(&self, id: InstanceId) -> HostrixResult<()> {
        self.call("start", id).await?;
        self.change(id, |machine| {
            machine.state = MachineState::Running;
            Ok(())
        })
    }

    async fn stop(&self, id: InstanceId, _grace_secs: u64) -> HostrixResult<()> {
        self.call("stop", id).await?;
        self.change(id, |machine| {
            machine.state = MachineState::Stopped;
            Ok(())
        })
    }

    async fn resize(&self, id: InstanceId, capacity: &Capacity) -> HostrixResult<()> {
        self.call("resize", id).await?;
        self.change(id, |machine| {
            if machine.state == MachineState::Running {
                return Err(HostrixError::Conflict("it runs: stop it first".into()));
            }
            if capacity.disk_mib < machine.capacity.disk_mib {
                return Err(HostrixError::invalid("a disk only grows"));
            }
            machine.capacity = *capacity;
            Ok(())
        })
    }

    async fn remove(&self, id: InstanceId) -> HostrixResult<()> {
        self.call("remove", id).await?;
        let mut kept = self.kept();
        kept.machines.remove(&id);
        kept.snapshots.remove(&id.into());
        kept.plugged.remove(&id);
        kept.networks.remove(&id);
        kept.cards.remove(&id);
        Ok(())
    }

    fn wires(&self) -> bool {
        !self.paid
    }

    async fn wire(&self, id: InstanceId) -> HostrixResult<Arc<dyn Wire>> {
        self.change(id, |_| Ok(()))?;
        self.call("wire", id).await?;
        let (to_network, from_machine) = unbounded_channel();
        let (to_machine, from_network) = unbounded_channel();
        let card = SimulatedCard {
            sends: to_network,
            receives: from_network,
        };
        self.kept().cards.insert(id, card);
        Ok(Arc::new(SimulatedWire {
            sends: to_machine,
            receives: tokio::sync::Mutex::new(from_machine),
        }))
    }

    async fn connect(&self, id: InstanceId, to: Option<&str>) -> HostrixResult<()> {
        self.change(id, |_| Ok(()))?;
        if self.network(id).as_deref() == to {
            return Ok(());
        }
        self.call("connect", id).await?;
        let mut kept = self.kept();
        match to {
            Some(to) => kept.networks.insert(id, to.to_owned()),
            None => kept.networks.remove(&id),
        };
        Ok(())
    }

    async fn used(&self, id: InstanceId) -> HostrixResult<MachineUse> {
        let kept = self.kept();
        let machine = kept.machines.get(&id);
        let runs = machine.is_some_and(|m| m.state == MachineState::Running);
        Ok(MachineUse {
            cpu_percent: if runs { 50.0 } else { 0.0 },
            cpu_secs: if runs { 10.0 } else { 0.0 },
            memory_bytes: if runs { 256 << 20 } else { 0 },
            disk_bytes: 1 << 30,
        })
    }

    async fn console(&self, id: InstanceId, after: u64) -> HostrixResult<(Vec<u8>, u64)> {
        let said = self.kept().said.get(&id).cloned().unwrap_or_default();
        let from = usize::try_from(after).unwrap_or(usize::MAX);
        let new = said.get(from..).unwrap_or(&said).to_vec();
        Ok((new, said.len() as u64))
    }

    /// It is said again, as a terminal does.
    async fn type_in(&self, id: InstanceId, text: &[u8]) -> HostrixResult<()> {
        self.call("type", id).await?;
        self.says(id, &String::from_utf8_lossy(text));
        Ok(())
    }

    fn keeps_volumes(&self) -> bool {
        !self.paid
    }

    async fn volumes(&self) -> HostrixResult<Vec<VolumeStatus>> {
        let kept = self.kept();
        let has = |id: ResourceId| {
            let mut all = kept.plugged.iter();
            let found = all.find(|(_, volumes)| volumes.iter().any(|v| v.id == id));
            found.map(|(machine, _)| *machine)
        };
        let all = kept.volumes.values().cloned();
        Ok(all
            .map(|volume| VolumeStatus {
                machine: has(volume.id),
                ..volume
            })
            .collect())
    }

    async fn make_volume(&self, id: ResourceId, size_mib: u64) -> HostrixResult<()> {
        self.call_on("make", id.to_string()).await?;
        self.kept().volumes.entry(id).or_insert(VolumeStatus {
            id,
            size_mib,
            machine: None,
        });
        Ok(())
    }

    async fn grow_volume(&self, id: ResourceId, size_mib: u64) -> HostrixResult<()> {
        self.call_on("grow", id.to_string()).await?;
        let mut kept = self.kept();
        let volume = kept.volumes.get_mut(&id);
        let volume = volume.ok_or_else(|| HostrixError::not_found("disk", id))?;
        if size_mib < volume.size_mib {
            return Err(HostrixError::invalid("a disk only grows"));
        }
        volume.size_mib = size_mib;
        Ok(())
    }

    async fn remove_volume(&self, id: ResourceId) -> HostrixResult<()> {
        self.call_on("unmake", id.to_string()).await?;
        let all = self.volumes().await?;
        if all.iter().any(|v| v.id == id && v.machine.is_some()) {
            return Err(HostrixError::Conflict("a machine has this disk".into()));
        }
        let mut kept = self.kept();
        kept.volumes.remove(&id);
        kept.snapshots.remove(&id);
        Ok(())
    }

    async fn plug(&self, id: InstanceId, volumes: &[Plugged]) -> HostrixResult<()> {
        self.call("plug", id).await?;
        let there = self.volumes().await?;
        for volume in volumes {
            let status = there.iter().find(|v| v.id == volume.id);
            let status = status.ok_or_else(|| HostrixError::not_found("disk", &volume.name))?;
            if status.machine.is_some_and(|machine| machine != id) {
                return Err(HostrixError::Conflict("another machine has it".into()));
            }
        }
        self.kept().plugged.insert(id, volumes.to_vec());
        Ok(())
    }

    async fn snapshots(&self, of: ResourceId) -> HostrixResult<Vec<MachineSnapshot>> {
        Ok(self.kept().snapshots.get(&of).cloned().unwrap_or_default())
    }

    async fn snapshot(&self, of: ResourceId, name: &str) -> HostrixResult<()> {
        self.call_of("snapshot", of).await?;
        let mut kept = self.kept();
        let all = kept.snapshots.entry(of).or_default();
        if all.iter().any(|s| s.name == name) {
            return Err(HostrixError::Conflict(format!("`{name}` is there already")));
        }
        all.push(MachineSnapshot {
            name: name.to_owned(),
            taken_at: Timestamp::default(),
        });
        let now = kept.disks.get(&of).cloned().unwrap_or_default();
        kept.held.insert((of, name.to_owned()), now);
        Ok(())
    }

    async fn restore(&self, of: ResourceId, name: &str) -> HostrixResult<()> {
        self.call_of("restore", of).await?;
        if !self.snapshots(of).await?.iter().any(|s| s.name == name) {
            return Err(HostrixError::not_found("snapshot", name));
        }
        let machine = match of.kind() {
            ResourceKind::Volume => {
                let all = self.volumes().await?;
                all.into_iter().find(|v| v.id == of).and_then(|v| v.machine)
            }
            _ => Some(InstanceId::from_uuid(*of.as_uuid())),
        };
        let Some(machine) = machine else {
            return Ok(());
        };
        self.change(machine, |machine| match machine.state {
            MachineState::Running => Err(HostrixError::Conflict("it runs: stop it first".into())),
            _ => Ok(()),
        })
    }

    async fn forget_snapshot(&self, of: ResourceId, name: &str) -> HostrixResult<()> {
        self.call_of("forget", of).await?;
        let mut kept = self.kept();
        let all = kept.snapshots.entry(of).or_default();
        let before = all.len();
        all.retain(|s| s.name != name);
        match all.len() < before {
            true => Ok(()),
            false => Err(HostrixError::not_found("snapshot", name)),
        }
    }

    fn gives_copies(&self) -> bool {
        !self.paid
    }

    async fn copy_out(&self, of: ResourceId, name: &str, to: &Path) -> HostrixResult<()> {
        self.call_of("copy", of).await?;
        let kept = self.kept();
        let held = kept.held.get(&(of, name.to_owned()));
        let held = held.ok_or_else(|| HostrixError::not_found("snapshot", name))?;
        std::fs::write(to.join(COPY_DISK), held)?;
        let machine = kept.machines.get(&InstanceId::from_uuid(*of.as_uuid()));
        let size = kept.volumes.get(&of).map(|volume| volume.size_mib);
        let capacity = machine
            .map(|machine| machine.capacity)
            .or(size.map(|size| Capacity {
                disk_mib: size,
                ..Capacity::default()
            }));
        let capacity = serde_json::to_vec(&capacity.unwrap_or_default());
        let capacity = capacity.map_err(|e| HostrixError::other(e.to_string()))?;
        Ok(std::fs::write(to.join("capacity.json"), capacity)?)
    }

    async fn copy_in(&self, of: ResourceId, from: &Path) -> HostrixResult<()> {
        self.call_of("bring", of).await?;
        let capacity = std::fs::read(from.join("capacity.json"))?;
        let capacity: Capacity =
            serde_json::from_slice(&capacity).map_err(|e| HostrixError::other(e.to_string()))?;
        let id = InstanceId::from_uuid(*of.as_uuid());
        let there = self.volumes().await?.into_iter().find(|v| v.id == of);
        let mut kept = self.kept();
        let machine = match of.kind() {
            ResourceKind::Volume => there.and_then(|volume| volume.machine),
            _ => Some(id),
        };
        let runs = machine.and_then(|machine| kept.machines.get(&machine));
        if runs.is_some_and(|machine| machine.state == MachineState::Running) {
            return Err(HostrixError::Conflict("it runs: stop it first".into()));
        }
        match of.kind() {
            ResourceKind::Volume => {
                kept.volumes.entry(of).or_insert(VolumeStatus {
                    id: of,
                    size_mib: capacity.disk_mib,
                    machine: None,
                });
            }
            _ => {
                kept.machines.entry(id).or_insert(MachineStatus {
                    id,
                    state: MachineState::Stopped,
                    capacity,
                    ssh: Some("127.0.0.1:2200".into()),
                });
            }
        }
        kept.snapshots.remove(&of);
        kept.disks.insert(of, std::fs::read(from.join(COPY_DISK))?);
        Ok(())
    }
}
