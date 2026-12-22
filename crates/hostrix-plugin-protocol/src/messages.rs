//! The messages, protocol 1: one JSON object per line. A plugin ignores the
//! fields it does not know, and answers `failed` to an `op` it does not
//! know; `hostrixd` takes nothing it does not know.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use hostrix_core::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};

use crate::{Method, PROTOCOL, clean};

/// What a plugin is started for: the first line it reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Call {
    /// Take a notification somewhere.
    Notify {
        /// What the configuration gives it.
        settings: BTreeMap<String, String>,
        /// What to tell.
        notification: Told,
    },
    /// Say that it runs, when it is installed. No request is made.
    Trial {
        /// What the configuration gives it.
        settings: BTreeMap<String, String>,
    },
}

/// What a plugin is told of an alert. Not the notification HOSTRIX keeps,
/// which may change: this one is promised to those who write plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    /// When it happened.
    pub at: DateTime<Utc>,
    /// How serious.
    pub severity: Severity,
    /// A short title.
    pub title: String,
    /// What happened.
    pub message: String,
    /// The name of the application, if any.
    pub app: Option<String>,
    /// The server it comes from.
    pub server: String,
}

/// How serious an alert is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// For information.
    Info,
    /// Needs attention soon.
    Warning,
    /// Needs attention now.
    Critical,
}

/// What a plugin says: each line it writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Said {
    /// Make this request, and give me the answer.
    Https(Ask),
    /// It is done.
    Done {},
    /// It could not be done.
    Failed {
        /// Why, for a person.
        message: String,
    },
}

/// A request a plugin asks for. The host is apart from the path, so that it
/// is compared as it is written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    /// The method.
    pub method: Method,
    /// The host, one of those of its manifest.
    pub host: String,
    /// The path and the query.
    pub path: String,
    /// The headers.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// The body.
    #[serde(default)]
    pub body: String,
}

/// The answer to a request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The headers it is told of.
    pub headers: BTreeMap<String, String>,
    /// The body.
    pub body: String,
    /// Whether the body was longer, and cut.
    pub cut: bool,
}

/// `value` as a line.
fn line(value: &impl Serialize) -> HostrixResult<Vec<u8>> {
    // JSON writes the ends of line of a text as `\n`: this one is the last.
    let mut line = serde_json::to_vec(value)
        .map_err(|e| HostrixError::other(format!("the message does not write: {e}")))?;
    line.push(b'\n');
    Ok(line)
}

impl Call {
    /// The line the plugin reads.
    pub fn line(&self) -> HostrixResult<Vec<u8>> {
        #[derive(Serialize)]
        struct Line<'a> {
            hostrix: u32,
            #[serde(flatten)]
            call: &'a Call,
        }
        line(&Line {
            hostrix: PROTOCOL,
            call: self,
        })
    }
}

impl Said {
    /// What the line `bytes` says. `Unavailable` when it says nothing known:
    /// the plugin is at fault, not who called it.
    pub fn read(bytes: &[u8]) -> HostrixResult<Self> {
        serde_json::from_slice(bytes).map_err(|e| {
            // The start is enough to find where it was written.
            let start = String::from_utf8_lossy(&bytes[..bytes.len().min(400)]);
            HostrixError::Unavailable(format!(
                "wrote something that is not a message ({}): `{}` (standard output is for \
                 messages, standard error for people)",
                clean(&e.to_string(), 200),
                clean(&start, 100)
            ))
        })
    }
}

/// The line that answers a request.
pub(crate) fn answered(answer: &Answer) -> HostrixResult<Vec<u8>> {
    #[derive(Serialize)]
    struct Line<'a> {
        op: &'static str,
        #[serde(flatten)]
        answer: &'a Answer,
    }
    line(&Line {
        op: "answer",
        answer,
    })
}

/// The line that says why a request has no answer.
pub(crate) fn unanswered(error: &HostrixError) -> HostrixResult<Vec<u8>> {
    #[derive(Serialize)]
    struct Line {
        op: &'static str,
        error: Reason,
    }
    #[derive(Serialize)]
    struct Reason {
        code: &'static str,
        message: String,
    }
    // Without the kind at its start, which `code` says.
    let message = match error {
        HostrixError::Unavailable(text)
        | HostrixError::Timeout(text)
        | HostrixError::InvalidInput(text)
        | HostrixError::LimitExceeded(text) => text.clone(),
        other => other.to_string(),
    };
    line(&Line {
        op: "answer",
        error: Reason {
            code: error.kind().code(),
            message: clean(&message, 500),
        },
    })
}
