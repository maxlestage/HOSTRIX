//! # Hostrix hostrix-proxy
//!
//! The reverse proxy in front of the applications:
//!
//! - it speaks **HTTP/1.1 and HTTP/2** to clients on the same port (HTTP/2
//!   in clear text by prior knowledge here; over TLS once certificates
//!   come), and HTTP/1.1 to the instances, through a pool of connections;
//! - it routes **by domain**: the `Host` header (or the authority of
//!   HTTP/2), port and case ignored, matched exactly, then by a wildcard
//!   route (`*.example.com`) for sub-domains ([`Routes`]);
//! - the requests of a domain are shared **in turn** among the healthy
//!   instances of its application; an instance that refuses the
//!   connection is skipped for a request without a body, which goes to the
//!   next one;
//! - routes change **without dropping a connection**: the table is
//!   replaced whole, requests already under way finish where they were
//!   sent ([`HttpProxy`] implements the [`Proxy`] port of the core, which
//!   the deployer calls when a release goes live);
//! - **WebSockets** (and any HTTP/1.1 upgrade) go through: once the
//!   instance accepts the upgrade, bytes flow both ways until one side
//!   closes;
//! - the instances learn who asked: `X-Forwarded-For` (the address of the
//!   client, replacing what a client could have written there),
//!   `X-Forwarded-Proto` and `X-Forwarded-Host` (`Forwarded` and the other
//!   `X-Forwarded-…` of a client are removed), and `X-Request-Id` (kept
//!   when given, made otherwise, and answered);
//! - text answers (HTML, CSS, JavaScript, JSON, SVG…) are **compressed**
//!   with gzip, as they stream, for clients that accept it, unless the
//!   instance compressed them already or forbade it (`no-transform`);
//! - **limits** ([`Limits`]): the size of a request body (413), the number
//!   of connections at once, the time to send the headers (against slow
//!   clients holding connections);
//! - **HTTPS** ([`HttpProxy::serve_tls`]): TLS by rustls, the certificate
//!   chosen by SNI among those of [`hostrix_ssl`], HTTP/2 or HTTP/1.1 by
//!   ALPN; a domain whose route asks for it is redirected from HTTP to
//!   HTTPS (308), except the challenges of Let's Encrypt
//!   (`/.well-known/acme-challenge/`), which the proxy answers itself;
//! - it **counts** what it saw: by instance (requests, failures, time to
//!   answer; `upstream_stats`), which canaries and the monitor judge by,
//!   and by application (`traffic`: requests by class of answer, those no
//!   instance answered, time to answer, requests under way and upgraded
//!   connections open), which the metrics keep.
//!
//! - it **keeps** the answers that may be shared and gives them again, for
//!   the applications that ask for it (`cache.rs`: `Cache-Control`, rules by
//!   path, variants, purges);
//! - it **slows down** who asks too much, and refuses the networks an
//!   application refuses (`abuse.rs`);
//! - it is the proxy of the **edges** too ([`Origin`]): the same routes,
//!   cache and limits near the visitors, the rest asked of the server.
//!
//! An unknown domain is answered 404, an instance that cannot be reached
//! 502, one that does not answer in time 504, with a short page.

use std::convert::Infallible;
use std::error::Error as StdError;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use std::collections::HashMap;

use hostrix_contracts::access::{
    COOKIES, DOOR, Doors, ENTER, Gate, KEY_HEADER, People, SAID_HEADERS, Verdict, Visit,
    without_ours,
};
use hostrix_contracts::edge::{CacheCounts, Purge};
use hostrix_contracts::model::{AppTraffic, LATENCY_BUCKETS_MS, Route, RouteChange, UpstreamStats};
use hostrix_contracts::ports::Proxy;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_contracts::trace::{self, Span, SpanSink, TraceContext};
use hostrix_core::clock::{Clock as _, SystemClock};
use hostrix_core::id::AppId;
use hostrix_core::secret::Secret;
use hostrix_ssl::{Challenges, Resolver};
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::{Method, Request, Response, StatusCode, Uri};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::body::{Body as _, Frame, Incoming};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

mod abuse;
mod cache;
mod home;
mod origin;
mod pages;
mod routes;
mod traffic;

pub use origin::{ORIGIN, Origin, Stream};
pub use routes::{Routes, normalize_host};

/// An error of a body.
pub type BoxError = Box<dyn StdError + Send + Sync>;

/// The body of what the proxy answers.
pub type Body = BoxBody<Bytes, BoxError>;

/// Where the challenges of Let's Encrypt are answered, never redirected.
pub const ACME_CHALLENGE: &str = "/.well-known/acme-challenge/";

/// The longest form taken for a password, and how long it may take to come.
const MOST_TYPED: usize = 8 * 1024;
const TYPED_WITHIN: Duration = Duration::from_secs(10);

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

const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const X_REAL_IP: HeaderName = HeaderName::from_static("x-real-ip");
const X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
const X_ROBOTS_TAG: HeaderName = HeaderName::from_static("x-robots-tag");

/// What the proxy allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The largest request body, in bytes.
    pub max_body: u64,
    /// How many client connections at once; the next ones wait.
    pub max_connections: usize,
    /// How long a client has to send the headers of a request.
    pub header_timeout: Duration,
    /// How long an instance has to answer, headers included.
    pub upstream_timeout: Duration,
    /// Answers smaller than this are not compressed, in bytes.
    pub compress_from: u64,
    /// What the answers kept may take, in bytes.
    pub cache: u64,
    /// The largest answer kept, in bytes.
    pub cache_object: u64,
    /// How many connections an address may hold; 0: as many as it likes.
    pub connections_per_address: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_body: 100 * 1024 * 1024,
            max_connections: 10_000,
            header_timeout: Duration::from_secs(10),
            upstream_timeout: Duration::from_secs(60),
            compress_from: 1024,
            cache: 128 * 1024 * 1024,
            cache_object: 8 * 1024 * 1024,
            connections_per_address: 1000,
        }
    }
}

/// A TLS connection that said what it wants, and was not answered yet.
pub type Hello = tokio_rustls::StartHandshake<TcpStream>;

/// Who is reached at the name `name`, beside the visitors.
struct Aside {
    name: String,
    to: Arc<dyn Fn(Hello, SocketAddr) + Send + Sync>,
}

impl std::fmt::Debug for Aside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Aside").field(&self.name).finish()
    }
}

/// The reverse proxy.
#[derive(Clone)]
pub struct HttpProxy {
    routes: Routes,
    client: Client<origin::Connector, Body>,
    limits: Arc<std::sync::RwLock<Limits>>,
    slots: Arc<Slots>,
    https: bool,
    requests: Arc<AtomicU64>,
    challenges: Option<Challenges>,
    seen: Arc<std::sync::Mutex<HashMap<String, UpstreamStats>>>,
    traffic: traffic::Traffic,
    certificates: Option<Resolver>,
    /// The ports it listens on itself: a route to them would go round.
    own_ports: Arc<std::sync::Mutex<std::collections::BTreeSet<u16>>>,
    /// Who else is reached on the port of HTTPS, by the name asked for.
    aside: Arc<std::sync::OnceLock<Aside>>,
    tracing: Arc<std::sync::RwLock<Tracing>>,
    /// Where the spans of the requests recorded go.
    spans: Option<Arc<dyn SpanSink>>,
    /// The address of HOSTRIX itself, once published.
    homes: Arc<std::sync::RwLock<Vec<Arc<home::Home>>>>,
    /// The answers kept.
    cache: cache::Cache,
    /// The requests of each address.
    asking: abuse::Asking,
    /// The connections of each address.
    holding: abuse::Holding,
    /// Who knows who enters the applications that ask.
    gate: Arc<std::sync::OnceLock<Arc<dyn Gate>>>,
    /// Whether it answers an edge, whose word is taken for the visitor.
    behind_edge: bool,
    /// How long a connection that asks nothing is kept.
    idle: Duration,
    /// Whether the applications are still coming back ([`HttpProxy::starting`]).
    starting: Arc<AtomicBool>,
}

/// How the proxy traces the requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tracing {
    /// Of a hundred traces it starts, how many are recorded.
    pub sample_percent: u8,
    /// Whether a request that comes with a trace (`traceparent`) stays in
    /// it, recorded or not as it says; otherwise every request starts one.
    pub continue_incoming: bool,
}

impl Default for Tracing {
    fn default() -> Self {
        Tracing {
            sample_percent: 100,
            continue_incoming: true,
        }
    }
}

