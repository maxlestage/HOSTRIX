//! The answers the proxy keeps and gives again (RFC 9111, a shared cache),
//! for the applications that ask for it (`[edge] cache = true`).
//!
//! - **Kept**: the answers to `GET` that say they may be shared, for how
//!   long (`Cache-Control: s-maxage`, `max-age`, `Expires`) or that a rule
//!   of the application names. Never those that are `private`, `no-store`,
//!   `no-cache` or set a cookie, nor those to a request with an
//!   `Authorization`. Under a rule the application does not see the
//!   cookies: what is kept is what anybody would get.
//! - **By variant**: an answer that varies (`Vary`) is kept once for each
//!   value of the headers it names, the languages and codings that matter.
//! - **Asked once**: the requests for an answer that is on its way wait
//!   for it, instead of asking the application all at once.
//! - **Given a little past its time** (`stale-while-revalidate`,
//!   `stale-if-error`, or the rule): while it is asked again, or when the
//!   application does not answer.
//! - **Within a size** ([`Limits::cache`](crate::Limits::cache)): the ones
//!   not asked for the longest time go first.
//! - **Purged** by path, by what paths start with, by tag (`Cache-Tag`),
//!   or whole; an answer on its way when a purge comes is not kept.
//!
//! What was done is said in `Cache-Status` (RFC 9211).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use hostrix_contracts::edge::{CacheCounts, CacheRule, MAX_KEPT_SECS, Purge};
use hostrix_core::id::AppId;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::{Response, StatusCode};
use hyper::body::{Body as _, Frame};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::{Body, BoxError, X_REQUEST_ID, full};

/// What the application tags its answers with, for the purges.
const CACHE_TAG: HeaderName = HeaderName::from_static("cache-tag");

/// What the cache did, said to the client.
pub(crate) const CACHE_STATUS: HeaderName = HeaderName::from_static("cache-status");

/// The most variants of one address: past them, the oldest go.
const MAX_VARIANTS: usize = 16;

/// How long an address whose answer was not kept is not waited for.
const PASSED_FOR: Duration = Duration::from_secs(10);

/// How long an application that did not answer is not asked again.
const FAILING_FOR: Duration = Duration::from_secs(5);

/// What an answer takes besides its body, roughly.
const OVERHEAD: u64 = 1024;

/// What an answer is kept under.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub(crate) app: AppId,
    /// Whether it was asked over HTTPS: applications answer otherwise.
    pub(crate) https: bool,
    /// The host as the application sees it.
    pub(crate) host: String,
    /// Its path and its query.
    pub(crate) path: String,
}

/// An answer kept.
#[derive(Debug)]
pub(crate) struct Kept {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
    /// The values its request had of the headers it varies by.
    asked: Vec<(HeaderName, String)>,
    since: Instant,
    /// How old it was already.
    age: Duration,
    times: Times,
    tags: Vec<String>,
}

/// For how long an answer is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Times {
    /// It is fresh.
    fresh: Duration,
    /// More, while it is asked again.
    revalidating: Duration,
    /// More, when the application does not answer.
    failing: Duration,
}

impl Kept {
    fn age(&self) -> Duration {
        self.age + self.since.elapsed()
    }

