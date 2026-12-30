//! The databases of another server, reached through what already links the
//! two: nothing of them listens on the network.
//!
//! - **Here** ([`Remote`]): what is asked of them is sent ([`Link`]), and
//!   each is reached at a port of the loopback of this server, whose
//!   connections go there.
//! - **There** ([`Served`]): it is done by what runs them. One that follows
//!   a database of elsewhere reaches it at a port of the loopback too,
//!   whose connections come back here ([`Dial`]).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_contracts::cloud::{
    Capacity, CopyFile, DatabaseArrived, DatabaseBackups, DatabaseHost, DatabasePlan,
    DatabaseSource, DatabaseStatus, DatabaseUse, Engine, ResourceId,
};
use hostrix_contracts::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;

use crate::lock;
use crate::standby::Stops;

/// How long what is only looked at has to be said.
const SAID: Duration = Duration::from_secs(10);
/// How long what is quickly done has.
const DONE: Duration = Duration::from_secs(900);
/// How long what takes all of a database has.
const LONG: Duration = Duration::from_secs(24 * 3600);

/// A connection, whatever carries it.
pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
/// One of them.
pub type Wire = Box<dyn Duplex>;

/// What links this server to another one.
#[async_trait]
pub trait Link: Send + Sync {
    /// The name of the other.
    fn name(&self) -> &str;

    /// What the other answers to a [`Call`].
    async fn call(&self, call: Value, within: Duration) -> HostrixResult<Value>;

    /// A connection to a database there.
    async fn open(&self, id: ResourceId) -> HostrixResult<Wire>;

    /// What the other opens connections to `to`, here, with, for its copy
    /// of `id` to follow it: the same each time.
    fn standing(&self, id: ResourceId, to: SocketAddr) -> HostrixResult<String>;

    /// It opens none for it any more.
    fn ended(&self, id: ResourceId);
}

/// How a server opens connections to the one that asked it.
#[async_trait]
pub trait Dial: Send + Sync {
    /// One of those that `ticket` lets open.
    async fn dial(&self, ticket: &str) -> HostrixResult<Wire>;
}

/// A database as it is to be, on its way: its password is in it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Plan {
    id: ResourceId,
    name: String,
    engine: Engine,
    version: String,
    capacity: Capacity,
    password: String,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.id, self.name)
    }
}

impl From<&DatabasePlan> for Plan {
    fn from(plan: &DatabasePlan) -> Self {
        Self {
            id: plan.id,
            name: plan.name.clone(),
            engine: plan.engine,
            version: plan.version.clone(),
            capacity: plan.capacity,
            password: plan.password.expose().clone(),
        }
    }
}

impl From<Plan> for DatabasePlan {
    fn from(plan: Plan) -> Self {
        Self {
            id: plan.id,
            name: plan.name,
            engine: plan.engine,
            version: plan.version,
            capacity: plan.capacity,
            password: Secret::new(plan.password),
        }
    }
}

/// The address of a database elsewhere, on its way: its password is in it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Address(String);

impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("…")
    }
}

/// What is asked: the methods of [`DatabaseHost`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
#[expect(missing_docs, reason = "each is the method of its name")]
pub enum Call {
    Offers,
    Databases,
    Prepare {
        plan: Plan,
    },
    Start {
        plan: Plan,
    },
    Stop {
        id: ResourceId,
        grace_secs: u32,
    },
    GivePassword {
        plan: Plan,
    },
    BackUp {
        id: ResourceId,
        days: u32,
        now: bool,
    },
    Backups {
        id: ResourceId,
    },
    Restore {
        plan: Plan,
        to: Option<DateTime<Utc>>,
    },
    Import {
        plan: Plan,
        nth: u64,
        from: Option<Address>,
    },
    Copy {
        plan: Plan,
        nth: u64,
        from: ResourceId,
    },
    Update {
        plan: Plan,
    },
    Lead {
        plan: Plan,
    },
    Follow {
        plan: Plan,
        nth: u32,
        mark: String,
        ticket: String,
    },
    Hold {
        id: ResourceId,
    },
    Promote {
        plan: Plan,
    },
    Remove {
        id: ResourceId,
    },
    Used {
        id: ResourceId,
    },
    Export {
        id: ResourceId,
    },
    Exported {
        id: ResourceId,
        from: u64,
        most: u32,
    },
    Unexport {
        id: ResourceId,
    },
}