impl std::fmt::Debug for HttpProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpProxy")
            .field("routes", &self.routes)
            .field("limits", &self.limits())
            .field("https", &self.https)
            .finish_non_exhaustive()
    }
}

impl Default for HttpProxy {
    fn default() -> Self {
        Self::new()
    }
}

fn full(bytes: impl Into<Bytes>) -> Body {
    Slices(bytes.into())
        .map_err(|never: Infallible| match never {})
        .boxed()
}

/// Bytes given piece by piece, as fast as the client takes them: given whole,
/// they would be over for this proxy long before a slow client has them, and
/// its connection idle.
struct Slices(Bytes);

impl hyper::body::Body for Slices {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>> {
        const SLICE: usize = 64 * 1024;
        let next = self.0.len().min(SLICE);
        let slice = (next > 0).then(|| Ok(hyper::body::Frame::data(self.0.split_to(next))));
        std::task::Poll::Ready(slice)
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_empty()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::SizeHint::with_exact(self.0.len() as u64)
    }
}

/// Marks an answer the proxy made itself, not an instance.
#[derive(Debug, Clone)]
struct ByProxy {
    /// What it says.
    text: String,
    /// Where the people of a site closed for works come in by.
    door: Option<&'static str>,
    /// Where they go once they typed the password they are asked for.
    asks: Option<String>,
}

/// The instance that answered.
#[derive(Debug, Clone)]
struct Served(String);

const TRACEPARENT: HeaderName = HeaderName::from_static(trace::TRACEPARENT);
const TRACESTATE: HeaderName = HeaderName::from_static(trace::TRACESTATE);
const TRACERESPONSE: HeaderName = HeaderName::from_static(trace::TRACERESPONSE);

fn page(status: StatusCode, text: &str) -> Response<Body> {
    let mut response = Response::new(full(format!("{text}\n")));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::SERVER, HeaderValue::from_static("hostrix"));
    response.extensions_mut().insert(ByProxy {
        text: text.to_owned(),
        door: None,
        asks: None,
    });
    response
}