    fn size(&self) -> u64 {
        // Its headers too: an application could fill the memory with them.
        let headers = self
            .headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.len());
        let asked = self
            .asked
            .iter()
            .map(|(name, value)| name.as_str().len() + value.len());
        let tags = self.tags.iter().map(String::len);
        let all: usize = headers.chain(asked).chain(tags).sum();
        (self.body.len() + all) as u64 + OVERHEAD
    }

    /// Whether it may be given when the application does not answer.
    pub(crate) fn saves(&self) -> bool {
        self.age() < self.times.fresh + self.times.failing
    }

    /// The headers to ask the application whether it changed.
    pub(crate) fn validators(&self) -> Vec<(HeaderName, HeaderValue)> {
        [
            (header::ETAG, header::IF_NONE_MATCH),
            (header::LAST_MODIFIED, header::IF_MODIFIED_SINCE),
        ]
        .into_iter()
        .filter_map(|(said, asked)| Some((asked, self.headers.get(said)?.clone())))
        .collect()
    }

    /// Itself, for a client that sent `headers`: 304 when it has it.
    pub(crate) fn answer(&self, head: bool, headers: &HeaderMap, status: &str) -> Response<Body> {
        let unchanged = self.status == StatusCode::OK && has_it(headers, &self.headers);
        let body = if head || unchanged {
            Bytes::new()
        } else {
            self.body.clone()
        };
        let length = body.len();
        let mut response = Response::new(full(body));
        *response.headers_mut() = self.headers.clone();
        *response.status_mut() = if unchanged {
            StatusCode::NOT_MODIFIED
        } else {
            self.status
        };
        let headers = response.headers_mut();
        headers.insert(header::AGE, HeaderValue::from(self.age().as_secs()));
        if unchanged {
            headers.remove(header::CONTENT_LENGTH);
        } else {
            let length = if head { self.body.len() } else { length };
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        }
        say(headers, status);
        response
    }

    /// The bytes of its body.
    pub(crate) fn len(&self) -> u64 {
        self.body.len() as u64
    }
}

/// Says in `headers` what this cache did.
pub(crate) fn say(headers: &mut HeaderMap, status: &str) {
    if let Ok(value) = HeaderValue::from_str(&format!("hostrix; {status}")) {
        headers.append(CACHE_STATUS, value);
    }
}

/// Whether a client that sent `asked` has the answer `said` describes.
pub(crate) fn has_it(asked: &HeaderMap, said: &HeaderMap) -> bool {
    let text = |v: &HeaderValue| v.to_str().ok().map(str::to_owned);
    if let Some(known) = asked.get(header::IF_NONE_MATCH).and_then(text) {
        let bare = |tag: &str| tag.trim().trim_start_matches("W/").to_owned();
        return known.trim() == "*"
            || said
                .get(header::ETAG)
                .and_then(text)
                .is_some_and(|tag| known.split(',').any(|k| bare(k) == bare(&tag)));
    }
    let date = |v: &HeaderValue| v.to_str().ok().and_then(date);
    match (
        asked.get(header::IF_MODIFIED_SINCE).and_then(date),
        said.get(header::LAST_MODIFIED).and_then(date),
    ) {
        (Some(since), Some(modified)) => modified <= since,
        _ => false,
    }
}

/// The time an HTTP date says, in seconds since 1970.
fn date(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc2822(text)
        .ok()
        .map(|d| d.timestamp())
}

/// The directives of `Cache-Control`: their names, and their numbers.
fn directives(headers: &HeaderMap) -> HashMap<String, Option<u64>> {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|directive| {
            let (name, value) = directive.split_once('=').unwrap_or((directive, ""));
            let value = value.trim().trim_matches('"').parse().ok();
            (name.trim().to_ascii_lowercase(), value)
        })
        .collect()
}

