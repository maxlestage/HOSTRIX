//! The copy of the audit log, kept up to date and sent away.
//!
//! The copy itself is [`AuditArchive`]: files of their own on the server,
//! only ever added to. Here it is driven:
//!
//! - [`at_start`] checks that the log is still the one that was copied; if
//!   it is not (entries removed or rewritten, a database put back from an
//!   older backup), the copy is kept whole aside, as the proof of what the
//!   log held, and a new one starts;
//! - [`AuditCopy::sync`] adds to the copy what the log has more, then sends
//!   the files that changed to every backup destination, encrypted as the
//!   backups are, beside them and never deleted with the old ones;
//! - [`AuditCopy::run`] does so on a schedule; a log that no longer
//!   continues its copy while the server runs raises a critical alert.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::ErrorKind;
use hostrix_core::clock::Clock;
use hostrix_database::audit::archive::AuditArchive;
use hostrix_database::audit::{Actor, AuditHead, NewEntry};
use hostrix_database::stores::Stores;

use crate::Backups;

/// A copy that was set aside because the log no longer continued it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAside {
    /// What differed.
    pub reason: String,
    /// Where the copy is kept, whole.
    pub kept: Option<PathBuf>,
}

/// Checks that the log of `stores` is still the one `archive` is the copy
/// of. When it is not, the copy is set aside whole (never written over), the
/// fact is written in the audit log (`audit.copy.restart`), and what
/// happened is answered: to tell the owner.
pub async fn at_start(archive: &AuditArchive, stores: &Stores) -> HostrixResult<Option<SetAside>> {
    let Err(error) = archive.matches(stores.audit()).await else {
        return Ok(None);
    };
    if error.kind() != ErrorKind::Conflict {
        // The copy could not be read at all (a disk error): left as it is.
        return Err(error);
    }
    let kept = archive.set_aside(stores.now())?;
    let name = kept
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    stores
        .audit()
        .record(
            NewEntry::new(Actor::System("hostrixd".into()), "audit.copy.restart")
                .details(serde_json::json!({ "reason": error.to_string(), "kept": name })),
        )
        .await?;
    Ok(Some(SetAside {
        reason: error.to_string(),
        kept,
    }))
}

/// What a [`AuditCopy::sync`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    /// How many entries were added to the copy.
    pub added: u64,
    /// The end of the copy.
    pub head: AuditHead,
    /// How many files were sent away.
    pub sent: usize,
    /// How many could not be: sent again at the next sync.
    pub waiting: usize,
}

/// The copy of the audit log, kept up to date.
pub struct AuditCopy {
    archive: AuditArchive,
    stores: Stores,
    away: Option<Backups>,
    events: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    /// The files changed since they were last sent.
    waiting: std::sync::Mutex<BTreeSet<PathBuf>>,
    /// One sync at a time: a file is not sent while it is written.
    turn: tokio::sync::Mutex<()>,
    alerted: AtomicBool,
}

impl std::fmt::Debug for AuditCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditCopy")
            .field("archive", &self.archive)
            .field("away", &self.away.is_some())
            .finish_non_exhaustive()
    }
}

impl AuditCopy {
    /// The copy `archive` of the log of `stores`, kept on the server only.
    pub fn new(
        archive: AuditArchive,
        stores: Stores,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        AuditCopy {
            archive,
            stores,
            away: None,
            events,
            clock,
            waiting: std::sync::Mutex::new(BTreeSet::new()),
            turn: tokio::sync::Mutex::new(()),
            alerted: AtomicBool::new(false),
        }
    }

    /// The same, its files sent to the destinations of `backups` too.
    pub fn sent_with(mut self, backups: Backups) -> Self {
        self.away = Some(backups);
        self
    }

    /// The copy on the server.
    pub fn archive(&self) -> &AuditArchive {
        &self.archive
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, BTreeSet<PathBuf>> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Adds to the copy what the log has more, and sends away the files
    /// that changed. Refused when the log no longer continues its copy:
    /// nothing is added, and a critical alert says so (once).
    pub async fn sync(&self) -> HostrixResult<Copied> {
        let _turn = self.turn.lock().await;
        let synced = match self.archive.sync(self.stores.audit()).await {
            Ok(synced) => synced,
            Err(error) => {
                if error.kind() == ErrorKind::Conflict && !self.alerted.swap(true, Ordering::SeqCst)
                {
                    self.events.publish(Event::new(
                        self.clock.as_ref(),
                        None,
                        EventKind::Alert {
                            severity: Severity::Critical,
                            message: format!("the audit log is no longer copied: {error}"),
                        },
                    ));
                }
                return Err(error);
            }
        };
        self.alerted.store(false, Ordering::SeqCst);
        let files: Vec<PathBuf> = {
            let mut waiting = self.waiting();
            waiting.extend(synced.files);
            waiting.iter().cloned().collect()
        };
        let mut sent = 0;
        match &self.away {
            None => self.waiting().clear(),
            Some(away) => {
                for file in files {
                    let name = self.archive.name_away(&file)?;
                    match away.send_aside(&name, &file).await {
                        Ok(_) => {
                            self.waiting().remove(&file);
                            sent += 1;
                        }
                        Err(error) => {
                            tracing::warn!(file = %name, %error, "the copy of the audit log was not sent");
                        }
                    }
                }
            }
        }
        Ok(Copied {
            added: synced.added,
            head: synced.head,
            sent,
            waiting: self.waiting().len(),
        })
    }

    /// Syncs now, then every `every`, until `stop` says to.
    pub async fn run(
        self: Arc<Self>,
        every: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) {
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
            if let Err(error) = self.sync().await {
                tracing::error!(%error, "the audit log was not copied");
            }
        }
    }
}

impl std::fmt::Display for SetAside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the audit log no longer matches its copy: {}",
            self.reason
        )?;
        if let Some(kept) = &self.kept {
            write!(f, " (the copy is kept in {})", kept.display())?;
        }
        Ok(())
    }
}