/// What the visitors of a site closed for works get: `message`, or what
/// HOSTRIX says by itself.
fn closed(message: &str, door: bool) -> Response<Body> {
    let message = if message.is_empty() {
        pages::CLOSED
    } else {
        message
    };
    let mut response = page(StatusCode::SERVICE_UNAVAILABLE, message);
    response.extensions_mut().insert(ByProxy {
        text: message.to_owned(),
        door: door.then_some(DOOR),
        asks: None,
    });
    let headers = response.headers_mut();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("600"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The text of `body`, when it is short.
async fn short(mut body: Body) -> Option<String> {
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.ok()?.into_data() {
            read.extend_from_slice(&data);
        }
        if read.len() > MOST_TYPED {
            return None;
        }
    }
    String::from_utf8(read).ok()
}

/// How someone comes to the gate of an application.
struct Arrival {
    https: bool,
    peer: SocketAddr,
    /// The password form they sent.
    typed: Option<Secret<String>>,
}

/// Whether the headers ask to become a WebSocket. No other protocol is
/// switched to: over HTTP/2 without TLS (`h2c`), a client would then speak to
/// the application out of sight of the proxy, past its gate.
fn upgrade_of(headers: &HeaderMap) -> Option<HeaderValue> {
    let asks = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
    asks.then(|| headers.get(header::UPGRADE))
        .flatten()
        .filter(|to| to.as_bytes().eq_ignore_ascii_case(b"websocket"))
        .cloned()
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

/// Removes what a visitor claims of the way it came: the applications believe
/// these headers, that the proxy alone writes.
fn strip_claims(headers: &mut HeaderMap) {
    let claims =
        |name: &str| name == "forwarded" || name == "x-real-ip" || name.starts_with("x-forwarded-");
    let claimed: Vec<HeaderName> = headers
        .keys()
        .filter(|name| claims(name.as_str()))
        .cloned()
        .collect();
    for name in claimed {
        headers.remove(name);
    }
}

/// Whether `accept` (an `Accept-Encoding`) takes gzip.
fn accepts_gzip(accept: &str) -> bool {
    accept.split(',').any(|item| {
        let mut parts = item.split(';');
        let coding = parts.next().unwrap_or("").trim();
        let refused = parts.any(|p| {
            p.trim()
                .strip_prefix("q=")
                .and_then(|q| q.trim().parse::<f32>().ok())
                .is_some_and(|q| q <= 0.0)
        });
        (coding.eq_ignore_ascii_case("gzip") || coding == "*") && !refused
    })
}

fn compressible(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    essence.starts_with("text/")
        || matches!(
            essence.as_str(),
            "application/json"
                | "application/javascript"
                | "application/xml"
                | "application/manifest+json"
                | "application/ld+json"
                | "application/wasm"
                | "image/svg+xml"
        )
        || essence.ends_with("+json")
        || essence.ends_with("+xml")
}

/// Whether the error of a request comes from a body over the limit.
fn too_large(error: &(dyn StdError + 'static)) -> bool {
    let mut cause: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(e) = cause {
        if e.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        cause = e.source();
    }
    false
}

/// Whether an instance ended the connection before a word of its answer.
fn unanswered(error: &(dyn StdError + 'static)) -> bool {
    let mut cause: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(e) = cause {
        if let Some(e) = e.downcast_ref::<hyper::Error>()
            && (e.is_incomplete_message() || e.is_canceled() || e.is_closed())
        {
            return true;
        }
        if let Some(e) = e.downcast_ref::<std::io::Error>()
            && matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionAborted
            )
        {
            return true;
        }
        cause = e.source();
    }
    false
}

/// What asks the instances, and the origin of an edge.
fn client(origin: Option<Arc<dyn Origin>>) -> Client<origin::Connector, Body> {
    let mut http = HttpConnector::new();
    http.set_connect_timeout(Some(Duration::from_secs(5)));
    http.set_nodelay(true);
    Client::builder(TokioExecutor::new())
        .pool_idle_timeout(Duration::from_secs(90))
        .build(origin::Connector { http, origin })
}

impl HttpProxy {
    /// A proxy with no route, serving plain HTTP, with the default limits.
    pub fn new() -> Self {
        Self::with_limits(Limits::default())
    }

    /// The same, with `limits`.
    pub fn with_limits(limits: Limits) -> Self {
        HttpProxy {
            routes: Routes::default(),
            client: client(None),
            slots: Arc::new(Slots::new(limits.max_connections)),
            limits: Arc::new(std::sync::RwLock::new(limits)),
            https: false,
            requests: Arc::default(),
            starting: Arc::default(),
            challenges: None,
            seen: Arc::default(),
            traffic: traffic::Traffic::default(),
            certificates: None,
            own_ports: Arc::default(),
            aside: Arc::default(),
            tracing: Arc::default(),
            spans: None,
            homes: Arc::default(),
            cache: cache::Cache::default(),
            asking: abuse::Asking::default(),
            holding: abuse::Holding::default(),
            gate: Arc::default(),
            behind_edge: false,
            idle: IDLE,
        }
    }

    /// Which applications its requests use: those that sleep are woken.
    pub fn activity(&self) -> &hostrix_contracts::activity::Activity {
        &self.traffic.activity
    }

    /// The same, giving the span of every request recorded to `spans`.
    pub fn with_spans(mut self, spans: Arc<dyn SpanSink>) -> Self {
        self.spans = Some(spans);
        self
    }

    /// How it traces the requests, from the next one.
    pub fn set_tracing(&self, tracing: Tracing) {
        *self
            .tracing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tracing;
    }

    fn tracing(&self) -> Tracing {
        *self
            .tracing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The same, answering the ACME challenges of `challenges` (on any
    /// domain, routed or not).
    pub fn with_challenges(mut self, challenges: Challenges) -> Self {
        self.challenges = Some(challenges);
        self
    }

    /// The certificates it serves, known: a route that forces HTTPS without
    /// one is refused, rather than sending people to a page that cannot
    /// open.
    pub fn with_certificates(mut self, certificates: Resolver) -> Self {
        self.certificates = Some(certificates);
        self
    }

    /// The route of `domain`, now that it has a certificate, redirects HTTP
    /// to HTTPS; whether there was one to change.
    pub fn secure(&self, domain: &str) -> bool {
        self.has_certificate(domain) && self.routes.secure(domain)
    }

    fn has_certificate(&self, domain: &str) -> bool {
        self.certificates
            .as_ref()
            .is_none_or(|c| c.find(domain).is_some())
    }

    /// What `change` says is checked: its words, its certificates.
    fn checked(&self, change: RouteChange) -> HostrixResult<RouteChange> {
        let change = routes::checked(change)?;
        let without: Vec<&str> = change
            .set
            .iter()
            .filter(|r| r.force_https && !self.has_certificate(&r.domain))
            .map(|r| r.domain.as_str())
            .collect();
        if !without.is_empty() {
            return Err(HostrixError::invalid(format!(
                "the routes are refused: no certificate to serve {} over HTTPS",
                without.join(", ")
            )));
        }
        Ok(change)
    }

    /// Checks that each route, and each of its paths, has a destination
    /// that answers, other than this proxy. An application that sleeps has
    /// none until it is asked.
    async fn reached(&self, routes: &[Route]) -> HostrixResult<()> {
        let mut tried: HashMap<&str, tokio::task::JoinHandle<bool>> = HashMap::new();
        let mut groups = Vec::new();
        let sleeps =
            |app, upstreams: &[String]| upstreams.is_empty() && self.traffic.activity.asleep(app);
        for route in routes {
            let used: Vec<&str> = route
                .upstreams
                .iter()
                .zip(route.weights.iter().chain(std::iter::repeat(&1)))
                .filter(|(_, weight)| **weight > 0)
                .map(|(u, _)| u.as_str())
                .collect();
            if !sleeps(route.app, &route.upstreams) {
                groups.push((route.domain.clone(), used));
            }
            for path in &route.paths {
                if sleeps(path.app, &path.upstreams) {
                    continue;
                }
                groups.push((
                    format!("{}{}", route.domain, path.prefix),
                    path.upstreams.iter().map(String::as_str).collect(),
                ));
            }
        }
        for upstream in groups.iter().flat_map(|(_, used)| used) {
            if tried.contains_key(upstream) {
                continue;
            }
            let address = (*upstream).to_owned();
            let own = address.parse::<SocketAddr>().is_ok_and(|a| {
                a.ip().is_loopback()
                    && self
                        .own_ports
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains(&a.port())
            });
            tried.insert(
                upstream,
                tokio::spawn(async move {
                    !own && matches!(
                        tokio::time::timeout(REACHED_WITHIN, TcpStream::connect(address)).await,
                        Ok(Ok(_))
                    )
                }),
            );
        }
        let mut answers = std::collections::BTreeSet::new();
        for (upstream, trying) in tried {
            if trying.await.unwrap_or(false) {
                answers.insert(upstream);
            } else {
                tracing::warn!(%upstream, "a destination does not answer");
            }
        }
        let dead: Vec<String> = groups
            .iter()
            .filter(|(_, used)| !used.iter().any(|u| answers.contains(u)))
            .map(|(name, used)| {
                if used.is_empty() {
                    format!("{name} has no destination")
                } else {
                    format!("nothing answers for {name} at {}", used.join(", "))
                }
            })
            .collect();
        if dead.is_empty() {
            Ok(())
        } else {
            Err(HostrixError::Unavailable(format!(
                "the routes are refused: {}",
                dead.join("; ")
            )))
        }
    }

    /// Its limits, as they are now.
    pub fn limits(&self) -> Limits {
        *self
            .limits
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Applies `limits` from the next request (and connection) on: the
    /// connections and requests under way are not touched.
    pub fn reload(&self, limits: Limits) {
        self.slots.resize(limits.max_connections);
        self.cache.shrink(limits.cache);
        *self
            .limits
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = limits;
        tracing::info!(?limits, "proxy limits reloaded");
    }

    /// From now until [`HttpProxy::started`], the applications are coming
    /// back: a request for a domain without a route waits for it a moment, and
    /// is then told to come again, never that there is nothing there.
    pub fn starting(&self) {
        self.starting.store(true, Ordering::Release);
    }

    /// Every application that could come back is there: a domain without a
    /// route has none.
    pub fn started(&self) {
        self.starting.store(false, Ordering::Release);
    }

    /// Asks `gate` who enters the applications that ask it; until then,
    /// nobody enters them.
    pub fn set_gate(&self, gate: Arc<dyn Gate>) {
        // One is enough: the first stays.
        let _ = self.gate.set(gate);
    }

    /// The routes.
    pub fn table(&self) -> &Routes {
        &self.routes
    }

    /// While HOSTRIX starts, waits a moment for what `host` names to be back.
    /// `false`: it is not, and may still come.
    async fn back(&self, host: &str) -> bool {
        let patience = tokio::time::Instant::now() + STARTING_PATIENCE;
        while self.starting.load(Ordering::Acquire) {
            if self.home(host).is_some() || self.routes.find(host).is_some() {
                return true;
            }
            if tokio::time::Instant::now() >= patience {
                return false;
            }
            tokio::time::sleep(STARTING_LOOKS).await;
        }
        true
    }

    fn request_id(&self) -> String {
        let n = self.requests.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{nanos:x}-{n:x}")
    }

    /// Answers one request of the client at `peer`.
    pub async fn handle(&self, request: Request<Incoming>, peer: SocketAddr) -> Response<Body> {
        let request = request.map(|body| body.map_err(BoxError::from).boxed());
        let reader = pages::Reader::of(request.method(), request.headers());
        let response = self.forward(request, peer).await;
        match reader {
            Some(reader) => reader.page(response),
            None => response,
        }
    }

    async fn forward(&self, mut request: Request<Body>, peer: SocketAddr) -> Response<Body> {
        let limits = self.limits();
        if let Some(challenges) = &self.challenges
            && let Some(token) = request.uri().path().strip_prefix(ACME_CHALLENGE)
            && let Some(answer) = challenges.answer(token)
        {
            let mut response = Response::new(full(answer));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            return response;
        }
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
        // An edge says who asked it, and how.
        let (peer, https) = if self.behind_edge {
            origin::told(request.headers(), peer)
        } else {
            (peer, self.https)
        };
        if !self.back(&host).await {
            let mut response = page(
                StatusCode::SERVICE_UNAVAILABLE,
                "the applications are starting: try again in a moment",
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            return response;
        }
        if !self.behind_edge
            && let Some(home) = self.home(&host)
        {
            return self.at_home(&home, request, host, peer).await;
        }
        // It reaches what the edges answer for, nothing else.
        let found = self
            .routes
            .find(&host)
            .filter(|entry| !self.behind_edge || entry.route.edge.nodes);
        let Some(entry) = found else {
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

        if let Some(to) = &entry.route.forward
            && !path_and_query.starts_with(ACME_CHALLENGE)
        {
            return self.sent_to(to, &path_and_query, https);
        }
        if entry.route.force_https && !https && !path_and_query.starts_with(ACME_CHALLENGE) {
            let mut response = page(StatusCode::PERMANENT_REDIRECT, "moved to HTTPS");
            if let Ok(location) = HeaderValue::from_str(&format!(
                "https://{}{path_and_query}",
                normalize_host(&host)
            )) {
                response.headers_mut().insert(header::LOCATION, location);
            }
            return response;
        }

        if !self.behind_edge
            && let Some(refused) = self.refused(&entry, peer)
        {
            return refused;
        }

        // The body: within the limit, said or streamed.
        let declared = request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        if declared.is_some_and(|n| n > limits.max_body) {
            return page(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request body is too large",
            );
        }

        let typed = match self.typed(&entry, &mut request).await {
            Ok(typed) => typed,
            Err(answer) => return *answer,
        };
        let who = Arrival { https, peer, typed };
        let said = match self.enters(&entry, &request, &host, who).await {
            Ok(said) => said,
            Err(answer) => return *answer,
        };

        // From here the request is the application's to answer: counted.
        let app = entry.app_for(
            path_and_query
                .split_once('?')
                .map_or(path_and_query.as_str(), |(p, _)| p),
        );
        let under_way = self.traffic.begin(app);
        let unlisted = entry.route.unlisted;
        let started = std::time::Instant::now();
        // Its trace: the one it came with, or one that starts here. The
        // application receives the span of the proxy as its parent.
        let tracing = self.tracing();
        let came_with = request
            .headers()
            .get(&TRACEPARENT)
            .filter(|_| tracing.continue_incoming)
            .and_then(|v| v.to_str().ok())
            .and_then(TraceContext::parse);
        let context = match &came_with {
            Some(theirs) => theirs.child(),
            None => {
                // What others added for another trace does not follow.
                request.headers_mut().remove(&TRACESTATE);
                let mut root = TraceContext::root(false);
                root.sampled = TraceContext::within(&root.trace_id, tracing.sample_percent);
                root
            }
        };
        if let Ok(value) = HeaderValue::from_str(&context.to_string()) {
            request.headers_mut().insert(TRACEPARENT, value);
        }
        let recorded = (context.sampled && self.spans.is_some()).then(|| Span {
            trace_id: context.trace_id.clone(),
            span_id: context.span_id.clone(),
            parent_span_id: came_with.as_ref().map(|theirs| theirs.span_id.clone()),
            app,
            method: request.method().as_str().to_owned(),
            host: normalize_host(&host),
            path: path_and_query
                .split_once('?')
                .map_or(path_and_query.as_str(), |(p, _)| p)
                .to_owned(),
            status: 0,
            unanswered: false,
            started_at: SystemClock.now(),
            took_micros: 0,
            upstream: None,
            request_id: None,
        });
        let asked = Asked {
            host,
            path_and_query,
            peer,
            limits,
            app,
            https,
            kept: false,
            said,
        };
        // What is sent counts as it is read.
        let request = request.map(|body| match body.is_end_stream() {
            true => body,
            false => Flowing {
                body,
                flow: self.traffic.flow(app),
                back: false,
            }
            .boxed(),
        });
        let mut response = self.answered(entry, request, asked).await;
        let took = started.elapsed();
        let unanswered =
            response.status().is_server_error() && response.extensions().get::<ByProxy>().is_some();
        self.traffic
            .count(app, response.status().as_u16(), took, unanswered);
        if let (Some(mut span), Some(spans)) = (recorded, &self.spans) {
            span.status = response.status().as_u16();
            span.unanswered = unanswered;
            span.took_micros = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
            span.upstream = response.extensions().get::<Served>().map(|s| s.0.clone());
            span.request_id = response
                .headers()
                .get(&X_REQUEST_ID)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            spans.record(span);
        }
        if let Ok(value) = HeaderValue::from_str(&context.to_string()) {
            response.headers_mut().insert(TRACERESPONSE, value);
        }
        // What the application says of it itself is left.
        if unlisted && !response.headers().contains_key(&X_ROBOTS_TAG) {
            let value = HeaderValue::from_static("noindex");
            response.headers_mut().insert(X_ROBOTS_TAG, value);
        }
        response.map(|body| {
            // Counted first: under way until it is.
            let body = Flowing {
                body,
                flow: self.traffic.flow(app),
                back: true,
            };
            Guarded {
                body: body.boxed(),
                _guard: under_way,
            }
            .boxed()
        })
    }

    /// Sends a visitor to the same path of `to`. For good, but asked again
    /// after an hour: whoever changes their mind is not stuck with it.
    fn sent_to(&self, to: &str, path_and_query: &str, https: bool) -> Response<Body> {
        let secure = match self.routes.find(to) {
            Some(there) => there.route.force_https || (https && self.has_certificate(to)),
            None => https,
        };
        let scheme = if secure { "https" } else { "http" };
        let mut response = page(StatusCode::PERMANENT_REDIRECT, &format!("moved to {to}"));
        let headers = response.headers_mut();
        if let Ok(to) = HeaderValue::from_str(&format!("{scheme}://{to}{path_and_query}")) {
            headers.insert(header::LOCATION, to);
        }
        let an_hour = HeaderValue::from_static("max-age=3600");
        headers.insert(header::CACHE_CONTROL, an_hour);
        response
    }

    /// What was sent from the page that asks for the password of the
    /// visitors of `entry`.
    async fn typed(
        &self,
        entry: &routes::Entry,
        request: &mut Request<Body>,
    ) -> Result<Option<Secret<String>>, Box<Response<Body>>> {
        let ours = request.method() == Method::POST
            && request.uri().path() == ENTER
            && entry.route.access.people.is_some();
        if !ours {
            return Ok(None);
        }
        let body = std::mem::replace(request.body_mut(), full(""));
        let read = tokio::time::timeout(TYPED_WITHIN, short(body)).await;
        let text = read.ok().flatten();
        match text {
            Some(text) => Ok(Some(Secret::new(text))),
            None => {
                let why = "what was typed could not be read";
                Err(Box::new(page(StatusCode::BAD_REQUEST, why)))
            }
        }
    }

    /// What the application of `entry` is told of who comes in; nothing when
    /// it does not ask. Else, the answer to who does not.
    async fn enters(
        &self,
        entry: &routes::Entry,
        request: &Request<Body>,
        host: &str,
        from: Arrival,
    ) -> Result<Vec<(&'static str, String)>, Box<Response<Body>>> {
        let Arrival { https, peer, typed } = from;
        let policy = &entry.route.access;
        let path = request.uri().path();
        let shut = entry.route.closed.as_deref();
        // By the door, one comes back to the first page.
        let by_door = path == DOOR;
        let home = || {
            let mut response = page(StatusCode::SEE_OTHER, "this way");
            let to = HeaderValue::from_static("/");
            response.headers_mut().insert(header::LOCATION, to);
            Err(Box::new(response))
        };
        let asked = policy.asks(path);
        // Closed for works, only its people come in.
        let people = shut.map(|_| People::Members).or(asked);
        let Some(people) = people else {
            return if by_door { home() } else { Ok(Vec::new()) };
        };
        let headers = request.headers();
        let text = |name: HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
        let mode = HeaderName::from_static("sec-fetch-mode");
        let page_asked = request.method() == Method::GET
            && upgrade_of(headers).is_none()
            && text(header::ACCEPT).is_some_and(|accept| accept.contains("text/html"))
            && text(mode).is_none_or(|mode| mode == "navigate");
        let cookies = cookies_of(request);
        let refused = |message| Err(Box::new(closed(message, self.gate.get().is_some())));
        let at_door = by_door || path == ENTER;
        if let Some(message) = shut {
            // Who shows nothing is asked nothing.
            let [door, _] = COOKIES[usize::from(https)];
            let shows = headers.contains_key(KEY_HEADER) || cookie(&cookies, door).is_some();
            if typed.is_some() || (!at_door && !shows) {
                return refused(message);
            }
        }
        let visit = Visit {
            app: entry.route.app,
            people,
            session_secs: policy.session_secs(),
            host: host.to_owned(),
            https,
            path_and_query: request
                .uri()
                .path_and_query()
                .filter(|_| !by_door)
                .map_or("/", |p| p.as_str())
                .to_owned(),
            page: page_asked,
            cookies,
            key: text(HeaderName::from_static(KEY_HEADER)).map(str::to_owned),
            from: peer.ip().to_canonical(),
            team: by_door || shut.is_some(),
            typed,
        };
        let verdict = match self.gate.get() {
            Some(gate) => gate.enter(visit).await,
            // Closed rather than open, while it starts.
            None => Verdict::Refuse {
                status: 503,
                why: "nobody can be let in yet: try again in a moment".to_owned(),
            },
        };
        let mut response = match verdict {
            Verdict::Enter(_) if by_door => return home(),
            // Told of who comes only when it asked.
            Verdict::Enter(said) => return Ok(asked.map(|_| said).unwrap_or_default()),
            Verdict::Go { .. } | Verdict::Refuse { .. } | Verdict::Ask { .. }
                if shut.is_some() && !at_door =>
            {
                return refused(shut.unwrap_or_default());
            }
            Verdict::Ask { wrong, team, to } => {
                let said = if wrong { pages::WRONG } else { pages::RESERVED };
                let mut response = page(StatusCode::UNAUTHORIZED, said);
                response.extensions_mut().insert(ByProxy {
                    text: said.to_owned(),
                    door: team.then_some(DOOR),
                    asks: Some(to),
                });
                response
            }
            Verdict::Go { to, cookie } => {
                let mut response = page(StatusCode::SEE_OTHER, "sign in to HOSTRIX first");
                if let Ok(to) = HeaderValue::from_str(&to) {
                    response.headers_mut().insert(header::LOCATION, to);
                }
                if let Some(cookie) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
                    response.headers_mut().insert(header::SET_COOKIE, cookie);
                }
                response
            }
            Verdict::Refuse { status, why } => page(
                StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN),
                &why,
            ),
        };
        for (name, value) in [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ] {
            let value = HeaderValue::from_static(value);
            response.headers_mut().insert(name, value);
        }
        Err(Box::new(response))
    }

    /// The answer to who asks too much of the application of `entry`, or
    /// comes from a network it refuses.
    fn refused(&self, entry: &routes::Entry, peer: SocketAddr) -> Option<Response<Body>> {
        let (route, ip) = (&entry.route, peer.ip().to_canonical());
        if entry.blocked.iter().any(|network| network.contains(&ip)) {
            self.cache.count(route.app, |c| c.refused += 1);
            return Some(page(
                StatusCode::FORBIDDEN,
                "your network is refused by this application",
            ));
        }
        let wait = self.asking.allows(route.app, ip, route.edge.limit?).err()?;
        self.cache.count(route.app, |c| c.refused += 1);
        let mut response = page(StatusCode::TOO_MANY_REQUESTS, "too many requests");
        let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        Some(response)
    }

    /// Sends `request` to an instance; when the application is asleep it
    /// starts first, and its instances are new ones.
    async fn asked(
        &self,
        entry: Arc<routes::Entry>,
        request: Request<Body>,
        asked: Asked,
    ) -> Response<Body> {
        let entry = if self.traffic.activity.asleep(asked.app)
            && self.traffic.activity.ready(asked.app).await
        {
            self.routes.find(&asked.host).unwrap_or(entry)
        } else {
            entry
        };
        self.routed(&entry, request, asked).await
    }

    /// Answers `request` from what is kept, or asks the application and
    /// keeps what may be.
    async fn answered(
        &self,
        entry: Arc<routes::Entry>,
        mut request: Request<Body>,
        asked: Asked,
    ) -> Response<Body> {
        let policy = &entry.route.edge;
        let path = asked.path();
        // What one person gets is not kept for the others.
        if !policy.cache || asked.app != entry.route.app || !asked.said.is_empty() {
            return self.asked(entry, request, asked).await;
        }
        let app = asked.app;
        let rule = policy.rule(path).cloned();
        let head = request.method() == Method::HEAD;
        let headers = request.headers();
        let simple = (head || request.method() == Method::GET)
            && request.body().is_end_stream()
            && upgrade_of(headers).is_none()
            && !headers.contains_key(header::AUTHORIZATION)
            && !headers.contains_key(header::RANGE)
            // Those of the certificates are asked each time.
            && !request.uri().path().starts_with(ACME_CHALLENGE)
            && rule.as_ref().is_none_or(|r| r.seconds > 0);
        if !simple {
            self.cache.count(app, |c| c.passed += 1);
            let mut response = self.asked(entry, request, asked).await;
            cache::say(response.headers_mut(), "fwd=bypass");
            return response;
        }
        if rule.is_some() {
            // What is kept is what anybody would get.
            request.headers_mut().remove(header::COOKIE);
        }
        let key = cache::Key {
            app,
            https: asked.https,
            host: asked.host.to_ascii_lowercase(),
            path: asked.path_and_query.clone(),
        };
        let id = self.id_of(request.headers());
        let until = tokio::time::Instant::now() + WAITED_FOR;
        let given = |kept: &cache::Kept, status: &str| {
            let response = kept.answer(head, request.headers(), status);
            let bytes = if response.status() == StatusCode::NOT_MODIFIED || head {
                0
            } else {
                kept.len()
            };
            (with_request_id(response, id.clone()), bytes)
        };
        loop {
            match self.cache.look(&key, request.headers()) {
                cache::Found::Fresh(kept) => {
                    let (response, bytes) = given(&kept, "hit");
                    self.cache.count(app, |c| {
                        c.hits += 1;
                        c.bytes += bytes;
                    });
                    return response;
                }
                cache::Found::Stale(kept, coming) => {
                    let (response, bytes) = given(&kept, "hit; detail=stale");
                    self.cache.count(app, |c| {
                        c.stale += 1;
                        c.bytes += bytes;
                    });
                    if let Some(coming) = coming {
                        self.ask_again(entry, &request, asked, rule, (coming, kept));
                    }
                    return response;
                }
                cache::Found::Ask(coming, before) if !head => {
                    self.cache.count(app, |c| c.misses += 1);
                    return self
                        .filled(entry, request, asked, rule, coming, before)
                        .await;
                }
                cache::Found::Wait(mut coming) if !head => {
                    // Closed once the answer is there, or will not be.
                    if tokio::time::timeout_at(until, coming.changed())
                        .await
                        .is_ok()
                    {
                        continue;
                    }
                }
                _ => {}
            }
            self.cache.count(app, |c| c.misses += 1);
            let mut response = self.asked(entry, request, asked).await;
            cache::say(response.headers_mut(), "fwd=miss");
            return response;
        }
    }

    /// Asks the application, for this request and those that wait for the
    /// same answer, which is kept when it may be.
    async fn filled(
        &self,
        entry: Arc<routes::Entry>,
        mut request: Request<Body>,
        mut asked: Asked,
        rule: Option<hostrix_contracts::edge::CacheRule>,
        coming: cache::Coming,
        before: Option<Arc<cache::Kept>>,
    ) -> Response<Body> {
        let theirs = request.headers().clone();
        let id = self.id_of(&theirs);
        let headers = request.headers_mut();
        // The whole answer, whatever this client has already.
        for name in [
            header::IF_NONE_MATCH,
            header::IF_MODIFIED_SINCE,
            header::IF_MATCH,
            header::IF_UNMODIFIED_SINCE,
            header::IF_RANGE,
        ] {
            headers.remove(name);
        }
        for (name, value) in before.iter().flat_map(|kept| kept.validators()) {
            headers.insert(name, value);
        }
        asked.kept = true;
        let (app, limits) = (asked.app, asked.limits);
        let room = cache::Room {
            all: limits.cache,
            one: limits.cache_object.min(limits.cache),
        };
        let response = self.asked(entry, request, asked).await;
        if let Some(kept) = &before {
            if response.status().is_server_error() && kept.saves() {
                coming.failed();
                self.cache.count(app, |c| c.stale += 1);
                let status = format!("fwd=stale; fwd-status={}", response.status().as_u16());
                return with_request_id(kept.answer(false, &theirs, &status), id);
            }
            if response.status() == StatusCode::NOT_MODIFIED {
                let kept = coming.confirm(kept, response.headers(), rule.as_ref(), room.all);
                let status = "fwd=stale; fwd-status=304; stored";
                return with_request_id(kept.answer(false, &theirs, status), id);
            }
        }
        let declared = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let times = cache::times(response.status(), response.headers(), rule.as_ref())
            .filter(|_| declared.is_none_or(|n| n <= room.one));
        let mut response = match times {
            Some(times) => coming.keeping(response, &theirs, times, room),
            None => {
                coming.passed();
                response
            }
        };
        let status = if times.is_some() {
            "fwd=miss; stored"
        } else {
            "fwd=miss"
        };
        cache::say(response.headers_mut(), status);
        if response.status() == StatusCode::OK && cache::has_it(&theirs, response.headers()) {
            // This client has it; what is kept is read to its end.
            let (mut parts, body) = response.into_parts();
            tokio::spawn(read(body));
            parts.status = StatusCode::NOT_MODIFIED;
            parts.headers.remove(header::CONTENT_LENGTH);
            response = Response::from_parts(parts, full(Bytes::new()));
        }
        response
    }

    /// Asks again, apart, an answer past its time that was given.
    fn ask_again(
        &self,
        entry: Arc<routes::Entry>,
        request: &Request<Body>,
        asked: Asked,
        rule: Option<hostrix_contracts::edge::CacheRule>,
        (coming, kept): (cache::Coming, Arc<cache::Kept>),
    ) {
        let mut again = Request::new(full(Bytes::new()));
        *again.uri_mut() = request.uri().clone();
        *again.headers_mut() = request.headers().clone();
        let proxy = self.clone();
        tokio::spawn(async move {
            let response = proxy
                .filled(entry, again, asked, rule, coming, Some(kept))
                .await;
            read(response.into_body()).await;
        });
    }

    /// The number of a request: its own, or a new one.
    fn id_of(&self, headers: &HeaderMap) -> Option<HeaderValue> {
        headers
            .get(&X_REQUEST_ID)
            .filter(|v| !v.is_empty() && v.len() <= 200)
            .cloned()
            .or_else(|| HeaderValue::from_str(&self.request_id()).ok())
    }

    /// Sends `request` to an instance of the application `entry` routes it
    /// to, and answers what it answered.
    async fn routed(
        &self,
        entry: &routes::Entry,
        mut request: Request<Body>,
        asked: Asked,
    ) -> Response<Body> {
        let Asked {
            host,
            path_and_query,
            peer,
            limits,
            app,
            https,
            kept,
            said,
        } = asked;
        // What is kept is for everybody: it says nothing of the instance.
        let sticky = entry.route.sticky && !kept;
        let upgrade = upgrade_of(request.headers());
        let client_upgrade = upgrade.as_ref().map(|_| hyper::upgrade::on(&mut request));
        let gzip = request.method() != Method::HEAD
            && upgrade.is_none()
            && request
                .headers()
                .get(header::ACCEPT_ENCODING)
                .and_then(|v| v.to_str().ok())
                .is_some_and(accepts_gzip);
        let request_id = self.id_of(request.headers());

        // To the instance: HTTP/1.1, the host the client asked for, who
        // asked.
        let headers = request.headers_mut();
        strip_hop_by_hop(headers);
        strip_claims(headers);
        if let Ok(value) = HeaderValue::from_str(&host) {
            headers.insert(header::HOST, value.clone());
            headers.insert(X_FORWARDED_HOST, value);
        }
        if let Ok(value) = HeaderValue::from_str(&peer.ip().to_canonical().to_string()) {
            headers.insert(X_REAL_IP, value.clone());
            headers.insert(X_FORWARDED_FOR, value);
        }
        headers.insert(
            X_FORWARDED_PROTO,
            HeaderValue::from_static(if https { "https" } else { "http" }),
        );
        if let Some(id) = &request_id {
            headers.insert(X_REQUEST_ID, id.clone());
        }
        if let Some(protocol) = &upgrade {
            headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
            headers.insert(header::UPGRADE, protocol.clone());
        }
        *request.version_mut() = http::Version::HTTP_11;

        let path = path_and_query
            .split_once('?')
            .map_or(path_and_query.as_str(), |(p, _)| p);
        let affinity = sticky
            .then(|| cookie(&cookies_of(&request), routes::AFFINITY_COOKIE))
            .flatten();
        let upstreams = entry.order_for(path, affinity.as_deref());
        if upstreams.is_empty() {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "the application has no instance running",
            );
        }
        let retryable = request.body().is_end_stream();
        // What only reads may be asked twice: once more, to another instance,
        // when the first one went without a word of an answer.
        let mut reads = retryable
            && upgrade.is_none()
            && matches!(
                *request.method(),
                Method::GET | Method::HEAD | Method::OPTIONS
            );
        let (parts, body) = request.into_parts();
        let max_body = usize::try_from(limits.max_body).unwrap_or(usize::MAX);
        let mut body = Some(Limited::new(body, max_body).boxed());
        let mut last = page(StatusCode::BAD_GATEWAY, "the application cannot be reached");
        for upstream in upstreams {
            let Ok(uri) = format!("http://{upstream}{path_and_query}").parse::<Uri>() else {
                continue;
            };
            let mut attempt = Request::new(body.take().unwrap_or_else(|| full(Bytes::new())));
            *attempt.method_mut() = parts.method.clone();
            *attempt.uri_mut() = uri;
            *attempt.version_mut() = parts.version;
            *attempt.headers_mut() = parts.headers.clone();
            // An edge leaves them to the server.
            if upstream != ORIGIN {
                introduce(attempt.headers_mut(), &said);
            }
            let under_way = entry.track(&upstream);
            let started = std::time::Instant::now();
            match tokio::time::timeout(limits.upstream_timeout, self.client.request(attempt)).await
            {
                Ok(Ok(response)) => {
                    entry.measured(&upstream, started.elapsed());
                    self.record(
                        &upstream,
                        started.elapsed(),
                        response.status().is_server_error(),
                    );
                    let mut response = match (client_upgrade, upgrade.as_ref()) {
                        (Some(client), Some(protocol))
                            if response.status() == StatusCode::SWITCHING_PROTOCOLS =>
                        {
                            tunnel(
                                response,
                                client,
                                protocol.clone(),
                                self.traffic.flow(app),
                                self.traffic.upgraded(app),
                            )
                        }
                        // Under way until its body is sent.
                        _ => self.answer(response, gzip).map(|body| match under_way {
                            Some(guard) => Guarded {
                                body,
                                _guard: guard,
                            }
                            .boxed(),
                            None => body,
                        }),
                    };
                    let chosen = routes::affinity_of(&upstream);
                    if sticky && affinity.as_deref() != Some(chosen.as_str()) {
                        let secure = if https { "; Secure" } else { "" };
                        if let Ok(value) = HeaderValue::from_str(&format!(
                            "{}={chosen}; Path=/; HttpOnly; SameSite=Lax{secure}",
                            routes::AFFINITY_COOKIE
                        )) {
                            response.headers_mut().append(header::SET_COOKIE, value);
                        }
                    }
                    response.extensions_mut().insert(Served(upstream.clone()));
                    return with_request_id(response, request_id);
                }
                Ok(Err(error)) => {
                    self.record(&upstream, started.elapsed(), true);
                    tracing::debug!(%upstream, %error, "instance not reached");
                    if too_large(&error) {
                        return page(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "the request body is too large",
                        );
                    }
                    last = page(StatusCode::BAD_GATEWAY, "the application cannot be reached");
                    // Only a request without a body can go to another one.
                    let never_there = retryable && error.is_connect();
                    let went = !never_there && reads && unanswered(&error);
                    if went {
                        reads = false;
                    }
                    if !(never_there || went) {
                        return with_request_id(last, request_id);
                    }
                }
                Err(_) => {
                    self.record(&upstream, started.elapsed(), true);
                    return with_request_id(
                        page(
                            StatusCode::GATEWAY_TIMEOUT,
                            "the application did not answer in time",
                        ),
                        request_id,
                    );
                }
            }
        }
        with_request_id(last, request_id)
    }

    /// Counts a request to `upstream`: how long, and whether it failed.
    fn record(&self, upstream: &str, took: Duration, failed: bool) {
        let ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        let bucket = LATENCY_BUCKETS_MS
            .iter()
            .position(|bound| ms <= *bound)
            .unwrap_or(LATENCY_BUCKETS_MS.len());
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stats = seen
            .entry(upstream.to_owned())
            .or_insert_with(|| UpstreamStats {
                buckets: vec![0; LATENCY_BUCKETS_MS.len() + 1],
                ..UpstreamStats::default()
            });
        stats.requests += 1;
        stats.errors += u64::from(failed);
        stats.buckets[bucket] += 1;
    }

    /// The answer of an instance, for the client: compressed when it can
    /// be.
    fn answer(&self, response: Response<Incoming>, gzip: bool) -> Response<Body> {
        let (mut parts, body) = response.into_parts();
        // Its own version, not that of the instance: one that speaks
        // HTTP/1.0 would close the connection of the client each time.
        parts.version = http::Version::HTTP_11;
        strip_hop_by_hop(&mut parts.headers);
        let headers = &parts.headers;
        let size = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let compressed = parts.status == StatusCode::OK
            && !headers.contains_key(header::CONTENT_ENCODING)
            && !headers.contains_key(header::CONTENT_RANGE)
            && headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(compressible)
            && !headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.to_ascii_lowercase().contains("no-transform"))
            && size.is_none_or(|n| n >= self.limits().compress_from);
        if compressed {
            // Said to those that do not take it too: what keeps it knows
            // that others get something else.
            parts
                .headers
                .append(header::VARY, HeaderValue::from_static("accept-encoding"));
        }
        if !(compressed && gzip) {
            return Response::from_parts(parts, body.map_err(BoxError::from).boxed());
        }
        parts.headers.remove(header::CONTENT_LENGTH);
        parts
            .headers
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        // Strong validators describe the bytes before compression.
        if let Some(etag) = parts.headers.get(header::ETAG).cloned()
            && let Ok(text) = etag.to_str()
            && !text.starts_with("W/")
            && let Ok(weak) = HeaderValue::from_str(&format!("W/{text}"))
        {
            parts.headers.insert(header::ETAG, weak);
        }
        let data = body.into_data_stream().map_err(std::io::Error::other);
        let reader = tokio_util::io::StreamReader::new(data);
        let encoder = async_compression::tokio::bufread::GzipEncoder::new(reader);
        let stream = tokio_util::io::ReaderStream::new(encoder)
            .map_ok(Frame::data)
            .map_err(BoxError::from);
        Response::from_parts(parts, StreamBody::new(stream).boxed())
    }

    /// Serves the clients connecting to `listener` in plain HTTP until
    /// `stop` turns true; the connections under way finish first (at most
    /// `grace`).
    pub async fn serve(
        self,
        listener: TcpListener,
        stop: tokio::sync::watch::Receiver<bool>,
        grace: Duration,
    ) {
        self.serve_on(listener, None, stop, grace).await;
    }

    /// The same over TLS, with the certificates of `config` (chosen by
    /// SNI); the instances are told the requests came over HTTPS.
    pub async fn serve_tls(
        mut self,
        listener: TcpListener,
        config: Arc<rustls::ServerConfig>,
        stop: tokio::sync::watch::Receiver<bool>,
        grace: Duration,
    ) {
        self.https = true;
        self.serve_on(listener, Some(config), stop, grace).await;
    }

    /// On the port of HTTPS too, those who ask for `name` are given to `to`,
    /// that goes on with them; the others are visitors. Once.
    pub fn set_aside(&self, name: &str, to: impl Fn(Hello, SocketAddr) + Send + Sync + 'static) {
        let _ = self.aside.set(Aside {
            name: name.to_owned(),
            to: Arc::new(to),
        });
    }

    async fn serve_on(
        self,
        listener: TcpListener,
        tls: Option<Arc<rustls::ServerConfig>>,
        mut stop: tokio::sync::watch::Receiver<bool>,
        grace: Duration,
    ) {
        if let Ok(address) = listener.local_addr() {
            self.own_ports
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(address.port());
        }
        let (ending, _) = tokio::sync::watch::channel(false);
        let slots = Arc::clone(&self.slots.semaphore);
        loop {
            // A free slot first: past the limit, clients wait to connect.
            let slot = tokio::select! {
                slot = Arc::clone(&slots).acquire_owned() => slot,
                _ = stop.wait_for(|s| *s) => break,
            };
            let Ok(slot) = slot else {
                break;
            };
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                _ = stop.wait_for(|s| *s) => break,
            };
            let (stream, peer) = match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    tracing::warn!(%error, "connection not accepted");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            // One that holds too many already: closed at once.
            let most = self.limits().connections_per_address;
            let Some(held) = self.holding.one_more(peer.ip(), most) else {
                tracing::debug!(%peer, "too many connections of this address");
                continue;
            };
            let proxy = self.clone();
            // The limits of now, for this connection.
            let header_timeout = proxy.limits().header_timeout;
            let mut builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(header_timeout);
            builder
                .http2()
                .timer(TokioTimer::new())
                .keep_alive_interval(KEEP_ALIVE)
                .keep_alive_timeout(KEEP_ALIVE);
            let ending = ending.subscribe();
            let tls = tls.clone();
            tokio::spawn(async move {
                match tls {
                    None => proxy.connection(&builder, ending, stream, peer).await,
                    Some(config) => {
                        // The handshake within the time given to headers.
                        let handshake = proxy.handshake(stream, config, peer);
                        match tokio::time::timeout(header_timeout, handshake).await {
                            Ok(Ok(Some(stream))) => {
                                proxy.connection(&builder, ending, stream, peer).await
                            }
                            Ok(Ok(None)) => {}
                            Ok(Err(error)) => {
                                tracing::debug!(%peer, %error, "TLS handshake failed")
                            }
                            Err(_) => tracing::debug!(%peer, "TLS handshake too slow"),
                        }
                    }
                }
                drop((slot, held));
            });
        }
        // No more connection accepted. Those accepted just before may not
        // have sent their request yet: closed now, as idle, their clients
        // would get no answer (a restart, between two hostrixd). A moment
        // for them, then the idle ones are closed and the requests under
        // way finish.
        drop(listener);
        if ending.receiver_count() > 0 {
            tokio::time::sleep(LINGER.min(grace)).await;
        }
        ending.send_replace(true);
        let _ = tokio::time::timeout(grace, ending.closed()).await;
    }

    /// The visitor behind `stream`; `None` when it is for who is aside.
    async fn handshake(
        &self,
        stream: TcpStream,
        config: Arc<rustls::ServerConfig>,
        peer: SocketAddr,
    ) -> std::io::Result<Option<tokio_rustls::server::TlsStream<TcpStream>>> {
        let hello =
            tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), stream)
                .await?;
        if let Some(aside) = self.aside.get()
            && hello.client_hello().server_name() == Some(aside.name.as_str())
        {
            (aside.to)(hello, peer);
            return Ok(None);
        }
        hello.into_stream(config).await.map(Some)
    }

    /// Serves one client connection, until one of the two ends it, `ending`
    /// says so, or it asked nothing for a while.
    async fn connection<I>(
        self,
        builder: &hyper_util::server::conn::auto::Builder<TokioExecutor>,
        mut ending: tokio::sync::watch::Receiver<bool>,
        io: I,
        peer: SocketAddr,
    ) where
        I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let idle = self.idle;
        let busy = Busy::default();
        let asked = busy.clone();
        let service = hyper::service::service_fn(move |request: Request<Incoming>| {
            let proxy = self.clone();
            let busy = asked.one();
            async move {
                let response = proxy.handle(request, peer).await;
                Ok::<_, Infallible>(response.map(|body| Guarded { body, _guard: busy }.boxed()))
            }
        });
        let connection = builder
            .serve_connection_with_upgrades(TokioIo::new(io), service)
            .into_owned();
        let mut connection = std::pin::pin!(connection);
        // Told once to end; idle again after that, it is cut.
        let mut told = false;
        let ended = loop {
            tokio::select! {
                ended = &mut connection => break ended,
                _ = ending.wait_for(|now| *now), if !told => {}
                () = busy.idle_for(idle) => {
                    if told {
                        tracing::debug!(%peer, "an idle connection is cut");
                        return;
                    }
                }
            }
            told = true;
            busy.again();
            connection.as_mut().graceful_shutdown();
        };
        if let Err(error) = ended {
            tracing::debug!(%error, "connection ended");
        }
    }
}

