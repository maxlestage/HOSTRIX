//! A server of databases that is not there, for the tests: what is made,
//! started, stopped and removed is only written down, as a real one would
//! have it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use hostrix_contracts::cloud::{
    Capacity, DatabaseHost, DatabasePlan, DatabaseState, DatabaseStatus, DatabaseUse, ResourceId,
};
use hostrix_contracts::prelude::*;

/// A database it pretends to keep.
#[derive(Debug, Clone)]
struct Pretended {
    status: DatabaseStatus,
    password: String,
    used: DatabaseUse,
}

#[derive(Debug, Default)]
struct State {
    all: BTreeMap<ResourceId, Pretended>,
    next: u16,
    starts: u32,
    /// Why it does nothing.
    away: Option<String>,
}

/// The server. A clone is the same one.
#[derive(Debug, Clone)]
pub struct SimulatedServer {
    offers: Capacity,
    state: Arc<Mutex<State>>,
}

impl SimulatedServer {
    /// One that gives `offers`.
    pub fn new(offers: Capacity) -> Self {
        Self {
            offers,
            state: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn at<T>(&self, id: ResourceId, act: impl FnOnce(&mut Pretended) -> T) -> HostrixResult<T> {
        let mut state = self.lock();
        if let Some(why) = &state.away {
            return Err(HostrixError::Unavailable(why.clone()));
        }
        let found = state.all.get_mut(&id);
        found
            .map(act)
            .ok_or_else(|| HostrixError::not_found("database here", id))
    }

    /// Nothing is answered any more, for this reason; none: again.
    pub fn away(&self, why: Option<&str>) {
        self.lock().away = why.map(str::to_owned);
    }

    /// One ends by itself.
    pub fn crash(&self, id: ResourceId, why: &str) {
        let _ = self.at(id, |it| {
            it.status.state = DatabaseState::Crashed(why.to_owned());
        });
    }

    /// Its data is lost.
    pub fn lose(&self, id: ResourceId) {
        self.lock().all.remove(&id);
    }

    /// What one takes from now on.
    pub fn takes(&self, id: ResourceId, used: DatabaseUse) {
        let _ = self.at(id, |it| it.used = used);
    }

    /// The password that opens one.
    pub fn password(&self, id: ResourceId) -> Option<String> {
        self.at(id, |it| it.password.clone()).ok()
    }

    /// How many times one was started.
    pub fn starts(&self) -> u32 {
        self.lock().starts
    }
}

#[async_trait]
impl DatabaseHost for SimulatedServer {
    fn about(&self) -> String {
        "simulated".into()
    }

    async fn offers(&self) -> HostrixResult<Capacity> {
        Ok(self.offers)
    }

    async fn databases(&self) -> HostrixResult<Vec<DatabaseStatus>> {
        let state = self.lock();
        match &state.away {
            Some(why) => Err(HostrixError::Unavailable(why.clone())),
            None => Ok(state.all.values().map(|it| it.status.clone()).collect()),
        }
    }

    async fn prepare(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let mut state = self.lock();
        if state.all.contains_key(&plan.id) {
            return Ok(());
        }
        state.next += 1;
        let made = Pretended {
            status: DatabaseStatus {
                id: plan.id,
                state: DatabaseState::Stopped,
                version: plan.version.clone(),
                capacity: plan.capacity,
                port: 43_000 + state.next,
            },
            password: plan.password.expose().clone(),
            used: DatabaseUse::default(),
        };
        state.all.insert(plan.id, made);
        Ok(())
    }

    async fn start(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.at(plan.id, |it| {
            it.status.state = DatabaseState::Ready;
            it.status.version.clone_from(&plan.version);
            it.status.capacity = plan.capacity;
        })?;
        self.lock().starts += 1;
        Ok(())
    }

    async fn stop(&self, id: ResourceId, _grace_secs: u32) -> HostrixResult<()> {
        self.at(id, |it| it.status.state = DatabaseState::Stopped)
    }

    async fn give_password(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        let password = plan.password.expose().clone();
        self.at(plan.id, |it| it.password = password)
    }

    async fn remove(&self, id: ResourceId) -> HostrixResult<()> {
        self.lock().all.remove(&id);
        Ok(())
    }

    async fn used(&self, id: ResourceId) -> HostrixResult<DatabaseUse> {
        self.at(id, |it| it.used.clone())
    }
}
