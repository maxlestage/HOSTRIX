//! # Hostrix hostrix-logs
//!
//! The logs of the applications:
//!
//! - **collected** ([`Collector`]): what each instance writes is followed
//!   in its file, a line once it is whole, and kept with the application
//!   it belongs to; the file of an instance gone is removed once read;
//! - **kept** ([`LogStore`]): one journal per application, a JSON line per
//!   line of output, numbered, timed, with its instance;
//! - **rotated**: past [`LogStore::max_file`] the journal is compressed
//!   aside (gzip) and a new one begins; the oldest go past
//!   [`LogStore::keep_files`];
//! - **searched** ([`LogStore::search`]): by text, instance, period, the
//!   last ones by default, the compressed ones included;
//! - **followed live** ([`LogStore::follow`]): the lines after a number,
//!   waiting for them when there are none yet (long polling);
//! - **sent elsewhere** ([`elsewhere`]): to a service of logs, as they are
//!   written.

pub mod elsewhere;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use hostrix_core::lines::Lines;
use hostrix_core::secret::Masks;
use hostrix_runtime::Instances;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// The most lines a search answers.
pub const MAX_LINES: usize = 5000;

/// A line of a log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Its number in the log of its application, from 1.
    pub seq: u64,
    /// When it was collected.
    pub at: DateTime<Utc>,
    /// The instance that wrote it; none for what HOSTRIX writes.
    pub instance: Option<InstanceId>,
    /// The text.
    pub line: String,
}

/// What a search looks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Text the line contains (case ignored).
    pub text: Option<String>,
    /// Lines of this instance only.
    pub instance: Option<InstanceId>,
    /// Lines from this time.
    pub since: Option<DateTime<Utc>>,
    /// Lines before this time.
    pub until: Option<DateTime<Utc>>,
    /// The first lines after this number, instead of the last ones.
    pub after: Option<u64>,
    /// How many lines (200 by default, [`MAX_LINES`] at most).
    pub limit: Option<usize>,
}

impl Query {
    fn matches(&self, line: &LogLine, lowered: Option<&str>) -> bool {
        self.instance.is_none_or(|i| line.instance == Some(i))
            && self.since.is_none_or(|t| line.at >= t)
            && self.until.is_none_or(|t| line.at < t)
            && self.after.is_none_or(|n| line.seq > n)
            && lowered.is_none_or(|t| line.line.to_lowercase().contains(t))
    }
}

struct AppLog {
    seq: u64,
    size: u64,
    live: broadcast::Sender<LogLine>,
}

/// The journals of the applications.
#[derive(Clone)]
pub struct LogStore {
    dir: PathBuf,
    max_file: u64,
    keep_files: usize,
    apps: Arc<Mutex<HashMap<AppId, AppLog>>>,
    masks: Masks,
}

impl std::fmt::Debug for LogStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogStore")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// A journal, opened: it stays whole for who reads it, even set aside or
/// forgotten meanwhile.
struct Journal {
    file: std::fs::File,
    compressed: bool,
}

