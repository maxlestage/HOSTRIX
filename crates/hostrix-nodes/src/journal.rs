//! What a node keeps on its disk, to go on without the Control Plane.
//!
//! - **Its last validated configuration**: the instances the Control Plane
//!   asked it to keep (`Keep`: started, healthy, watched), with how to start
//!   them again, until it asks to retire or forget them. Started again on
//!   a node that restarts while the Control Plane cannot be reached. Their
//!   variables hold the values of the secrets: the files are readable by
//!   the user of the node only.
//! - **Its events**, numbered and queued as they happen (an instance that
//!   crashed, restarted…), sent when it is connected, dropped only once the
//!   Control Plane acknowledged them. At most [`MAX_QUEUED`]: past that, the
//!   oldest go, and an alert says how many once the node is connected again.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use hostrix_agent_protocol::QueuedEvent;
use hostrix_contracts::events::{Event, EventSink};
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::node::HealthWatch;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::InstanceId;
use serde::{Deserialize, Serialize};

/// The most events queued.
pub const MAX_QUEUED: usize = 10_000;

/// An instance kept, and how to start it again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// What runs.
    pub spec: InstanceSpec,
    /// How its health is checked.
    pub watch: HealthWatch,
    /// Whether the node restarts it by itself when it crashes.
    #[serde(default = "by_itself")]
    pub restart: bool,
}

const fn by_itself() -> bool {
    true
}

/// The state of the queue: the events themselves are appended to
/// `events.jsonl`, one per line.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Meta {
    /// Events numbered up to this are acknowledged.
    acked_upto: u64,
    /// Events lost to a full queue, not said yet.
    lost: u64,
}

#[derive(Debug, Default)]
struct Inner {
    kept: BTreeMap<InstanceId, Kept>,
    meta: Meta,
    events: VecDeque<QueuedEvent>,
    next_seq: u64,
    /// Lines of the log no longer needed since it was last rewritten.
    stale: usize,
}

/// Past this many stale lines, the log is rewritten.
const COMPACT_AFTER: usize = 1000;

/// The highest number of a leader of the Control Plane known here.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Leader {
    fence: u64,
}

/// The journal of a node.
#[derive(Debug)]
pub struct Journal {
    dir: PathBuf,
    inner: Mutex<Inner>,
}

