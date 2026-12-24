//! The audit log, sent as it is written to a place of the user: what happens
//! here is still known there when this server is lost, or in the hands of
//! someone else.
//!
//! - In order and at least once: how far it has gone is kept, and moves only
//!   once the place said it has it. A place that does not answer is asked
//!   again, later and later, for as long as it takes.
//! - Signed: each part with the Ed25519 key of the audit, whose public half
//!   the place keeps.
//! - Checkable: each entry goes with its number, its hash and the one before.
//! - The logs of the regions collected here go too, each under its name.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_core::secret::Secret;
use hostrix_database::audit::AuditHead;
use hostrix_database::models::AuditCursor;
use hostrix_database::stores::Stores;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::bill::Signer;

/// The most entries sent at once.
const PART: u64 = 500;

/// How long between two looks at the log when all was sent.
const EVERY: Duration = Duration::from_secs(5);

/// How long before another try, at most.
const RETRY_MAX: Duration = Duration::from_secs(300);

/// Told once it did not go for so long.
const TELL_AFTER: chrono::Duration = chrono::Duration::hours(1);

/// How far the log of this server has gone, and those of the regions.
const OWN: &str = "forward:own";
const REGIONS: &str = "forward:regions";

/// A part of the log, ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// An entry a line, in JSON.
    pub body: String,
    /// Which key signs it.
    pub key: String,
    /// The signature of `body`, in base64.
    pub signature: String,
}

/// Where the log goes.
#[async_trait]
pub trait Collector: Send + Sync + std::fmt::Debug {
    /// Where it is, for people.
    fn place(&self) -> &str;

    /// Sends `part`: once it is kept there, not before.
    async fn send(&self, part: &Part) -> HostrixResult<()>;
}

/// An address that takes lines of JSON.
#[derive(Debug)]
pub struct Http {
    client: reqwest::Client,
    url: String,
    authorization: Option<Secret<String>>,
}

impl Http {
    /// The one at `url`, given `authorization` as its `Authorization`.
    pub fn new(url: &str, authorization: Option<Secret<String>>) -> HostrixResult<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("HOSTRIX/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| HostrixError::other(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self {
            client,
            url: url.to_owned(),
            authorization,
        })
    }
}

#[async_trait]
impl Collector for Http {
    fn place(&self) -> &str {
        &self.url
    }

    async fn send(&self, part: &Part) -> HostrixResult<()> {
        let mut request = self
            .client
            .post(&self.url)
            .header("content-type", "application/x-ndjson")
            .header("x-hostrix-key", &part.key)
            .header("x-hostrix-signature", format!("ed25519={}", part.signature))
            .body(part.body.clone());
        if let Some(authorization) = &self.authorization {
            request = request.header("authorization", authorization.expose());
        }
        let answer = request.send().await.map_err(|e| {
            HostrixError::Unavailable(format!("it cannot be reached: {}", e.without_url()))
        })?;
        if answer.status().is_success() {
            return Ok(());
        }
        let status = answer.status();
        Err(HostrixError::Unavailable(format!("it answered {status}")))
    }
}

/// A place in memory, for the tests.
#[derive(Debug, Default)]
pub struct Simulated {
    parts: Mutex<Vec<Part>>,
    down: std::sync::atomic::AtomicBool,
}

impl Simulated {
    /// Whether it answers.
    pub fn answers(&self, answers: bool) {
        self.down
            .store(!answers, std::sync::atomic::Ordering::SeqCst);
    }

    /// What it received since the last time, in order.
    pub fn received(&self) -> Vec<Part> {
        std::mem::take(&mut *self.parts.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[async_trait]
impl Collector for Simulated {
    fn place(&self) -> &str {
        "simulated"
    }

    async fn send(&self, part: &Part) -> HostrixResult<()> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(HostrixError::Unavailable("it is down".into()));
        }
        let mut parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
        parts.push(part.clone());
        Ok(())
    }
}

/// How the log goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Going {
    /// Where.
    pub to: String,
    /// The last entry of this server that is there.
    pub upto: i64,
    /// How many of its entries are not yet.
    pub waiting: i64,
    /// When something last went.
    pub sent_at: Option<DateTime<Utc>>,
    /// Why it does not go, since when.
    pub failing: Option<(DateTime<Utc>, String)>,
}

/// Sends the audit log on.
pub struct Forwarder {
    stores: Stores,
    collector: Arc<dyn Collector>,
    signer: Signer,
    events: Arc<dyn EventSink>,
    source: String,
    failing: Mutex<Option<(DateTime<Utc>, String, bool)>>,
}