impl Journal {
    fn open(path: &Path) -> HostrixResult<Option<Self>> {
        match std::fs::File::open(path) {
            Ok(file) => Ok(Some(Self {
                file,
                compressed: path.extension().is_some_and(|e| e == "gz"),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Its lines numbered after `after`, in order, as long as `take` goes on;
    /// whether it did to the end.
    fn after(mut self, after: u64, mut take: impl FnMut(LogLine) -> bool) -> HostrixResult<bool> {
        let reader: Box<dyn Read> = if self.compressed {
            Box::new(flate2::read::GzDecoder::new(self.file))
        } else {
            let from = near(&mut self.file, after)?;
            self.file.seek(SeekFrom::Start(from))?;
            Box::new(self.file)
        };
        let lines = BufReader::new(reader).lines().map_while(Result::ok);
        let mut lines = lines
            .filter_map(|line| serde_json::from_str::<LogLine>(&line).ok())
            .filter(|line| line.seq > after);
        Ok(lines.all(&mut take))
    }

    /// Its lines, the last first, as long as `take` goes on; whether it did
    /// to the beginning.
    fn back(mut self, mut take: impl FnMut(LogLine) -> bool) -> HostrixResult<bool> {
        if self.compressed {
            let mut lines = Vec::new();
            self.after(0, |line| {
                lines.push(line);
                true
            })?;
            return Ok(lines.into_iter().rev().all(take));
        }
        let mut before = self.file.metadata()?.len();
        // What was read of a line whose start was not.
        let mut end: Vec<u8> = Vec::new();
        while before > 0 {
            let size = before.min(BLOCK);
            before -= size;
            self.file.seek(SeekFrom::Start(before))?;
            let mut block = Vec::new();
            let mut part = Read::by_ref(&mut self.file).take(size);
            part.read_to_end(&mut block)?;
            block.append(&mut end);
            let mut whole = &block[..];
            if before > 0 {
                let Some(first) = block.iter().position(|b| *b == b'\n') else {
                    end = block;
                    continue;
                };
                end = block[..first].to_vec();
                whole = &block[first + 1..];
            }
            let lines = whole.rsplit(|b| *b == b'\n');
            let mut lines = lines.filter_map(|line| serde_json::from_slice(line).ok());
            if !lines.all(&mut take) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// How much of a journal is read at once, when it is not read whole.
const BLOCK: u64 = 64 * 1024;

/// A place in `file`, a journal, before the first line numbered after
/// `after`, and not far from it.
fn near(file: &mut std::fs::File, after: u64) -> std::io::Result<u64> {
    let (mut low, mut high) = (0, file.metadata()?.len());
    while high - low > BLOCK {
        let middle = low + (high - low) / 2;
        file.seek(SeekFrom::Start(middle))?;
        let mut reader = BufReader::new(Read::by_ref(file));
        let mut cut = Vec::new();
        let start = middle + reader.read_until(b'\n', &mut cut)? as u64;
        let mut line = Vec::new();
        if start < high {
            reader.read_until(b'\n', &mut line)?;
        }
        match serde_json::from_slice::<LogLine>(&line) {
            Ok(line) if line.seq <= after => low = start,
            _ => high = middle,
        }
    }
    Ok(low)
}

/// The number of the last line of a journal set aside, which is its name.
fn last_of(path: &Path) -> Option<u64> {
    path.file_name()?.to_str()?.split('.').next()?.parse().ok()
}

impl LogStore {
    /// Journals in `dir`: rotated past 10 MiB, 10 files kept per
    /// application.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        LogStore {
            dir: dir.into(),
            max_file: 10 * 1024 * 1024,
            keep_files: 10,
            apps: Arc::default(),
            masks: Masks::default(),
        }
    }

    /// The same, the values of `masks` never written: a secret an
    /// application prints is kept as `***`.
    pub fn masking(mut self, masks: Masks) -> Self {
        self.masks = masks;
        self
    }

    /// The same, rotated past `max_file` bytes, `keep_files` kept.
    pub fn rotating(mut self, max_file: u64, keep_files: usize) -> Self {
        self.max_file = max_file.max(1);
        self.keep_files = keep_files.max(1);
        self
    }

    /// The size past which a journal is rotated.
    pub fn max_file(&self) -> u64 {
        self.max_file
    }

    /// How many compressed journals are kept per application.
    pub fn keep_files(&self) -> usize {
        self.keep_files
    }

    fn folder(&self, app: AppId) -> PathBuf {
        self.dir.join(app.to_string())
    }

    /// The journals of `app` set aside, the oldest first.
    fn rotated(&self, app: AppId) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.folder(app))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| last_of(p).is_some())
            .collect();
        // `N.log`, then `N.log.gz`: until it is whole, the first is there too.
        files.sort();
        files.dedup_by_key(|path| last_of(path));
        files
    }

    fn with_app<T>(&self, app: AppId, f: impl FnOnce(&mut AppLog) -> T) -> HostrixResult<T> {
        let mut apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner);
        if let std::collections::hash_map::Entry::Vacant(entry) = apps.entry(app) {
            // Numbers go on from the last line kept.
            let current = self.folder(app).join("current.log");
            let mut seq = 0;
            if let Some(journal) = Journal::open(&current)? {
                journal.back(|line| {
                    seq = line.seq;
                    false
                })?;
            }
            if seq == 0 {
                seq = self
                    .rotated(app)
                    .last()
                    .and_then(|p| last_of(p))
                    .unwrap_or(0);
            }
            let size = std::fs::metadata(&current).map_or(0, |m| m.len());
            entry.insert(AppLog {
                seq,
                size,
                live: broadcast::channel(1024).0,
            });
        }
        let log = apps
            .get_mut(&app)
            .ok_or_else(|| HostrixError::other("log vanished"))?;
        Ok(f(log))
    }

    /// Adds `lines` written by `instance` (none: by HOSTRIX) to the log of
    /// `app`.
    pub fn append(
        &self,
        app: AppId,
        instance: Option<InstanceId>,
        lines: &[String],
    ) -> HostrixResult<Vec<LogLine>> {
        if lines.is_empty() {
            return Ok(Vec::new());
        }
        let folder = self.folder(app);
        std::fs::create_dir_all(&folder)?;
        let current = folder.join("current.log");
        let now = Utc::now();
        let (written, rotate) =
            self.with_app(app, |log| -> HostrixResult<(Vec<LogLine>, bool)> {
                let mut text = String::new();
                let mut written = Vec::with_capacity(lines.len());
                for line in lines {
                    log.seq += 1;
                    let entry = LogLine {
                        seq: log.seq,
                        at: now,
                        instance,
                        line: self
                            .masks
                            .mask(app, line.trim_end_matches(['\r', '\n']))
                            .into_owned(),
                    };
                    text.push_str(
                        &serde_json::to_string(&entry)
                            .map_err(|e| HostrixError::other(e.to_string()))?,
                    );
                    text.push('\n');
                    written.push(entry);
                }
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&current)?
                    .write_all(text.as_bytes())?;
                log.size += text.len() as u64;
                for entry in &written {
                    let _ = log.live.send(entry.clone());
                }
                let rotate = log.size >= self.max_file;
                if rotate {
                    log.size = 0;
                }
                Ok((written, rotate))
            })??;
        if rotate {
            self.rotate(app, &current, written.last().map_or(0, |l| l.seq))?;
        }
        Ok(written)
    }

    /// Compresses the journal aside, then forgets the oldest.
    fn rotate(&self, app: AppId, current: &Path, last_seq: u64) -> HostrixResult<()> {
        let aside = self.folder(app).join(format!("{last_seq:020}.log"));
        std::fs::rename(current, &aside)?;
        let gz = aside.with_extension("log.gz");
        let mut encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&gz)?,
            flate2::Compression::default(),
        );
        std::io::copy(&mut std::fs::File::open(&aside)?, &mut encoder)?;
        encoder.finish()?;
        std::fs::remove_file(&aside)?;
        let rotated = self.rotated(app);
        let extra = rotated.len().saturating_sub(self.keep_files);
        for old in rotated.into_iter().take(extra) {
            std::fs::remove_file(old)?;
        }
        Ok(())
    }

    /// The lines of `app` that `query` looks for, in order: the last ones,
    /// or the first after `query.after`.
    pub fn search(&self, app: AppId, query: &Query) -> HostrixResult<Vec<LogLine>> {
        let limit = query.limit.unwrap_or(200).clamp(1, MAX_LINES);
        let lowered = query.text.as_ref().map(|t| t.to_lowercase());
        // Opened before the others are listed: set aside meanwhile, its lines
        // are met twice rather than never.
        let current = Journal::open(&self.folder(app).join("current.log"))?;
        let mut aside = self.rotated(app);
        let mut found: Vec<LogLine> = Vec::new();
        if let Some(after) = query.after {
            let mut last = after;
            let mut take = |line: LogLine| {
                if line.seq > last {
                    last = line.seq;
                    if query.matches(&line, lowered.as_deref()) {
                        found.push(line);
                    }
                }
                found.len() < limit
            };
            aside.retain(|path| last_of(path).is_some_and(|last| last > after));
            for path in aside {
                if let Some(journal) = Journal::open(&path)?
                    && !journal.after(after, &mut take)?
                {
                    return Ok(found);
                }
            }
            if let Some(journal) = current {
                journal.after(after, &mut take)?;
            }
            return Ok(found);
        }
        // From the last: most of the time, nothing else is read.
        let mut first = u64::MAX;
        let mut take = |line: LogLine| {
            if query.since.is_some_and(|since| line.at < since) {
                return false;
            }
            if line.seq < first {
                first = line.seq;
                if query.matches(&line, lowered.as_deref()) {
                    found.push(line);
                }
            }
            found.len() < limit
        };
        let mut more = match current {
            Some(journal) => journal.back(&mut take)?,
            None => true,
        };
        while more && let Some(path) = aside.pop() {
            if let Some(journal) = Journal::open(&path)? {
                more = journal.back(&mut take)?;
            }
        }
        found.reverse();
        Ok(found)
    }

    /// The lines of `app` after `after`; when there are none yet, waits up
    /// to `wait` for the next ones.
    pub async fn follow(
        &self,
        app: AppId,
        after: u64,
        wait: Duration,
    ) -> HostrixResult<Vec<LogLine>> {
        let mut live = self.with_app(app, |log| log.live.subscribe())?;
        let query = Query {
            after: Some(after),
            limit: Some(MAX_LINES),
            ..Query::default()
        };
        let found = self.search(app, &query)?;
        if !found.is_empty() {
            return Ok(found);
        }
        let first = tokio::time::timeout(wait, async {
            loop {
                match live.recv().await {
                    Ok(line) if line.seq > after => return Some(line),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        })
        .await;
        match first {
            Ok(Some(_)) => {
                // What came with it, too.
                tokio::time::sleep(Duration::from_millis(20)).await;
                self.search(app, &query)
            }
            _ => Ok(Vec::new()),
        }
    }

    /// The number of the last line of `app`; 0 without any.
    pub fn last(&self, app: AppId) -> HostrixResult<u64> {
        self.with_app(app, |log| log.seq)
    }

    /// Forgets the logs of `app` (it is deleted).
    pub fn remove_app(&self, app: AppId) -> HostrixResult<()> {
        self.apps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&app);
        let folder = self.folder(app);
        if folder.exists() {
            std::fs::remove_dir_all(folder)?;
        }
        Ok(())
    }
}

