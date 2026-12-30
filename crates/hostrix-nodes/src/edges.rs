//! The edges: the nodes that answer the visitors near them, as this server
//! tells them.
//!
//! An edge listens on the ports of the web of its machine and has the same
//! proxy as this server (its routes, its cache, its limits). It answers
//! with the instances of the application it runs itself, else asks this
//! server through a stream it opens ([`Registry::answer_edges`]).
//!
//! - **Synchronized** ([`Edges::follow`]): what an edge answers for is made
//!   from the routes of now, for the applications that ask for the edges
//!   (`[edge] nodes = true`), in the regions and the countries they accept,
//!   with the certificates of their domains. An edge says the digest of what
//!   it applies: it is sent again when it is not that of now, whatever
//!   happened in between. It goes on with what it has while this server is
//!   away.
//! - **Purged** ([`Edges::purge`]): a purge goes to every edge, after what
//!   it answers for (the instances of a new release first). One that was
//!   away takes those it missed when it is back, or empties its cache when
//!   it missed too many.
//! - **Measured**: what each edge answered in the last hour, by application
//!   and by region ([`Edges::regions`]).
//!
//! [`Edges`] is a [`Proxy`] itself, around the one of this server: what
//! deploys knows one proxy, and its purges go everywhere.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_agent_protocol::{Command, Outcome};
use hostrix_contracts::access::Doors;
use hostrix_contracts::edge::{
    CacheCounts, EdgeCertificate, EdgeConfig, EdgeReport, EdgeRoute, EdgeTraffic, Purge,
};
use hostrix_contracts::model::{AppTraffic, Route, RouteChange, UpstreamStats};
use hostrix_contracts::ports::Proxy;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Timestamp;
use hostrix_core::id::AppId;
use tokio::time::Instant;

use crate::Registry;
use crate::cluster::ClusterRuntime;
use crate::placement::Candidate;
use crate::streams::done;

/// Between two rounds with the edges.
const ROUND: Duration = Duration::from_secs(1);

/// Between two reports of an edge.
const REPORT_EVERY: Duration = Duration::from_secs(5);

/// Before a node that is not an edge is asked again.
const ASKED_AGAIN: Duration = Duration::from_secs(60);

/// How long a certificate read is taken for that of now.
const CERTIFICATE_READ_FOR: Duration = Duration::from_secs(10);

/// How long an edge has to answer.
const SOON: Duration = Duration::from_secs(10);

/// How long a purge waits for the edges; those that are slower take it
/// after.
const PURGED_WITHIN: Duration = Duration::from_secs(5);

/// How many purges are kept for the edges that are away.
const PURGES_KEPT: usize = 500;

/// The most a message of purges says, in bytes.
const PURGES_SIZE: usize = 512 * 1024;

/// How many minutes are measured.
const MINUTES: usize = 60;

/// Gives the certificate that serves a domain, with its key.
pub type CertificateOf = Arc<dyn Fn(&str) -> Option<EdgeCertificate> + Send + Sync>;

/// The edges, and the proxy of this server.
#[derive(Clone)]
pub struct Edges(Arc<Inner>);

struct Inner {
    registry: Registry,
    proxy: Arc<dyn Proxy>,
    certificate: CertificateOf,
    /// Those read lately: they are on the disk.
    certificates: Mutex<HashMap<String, (Instant, EdgeCertificate)>>,
    /// What says which instance runs where.
    cluster: OnceLock<ClusterRuntime>,
    /// Whether the routes are all there: right after a start, an edge
    /// keeps what it has.
    ready: AtomicBool,
    state: Mutex<State>,
    /// One round at a time with each edge.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Default)]
struct State {
    edges: BTreeMap<String, Known>,
    /// The nodes that are not edges, and when they said so.
    others: HashMap<String, Instant>,
    /// The last purges, numbered.
    purges: VecDeque<(u64, AppId, Purge)>,
    last: u64,
}

/// What each application was asked.
type Counts = HashMap<AppId, (AppTraffic, CacheCounts)>;

/// What is known of an edge.
#[derive(Default)]
struct Known {
    report: EdgeReport,
    reported: Option<Instant>,
    /// Whether `report` holds counts to compare the next ones with.
    counted: bool,
    /// The last purge it took; `None`: not one since this server started.
    purged: Option<u64>,
    /// When it took the configuration it has.
    synchronized_at: Option<Timestamp>,
    /// Why it has not the one of now.
    late: Option<String>,
    /// Each minute, what it answered.
    minutes: VecDeque<(i64, Counts)>,
}

/// An edge, as it is now.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EdgeView {
    /// Its node.
    pub node: String,
    /// Its region.
    pub region: String,
    /// The country of its region, when it is known.
    pub country: Option<String>,
    /// Whether it is connected.
    pub connected: bool,
    /// Whether what it answers for is what it should.
    pub synchronized: bool,
    /// When it took what it answers for.
    pub synchronized_at: Option<Timestamp>,
    /// What is wrong: why it is late, what it could not apply.
    pub problems: Vec<String>,
    /// What it answered in the last hour.
    pub hour: Measured,
}