/// How long a connection that asks nothing is kept. Each holds a slot: without
/// an end, a few machines would take them all for nothing.
const IDLE: Duration = Duration::from_secs(75);

/// How long a request waits for its application while HOSTRIX starts, and how
/// often it looks.
const STARTING_PATIENCE: Duration = Duration::from_secs(10);
const STARTING_LOOKS: Duration = Duration::from_millis(50);

/// How often a client in HTTP/2 is asked whether it is still there, and how
/// long it has to answer.
const KEEP_ALIVE: Duration = Duration::from_secs(20);

/// The requests under way on a connection, and since when it had none.
#[derive(Clone)]
struct Busy(Arc<tokio::sync::watch::Sender<(usize, tokio::time::Instant)>>);

impl Default for Busy {
    fn default() -> Self {
        let (now, _) = tokio::sync::watch::channel((0, tokio::time::Instant::now()));
        Busy(Arc::new(now))
    }
}

impl Busy {
    /// One more, until what is given back goes.
    fn one(&self) -> BusyWith {
        self.0.send_modify(|now| now.0 += 1);
        BusyWith(self.clone())
    }

    /// Counts from now.
    fn again(&self) {
        self.0
            .send_modify(|now| now.1 = tokio::time::Instant::now());
    }

    /// Ends once there was nothing under way for `long`.
    async fn idle_for(&self, long: Duration) {
        let mut seen = self.0.subscribe();
        loop {
            let (under_way, since) = *seen.borrow_and_update();
            tokio::select! {
                () = tokio::time::sleep_until(since + long), if under_way == 0 => return,
                changed = seen.changed() => if changed.is_err() { return },
            }
        }
    }
}

