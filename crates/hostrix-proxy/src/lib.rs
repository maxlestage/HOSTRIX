//! # Hostrix hostrix-proxy
//!
//! The reverse proxy in front of the applications:
//!
//! - it speaks **HTTP/1.1 and HTTP/2** to clients on the same port (HTTP/2
//!   in clear text by prior knowledge here; over TLS once certificates
//!   come), and HTTP/1.1 to the instances, through a pool of connections;
//! - it routes **by domain**: the `Host` header (or the authority of
//!   HTTP/2), port and case ignored, matched exactly, then by a wildcard
//!   route (`*.example.com`) for sub-domains;
//! - the requests of a domain are shared **in turn** among the healthy
//!   instances of its application; an instance that refuses the
//!   connection is skipped for a request without a body, which goes to the
//!   next one;
//! - routes change **without dropping a connection**: the table is
//!   replaced whole, requests already under way finish where they were
//!   sent ([`HttpProxy`] implements the [`Proxy`] port of the core, which
//!   the deployer calls when a release goes live);
//! - a domain whose route asks for it is redirected to HTTPS (308), except
//!   the challenges of Let's Encrypt (`/.well-known/acme-challenge/`).
//!
//! An unknown domain is answered 404, an instance that cannot be reached
//! 502, one that does not answer in time 504, with a short page.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use hostrix_core::model::Route;
use hostrix_core::ports::Proxy;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::{Request, Response, StatusCode, Uri};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body as _, Incoming};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::TcpListener;

/// The body of what the proxy answers.
pub type Body = BoxBody<Bytes, hyper::Error>;

/// Where the challenges of Let's Encrypt are answered, never redirected.
pub const ACME_CHALLENGE: &str = "/.well-known/acme-challenge/";

/// How long an instance has to answer, headers included.
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);

/// The headers of one hop, never forwarded (RFC 9110, 7.6.1).
const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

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

struct Entry {
    route: Route,
    next: AtomicUsize,
}

impl Entry {
    /// The upstreams in the order to try them: the next in turn first.
    fn order(&self) -> Vec<String> {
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
    pub fn set(&self, mut route: Route) -> HostrixResult<()> {
        route.domain = check_domain(&route.domain)?;
        for upstream in &route.upstreams {
            upstream.parse::<SocketAddr>().map_err(|_| {
                HostrixError::invalid(format!("`{upstream}` is not an address and a port"))
            })?;
        }
        self.replace(|table| {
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
        });
        Ok(())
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
    fn find(&self, host: &str) -> Option<Arc<Entry>> {
        let table = self.snapshot();
        let host = normalize_host(host);
        if let Some(entry) = table.get(&host) {
            return Some(Arc::clone(entry));
        }
        let (_, parent) = host.split_once('.')?;
        table.get(&format!("*.{parent}")).cloned()
    }
}

/// The reverse proxy.
#[derive(Clone)]
pub struct HttpProxy {
    routes: Routes,
    client: Client<HttpConnector, Body>,
    timeout: Duration,
    https: bool,
}

impl std::fmt::Debug for HttpProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpProxy")
            .field("routes", &self.routes)
            .field("https", &self.https)
            .finish_non_exhaustive()
    }
}

impl Default for HttpProxy {
    fn default() -> Self {
        Self::new()
    }
}

fn page(status: StatusCode, text: &str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from(format!("{text}\n")))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::SERVER, HeaderValue::from_static("hostrix"));
    response
}

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    // The headers named by `Connection` are of this hop too.
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in named.iter().chain(HOP_BY_HOP.iter()) {
        headers.remove(name);
    }
}

