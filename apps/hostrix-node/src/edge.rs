//! This node as an edge: it answers the visitors near it, on the ports of
//! the web of its machine, for the applications its server says.
//!
//! The proxy is that of hostrixd (`hostrix-proxy`): the same routes, cache,
//! limits and certificates. A request goes to an instance of the
//! application this node runs, when it runs one, else to the server,
//! through a stream the node opens over mutual TLS.
//!
//! What it answers for is kept on its disk (`<data-dir>/edge/config.json`,
//! with the keys of the certificates: readable by itself only): it starts
//! again with it, whether the server answers or not.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hostrix_contracts::edge::{EdgeConfig, EdgeReport, EdgeTraffic, Purge};
use hostrix_contracts::model::Route;
use hostrix_contracts::node::DataPlane;
use hostrix_contracts::ports::Proxy as _;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_nodes::agent::NodeEdge;
use hostrix_nodes::outpost::Dialer;
use hostrix_proxy::{HttpProxy, Limits, ORIGIN, Origin, Stream};
use hostrix_ssl::{Issued, Resolver};
use tokio::sync::watch;

/// Between two looks at the instances this node runs: one started again
/// listens on another port.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How long the requests under way have to end when the node stops.
const GRACE: Duration = Duration::from_secs(10);

/// The way to the server: what the configuration says opens it.
struct Way {
    dialer: Dialer,
    ticket: Mutex<String>,
}

#[async_trait::async_trait]
impl Origin for Way {
    async fn open(&self) -> std::io::Result<Box<dyn Stream>> {
        let ticket = self
            .ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if ticket.is_empty() {
            return Err(std::io::Error::other("the server did not say anything yet"));
        }
        let stream = self
            .dialer
            .dial(&ticket)
            .await
            .map_err(std::io::Error::other)?;
        Ok(Box::new(stream))
    }
}

/// What it answers for.
#[derive(Default)]
struct Applied {
    digest: Option<String>,
    config: EdgeConfig,
    problems: Vec<String>,
}

/// The edge of this node.
pub struct Edge {
    proxy: HttpProxy,
    certificates: Resolver,
    way: Arc<Way>,
    node: Arc<dyn DataPlane>,
    file: PathBuf,
    applied: Mutex<Applied>,
}

impl Edge {
    /// The edge that keeps its configuration in `dir` and opens its streams
    /// with `dialer`, its instances being those of `node`; what it answered
    /// for before is read again.
    pub fn open(
        dir: &std::path::Path,
        dialer: Dialer,
        node: Arc<dyn DataPlane>,
        limits: Limits,
    ) -> HostrixResult<Arc<Self>> {
        std::fs::create_dir_all(dir)?;
        let way = Arc::new(Way {
            dialer,
            ticket: Mutex::default(),
        });
        let certificates = Resolver::default();
        let proxy = HttpProxy::with_limits(limits)
            .with_certificates(certificates.clone())
            .with_origin(Arc::clone(&way) as Arc<dyn Origin>);
        let edge = Edge {
            proxy,
            certificates,
            way,
            node,
            file: dir.join("config.json"),
            applied: Mutex::default(),
        };
        match std::fs::read(&edge.file) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok((digest, config)) => edge.take(digest, config),
                Err(error) => {
                    tracing::warn!(%error, "what the edge answered for does not read: the server says it again");
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(Arc::new(edge))
    }

    /// Answers on `http`, and on `https` with the certificates it is given,
    /// until `stop` turns true.
    pub fn serve(
        self: &Arc<Self>,
        http: Option<tokio::net::TcpListener>,
        https: Option<tokio::net::TcpListener>,
        stop: &watch::Receiver<bool>,
    ) -> HostrixResult<()> {
        for (listener, tls) in [(http, false), (https, true)] {
            let Some(listener) = listener else {
                continue;
            };
            tracing::info!(address = %listener.local_addr()?, tls, "the edge answers here");
            let (proxy, stop) = (self.proxy.clone(), stop.clone());
            if tls {
                let config = self.certificates.server_config()?;
                tokio::spawn(proxy.serve_tls(listener, config, stop, GRACE));
            } else {
                tokio::spawn(proxy.serve(listener, stop, GRACE));
            }
        }
        let (edge, mut stop) = (Arc::clone(self), stop.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(LOOK_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick() => edge.route(),
                    _ = stop.wait_for(|s| *s) => break,
                }
            }
        });
        Ok(())
    }

    fn applied(&self) -> std::sync::MutexGuard<'_, Applied> {
        self.applied.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers for what `config` says from the next request. What is wrong
    /// in it is left out and said: the rest is answered.
    fn take(&self, digest: String, config: EdgeConfig) {
        let mut problems = Vec::new();
        self.way
            .ticket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&config.origin);
        let mut served = BTreeSet::new();
        for certificate in &config.certificates {
            let issued = Issued {
                chain_pem: certificate.chain_pem.clone(),
                key_pem: certificate.key_pem.clone(),
            };
            match self.certificates.set(&certificate.domain, &issued) {
                Ok(()) => {
                    served.insert(certificate.domain.to_ascii_lowercase());
                }
                Err(error) => problems.push(format!("{}: {error}", certificate.domain)),
            }
        }
        for domain in self.certificates.domains() {
            if !served.contains(&domain) {
                self.certificates.remove(&domain);
            }
        }
        {
            let mut applied = self.applied();
            applied.digest = Some(digest);
            applied.config = config;
            applied.problems = problems;
        }
        self.route();
    }

    /// Makes the routes what the configuration says, to the instances this
    /// node runs now.
    fn route(&self) {
        let mut applied = self.applied();
        let ports: HashMap<_, u16> = self
            .node
            .all_instances()
            .into_iter()
            .filter(|i| i.status.state == hostrix_contracts::model::InstanceState::Running)
            .map(|i| (i.id, i.port))
            .collect();
        let mut wanted: HashMap<String, Route> = HashMap::new();
        for route in &applied.config.routes {
            let mut upstreams: Vec<String> = route
                .here
                .iter()
                .filter_map(|instance| ports.get(instance))
                .map(|port| format!("127.0.0.1:{port}"))
                .collect();
            upstreams.push(ORIGIN.to_owned());
            wanted.insert(
                route.domain.clone(),
                Route {
                    domain: route.domain.clone(),
                    app: route.app,
                    upstreams,
                    // Without its certificate here, HTTPS would not open.
                    force_https: route.force_https
                        && self.certificates.find(&route.domain).is_some(),
                    weights: Vec::new(),
                    paths: Vec::new(),
                    balance: Default::default(),
                    sticky: false,
                    edge: route.policy.clone(),
                    // Asked at the server, which is all it reaches then.
                    access: Default::default(),
                    unlisted: false,
                    closed: None,
                    forward: None,
                },
            );
        }
        let table = self.proxy.table();
        for old in table.all() {
            match wanted.get(&old.domain) {
                Some(new) if *new == old => {
                    wanted.remove(&old.domain);
                }
                Some(_) => {}
                None => {
                    table.remove(&old.domain);
                }
            }
        }
        for (domain, route) in wanted {
            if let Err(error) = table.set(route) {
                let problem = format!("{domain}: {error}");
                if !applied.problems.contains(&problem) {
                    applied.problems.push(problem);
                }
            }
        }
    }
}

