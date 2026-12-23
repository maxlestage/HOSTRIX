//! A host whose machines are only told: what the tests and a try without a
//! virtual machine use. It has the same rules as a real one, and does what
//! it is told to do wrong.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::cloud::{Capacity, Hypervisor, MachinePlan, MachineState, MachineStatus};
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
        self.kept().machines.remove(&id);
        Ok(())
    }
}
