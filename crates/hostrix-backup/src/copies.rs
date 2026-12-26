//! The copies of what is too large for a backup of the server: the disks of
//! the machines, the disks apart, the buckets.
//!
//! - **Only what changed is sent.** What is copied is cut in pieces of
//!   4 MiB, each under a name only the key of the backups gives: one that is
//!   there already is not sent again. A copy is an index, which says of
//!   which pieces each file is made: each one is whole, whatever becomes of
//!   those before it.
//! - **Nothing is in clear there**: the pieces and the indexes are sealed as
//!   the backups are ([`crypt`]).
//! - **Another server will do**: a destination is a folder or a bucket, that
//!   of another HOSTRIX too. What is lost with a server is what was written
//!   since the last round.
//! - **Proved, and mended**: every copy is read again from time to time. A
//!   piece that is not right is sent again, and said.
//! - **Put back whole or not at all**: the files are made aside, each piece
//!   checked, before anything is replaced.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, SubsecRound as _, Utc};
use hostrix_contracts::cloud::{CopyFile, CopySource, Resource, ResourceId, ResourceKind};
use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::*;
use hostrix_contracts::usage::{Keeps, Kept};
use hostrix_core::clock::Clock;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

use crate::apps::Destination;
use crate::crypt::{self, BackupKey};
use crate::retention::Retention;

/// What is sent at once.
const PIECE: usize = 4 << 20;
/// Between two looks at what is to be done.
const ROUND: Duration = Duration::from_secs(30);
/// Between two times what is no longer kept goes away.
const SWEEP: chrono::Duration = chrono::Duration::hours(24);
const STAMP: &str = "%Y%m%dT%H%M%SZ";

/// When things are copied, and for how long.
#[derive(Debug, Clone, Copy)]
pub struct CopyPlan {
    /// Between two copies of a bucket.
    pub buckets_every: Duration,
    /// Between two copies of a disk.
    pub disks_every: Duration,
    /// What is kept of the copies of each.
    pub keep: Retention,
    /// For how many days those of what was removed are kept.
    pub keep_removed_days: u32,
    /// Between two times a copy is read again; none: never.
    pub check_every: Option<Duration>,
}

/// A copy there is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyAt {
    /// Of when.
    pub at: DateTime<Utc>,
    /// The destinations that have it.
    pub places: Vec<String>,
}

/// What is known of the copies of something.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopiesOf {
    /// What it is.
    pub id: ResourceId,
    /// Its name.
    pub name: String,
    /// The organisation it belongs to.
    pub organization: Option<OrganizationId>,
    /// Its copies, the newest first.
    pub copies: Vec<CopyAt>,
    /// The bytes it had at the last one.
    pub bytes: u64,
    /// When it was last as its newest copy says.
    pub same_at: Option<DateTime<Utc>>,
    /// Why the last copy failed, or did not reach every destination.
    pub error: Option<String>,
    /// When its newest copy was last read again, whole.
    pub proved_at: Option<DateTime<Utc>>,
    /// What was found wrong then.
    pub proof_error: Option<String>,
    /// When one was last put back.
    pub restored_at: Option<DateTime<Utc>>,
    /// Why the last one asked for was not.
    pub restore_error: Option<String>,
    /// What is being done with it.
    #[serde(skip)]
    pub doing: Option<Doing>,
    #[serde(default)]
    tried_at: Option<DateTime<Utc>>,
}

impl CopiesOf {
    fn of(id: ResourceId, name: &str, organization: Option<OrganizationId>) -> Self {
        Self {
            id,
            name: name.to_owned(),
            organization,
            copies: Vec::new(),
            bytes: 0,
            same_at: None,
            error: None,
            proved_at: None,
            proof_error: None,
            restored_at: None,
            restore_error: None,
            doing: None,
            tried_at: None,
        }
    }
}

/// What is being done with a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Doing {
    /// It waits for its turn.
    Waiting,
    /// It is copied.
    Copying,
    /// It is read again.
    Checking,
    /// It is put back.
    Restoring,
}

/// A copy to put back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restore {
    /// Of what.
    pub of: ResourceId,
    /// Which one; none: the newest.
    pub at: Option<DateTime<Utc>>,
    /// Into this disk rather than where it comes from.
    pub into: Option<ResourceId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Copy(ResourceId),
    Restore(Restore),
}

/// The first line of an index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Head {
    version: u32,
    of: ResourceId,
    name: String,
    organization: Option<OrganizationId>,
}

/// Each of the other ones. A piece without a name is made of zeros.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    file: String,
    size: u64,
    pieces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Index {
    head: Head,
    files: BTreeMap<String, Held>,
}

impl Index {
    fn bytes(&self) -> u64 {
        self.files.values().map(|file| file.size).sum()
    }

