//! Control restores: backups kept for weeks are proved to restore, before
//! the day they are needed.
//!
//! A backup is proved right after it is made ([`Backups::drill`]), from one
//! destination. What is kept may be damaged later, or only on another
//! destination. So each period, for the server and for each application, one
//! backup of each destination is restored: the newest that was never
//! checked there, else the one checked the longest ago. They are all
//! checked in turn.
//!
//! It happens in a folder of its own, away from what runs: the backup is
//! fetched from that destination, decrypted, checked, its database opened
//! there, its volumes unpacked there; then the folder goes. Nothing of the
//! production is read nor written, and no application is started on the
//! copy (it could write to its customers, or call its partners).

use hostrix_database::models::BackupCheck;

use hostrix_core::ErrorKind;
use hostrix_core::id::AppId;

use super::*;
use crate::apps::{AppBackups, SERVER};

/// How often what is due is looked at.
pub const CHECKS_EVERY: Duration = Duration::from_secs(3600);

/// The restores of one look, at most: the others wait for the next one.
const AT_ONCE: usize = 4;

/// How long after a backup that does not restore the next one is checked,
/// at most: are the others good?
const AFTER_A_FAILURE_HOURS: i64 = 24;

/// The room left free on the disk, whatever a restore takes.
const SPARE: u64 = 1 << 30;

/// What a restore may take, for each byte of the backup: the file fetched,
/// the archives in it, then the files, no longer compressed.
const UNPACKED: u64 = 6;

/// The free bytes of the disk of the server; `None` when unknown.
pub type FreeSpace = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

/// How a control restore ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The backup restores.
    Passed,
    /// It does not.
    Failed,
    /// Nothing is known: the destination did not answer, or there was not
    /// enough room.
    Skipped,
}

impl Outcome {
    /// As the database keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Skipped => "skipped",
        }
    }

    /// How `check` ended.
    pub fn of(check: &BackupCheck) -> Self {
        match check.outcome.as_str() {
            "passed" => Outcome::Passed,
            "failed" => Outcome::Failed,
            _ => Outcome::Skipped,
        }
    }
}

/// How the backups are checked.
#[derive(Clone)]
pub(crate) struct Checking {
    /// Between two checks of what a destination holds; `None`: never by
    /// themselves.
    pub(crate) every: Option<chrono::Duration>,
    pub(crate) free: FreeSpace,
    /// One restore at a time.
    pub(crate) turn: Arc<tokio::sync::Mutex<()>>,
}

impl Default for Checking {
    fn default() -> Self {
        Checking {
            every: None,
            free: Arc::new(|| None),
            turn: Arc::default(),
        }
    }
}

/// What a restore found: its volumes, and their files.
struct Found {
    volumes: usize,
    files: u64,
}

/// Why a restore did not end well: the backup, or something else.
enum Why {
    Broken(HostrixError),
    Elsewhere(HostrixError),
}

impl AppBackups {
    /// The same, one backup of each destination being checked every
    /// `every` (never when zero), unless the disk has less than `free`
    /// says it needs.
    pub fn with_checks(mut self, every: Duration, free: FreeSpace) -> Self {
        self.checking = Checking {
            every: chrono::Duration::from_std(every)
                .ok()
                .filter(|every| !every.is_zero()),
            free,
            ..self.checking
        };
        self
    }

    /// Restores the backup `name` held by `destination` in a folder of its
    /// own, notes how it went, and alerts when it does not restore. An
    /// error is for what could not even be tried: a name or a destination
    /// that is not one.
    pub async fn check(&self, name: &str, destination: &str) -> HostrixResult<BackupCheck> {
        let _turn = self.checking.turn.lock().await;
        self.check_in_turn(name, destination).await
    }

    /// Checks the backup `name` of `app` (its last one when not said) on
    /// each destination that holds it, now, in the background. Refused when
    /// another check is under way.
    pub async fn check_now(&self, app: AppId, name: Option<&str>) -> HostrixResult<String> {
        let held = self.stores.backups().of(app).await?;
        let found = held
            .into_iter()
            .filter(|b| !b.name.is_empty())
            .find(|b| name.is_none_or(|name| name == b.name))
            .ok_or_else(|| HostrixError::not_found("backup", name.unwrap_or("the last one")))?;
        let turn = Arc::clone(&self.checking.turn)
            .try_lock_owned()
            .map_err(|_| {
                HostrixError::Conflict("a backup is already being checked: try again later".into())
            })?;
        let (own, name) = (self.clone(), found.name.clone());
        tokio::spawn(async move {
            let _turn = turn;
            for destination in hostrix_database::models::names_in(&found.kept_on) {
                if let Err(error) = own.check_in_turn(&found.name, &destination).await {
                    tracing::error!(name = %found.name, %destination, %error, "backup not checked");
                }
            }
        });
        Ok(name)
    }

