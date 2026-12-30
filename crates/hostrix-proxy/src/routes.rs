//! The routes of the proxy, by domain, replaced whole at each change.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use hostrix_contracts::model::{Balance, Route, RouteChange};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};

use crate::ORIGIN;

/// The host of a `Host` header or an authority: lower case, without port
/// or final dot.
pub fn normalize_host(host: &str) -> String {
    let host = host.trim();
    let without_port = if host.starts_with('[') {
        // An IPv6 address: `[::1]:8080`.
        host.split_once(']')
            .map_or(host, |(h, _)| h)
            .trim_start_matches('[')
    } else {
        host.rsplit_once(':')
            .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()))
            .map_or(host, |(h, _)| h)
    };
    without_port.trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) struct Entry {
    pub(crate) route: Route,
    next: AtomicUsize,
    /// The requests under way, by upstream.
    inflight: HashMap<String, Arc<AtomicUsize>>,
    /// How long each takes to answer, over the last requests, in
    /// microseconds; 0: not measured yet.
    latency: HashMap<String, Arc<AtomicU64>>,
    /// The networks refused.
    pub(crate) blocked: Vec<ipnet::IpNet>,
}

/// Of the requests that go to the fastest, one in so many goes to each in
/// turn: one that became faster is noticed.
const EXPLORED: usize = 16;

/// The cookie that keeps a client on its upstream.
pub const AFFINITY_COOKIE: &str = "hostrix_affinity";