/// What a region answered for an application, or an edge for all of them.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Measured {
    /// The requests.
    pub requests: u64,
    /// Those answered 5xx.
    pub errors: u64,
    /// Half of them were answered within this, in milliseconds.
    pub p50_ms: Option<u64>,
    /// 95% of them were.
    pub p95_ms: Option<u64>,
    /// What the cache and the limits did.
    pub cache: CacheCounts,
}

impl Measured {
    /// What `traffic` and `cache` say.
    pub fn of(traffic: &AppTraffic, cache: CacheCounts) -> Self {
        let within = |percent| {
            traffic
                .percentile_ms(percent)
                .map(|ms| ms.min(hostrix_contracts::model::LATENCY_OVER_MS))
        };
        Measured {
            requests: traffic.requests,
            errors: traffic.by_class[4],
            p50_ms: within(50),
            p95_ms: within(95),
            cache,
        }
    }
}

/// A region with edges.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RegionView {
    /// Its name.
    pub region: String,
    /// Its edges that answer for the application.
    pub edges: Vec<String>,
    /// What they answered in the last hour.
    pub hour: Measured,
}

impl Known {
    /// Adds what `report` says since the one before, in the minute `now`.
    fn measure(&mut self, report: EdgeReport, now: i64) {
        if self.minutes.back().is_none_or(|(minute, _)| *minute != now) {
            self.minutes.push_back((now, HashMap::new()));
        }
        while self
            .minutes
            .front()
            .is_some_and(|(minute, _)| now - minute >= MINUTES as i64)
        {
            self.minutes.pop_front();
        }
        // What an edge heard of for the first time counted before is not of
        // this minute.
        let known = std::mem::replace(&mut self.counted, true);
        let before: HashMap<AppId, &EdgeTraffic> =
            self.report.apps.iter().map(|a| (a.app, a)).collect();
        if let Some((_, minute)) = self.minutes.back_mut().filter(|_| known) {
            for app in &report.apps {
                let (traffic, cache) = match before.get(&app.app) {
                    // It started again: all of it is new.
                    Some(b) if b.traffic.requests <= app.traffic.requests => {
                        (app.traffic.since(&b.traffic), app.cache.since(b.cache))
                    }
                    _ => (app.traffic, app.cache),
                };
                let sum = minute.entry(app.app).or_default();
                sum.0 = sum.0.plus(&traffic);
                sum.1 = sum.1.plus(cache);
            }
        }
        self.report = report;
    }

    /// What it answered in the last hour, for `app` or for all.
    fn hour(&self, app: Option<AppId>, now: i64) -> (AppTraffic, CacheCounts) {
        self.minutes
            .iter()
            .filter(|(minute, _)| now - minute < MINUTES as i64)
            .flat_map(|(_, apps)| apps)
            .filter(|(of, _)| app.is_none_or(|app| app == **of))
            .fold(Default::default(), |(traffic, cache), (_, more)| {
                (traffic.plus(&more.0), cache.plus(more.1))
            })
    }
}

impl std::fmt::Debug for Edges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Edges")
            .field("known", &self.state().edges.len())
            .finish_non_exhaustive()
    }
}

impl Edges {
    /// The edges among the nodes of `registry`, told of the routes of
    /// `proxy`, with the certificates `certificate` gives.
    pub fn new(registry: Registry, proxy: Arc<dyn Proxy>, certificate: CertificateOf) -> Self {
        Edges(Arc::new(Inner {
            registry,
            proxy,
            certificate,
            certificates: Mutex::default(),
            cluster: OnceLock::new(),
            ready: AtomicBool::new(false),
            state: Mutex::default(),
            turns: Mutex::default(),
        }))
    }