    fn pieces(&self) -> impl Iterator<Item = &String> {
        let all = self.files.values().flat_map(|file| &file.pieces);
        all.filter(|name| !name.is_empty())
    }

    fn write(&self) -> HostrixResult<Vec<u8>> {
        let said = |e: serde_json::Error| HostrixError::other(e.to_string());
        let mut text = serde_json::to_vec(&self.head).map_err(said)?;
        for file in self.files.values() {
            text.push(b'\n');
            serde_json::to_writer(&mut text, file).map_err(said)?;
        }
        Ok(text)
    }

    fn read(text: &[u8]) -> HostrixResult<Self> {
        let said = |e: serde_json::Error| HostrixError::other(format!("the index of a copy: {e}"));
        let mut lines = text.split(|b| *b == b'\n');
        let head: Head = serde_json::from_slice(lines.next().unwrap_or_default()).map_err(said)?;
        if head.version != 1 {
            return Err(HostrixError::Unavailable(format!(
                "a copy of version {}: a newer HOSTRIX made it",
                head.version
            )));
        }
        let mut files = BTreeMap::new();
        for line in lines {
            let file: Held = serde_json::from_slice(line).map_err(said)?;
            files.insert(file.file.clone(), file);
        }
        Ok(Self { head, files })
    }
}

/// What a destination has, looked at once then kept up.
#[derive(Debug, Default)]
struct There {
    pieces: HashSet<String>,
    dates: BTreeMap<ResourceId, BTreeSet<DateTime<Utc>>>,
}

/// The copies of an installation. A clone is the same one.
#[derive(Clone)]
pub struct Copies(Arc<Inner>);

struct Inner {
    sources: Vec<Arc<dyn CopySource>>,
    places: Vec<Destination>,
    key: BackupKey,
    folder: PathBuf,
    plan: CopyPlan,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    known: Mutex<BTreeMap<ResourceId, CopiesOf>>,
    jobs: Mutex<VecDeque<Job>>,
    asked: Notify,
    /// One thing at a time; what each destination has, when it is known.
    there: tokio::sync::Mutex<Work>,
}

#[derive(Default)]
struct Work {
    there: Vec<Option<There>>,
    /// The newest index of each, as it was written.
    newest: HashMap<ResourceId, (DateTime<Utc>, Arc<Index>)>,
    swept_at: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for Copies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let places: Vec<&String> = self.0.places.iter().map(|p| &p.name).collect();
        f.debug_struct("Copies").field("to", &places).finish()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> HostrixResult<T> + Send + 'static,
) -> HostrixResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| HostrixError::other(e.to_string()))?
}