impl Call {
    fn within(&self) -> Duration {
        match self {
            Self::Offers | Self::Databases | Self::Used { .. } | Self::Backups { .. } => SAID,
            Self::BackUp { .. }
            | Self::Export { .. }
            | Self::Restore { .. }
            | Self::Import { .. }
            | Self::Copy { .. }
            | Self::Update { .. }
            | Self::Follow { .. }
            | Self::Promote { .. } => LONG,
            _ => DONE,
        }
    }

    /// The database it is done to, by one of its kind at a time; none: it can
    /// be done beside all the rest.
    fn alone(&self) -> Option<(ResourceId, Kind)> {
        match self {
            Self::Offers
            | Self::Databases
            | Self::Used { .. }
            | Self::Backups { .. }
            | Self::Exported { .. }
            | Self::Lead { .. } => None,
            Self::Prepare { plan }
            | Self::Start { plan }
            | Self::GivePassword { plan }
            | Self::Restore { plan, .. }
            | Self::Import { plan, .. }
            | Self::Copy { plan, .. }
            | Self::Update { plan }
            | Self::Follow { plan, .. }
            | Self::Promote { plan } => Some((plan.id, Kind::Changes)),
            Self::Stop { id, .. } | Self::Hold { id } | Self::Remove { id } => {
                Some((*id, Kind::Changes))
            }
            Self::BackUp { id, .. } => Some((*id, Kind::Copies)),
            Self::Export { id } | Self::Unexport { id } => Some((*id, Kind::Exports)),
        }
    }
}

/// What a [`Call`] does to a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Changes,
    /// It may take hours: it is stopped, or removed, meanwhile.
    Copies,
    /// The same, for its owner to take away.
    Exports,
}

fn unread(error: &serde_json::Error) -> HostrixError {
    HostrixError::other(format!("not what was expected: {error}"))
}

fn written(value: impl Serialize) -> HostrixResult<Value> {
    serde_json::to_value(value).map_err(|e| unread(&e))
}

/// Listens at one of `ports` of the loopback, the last first, those of the
/// databases of this server being the first; what comes is given to `with`.
async fn listen<F>(
    ports: RangeInclusive<u16>,
    with: impl Fn() -> F + Send + 'static,
) -> HostrixResult<(u16, Stops)>
where
    F: Future<Output = HostrixResult<Wire>> + Send + 'static,
{
    let mut found = None;
    for port in ports.rev() {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            found = Some(listener);
            break;
        }
    }
    let listener = found.ok_or_else(|| {
        HostrixError::LimitExceeded("no port is left for the databases of the others".into())
    })?;
    let port = listener.local_addr()?.port();
    let carrying = tokio::spawn(async move {
        loop {
            let Ok((mut from, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let to = with();
            tokio::spawn(async move {
                match to.await {
                    Ok(mut to) => {
                        let _ = from.set_nodelay(true);
                        let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
                    }
                    Err(error) => tracing::debug!(%error, "a database was not reached"),
                }
            });
        }
    });
    Ok((port, Stops(carrying)))
}

/// The databases of another server.
pub struct Remote {
    link: Arc<dyn Link>,
    ports: RangeInclusive<u16>,
    /// Where each is reached here.
    outlets: tokio::sync::Mutex<HashMap<ResourceId, (u16, Stops)>>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("name", &self.link.name())
            .finish_non_exhaustive()
    }
}

impl Remote {
    /// Those of the server at the other end of `link`, each reached at one
    /// of `ports`.
    pub fn new(link: Arc<dyn Link>, ports: RangeInclusive<u16>) -> Self {
        Self {
            link,
            ports,
            outlets: tokio::sync::Mutex::default(),
        }
    }

    async fn ask<T: DeserializeOwned>(&self, call: Call) -> HostrixResult<T> {
        let within = call.within();
        let answer = self.link.call(written(call)?, within).await?;
        serde_json::from_value(answer).map_err(|e| unread(&e))
    }

    async fn outlet(&self, id: ResourceId) -> HostrixResult<u16> {
        let mut outlets = self.outlets.lock().await;
        if let Some((port, _)) = outlets.get(&id) {
            return Ok(*port);
        }
        let link = Arc::clone(&self.link);
        let with = move || {
            let link = Arc::clone(&link);
            async move { link.open(id).await }
        };
        let (port, carrying) = listen(self.ports.clone(), with).await?;
        outlets.insert(id, (port, carrying));
        Ok(port)
    }
}

#[async_trait]
impl DatabaseHost for Remote {
    fn about(&self) -> String {
        format!("the node {}", self.link.name())
    }

    async fn offers(&self) -> HostrixResult<Capacity> {
        self.ask(Call::Offers).await
    }