/// Writes `bytes` in `file`, readable by this account only, whole or not at
/// all.
fn keep(file: &std::path::Path, bytes: &[u8]) -> HostrixResult<()> {
    use std::io::Write as _;
    let new = file.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&new)?;
    out.write_all(bytes)?;
    out.sync_all()?;
    std::fs::rename(&new, file)?;
    Ok(())
}

#[async_trait::async_trait]
impl NodeEdge for Edge {
    async fn report(&self) -> EdgeReport {
        let (config, problems) = {
            let applied = self.applied();
            (applied.digest.clone(), applied.problems.clone())
        };
        let mut apps = Vec::new();
        for (app, traffic) in self
            .proxy
            .traffic()
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
        {
            let cache = self.proxy.cache_counts(app).await.ok().flatten();
            apps.push(EdgeTraffic {
                app,
                traffic,
                cache: cache.unwrap_or_default(),
            });
        }
        apps.sort_by_key(|a| a.app);
        EdgeReport {
            config,
            problems,
            apps,
        }
    }

    async fn apply(&self, digest: &str, config: EdgeConfig) -> HostrixResult<()> {
        let kept = serde_json::to_vec(&(digest, &config))
            .map_err(|e| HostrixError::other(e.to_string()))?;
        let file = self.file.clone();
        tokio::task::spawn_blocking(move || keep(&file, &kept))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??;
        self.take(digest.to_owned(), config);
        Ok(())
    }

    async fn purge(&self, all: bool, purges: Vec<(AppId, Purge)>) -> HostrixResult<()> {
        if all {
            let apps: BTreeSet<AppId> =
                self.applied().config.routes.iter().map(|r| r.app).collect();
            for app in apps {
                self.proxy.purge(app, &Purge::everything()).await?;
            }
        }
        for (app, purge) in purges {
            self.proxy.purge(app, &purge).await?;
        }
        Ok(())
    }
}

/// The listener of `address`: the one systemd keeps open for its port
/// (`hostrix-edge.socket`), or one of our own.
pub fn listener(
    address: Option<SocketAddr>,
    inherited: &mut Vec<std::net::TcpListener>,
) -> HostrixResult<Option<tokio::net::TcpListener>> {
    let Some(address) = address else {
        return Ok(None);
    };
    let handed = inherited
        .iter()
        .position(|l| l.local_addr().is_ok_and(|a| a.port() == address.port()));
    if let Some(index) = handed {
        let listener = inherited.swap_remove(index);
        listener.set_nonblocking(true)?;
        return Ok(Some(tokio::net::TcpListener::from_std(listener)?));
    }
    hostrix_proxy::listen(address).map(Some).map_err(|error| {
        HostrixError::Unavailable(format!("the edge cannot listen on {address}: {error}"))
    })
}

/// The sockets systemd gives.
pub fn inherited() -> Vec<std::net::TcpListener> {
    let mut given = listenfd::ListenFd::from_env();
    (0..given.len())
        .filter_map(|index| given.take_tcp_listener(index).ok().flatten())
        .collect()
}