    /// The instances of `cluster` that an edge runs answer first there.
    pub fn with_instances_of(&self, cluster: ClusterRuntime) {
        let _ = self.0.cluster.set(cluster);
    }

    /// The routes are all there, after a start: the edges are told from
    /// now on.
    pub fn ready(&self) {
        self.0.ready.store(true, Ordering::Release);
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known<T>(&self, node: &str, change: impl FnOnce(&mut Known) -> T) -> T {
        change(self.state().edges.entry(node.to_owned()).or_default())
    }

    fn minute(&self) -> i64 {
        self.0.registry.clock.now().timestamp() / 60
    }

    /// Follows the edges until `stop` turns true.
    pub async fn follow(self, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(ROUND);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut rounds: HashMap<String, crate::agent::AbortOnDrop> = HashMap::new();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.wait_for(|s| *s) => break,
            }
            for node in self.0.registry.may_be_edges() {
                if rounds.get(&node).is_some_and(|r| !r.0.is_finished()) {
                    continue;
                }
                let (edges, name) = (self.clone(), node.clone());
                let round = tokio::spawn(async move {
                    if let Err(error) = edges.round(&name).await {
                        tracing::debug!(node = name, %error, "an edge is not up to date");
                    }
                });
                rounds.insert(node, crate::agent::AbortOnDrop(round));
            }
        }
    }

    /// One round with `node`: what it says, what it should answer for, what
    /// it should no longer give.
    async fn round(&self, node: &str) -> HostrixResult<()> {
        let turn = Arc::clone(
            self.0
                .turns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(node.to_owned())
                .or_default(),
        );
        let _turn = turn.lock().await;
        if !self.asked(node).await? || !self.0.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        let told = self.tell(node).await;
        let done = self.tell_purges(node).await.and(told);
        let late = done.as_ref().err().map(ToString::to_string);
        self.known(node, |known| known.late = late);
        done
    }

    /// Whether `node` is an edge; what it does is asked now and then.
    async fn asked(&self, node: &str) -> HostrixResult<bool> {
        {
            let state = self.state();
            if let Some(known) = state.edges.get(node)
                && known.reported.is_some_and(|at| at.elapsed() < REPORT_EVERY)
            {
                return Ok(true);
            }
            if state
                .others
                .get(node)
                .is_some_and(|at| at.elapsed() < ASKED_AGAIN)
            {
                return Ok(false);
            }
        }
        let outcome = self
            .0
            .registry
            .command(node, Command::EdgeReport, SOON)
            .await?;
        let Outcome::Edge { report } = outcome else {
            let mut state = self.state();
            state.edges.remove(node);
            state.others.insert(node.to_owned(), Instant::now());
            return Ok(false);
        };
        let minute = self.minute();
        self.state().others.remove(node);
        self.known(node, |known| {
            known.measure(*report, minute);
            known.reported = Some(Instant::now());
        });
        Ok(true)
    }

    /// Where `node` is; `None`: it is not registered any more.
    pub(crate) async fn place(&self, node: &str) -> HostrixResult<Option<Candidate>> {
        let all = self.0.registry.candidates().await?;
        Ok(all.into_iter().find(|c| c.name == node))
    }

    /// The certificate that serves `domain`, that of a few seconds ago at
    /// the most.
    fn certificate(&self, domain: &str) -> Option<EdgeCertificate> {
        let read = || {
            let read = self.0.certificates.lock();
            read.unwrap_or_else(PoisonError::into_inner)
        };
        if let Some((at, found)) = read().get(domain)
            && at.elapsed() < CERTIFICATE_READ_FOR
        {
            return Some(found.clone());
        }
        let found = (self.0.certificate)(domain);
        let mut read = read();
        read.retain(|_, (at, _)| at.elapsed() < CERTIFICATE_READ_FOR);
        if let Some(found) = &found {
            read.insert(domain.to_owned(), (Instant::now(), found.clone()));
        }
        found
    }

    /// All `edge` answers for now.
    pub(crate) async fn config(&self, edge: &Candidate) -> HostrixResult<EdgeConfig> {
        let mut config = EdgeConfig {
            origin: self.0.registry.origin_ticket(&edge.name),
            ..EdgeConfig::default()
        };
        let mut certificates = BTreeMap::new();
        for route in self.0.proxy.routes().await? {
            let mut policy = route.edge;
            if !policy.served_in(edge.region(), edge.country.as_deref()) {
                continue;
            }
            if let Some(found) = self.certificate(&route.domain) {
                certificates.insert(found.domain.clone(), found);
            }
            let ports: BTreeSet<u16> = route
                .upstreams
                .iter()
                .filter_map(|u| u.parse::<SocketAddr>().ok())
                .map(|a| a.port())
                .collect();
            let mut here = self.0.cluster.get().map(|c| c.behind(&edge.name, &ports));
            if route.access.people.is_some() || route.closed.is_some() || route.forward.is_some() {
                // Who enters is asked here, at each request: the edge keeps
                // nothing, and reaches no instance by itself.
                here = None;
                policy.cache = false;
                policy.rules.clear();
            }
            config.routes.push(EdgeRoute {
                domain: route.domain,
                app: route.app,
                force_https: route.force_https,
                policy,
                here: here.unwrap_or_default(),
            });
        }
        config.routes.sort_by(|a, b| a.domain.cmp(&b.domain));
        config.certificates = certificates.into_values().collect();
        Ok(config)
    }

    /// Gives `node` what it answers for, when it has something else.
    async fn tell(&self, node: &str) -> HostrixResult<()> {
        let Some(edge) = self.place(node).await? else {
            return Ok(());
        };
        let bytes = serde_json::to_vec(&self.config(&edge).await?)
            .map_err(|e| HostrixError::other(e.to_string()))?;
        let digest = crate::digest(&bytes);
        if self.known(node, |known| known.report.config.as_ref() == Some(&digest)) {
            return Ok(());
        }
        let command = |ticket| Command::EdgeConfig {
            digest: digest.clone(),
            ticket,
        };
        self.0.registry.send(node, bytes, command).await?;
        let now = self.0.registry.clock.now();
        self.known(node, |known| {
            known.report.config = Some(digest.clone());
            known.synchronized_at = Some(now);
            // What it could not apply is asked at the next round.
            known.reported = None;
        });
        tracing::info!(node, digest, "the edge answers for what it should");
        Ok(())
    }

    /// Tells `node` the purges it has not had.
    async fn tell_purges(&self, node: &str) -> HostrixResult<()> {
        loop {
            let (all, purges, upto) = {
                let mut state = self.state();
                let last = state.last;
                let had = state.edges.entry(node.to_owned()).or_default().purged;
                if had == Some(last) {
                    return Ok(());
                }
                let first = state.purges.front().map_or(last + 1, |(n, _, _)| *n);
                match had {
                    // It missed none that is not here any more.
                    Some(had) if had + 1 >= first => {
                        let mut size = 0;
                        let mut upto = had;
                        let mut some = Vec::new();
                        for (n, app, purge) in state.purges.iter().filter(|(n, _, _)| *n > had) {
                            size += purge.size() + 128;
                            if size > PURGES_SIZE && !some.is_empty() {
                                break;
                            }
                            some.push((*app, purge.clone()));
                            upto = *n;
                        }
                        (false, some, upto)
                    }
                    _ => (true, Vec::new(), last),
                }
            };
            let command = Command::EdgePurge { all, purges };
            done(self.0.registry.command(node, command, SOON).await?)?;
            self.known(node, |known| known.purged = Some(upto));
        }
    }

    /// Every edge known, by name.
    pub async fn all(&self) -> HostrixResult<Vec<EdgeView>> {
        let now = self.minute();
        let places = self.0.registry.candidates().await?;
        let mut views = Vec::new();
        for place in places {
            if !self.state().edges.contains_key(&place.name) {
                continue;
            }
            // What it should have is made again: it may just have changed.
            let bytes = serde_json::to_vec(&self.config(&place).await?)
                .map_err(|e| HostrixError::other(e.to_string()))?;
            let digest = crate::digest(&bytes);
            let state = self.state();
            let Some(known) = state.edges.get(&place.name) else {
                continue;
            };
            let (traffic, cache) = known.hour(None, now);
            let mut problems: Vec<String> = known.late.iter().cloned().collect();
            problems.extend(known.report.problems.iter().cloned());
            views.push(EdgeView {
                region: place.region().to_owned(),
                country: place.country.clone(),
                connected: self.0.registry.connected(&place.name),
                synchronized: known.report.config.as_ref() == Some(&digest),
                synchronized_at: known.synchronized_at,
                problems,
                hour: Measured::of(&traffic, cache),
                node: place.name,
            });
        }
        Ok(views)
    }

    /// What each region answered for `app` in the last hour.
    pub async fn regions(&self, app: AppId) -> HostrixResult<Vec<RegionView>> {
        let now = self.minute();
        let mut regions: BTreeMap<String, (Vec<String>, AppTraffic, CacheCounts)> = BTreeMap::new();
        for place in self.0.registry.candidates().await? {
            let state = self.state();
            let Some(known) = state.edges.get(&place.name) else {
                continue;
            };
            let (traffic, cache) = known.hour(Some(app), now);
            let answers = known.report.apps.iter().any(|a| a.app == app);
            if traffic.requests == 0 && !answers {
                continue;
            }
            let (edges, sum, kept) = regions.entry(place.region().to_owned()).or_default();
            *sum = sum.plus(&traffic);
            *kept = kept.plus(cache);
            edges.push(place.name);
        }
        Ok(regions
            .into_iter()
            .map(|(region, (edges, traffic, cache))| RegionView {
                region,
                edges,
                hour: Measured::of(&traffic, cache),
            })
            .collect())
    }

    /// The edges, away or slow, that have not taken the last purge yet.
    pub fn behind(&self) -> Vec<String> {
        let state = self.state();
        state
            .edges
            .iter()
            .filter(|(_, known)| known.purged != Some(state.last))
            .map(|(node, _)| node.clone())
            .collect()
    }
}

