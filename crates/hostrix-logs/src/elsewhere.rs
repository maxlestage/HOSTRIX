//! The logs, sent as they are written to a service of the user (Grafana,
//! Datadog, an OpenTelemetry collector…): kept as long as they want, and
//! still there when this server is lost.
//!
//! - One place for all the applications of the server, and one for each
//!   application that has its own; a line goes to both.
//! - OpenTelemetry over HTTP, in its binary form: the one that every service
//!   takes. An application is a `service.name`, an instance a
//!   `service.instance.id`.
//! - In order and at least once: how far each log went is kept, and moves
//!   once the place said it has it. A place that does not answer is asked
//!   again, later and later; what it was not sent waits in the journals, as
//!   long as they are kept.
//! - The secrets are hidden in what is sent as they are in the journals.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::{LogLine, LogStore, Query};

/// The file the places are kept in, among the keys of the server: their
/// headers open them.
pub const PLACES_FILE: &str = "log-places.json";
/// How far each log went, beside the journals.
const SENT_FILE: &str = "sent.json";
/// The most lines sent at once, and their size.
const PART: usize = 1000;
const PART_BYTES: usize = 512 * 1024;
/// What is sent of a longer line.
const LINE_BYTES: usize = 64 * 1024;
/// How many parts of a log are sent before the next one has its turn.
const TURN: usize = 20;
/// How long between two looks at the logs.
const EVERY: Duration = Duration::from_secs(2);
/// How long between two writings of how far they went.
const KEEP_EVERY: chrono::Duration = chrono::Duration::seconds(30);
/// How long before another try, at most.
const RETRY_MAX: i64 = 300;
/// The most headers of a place, and the longest value.
const HEADERS: usize = 8;
const LONGEST: usize = 4096;

/// Where logs go.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// Its address, that `/v1/logs` ends.
    pub url: String,
    /// What opens it (`authorization`, `dd-api-key`…).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// Never what opens it.
impl std::fmt::Debug for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Place")
            .field("host", &self.host())
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// Whose logs go somewhere: those of an application, or of all of them.
pub type Whose = Option<AppId>;