    async fn check_in_turn(&self, name: &str, destination: &str) -> HostrixResult<BackupCheck> {
        let app = self.backup_owner(name)?;
        let from = self
            .destinations
            .iter()
            .find(|d| d.name == destination)
            .ok_or_else(|| HostrixError::not_found("destination", destination))?;
        let checked_at = self.now();
        let started = std::time::Instant::now();
        let scratch = self
            .backups
            .work
            .join(format!("check-{}", SnapshotId::new()));
        let outcome = self.prove(name, app, &from.target, &scratch).await;
        let took = started.elapsed();
        let _ = tokio::fs::remove_dir_all(&scratch).await;

        let mut check = BackupCheck {
            id: 0,
            app,
            backup: name.to_owned(),
            destination: destination.to_owned(),
            checked_at,
            took_secs: i64::try_from(took.as_secs()).unwrap_or(i64::MAX),
            volumes: 0,
            files: 0,
            outcome: Outcome::Passed.as_str().into(),
            error: None,
            held: true,
        };
        match outcome {
            Ok(found) => {
                check.volumes = i64::try_from(found.volumes).unwrap_or(i64::MAX);
                check.files = i64::try_from(found.files).unwrap_or(i64::MAX);
                tracing::info!(%name, %destination, volumes = found.volumes, files = found.files, "the backup restores");
            }
            Err(Why::Elsewhere(error)) => {
                check.outcome = Outcome::Skipped.as_str().into();
                tracing::warn!(%name, %destination, %error, "the backup was not checked");
                check.error = Some(error.to_string());
            }
            Err(Why::Broken(error)) => {
                check.outcome = Outcome::Failed.as_str().into();
                tracing::error!(%name, %destination, %error, "the backup does not restore");
                self.backups.events.publish(Event::new(
                    self.backups.clock.as_ref(),
                    app,
                    EventKind::Alert {
                        severity: Severity::Critical,
                        message: format!(
                            "the backup {name} of `{destination}` does not restore: {error}"
                        ),
                    },
                ));
                check.error = Some(error.to_string());
            }
        }
        self.stores.backups().note_check(check).await
    }

    /// The application `name` is a backup of, `None` for the server.
    fn backup_owner(&self, name: &str) -> HostrixResult<Option<AppId>> {
        match parts(name) {
            Some((SERVER, _, _)) => Ok(None),
            Some((of, _, _)) if of.parse::<AppId>().is_ok() => Ok(app_of(name)),
            _ => Err(HostrixError::invalid(format!(
                "`{name}` is not the name of a backup"
            ))),
        }
    }

    /// Restores `name` of `target` into `scratch`.
    async fn prove(
        &self,
        name: &str,
        app: Option<AppId>,
        target: &Arc<dyn BackupTarget>,
        scratch: &Path,
    ) -> Result<Found, Why> {
        let held = target.list().await.map_err(Why::Elsewhere)?;
        let stored = held.iter().find(|s| s.name == name).ok_or_else(|| {
            Why::Elsewhere(HostrixError::not_found("backup on the destination", name))
        })?;
        let needed = stored.bytes.saturating_mul(UNPACKED).saturating_add(SPARE);
        if let Some(free) = (self.checking.free)()
            && free < needed
        {
            return Err(Why::Elsewhere(HostrixError::Unavailable(format!(
                "not enough room to restore it aside: {} MiB free, {} MiB needed",
                free >> 20,
                needed >> 20
            ))));
        }
        // Only that destination, everything in the scratch folder.
        let one = Backups {
            targets: vec![Arc::clone(target)],
            work: scratch.to_owned(),
            ..self.backups.clone()
        };
        let sealed = one.download(name).await.map_err(Why::Elsewhere)?;
        let storage = Storage::new(scratch.join("volumes"), u64::MAX);
        let snapshots = Snapshots::new(
            scratch.join("snapshots"),
            storage.clone(),
            Arc::new(hostrix_snapshot::NoFreezer),
        );
        let found: HostrixResult<Found> = async {
            let id = one.open(name, sealed, &snapshots).await?;
            match (app, &one.drill_options) {
                (None, Some(options)) => {
                    let drill = one
                        .drill_opened(name, id, &snapshots, &storage, scratch, options.as_ref())
                        .await?;
                    Ok(Found {
                        volumes: drill.volumes,
                        files: drill.files,
                    })
                }
                _ => {
                    let volumes = snapshots.restore_volumes(id, None).await?;
                    Ok(Found {
                        volumes,
                        files: files_of(&snapshots.get(id)?, &storage)?,
                    })
                }
            }
        }
        .await;
        found.map_err(|error| {
            // A disk that fills up says nothing of the backup.
            if (self.checking.free)().is_some_and(|free| free < SPARE / 4) {
                Why::Elsewhere(error)
            } else {
                Why::Broken(error)
            }
        })
    }