/// A request under way.
struct BusyWith(Busy);

impl Drop for BusyWith {
    fn drop(&mut self) {
        self.0.0.send_modify(|now| {
            now.0 -= 1;
            now.1 = tokio::time::Instant::now();
        });
    }
}

/// How long the connections accepted last get to send their request when
/// the proxy stops.
const LINGER: Duration = Duration::from_millis(750);

/// How long a destination has to accept a connection before a change.
const REACHED_WITHIN: Duration = Duration::from_secs(2);

/// The connections allowed at once, resizable while serving.
struct Slots {
    semaphore: Arc<Semaphore>,
    max: std::sync::Mutex<usize>,
}

impl Slots {
    fn new(max: usize) -> Self {
        Slots {
            semaphore: Arc::new(Semaphore::new(max)),
            max: std::sync::Mutex::new(max),
        }
    }

    /// Allows `max` connections: more at once, or fewer as the ones under
    /// way end (none is closed for it).
    fn resize(&self, max: usize) {
        let mut current = self
            .max
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if max > *current {
            self.semaphore.add_permits(max - *current);
        } else if max < *current {
            let fewer = u32::try_from(*current - max).unwrap_or(u32::MAX);
            let semaphore = Arc::clone(&self.semaphore);
            tokio::spawn(async move {
                if let Ok(permits) = semaphore.acquire_many_owned(fewer).await {
                    permits.forget();
                }
            });
        }
        *current = max;
    }
}

