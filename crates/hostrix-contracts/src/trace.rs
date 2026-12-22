//! Distributed tracing: where a request is in its trace
//! ([W3C Trace Context](https://www.w3.org/TR/trace-context/)), and the
//! spans the proxy records.
//!
//! A **trace** is everything one request causes, through every service it
//! crosses; a **span** is the part one service did. A request carries
//! where it is in the `traceparent` header:
//! `00-<trace id, 32 hex>-<span id of who sent it, 16 hex>-<flags, 2 hex>`.
//! The proxy keeps the trace of a request that has one, starts one
//! otherwise, and hands the application a `traceparent` naming its own
//! span: what the application calls in turn belongs to the same trace.

use std::fmt;

use hostrix_core::prelude::*;
use serde::{Deserialize, Serialize};

/// The header that says where a request is in its trace.
pub const TRACEPARENT: &str = "traceparent";
/// What the tracing systems crossed add for themselves; passed on as it
/// came.
pub const TRACESTATE: &str = "tracestate";
/// The header an answer says its trace in.
pub const TRACERESPONSE: &str = "traceresponse";

/// Where a request is in its trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceContext {
    /// The trace: 32 lowercase hexadecimal digits, not all zero.
    pub trace_id: String,
    /// The span of who holds this context: 16 lowercase hexadecimal
    /// digits, not all zero.
    pub span_id: String,
    /// Whether the trace is recorded.
    pub sampled: bool,
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn zero(text: &str) -> bool {
    text.bytes().all(|b| b == b'0')
}

impl TraceContext {
    /// Reads a `traceparent` header; `None` when it is not one (the trace
    /// then starts again, as the specification asks).
    pub fn parse(header: &str) -> Option<Self> {
        let header = header.trim();
        let mut parts = header.splitn(4, '-');
        let (version, trace_id, span_id, rest) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if !hex(version, 2) || version == "ff" {
            return None;
        }
        // The version 00 is these four fields and nothing else; a later
        // one may add fields after them.
        let flags = match (version, rest.split_once('-')) {
            ("00", Some(_)) => return None,
            (_, Some((flags, _))) => flags,
            (_, None) => rest,
        };
        if !hex(trace_id, 32) || zero(trace_id) || !hex(span_id, 16) || zero(span_id) {
            return None;
        }
        if !hex(flags, 2) {
            return None;
        }
        let flags = u8::from_str_radix(flags, 16).ok()?;
        Some(TraceContext {
            trace_id: trace_id.to_owned(),
            span_id: span_id.to_owned(),
            sampled: flags & 1 == 1,
        })
    }

    /// A new trace, of which this is the first span.
    pub fn root(sampled: bool) -> Self {
        TraceContext {
            trace_id: EventId::new().as_uuid().simple().to_string(),
            span_id: new_span_id(),
            sampled,
        }
    }

    /// A new span of the same trace, for who receives this context.
    #[must_use]
    pub fn child(&self) -> Self {
        TraceContext {
            trace_id: self.trace_id.clone(),
            span_id: new_span_id(),
            sampled: self.sampled,
        }
    }

    /// Whether a trace of this id is among the `percent` in a hundred that
    /// are recorded: the same answer everywhere for the same trace.
    pub fn within(trace_id: &str, percent: u8) -> bool {
        let tail = trace_id
            .get(trace_id.len().saturating_sub(8)..)
            .unwrap_or("");
        u32::from_str_radix(tail, 16).is_ok_and(|n| n % 100 < u32::from(percent.min(100)))
    }
}

impl fmt::Display for TraceContext {
    /// As a `traceparent` header.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "00-{}-{}-{}",
            self.trace_id,
            self.span_id,
            if self.sampled { "01" } else { "00" }
        )
    }
}

/// A new span id: 16 hexadecimal digits, never all zero.
fn new_span_id() -> String {
    // The last 8 bytes of a UUID v7 are its variant and 62 random bits.
    let id = EventId::new();
    let bytes = id.as_uuid().as_bytes();
    bytes[8..].iter().map(|b| format!("{b:02x}")).collect()
}

/// What the proxy did of one request: one span of its trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// The trace.
    pub trace_id: String,
    /// This span: what the application received as its parent.
    pub span_id: String,
    /// The span of who sent the request, when it came with a trace.
    pub parent_span_id: Option<String>,
    /// The application the request was for.
    pub app: AppId,
    /// `GET`, `POST`…
    pub method: String,
    /// The host asked for.
    pub host: String,
    /// The path asked for, without what follows `?`.
    pub path: String,
    /// The status answered.
    pub status: u16,
    /// Whether no instance answered: the proxy made the answer.
    pub unanswered: bool,
    /// When the request came.
    pub started_at: Timestamp,
    /// How long until the answer started, in microseconds.
    pub took_micros: u64,
    /// The instance that answered (address and port).
    pub upstream: Option<String>,
    /// The `X-Request-Id` of the request.
    pub request_id: Option<String>,
}

/// Where the spans of the proxy go.
pub trait SpanSink: Send + Sync + fmt::Debug {
    /// One request was answered.
    fn record(&self, span: Span);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_traceparent_is_read_strictly_and_written_back() {
        let header = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let context = TraceContext::parse(header).unwrap();
        assert_eq!(context.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(context.span_id, "00f067aa0ba902b7");
        assert!(context.sampled);
        assert_eq!(context.to_string(), header);
        // Not recorded; other flags are not ours to read.
        let quiet = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";
        assert!(!TraceContext::parse(quiet).unwrap().sampled);
        let more = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-03";
        assert!(TraceContext::parse(more).unwrap().sampled);
        // A later version may add fields; this one may not.
        let later = "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-what-comes";
        assert_eq!(
            TraceContext::parse(later).unwrap().to_string(),
            header,
            "passed on in the version this proxy writes"
        );
        for wrong in [
            "",
            "00",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-more",
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-1",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-zz",
            "0-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00_4bf92f3577b34da6a3ce929d0e0e4736_00f067aa0ba902b7_01",
        ] {
            assert_eq!(TraceContext::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn new_traces_and_spans_are_well_formed_and_differ() {
        let root = TraceContext::root(true);
        assert_eq!(TraceContext::parse(&root.to_string()), Some(root.clone()));
        let child = root.child();
        assert_eq!(child.trace_id, root.trace_id);
        assert_ne!(child.span_id, root.span_id);
        assert!(child.sampled);
        assert_eq!(TraceContext::parse(&child.to_string()), Some(child));
        let other = TraceContext::root(false);
        assert_ne!(other.trace_id, root.trace_id);
        assert!(!other.sampled);
        let spans: std::collections::HashSet<String> = (0..1000).map(|_| new_span_id()).collect();
        assert_eq!(spans.len(), 1000);
    }

    #[test]
    fn the_share_of_traces_recorded_is_decided_by_their_id() {
        let ids: Vec<String> = (0..2000)
            .map(|_| TraceContext::root(false).trace_id)
            .collect();
        assert!(ids.iter().all(|id| TraceContext::within(id, 100)));
        assert!(ids.iter().all(|id| !TraceContext::within(id, 0)));
        let tenth = ids.iter().filter(|id| TraceContext::within(id, 10)).count();
        assert!((100..=320).contains(&tenth), "{tenth} of 2000");
        // The same trace, the same answer; what a tenth takes, a half takes.
        for id in &ids {
            assert_eq!(TraceContext::within(id, 10), TraceContext::within(id, 10));
            assert!(!TraceContext::within(id, 10) || TraceContext::within(id, 50));
        }
        assert!(!TraceContext::within("not hex", 100));
    }
}
