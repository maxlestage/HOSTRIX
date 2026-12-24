//! # Hostrix hostrix-network
//!
//! The internal network of the applications: how they reach each other.
//!
//! - every application exposed gets a **service port** of its own
//!   ([`ServicePorts`]), stable across its releases and the restarts of
//!   the server (kept in a file): `127.0.0.1:40001` is always `api`, while
//!   its instances change ports at each release;
//! - on that port, a **forwarder** passes the connections (any TCP: HTTP,
//!   gRPC, a database protocol) to the live instances of the application,
//!   in turn, skipping an instance that refuses ([`Network::expose`]);
//!   the instances change without closing the connections under way;
//! - the instances learn where the others are: `HOSTRIX_SERVICE_API=
//!   127.0.0.1:40001` for each application exposed ([`Network::env`]),
//!   `host.docker.internal` in place of the loopback for containers (whose
//!   engine maps it to the server);
//! - the service ports listen on the loopback by default, never on the
//!   public address: what is public goes through the proxy;
//! - applications can be **kept apart** ([`Between::Restricted`]): an
//!   application then learns only where the applications it was given are
//!   ([`Network::allow`], [`Network::env_for`]), and who keeps the server
//!   (`hostrix-agent`, a [`Segmenter`]) is told which ports each one
//!   listens on and may reach ([`Network::plan`]), for the kernel to refuse
//!   the rest.

pub mod private;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use hostrix_contracts::activity::Activity;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
pub use hostrix_native::broker::{Reach, Segmenter};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// The name containers give to the server.
pub const CONTAINER_HOST: &str = "host.docker.internal";

/// The name of the server for an instance: in a container, or not.
pub const fn server_for(container: bool) -> &'static str {
    if container {
        CONTAINER_HOST
    } else {
        "127.0.0.1"
    }
}

/// The variable telling where `name` is: `HOSTRIX_SERVICE_<NAME>`, dashes
/// as underscores.
pub fn variable(name: &str) -> String {
    format!(
        "HOSTRIX_SERVICE_{}",
        name.to_ascii_uppercase().replace('-', "_")
    )
}

/// The service ports, one per application, kept in a file.
#[derive(Debug)]
pub struct ServicePorts {
    file: Option<PathBuf>,
    range: RangeInclusive<u16>,
    ports: Mutex<BTreeMap<AppId, u16>>,
}

impl ServicePorts {
    /// Ports from `range`, kept in `file` (read if it exists).
    pub fn open(file: &Path, range: RangeInclusive<u16>) -> HostrixResult<Self> {
        let ports = match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                HostrixError::Config(format!("{} cannot be read: {e}", file.display()))
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(ServicePorts {
            file: Some(file.to_path_buf()),
            range,
            ports: Mutex::new(ports),
        })
    }

    /// Ports from `range`, kept in memory only.
    pub fn in_memory(range: RangeInclusive<u16>) -> Self {
        ServicePorts {
            file: None,
            range,
            ports: Mutex::default(),
        }
    }

    fn save(&self, ports: &BTreeMap<AppId, u16>) -> HostrixResult<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text =
            serde_json::to_string_pretty(ports).map_err(|e| HostrixError::other(e.to_string()))?;
        let partial = file.with_extension("partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(partial, file)?;
        Ok(())
    }

    /// The port of `app`: the one it has, or the first free one.
    pub fn of(&self, app: AppId) -> HostrixResult<u16> {
        let mut ports = self.ports.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(port) = ports.get(&app) {
            return Ok(*port);
        }
        let taken: Vec<u16> = ports.values().copied().collect();
        let port = self
            .range
            .clone()
            .find(|p| !taken.contains(p))
            .ok_or_else(|| {
                HostrixError::LimitExceeded(format!(
                    "every service port from {} to {} is taken",
                    self.range.start(),
                    self.range.end()
                ))
            })?;
        ports.insert(app, port);
        self.save(&ports)?;
        Ok(port)
    }

    /// The port of `app`, when it has one.
    pub fn known(&self, app: AppId) -> Option<u16> {
        self.ports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&app)
            .copied()
    }

    /// Gives the port of `app` back (the application is deleted).
    pub fn release(&self, app: AppId) -> HostrixResult<Option<u16>> {
        let mut ports = self.ports.lock().unwrap_or_else(PoisonError::into_inner);
        let port = ports.remove(&app);
        if port.is_some() {
            self.save(&ports)?;
        }
        Ok(port)
    }
}

struct Service {
    name: String,
    port: u16,
    upstreams: Arc<RwLock<Vec<SocketAddr>>>,
    next: Arc<AtomicUsize>,
    /// Where it listens besides, asked for this service.
    besides: Option<IpAddr>,
    listeners: Vec<JoinHandle<()>>,
}

