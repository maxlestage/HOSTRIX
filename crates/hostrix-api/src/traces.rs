//! The requests followed through the proxy: their traces.
//!
//! Every request the proxy forwards is in a trace
//! ([W3C Trace Context](https://www.w3.org/TR/trace-context/)): the
//! application receives it in `traceparent`, the answer says it in
//! `traceresponse`, and the span of each request recorded is kept in
//! memory, the newest.
//!
//! - `GET /v1/apps/:id/traces?limit=&min_ms=&failed=&path=`: the newest
//!   requests recorded for the application, the newest first; the slow
//!   ones (`min_ms`), the failed ones (`failed=true`), those of a path
//!   (who may read its logs);
//! - `GET /v1/apps/:id/traces/:trace`: one trace: its requests to the
//!   application, and the lines of its logs that name the trace or the
//!   request id of one of them.
//!
//! What the application writes in its logs is its own: a line is found
//! when it holds the trace id (the second field of `traceparent`) or the
//! `X-Request-Id`.

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::*;
use hostrix_contracts::trace::Span;
use hostrix_logs::LogLine;
use hostrix_permissions::Permission;
use hostrix_traces::{Query, Traces};
use paquets::vitesse::{App, Json, Request};
use serde::Serialize;

use crate::apps::on_app;
use crate::{ApiError, state};

/// The most spans answered at once.
const MAX_SPANS: usize = 500;
/// The most lines of logs answered for a trace.
const MAX_LINES: usize = 200;

fn traces(req: &Request) -> Result<Traces, ApiError> {
    state(req)
        .traces
        .clone()
        .ok_or_else(|| HostrixError::Unavailable("this server keeps no traces".into()).into())
}

/// A request recorded, as the API answers it.
#[derive(Debug, Serialize)]
struct SpanView {
    trace_id: String,
    span_id: String,
    parent_span_id: Option<String>,
    method: String,
    host: String,
    path: String,
    status: u16,
    unanswered: bool,
    started_at: DateTime<Utc>,
    /// Until the answer started, in milliseconds.
    took_ms: f64,
    upstream: Option<String>,
    request_id: Option<String>,
}

impl From<Span> for SpanView {
    #[allow(clippy::cast_precision_loss)]
    fn from(span: Span) -> Self {
        SpanView {
            trace_id: span.trace_id,
            span_id: span.span_id,
            parent_span_id: span.parent_span_id,
            method: span.method,
            host: span.host,
            path: span.path,
            status: span.status,
            unanswered: span.unanswered,
            started_at: span.started_at,
            took_ms: span.took_micros as f64 / 1000.0,
            upstream: span.upstream,
            request_id: span.request_id,
        }
    }
}

fn number<T: std::str::FromStr>(req: &Request, name: &str) -> Result<Option<T>, ApiError> {
    req.query(name)
        .map(|n| {
            n.parse::<T>()
                .map_err(|_| HostrixError::invalid(format!("`{name}` is not a number")).into())
        })
        .transpose()
}

async fn recent(req: Request) -> Result<Json<Vec<SpanView>>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewLogs).await?;
    let failed = match req.query("failed").as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err(HostrixError::invalid("`failed` is true or false").into()),
    };
    let query = Query {
        limit: number::<usize>(&req, "limit")?
            .unwrap_or(50)
            .clamp(1, MAX_SPANS),
        min_ms: number(&req, "min_ms")?,
        failed,
        path: req
            .query("path")
            .filter(|p| !p.is_empty())
            .map(|p| p.into_owned()),
    };
    let spans = traces(&req)?.recent(app.id, &query);
    Ok(Json(spans.into_iter().map(SpanView::from).collect()))
}

/// One trace, as far as the application goes.
#[derive(Debug, Serialize)]
struct TraceView {
    trace_id: String,
    /// Its requests to the application still kept, the oldest first.
    spans: Vec<SpanView>,
    /// The lines of its logs that name the trace or one of its requests,
    /// in order.
    logs: Vec<LogLine>,
}

async fn one(req: Request) -> Result<Json<TraceView>, ApiError> {
    let (_, app) = on_app(&req, Permission::ViewLogs).await?;
    let trace_id = req.param("trace").unwrap_or_default().to_ascii_lowercase();
    if trace_id.len() != 32 || !trace_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(HostrixError::invalid("a trace id is 32 hexadecimal digits").into());
    }
    let spans = traces(&req)?.of_trace(Some(app.id), &trace_id);
    let mut logs: Vec<LogLine> = Vec::new();
    if let Some(store) = state(&req).logs.clone() {
        // The trace, and the request ids of its first requests.
        let mut named = vec![trace_id.clone()];
        named.extend(
            spans
                .iter()
                .filter_map(|span| span.request_id.clone())
                .filter(|id| id.len() >= 8)
                .take(3),
        );
        let app = app.id;
        logs = tokio::task::spawn_blocking(move || -> HostrixResult<Vec<LogLine>> {
            let mut found = std::collections::BTreeMap::new();
            for text in named {
                let query = hostrix_logs::Query {
                    text: Some(text),
                    limit: Some(MAX_LINES),
                    ..hostrix_logs::Query::default()
                };
                for line in store.search(app, &query)? {
                    found.insert(line.seq, line);
                }
            }
            Ok(found.into_values().collect())
        })
        .await
        .map_err(|e| HostrixError::other(e.to_string()))??;
        if logs.len() > MAX_LINES {
            logs.drain(..logs.len() - MAX_LINES);
        }
    }
    if spans.is_empty() && logs.is_empty() {
        return Err(HostrixError::not_found("trace", &trace_id).into());
    }
    Ok(Json(TraceView {
        trace_id,
        spans: spans.into_iter().map(SpanView::from).collect(),
        logs,
    }))
}

/// Adds the routes of the traces.
pub fn routes(app: &mut App) {
    use crate::openapi::operation;
    app.get("/v1/apps/:id/traces", recent)
        .doc(operation("GET", "/v1/apps/:id/traces"));
    app.get("/v1/apps/:id/traces/:trace", one)
        .doc(operation("GET", "/v1/apps/:id/traces/:trace"));
}