/// For how long the answer `status`, `headers` may be kept; `None`: it is
/// not.
pub(crate) fn times(
    status: StatusCode,
    headers: &HeaderMap,
    rule: Option<&CacheRule>,
) -> Option<Times> {
    let known = matches!(status.as_u16(), 200 | 203 | 301 | 308 | 404 | 410);
    if !known
        || headers.contains_key(header::SET_COOKIE)
        || headers.contains_key(header::CONTENT_RANGE)
        || vary_of(headers).is_none()
    {
        return None;
    }
    let said = directives(headers);
    if ["private", "no-store", "no-cache"]
        .iter()
        .any(|d| said.contains_key(*d))
    {
        return None;
    }
    let secs = |n: u64| Duration::from_secs(n.min(u64::from(MAX_KEPT_SECS)));
    let of = |name: &str| said.get(name).copied().flatten();
    // A rule is for what is there: an error is kept when it says so itself.
    let rule = rule.filter(|_| !matches!(status.as_u16(), 404 | 410));
    let fresh = match rule {
        Some(rule) => secs(rule.seconds.into()),
        None => match of("s-maxage").or_else(|| of("max-age")) {
            Some(n) => secs(n),
            None => {
                let at = |name| headers.get(name)?.to_str().ok().and_then(date);
                let until = at(header::EXPIRES)?;
                let from = at(header::DATE).unwrap_or_else(|| chrono::Utc::now().timestamp());
                secs(u64::try_from(until - from).ok()?)
            }
        },
    };
    let strict = said.contains_key("must-revalidate") || said.contains_key("proxy-revalidate");
    let more = |name: &str| {
        let more = match rule {
            Some(rule) => u64::from(rule.stale_seconds),
            None if strict => 0,
            None => of(name).unwrap_or(0),
        };
        secs(more)
    };
    let times = Times {
        fresh,
        revalidating: more("stale-while-revalidate"),
        failing: more("stale-if-error"),
    };
    (age_of(headers) < times.fresh + times.revalidating.max(times.failing)).then_some(times)
}

fn age_of(headers: &HeaderMap) -> Duration {
    let age = headers
        .get(header::AGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok());
    Duration::from_secs(age.unwrap_or(0))
}

