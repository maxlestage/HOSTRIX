//! Traces: the spans the proxy records of the requests, kept, found again
//! and sent to a collector.
//!
//! The proxy gives every request a place in a trace
//! ([`hostrix_contracts::trace`]) and hands [`Traces`] the span of each
//! request recorded. [`Traces`] keeps the newest in memory (so many, the
//! oldest leave first): [`Traces::of_trace`] answers every span of one
//! trace, [`Traces::recent`] the newest of an application, the slow ones
//! or the failed ones.
//!
//! With a collector, an [`Exporter`] sends them on as they come, in the
//! OpenTelemetry protocol ([`otlp`]): OTLP over HTTP, in JSON. A collector
//! that does not answer loses nothing at first, the spans wait in memory;
//! those that leave before it answers again are counted as lost
//! ([`ExportStats`]).
//!
//! Nothing here is written to disk: a restart starts again from nothing.

pub mod otlp;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::*;
use hostrix_contracts::trace::{Span, SpanSink};
use serde::Serialize;

/// The spans kept when nothing else is said.
pub const DEFAULT_KEEP: usize = 10_000;
/// The most spans sent to the collector at once.
pub const BATCH: usize = 512;

#[derive(Debug)]
struct Inner {
    keep: usize,
    /// The number of the next span recorded, from 1.
    next: u64,
    spans: VecDeque<(u64, Span)>,
}

/// The spans kept, the newest `keep`.
#[derive(Debug, Clone)]
pub struct Traces {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Traces {
    fn default() -> Self {
        Self::new(DEFAULT_KEEP)
    }
}

/// What is looked for among the spans of an application.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// At most this many, the newest first.
    pub limit: usize,
    /// Those that took this long or more, in milliseconds.
    pub min_ms: Option<u64>,
    /// Only those that failed: answered 5xx, or not answered.
    pub failed: bool,
    /// Those whose path starts with this.
    pub path: Option<String>,
}

impl Traces {
    /// Keeps the newest `keep` spans (one at least).
    pub fn new(keep: usize) -> Self {
        Traces {
            inner: Arc::new(Mutex::new(Inner {
                keep: keep.max(1),
                next: 1,
                spans: VecDeque::new(),
            })),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many are kept now.
    pub fn len(&self) -> usize {
        self.inner().spans.len()
    }

    /// Whether none is kept.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every span kept of the trace `trace_id`, of `app` only when one is
    /// given, the oldest first.
    pub fn of_trace(&self, app: Option<AppId>, trace_id: &str) -> Vec<Span> {
        let mut found: Vec<Span> = self
            .inner()
            .spans
            .iter()
            .map(|(_, span)| span)
            .filter(|span| span.trace_id == trace_id && app.is_none_or(|app| span.app == app))
            .cloned()
            .collect();
        found.sort_by_key(|span| span.started_at);
        found
    }

    /// The newest spans of `app` that `query` asks for, the newest first.
    pub fn recent(&self, app: AppId, query: &Query) -> Vec<Span> {
        let min_micros = query.min_ms.map(|ms| ms.saturating_mul(1000));
        self.inner()
            .spans
            .iter()
            .rev()
            .map(|(_, span)| span)
            .filter(|span| span.app == app)
            .filter(|span| min_micros.is_none_or(|min| span.took_micros >= min))
            .filter(|span| !query.failed || span.status >= 500 || span.unanswered)
            .filter(|span| {
                query
                    .path
                    .as_deref()
                    .is_none_or(|path| span.path.starts_with(path))
            })
            .take(query.limit)
            .cloned()
            .collect()
    }

    /// Forgets the spans of `app`: it was deleted.
    pub fn forget(&self, app: AppId) {
        self.inner().spans.retain(|(_, span)| span.app != app);
    }

    /// Up to `limit` spans recorded after the number `after`, the oldest
    /// first, each with its number; and how many recorded after `after`
    /// left before they were read.
    pub fn after(&self, after: u64, limit: usize) -> (Vec<(u64, Span)>, u64) {
        let inner = self.inner();
        let oldest = inner.spans.front().map_or(inner.next, |(seq, _)| *seq);
        let missed = oldest.saturating_sub(after + 1);
        let found = inner
            .spans
            .iter()
            .filter(|(seq, _)| *seq > after)
            .take(limit)
            .cloned()
            .collect();
        (found, missed)
    }
}

impl SpanSink for Traces {
    fn record(&self, span: Span) {
        let mut inner = self.inner();
        let seq = inner.next;
        inner.next += 1;
        inner.spans.push_back((seq, span));
        while inner.spans.len() > inner.keep {
            inner.spans.pop_front();
        }
    }
}

/// Where the spans are sent: an OpenTelemetry collector.
#[async_trait]
pub trait Collector: Send + Sync + std::fmt::Debug {
    /// Sends one OTLP request (`ExportTraceServiceRequest`, in JSON).
    async fn send(&self, body: Vec<u8>) -> HostrixResult<()>;
}

/// A collector reached over HTTP (OTLP/HTTP, JSON).
#[derive(Debug, Clone)]
pub struct HttpCollector {
    url: String,
    client: reqwest::Client,
}

impl HttpCollector {
    /// The collector at `endpoint`: `http://127.0.0.1:4318`, to which
    /// `/v1/traces` is added unless it is there already.
    pub fn new(endpoint: &str) -> HostrixResult<Self> {
        Ok(HttpCollector {
            url: traces_url(endpoint)?,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|e| HostrixError::other(e.to_string()))?,
        })
    }

    /// Where the spans are posted.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Where the spans are posted for the collector at `endpoint`.
pub fn traces_url(endpoint: &str) -> HostrixResult<String> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let rest = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"));
    if rest.is_none_or(|rest| rest.is_empty() || rest.contains(char::is_whitespace)) {
        return Err(HostrixError::Config(format!(
            "the collector `{endpoint}` is not an http(s) address"
        )));
    }
    Ok(if endpoint.ends_with("/v1/traces") {
        endpoint.to_owned()
    } else {
        format!("{endpoint}/v1/traces")
    })
}

#[async_trait]
impl Collector for HttpCollector {
    async fn send(&self, body: Vec<u8>) -> HostrixResult<()> {
        let answer = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| HostrixError::Unavailable(format!("the collector: {e}")))?;
        if answer.status().is_success() {
            Ok(())
        } else {
            Err(HostrixError::Unavailable(format!(
                "the collector answered {}",
                answer.status().as_u16()
            )))
        }
    }
}

