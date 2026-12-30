//! A server of databases that is not there, for the tests: what is made,
//! started, stopped and removed is only written down, as a real one would
//! have it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{
    Capacity, CopyFile, DatabaseArrived, DatabaseBackups, DatabaseBase, DatabaseFollows,
    DatabaseHost, DatabasePlan, DatabaseSource, DatabaseSpan, DatabaseState, DatabaseStatus,
    DatabaseUse, ResourceId,
};
use hostrix_contracts::prelude::*;

/// A database it pretends to keep.
#[derive(Debug, Clone)]
struct Pretended {
    status: DatabaseStatus,
    password: String,
    used: DatabaseUse,
    /// When it was backed up.
    bases: Vec<DateTime<Utc>>,
    /// What it was put back to.
    restored: Vec<Option<DateTime<Utc>>>,
    /// What it took from elsewhere, and which time.
    imported: Option<(u64, DatabaseArrived)>,
    /// What was taken out of it.
    exported: Option<Vec<u8>>,
    /// What it was made to follow, each time.
    sources: Vec<DatabaseSource>,
}

#[derive(Debug, Default)]
struct State {
    all: BTreeMap<ResourceId, Pretended>,
    next: u16,
    starts: u32,
    /// Why it does nothing.
    away: Option<String>,
    /// The version that does not start.
    broken: Option<String>,
    /// How far behind those that follow are.
    behind: Option<u64>,
    /// What a backup waits for.
    copying: Option<Arc<tokio::sync::Semaphore>>,
    /// What those elsewhere hold, by address.
    elsewhere: BTreeMap<String, DatabaseArrived>,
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
            state: Arc::new(Mutex::new(State {
                behind: Some(0),
                ..State::default()
            })),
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

    /// This version does not start from now on.
    pub fn breaks(&self, version: &str) {
        self.lock().broken = Some(version.to_owned());
    }

    /// Its backups end once this one gives them a permit.
    pub fn copies_until(&self, given: Arc<tokio::sync::Semaphore>) {
        self.lock().copying = Some(given);
    }

    /// One elsewhere holds this, at this address.
    pub fn elsewhere(&self, address: &str, holds: DatabaseArrived) {
        self.lock().elsewhere.insert(address.to_owned(), holds);
    }

    /// How far behind those that follow are from now on; none: cut.
    pub fn behind(&self, secs: Option<u64>) {
        let mut state = self.lock();
        state.behind = secs;
        for it in state.all.values_mut() {
            if let Some(follows) = &mut it.status.follows {
                follows.behind_secs = secs;
            }
        }
    }

    /// What those that follow were made from.
    pub fn sources(&self, id: ResourceId) -> Vec<DatabaseSource> {
        self.at(id, |it| it.sources.clone()).unwrap_or_default()
    }