/// The headers an answer varies by; `None`: by anything, it cannot be kept.
fn vary_of(headers: &HeaderMap) -> Option<Vec<HeaderName>> {
    let mut names = Vec::new();
    for value in headers.get_all(header::VARY) {
        for name in value.to_str().ok()?.split(',').map(str::trim) {
            if name == "*" {
                return None;
            }
            if name.is_empty() {
                continue;
            }
            let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Some(names)
}

/// What `headers` say of `name`, written one way: two browsers that take
/// the same codings share an answer.
fn value_of(headers: &HeaderMap, name: &HeaderName) -> String {
    let said: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|v| {
            String::from_utf8_lossy(v.as_bytes())
                .trim()
                .to_ascii_lowercase()
        })
        .collect();
    let said = said.join(",");
    if *name != header::ACCEPT_ENCODING {
        return said;
    }
    let mut codings: Vec<&str> = said
        .split(',')
        .filter_map(|item| {
            let mut parts = item.split(';').map(str::trim);
            let coding = parts.next()?;
            let refused = parts.any(|p| {
                p.strip_prefix("q=")
                    .and_then(|q| q.parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            });
            (matches!(coding, "gzip" | "br" | "zstd" | "*") && !refused).then_some(coding)
        })
        .collect();
    codings.sort_unstable();
    codings.dedup();
    codings.join(",")
}

/// What is known of an address.
#[derive(Default)]
struct Address {
    variants: Vec<(u64, Arc<Kept>)>,
    /// Its answers are not kept: nobody waits for them until then.
    passed_until: Option<Instant>,
    /// The application did not answer: it is not asked until then, while
    /// what is kept may be given.
    failing_until: Option<Instant>,
    /// Closed when the answer on its way is there, or will not be kept.
    coming: Option<watch::Receiver<()>>,
}

#[derive(Default)]
struct Inner {
    addresses: HashMap<Key, Address>,
    /// The variants, the one asked for the longest ago first.
    order: BTreeMap<u64, Key>,
    turn: u64,
    bytes: u64,
    /// How many purges each application had.
    purges: HashMap<AppId, u64>,
    counts: HashMap<AppId, CacheCounts>,
}

/// The answers kept.
#[derive(Clone, Default)]
pub(crate) struct Cache(Arc<Mutex<Inner>>);

/// What the cache has for a request.
pub(crate) enum Found {
    /// An answer to give.
    Fresh(Arc<Kept>),
    /// One past its time, to give while the guard is used to ask it again;
    /// no guard: somebody does already.
    Stale(Arc<Kept>, Option<Coming>),
    /// Nothing to give: this request asks, for all those that wait. What
    /// was there before, to be confirmed.
    Ask(Coming, Option<Arc<Kept>>),
    /// Somebody asks: wait for it.
    Wait(watch::Receiver<()>),
    /// It is not kept: ask the application.
    Pass,
}

/// Held by who asks the application; those who wait go on when it goes.
pub(crate) struct Coming {
    cache: Cache,
    key: Key,
    purges: u64,
    _told: watch::Sender<()>,
}

impl Drop for Coming {
    fn drop(&mut self) {
        let mut inner = self.cache.lock();
        if let Some(address) = inner.addresses.get_mut(&self.key) {
            address.coming = None;
            if address.variants.is_empty() && address.passed_until.is_none() {
                inner.addresses.remove(&self.key);
            }
        }
    }
}

impl Inner {
    /// Forgets the variant numbered `turn`.
    fn forget(&mut self, turn: u64) {
        let Some(key) = self.order.remove(&turn) else {
            return;
        };
        if let Some(address) = self.addresses.get_mut(&key) {
            if let Some(at) = address.variants.iter().position(|(t, _)| *t == turn) {
                let (_, gone) = address.variants.remove(at);
                self.bytes = self.bytes.saturating_sub(gone.size());
            }
            if address.variants.is_empty()
                && address.coming.is_none()
                && address
                    .passed_until
                    .is_none_or(|until| until < Instant::now())
            {
                self.addresses.remove(&key);
            }
        }
    }

    fn next(&mut self) -> u64 {
        self.turn += 1;
        self.turn
    }

    /// The variant of `key` for `headers`, now the last asked for.
    fn variant(&mut self, key: &Key, headers: &HeaderMap) -> Option<Arc<Kept>> {
        let turn = self.next();
        let address = self.addresses.get_mut(key)?;
        let (at, kept) = address.variants.iter_mut().find(|(_, kept)| {
            kept.asked
                .iter()
                .all(|(name, value)| value_of(headers, name) == *value)
        })?;
        self.order.remove(at);
        *at = turn;
        self.order.insert(turn, key.clone());
        Some(Arc::clone(kept))
    }
}

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the counts of `app`.
    pub(crate) fn count(&self, app: AppId, change: impl FnOnce(&mut CacheCounts)) {
        change(self.lock().counts.entry(app).or_default());
    }

    /// The counts of `app`.
    pub(crate) fn counts(&self, app: AppId) -> CacheCounts {
        self.lock().counts.get(&app).copied().unwrap_or_default()
    }

    /// Forgets the applications not `kept`.
    pub(crate) fn retain(&self, kept: impl Fn(AppId) -> bool) {
        let mut inner = self.lock();
        inner.counts.retain(|app, _| kept(*app));
        inner.purges.retain(|app, _| kept(*app));
        let gone: Vec<u64> = inner
            .order
            .iter()
            .filter(|(_, key)| !kept(key.app))
            .map(|(turn, _)| *turn)
            .collect();
        for turn in gone {
            inner.forget(turn);
        }
        let now = Instant::now();
        inner.addresses.retain(|_, a| {
            !a.variants.is_empty()
                || a.coming.is_some()
                || a.passed_until.is_some_and(|until| until > now)
        });
    }

    /// What there is for a request to `key` with `headers`.
    pub(crate) fn look(&self, key: &Key, headers: &HeaderMap) -> Found {
        let mut inner = self.lock();
        let kept = inner.variant(key, headers);
        if let Some(kept) = &kept
            && kept.age() < kept.times.fresh
        {
            return Found::Fresh(Arc::clone(kept));
        }
        let purges = inner.purges.get(&key.app).copied().unwrap_or(0);
        let address = inner.addresses.entry(key.clone()).or_default();
        if let Some(kept) = &kept
            && kept.saves()
            && address
                .failing_until
                .is_some_and(|until| until > Instant::now())
        {
            return Found::Stale(Arc::clone(kept), None);
        }
        let begin = |address: &mut Address| {
            let (told, coming) = watch::channel(());
            address.coming = Some(coming);
            Coming {
                cache: self.clone(),
                key: key.clone(),
                purges,
                _told: told,
            }
        };
        if let Some(kept) = &kept
            && kept.age() < kept.times.fresh + kept.times.revalidating
        {
            let asks = address.coming.is_none().then(|| begin(address));
            return Found::Stale(Arc::clone(kept), asks);
        }
        if let Some(waited) = &address.coming {
            return Found::Wait(waited.clone());
        }
        if address
            .passed_until
            .is_some_and(|until| until > Instant::now())
        {
            return Found::Pass;
        }
        Found::Ask(begin(address), kept)
    }

    /// No longer has what `purge` says of `app`; how many answers it had.
    pub(crate) fn purge(&self, app: AppId, purge: &Purge) -> u64 {
        let mut inner = self.lock();
        *inner.purges.entry(app).or_default() += 1;
        let mut gone = Vec::new();
        for (turn, key) in inner.order.iter().filter(|(_, key)| key.app == app) {
            let tags = inner
                .addresses
                .get(key)
                .and_then(|a| a.variants.iter().find(|(t, _)| t == turn))
                .map(|(_, kept)| kept.tags.as_slice())
                .unwrap_or_default();
            if purge.takes(&key.path, tags) {
                gone.push(*turn);
            }
        }
        for turn in &gone {
            inner.forget(*turn);
        }
        gone.len() as u64
    }

    /// How many answers it has, and their size.
    #[cfg(test)]
    pub(crate) fn held(&self) -> (usize, u64) {
        let inner = self.lock();
        (inner.order.len(), inner.bytes)
    }

    /// Keeps within `max` bytes.
    pub(crate) fn shrink(&self, max: u64) {
        let mut inner = self.lock();
        while inner.bytes > max {
            let Some(oldest) = inner.order.keys().next().copied() else {
                break;
            };
            inner.forget(oldest);
        }
    }
}

impl Coming {
    /// The answer is not kept: those who wait ask themselves, and nobody
    /// waits for a while.
    pub(crate) fn passed(self) {
        let mut inner = self.cache.lock();
        if let Some(address) = inner.addresses.get_mut(&self.key) {
            address.passed_until = Some(Instant::now() + PASSED_FOR);
        }
    }

    /// The application did not answer: what is kept is given meanwhile.
    pub(crate) fn failed(self) {
        let mut inner = self.cache.lock();
        if let Some(address) = inner.addresses.get_mut(&self.key) {
            address.failing_until = Some(Instant::now() + FAILING_FOR);
        }
    }

    /// Keeps `kept`, unless a purge came meanwhile, within `max` bytes.
    fn keep(self, kept: Kept, max: u64) {
        {
            let mut inner = self.cache.lock();
            if inner.purges.get(&self.key.app).copied().unwrap_or(0) != self.purges {
                return;
            }
            let turn = inner.next();
            let size = kept.size();
            let address = inner.addresses.entry(self.key.clone()).or_default();
            address.passed_until = None;
            address.failing_until = None;
            // The one it takes the place of, and those too many; one that
            // varies by other headers than it does no longer holds.
            let names = |k: &Kept| k.asked.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
            let same = names(&kept);
            let mut gone: Vec<u64> = address
                .variants
                .iter()
                .filter(|(_, k)| k.asked == kept.asked || names(k) != same)
                .map(|(t, _)| *t)
                .collect();
            let left = address.variants.len() - gone.len();
            if left >= MAX_VARIANTS {
                gone.extend(address.variants.iter().map(|(t, _)| *t).min());
            }
            address.variants.push((turn, Arc::new(kept)));
            inner.order.insert(turn, self.key.clone());
            inner.bytes += size;
            for turn in gone {
                inner.forget(turn);
            }
        }
        self.cache.shrink(max);
    }

    /// The application says `kept` did not change: it is kept again, with
    /// the headers it said now.
    pub(crate) fn confirm(
        self,
        kept: &Kept,
        now: &HeaderMap,
        rule: Option<&CacheRule>,
        max: u64,
    ) -> Arc<Kept> {
        let mut headers = kept.headers.clone();
        for name in [
            header::CACHE_CONTROL,
            header::DATE,
            header::EXPIRES,
            header::ETAG,
            header::LAST_MODIFIED,
        ] {
            // The coding of the bytes kept is that of its own tag.
            if name == header::ETAG && headers.contains_key(header::ETAG) {
                continue;
            }
            if let Some(value) = now.get(&name) {
                headers.insert(name, value.clone());
            }
        }
        let again = |times: Times| Kept {
            status: kept.status,
            headers: headers.clone(),
            body: kept.body.clone(),
            asked: kept.asked.clone(),
            since: Instant::now(),
            age: age_of(now),
            times,
            tags: kept.tags.clone(),
        };
        match times(kept.status, &headers, rule) {
            Some(times) => {
                self.keep(again(times), max);
                Arc::new(again(times))
            }
            None => Arc::new(again(kept.times)),
        }
    }

    /// `response`, kept once its body was sent whole, for a request that
    /// had `asked` as headers.
    pub(crate) fn keeping(
        self,
        response: Response<Body>,
        asked: &HeaderMap,
        times: Times,
        room: Room,
    ) -> Response<Body> {
        let (parts, body) = response.into_parts();
        let mut headers = parts.headers.clone();
        for name in [X_REQUEST_ID, header::AGE, CACHE_STATUS] {
            headers.remove(name);
        }
        let vary = vary_of(&headers).unwrap_or_default();
        let tags = headers
            .get_all(CACHE_TAG)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split([',', ' ']))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .take(100)
            .map(str::to_owned)
            .collect();
        let expected = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let kept = Kept {
            status: parts.status,
            age: age_of(&parts.headers),
            asked: vary
                .into_iter()
                .map(|name| {
                    let value = value_of(asked, &name);
                    (name, value)
                })
                .collect(),
            headers,
            body: Bytes::new(),
            since: Instant::now(),
            times,
            tags,
        };
        let body = Copied {
            body,
            copy: Some((BytesMut::new(), kept, self)),
            expected,
            room,
        };
        let mut body = body;
        // Nothing will come: it is whole already.
        if body.body.is_end_stream() {
            body.whole();
        }
        Response::from_parts(parts, http_body_util::BodyExt::boxed(body))
    }
}