/// Forwards what arrives on `listener`, until it is stopped.
async fn serve(
    listener: TcpListener,
    upstreams: Arc<RwLock<Vec<SocketAddr>>>,
    next: Arc<AtomicUsize>,
    (app, activity): (AppId, Activity),
) {
    loop {
        let Ok((client, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let (upstreams, next) = (Arc::clone(&upstreams), Arc::clone(&next));
        let activity = activity.clone();
        tokio::spawn(async move {
            let _using = activity.using(app);
            if activity.ready(app).await {
                forward(client, upstreams, next).await;
            }
        });
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        for listener in &self.listeners {
            listener.abort();
        }
    }
}

/// What applications reach of each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Between {
    /// Every application learns where every other is, and may connect.
    #[default]
    Open,
    /// An application learns and reaches only what it was given.
    Restricted,
}

impl Between {
    /// From the configuration (`open` or `restricted`).
    pub fn parse(text: &str) -> HostrixResult<Self> {
        match text {
            "open" => Ok(Between::Open),
            "restricted" => Ok(Between::Restricted),
            other => Err(HostrixError::Config(format!(
                "network.between_apps ({other:?}) is open or restricted"
            ))),
        }
    }

    /// As the configuration writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Between::Open => "open",
            Between::Restricted => "restricted",
        }
    }
}

/// Who keeps the applications apart, and what it was last told.
#[derive(Default)]
struct Enforcement {
    segmenter: Option<Arc<dyn Segmenter>>,
    /// What was last applied; held while it is told again.
    told: tokio::sync::Mutex<Option<Vec<Reach>>>,
    /// Whether it took what it was last told.
    holds: std::sync::atomic::AtomicBool,
}

/// The internal network.
#[derive(Clone)]
pub struct Network {
    ports: Arc<ServicePorts>,
    listen: Vec<IpAddr>,
    services: Arc<Mutex<HashMap<AppId, Service>>>,
    between: Between,
    /// What each application was given to reach.
    links: Arc<RwLock<BTreeMap<AppId, BTreeSet<AppId>>>>,
    /// The addresses of the containers of each application.
    addresses: Arc<RwLock<BTreeMap<AppId, BTreeSet<Ipv4Addr>>>>,
    enforcement: Arc<Enforcement>,
    /// What is exposed without its name being told to the instances.
    untold: Arc<RwLock<BTreeSet<AppId>>>,
    /// Shared with who has the applications nobody uses sleep.
    activity: Activity,
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Network")
            .field("listen", &self.listen)
            .field("services", &self.lock().len())
            .field("between", &self.between)
            .finish_non_exhaustive()
    }
}

/// Passes one connection to an upstream, in turn, the next ones tried
/// when it refuses.
async fn forward(
    client: TcpStream,
    upstreams: Arc<RwLock<Vec<SocketAddr>>>,
    next: Arc<AtomicUsize>,
) {
    let candidates = upstreams
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if candidates.is_empty() {
        return;
    }
    let first = next.fetch_add(1, Ordering::Relaxed);
    for i in 0..candidates.len() {
        let upstream = candidates[(first + i) % candidates.len()];
        let connected =
            tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(upstream)).await;
        if let Ok(Ok(mut server)) = connected {
            let _ = server.set_nodelay(true);
            let mut client = client;
            let _ = client.set_nodelay(true);
            let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            return;
        }
        tracing::debug!(%upstream, "instance refused an internal connection");
    }
}

impl Network {
    /// A network giving `ports`, its service ports listening on `listen`.
    pub fn new(ports: ServicePorts, listen: Vec<IpAddr>) -> Self {
        Network {
            ports: Arc::new(ports),
            listen,
            services: Arc::default(),
            between: Between::Open,
            links: Arc::default(),
            addresses: Arc::default(),
            enforcement: Arc::default(),
            untold: Arc::default(),
            activity: Activity::default(),
        }
    }

    /// The same network, telling `activity` which applications are used,
    /// and waking those that sleep.
    #[must_use]
    pub fn with_activity(mut self, activity: Activity) -> Self {
        self.activity = activity;
        self
    }

    /// From now on the containers of `app` have these addresses (none:
    /// it runs no container). Told to who keeps the applications apart
    /// with the next change ([`Network::expose`]).
    pub fn set_addresses(&self, app: AppId, addresses: BTreeSet<Ipv4Addr>) {
        let mut all = self
            .addresses
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if addresses.is_empty() {
            all.remove(&app);
        } else {
            all.insert(app, addresses);
        }
    }

