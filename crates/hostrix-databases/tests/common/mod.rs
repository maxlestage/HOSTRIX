//! A control plane of databases, for the tests.
#![allow(dead_code, missing_docs, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hostrix_contracts::cloud::{DatabaseHost, DatabaseSpec, Engine, Resource, ResourceId};
use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::{Clock, SystemClock};
use hostrix_core::secret::Masks;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions};
use hostrix_databases::relief::Others;
use hostrix_databases::remote::{Dial, Link, Remote, Served, Wire};
use hostrix_databases::{Ask, Databases, NewDatabase, Parts};
use hostrix_network::Network;
use hostrix_secrets::{Keyring, MasterKey, Vault};
use serde_json::Value;

#[derive(Default)]
pub struct Alerts(Mutex<Vec<String>>, Mutex<Vec<AppId>>);

impl Alerts {
    /// What was said since the last time.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }

    /// The applications started again since the last time.
    pub fn restarted(&self) -> Vec<AppId> {
        std::mem::take(&mut self.1.lock().unwrap())
    }
}

impl EventSink for Alerts {
    fn publish(&self, event: Event) {
        match event.kind {
            EventKind::Alert { message, .. } => self.0.lock().unwrap().push(message),
            EventKind::RestartRequested { .. } => self.1.lock().unwrap().extend(event.app),
            _ => {}
        }
    }
}

/// Other servers, there until they are taken away.
#[derive(Default)]
pub struct Nodes(pub Mutex<BTreeMap<String, Arc<dyn DatabaseHost>>>);

impl Others for Nodes {
    fn hosts(&self) -> BTreeMap<String, Arc<dyn DatabaseHost>> {
        self.0.lock().unwrap().clone()
    }
}

/// Links to databases of this computer as if they were on another.
pub struct NearLink(pub Arc<Served>);

/// Opens what its tickets say: here, an address.
pub struct NearDial;

#[async_trait::async_trait]
impl Dial for NearDial {
    async fn dial(&self, ticket: &str) -> HostrixResult<Wire> {
        Ok(Box::new(tokio::net::TcpStream::connect(ticket).await?))
    }
}

#[async_trait::async_trait]
impl Link for NearLink {
    fn name(&self) -> &'static str {
        "b"
    }

    async fn call(&self, call: Value, _: std::time::Duration) -> HostrixResult<Value> {
        self.0.call(call).await
    }

    async fn open(&self, id: ResourceId) -> HostrixResult<Wire> {
        let to = ("127.0.0.1", self.0.port(id).await?);
        Ok(Box::new(tokio::net::TcpStream::connect(to).await?))
    }

    fn standing(&self, _: ResourceId, to: std::net::SocketAddr) -> HostrixResult<String> {
        Ok(to.to_string())
    }

    fn ended(&self, _: ResourceId) {}
}

/// `host`, as if it were on another server.
pub fn far(host: Arc<dyn DatabaseHost>) -> Remote {
    let served = Served::new(host, Arc::new(NearDial));
    Remote::new(Arc::new(NearLink(Arc::new(served))), 32_180..=32_199)
}

pub struct World {
    pub databases: Databases,
    pub vault: Vault,
    pub masks: Masks,
    pub stores: Stores,
    pub alerts: Arc<Alerts>,
    pub organization: OrganizationId,
}

impl World {
    pub async fn new(
        dir: &std::path::Path,
        host: Arc<dyn DatabaseHost>,
        network: Option<Network>,
    ) -> Self {
        Self::with(dir, host, network, None).await
    }

    pub async fn with(
        dir: &std::path::Path,
        host: Arc<dyn DatabaseHost>,
        network: Option<Network>,
        others: Option<Arc<dyn Others>>,
    ) -> Self {
        let mut options = DatabaseOptions::new(dir.join("db"), dir.join("key"));
        options.sync = false;
        let db = Database::open(options).unwrap();
        hostrix_database::migrations::migrate(&db).await.unwrap();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let stores = Stores::new(Arc::new(db), Arc::clone(&clock));
        let keyring = Keyring::with_key(MasterKey::generate().unwrap());
        let masks = Masks::default();
        let vault = Vault::new(stores.clone(), keyring).masking(masks.clone());
        let alerts = Arc::new(Alerts::default());
        let databases = Databases::new(Parts {
            store: Arc::new(stores.resources()),
            hosts: BTreeMap::from([("server".to_owned(), host)]),
            others,
            vault: vault.clone(),
            network,
            keep_days: 7,
            events: Arc::clone(&alerts) as Arc<dyn EventSink>,
            clock,
        });
        Self {
            databases,
            vault,
            masks,
            stores,
            alerts,
            organization: OrganizationId::new(),
        }
    }

    pub async fn make(&self, name: &str, engine: Engine) -> ResourceId {
        self.make_at(name, engine, None).await
    }

    pub async fn make_at(&self, name: &str, engine: Engine, version: Option<&str>) -> ResourceId {
        let new = NewDatabase {
            organization: self.organization,
            name: name.to_owned(),
            engine,
            version: version.map(str::to_owned),
            capacity: hostrix_contracts::cloud::Capacity {
                cpu_millis: 1000,
                memory_mib: 768,
                disk_mib: 2048,
                gpus: 0,
            },
        };
        let made = self.databases.create(name, None, new).await.unwrap();
        made.resource.id
    }

    pub async fn get(&self, id: ResourceId) -> (Resource, DatabaseSpec) {
        let all = self.databases.list(None).await.unwrap();
        let one = all.into_iter().find(|one| one.id == id).unwrap();
        let spec = one.spec().unwrap();
        (one, spec)
    }

    pub async fn ask(&self, id: ResourceId, ask: Ask) -> HostrixResult<()> {
        loop {
            let (one, _) = self.get(id).await;
            let key = format!("{ask:?}-{}", one.version);
            let asked = self.databases.ask(key, None, &one, None, ask.clone()).await;
            match asked {
                // Something was seen of it meanwhile.
                Err(e) if e.to_string().contains("read it again") => {}
                asked => return asked.map(drop),
            }
        }
    }

    /// The secret `name` of an application.
    pub async fn secret(&self, app: AppId, name: &str) -> Option<String> {
        let secret = self.vault.get(app, name).await.ok()?;
        Some(secret.expose().clone())
    }

    pub async fn app(&self, name: &str) -> AppId {
        let new = hostrix_database::stores::NewApp::new(name);
        self.stores.apps().create(new).await.unwrap().id
    }
}