pub(crate) fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> HostrixResult<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| HostrixError::Config(format!("{} is damaged: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn write<T: Serialize>(path: &Path, value: &T) -> HostrixResult<()> {
    let bytes = serde_json::to_vec(value).map_err(|e| HostrixError::other(e.to_string()))?;
    let partial = path.with_extension("partial");
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&partial)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    std::fs::write(&partial, &bytes)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

impl Journal {
    /// Whether the server that welcomes with `fence` may be obeyed: not one
    /// that led before the one known here. Remembered on the disk before
    /// anything is done for it.
    pub fn obey(&self, fence: u64) -> HostrixResult<()> {
        // One at a time.
        let _inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self.dir.join("leader.json");
        let known: Leader = read(&path)?;
        if fence < known.fence {
            return Err(HostrixError::Conflict(format!(
                "this server of the Control Plane does not lead any more ({fence}, {} known here): \
                 it is not obeyed",
                known.fence
            )));
        }
        if fence > known.fence {
            write(&path, &Leader { fence })?;
        }
        Ok(())
    }

    /// The journal kept in `dir`, as it was left.
    pub fn open(dir: &Path) -> HostrixResult<Self> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let kept: Vec<Kept> = read(&dir.join("kept.json"))?;
        let mut meta: Meta = read(&dir.join("queue.json"))?;
        let mut events = VecDeque::new();
        let mut next_seq = meta.acked_upto + 1;
        let mut stale = 0;
        match std::fs::read_to_string(dir.join("events.jsonl")) {
            Ok(text) => {
                for line in text.lines() {
                    // A line cut by a crash is the last one: dropped.
                    let Ok(queued) = serde_json::from_str::<QueuedEvent>(line) else {
                        stale += 1;
                        continue;
                    };
                    next_seq = next_seq.max(queued.seq + 1);
                    if queued.seq > meta.acked_upto {
                        events.push_back(queued);
                    } else {
                        stale += 1;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        while events.len() > MAX_QUEUED {
            events.pop_front();
            meta.lost += 1;
            stale += 1;
        }
        Ok(Journal {
            dir: dir.to_path_buf(),
            inner: Mutex::new(Inner {
                kept: kept.into_iter().map(|k| (k.spec.instance, k)).collect(),
                meta,
                events,
                next_seq,
                stale,
            }),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save_kept(&self, inner: &Inner) -> HostrixResult<()> {
        let kept: Vec<&Kept> = inner.kept.values().collect();
        write(&self.dir.join("kept.json"), &kept)
    }

    fn save_meta(&self, inner: &Inner) -> HostrixResult<()> {
        write(&self.dir.join("queue.json"), &inner.meta)
    }

    /// Writes the log again with the events still queued.
    fn compact(&self, inner: &mut Inner) -> HostrixResult<()> {
        let mut text = String::new();
        for queued in &inner.events {
            text.push_str(
                &serde_json::to_string(queued).map_err(|e| HostrixError::other(e.to_string()))?,
            );
            text.push('\n');
        }
        let path = self.dir.join("events.jsonl");
        let partial = path.with_extension("partial");
        std::fs::write(&partial, text)?;
        std::fs::rename(partial, path)?;
        inner.stale = 0;
        Ok(())
    }

    /// Keeps `spec`: the Control Plane validated it.
    pub fn keep(&self, spec: InstanceSpec, watch: HealthWatch, restart: bool) -> HostrixResult<()> {
        let mut inner = self.lock();
        let kept = Kept {
            spec,
            watch,
            restart,
        };
        inner.kept.insert(kept.spec.instance, kept);
        self.save_kept(&inner)
    }

    /// No longer keeps `instance`.
    pub fn drop_instance(&self, instance: InstanceId) -> HostrixResult<()> {
        let mut inner = self.lock();
        if inner.kept.remove(&instance).is_some() {
            self.save_kept(&inner)?;
        }
        Ok(())
    }

    /// The instances kept.
    pub fn kept(&self) -> Vec<Kept> {
        self.lock().kept.values().cloned().collect()
    }

    /// Queues `event`, appended to the log; the queue full, the oldest goes.
    pub fn push(&self, event: Event) -> HostrixResult<()> {
        use std::io::Write as _;
        let mut inner = self.lock();
        let queued = QueuedEvent {
            seq: inner.next_seq,
            event,
        };
        let mut line =
            serde_json::to_string(&queued).map_err(|e| HostrixError::other(e.to_string()))?;
        line.push('\n');
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt as _;
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(self.dir.join("events.jsonl"))?
        };
        #[cfg(not(unix))]
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir.join("events.jsonl"))?;
        file.write_all(line.as_bytes())?;
        inner.next_seq += 1;
        inner.events.push_back(queued);
        if inner.events.len() > MAX_QUEUED {
            inner.events.pop_front();
            inner.meta.lost += 1;
            inner.stale += 1;
            if inner.stale >= COMPACT_AFTER {
                self.compact(&mut inner)?;
                self.save_meta(&inner)?;
            }
        }
        Ok(())
    }

    /// How many events were lost to a full queue since last asked.
    pub fn take_lost(&self) -> HostrixResult<u64> {
        let mut inner = self.lock();
        let lost = std::mem::take(&mut inner.meta.lost);
        self.save_meta(&inner)?;
        Ok(lost)
    }

    /// The queued events numbered after `after`, at most `max`.
    pub fn pending(&self, after: u64, max: usize) -> Vec<QueuedEvent> {
        self.lock()
            .events
            .iter()
            .filter(|e| e.seq > after)
            .take(max)
            .cloned()
            .collect()
    }

    /// How many events wait.
    pub fn waiting(&self) -> usize {
        self.lock().events.len()
    }

    /// The other side has the events up to `upto`. When this journal never
    /// numbered so far (its folder was lost, or restored from a backup), what
    /// waits is numbered again after it: else it would be taken for known.
    pub fn resume_after(&self, upto: u64) -> HostrixResult<()> {
        {
            let mut inner = self.lock();
            if inner.next_seq <= upto {
                let mut next = upto;
                for queued in &mut inner.events {
                    next += 1;
                    queued.seq = next;
                }
                inner.next_seq = next + 1;
                inner.meta.acked_upto = upto;
                self.compact(&mut inner)?;
                return self.save_meta(&inner);
            }
        }
        self.ack(upto)
    }

    /// Drops the events the Control Plane has, up to `upto`.
    pub fn ack(&self, upto: u64) -> HostrixResult<()> {
        let mut inner = self.lock();
        if upto <= inner.meta.acked_upto {
            return Ok(());
        }
        let before = inner.events.len();
        inner.events.retain(|e| e.seq > upto);
        inner.stale += before - inner.events.len();
        inner.meta.acked_upto = upto;
        self.save_meta(&inner)?;
        if inner.events.is_empty() || inner.stale >= COMPACT_AFTER {
            self.compact(&mut inner)?;
        }
        Ok(())
    }
}

/// What happens on the node is queued for the Control Plane.
impl EventSink for Journal {
    fn publish(&self, event: Event) {
        if let Err(error) = self.push(event) {
            tracing::warn!(%error, "an event of the node was not queued");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use hostrix_contracts::events::EventKind;
    use hostrix_contracts::model::{
        Artifact, ExecutionMode, HealthCheck, InstanceState, ResourceLimits,
    };
    use hostrix_core::clock::SystemClock;
    use hostrix_core::id::{AppId, BuildId, ReleaseId};

    use super::*;

    pub(crate) fn spec() -> (InstanceSpec, HealthWatch) {
        let build = BuildId::new();
        (
            InstanceSpec {
                listens: None,
                placement: Default::default(),
                instance: InstanceId::new(),
                app: AppId::new(),
                release: ReleaseId::new(),
                artifact: Artifact {
                    build,
                    location: "/srv/a".into(),
                    sha256: "0".repeat(64),
                    mode: ExecutionMode::Native,
                    start_command: Some("./run".into()),
                },
                port: 21_000,
                env: [("API_KEY".to_owned(), "s3cr3t".to_owned())].into(),
                limits: ResourceLimits::default(),
                volumes: Vec::new(),
                secrets: Default::default(),
            },
            HealthWatch {
                check: HealthCheck::Tcp,
                interval: Duration::from_secs(1),
                timeout: Duration::from_secs(1),
                grace: Duration::from_secs(5),
                healthy_threshold: 1,
                unhealthy_threshold: 3,
                dir: None,
                env: Default::default(),
                asked: false,
            },
        )
    }

    fn event(n: u32) -> Event {
        Event::new(
            &SystemClock,
            None,
            EventKind::InstanceChanged {
                instance: InstanceId::new(),
                state: if n.is_multiple_of(2) {
                    InstanceState::Running
                } else {
                    InstanceState::Crashed
                },
            },
        )
    }

    #[test]
    fn what_was_kept_survives_a_restart_and_stays_private() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(dir.path()).unwrap();
        let (a, watch) = spec();
        let (b, _) = spec();
        journal.keep(a.clone(), watch.clone(), true).unwrap();
        journal.keep(b.clone(), watch.clone(), false).unwrap();
        journal.drop_instance(b.instance).unwrap();
        drop(journal);
        let again = Journal::open(dir.path()).unwrap();
        let kept = again.kept();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].spec, a);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join("kept.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the secrets are in it");
        }
    }

    #[test]
    fn events_wait_until_acknowledged_even_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(dir.path()).unwrap();
        for n in 0..5 {
            journal.push(event(n)).unwrap();
        }
        let seqs = |list: Vec<QueuedEvent>| list.iter().map(|e| e.seq).collect::<Vec<_>>();
        assert_eq!(seqs(journal.pending(0, 3)), [1, 2, 3]);
        assert_eq!(seqs(journal.pending(3, 100)), [4, 5]);
        journal.ack(2).unwrap();
        journal.ack(1).unwrap();
        assert_eq!(journal.waiting(), 3);
        drop(journal);

        // Restarted, a crash having cut its last line: the rest is there,
        // numbering goes on.
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.path().join("events.jsonl"))
            .unwrap();
        std::io::Write::write_all(&mut log, b"{\"seq\":6,\"ev").unwrap();
        let journal = Journal::open(dir.path()).unwrap();
        assert_eq!(seqs(journal.pending(0, 100)), [3, 4, 5]);
        journal.push(event(9)).unwrap();
        assert_eq!(seqs(journal.pending(5, 100)), [6]);
        journal.ack(6).unwrap();
        assert_eq!(journal.waiting(), 0);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("events.jsonl")).unwrap(),
            "",
            "compacted once empty"
        );
    }

    #[test]
    fn a_full_queue_drops_the_oldest_and_says_how_many() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(dir.path()).unwrap();
        let total = MAX_QUEUED + COMPACT_AFTER + 5;
        for n in 0..total {
            journal.push(event(u32::try_from(n).unwrap())).unwrap();
        }
        assert_eq!(journal.waiting(), MAX_QUEUED);
        let oldest = journal.pending(0, 1)[0].seq;
        assert_eq!(oldest, u64::try_from(COMPACT_AFTER + 5 + 1).unwrap());
        drop(journal);
        let journal = Journal::open(dir.path()).unwrap();
        assert_eq!(journal.waiting(), MAX_QUEUED);
        assert_eq!(
            journal.take_lost().unwrap(),
            u64::try_from(COMPACT_AFTER + 5).unwrap()
        );
        assert_eq!(journal.take_lost().unwrap(), 0);
    }

    #[test]
    fn a_journal_that_starts_over_is_numbered_after_what_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let alert = |n: u32| {
            let kind = EventKind::Alert {
                severity: hostrix_contracts::events::Severity::Info,
                message: n.to_string(),
            };
            Event::new(&SystemClock, None, kind)
        };
        let journal = Journal::open(dir.path()).unwrap();
        for n in 0..3 {
            journal.push(alert(n)).unwrap();
        }
        // The other side knows none, then one: nothing is numbered again.
        journal.resume_after(0).unwrap();
        journal.resume_after(1).unwrap();
        let seqs = |journal: &Journal| -> Vec<u64> {
            journal.pending(0, 10).iter().map(|e| e.seq).collect()
        };
        assert_eq!(seqs(&journal), [2, 3]);
        // It knows more than was ever numbered here.
        journal.resume_after(50).unwrap();
        assert_eq!(seqs(&journal), [51, 52]);
        drop(journal);
        let journal = Journal::open(dir.path()).unwrap();
        assert_eq!(seqs(&journal), [51, 52]);
        journal.push(alert(9)).unwrap();
        assert_eq!(seqs(&journal), [51, 52, 53]);
    }
}