impl std::fmt::Debug for Forwarder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Forwarder")
            .field("collector", &self.collector)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl Forwarder {
    /// Sends the log of this server, called `source` there, to `collector`.
    pub fn new(
        stores: Stores,
        collector: Arc<dyn Collector>,
        signer: Signer,
        events: Arc<dyn EventSink>,
        source: impl Into<String>,
    ) -> Self {
        Self {
            stores,
            collector,
            signer,
            events,
            source: source.into(),
            failing: Mutex::new(None),
        }
    }

    /// The key that signs what goes: its name, and its public half in PEM.
    pub fn key(&self) -> (String, String) {
        (self.signer.id(), self.signer.public_pem())
    }

    /// How it goes.
    pub async fn going(&self) -> HostrixResult<Going> {
        let own = self.stores.collected().cursor(OWN).await?;
        let regions = self.stores.collected().cursor(REGIONS).await?;
        let head = self.stores.audit().head().await?;
        let failing = self.failing.lock().unwrap_or_else(PoisonError::into_inner);
        let failing = failing.clone();
        Ok(Going {
            to: self.collector.place().to_owned(),
            upto: own.seq,
            waiting: (head.seq - own.seq).max(0),
            sent_at: own.at.max(regions.at),
            failing: failing.map(|(since, why, _)| (since, why)),
        })
    }

    async fn send(&self, lines: Vec<Value>) -> HostrixResult<()> {
        let mut body = String::new();
        for line in lines {
            body.push_str(&line.to_string());
            body.push('\n');
        }
        let part = Part {
            key: self.signer.id(),
            signature: self.signer.signature(body.as_bytes()),
            body,
        };
        self.collector.send(&part).await
    }

    /// Sends what is new, a part of each log; whether there may be more.
    pub async fn step(&self) -> HostrixResult<bool> {
        let log = self.stores.audit();
        let store = self.stores.collected();
        let mut cursor = store.cursor(OWN).await?;
        let kept = AuditHead {
            seq: cursor.seq,
            hash: cursor.hash.clone(),
        };
        if let Err(error) = log.continues(&kept).await {
            if error.kind() != ErrorKind::Conflict {
                return Err(error);
            }
            // The place has what was there: it is given what is here now.
            self.tell(
                Severity::Critical,
                format!("{error}; what was sent to {} stays there, and the log is sent again from its first entry", self.collector.place()),
            );
            cursor = AuditCursor {
                name: OWN.into(),
                seq: 0,
                hash: hostrix_database::audit::GENESIS.into(),
                at: cursor.at,
            };
        }
        let mut more = false;
        let entries = log.after(cursor.seq, PART).await?;
        if let Some(last) = entries.last() {
            more |= entries.len() as u64 == PART;
            (cursor.seq, cursor.hash) = (last.seq, last.hash.clone());
            let lines = entries
                .iter()
                .map(|entry| self.line(&self.source, 1, json!(entry)));
            self.send(lines.collect()).await?;
            store.move_cursor(cursor).await?;
        }
        let mut cursor = store.cursor(REGIONS).await?;
        let entries = store.after(cursor.seq, PART).await?;
        if let Some(last) = entries.last() {
            more |= entries.len() as u64 == PART;
            cursor.seq = last.id;
            let lines = entries.iter().map(|one| {
                let entry = serde_json::from_str(&one.entry).unwrap_or(Value::Null);
                self.line(&one.cluster, one.series, entry)
            });
            self.send(lines.collect()).await?;
            store.move_cursor(cursor).await?;
        }
        Ok(more)
    }

    fn line(&self, source: &str, series: i64, mut entry: Value) -> Value {
        entry["source"] = json!(source);
        entry["series"] = json!(series);
        entry
    }

    fn tell(&self, severity: Severity, message: String) {
        let clock = self.stores.clock();
        let alert = EventKind::Alert { severity, message };
        self.events.publish(Event::new(clock.as_ref(), None, alert));
    }

    /// What came of a step is remembered, and told once it lasts.
    fn note(&self, done: Result<(), String>) {
        let now = self.stores.clock().now();
        let mut failing = self.failing.lock().unwrap_or_else(PoisonError::into_inner);
        match done {
            Ok(()) => *failing = None,
            Err(why) => {
                let (since, _, told) = failing.take().unwrap_or((now, String::new(), false));
                let tell = !told && now - since >= TELL_AFTER;
                if tell {
                    let place = self.collector.place();
                    let message = format!(
                        "the audit log has not reached {place} since {}: {why}",
                        since.format("%Y-%m-%d %H:%M UTC")
                    );
                    self.tell(Severity::Warning, message);
                }
                *failing = Some((since, why, told || tell));
            }
        }
    }

    /// Tries once: whether there may be more, or why not.
    pub async fn attempt(&self) -> HostrixResult<bool> {
        let done = self.step().await;
        self.note(match &done {
            Ok(_) => Ok(()),
            Err(error) => Err(error.to_string()),
        });
        done
    }

    /// Goes on until `stop`.
    pub async fn follow(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let going = async {
            let mut wait = EVERY;
            loop {
                match self.attempt().await {
                    Ok(true) => {
                        wait = EVERY;
                        continue;
                    }
                    Ok(false) => wait = EVERY,
                    Err(error) => {
                        tracing::warn!(place = self.collector.place(), %error, "the audit log does not go");
                        wait = (wait * 2).min(RETRY_MAX);
                    }
                }
                tokio::time::sleep(wait).await;
            }
        };
        tokio::select! {
            () = going => {}
            _ = stop.wait_for(|s| *s) => {}
        }
    }
}
