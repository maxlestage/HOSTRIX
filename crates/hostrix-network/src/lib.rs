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
//!   public address: what is public goes through the proxy.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// The name containers give to the server.
pub const CONTAINER_HOST: &str = "host.docker.internal";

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
    listeners: Vec<JoinHandle<()>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        for listener in &self.listeners {
            listener.abort();
        }
    }
}

/// The internal network.
#[derive(Clone)]
pub struct Network {
    ports: Arc<ServicePorts>,
    listen: Vec<IpAddr>,
    services: Arc<Mutex<HashMap<AppId, Service>>>,
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Network")
            .field("listen", &self.listen)
            .field("services", &self.lock().len())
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
        }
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
        if let Some(service) = self.lock().get_mut(&app) {
            *service
                .upstreams
                .write()
                .unwrap_or_else(PoisonError::into_inner) = upstreams;
            service.name = name.to_owned();
            return Ok(service.port);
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
            let upstreams = Arc::clone(&shared);
            let next = Arc::clone(&next);
            listeners.push(tokio::spawn(async move {
                loop {
                    let Ok((client, _)) = listener.accept().await else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    tokio::spawn(forward(client, Arc::clone(&upstreams), Arc::clone(&next)));
                }
            }));
        }
        tracing::info!(%app, name, port, "service exposed");
        self.lock().insert(
            app,
            Service {
                name: name.to_owned(),
                port,
                upstreams: shared,
                listeners,
            },
        );
        Ok(port)
    }

    /// The service port of `app`, when exposed.
    pub fn port(&self, app: AppId) -> Option<u16> {
        self.lock().get(&app).map(|s| s.port)
    }

    /// Stops exposing `app`; its port stays its own.
    pub fn withdraw(&self, app: AppId) -> bool {
        self.lock().remove(&app).is_some()
    }

    /// Stops exposing `app` and gives its port back (it is deleted).
    pub fn forget(&self, app: AppId) -> HostrixResult<()> {
        self.withdraw(app);
        self.ports.release(app)?;
        Ok(())
    }

    /// Where each application exposed is, for an instance: on the loopback
    /// for a process, through the server's name for a container.
    pub fn env(&self, container: bool) -> BTreeMap<String, String> {
        let host = if container {
            CONTAINER_HOST
        } else {
            "127.0.0.1"
        };
        self.lock()
            .values()
            .map(|s| (variable(&s.name), format!("{host}:{}", s.port)))
            .collect()
    }
}

#[cfg(test)]
mod tests;