/// Reads up to a piece of `file`; less only at its end.
fn next(file: &mut std::fs::File) -> HostrixResult<Vec<u8>> {
    let mut bytes = Vec::with_capacity(PIECE);
    file.take(PIECE as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// An empty folder.
fn empty(folder: &Path) -> HostrixResult<()> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(std::fs::create_dir_all(folder)?)
}

fn all_failed(failed: &BTreeMap<usize, String>, places: &[Destination]) -> HostrixResult<()> {
    match failed.len() == places.len() {
        true => Err(HostrixError::Unavailable(told(failed, places))),
        false => Ok(()),
    }
}

fn told(failed: &BTreeMap<usize, String>, places: &[Destination]) -> String {
    let all = failed.iter();
    let all = all.map(|(at, why)| format!("{}: {why}", places[*at].name));
    all.collect::<Vec<_>>().join("; ")
}

#[async_trait::async_trait]
impl Keeps for Copies {
    /// Each for what it had at its last copy, once by destination: those
    /// before it share what did not change.
    async fn kept(&self) -> Vec<Kept> {
        let known = lock(&self.0.known);
        let copied = known.values().filter_map(|copied| {
            let places = copied.copies.first()?.places.len() as u64;
            Some(Kept {
                of: copied.id.to_string(),
                name: copied.name.clone(),
                organization: copied.organization,
                bytes: Some(copied.bytes.saturating_mul(places)),
            })
        });
        copied.collect()
    }
}

impl Copies {
    /// The copies of what `sources` keep, sent to `places` under `key`;
    /// `folder` is where they are prepared and what is known of them kept.
    pub fn open(
        sources: Vec<Arc<dyn CopySource>>,
        places: Vec<Destination>,
        key: BackupKey,
        folder: impl Into<PathBuf>,
        plan: CopyPlan,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> HostrixResult<Self> {
        let folder = folder.into();
        std::fs::create_dir_all(&folder)?;
        let known = match std::fs::read(folder.join("known.json")) {
            // Only what is said of them: it is made again.
            Ok(text) => serde_json::from_slice::<Vec<CopiesOf>>(&text).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let mut there = Vec::new();
        there.resize_with(places.len(), || None);
        Ok(Self(Arc::new(Inner {
            sources,
            places,
            key,
            folder,
            plan,
            events,
            clock,
            known: Mutex::new(known.into_iter().map(|c| (c.id, c)).collect()),
            jobs: Mutex::default(),
            asked: Notify::new(),
            there: tokio::sync::Mutex::new(Work {
                there,
                ..Work::default()
            }),
        })))
    }

    /// The names of the destinations.
    pub fn places(&self) -> Vec<String> {
        self.0.places.iter().map(|p| p.name.clone()).collect()
    }

    /// What is known of the copies of an organisation, by name.
    pub fn list(&self, organization: OrganizationId) -> Vec<CopiesOf> {
        let known = lock(&self.0.known);
        let its = known.values().cloned();
        let mut its: Vec<CopiesOf> = its
            .filter(|copied| copied.organization == Some(organization))
            .collect();
        its.sort_by(|a, b| (&a.name, a.id.to_string()).cmp(&(&b.name, b.id.to_string())));
        its
    }

    /// What is known of the copies of one thing.
    pub fn one(&self, id: ResourceId) -> HostrixResult<CopiesOf> {
        let known = lock(&self.0.known);
        let found = known.get(&id).cloned();
        found.ok_or_else(|| HostrixError::not_found("copy", id))
    }

    /// Asks for a copy now.
    pub fn ask(&self, of: ResourceId) -> HostrixResult<()> {
        self.one(of)?;
        self.queue(of, Job::Copy(of));
        Ok(())
    }

    /// Asks for one to be put back.
    pub fn ask_restore(&self, restore: Restore) -> HostrixResult<()> {
        let copied = self.one(restore.of)?;
        let there = match restore.at {
            Some(at) => copied.copies.iter().any(|copy| copy.at == at),
            None => !copied.copies.is_empty(),
        };
        if !there {
            return Err(HostrixError::not_found("copy", &copied.name));
        }
        if let Some(into) = restore.into
            && !matches!(
                (restore.of.kind(), into.kind()),
                (
                    ResourceKind::Instance | ResourceKind::Volume,
                    ResourceKind::Volume
                ) | (ResourceKind::Database, ResourceKind::Database)
            )
        {
            return Err(HostrixError::invalid(
                "what a disk held goes into another one, a disk apart; a database, into another one",
            ));
        }
        self.queue(restore.of, Job::Restore(restore));
        Ok(())
    }

    fn queue(&self, of: ResourceId, job: Job) {
        let mut jobs = lock(&self.0.jobs);
        if !jobs.contains(&job) {
            jobs.push_back(job);
        }
        drop(jobs);
        self.know(of, |copied| {
            copied.doing.get_or_insert(Doing::Waiting);
        });
        self.0.asked.notify_one();
    }

    fn know(&self, id: ResourceId, change: impl FnOnce(&mut CopiesOf)) {
        let mut known = lock(&self.0.known);
        if let Some(copied) = known.get_mut(&id) {
            change(copied);
        }
        let all: Vec<&CopiesOf> = known.values().collect();
        let kept = serde_json::to_vec(&all).map_err(|e| e.to_string());
        let kept = kept.and_then(|text| {
            let partial = self.0.folder.join("known.partial");
            let written = std::fs::write(&partial, text);
            let written =
                written.and_then(|()| std::fs::rename(partial, self.0.folder.join("known.json")));
            written.map_err(|e| e.to_string())
        });
        if let Err(error) = kept {
            tracing::warn!(error, "what is known of the copies is not kept");
        }
    }

    fn source(&self, kind: ResourceKind) -> HostrixResult<&Arc<dyn CopySource>> {
        let mut all = self.0.sources.iter();
        all.find(|source| source.kinds().contains(&kind))
            .ok_or_else(|| HostrixError::Unavailable("this server keeps none any more".into()))
    }

    fn alert(&self, severity: Severity, message: String) {
        self.0.events.publish(Event::new(
            self.0.clock.as_ref(),
            None,
            EventKind::Alert { severity, message },
        ));
    }

    /// Copies, proves and puts back, until `stop` turns true.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        loop {
            // What is not finished is done again: a stop does not wait.
            tokio::select! {
                () = self.round() => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            tokio::select! {
                () = tokio::time::sleep(ROUND) => {}
                () = self.0.asked.notified() => {}
                _ = stop.wait_for(|s| *s) => return,
            }
        }
    }

    /// Does what is asked for, then what is due.
    pub async fn round(&self) {
        let mut work = self.0.there.lock().await;
        self.look(&mut work).await;
        self.asked(&mut work).await;
        for source in &self.0.sources {
            let all = match source.to_copy().await {
                Ok(all) => all,
                Err(error) => {
                    tracing::warn!(%error, "what is to be copied is not known for now");
                    continue;
                }
            };
            for resource in all {
                let of = CopiesOf::of(resource.id, &resource.name, resource.organization);
                let tried = {
                    let mut known = lock(&self.0.known);
                    let copied = known.entry(resource.id).or_insert(of);
                    copied.name.clone_from(&resource.name);
                    copied.organization = resource.organization;
                    copied.tried_at
                };
                if self.is_due(tried, Some(self.every(resource.id.kind()))) {
                    self.copy(&mut work, source.as_ref(), &resource).await;
                    // Someone may wait for theirs meanwhile.
                    self.asked(&mut work).await;
                }
            }
        }
        let due: Vec<ResourceId> = {
            let known = lock(&self.0.known);
            let due = |copied: &&CopiesOf| {
                !copied.copies.is_empty() && self.is_due(copied.proved_at, self.0.plan.check_every)
            };
            known.values().filter(due).map(|copied| copied.id).collect()
        };
        for id in due {
            self.prove(&mut work, id).await;
            self.asked(&mut work).await;
        }
        if self.is_due(work.swept_at, Some(SWEEP.to_std().unwrap_or_default())) {
            self.sweep(&mut work).await;
            work.swept_at = Some(self.0.clock.now());
        }
    }

    async fn asked(&self, work: &mut Work) {
        loop {
            let job = lock(&self.0.jobs).pop_front();
            let Some(job) = job else { return };
            match job {
                Job::Copy(of) => {
                    let found = match self.source(of.kind()) {
                        Ok(source) => source.one(of).await.map(|resource| (source, resource)),
                        Err(error) => Err(error),
                    };
                    match found {
                        Ok((source, resource)) => {
                            self.copy(work, source.as_ref(), &resource).await;
                        }
                        Err(error) => self.know(of, |copied| {
                            copied.doing = None;
                            copied.error = Some(error.to_string());
                        }),
                    }
                }
                Job::Restore(restore) => self.restore(work, restore).await,
            }
        }
    }

    fn every(&self, kind: ResourceKind) -> Duration {
        match kind {
            ResourceKind::Bucket | ResourceKind::Database => self.0.plan.buckets_every,
            _ => self.0.plan.disks_every,
        }
    }

    fn is_due(&self, last: Option<DateTime<Utc>>, every: Option<Duration>) -> bool {
        let Some(every) = every else { return false };
        let since = |last: DateTime<Utc>| (self.0.clock.now() - last).to_std().unwrap_or_default();
        last.is_none_or(|last| since(last) >= every)
    }

    // ----- the names ------------------------------------------------------

    fn piece(&self, name: &str) -> String {
        format!("piece-{}-{name}.hxp", self.0.key.id())
    }

    fn index(&self, of: ResourceId, at: DateTime<Utc>) -> String {
        format!("index-{}-{of}-{}.hxi", self.0.key.id(), at.format(STAMP))
    }

    fn index_said(&self, name: &str) -> Option<(ResourceId, DateTime<Utc>)> {
        let own = format!("index-{}-", self.0.key.id());
        let (of, at) = name
            .strip_prefix(&own)?
            .strip_suffix(".hxi")?
            .rsplit_once('-')?;
        let at = chrono::NaiveDateTime::parse_from_str(at, STAMP).ok()?;
        Some((of.parse().ok()?, at.and_utc()))
    }

    // ----- the destinations -----------------------------------------------

    /// Asks the destinations that did not answer yet what they have.
    async fn look(&self, work: &mut Work) {
        for (at, place) in self.0.places.iter().enumerate() {
            if work.there[at].is_some() {
                continue;
            }
            match self.there(place).await {
                Ok(there) => work.there[at] = Some(there),
                Err(error) => {
                    tracing::warn!(to = %place.name, %error, "a destination of the copies does not answer");
                    continue;
                }
            }
            // Those of before, on a server that is new.
            let ids: Vec<ResourceId> = {
                let known = lock(&self.0.known);
                let there = work.there[at].iter().flat_map(|t| t.dates.keys());
                there
                    .filter(|id| !known.contains_key(id))
                    .copied()
                    .collect()
            };
            for id in ids {
                match self.last(work, id).await {
                    Ok(Some((_, index))) => {
                        let mut copied =
                            CopiesOf::of(id, &index.head.name, index.head.organization);
                        copied.bytes = index.bytes();
                        lock(&self.0.known).entry(id).or_insert(copied);
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%id, %error, "a copy does not read"),
                }
            }
        }
        self.tell(work);
    }

    /// Writes what copies there are.
    fn tell(&self, work: &Work) {
        let ids: Vec<ResourceId> = lock(&self.0.known).keys().copied().collect();
        // One that does not answer may have them still.
        if work.there.iter().all(Option::is_none) {
            return;
        }
        for id in ids {
            let mut dates: BTreeMap<DateTime<Utc>, Vec<String>> = BTreeMap::new();
            for (at, place) in self.0.places.iter().enumerate() {
                let there = work.there[at]
                    .iter()
                    .filter_map(|there| there.dates.get(&id));
                for date in there.flatten() {
                    dates.entry(*date).or_default().push(place.name.clone());
                }
            }
            let copies = dates.into_iter().rev();
            let copies = copies.map(|(at, places)| CopyAt { at, places }).collect();
            self.know(id, |copied| copied.copies = copies);
        }
    }

    async fn there(&self, place: &Destination) -> HostrixResult<There> {
        let mut there = There::default();
        let own = format!("piece-{}-", self.0.key.id());
        for stored in place.target.list_of(&own).await? {
            let name = stored.name.strip_prefix(&own);
            if let Some(name) = name.and_then(|name| name.strip_suffix(".hxp")) {
                there.pieces.insert(name.to_owned());
            }
        }
        let own = format!("index-{}-", self.0.key.id());
        for stored in place.target.list_of(&own).await? {
            if let Some((of, at)) = self.index_said(&stored.name) {
                there.dates.entry(of).or_default().insert(at);
            }
        }
        Ok(there)
    }

    /// Seals `bytes` as `name`, and sends them to the place `to`.
    async fn send(&self, to: &Destination, name: &str, bytes: Arc<Vec<u8>>) -> HostrixResult<()> {
        let file = self.0.folder.join("sent.partial");
        let (key, called, sealed) = (self.0.key.clone(), name.to_owned(), file.clone());
        blocking(move || crypt::seal(&key, &called, bytes.as_slice(), &sealed)).await?;
        to.target.put(name, &file).await
    }

    async fn fetch(&self, from: &Destination, name: &str) -> HostrixResult<Vec<u8>> {
        let file = self.0.folder.join("fetched.partial");
        from.target.get(name, &file).await?;
        let (key, called) = (self.0.key.clone(), name.to_owned());
        blocking(move || {
            let mut bytes = Vec::new();
            crypt::open(&key, &called, &file, &mut bytes)?;
            Ok(bytes)
        })
        .await
    }

    /// A piece, checked to be what its name says.
    async fn fetch_piece(&self, from: &Destination, name: &str) -> HostrixResult<Vec<u8>> {
        let bytes = self.fetch(from, &self.piece(name)).await?;
        let key = self.0.key.clone();
        let said = name.to_owned();
        blocking(move || match key.name_of(&bytes)? == said {
            true => Ok(bytes),
            false => Err(HostrixError::Conflict(format!(
                "the piece {said} is not right"
            ))),
        })
        .await
    }

    /// The same, from any that has it.
    async fn any_piece(&self, name: &str) -> HostrixResult<Vec<u8>> {
        let mut last = HostrixError::not_found("piece", name);
        for place in &self.0.places {
            match self.fetch_piece(place, name).await {
                Ok(bytes) => return Ok(bytes),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// The index of the copy of `at`, from any destination that has it.
    async fn read(
        &self,
        work: &Work,
        of: ResourceId,
        at: DateTime<Utc>,
    ) -> HostrixResult<Arc<Index>> {
        if let Some((newest, index)) = work.newest.get(&of)
            && *newest == at
        {
            return Ok(Arc::clone(index));
        }
        let mut last = HostrixError::not_found("copy", of);
        for (place, there) in self.0.places.iter().zip(&work.there) {
            let has = |there: &There| there.dates.get(&of).is_some_and(|all| all.contains(&at));
            if !there.as_ref().is_some_and(has) {
                continue;
            }
            match self.fetch(place, &self.index(of, at)).await {
                Ok(text) => return Index::read(&text).map(Arc::new),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// The newest copy of something.
    async fn last(
        &self,
        work: &mut Work,
        of: ResourceId,
    ) -> HostrixResult<Option<(DateTime<Utc>, Arc<Index>)>> {
        let there = work.there.iter().flatten();
        let newest = there
            .filter_map(|t| t.dates.get(&of)?.last().copied())
            .max();
        let Some(at) = newest else { return Ok(None) };
        let index = self.read(work, of, at).await?;
        work.newest.insert(of, (at, Arc::clone(&index)));
        Ok(Some((at, index)))
    }

    // ----- copying --------------------------------------------------------

    async fn copy(&self, work: &mut Work, source: &dyn CopySource, of: &Resource) {
        self.know(of.id, |copied| copied.doing = Some(Doing::Copying));
        let folder = self.0.folder.join("copy");
        let done = match empty(&folder) {
            Ok(()) => self.copied(work, source, of, &folder).await,
            Err(error) => Err(error),
        };
        if let Err(error) = empty(&folder) {
            tracing::warn!(%error, "what a copy was made from is still there");
        }
        let now = self.0.clock.now();
        self.tell(work);
        let mut new = None;
        self.know(of.id, |copied| {
            copied.doing = None;
            copied.tried_at = Some(now);
            let error = match done {
                Ok((bytes, failed)) => {
                    copied.bytes = bytes;
                    copied.same_at = Some(now);
                    if failed.is_none() && copied.proof_error.is_some() {
                        // Made again: it is read again.
                        copied.proved_at = None;
                    }
                    failed
                }
                Err(error) => Some(error.to_string()),
            };
            if copied.error.is_none() {
                new.clone_from(&error);
            }
            copied.error = error;
        });
        if let Some(error) = new {
            tracing::error!(name = %of.name, error, "not copied as it should be");
            let name = &of.name;
            self.alert(
                Severity::Critical,
                format!("the copy of `{name}` failed: {error}"),
            );
        }
    }

    /// Its bytes, and what the destinations that failed said.
    async fn copied(
        &self,
        work: &mut Work,
        source: &dyn CopySource,
        of: &Resource,
        folder: &Path,
    ) -> HostrixResult<(u64, Option<String>)> {
        // The one before: not known, all is read again.
        let before = match self.last(work, of.id).await {
            Ok(before) => before,
            Err(error) => {
                tracing::warn!(name = %of.name, %error, "the last copy does not read: all is read again");
                None
            }
        };
        let mut failed = BTreeMap::new();
        for (at, there) in work.there.iter().enumerate() {
            if there.is_none() {
                failed.insert(at, "it does not answer".to_owned());
            }
        }
        all_failed(&failed, &self.0.places)?;
        let mut files = BTreeMap::new();
        for file in source.take(of, folder).await? {
            let known = before.as_ref().filter(|_| file.fixed);
            let known = known.and_then(|(_, index)| index.files.get(&file.name));
            let there = |held: &&Held| {
                let all = work.there.iter().enumerate();
                let all = all.filter(|(at, _)| !failed.contains_key(at));
                all.filter_map(|(_, there)| there.as_ref()).all(|there| {
                    let mut named = held.pieces.iter().filter(|name| !name.is_empty());
                    named.all(|name| there.pieces.contains(name))
                })
            };
            let held = match known.filter(there) {
                Some(held) => held.clone(),
                None => match self.sent(work, &mut failed, &file).await? {
                    Some(held) => held,
                    None => continue,
                },
            };
            files.insert(file.name, held);
        }
        let index = Index {
            head: Head {
                version: 1,
                of: of.id,
                name: of.name.clone(),
                organization: of.organization,
            },
            files,
        };
        // The same as before is not a copy more, but where it is missing.
        let (at, index) = match before {
            Some((at, before)) if before.files == index.files => (at, before),
            before => {
                // A date is that of one copy.
                let next = before.map(|(at, _)| at + chrono::Duration::seconds(1));
                let now = self.0.clock.now().trunc_subsecs(0);
                (next.map_or(now, |next| now.max(next)), Arc::new(index))
            }
        };
        let text = Arc::new(index.write()?);
        for (n, place) in self.0.places.iter().enumerate() {
            let Some(there) = &mut work.there[n] else {
                continue;
            };
            let dates = there.dates.entry(of.id).or_default();
            if failed.contains_key(&n) || (dates.contains(&at) && dates.last() == Some(&at)) {
                continue;
            }
            // Last: what it speaks of is there.
            match self
                .send(place, &self.index(of.id, at), Arc::clone(&text))
                .await
            {
                Ok(()) => {
                    dates.insert(at);
                }
                Err(error) => {
                    failed.insert(n, error.to_string());
                }
            }
        }
        all_failed(&failed, &self.0.places)?;
        let bytes = index.bytes();
        work.newest.insert(of.id, (at, index));
        let said = (!failed.is_empty()).then(|| told(&failed, &self.0.places));
        Ok((bytes, said))
    }

    /// Sends what is not there yet of a file. None: it is gone, with what it
    /// was of.
    async fn sent(
        &self,
        work: &mut Work,
        failed: &mut BTreeMap<usize, String>,
        from: &CopyFile,
    ) -> HostrixResult<Option<Held>> {
        let mut file = match std::fs::File::open(&from.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && from.fixed => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut held = Held {
            file: from.name.clone(),
            size: 0,
            pieces: Vec::new(),
        };
        loop {
            let key = self.0.key.clone();
            let (again, bytes, name) = blocking(move || {
                let bytes = next(&mut file)?;
                let name = match bytes.iter().all(|b| *b == 0) {
                    true => String::new(),
                    false => key.name_of(&bytes)?,
                };
                Ok((file, bytes, name))
            })
            .await?;
            file = again;
            if bytes.is_empty() {
                return Ok(Some(held));
            }
            held.size += bytes.len() as u64;
            let bytes = Arc::new(bytes);
            for (at, place) in self.0.places.iter().enumerate() {
                let Some(there) = &mut work.there[at] else {
                    continue;
                };
                if name.is_empty() || failed.contains_key(&at) || there.pieces.contains(&name) {
                    continue;
                }
                match self
                    .send(place, &self.piece(&name), Arc::clone(&bytes))
                    .await
                {
                    Ok(()) => {
                        there.pieces.insert(name.clone());
                    }
                    Err(error) => {
                        failed.insert(at, error.to_string());
                        all_failed(failed, &self.0.places)?;
                    }
                }
            }
            held.pieces.push(name);
        }
    }

    // ----- proving --------------------------------------------------------

    /// Reads again, whole, the newest copy each destination has.
    async fn prove(&self, work: &mut Work, of: ResourceId) {
        self.know(of, |copied| copied.doing = Some(Doing::Checking));
        let mut wrong = BTreeMap::new();
        let mut again = false;
        for (n, place) in self.0.places.iter().enumerate() {
            let newest = work.there[n].as_ref();
            let newest = newest.and_then(|there| there.dates.get(&of)?.last().copied());
            let Some(at) = newest else { continue };
            // From that destination: another one may have it right.
            let index = self.fetch(place, &self.index(of, at)).await;
            let index = match index.and_then(|text| Index::read(&text)) {
                Ok(index) => index,
                Err(error) => {
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Conflict) {
                        self.let_go(work, n, of, at).await;
                        again = true;
                    }
                    wrong.insert(n, format!("its index: {error}"));
                    continue;
                }
            };
            let mut bad = Vec::new();
            for name in index.pieces().collect::<BTreeSet<_>>() {
                if let Err(error) = self.fetch_piece(place, name).await {
                    // Nothing answers: that says nothing of the copy.
                    let gone = error.kind() == ErrorKind::NotFound;
                    if gone || error.kind() == ErrorKind::Conflict {
                        bad.push(name.clone());
                        let _ = place.target.delete(&self.piece(name)).await;
                    }
                    let said = wrong.entry(n).or_insert_with(String::new);
                    *said = error.to_string();
                    if !gone && error.kind() != ErrorKind::Conflict {
                        break;
                    }
                }
            }
            again |= !bad.is_empty();
            if let Some(there) = &mut work.there[n] {
                for name in &bad {
                    there.pieces.remove(name);
                }
            }
        }
        self.tell(work);
        let now = self.0.clock.now();
        let error = (!wrong.is_empty()).then(|| told(&wrong, &self.0.places));
        let mut called = String::new();
        self.know(of, |copied| {
            copied.doing = None;
            copied.proved_at = Some(now);
            copied.proof_error.clone_from(&error);
            called.clone_from(&copied.name);
            if again {
                // What is missing is sent again, at once.
                copied.tried_at = None;
            }
        });
        if let Some(error) = error {
            tracing::error!(name = called, error, "a copy could not be proved");
            self.alert(
                Severity::Critical,
                format!("a copy of `{called}` could not be proved: {error}"),
            );
        }
    }

    async fn let_go(&self, work: &mut Work, n: usize, of: ResourceId, at: DateTime<Utc>) {
        let gone = self.0.places[n].target.delete(&self.index(of, at)).await;
        if let (Ok(()), Some(there)) = (gone, &mut work.there[n])
            && let Some(dates) = there.dates.get_mut(&of)
        {
            dates.remove(&at);
            if dates.is_empty() {
                there.dates.remove(&of);
            }
        }
    }

    // ----- putting back ---------------------------------------------------

    async fn restore(&self, work: &mut Work, restore: Restore) {
        self.know(restore.of, |copied| copied.doing = Some(Doing::Restoring));
        let folder = self.0.folder.join("restore");
        let done = match empty(&folder) {
            Ok(()) => self.restored(work, restore, &folder).await,
            Err(error) => Err(error),
        };
        if let Err(error) = empty(&folder) {
            tracing::warn!(%error, "what was put back is still there too");
        }
        let now = self.0.clock.now();
        self.know(restore.of, |copied| {
            copied.doing = None;
            match &done {
                Ok(()) => {
                    copied.restored_at = Some(now);
                    copied.restore_error = None;
                }
                Err(error) => copied.restore_error = Some(error.to_string()),
            }
        });
        match done {
            Ok(()) => tracing::info!(of = %restore.of, "a copy was put back"),
            Err(error) => tracing::error!(of = %restore.of, %error, "a copy was not put back"),
        }
    }

    async fn restored(
        &self,
        work: &mut Work,
        restore: Restore,
        folder: &Path,
    ) -> HostrixResult<()> {
        let index = match restore.at {
            Some(at) => self.read(work, restore.of, at).await?,
            None => {
                let last = self.last(work, restore.of).await?;
                last.ok_or_else(|| HostrixError::not_found("copy", restore.of))?
                    .1
            }
        };
        let to = restore.into.unwrap_or(restore.of);
        let source = self.source(to.kind())?;
        let resource = source.one(to).await?;
        for held in index.files.values() {
            if !source.has(&resource, &held.file) {
                self.made(held, folder).await?;
            }
        }
        source.put_back(&resource, folder).await
    }

    /// Makes a file of a copy in `folder`, each piece checked.
    async fn made(&self, held: &Held, folder: &Path) -> HostrixResult<()> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if held.file.starts_with('.') || !held.file.chars().all(plain) {
            return Err(HostrixError::invalid(format!("`{}` is no file", held.file)));
        }
        let mut file = std::fs::File::create(folder.join(&held.file))?;
        // Where nothing is written, there are zeros, which take no room.
        file.set_len(held.size)?;
        for (n, name) in held.pieces.iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            let bytes = self.any_piece(name).await?;
            let from = (n * PIECE) as u64;
            if from + bytes.len() as u64 > held.size {
                return Err(HostrixError::Conflict(format!(
                    "the piece {name} is too long"
                )));
            }
            file = blocking(move || {
                file.seek(SeekFrom::Start(from))?;
                file.write_all(&bytes)?;
                Ok(file)
            })
            .await?;
        }
        blocking(move || Ok(file.sync_all()?)).await
    }

    /// Fetches these files of the newest copy of something: the folder they
    /// are in, until the next time.
    pub async fn files(&self, of: ResourceId, names: &[String]) -> HostrixResult<PathBuf> {
        let mut work = self.0.there.lock().await;
        let folder = self.0.folder.join("fetched");
        empty(&folder)?;
        let last = self.last(&mut work, of).await?;
        for name in names {
            let held = last.as_ref().and_then(|(_, index)| index.files.get(name));
            let held = held.ok_or_else(|| HostrixError::not_found("file in the copies", name))?;
            self.made(held, &folder).await?;
        }
        Ok(folder)
    }

    // ----- what goes away -------------------------------------------------

    /// Lets the copies go that are no longer to be kept, then the pieces no
    /// copy is made of any more.
    async fn sweep(&self, work: &mut Work) {
        for n in 0..self.0.places.len() {
            if let Err(error) = self.swept(work, n).await {
                let to = &self.0.places[n].name;
                tracing::warn!(to, %error, "the old copies are still there");
            }
        }
        self.tell(work);
        let gone = |copied: &CopiesOf| copied.copies.is_empty() && copied.same_at.is_some();
        let old: Vec<ResourceId> = {
            let known = lock(&self.0.known);
            let old = known.values().filter(|copied| gone(copied));
            old.map(|copied| copied.id).collect()
        };
        for id in old {
            if self.is_removed(id).await {
                lock(&self.0.known).remove(&id);
            }
        }
    }

    /// Whether it is no longer there, for sure.
    async fn is_removed(&self, id: ResourceId) -> bool {
        let Ok(source) = self.source(id.kind()) else {
            return false;
        };
        matches!(source.one(id).await, Err(HostrixError::NotFound { .. }))
    }

    async fn swept(&self, work: &mut Work, n: usize) -> HostrixResult<()> {
        let place = &self.0.places[n];
        let Some(there) = &work.there[n] else {
            return Ok(());
        };
        let kept_removed = chrono::Duration::days(self.0.plan.keep_removed_days.into());
        let now = self.0.clock.now();
        let mut old = Vec::new();
        for (id, dates) in &there.dates {
            let dates: Vec<DateTime<Utc>> = dates.iter().rev().copied().collect();
            let removed = self.is_removed(*id).await;
            for (at, kept) in dates.iter().zip(self.0.plan.keep.keeps(&dates)) {
                if !kept || (removed && now - *at > kept_removed) {
                    old.push((*id, *at));
                }
            }
        }
        for (id, at) in old {
            self.let_go(work, n, id, at).await;
        }
        // Without one of them, nothing is known to be of no use.
        let there = self.there(place).await?;
        let mut used = HashSet::new();
        for (id, dates) in &there.dates {
            for at in dates {
                let text = self.fetch(place, &self.index(*id, *at)).await?;
                used.extend(Index::read(&text)?.pieces().cloned());
            }
        }
        let mut left = there;
        let unused: Vec<String> = left.pieces.difference(&used).cloned().collect();
        for name in &unused {
            place.target.delete(&self.piece(name)).await?;
            left.pieces.remove(name);
        }
        if !unused.is_empty() {
            tracing::info!(to = %place.name, pieces = unused.len(), "pieces of old copies went away");
        }
        work.there[n] = Some(left);
        Ok(())
    }
}