impl Place {
    /// The place at `address`, given `headers`; what cannot be one is
    /// refused. That of an application alone (`outside`) is on the Internet,
    /// reached by HTTPS: whoever deploys an application does not reach the
    /// network of the server.
    pub fn new(
        address: &str,
        headers: BTreeMap<String, String>,
        outside: bool,
    ) -> HostrixResult<Self> {
        let mut url = reqwest::Url::parse(address.trim())
            .map_err(|_| HostrixError::invalid("the address is not one: https://…"))?;
        let secure = url.scheme() == "https";
        if !secure && (outside || url.scheme() != "http") {
            return Err(HostrixError::invalid(
                "the address of a service of logs starts with https://",
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(HostrixError::invalid(
                "what opens it goes in a header, not in its address",
            ));
        }
        url.set_fragment(None);
        let path = url.path().trim_end_matches('/').to_owned();
        if !path.ends_with("/v1/logs") {
            url.set_path(&format!("{path}/v1/logs"));
        }
        if headers.len() > HEADERS {
            return Err(HostrixError::invalid(format!("{HEADERS} headers at most")));
        }
        let mut kept = BTreeMap::new();
        for (name, value) in headers {
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            let named = reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_ok();
            let ours = ["host", "content-length", "content-type", "connection"];
            if !named || ours.contains(&name.as_str()) || name.starts_with("transfer-") {
                return Err(HostrixError::invalid(format!(
                    "{name:?} cannot be the name of a header of its own"
                )));
            }
            let good = value.bytes().all(|b| (b' '..=b'~').contains(&b));
            if value.is_empty() || value.len() > LONGEST || !good {
                return Err(HostrixError::invalid(format!(
                    "the header {name}: one line of text"
                )));
            }
            kept.insert(name, value.to_owned());
        }
        Ok(Self {
            url: url.into(),
            headers: kept,
        })
    }

    /// The server it is on.
    pub fn host(&self) -> String {
        reqwest::Url::parse(&self.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_default()
    }
}

/// Why a part was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// It may be, later.
    Later(String),
    /// Never: something in it.
    Never(String),
}

impl Refused {
    fn why(&self) -> &str {
        match self {
            Refused::Later(why) | Refused::Never(why) => why,
        }
    }
}

/// What reaches the places.
#[async_trait]
pub trait Sender: Send + Sync + std::fmt::Debug {
    /// Sends `body` to `place`, on the Internet only when `outside`: once it
    /// is kept there, not before.
    async fn send(&self, place: &Place, outside: bool, body: Vec<u8>) -> Result<(), Refused>;
}

/// The names of the applications.
#[async_trait]
pub trait Named: Send + Sync {
    /// Those there are, with their names.
    async fn names(&self) -> HostrixResult<HashMap<AppId, String>>;
}

/// The addresses of a name that are on the Internet.
struct Outside;

impl reqwest::dns::Resolve for Outside {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let found: Vec<SocketAddr> = found
                .filter(|address| hostrix_core::net::public(address.ip()))
                .collect();
            if found.is_empty() {
                return Err("it is not on the Internet".into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// By HTTP.
#[derive(Debug, Clone)]
pub struct Http {
    anywhere: reqwest::Client,
    outside: reqwest::Client,
}

impl Http {
    /// Reaches them as this server does.
    pub fn new() -> HostrixResult<Self> {
        let client = || {
            reqwest::Client::builder()
                .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
        };
        let made = |client: reqwest::ClientBuilder| {
            client
                .build()
                .map_err(|e| HostrixError::other(format!("cannot build the HTTP client: {e}")))
        };
        Ok(Self {
            anywhere: made(client())?,
            outside: made(client().no_proxy().dns_resolver(Arc::new(Outside)))?,
        })
    }
}

/// Whether the host of `url` is a number that is not on the Internet: no
/// name is looked up for it.
fn inside(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return true;
    };
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.parse()
        .is_ok_and(|address| !hostrix_core::net::public(address))
}

#[async_trait]
impl Sender for Http {
    async fn send(&self, place: &Place, outside: bool, body: Vec<u8>) -> Result<(), Refused> {
        if outside && inside(&place.url) {
            return Err(Refused::Later("it is not on the Internet".into()));
        }
        let client = if outside {
            &self.outside
        } else {
            &self.anywhere
        };
        let mut request = client
            .post(&place.url)
            .header("content-type", "application/x-protobuf")
            .body(body);
        for (name, value) in &place.headers {
            request = request.header(name, value);
        }
        let answer = request.send().await.map_err(|error| {
            let what = if error.is_timeout() {
                "it does not answer in time"
            } else {
                "it cannot be reached"
            };
            Refused::Later(what.into())
        })?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let why = match status.as_u16() {
            401 | 403 => format!("it answers {status}: check the header that opens it"),
            404 => format!("it answers {status}: check its address"),
            _ => format!("it answers {status}"),
        };
        Err(match status.as_u16() {
            400 | 413 | 422 => Refused::Never(why),
            _ => Refused::Later(why),
        })
    }
}

/// How the sending goes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    /// How many lines went since the server started.
    pub sent: u64,
    /// How many the place never took.
    pub lost: u64,
    /// When some went for the last time.
    pub last_at: Option<DateTime<Utc>>,
    /// Since when nothing goes.
    pub failing_since: Option<DateTime<Utc>>,
    /// Why.
    pub error: Option<String>,
}

/// A place, and how it goes.
#[derive(Debug, Clone)]
pub struct Shown {
    /// The place.
    pub place: Place,
    /// How it goes.
    pub progress: Progress,
}

struct Going {
    place: Place,
    progress: Progress,
    /// The last line of each log that is there.
    sent: BTreeMap<AppId, u64>,
    tries: u32,
    again_at: Option<DateTime<Utc>>,
}

/// What sends the logs elsewhere.
pub struct Elsewhere {
    store: LogStore,
    sender: Arc<dyn Sender>,
    names: Arc<dyn Named>,
    places_file: PathBuf,
    sent_file: PathBuf,
    /// By whose they are: `all`, or an application.
    going: Mutex<BTreeMap<String, Going>>,
}

impl std::fmt::Debug for Elsewhere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Elsewhere").finish_non_exhaustive()
    }
}

/// How `whose` is written.
fn key(whose: Whose) -> String {
    whose.map_or_else(|| "all".to_owned(), |app| app.to_string())
}

fn whose(key: &str) -> Whose {
    key.parse().ok()
}

fn write(path: &Path, text: &str) -> HostrixResult<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("partial");
    match std::fs::remove_file(&partial) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(partial, path)?;
    Ok(())
}

