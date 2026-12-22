//! The spans as OpenTelemetry writes them: an `ExportTraceServiceRequest`
//! of the [OTLP](https://opentelemetry.io/docs/specs/otlp/) protocol, in
//! its JSON form (identifiers in hexadecimal, 64-bit numbers as text).
//!
//! Every span is a **server** span of the service `hostrix-proxy`, named
//! by its method, with the attributes of the HTTP semantic conventions
//! (`http.request.method`, `url.path`, `server.address`,
//! `http.response.status_code`) and those of HOSTRIX (`hostrix.app`,
//! `hostrix.app.id`, `hostrix.upstream`, `hostrix.request_id`,
//! `hostrix.unanswered`). A 5xx is an error; a 4xx is the client's, and
//! left unset, as the conventions say for a server.

use std::collections::HashMap;

use hostrix_contracts::prelude::*;
use hostrix_contracts::trace::Span;
use serde_json::{Value, json};

/// `SPAN_KIND_SERVER`.
const SERVER: u8 = 2;
/// `STATUS_CODE_ERROR`.
const ERROR: u8 = 2;

fn text(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

fn nanos(at: Timestamp) -> u128 {
    let micros = u128::try_from(at.timestamp_micros()).unwrap_or(0);
    micros * 1000
}

/// One span.
fn span(span: &Span, names: &HashMap<AppId, String>) -> Value {
    let start = nanos(span.started_at);
    let end = start + u128::from(span.took_micros) * 1000;
    let mut attributes = vec![
        text("http.request.method", &span.method),
        text("url.path", &span.path),
        text("server.address", &span.host),
        json!({ "key": "http.response.status_code", "value": { "intValue": span.status.to_string() } }),
        text("hostrix.app.id", &span.app.to_string()),
    ];
    if let Some(name) = names.get(&span.app) {
        attributes.push(text("hostrix.app", name));
    }
    if let Some(upstream) = &span.upstream {
        attributes.push(text("hostrix.upstream", upstream));
    }
    if let Some(id) = &span.request_id {
        attributes.push(text("hostrix.request_id", id));
    }
    if span.unanswered {
        attributes.push(json!({ "key": "hostrix.unanswered", "value": { "boolValue": true } }));
    }
    let mut written = json!({
        "traceId": span.trace_id,
        "spanId": span.span_id,
        "name": span.method,
        "kind": SERVER,
        "startTimeUnixNano": start.to_string(),
        "endTimeUnixNano": end.to_string(),
        "attributes": attributes,
    });
    if let Some(parent) = &span.parent_span_id {
        written["parentSpanId"] = Value::String(parent.clone());
    }
    if span.status >= 500 {
        written["status"] = json!({ "code": ERROR });
    }
    written
}

/// The request that sends `spans`, recorded by the server `server`, whose
/// applications are called `names`.
pub fn request(spans: &[&Span], server: &str, names: &HashMap<AppId, String>) -> Value {
    json!({
        "resourceSpans": [{
            "resource": { "attributes": [
                text("service.name", "hostrix-proxy"),
                text("service.namespace", "hostrix"),
                text("host.name", server),
            ]},
            "scopeSpans": [{
                "scope": { "name": "hostrix", "version": env!("CARGO_PKG_VERSION") },
                "spans": spans.iter().map(|one| span(one, names)).collect::<Vec<_>>(),
            }],
        }]
    })
}