    async fn databases(&self) -> HostrixResult<Vec<DatabaseStatus>> {
        let mut all: Vec<DatabaseStatus> = self.ask(Call::Databases).await?;
        self.outlets.lock().await.retain(|id, _| {
            let mut all = all.iter();
            all.any(|one| one.id == *id && one.follows.is_none())
        });
        for one in all.iter_mut().filter(|one| one.follows.is_none()) {
            one.port = self.outlet(one.id).await?;
        }
        Ok(all)
    }

    async fn prepare(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.ask(Call::Prepare { plan: plan.into() }).await
    }

    async fn start(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.ask(Call::Start { plan: plan.into() }).await
    }

    async fn stop(&self, id: ResourceId, grace_secs: u32) -> HostrixResult<()> {
        self.ask(Call::Stop { id, grace_secs }).await
    }

    async fn give_password(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.ask(Call::GivePassword { plan: plan.into() }).await
    }

    async fn back_up(&self, id: ResourceId, days: u32, now: bool) -> HostrixResult<()> {
        self.ask(Call::BackUp { id, days, now }).await
    }

    async fn backups(&self, id: ResourceId) -> HostrixResult<DatabaseBackups> {
        self.ask(Call::Backups { id }).await
    }

    async fn restore(&self, plan: &DatabasePlan, to: Option<DateTime<Utc>>) -> HostrixResult<()> {
        let plan = plan.into();
        self.ask(Call::Restore { plan, to }).await
    }

    async fn import(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: Option<&Secret<String>>,
    ) -> HostrixResult<DatabaseArrived> {
        let from = from.map(|from| Address(from.expose().clone()));
        let plan = plan.into();
        self.ask(Call::Import { plan, nth, from }).await
    }

    async fn copy(
        &self,
        plan: &DatabasePlan,
        nth: u64,
        from: ResourceId,
    ) -> HostrixResult<DatabaseArrived> {
        let plan = plan.into();
        self.ask(Call::Copy { plan, nth, from }).await
    }

    async fn update(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.ask(Call::Update { plan: plan.into() }).await
    }

    async fn lead(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.ask(Call::Lead { plan: plan.into() }).await
    }

    async fn follow(&self, plan: &DatabasePlan, from: &DatabaseSource) -> HostrixResult<()> {
        let call = Call::Follow {
            plan: plan.into(),
            nth: from.nth,
            mark: from.mark.clone(),
            ticket: self.link.standing(plan.id, from.at)?,
        };
        self.ask(call).await
    }

    async fn hold(&self, id: ResourceId) -> HostrixResult<Option<u64>> {
        self.ask(Call::Hold { id }).await
    }

    async fn promote(&self, plan: &DatabasePlan) -> HostrixResult<()> {
        self.ask::<()>(Call::Promote { plan: plan.into() }).await?;
        self.link.ended(plan.id);
        Ok(())
    }

    fn copies(&self) -> bool {
        false
    }

    async fn copy_out(&self, _: ResourceId, _: &Path) -> HostrixResult<Vec<CopyFile>> {
        Err(HostrixError::Unavailable(format!(
            "it is on the node {}, which keeps its backups",
            self.link.name()
        )))
    }

    async fn copy_in(&self, _: &DatabasePlan, _: &Path) -> HostrixResult<()> {
        Err(HostrixError::Unavailable(format!(
            "it is on the node {}: have it come back here first",
            self.link.name()
        )))
    }

    async fn remove(&self, id: ResourceId) -> HostrixResult<()> {
        self.ask::<()>(Call::Remove { id }).await?;
        self.link.ended(id);
        Ok(())
    }

    async fn used(&self, id: ResourceId) -> HostrixResult<DatabaseUse> {
        self.ask(Call::Used { id }).await
    }

    async fn export(&self, id: ResourceId) -> HostrixResult<u64> {
        self.ask(Call::Export { id }).await
    }

    async fn exported(&self, id: ResourceId, from: u64, most: u32) -> HostrixResult<Vec<u8>> {
        let part: String = self.ask(Call::Exported { id, from, most }).await?;
        let part = BASE64.decode(part);
        part.map_err(|e| HostrixError::other(format!("not what was expected: {e}")))
    }

    async fn unexport(&self, id: ResourceId) -> HostrixResult<()> {
        self.ask(Call::Unexport { id }).await
    }
}

/// Where one that follows a database of elsewhere reaches it.
struct Inlet {
    port: u16,
    ticket: Arc<Mutex<String>>,
    _carrying: Stops,
}

/// The databases this server runs for another one.
pub struct Served {
    host: Arc<dyn DatabaseHost>,
    dial: Arc<dyn Dial>,
    inlets: tokio::sync::Mutex<HashMap<ResourceId, Inlet>>,
    /// Those something is done to, and what.
    busy: Mutex<HashSet<(ResourceId, Kind)>>,
}