/// What the affinity cookie holds for `upstream`: not its address.
pub fn affinity_of(upstream: &str) -> String {
    // FNV-1a: stable across restarts and versions.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in upstream.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// A step prime with `total`, near its golden section.
fn stride(total: u64) -> u64 {
    fn gcd(a: u64, b: u64) -> u64 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    (total * 618 / 1000..total)
        .find(|step| *step > 0 && gcd(*step, total) == 1)
        .unwrap_or(1)
}

/// A request under way to an upstream, until dropped.
pub(crate) struct InFlight(Arc<AtomicUsize>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether `path` is under `prefix` (`/api`: `/api`, `/api/x`, not `/apis`).
fn under(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    prefix.is_empty()
        || path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('?'))
}

impl Entry {
    pub(crate) fn new(route: Route, before: Option<&Entry>) -> Self {
        let next = before
            .filter(|e| e.route.upstreams == route.upstreams)
            .map_or(0, |e| e.next.load(Ordering::Relaxed));
        let mut inflight = HashMap::new();
        let mut latency = HashMap::new();
        let all = route
            .upstreams
            .iter()
            .chain(route.paths.iter().flat_map(|p| p.upstreams.iter()));
        for upstream in all {
            let counter = before
                .and_then(|e| e.inflight.get(upstream).cloned())
                .unwrap_or_default();
            inflight.insert(upstream.clone(), counter);
            let measure = before
                .and_then(|e| e.latency.get(upstream).cloned())
                .unwrap_or_default();
            latency.insert(upstream.clone(), measure);
        }
        let blocked = route
            .edge
            .block
            .iter()
            .filter_map(|text| hostrix_contracts::edge::network(text))
            .collect();
        Entry {
            route,
            next: AtomicUsize::new(next),
            inflight,
            latency,
            blocked,
        }
    }

    /// The path rule a request to `path` goes by: the longest matching.
    fn rule_for(&self, path: &str) -> Option<&hostrix_contracts::model::PathRoute> {
        self.route
            .paths
            .iter()
            .filter(|p| under(path, &p.prefix))
            .max_by_key(|p| p.prefix.trim_end_matches('/').len())
    }

    /// The application a request to `path` is for: that of its path rule,
    /// else that of the domain.
    pub(crate) fn app_for(&self, path: &str) -> hostrix_core::id::AppId {
        self.rule_for(path).map_or(self.route.app, |rule| rule.app)
    }

    /// The upstreams for a request to `path`, in the order to try them:
    /// those of the longest matching path, else those of the domain, the
    /// one of the client's `affinity` first when the route keeps clients,
    /// then as its balance says.
    pub(crate) fn order_for(&self, path: &str, affinity: Option<&str>) -> Vec<String> {
        let rotate = |list: &[String]| -> Vec<String> {
            if list.is_empty() {
                return Vec::new();
            }
            let first = self.next.fetch_add(1, Ordering::Relaxed) % list.len();
            (0..list.len())
                .map(|i| list[(first + i) % list.len()].clone())
                .collect()
        };
        if let Some(rule) = self.rule_for(path) {
            return rotate(&rule.upstreams);
        }
        let route = &self.route;
        let weight = |i: usize| route.weights.get(i).copied().unwrap_or(1);
        // The server of an edge comes after what the edge runs itself.
        let last = route.upstreams.iter().find(|u| *u == ORIGIN).cloned();
        let here = || route.upstreams.iter().filter(|u| *u != ORIGIN);
        let mut candidates: Vec<(String, u32)> = route
            .upstreams
            .iter()
            .enumerate()
            .map(|(i, u)| (u.clone(), weight(i)))
            .filter(|(u, w)| *w > 0 && u != ORIGIN)
            .collect();
        if candidates.is_empty() {
            candidates = here().map(|u| (u.clone(), 1)).collect();
        }
        if candidates.is_empty() {
            return last.into_iter().collect();
        }
        if route.sticky
            && let Some(wanted) = affinity
            && let Some(at) = candidates
                .iter()
                .position(|(u, _)| affinity_of(u) == wanted)
        {
            let kept = candidates.remove(at);
            let mut order = vec![kept.0];
            order.extend(candidates.into_iter().map(|(u, _)| u));
            order.extend(last);
            return order;
        }
        let turn = self.next.fetch_add(1, Ordering::Relaxed);
        let count = candidates.len();
        let first = match route.balance {
            Balance::LeastConnections => {
                // The fewest under way; among equals, each in turn.
                (0..count)
                    .map(|i| (turn + i) % count)
                    .min_by_key(|i| self.under_way(&candidates[*i].0))
                    .unwrap_or(0)
            }
            Balance::Latency if turn % EXPLORED != EXPLORED - 1 => (0..count)
                .map(|i| (turn + i) % count)
                .min_by_key(|i| self.expected(&candidates[*i].0))
                .unwrap_or(0),
            Balance::Latency => (turn / EXPLORED) % count,
            Balance::RoundRobin => {
                let total: u64 = candidates.iter().map(|(_, w)| u64::from(*w)).sum();
                // Not `turn` itself: an instance of weight 90 would get 90
                // requests in a row. A stride prime with the total visits
                // every place once a cycle, far from the one before.
                let total = total.max(1);
                let mut at = (turn as u64 % total) * stride(total) % total;
                candidates
                    .iter()
                    .position(|(_, w)| {
                        if at < u64::from(*w) {
                            true
                        } else {
                            at -= u64::from(*w);
                            false
                        }
                    })
                    .unwrap_or(0)
            }
        };
        (0..count)
            .map(|i| candidates[(first + i) % count].0.clone())
            .chain(last)
            .collect()
    }

    /// What is expected of `upstream`: how long it takes, more when it has
    /// requests under way; one not measured yet is tried first.
    fn expected(&self, upstream: &str) -> u64 {
        let took = self
            .latency
            .get(upstream)
            .map_or(0, |l| l.load(Ordering::Relaxed));
        took.saturating_mul(self.under_way(upstream) as u64 + 1)
    }

    /// `upstream` took `took` to answer.
    pub(crate) fn measured(&self, upstream: &str, took: Duration) {
        if let Some(latency) = self.latency.get(upstream) {
            let took = u64::try_from(took.as_micros())
                .unwrap_or(u64::MAX / 8)
                .clamp(1, u64::MAX / 8);
            let _ = latency.try_update(Ordering::Relaxed, Ordering::Relaxed, |before| {
                // The last ones weigh more: each a fifth.
                Some(if before == 0 {
                    took
                } else {
                    (before * 4 + took) / 5
                })
            });
        }
    }

    /// The requests under way to `upstream`.
    pub(crate) fn under_way(&self, upstream: &str) -> usize {
        self.inflight
            .get(upstream)
            .map_or(0, |c| c.load(Ordering::Relaxed))
    }

    /// Counts a request to `upstream` until the guard goes.
    pub(crate) fn track(&self, upstream: &str) -> Option<InFlight> {
        let counter = self.inflight.get(upstream)?;
        counter.fetch_add(1, Ordering::Relaxed);
        Some(InFlight(Arc::clone(counter)))
    }
}

type Table = HashMap<String, Arc<Entry>>;

/// The routes, replaced whole at each change.
#[derive(Default, Clone)]
pub struct Routes {
    table: Arc<RwLock<Arc<Table>>>,
}

impl std::fmt::Debug for Routes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Routes")
            .field("domains", &self.snapshot().len())
            .finish()
    }
}

fn check_domain(domain: &str) -> HostrixResult<String> {
    let domain = normalize_host(domain);
    let label_ok = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    let rest = domain.strip_prefix("*.").unwrap_or(&domain);
    if domain.len() > 253 || rest.is_empty() || !rest.split('.').all(label_ok) {
        return Err(HostrixError::invalid(format!(
            "`{domain}` is not a domain name"
        )));
    }
    Ok(domain)
}

