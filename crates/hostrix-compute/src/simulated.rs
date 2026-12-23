//! A host whose machines are only told: what the tests and a try without a
//! virtual machine use. It has the same rules as a real one, and does what
//! it is told to do wrong.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::cloud::{
    Capacity, Hypervisor, MachinePlan, MachineSnapshot, MachineState, MachineStatus, MachineUse,
};
use hostrix_contracts::prelude::*;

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
    snapshots: BTreeMap<InstanceId, Vec<MachineSnapshot>>,
    slow: Duration,
    next_port: u16,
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
        self.kept().machines.clear();
    }

    async fn call(&self, what: &str, id: InstanceId) -> HostrixResult<()> {
        let slow = {
            let mut kept = self.kept();
            let name = kept.plans.get(&id).map(|p| p.name.clone());
            kept.calls
                .push(format!("{what} {}", name.unwrap_or_default()));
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
        kept.snapshots.remove(&id);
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

    async fn snapshots(&self, id: InstanceId) -> HostrixResult<Vec<MachineSnapshot>> {
        Ok(self.kept().snapshots.get(&id).cloned().unwrap_or_default())
    }

    async fn snapshot(&self, id: InstanceId, name: &str) -> HostrixResult<()> {
        self.call("snapshot", id).await?;
        let mut kept = self.kept();
        let all = kept.snapshots.entry(id).or_default();
        if all.iter().any(|s| s.name == name) {
            return Err(HostrixError::Conflict(format!("`{name}` is there already")));
        }
        all.push(MachineSnapshot {
            name: name.to_owned(),
            taken_at: Timestamp::default(),
        });
        Ok(())
    }

    async fn restore(&self, id: InstanceId, name: &str) -> HostrixResult<()> {
        self.call("restore", id).await?;
        if !self.snapshots(id).await?.iter().any(|s| s.name == name) {
            return Err(HostrixError::not_found("snapshot", name));
        }
        self.change(id, |machine| match machine.state {
            MachineState::Running => Err(HostrixError::Conflict("it runs: stop it first".into())),
            _ => Ok(()),
        })
    }

    async fn forget_snapshot(&self, id: InstanceId, name: &str) -> HostrixResult<()> {
        self.call("forget", id).await?;
        let mut kept = self.kept();
        let all = kept.snapshots.entry(id).or_default();
        let before = all.len();
        all.retain(|s| s.name != name);
        match all.len() < before {
            true => Ok(()),
            false => Err(HostrixError::not_found("snapshot", name)),
        }
    }
}