#[async_trait]
impl Proxy for Edges {
    async fn set_route(&self, route: Route) -> HostrixResult<()> {
        self.0.proxy.set_route(route).await
    }

    async fn apply(&self, change: RouteChange) -> HostrixResult<RouteChange> {
        self.0.proxy.apply(change).await
    }

    async fn restore(&self, before: RouteChange) -> HostrixResult<()> {
        self.0.proxy.restore(before).await
    }

    async fn doors(&self, domains: &[String], doors: Doors) -> HostrixResult<()> {
        self.0.proxy.doors(domains, doors).await
    }

    async fn serves_https(&self, domain: &str) -> bool {
        self.0.proxy.serves_https(domain).await
    }

    async fn remove_route(&self, domain: &str) -> HostrixResult<()> {
        self.0.proxy.remove_route(domain).await
    }

    async fn routes(&self) -> HostrixResult<Vec<Route>> {
        self.0.proxy.routes().await
    }

    async fn upstream_stats(
        &self,
        upstreams: &[String],
    ) -> HostrixResult<Option<Vec<UpstreamStats>>> {
        self.0.proxy.upstream_stats(upstreams).await
    }

    async fn traffic(&self) -> HostrixResult<Option<HashMap<AppId, AppTraffic>>> {
        self.0.proxy.traffic().await
    }