/// A listener on `addr` that another process can share (SO_REUSEPORT):
/// the next `hostrixd` listens on the port while the one before finishes
/// its connections, and no client is refused in between.
pub fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let domain = if addr.is_ipv6() {
        socket2::Domain::IPV6
    } else {
        socket2::Domain::IPV4
    };
    let socket = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    if addr.is_ipv6() {
        // The IPv6 socket takes IPv4 too.
        let _ = socket.set_only_v6(false);
    }
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    TcpListener::from_std(socket.into())
}

/// Tells an application who came in, as `said`, in place of what the
/// visitor says of it; the key and the cookies they came in with stay here.
fn introduce(headers: &mut HeaderMap, said: &[(&'static str, String)]) {
    // Many languages give `x-hostrix-user` and `x_hostrix_user` to their
    // applications under the same name.
    let same = |name: &HeaderName| {
        let name = name.as_str().replace('_', "-");
        SAID_HEADERS
            .into_iter()
            .chain([KEY_HEADER])
            .any(|ours| name == ours)
    };
    let theirs: Vec<HeaderName> = headers.keys().filter(|name| same(name)).cloned().collect();
    for name in theirs {
        headers.remove(name);
    }
    for (name, value) in said {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(*name, value);
        }
    }
    let ours = |value: &HeaderValue| {
        let held = |name: &&str| value.to_str().is_ok_and(|v| v.contains(name));
        COOKIES.iter().flatten().any(held)
    };
    if headers.get_all(header::COOKIE).iter().any(ours) {
        let left: Vec<HeaderValue> = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| match value.to_str() {
                Ok(text) => HeaderValue::from_str(&without_ours(text)).ok(),
                Err(_) => Some(value.clone()),
            })
            .filter(|value| !value.is_empty())
            .collect();
        headers.remove(header::COOKIE);
        for value in left {
            headers.append(header::COOKIE, value);
        }
    }
}