    /// Whether one is here, and how it is.
    pub fn has(&self, id: ResourceId) -> Option<DatabaseStatus> {
        self.lock().all.get(&id).map(|it| it.status.clone())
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

    /// What one was put back to, each time.
    pub fn restored(&self, id: ResourceId) -> Vec<Option<DateTime<Utc>>> {
        self.at(id, |it| it.restored.clone()).unwrap_or_default()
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
                follows: None,
            },
            password: plan.password.expose().clone(),
            used: DatabaseUse::default(),
            bases: Vec::new(),
            restored: Vec::new(),
            imported: None,
            exported: None,
            sources: Vec::new(),
        };
        state.all.insert(plan.id, made);
        Ok(())
    }

    async fn start(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.at(plan.id, |it| {
            if it.status.follows.is_some() {
                return Err(HostrixError::Conflict("it follows another one".into()));
            }
            it.status.state = DatabaseState::Ready;
            it.status.version.clone_from(&plan.version);
            it.status.capacity = plan.capacity;
            Ok(())
        })??;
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

    async fn back_up(&self, id: ResourceId, days: u32, now: bool) -> HostrixResult<()> {
        let copying = self.lock().copying.clone();
        if let Some(copying) = copying {
            let _ = copying.acquire().await;
        }
        let oldest = crate::archive::oldest(Utc::now(), days);
        self.at(id, |it| {
            if now || it.bases.is_empty() {
                it.bases.push(Utc::now());
            }
            it.bases.retain(|at| *at >= oldest);
        })
    }

    async fn backups(&self, id: ResourceId) -> HostrixResult<DatabaseBackups> {
        self.at(id, |it| DatabaseBackups {
            spans: it
                .bases
                .first()
                .map(|from| DatabaseSpan {
                    from: *from,
                    to: None,
                })
                .into_iter()
                .collect(),
            bases: it
                .bases
                .iter()
                .map(|at| DatabaseBase {
                    at: *at,
                    version: it.status.version.clone(),
                    bytes: 0,
                })
                .collect(),
            bytes: 0,
        })
    }

    async fn restore(&self, plan: &DatabasePlan, to: Option<DateTime<Utc>>) -> HostrixResult<()> {
        self.at(plan.id, |it| {
            it.status.state = DatabaseState::Stopped;
            if !it.bases.iter().any(|at| to.is_none_or(|to| *at <= to)) {
                return Err(HostrixError::Conflict("no backup of then".into()));
            }
            it.restored.push(to);
            Ok(())
        })?
    }

    async fn import(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: Option<&Secret<String>>,
    ) -> HostrixResult<DatabaseArrived> {
        let there = from.map(|from| self.lock().elsewhere.get(from.expose()).cloned());
        self.at(plan.id, |it| match (&it.imported, there) {
            (Some((done, arrived)), _) if *done == nth => Ok(arrived.clone()),
            (Some(_), Some(_)) => Err(HostrixError::Conflict("it holds tables already".into())),
            (_, None) => Err(crate::import::interrupted()),
            (None, Some(None)) => Err(HostrixError::Unavailable("nobody answers there".into())),
            (None, Some(Some(arrived))) => {
                it.imported = Some((nth, arrived.clone()));
                Ok(arrived)
            }
        })?
    }

    async fn copy(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: ResourceId,
    ) -> HostrixResult<DatabaseArrived> {
        let holds = self.at(from, |it| it.imported.clone())?;
        let holds = holds.map(|(_, arrived)| arrived).unwrap_or_default();
        self.at(plan.id, |it| {
            let arrived = it.imported.get_or_insert((nth, holds));
            arrived.1.clone()
        })
    }

    async fn update(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.back_up(plan.id, 365, true).await?;
        if self.lock().broken.as_ref() == Some(&plan.version) {
            self.stop(plan.id, 0).await?;
            return Err(HostrixError::Unavailable("it does not start".into()));
        }
        self.at(plan.id, |it| {
            it.status.state = DatabaseState::Stopped;
            it.status.version.clone_from(&plan.version);
        })
    }

    async fn lead(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.at(plan.id, |_| ())
    }

    async fn follow(&self, plan: &DatabasePlan, from: &DatabaseSource) -> HostrixResult<()> {
        self.prepare(plan).await?;
        let behind_secs = self.lock().behind;
        self.at(plan.id, |it| {
            it.status.state = DatabaseState::Ready;
            it.status.version.clone_from(&plan.version);
            it.status.capacity = plan.capacity;
            it.status.follows = Some(DatabaseFollows {
                whole: true,
                behind_secs,
                position: Some(7),
            });
            it.password.clone_from(plan.password.expose());
            if it.sources.last() != Some(from) {
                it.sources.push(from.clone());
            }
        })
    }

    async fn hold(&self, id: ResourceId) -> HostrixResult<Option<u64>> {
        self.at(id, |_| Some(7))
    }

    async fn promote(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.at(plan.id, |it| {
            if it.status.follows.take().is_some() {
                it.status.state = DatabaseState::Stopped;
                it.password.clone_from(plan.password.expose());
            }
        })
    }

    async fn copy_out(&self, id: ResourceId, work: &Path) -> HostrixResult<Vec<CopyFile>> {
        let path = work.join("password");
        std::fs::write(&path, self.at(id, |it| it.password.clone())?)?;
        Ok(vec![CopyFile {
            name: "password".into(),
            path,
            fixed: false,
        }])
    }

    async fn copy_in(&self, plan: &DatabasePlan, from: &Path) -> HostrixResult<()> {
        std::fs::read(from.join("password"))?;
        self.prepare(plan).await?;
        self.at(plan.id, |it| {
            it.status.state = DatabaseState::Stopped;
            it.restored.push(None);
        })
    }

    async fn remove(&self, id: ResourceId) -> HostrixResult<()> {
        self.lock().all.remove(&id);
        Ok(())
    }

    async fn export(&self, id: ResourceId) -> HostrixResult<u64> {
        self.at(id, |it| {
            if it.status.state != DatabaseState::Ready {
                return Err(HostrixError::Conflict("it does not answer yet".into()));
            }
            let all = format!("all of {}", it.status.version).repeat(100);
            it.exported = Some(all.into_bytes());
            Ok(it.exported.as_ref().map_or(0, |all| all.len() as u64))
        })?
    }

    async fn exported(&self, id: ResourceId, from: u64, most: u32) -> HostrixResult<Vec<u8>> {
        let all = self.at(id, |it| it.exported.clone())?;
        let all = all.ok_or_else(|| HostrixError::not_found("export of", id))?;
        let from = usize::try_from(from).unwrap_or(usize::MAX);
        // In small parts: whoever reads it has to ask again.
        let most = (most as usize).min(700);
        Ok(all.into_iter().skip(from).take(most).collect())
    }

    async fn unexport(&self, id: ResourceId) -> HostrixResult<()> {
        self.at(id, |it| it.exported = None)
    }

    async fn used(&self, id: ResourceId) -> HostrixResult<DatabaseUse> {
        self.at(id, |it| it.used.clone())
    }
}