impl HttpProxy {
    /// A proxy with no route, serving plain HTTP.
    pub fn new() -> Self {
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(5)));
        connector.set_nodelay(true);
        let client = Client::builder(TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(90))
            .build(connector);
        HttpProxy {
            routes: Routes::default(),
            client,
            timeout: UPSTREAM_TIMEOUT,
            https: false,
        }
    }

    /// The same, with `timeout` for the instances to answer.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The routes.
    pub fn table(&self) -> &Routes {
        &self.routes
    }

    /// Answers one request.
    pub async fn handle(&self, request: Request<Incoming>) -> Response<Body> {
        self.forward(request.map(|b| b.boxed())).await
    }

    async fn forward(&self, mut request: Request<Body>) -> Response<Body> {
        let host = request
            .uri()
            .authority()
            .map(|a| a.as_str().to_owned())
            .or_else(|| {
                request
                    .headers()
                    .get(header::HOST)
                    .and_then(|h| h.to_str().ok())
                    .map(str::to_owned)
            });
        let Some(host) = host else {
            return page(StatusCode::BAD_REQUEST, "no host in the request");
        };
        let Some(entry) = self.routes.find(&host) else {
            return page(
                StatusCode::NOT_FOUND,
                &format!("no application at {}", normalize_host(&host)),
            );
        };
        let path_and_query = request
            .uri()
            .path_and_query()
            .map_or("/", |p| p.as_str())
            .to_owned();

        if entry.route.force_https && !self.https && !path_and_query.starts_with(ACME_CHALLENGE) {
            let mut response = page(StatusCode::PERMANENT_REDIRECT, "moved to HTTPS");
            if let Ok(location) = HeaderValue::from_str(&format!(
                "https://{}{path_and_query}",
                normalize_host(&host)
            )) {
                response.headers_mut().insert(header::LOCATION, location);
            }
            return response;
        }

        // To the instance: HTTP/1.1, the host the client asked for.
        strip_hop_by_hop(request.headers_mut());
        if let Ok(value) = HeaderValue::from_str(&host) {
            request.headers_mut().insert(header::HOST, value);
        }
        *request.version_mut() = http::Version::HTTP_11;
        let retryable = request.body().is_end_stream();
        let upstreams = entry.order();
        if upstreams.is_empty() {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "the application has no instance running",
            );
        }
        let (parts, body) = request.into_parts();
        let mut body = Some(body);
        let mut last = page(StatusCode::BAD_GATEWAY, "the application cannot be reached");
        for upstream in upstreams {
            let Ok(uri) = format!("http://{upstream}{path_and_query}").parse::<Uri>() else {
                continue;
            };
            let mut attempt = Request::from_parts(
                parts.clone(),
                Full::new(Bytes::new())
                    .map_err(|never| match never {})
                    .boxed(),
            );
            *attempt.uri_mut() = uri;
            if let Some(body) = body.take() {
                *attempt.body_mut() = body;
            }
            match tokio::time::timeout(self.timeout, self.client.request(attempt)).await {
                Ok(Ok(response)) => {
                    let (mut parts, body) = response.into_parts();
                    strip_hop_by_hop(&mut parts.headers);
                    return Response::from_parts(parts, body.boxed());
                }
                Ok(Err(error)) => {
                    tracing::debug!(%upstream, %error, "instance not reached");
                    last = page(StatusCode::BAD_GATEWAY, "the application cannot be reached");
                    // Only a request without a body can go to another one.
                    if !(retryable && error.is_connect()) {
                        return last;
                    }
                }
                Err(_) => {
                    return page(
                        StatusCode::GATEWAY_TIMEOUT,
                        "the application did not answer in time",
                    );
                }
            }
        }
        last
    }

    /// Serves the clients connecting to `listener` until `stop` turns true;
    /// the connections under way finish first (at most `grace`).
    pub async fn serve(
        self,
        listener: TcpListener,
        mut stop: tokio::sync::watch::Receiver<bool>,
        grace: Duration,
    ) {
        let builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
        let graceful = hyper_util::server::graceful::GracefulShutdown::new();
        loop {
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                _ = stop.wait_for(|s| *s) => break,
            };
            let (stream, _) = match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    tracing::warn!(%error, "connection not accepted");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            let proxy = self.clone();
            let service = hyper::service::service_fn(move |request: Request<Incoming>| {
                let proxy = proxy.clone();
                async move { Ok::<_, Infallible>(proxy.handle(request).await) }
            });
            let connection = builder
                .serve_connection_with_upgrades(TokioIo::new(stream), service)
                .into_owned();
            let connection = graceful.watch(connection);
            tokio::spawn(async move {
                if let Err(error) = connection.await {
                    tracing::debug!(%error, "connection ended");
                }
            });
        }
        let _ = tokio::time::timeout(grace, graceful.shutdown()).await;
    }
}

#[async_trait]
impl Proxy for HttpProxy {
    async fn set_route(&self, route: Route) -> HostrixResult<()> {
        self.routes.set(route)
    }

    async fn remove_route(&self, domain: &str) -> HostrixResult<()> {
        self.routes.remove(domain);
        Ok(())
    }

    async fn routes(&self) -> HostrixResult<Vec<Route>> {
        Ok(self.routes.all())
    }
}

#[cfg(test)]
mod tests;