/// The `Cookie` headers of a request, together.
fn cookies_of<B>(request: &Request<B>) -> String {
    request
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The value of the cookie `name` in `cookies`.
fn cookie(cookies: &str, name: &str) -> Option<String> {
    cookies.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.trim().to_owned())
    })
}

/// How long a request waits for an answer another one asked.
const WAITED_FOR: Duration = Duration::from_secs(10);

/// Reads `body` to its end, for what is done as it goes.
async fn read(mut body: Body) {
    while let Some(Ok(_)) = body.frame().await {}
}

/// What `routed` needs to know of a request, beside the request itself.
struct Asked {
    /// The host asked for.
    host: String,
    /// Its path and query.
    path_and_query: String,
    /// The client.
    peer: SocketAddr,
    /// The limits when it came.
    limits: Limits,
    /// The application it is for.
    app: AppId,
    /// Whether it came over HTTPS.
    https: bool,
    /// Whether its answer may be kept, for others.
    kept: bool,
    /// What the application is told of who came in.
    said: Vec<(&'static str, String)>,
}

impl Asked {
    /// The path, without its query.
    fn path(&self) -> &str {
        self.path_and_query
            .split_once('?')
            .map_or(self.path_and_query.as_str(), |(path, _)| path)
    }
}

/// A body that keeps its request counted as under way until it ends.
struct Guarded<G> {
    body: Body,
    _guard: G,
}

impl<G: Unpin> hyper::body::Body for Guarded<G> {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        std::pin::Pin::new(&mut self.get_mut().body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

/// A body whose bytes count: `back`, those of an answer.
struct Flowing {
    body: Body,
    flow: traffic::Flow,
    back: bool,
}

impl hyper::body::Body for Flowing {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let this = self.get_mut();
        let polled = std::pin::Pin::new(&mut this.body).poll_frame(cx);
        if let std::task::Poll::Ready(Some(Ok(frame))) = &polled
            && let Some(bytes) = frame.data_ref()
        {
            match this.back {
                true => this.flow.sent(bytes.len()),
                false => this.flow.received(bytes.len()),
            }
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

/// The connection of a visitor whose bytes count.
struct Visitor<S> {
    stream: S,
    flow: traffic::Flow,
}

impl<S: AsyncRead + Unpin> AsyncRead for Visitor<S> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = into.filled().len();
        let polled = std::pin::Pin::new(&mut this.stream).poll_read(cx, into);
        this.flow
            .received(into.filled().len().saturating_sub(before));
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Visitor<S> {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let polled = std::pin::Pin::new(&mut this.stream).poll_write(cx, bytes);
        if let std::task::Poll::Ready(Ok(sent)) = &polled {
            this.flow.sent(*sent);
        }
        polled
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

fn with_request_id(mut response: Response<Body>, id: Option<HeaderValue>) -> Response<Body> {
    if let Some(id) = id {
        response.headers_mut().insert(X_REQUEST_ID, id);
    }
    response
}

/// The instance switched protocols: the client is told so, and the two
/// connections are joined once both are upgraded.
fn tunnel(
    mut response: Response<Incoming>,
    client: hyper::upgrade::OnUpgrade,
    protocol: HeaderValue,
    flow: traffic::Flow,
    open: traffic::Open,
) -> Response<Body> {
    let upstream = hyper::upgrade::on(&mut response);
    tokio::spawn(async move {
        // Open until the two connections are done with each other.
        let _open = open;
        match tokio::try_join!(client, upstream) {
            Ok((client, upstream)) => {
                let mut client = Visitor {
                    stream: TokioIo::new(client),
                    flow,
                };
                let mut upstream = TokioIo::new(upstream);
                if let Err(error) = tokio::io::copy_bidirectional(&mut client, &mut upstream).await
                {
                    tracing::debug!(%error, "upgraded connection ended");
                }
            }
            Err(error) => tracing::debug!(%error, "the upgrade did not happen"),
        }
    });
    let (mut parts, _) = response.into_parts();
    strip_hop_by_hop(&mut parts.headers);
    parts
        .headers
        .insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    parts.headers.insert(header::UPGRADE, protocol);
    Response::from_parts(parts, full(Bytes::new()))
}

#[async_trait]
impl Proxy for HttpProxy {
    /// Its destinations are not tried: [`Proxy::apply`] does.
    async fn set_route(&self, route: Route) -> HostrixResult<()> {
        let change = self.checked(RouteChange {
            set: vec![route],
            remove: Vec::new(),
        })?;
        self.routes.exchange(change);
        Ok(())
    }

    async fn apply(&self, change: RouteChange) -> HostrixResult<RouteChange> {
        let change = self.checked(change)?;
        self.reached(&change.set).await?;
        Ok(self.routes.exchange(change))
    }

    async fn restore(&self, before: RouteChange) -> HostrixResult<()> {
        self.routes.exchange(before);
        Ok(())
    }

    async fn doors(&self, domains: &[String], doors: Doors) -> HostrixResult<()> {
        for domain in domains {
            self.routes.doors(domain, &doors);
        }
        Ok(())
    }

    async fn serves_https(&self, domain: &str) -> bool {
        self.has_certificate(domain)
    }

    async fn remove_route(&self, domain: &str) -> HostrixResult<()> {
        self.routes.remove(domain);
        Ok(())
    }

    async fn routes(&self) -> HostrixResult<Vec<Route>> {
        Ok(self.routes.all())
    }

    async fn upstream_stats(
        &self,
        upstreams: &[String],
    ) -> HostrixResult<Option<Vec<UpstreamStats>>> {
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(Some(
            upstreams
                .iter()
                .map(|u| seen.get(u).cloned().unwrap_or_default())
                .collect(),
        ))
    }

    async fn traffic(&self) -> HostrixResult<Option<HashMap<AppId, AppTraffic>>> {
        // An application that has no route any more is forgotten.
        let routed: std::collections::HashSet<AppId> = self
            .routes
            .all()
            .iter()
            .flat_map(|route| std::iter::once(route.app).chain(route.paths.iter().map(|p| p.app)))
            .collect();
        self.traffic.retain(|app| routed.contains(&app));
        self.cache.retain(|app| routed.contains(&app));
        let mut counted = self.traffic.all();
        // Open sockets of the dashboard are no application's.
        counted.retain(|app, _| routed.contains(app));
        Ok(Some(counted))
    }

    async fn purge(&self, app: AppId, purge: &Purge) -> HostrixResult<u64> {
        Ok(self.cache.purge(app, purge))
    }

    async fn cache_counts(&self, app: AppId) -> HostrixResult<Option<CacheCounts>> {
        Ok(Some(self.cache.counts(app)))
    }
}

#[cfg(test)]
mod tests;