/// How the export goes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ExportStats {
    /// The spans the collector took.
    pub exported: u64,
    /// Those that left the memory before it took them.
    pub lost: u64,
    /// The sends it refused or did not answer.
    pub failed: u64,
    /// Why the last send failed; none when it went.
    pub last_error: Option<String>,
}

#[derive(Debug, Default)]
struct Progress {
    /// The number of the last span the collector took.
    sent: u64,
    stats: ExportStats,
}

/// Sends the spans recorded to a collector.
#[derive(Debug, Clone)]
pub struct Exporter {
    traces: Traces,
    collector: Arc<dyn Collector>,
    /// What this server calls itself.
    server: String,
    /// The names of the applications, for the spans to say them.
    names: Arc<Mutex<HashMap<AppId, String>>>,
    progress: Arc<tokio::sync::Mutex<Progress>>,
}

impl Exporter {
    /// Sends what `traces` records to `collector`, as the server `server`.
    pub fn new(traces: Traces, collector: Arc<dyn Collector>, server: &str) -> Self {
        Exporter {
            traces,
            collector,
            server: server.to_owned(),
            names: Arc::default(),
            progress: Arc::default(),
        }
    }

    /// `app` is called `name`: said in its spans from now on.
    pub fn name(&self, app: AppId, name: &str) {
        self.names
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(app, name.to_owned());
    }

    /// How it goes.
    pub async fn stats(&self) -> ExportStats {
        self.progress.lock().await.stats.clone()
    }

    /// Sends the spans recorded since the last time, a batch after the
    /// other; how many the collector took. At the first send it refuses,
    /// stops: they wait for the next time.
    pub async fn export(&self) -> HostrixResult<u64> {
        let mut progress = self.progress.lock().await;
        let mut taken = 0;
        loop {
            let (batch, missed) = self.traces.after(progress.sent, BATCH);
            if missed > 0 {
                progress.stats.lost += missed;
                progress.sent += missed;
            }
            let Some(last) = batch.last().map(|(seq, _)| *seq) else {
                return Ok(taken);
            };
            let names = self
                .names
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let spans: Vec<&Span> = batch.iter().map(|(_, span)| span).collect();
            let body = otlp::request(&spans, &self.server, &names).to_string();
            match self.collector.send(body.into_bytes()).await {
                Ok(()) => {
                    progress.sent = last;
                    progress.stats.exported += batch.len() as u64;
                    progress.stats.last_error = None;
                    taken += batch.len() as u64;
                }
                Err(error) => {
                    progress.stats.failed += 1;
                    progress.stats.last_error = Some(error.to_string());
                    return Err(error);
                }
            }
        }
    }

    /// Exports every `every` until `stop` says true, then once more.
    pub async fn run(self, every: Duration, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut failing = false;
        loop {
            let stopping = tokio::select! {
                () = tokio::time::sleep(every) => false,
                _ = stop.changed() => true,
            };
            match self.export().await {
                Ok(_) if failing => {
                    failing = false;
                    tracing::info!("the collector takes the traces again");
                }
                Ok(_) => {}
                // Said once, not at every try.
                Err(error) if !failing => {
                    failing = true;
                    tracing::warn!(%error, "the traces are not exported; they wait in memory");
                }
                Err(_) => {}
            }
            if stopping || *stop.borrow() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
