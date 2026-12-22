//! The routes of the proxy, by domain, replaced whole at each change.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use hostrix_contracts::model::Route;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};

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
}

impl Entry {
    /// The upstreams in the order to try them: the next in turn first.
    pub(crate) fn order(&self) -> Vec<String> {
        let count = self.route.upstreams.len();
        if count == 0 {
            return Vec::new();
        }
        let first = self.next.fetch_add(1, Ordering::Relaxed) % count;
        (0..count)
            .map(|i| self.route.upstreams[(first + i) % count].clone())
            .collect()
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

impl Routes {
    fn snapshot(&self) -> Arc<Table> {
        Arc::clone(
            &self
                .table
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn replace(&self, change: impl FnOnce(&mut Table)) {
        let mut guard = self
            .table
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut table = Table::clone(&guard);
        change(&mut table);
        *guard = Arc::new(table);
    }

    /// Adds or replaces the route of its domain.
    pub fn set(&self, route: Route) -> HostrixResult<()> {
        self.set_all(vec![route])
    }

    /// Adds or replaces several routes in one change: a request sees all
    /// of them or none; nothing changes when one is wrong.
    pub fn set_all(&self, routes: Vec<Route>) -> HostrixResult<()> {
        let mut checked = Vec::with_capacity(routes.len());
        for mut route in routes {
            route.domain = check_domain(&route.domain)?;
            for upstream in &route.upstreams {
                upstream.parse::<SocketAddr>().map_err(|_| {
                    HostrixError::invalid(format!("`{upstream}` is not an address and a port"))
                })?;
            }
            checked.push(route);
        }
        self.replace(|table| {
            for route in checked {
                Self::put(table, route);
            }
        });
        Ok(())
    }

    fn put(table: &mut Table, route: Route) {
        // The turn goes on where it was when the instances are the same.
        let next = table
            .get(&route.domain)
            .filter(|e| e.route.upstreams == route.upstreams)
            .map_or(0, |e| e.next.load(Ordering::Relaxed));
        table.insert(
            route.domain.clone(),
            Arc::new(Entry {
                route,
                next: AtomicUsize::new(next),
            }),
        );
    }

    /// Removes the route of `domain`; whether there was one.
    pub fn remove(&self, domain: &str) -> bool {
        let domain = normalize_host(domain);
        let mut removed = false;
        self.replace(|table| removed = table.remove(&domain).is_some());
        removed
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