/// The room of the cache.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Room {
    /// All of it.
    pub(crate) all: u64,
    /// For one answer.
    pub(crate) one: u64,
}

/// A body copied as it is sent, and kept once it was sent whole.
struct Copied {
    body: Body,
    copy: Option<(BytesMut, Kept, Coming)>,
    expected: Option<u64>,
    room: Room,
}

impl Copied {
    fn whole(&mut self) {
        if let Some((bytes, mut kept, coming)) = self.copy.take()
            && self.expected.is_none_or(|n| n == bytes.len() as u64)
        {
            kept.body = bytes.freeze();
            coming.keep(kept, self.room.all);
        }
    }
}

impl hyper::body::Body for Copied {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let this = self.get_mut();
        let next = std::task::ready!(std::pin::Pin::new(&mut this.body).poll_frame(cx));
        match &next {
            Some(Ok(frame)) => {
                let fits = match (frame.data_ref(), &mut this.copy) {
                    (Some(data), Some((bytes, _, _))) => {
                        bytes.extend_from_slice(data);
                        bytes.len() as u64 <= this.room.one
                    }
                    // What comes after a body (trailers) is not kept.
                    (None, _) => false,
                    (_, None) => true,
                };
                if !fits && let Some((_, _, coming)) = this.copy.take() {
                    coming.passed();
                }
                if this.body.is_end_stream() {
                    this.whole();
                }
            }
            Some(Err(_)) => this.copy = None,
            None => this.whole(),
        }
        Poll::Ready(next)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}