    /// The same network, the applications kept apart: each learns only
    /// what it was given, and `segmenter` (when there is one) has the rest
    /// refused.
    #[must_use]
    pub fn restricted(mut self, segmenter: Option<Arc<dyn Segmenter>>) -> Self {
        self.between = Between::Restricted;
        self.enforcement = Arc::new(Enforcement {
            segmenter,
            ..Enforcement::default()
        });
        self
    }

    /// What applications reach of each other here.
    pub fn between(&self) -> Between {
        self.between
    }

    /// Whether something is told to have the kernel refuse what was not
    /// given.
    fn enforces(&self) -> bool {
        self.between == Between::Restricted && self.enforcement.segmenter.is_some()
    }

    /// Whether the kernel refuses what was not given: who keeps the
    /// applications apart took what it was last told.
    pub fn enforced(&self) -> bool {
        self.enforces() && self.enforcement.holds.load(Ordering::SeqCst)
    }

    fn links(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<AppId, BTreeSet<AppId>>> {
        self.links.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on `links` says what each application was given (read from
    /// the database at the start).
    pub fn set_links(&self, links: BTreeMap<AppId, BTreeSet<AppId>>) {
        *self.links.write().unwrap_or_else(PoisonError::into_inner) = links;
    }

    /// `from` may reach `to` from now on. Answers whether that is new.
    pub fn allow(&self, from: AppId, to: AppId) -> bool {
        self.links
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(from)
            .or_default()
            .insert(to)
    }

    /// `from` no longer reaches `to`. Answers whether it did.
    pub fn deny(&self, from: AppId, to: AppId) -> bool {
        let mut links = self.links.write().unwrap_or_else(PoisonError::into_inner);
        let Some(given) = links.get_mut(&from) else {
            return false;
        };
        let had = given.remove(&to);
        if given.is_empty() {
            links.remove(&from);
        }
        had
    }

    /// Whether `from` reaches `to`: always when open, and itself; else
    /// when it was given.
    pub fn reaches(&self, from: AppId, to: AppId) -> bool {
        self.between == Between::Open
            || from == to
            || self
                .links()
                .get(&from)
                .is_some_and(|given| given.contains(&to))
    }

    /// Which ports each application listens on and may reach: its own
    /// instances, its own service port, and the service ports of what it
    /// was given. Every application exposed or given something is in it.
    pub fn plan(&self) -> Vec<Reach> {
        let links = self.links().clone();
        let addresses = self
            .addresses
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let services = self.lock();
        let mut apps: BTreeSet<AppId> = services.keys().copied().collect();
        apps.extend(links.keys());
        apps.into_iter()
            .map(|app| {
                let own = services.get(&app).map_or_else(BTreeSet::new, |service| {
                    service
                        .upstreams
                        .read()
                        .unwrap_or_else(PoisonError::into_inner)
                        .iter()
                        .map(SocketAddr::port)
                        .collect()
                });
                let reach = links
                    .get(&app)
                    .into_iter()
                    .flatten()
                    .chain([&app])
                    .filter_map(|to| self.ports.known(*to))
                    .collect();
                Reach {
                    app,
                    own,
                    reach,
                    addresses: addresses.get(&app).cloned().unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Tells who keeps the applications apart what each reaches now, when
    /// that changed since it was last told. Nothing to do when open, or
    /// when nothing enforces it.
    pub async fn enforce(&self) -> HostrixResult<()> {
        let Some(segmenter) = &self.enforcement.segmenter else {
            return Ok(());
        };
        if self.between != Between::Restricted {
            return Ok(());
        }
        // One at a time, and the plan read once the turn has come: the
        // last one told is the latest.
        let mut told = self.enforcement.told.lock().await;
        let plan = self.plan();
        if told.as_ref() == Some(&plan) {
            return Ok(());
        }
        let outcome = segmenter.segment(&plan).await;
        self.enforcement
            .holds
            .store(outcome.is_ok(), Ordering::SeqCst);
        outcome?;
        *told = Some(plan);
        Ok(())
    }

    /// [`Network::enforce`] without waiting for it, what fails logged.
    fn enforce_soon(&self) {
        if !self.enforces() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let network = self.clone();
        runtime.spawn(async move {
            if let Err(error) = network.enforce().await {
                tracing::warn!(%error, "what applications reach of each other could not be told to the agent: the rules before stay");
            }
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AppId, Service>> {
        self.services.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Exposes `app` (named `name`) on its service port, its connections
    /// going to `upstreams` from now on. Answers the port.
    pub async fn expose(
        &self,
        app: AppId,
        name: &str,
        upstreams: Vec<SocketAddr>,
    ) -> HostrixResult<u16> {
        let known = self.lock().get_mut(&app).map(|service| {
            *service
                .upstreams
                .write()
                .unwrap_or_else(PoisonError::into_inner) = upstreams.clone();
            service.name = name.to_owned();
            service.port
        });
        if let Some(port) = known {
            self.enforce_soon();
            return Ok(port);
        }
        let port = self.ports.of(app)?;
        let shared = Arc::new(RwLock::new(upstreams));
        let next = Arc::new(AtomicUsize::new(0));
        let mut listeners = Vec::new();
        for ip in &self.listen {
            let listener = match TcpListener::bind((*ip, port)).await {
                Ok(listener) => listener,
                Err(e) => {
                    for started in &listeners {
                        JoinHandle::abort(started);
                    }
                    return Err(HostrixError::Unavailable(format!(
                        "the service port {ip}:{port} of {name}: {e}"
                    )));
                }
            };
            listeners.push(tokio::spawn(serve(
                listener,
                Arc::clone(&shared),
                Arc::clone(&next),
                (app, self.activity.clone()),
            )));
        }
        tracing::info!(%app, name, port, "service exposed");
        self.lock().insert(
            app,
            Service {
                name: name.to_owned(),
                port,
                upstreams: shared,
                next,
                besides: None,
                listeners,
            },
        );
        self.enforce_soon();
        Ok(port)
    }

    /// [`Network::expose`] for what is no application (a database): no
    /// instance is told where it is but by who gives it. It listens on
    /// `besides` too, the bridge of the containers, whose applications
    /// would not reach it on the loopback.
    pub async fn expose_apart(
        &self,
        id: AppId,
        name: &str,
        upstreams: Vec<SocketAddr>,
        besides: Option<IpAddr>,
    ) -> HostrixResult<u16> {
        self.untold
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id);
        let port = self.expose(id, name, upstreams).await?;
        let everywhere = |ip: &IpAddr| ip.is_unspecified();
        let Some(ip) = besides.filter(|ip| {
            let listens = self.listen.contains(ip) || self.listen.iter().any(everywhere);
            !listens && self.lock().get(&id).is_some_and(|s| s.besides != besides)
        }) else {
            return Ok(port);
        };
        let listener = TcpListener::bind((ip, port)).await.map_err(|e| {
            HostrixError::Unavailable(format!("the service port {ip}:{port} of {name}: {e}"))
        })?;
        if let Some(service) = self.lock().get_mut(&id) {
            // The one before listened where the bridge no longer is.
            if service.besides.replace(ip).is_some()
                && let Some(before) = service.listeners.pop()
            {
                before.abort();
            }
            service.listeners.push(tokio::spawn(serve(
                listener,
                Arc::clone(&service.upstreams),
                Arc::clone(&service.next),
                (id, self.activity.clone()),
            )));
        }
        Ok(port)
    }

    /// The service port of `app`, when exposed.
    pub fn port(&self, app: AppId) -> Option<u16> {
        self.lock().get(&app).map(|s| s.port)
    }

    /// Stops exposing `app`; its port stays its own.
    pub fn withdraw(&self, app: AppId) -> bool {
        let had = self.lock().remove(&app).is_some();
        if had {
            self.enforce_soon();
        }
        had
    }

    /// Stops exposing `app` and gives its port back (it is deleted).
    pub fn forget(&self, app: AppId) -> HostrixResult<()> {
        self.withdraw(app);
        self.activity.forget(app);
        self.ports.release(app)?;
        self.set_addresses(app, BTreeSet::new());
        // What it was given, and what was given it, go with it.
        {
            let mut links = self.links.write().unwrap_or_else(PoisonError::into_inner);
            links.remove(&app);
            links.retain(|_, given| {
                given.remove(&app);
                !given.is_empty()
            });
        }
        self.enforce_soon();
        Ok(())
    }

    /// Where each application exposed is, for an instance: on the loopback
    /// for a process, through the server's name for a container.
    pub fn env(&self, container: bool) -> BTreeMap<String, String> {
        self.env_where(container, |_| true)
    }

    /// Where the applications `app` reaches are, for one of its instances:
    /// all of them when open, else itself and what it was given.
    pub fn env_for(&self, app: AppId, container: bool) -> BTreeMap<String, String> {
        self.env_where(container, |to| self.reaches(app, to))
    }

    fn env_where(
        &self,
        container: bool,
        wanted: impl Fn(AppId) -> bool,
    ) -> BTreeMap<String, String> {
        let host = server_for(container);
        let untold = self.untold.read().unwrap_or_else(PoisonError::into_inner);
        self.lock()
            .iter()
            .filter(|(app, _)| wanted(**app) && !untold.contains(app))
            .map(|(_, s)| (variable(&s.name), format!("{host}:{}", s.port)))
            .collect()
    }
}

#[cfg(test)]
mod tests;