    /// Lists what the destinations hold, and checks what is due, a few
    /// restores at a time; how many.
    pub async fn check_due(&self) -> HostrixResult<usize> {
        let now = self.now();
        let mut due: Vec<(Option<DateTime<Utc>>, String, String)> = Vec::new();
        for destination in &self.destinations {
            let names: Vec<String> = match destination.target.list().await {
                Ok(held) => held
                    .into_iter()
                    .map(|s| s.name)
                    .filter(|name| self.backup_owner(name).is_ok())
                    .collect(),
                Err(error) => {
                    tracing::warn!(destination = %destination.name, %error, "backups not listed: not checked");
                    continue;
                }
            };
            let owners = self.owners(&names).await?;
            let theirs: Vec<String> = names
                .iter()
                .filter(|name| self.backup_owner(name).is_ok_and(|of| owners.contains(&of)))
                .cloned()
                .collect();
            self.remember(&theirs).await?;
            let Some(every) = self.checking.every else {
                continue;
            };
            let known = self
                .stores
                .backups()
                .checks_on(&destination.name, &names)
                .await?;
            for app in owners {
                let known: Vec<&BackupCheck> = known.iter().filter(|c| c.app == app).collect();
                let last = known.iter().max_by_key(|c| (c.checked_at, c.id));
                let wait = |last: &BackupCheck| match Outcome::of(last) {
                    Outcome::Passed => every,
                    Outcome::Failed => every.min(chrono::Duration::hours(AFTER_A_FAILURE_HOURS)),
                    // The next look.
                    Outcome::Skipped => chrono::Duration::zero(),
                };
                if last.is_some_and(|last| last.checked_at + wait(last) > now) {
                    continue;
                }
                let of_it: Vec<&String> = names
                    .iter()
                    .filter(|name| self.backup_owner(name).is_ok_and(|of| of == app))
                    .collect();
                if let Some(name) = next_one(&of_it, &known) {
                    let since = last.map(|last| last.checked_at);
                    due.push((since, name.clone(), destination.name.clone()));
                }
            }
        }
        // Those that wait the longest first, never checked before all.
        due.sort();
        let mut done = 0;
        for (_, name, destination) in due.into_iter().take(AT_ONCE) {
            done += 1;
            if let Err(error) = self.check(&name, &destination).await {
                tracing::error!(%name, %destination, %error, "backup not checked");
            }
        }
        Ok(done)
    }

    /// What `names` are backups of, the applications deleted since left out.
    async fn owners(&self, names: &[String]) -> HostrixResult<Vec<Option<AppId>>> {
        let mut owners = Vec::new();
        for name in names {
            let of = self.backup_owner(name)?;
            if owners.contains(&of) {
                continue;
            }
            let there = match of {
                None => true,
                Some(app) => match self.stores.apps().get(app).await {
                    Ok(_) => true,
                    Err(error) if error.kind() == ErrorKind::NotFound => false,
                    Err(error) => return Err(error),
                },
            };
            if there {
                owners.push(of);
            }
        }
        Ok(owners)
    }

    /// Checks what is due until `stop` turns true.
    pub async fn follow_checks(self, mut stop: tokio::sync::watch::Receiver<bool>) {
        // Not while the server starts.
        let start = tokio::time::Instant::now() + CHECKS_EVERY / 4;
        let mut tick = tokio::time::interval_at(start, CHECKS_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let stopping = tokio::select! {
                _ = tick.tick() => false,
                _ = stop.wait_for(|s| *s) => true,
            };
            if stopping {
                break;
            }
            tokio::select! {
                // A restore aside may be long: it does not hold the server
                // back when it stops.
                _ = stop.wait_for(|s| *s) => break,
                done = self.check_due() => if let Err(error) = done {
                    tracing::error!(%error, "the backups to check cannot be read");
                },
            }
        }
    }

    /// Removes what a restore cut short by a power cut left in the work
    /// folder. For the start of the server, before any restore.
    pub fn clear_scratch(&self) {
        let Ok(entries) = std::fs::read_dir(&self.backups.work) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let left = ["check-", "drill-", "restore-"]
                .iter()
                .any(|prefix| name.starts_with(prefix));
            if left && let Err(error) = std::fs::remove_dir_all(entry.path()) {
                tracing::warn!(folder = %entry.path().display(), %error, "not removed");
            }
        }
    }
}

/// The one of `names` to check: the newest never checked, else the one
/// checked the longest ago.
fn next_one<'a>(names: &[&'a String], known: &[&BackupCheck]) -> Option<&'a String> {
    let checked = |name: &str| {
        known
            .iter()
            .filter(|c| c.backup == name && Outcome::of(c) != Outcome::Skipped)
            .map(|c| c.checked_at)
            .max()
    };
    names.iter().copied().min_by_key(|name| {
        let taken = taken_at(name).map(|at| at.timestamp());
        (checked(name), std::cmp::Reverse(taken))
    })
}

/// The backup among `checks` (the newest first) that is still held and was
/// last found not to restore.
pub fn broken(checks: &[BackupCheck]) -> Option<&BackupCheck> {
    checks.iter().enumerate().find_map(|(at, check)| {
        let seen_since = checks[..at].iter().any(|later| {
            later.backup == check.backup
                && later.destination == check.destination
                && Outcome::of(later) != Outcome::Skipped
        });
        (check.held && Outcome::of(check) == Outcome::Failed && !seen_since).then_some(check)
    })
}
