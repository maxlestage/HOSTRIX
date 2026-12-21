//! The live log of a build.
//!
//! Every line goes, at once, to the log file of the build, to the event
//! bus (`build_log`, for the dashboard following it live) and to a short
//! tail kept in memory (the last lines, to say why a build failed). The
//! values of secrets are replaced by `***` before a line goes anywhere;
//! lines are cut at 8 KiB and a build stops being logged after 50 000
//! lines, so a runaway build cannot fill the disk.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use hostrix_contracts::events::{Event, EventKind, EventSink};
use hostrix_contracts::ports::LogSink;
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::clock::Clock;
use hostrix_core::id::{AppId, BuildId};

/// The longest line kept, in bytes.
pub const MAX_LINE: usize = 8 * 1024;
/// The most lines a build logs.
pub const MAX_LINES: u64 = 50_000;
/// How many of the last lines are kept in memory.
pub const TAIL: usize = 200;
/// Secrets shorter than this are not redacted (they would hide too much).
const MIN_SECRET: usize = 4;

struct State {
    file: Option<std::fs::File>,
    tail: VecDeque<String>,
    lines: u64,
    truncated: bool,
}

/// The log of one build.
#[derive(Clone)]
pub struct BuildLog {
    build: BuildId,
    app: Option<AppId>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    secrets: Arc<Vec<String>>,
    started: Instant,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for BuildLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuildLog")
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

impl BuildLog {
    /// The log of `build`, written to `file` when given.
    pub fn new(
        build: BuildId,
        app: Option<AppId>,
        file: Option<&Path>,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> HostrixResult<Self> {
        let file = match file {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Some(
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)?,
                )
            }
            None => None,
        };
        Ok(BuildLog {
            build,
            app,
            events,
            clock,
            secrets: Arc::new(Vec::new()),
            started: Instant::now(),
            state: Arc::new(Mutex::new(State {
                file,
                tail: VecDeque::with_capacity(TAIL),
                lines: 0,
                truncated: false,
            })),
        })
    }

    /// The same log, hiding the values of `secrets`.
    pub fn redacting(mut self, secrets: impl IntoIterator<Item = String>) -> Self {
        let mut list: Vec<String> = secrets
            .into_iter()
            .filter(|s| s.len() >= MIN_SECRET)
            .collect();
        // The longest first, so a secret containing another is hidden whole.
        list.sort_by_key(|s| std::cmp::Reverse(s.len()));
        self.secrets = Arc::new(list);
        self
    }

    /// The build.
    pub fn build(&self) -> BuildId {
        self.build
    }

    /// How many lines were logged.
    pub fn lines(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lines
    }

    /// The last lines, oldest first.
    pub fn tail(&self, count: usize) -> Vec<String> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let skip = state.tail.len().saturating_sub(count);
        state.tail.iter().skip(skip).cloned().collect()
    }

    fn clean(&self, line: &str) -> String {
        let mut line = line.trim_end_matches(['\r', '\n']).to_owned();
        for secret in self.secrets.iter() {
            if line.contains(secret.as_str()) {
                line = line.replace(secret.as_str(), "***");
            }
        }
        if line.len() > MAX_LINE {
            let mut cut = MAX_LINE;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push_str(" […]");
        }
        line
    }
}

impl LogSink for BuildLog {
    fn line(&self, line: &str) {
        let line = self.clean(line);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.lines >= MAX_LINES {
            if !state.truncated {
                state.truncated = true;
                let notice = format!(
                    "[hostrix] more than {MAX_LINES} lines: the rest of the log is not kept"
                );
                if let Some(file) = state.file.as_mut() {
                    let _ = writeln!(file, "{notice}");
                }
                drop(state);
                self.events.publish(Event::new(
                    self.clock.as_ref(),
                    self.app,
                    EventKind::BuildLog {
                        build: self.build,
                        line: notice,
                    },
                ));
            }
            return;
        }
        state.lines += 1;
        let elapsed = self.started.elapsed();
        if let Some(file) = state.file.as_mut() {
            let _ = writeln!(
                file,
                "[{:>4}:{:02}] {line}",
                elapsed.as_secs() / 60,
                elapsed.as_secs() % 60
            );
        }
        if state.tail.len() == TAIL {
            state.tail.pop_front();
        }
        state.tail.push_back(line.clone());
        drop(state);
        self.events.publish(Event::new(
            self.clock.as_ref(),
            self.app,
            EventKind::BuildLog {
                build: self.build,
                line,
            },
        ));
    }
}
