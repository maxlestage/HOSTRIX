//! The audit log, copied apart from the database.
//!
//! The chain says when an entry was changed, but not who holds the truth
//! when the whole database was replaced by an older or a rewritten one.
//! [`AuditArchive`] keeps every entry a second time, as lines of JSON in
//! files of their own, written once and only ever added to:
//!
//! - [`AuditArchive::sync`] adds what the log has that the copy has not,
//!   and refuses as soon as the log no longer continues the copy;
//! - [`AuditArchive::verify_log`] checks the copy by itself, then every
//!   entry of the log against it: an entry removed, rewritten or lost with
//!   a restored database is named;
//! - a file holds [`SEGMENT`] entries (`audit-000000000001.jsonl` holds the
//!   first to the ten-thousandth): a full one never changes again, and is
//!   sent away with the backups once;
//! - a copy the log no longer continues is never written over:
//!   [`AuditArchive::set_aside`] keeps it whole, and a new one starts.

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};

use hostrix_contracts::prelude::*;

use super::{AuditEntry, AuditHead, AuditLog, GENESIS, Verification};

/// How many entries a file of the copy holds.
pub const SEGMENT: i64 = 10_000;

const PREFIX: &str = "audit-";
const SUFFIX: &str = ".jsonl";
const LINEAGE: &str = "lineage";

/// The copy of the audit log, in a folder of its own.
#[derive(Debug, Clone)]
pub struct AuditArchive {
    dir: PathBuf,
    segment: i64,
}

/// What a [`AuditArchive::sync`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Synced {
    /// How many entries were added to the copy.
    pub added: u64,
    /// The end of the copy.
    pub head: AuditHead,
    /// The files that changed, to send away.
    pub files: Vec<PathBuf>,
}

fn broken(what: impl std::fmt::Display) -> HostrixError {
    HostrixError::Conflict(format!("the copy of the audit log is broken: {what}"))
}

/// The first number a file of the copy holds, from its name.
fn first_in(path: &Path) -> Option<i64> {
    path.file_name()?
        .to_str()?
        .strip_prefix(PREFIX)?
        .strip_suffix(SUFFIX)?
        .parse()
        .ok()
}