impl std::fmt::Debug for Served {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Served")
            .field("host", &self.host.about())
            .finish_non_exhaustive()
    }
}

/// What is done to one, until it is.
struct Busy<'a>(&'a Mutex<HashSet<(ResourceId, Kind)>>, (ResourceId, Kind));

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        lock(self.0).remove(&self.1);
    }
}

impl Served {
    /// Those of `host`; what they follow is reached with `dial`.
    pub fn new(host: Arc<dyn DatabaseHost>, dial: Arc<dyn Dial>) -> Self {
        Self {
            host,
            dial,
            inlets: tokio::sync::Mutex::default(),
            busy: Mutex::default(),
        }
    }

    /// The port of the loopback one listens on.
    pub async fn port(&self, id: ResourceId) -> HostrixResult<u16> {
        let all = self.host.databases().await?;
        let one = all.iter().find(|one| one.id == id);
        // Written to there alone where it is the one to be.
        one.filter(|one| one.follows.is_none())
            .map(|one| one.port)
            .ok_or_else(|| HostrixError::not_found("database here", id))
    }

    async fn inlet(&self, id: ResourceId, with: String) -> HostrixResult<u16> {
        let mut inlets = self.inlets.lock().await;
        if let Some(inlet) = inlets.get(&id) {
            *lock(&inlet.ticket) = with;
            return Ok(inlet.port);
        }
        let ticket = Arc::new(Mutex::new(with));
        let (dial, says) = (Arc::clone(&self.dial), Arc::clone(&ticket));
        let to = move || {
            let (dial, ticket) = (Arc::clone(&dial), lock(&says).clone());
            async move { dial.dial(&ticket).await }
        };
        let (port, _carrying) = listen(0..=0, to).await?;
        let inlet = Inlet {
            port,
            ticket,
            _carrying,
        };
        inlets.insert(id, inlet);
        Ok(port)
    }

    /// Does what a [`Call`] asks.
    pub async fn call(&self, call: Value) -> HostrixResult<Value> {
        let call: Call = serde_json::from_value(call).map_err(|e| unread(&e))?;
        let _busy = match call.alone() {
            Some(one) if !lock(&self.busy).insert(one) => {
                return Err(HostrixError::Conflict(
                    "what was asked before is still being done".into(),
                ));
            }
            one => one.map(|one| Busy(&self.busy, one)),
        };
        let host = &self.host;
        match call {
            Call::Offers => written(host.offers().await?),
            Call::Databases => written(host.databases().await?),
            Call::Prepare { plan } => written(host.prepare(&plan.into()).await?),
            Call::Start { plan } => written(host.start(&plan.into()).await?),
            Call::Stop { id, grace_secs } => written(host.stop(id, grace_secs).await?),
            Call::GivePassword { plan } => written(host.give_password(&plan.into()).await?),
            Call::BackUp { id, days, now } => written(host.back_up(id, days, now).await?),
            Call::Backups { id } => written(host.backups(id).await?),
            Call::Restore { plan, to } => written(host.restore(&plan.into(), to).await?),
            Call::Import { plan, nth, from } => {
                let from = from.map(|from| Secret::new(from.0));
                written(host.import(&plan.into(), nth, from.as_ref()).await?)
            }
            Call::Copy { plan, nth, from } => written(host.copy(&plan.into(), nth, from).await?),
            Call::Update { plan } => written(host.update(&plan.into()).await?),
            Call::Lead { plan } => written(host.lead(&plan.into()).await?),
            Call::Follow {
                plan,
                nth,
                mark,
                ticket,
            } => {
                let port = self.inlet(plan.id, ticket).await?;
                let from = DatabaseSource {
                    at: SocketAddr::from(([127, 0, 0, 1], port)),
                    nth,
                    mark,
                };
                written(host.follow(&plan.into(), &from).await?)
            }
            Call::Hold { id } => written(host.hold(id).await?),
            Call::Promote { plan } => {
                let id = plan.id;
                host.promote(&plan.into()).await?;
                self.inlets.lock().await.remove(&id);
                written(())
            }
            Call::Remove { id } => {
                host.remove(id).await?;
                self.inlets.lock().await.remove(&id);
                written(())
            }
            Call::Used { id } => written(host.used(id).await?),
            Call::Export { id } => written(host.export(id).await?),
            Call::Exported { id, from, most } => {
                written(BASE64.encode(host.exported(id, from, most).await?))
            }
            Call::Unexport { id } => written(host.unexport(id).await?),
        }
    }
}