/// `change` with its domains normalized, once what it says is checked: every
/// mistake is answered, not the first.
pub(crate) fn checked(mut change: RouteChange) -> HostrixResult<RouteChange> {
    let mut wrong = Vec::new();
    let mut domains = std::collections::BTreeSet::new();
    let mut check = |domain: &mut String, wrong: &mut Vec<String>| {
        match check_domain(domain) {
            Ok(normal) => *domain = normal,
            Err(error) => wrong.push(error.to_string()),
        }
        if !domains.insert(domain.clone()) {
            wrong.push(format!("`{domain}` is there twice"));
        }
    };
    for domain in &mut change.remove {
        check(domain, &mut wrong);
    }
    for route in &mut change.set {
        check(&mut route.domain, &mut wrong);
        let domain = &route.domain;
        let addresses = route
            .upstreams
            .iter()
            .chain(route.paths.iter().flat_map(|p| p.upstreams.iter()));
        for upstream in addresses {
            let usable = upstream == ORIGIN
                || upstream
                    .parse::<SocketAddr>()
                    .is_ok_and(|a| a.port() != 0 && !a.ip().is_unspecified());
            if !usable {
                wrong.push(format!(
                    "{domain}: `{upstream}` is not an address and a port"
                ));
            }
        }
        if !route.weights.is_empty() && route.weights.len() != route.upstreams.len() {
            wrong.push(format!(
                "{domain}: {} weights for {} instances",
                route.weights.len(),
                route.upstreams.len()
            ));
        }
        let mut prefixes = std::collections::BTreeSet::new();
        for path in &route.paths {
            if !path.prefix.starts_with('/') || path.prefix.contains(['?', '#', ' ']) {
                wrong.push(format!(
                    "{domain}: `{}` is not a path prefix (it starts with /)",
                    path.prefix
                ));
            }
            if !prefixes.insert(path.prefix.trim_end_matches('/')) {
                wrong.push(format!("{domain}: `{}` is there twice", path.prefix));
            }
        }
    }
    if wrong.is_empty() {
        Ok(change)
    } else {
        Err(HostrixError::invalid(format!(
            "the routes are refused: {}",
            wrong.join("; ")
        )))
    }
}

impl Routes {
    fn snapshot(&self) -> Arc<Table> {
        Arc::clone(
            &self
                .table
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Changes the table, replaced whole: a request sees what was there
    /// before, or all of the change.
    fn replace<T>(&self, change: impl FnOnce(&mut Table) -> T) -> T {
        let mut guard = self
            .table
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut table = Table::clone(&guard);
        let answer = change(&mut table);
        *guard = Arc::new(table);
        answer
    }

    /// Adds or replaces the route of its domain.
    pub fn set(&self, route: Route) -> HostrixResult<()> {
        self.set_all(vec![route])
    }

    /// Adds or replaces several routes in one change; nothing changes when
    /// one is wrong.
    pub fn set_all(&self, routes: Vec<Route>) -> HostrixResult<()> {
        let change = checked(RouteChange {
            set: routes,
            remove: Vec::new(),
        })?;
        self.exchange(change);
        Ok(())
    }

    /// Makes `change`, already checked; what puts back what was there.
    pub(crate) fn exchange(&self, change: RouteChange) -> RouteChange {
        self.replace(|table| {
            let mut before = RouteChange::default();
            let mut keep = |domain: &str, table: &Table| match table.get(domain) {
                Some(entry) => before.set.push(entry.route.clone()),
                None => before.remove.push(domain.to_owned()),
            };
            for domain in &change.remove {
                keep(domain, table);
                table.remove(domain);
            }
            for route in change.set {
                keep(&route.domain, table);
                let domain = route.domain.clone();
                let entry = Entry::new(route, table.get(&domain).map(|e| &**e));
                table.insert(domain, Arc::new(entry));
            }
            before
        })
    }

    /// The route of `domain` redirects HTTP to HTTPS from now on, whatever
    /// else changed it meanwhile; whether there was one to change.
    pub(crate) fn secure(&self, domain: &str) -> bool {
        self.edit(domain, |route| {
            !std::mem::replace(&mut route.force_https, true)
        })
    }

    /// The route of `domain` is closed for works or opened again, whatever
    /// else changed it meanwhile; whether there was one to change.
    pub(crate) fn close(&self, domain: &str, closed: Option<&str>) -> bool {
        self.edit(domain, |route| {
            let before = route.closed.take();
            route.closed = closed.map(str::to_owned);
            route.closed != before
        })
    }

    /// Changes the route of `domain` in place; `change` says whether it did.
    fn edit(&self, domain: &str, change: impl FnOnce(&mut Route) -> bool) -> bool {
        let domain = normalize_host(domain);
        self.replace(|table| {
            let Some(entry) = table.get(&domain) else {
                return false;
            };
            let mut route = entry.route.clone();
            if !change(&mut route) {
                return false;
            }
            let entry = Entry::new(route, Some(entry));
            table.insert(domain.clone(), Arc::new(entry));
            true
        })
    }

    /// Removes the route of `domain`; whether there was one.
    pub fn remove(&self, domain: &str) -> bool {
        let domain = normalize_host(domain);
        self.replace(|table| table.remove(&domain).is_some())
    }

    /// Every route, by domain.
    pub fn all(&self) -> Vec<Route> {
        let mut all: Vec<Route> = self.snapshot().values().map(|e| e.route.clone()).collect();
        all.sort_by(|a, b| a.domain.cmp(&b.domain));
        all
    }

    /// The route serving `host`: its own, or the wildcard of its parent.
    pub(crate) fn find(&self, host: &str) -> Option<Arc<Entry>> {
        let table = self.snapshot();
        let host = normalize_host(host);
        if let Some(entry) = table.get(&host) {
            return Some(Arc::clone(entry));
        }
        let (_, parent) = host.split_once('.')?;
        table.get(&format!("*.{parent}")).cloned()
    }
}