    /// Here first, for the edges to ask what is new; then at the edges, each
    /// told what it answers for before.
    async fn purge(&self, app: AppId, purge: &Purge) -> HostrixResult<u64> {
        let gone = self.0.proxy.purge(app, purge).await?;
        let known: Vec<String> = {
            let mut state = self.state();
            state.last += 1;
            let number = state.last;
            state.purges.push_back((number, app, purge.clone()));
            while state.purges.len() > PURGES_KEPT {
                state.purges.pop_front();
            }
            state.edges.keys().cloned().collect()
        };
        let connected = known
            .into_iter()
            .filter(|node| self.0.registry.connected(node))
            .map(|node| {
                let edges = self.clone();
                // Goes on by itself when it takes too long.
                tokio::spawn(async move {
                    if let Err(error) = edges.round(&node).await {
                        tracing::warn!(node, %error, "an edge is not purged yet: tried again");
                    }
                })
            })
            .collect::<Vec<_>>();
        let all = async {
            for one in connected {
                let _ = one.await;
            }
        };
        let _ = tokio::time::timeout(PURGED_WITHIN, all).await;
        Ok(gone)
    }

    async fn cache_counts(&self, app: AppId) -> HostrixResult<Option<CacheCounts>> {
        self.0.proxy.cache_counts(app).await
    }
}
