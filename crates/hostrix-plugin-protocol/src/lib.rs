//! # HOSTRIX plugin protocol
//!
//! What a plugin and `hostrixd` agree on, and nothing about how a plugin is
//! run:
//!
//! - [`Manifest`]: what a plugin is, what it asks for, the files it holds;
//! - [`Package`]: the one signed file a plugin travels and is kept in;
//! - [`Call`], [`Said`], [`Answer`]: the messages, one JSON object per line,
//!   those of `hostrixd` on the standard input of the plugin, those of the
//!   plugin on its standard output;
//! - [`talk`]: one run, from the call to the last word of the plugin. The
//!   plugin has no network: it asks for HTTPS requests, which a [`Broker`]
//!   makes, or refuses.
//!
//! A plugin is written by somebody else: all it says is bounded before it is
//! read, and checked before it is used.

mod manifest;
mod messages;
mod package;
mod talk;

use std::time::Duration;

pub use manifest::{
    FORMAT, File, Host, Kind, MAX_FILES, MAX_FILES_BYTES, MAX_MANIFEST, Manifest, Method,
    Permissions, Place, Placed, Setting, is_forbidden_header, version_numbers,
};
pub use messages::{Answer, Ask, Call, Said, Severity, Told};
pub use package::{DESCRIPTION, EXTENSION, MAX_PACKAGE, Package};
pub use talk::{Broker, talk};

/// The version of the messages, said in the manifest and in each call.
pub const PROTOCOL: u32 = 1;
/// What one line of a plugin may weigh, its end not counted.
pub const MAX_LINE: usize = 1024 * 1024;
/// What a plugin may write on its standard output in one run.
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// The requests a plugin may ask for in one run.
pub const MAX_REQUESTS: usize = 5;
/// How long one request may take.
pub const REQUEST_TIME: Duration = Duration::from_secs(10);
/// What the body of a request, or of its answer, may weigh.
pub const MAX_BODY: usize = 128 * 1024;
/// What a plugin may write on its standard error before it is stopped.
pub const MAX_ERRORS: usize = 1024 * 1024;
/// How much of the end of its standard error is kept.
pub const ERRORS_KEPT: usize = 4 * 1024;
/// The processor a run may use, in thousandths.
pub const CPU_MILLIS: u32 = 500;
/// The processes a run may have at once.
pub const MAX_PROCESSES: u32 = 128;
/// How long a run waits for the one before it, of the same plugin, to end.
pub const SLOT_WAIT: Duration = Duration::from_secs(10);

/// `text` as it may be shown to a person: on one line, without the
/// characters that cannot be seen or that turn the others around, `max`
/// characters at most.
pub fn clean(text: &str, max: usize) -> String {
    text.trim()
        .chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            c if is_hidden(c) => None,
            c => Some(c),
        })
        .take(max)
        .collect()
}

/// Whether `c` is not seen, or changes how what follows is: a text holding
/// one may not be what it looks like.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}'
            | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FEFF}'
            | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
}

#[cfg(test)]
mod tests;