/// The most a file an instance writes to holds: what was read of it is in the
/// logs of its application, that have limits of their own.
const LARGEST: u64 = 32 * 1024 * 1024;
/// The most read of a file at a time.
const AT_ONCE: u64 = 4 * 1024 * 1024;

/// Follows the files the instances write their output to, and keeps their
/// lines in the logs of their applications.
pub struct Collector {
    dir: PathBuf,
    instances: Instances,
    store: LogStore,
    /// How far each file was read, and the line not finished yet.
    read: Mutex<HashMap<InstanceId, (u64, Lines)>>,
    /// The same, for the next run of HOSTRIX: an instance may outlive this one.
    kept: PathBuf,
    /// Read this far, a file starts again from nothing.
    largest: u64,
    forget_after: Duration,
}

impl std::fmt::Debug for Collector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Collector")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl Collector {
    /// Follows the `<instance>.log` files of `dir`, the instances known to
    /// `instances`, into `store`.
    pub fn new(dir: impl Into<PathBuf>, instances: Instances, store: LogStore) -> Self {
        let dir = dir.into();
        // One file for each folder followed.
        let of: String = (dir.to_string_lossy().chars())
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let kept = store.dir.join(format!("read{of}.json"));
        let before: HashMap<InstanceId, u64> = std::fs::read(&kept)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let read = (before.into_iter())
            .filter(|(id, _)| dir.join(format!("{id}.log")).is_file())
            .map(|(id, at)| (id, (at, Lines::default())))
            .collect();
        Collector {
            dir,
            instances,
            store,
            read: Mutex::new(read),
            kept,
            forget_after: Duration::from_secs(3600),
            largest: LARGEST,
        }
    }

    /// The same, a file starting again from nothing past `bytes`.
    pub fn emptying_after(mut self, bytes: u64) -> Self {
        self.largest = bytes;
        self
    }

    /// The same, removing the file of an instance gone once read and
    /// untouched for `after`.
    pub fn forgetting_after(mut self, after: Duration) -> Self {
        self.forget_after = after;
        self
    }

    /// Reads what was written since the last time; answers how many lines.
    pub fn collect(&self) -> HostrixResult<usize> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Ok(0);
        };
        let mut total = 0;
        // A file that cannot be read keeps none of the others from being read.
        let mut unread = None;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(instance) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|_| path.extension().is_some_and(|e| e == "log"))
                .and_then(|s| s.parse::<InstanceId>().ok())
            else {
                continue;
            };
            match self.instances.get(instance) {
                Ok(known) => match self.read_file(known.app, instance, &path) {
                    Ok(lines) => total += lines,
                    Err(error) => unread = Some(error),
                },
                Err(_) => self.maybe_forget(instance, &path),
            }
        }
        if total > 0 {
            self.keep()?;
        }
        match unread {
            Some(error) => Err(error),
            None => Ok(total),
        }
    }

    /// Writes how far each file was read: up to its last whole line.
    fn keep(&self) -> HostrixResult<()> {
        let read: HashMap<InstanceId, u64> = {
            let read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
            read.iter()
                .map(|(id, (at, partial))| (*id, at.saturating_sub(partial.held() as u64)))
                .collect()
        };
        let bytes = serde_json::to_vec(&read).map_err(|e| HostrixError::other(e.to_string()))?;
        if let Some(dir) = self.kept.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let partial = self.kept.with_extension("partial");
        std::fs::write(&partial, bytes)?;
        std::fs::rename(partial, &self.kept)?;
        Ok(())
    }

    fn read_file(&self, app: AppId, instance: InstanceId, path: &Path) -> HostrixResult<usize> {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        let (offset, partial) = read.entry(instance).or_default();
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        if len < *offset {
            // Truncated: from the start again.
            *offset = 0;
            *partial = Lines::default();
        }
        let mut lines = Vec::new();
        // An instance that writes faster than it is read does not fill the
        // disk: what is too far behind is not kept.
        let behind = (len - *offset).saturating_sub(self.largest);
        if behind > 0 {
            *offset += behind;
            *partial = Lines::default();
            lines.push(format!(
                "[hostrix] {behind} bytes written too fast are not kept"
            ));
        }
        file.seek(SeekFrom::Start(*offset))?;
        let mut bytes = Vec::new();
        while *offset < len {
            bytes.clear();
            let mut part = Read::by_ref(&mut file).take(AT_ONCE.min(len - *offset));
            let got = part.read_to_end(&mut bytes)?;
            if got == 0 {
                break;
            }
            *offset += got as u64;
            partial.take(&bytes, |line| lines.push(line.to_owned()));
        }
        if *offset >= self.largest {
            // Whoever writes it does so at its end, wherever it is.
            match std::fs::OpenOptions::new().write(true).open(path) {
                Ok(file) => {
                    file.set_len(0)?;
                    *offset = 0;
                }
                Err(error) => tracing::debug!(%instance, %error, "its file is not emptied"),
            }
        }
        drop(read);
        if !lines.is_empty() {
            self.store.append(app, Some(instance), &lines)?;
        }
        Ok(lines.len())
    }

    /// The file of an instance no longer known goes once old enough.
    fn maybe_forget(&self, instance: InstanceId, path: &Path) {
        let old = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= self.forget_after);
        if old {
            let _ = std::fs::remove_file(path);
            self.read
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&instance);
        }
    }

    /// Collects every `every` until `stop` turns true.
    pub async fn run(self, every: Duration, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            if let Err(error) = self.collect() {
                tracing::warn!(%error, "logs not collected");
            }
        }
    }
}

#[cfg(test)]
mod tests;