impl AuditArchive {
    /// The copy kept in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        AuditArchive {
            dir: dir.into(),
            segment: SEGMENT,
        }
    }

    /// The same, with files of `entries` entries.
    #[cfg(test)]
    pub(crate) fn with_segment(mut self, entries: i64) -> Self {
        self.segment = entries;
        self
    }

    /// The first number held by the file that holds `seq`.
    fn first_of(&self, seq: i64) -> i64 {
        (seq - 1) / self.segment * self.segment + 1
    }

    /// Where the copy is.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_of(&self, seq: i64) -> PathBuf {
        self.dir
            .join(format!("{PREFIX}{:012}{SUFFIX}", self.first_of(seq)))
    }

    /// The files of the copy, the oldest first.
    pub fn files(&self) -> HostrixResult<Vec<PathBuf>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut files: Vec<(i64, PathBuf)> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter_map(|path| first_in(&path).map(|first| (first, path)))
            .collect();
        files.sort();
        Ok(files.into_iter().map(|(_, path)| path).collect())
    }

    /// Walks the copy from its first entry, checking every number, link and
    /// hash; `each` sees every entry. A last line cut short (the server
    /// stopped while writing it) is not an entry: `cut` gets its file and
    /// where it starts.
    fn walk(
        &self,
        each: impl FnMut(&AuditEntry) -> HostrixResult<()>,
        cut: impl FnMut(&Path, u64),
    ) -> HostrixResult<AuditHead> {
        let genesis = AuditHead {
            seq: 0,
            hash: GENESIS.into(),
        };
        let reached = self.walk_files(&self.files()?, Some(genesis.clone()), each, cut)?;
        Ok(reached.unwrap_or(genesis))
    }

    /// Walks `files`, the last ones of the copy, after the entry `known`;
    /// with none, from the first entry of the first of them, taken as it
    /// is. Answers the last entry read, if any.
    fn walk_files(
        &self,
        files: &[PathBuf],
        known: Option<AuditHead>,
        mut each: impl FnMut(&AuditEntry) -> HostrixResult<()>,
        mut cut: impl FnMut(&Path, u64),
    ) -> HostrixResult<Option<AuditHead>> {
        let mut head = known;
        let last = files.len().saturating_sub(1);
        for (index, path) in files.iter().enumerate() {
            let mut reader = std::io::BufReader::new(std::fs::File::open(path)?);
            let mut at: u64 = 0;
            let mut line = String::new();
            loop {
                line.clear();
                let read = reader.read_line(&mut line)?;
                if read == 0 {
                    break;
                }
                if !line.ends_with('\n') {
                    // Only the very end of the copy may be cut short.
                    if index != last {
                        return Err(broken(format!("{} ends mid-entry", path.display())));
                    }
                    cut(path, at);
                    break;
                }
                at += read as u64;
                let next = match &head {
                    Some(head) => head.seq + 1,
                    None => first_in(path).unwrap_or(1),
                };
                let entry: AuditEntry = serde_json::from_str(line.trim_end())
                    .map_err(|e| broken(format!("entry {next} cannot be read ({e})")))?;
                let wrong = |why: &str| broken(format!("at entry {next}, {why}"));
                if entry.seq != next {
                    return Err(wrong(&format!("entry {} comes next instead", entry.seq)));
                }
                if first_in(path) != Some(self.first_of(entry.seq)) {
                    return Err(wrong("it is in the wrong file"));
                }
                if head.as_ref().is_some_and(|h| entry.prev_hash != h.hash) {
                    return Err(wrong("it does not follow the entry before"));
                }
                if entry.hash != entry.expected_hash() {
                    return Err(wrong("its content was changed"));
                }
                each(&entry)?;
                head = Some(AuditHead {
                    seq: entry.seq,
                    hash: entry.hash,
                });
            }
        }
        Ok(head)
    }

    /// The end of the copy, read from its last file alone (the one before
    /// when that one holds no whole entry yet), and the line cut short at
    /// its very end, if any. What comes before is not read again:
    /// [`AuditArchive::verify`] does.
    fn end(&self) -> HostrixResult<(AuditHead, Option<(PathBuf, u64)>)> {
        let genesis = AuditHead {
            seq: 0,
            hash: GENESIS.into(),
        };
        let files = self.files()?;
        let mut torn = None;
        for start in (0..files.len()).rev() {
            let known = (first_in(&files[start]) == Some(1)).then(|| genesis.clone());
            torn = None;
            let reached = self.walk_files(
                &files[start..],
                known,
                |_| Ok(()),
                |path, at| torn = Some((path.to_path_buf(), at)),
            )?;
            if let Some(head) = reached.filter(|head| head.seq > 0) {
                return Ok((head, torn));
            }
        }
        Ok((genesis, torn))
    }

    /// Checks the copy by itself: every number, every link, every hash.
    pub fn verify(&self) -> HostrixResult<Verification> {
        let head = self.walk(|_| Ok(()), |_, _| {})?;
        Ok(Verification {
            entries: u64::try_from(head.seq).unwrap_or_default(),
            head,
        })
    }

    /// The end of the copy.
    pub fn head(&self) -> HostrixResult<AuditHead> {
        Ok(self.verify()?.head)
    }

    /// Adds to the copy the entries of `log` it does not hold yet. Refused,
    /// nothing added, when the log no longer continues the copy: entries
    /// were removed or rewritten, or the database was replaced by an older
    /// one.
    pub async fn sync(&self, log: AuditLog<'_>) -> HostrixResult<Synced> {
        std::fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        // A line cut short is dropped: its entry is still in the log, and
        // is written again whole.
        let (mut head, torn) = self.end()?;
        if let Some((path, at)) = torn {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_len(at)?;
        }
        log.continues(&head).await?;
        let mut synced = Synced {
            added: 0,
            head: head.clone(),
            files: Vec::new(),
        };
        if self.lineage()?.is_none() {
            let started = log.0.now().format("%Y%m%dT%H%M%SZ").to_string();
            std::fs::write(self.dir.join(LINEAGE), started)?;
        }
        loop {
            let entries = log.after(head.seq, 500).await?;
            if entries.is_empty() {
                break;
            }
            let mut open: Option<(PathBuf, std::fs::File)> = None;
            for entry in entries {
                let wrong = |why: &str| {
                    HostrixError::Conflict(format!(
                        "the audit log is broken at entry {}: {why}",
                        head.seq + 1
                    ))
                };
                if entry.seq != head.seq + 1 {
                    return Err(wrong(&format!("entry {} comes next instead", entry.seq)));
                }
                if entry.prev_hash != head.hash {
                    return Err(wrong("it does not follow the entry before"));
                }
                if entry.hash != entry.expected_hash() {
                    return Err(wrong("its content was changed"));
                }
                let path = self.file_of(entry.seq);
                if open.as_ref().is_none_or(|(current, _)| *current != path) {
                    if let Some((_, file)) = open.take() {
                        file.sync_all()?;
                    }
                    let mut options = std::fs::OpenOptions::new();
                    options.create(true).append(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt as _;
                        options.mode(0o600);
                    }
                    open = Some((path.clone(), options.open(&path)?));
                    if !synced.files.contains(&path) {
                        synced.files.push(path);
                    }
                }
                let mut line = serde_json::to_string(&entry)
                    .map_err(|e| HostrixError::other(e.to_string()))?;
                line.push('\n');
                if let Some((_, file)) = open.as_mut() {
                    file.write_all(line.as_bytes())?;
                }
                head = AuditHead {
                    seq: entry.seq,
                    hash: entry.hash,
                };
                synced.added += 1;
            }
            if let Some((_, file)) = open {
                file.sync_all()?;
            }
        }
        synced.head = head;
        Ok(synced)
    }

    /// Checks the copy by itself, then that `log` still holds the last
    /// entry copied, as it was copied: the copy is the one of this log.
    /// What the log has more is no fault. The chain of the log itself is
    /// not read ([`AuditArchive::verify_log`] does).
    pub async fn matches(&self, log: AuditLog<'_>) -> HostrixResult<Verification> {
        let this = self.clone();
        // The whole copy is read: away from the other tasks.
        let copy = tokio::task::spawn_blocking(move || this.verify())
            .await
            .map_err(|e| HostrixError::other(format!("the check of the copy stopped: {e}")))??;
        log.continues(&copy.head).await?;
        Ok(copy)
    }

    /// Checks the copy by itself, then `log` by itself, then that the log
    /// still holds the last entry copied, as it was copied: with both
    /// chains sound, everything before it is the same too. The error says
    /// what differs.
    pub async fn verify_log(&self, log: AuditLog<'_>) -> HostrixResult<Verification> {
        self.matches(log).await?;
        log.verify().await
    }

    /// The name a file of the copy is sent away under:
    /// `audit-<lineage>-<first entry>.jsonl`, so that a copy started again
    /// never replaces the one before it.
    pub fn name_away(&self, file: &Path) -> HostrixResult<String> {
        let first = first_in(file)
            .ok_or_else(|| HostrixError::invalid("not a file of the copy of the audit log"))?;
        let lineage = self
            .lineage()?
            .ok_or_else(|| HostrixError::invalid("the copy of the audit log has no entry yet"))?;
        Ok(format!("{PREFIX}{lineage}-{first:012}{SUFFIX}"))
    }

    /// When this copy was started (`20261222T140000Z`): what tells it from
    /// the copies before it, set aside. `None` before its first entry.
    pub fn lineage(&self) -> HostrixResult<Option<String>> {
        match std::fs::read_to_string(self.dir.join(LINEAGE)) {
            Ok(text) => Ok(Some(text.trim().to_owned()).filter(|l| !l.is_empty())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Moves the copy aside, whole, as `<folder>-until-<entry>-<when>`: it
    /// is kept as it is, and the next [`AuditArchive::sync`] starts a new
    /// one. For a log that no longer continues its copy: what the copy
    /// holds is the proof of what the log held. Answers where it is kept;
    /// `None` when there was no copy.
    pub fn set_aside(&self, now: chrono::DateTime<chrono::Utc>) -> HostrixResult<Option<PathBuf>> {
        if !self.dir.exists() {
            return Ok(None);
        }
        // As far as it reads: a damaged copy is set aside too.
        let reached = self.walk(|_| Ok(()), |_, _| {}).map_or(0, |head| head.seq);
        let name = self
            .dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audit");
        let mut aside = self.dir.with_file_name(format!(
            "{name}-until-{reached}-{}",
            now.format("%Y%m%dT%H%M%SZ")
        ));
        let mut again = 1;
        while aside.exists() {
            again += 1;
            aside = self.dir.with_file_name(format!(
                "{name}-until-{reached}-{}-{again}",
                now.format("%Y%m%dT%H%M%SZ")
            ));
        }
        std::fs::rename(&self.dir, &aside)?;
        Ok(Some(aside))
    }
}