fn written(value: &impl Serialize) -> HostrixResult<String> {
    serde_json::to_string(value).map_err(|e| HostrixError::other(e.to_string()))
}

impl Elsewhere {
    /// The places kept in `keys` (the folder of the keys of the server), for
    /// the logs of `store`.
    pub fn open(
        store: LogStore,
        keys: &Path,
        names: Arc<dyn Named>,
        sender: Arc<dyn Sender>,
    ) -> HostrixResult<Self> {
        let places_file = keys.join(PLACES_FILE);
        let places: BTreeMap<String, Place> = match std::fs::read_to_string(&places_file) {
            // Not the error: it could repeat what the file holds.
            Ok(text) => serde_json::from_str(&text).map_err(|_| {
                HostrixError::Config(format!(
                    "{} does not hold the places of the logs: delete it, then give them again",
                    places_file.display()
                ))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        let sent_file = store.dir.join(SENT_FILE);
        let mut sent: BTreeMap<String, BTreeMap<AppId, u64>> = std::fs::read(&sent_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let going = places.into_iter().map(|(key, place)| {
            let going = Going {
                place,
                progress: Progress::default(),
                sent: sent.remove(&key).unwrap_or_default(),
                tries: 0,
                again_at: None,
            };
            (key, going)
        });
        Ok(Self {
            going: Mutex::new(going.collect()),
            store,
            sender,
            names,
            places_file,
            sent_file,
        })
    }

    fn going(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Going>> {
        self.going.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the logs of `whose` go, and how it goes.
    pub fn of(&self, whose: Whose) -> Option<Shown> {
        self.going().get(&key(whose)).map(|going| Shown {
            place: going.place.clone(),
            progress: going.progress.clone(),
        })
    }

    /// Sends the logs of `whose` to `place` from now on, once it took a line
    /// that says so.
    pub async fn set(&self, whose: Whose, place: Place) -> HostrixResult<Shown> {
        let line = LogLine {
            seq: 0,
            at: Utc::now(),
            instance: None,
            line: "HOSTRIX sends its logs here from now on".to_owned(),
        };
        let body = request(&[("hostrix".to_owned(), None, vec![line])]);
        let tried = self.sender.send(&place, whose.is_some(), body).await;
        tried.map_err(|refused| {
            HostrixError::invalid(format!("the test was not taken: {}", refused.why()))
        })?;
        // What is written before is not sent.
        let mut sent = BTreeMap::new();
        for app in self.names.names().await?.into_keys() {
            if whose.is_none_or(|one| one == app) {
                sent.insert(app, self.store.last(app)?);
            }
        }
        {
            let mut all = self.going();
            let before = all.remove(&key(whose));
            let same = |before: &Going| before.place.url == place.url;
            // Only what opens it changed: what waits goes with the new one.
            let sent = match before {
                Some(before) if same(&before) => before.sent,
                _ => sent,
            };
            let going = Going {
                place,
                progress: Progress::default(),
                sent,
                tries: 0,
                again_at: None,
            };
            all.insert(key(whose), going);
            self.keep_places(&all)?;
        }
        self.keep_sent()?;
        self.of(whose)
            .ok_or_else(|| HostrixError::other("the place vanished"))
    }

    /// Sends the logs of `whose` nowhere any more; `false`: they went
    /// nowhere.
    pub fn remove(&self, whose: Whose) -> HostrixResult<bool> {
        let mut all = self.going();
        if all.remove(&key(whose)).is_none() {
            return Ok(false);
        }
        self.keep_places(&all)?;
        Ok(true)
    }

    fn keep_places(&self, all: &BTreeMap<String, Going>) -> HostrixResult<()> {
        let places: BTreeMap<&String, &Place> =
            all.iter().map(|(key, going)| (key, &going.place)).collect();
        write(&self.places_file, &written(&places)?)
    }

    fn keep_sent(&self) -> HostrixResult<()> {
        let sent = {
            let all = self.going();
            let sent: BTreeMap<&String, &BTreeMap<AppId, u64>> =
                all.iter().map(|(key, going)| (key, &going.sent)).collect();
            written(&sent)?
        };
        write(&self.sent_file, &sent)
    }

    /// The next part of the log of `app` after `after`.
    async fn part(&self, app: AppId, after: u64) -> HostrixResult<Vec<LogLine>> {
        let store = self.store.clone();
        let query = Query {
            after: Some(after),
            limit: Some(PART),
            ..Query::default()
        };
        let mut lines = tokio::task::spawn_blocking(move || store.search(app, &query))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??;
        let mut size = 0;
        let fits = lines.iter().take_while(|line| {
            size += line.line.len().min(LINE_BYTES);
            size <= PART_BYTES
        });
        let fits = fits.count().max(1);
        lines.truncate(fits);
        Ok(lines)
    }

    /// Sends what was written since the last time to the place of `key`;
    /// how many lines.
    async fn send(&self, key: &str, names: &HashMap<AppId, String>) -> HostrixResult<u64> {
        let now = Utc::now();
        let (place, sent) = match self.going().get(key) {
            Some(going) if going.again_at.is_none_or(|at| at <= now) => {
                (going.place.clone(), going.sent.clone())
            }
            _ => return Ok(0),
        };
        let only = whose(key);
        let mut total = 0;
        for (app, name) in names {
            if only.is_some_and(|one| one != *app) {
                continue;
            }
            let last = self.store.last(*app)?;
            let mut at = sent.get(app).copied().unwrap_or(0);
            if at > last {
                // The log began again.
                at = 0;
            }
            for _ in 0..TURN {
                if at >= last {
                    break;
                }
                let lines = self.part(*app, at).await?;
                let Some(end) = lines.last().map(|line| line.seq) else {
                    break;
                };
                let count = lines.len() as u64;
                let body = request(&[(name.clone(), Some(*app), lines)]);
                let done = self.sender.send(&place, only.is_some(), body).await;
                let mut all = self.going();
                // Changed or removed meanwhile: it begins again.
                let Some(going) = all.get_mut(key).filter(|going| going.place == place) else {
                    return Ok(total);
                };
                let now = Utc::now();
                match done {
                    Ok(()) => {
                        going.progress.sent += count;
                        going.progress.last_at = Some(now);
                        going.progress.failing_since = None;
                        going.progress.error = None;
                        (going.tries, going.again_at) = (0, None);
                        total += count;
                    }
                    Err(Refused::Never(why)) => {
                        tracing::warn!(app = %name, %why, "log lines never taken elsewhere");
                        going.progress.lost += count;
                        going.progress.error = Some(why);
                    }
                    Err(Refused::Later(why)) => {
                        if going.progress.failing_since.is_none() {
                            tracing::warn!(host = %place.host(), %why, "logs not sent elsewhere");
                            going.progress.failing_since = Some(now);
                        }
                        going.progress.error = Some(why);
                        going.tries = going.tries.saturating_add(1);
                        let wait = 2_i64.saturating_pow(going.tries).min(RETRY_MAX);
                        going.again_at = Some(now + chrono::Duration::seconds(wait));
                        return Ok(total);
                    }
                }
                going.sent.insert(*app, end);
                at = end;
            }
        }
        Ok(total)
    }

    /// Sends what was written since the last time, to each place; how many
    /// lines.
    pub async fn pass(&self) -> HostrixResult<u64> {
        let keys: Vec<String> = self.going().keys().cloned().collect();
        if keys.is_empty() {
            return Ok(0);
        }
        let names = self.names.names().await?;
        // One of an application deleted since.
        let gone = |key: &&String| whose(key).is_some_and(|app| !names.contains_key(&app));
        for key in keys.iter().filter(gone) {
            self.remove(whose(key))?;
        }
        // One that does not answer delays none of the others.
        let sending = keys.iter().map(|key| self.send(key, &names));
        let mut total = 0;
        for sent in futures_util::future::join_all(sending).await {
            total += sent?;
        }
        Ok(total)
    }

    /// Goes on until `stop` turns true.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut kept_at = Utc::now();
        let mut unkept = false;
        loop {
            let stopping = tokio::select! {
                () = tokio::time::sleep(EVERY) => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            let sent = tokio::select! {
                sent = self.pass() => sent,
                _ = stop.wait_for(|s| *s) => break,
            };
            match sent {
                Ok(sent) => unkept |= sent > 0,
                Err(error) => tracing::warn!(%error, "logs not sent elsewhere"),
            }
            if unkept && Utc::now() - kept_at >= KEEP_EVERY {
                self.keep();
                (kept_at, unkept) = (Utc::now(), false);
            }
        }
        if !self.going().is_empty() {
            self.keep();
        }
    }

    fn keep(&self) {
        if let Err(error) = self.keep_sent() {
            tracing::warn!(%error, "how far the logs went is not kept");
        }
    }
}

/// `text`, its first bytes when it is too long.
fn cut(text: &str) -> &str {
    let mut end = text.len().min(LINE_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The binary form of a message of Protocol Buffers.
#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push((value as u8) | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn bytes(&mut self, field: u8, value: &[u8]) -> &mut Self {
        self.0.push(field << 3 | 2);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value);
        self
    }

    fn fixed(&mut self, field: u8, value: u64) -> &mut Self {
        self.0.push(field << 3 | 1);
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    /// A `KeyValue` whose value is a text.
    fn attribute(&mut self, field: u8, name: &str, value: &str) -> &mut Self {
        let mut text = Message::default();
        text.bytes(1, value.as_bytes());
        let mut pair = Message::default();
        pair.bytes(1, name.as_bytes()).bytes(2, &text.0);
        self.bytes(field, &pair.0)
    }
}

/// The `ExportLogsServiceRequest` of OpenTelemetry that sends lines: those of
/// each application, by its name and its id.
fn request(logs: &[(String, Option<AppId>, Vec<LogLine>)]) -> Vec<u8> {
    let mut request = Message::default();
    for (name, app, lines) in logs {
        let mut resource = Message::default();
        resource.attribute(1, "service.name", name);
        resource.attribute(1, "service.namespace", "hostrix");
        if let Some(app) = app {
            resource.attribute(1, "hostrix.app.id", &app.to_string());
        }
        let mut scope = Message::default();
        scope
            .bytes(1, b"hostrix")
            .bytes(2, env!("CARGO_PKG_VERSION").as_bytes());
        let mut of_scope = Message::default();
        of_scope.bytes(1, &scope.0);
        for line in lines {
            let at = u64::try_from(line.at.timestamp_micros()).unwrap_or(0) * 1000;
            let mut text = Message::default();
            text.bytes(1, cut(&line.line).as_bytes());
            let mut record = Message::default();
            record.fixed(1, at).bytes(5, &text.0);
            if let Some(instance) = line.instance {
                record.attribute(6, "service.instance.id", &instance.to_string());
            }
            record.fixed(11, at);
            of_scope.bytes(2, &record.0);
        }
        let mut of_app = Message::default();
        of_app.bytes(1, &resource.0).bytes(2, &of_scope.0);
        request.bytes(1, &of_app.0);
    }
    request.0
}

#[cfg(test)]
#[path = "elsewhere_tests.rs"]
mod tests;
