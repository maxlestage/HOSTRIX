//! What can be wrong, and how it is told: the rules, on what was measured,
//! and the probes, which try.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_artifacts::ArtifactStore;
use hostrix_contracts::model::{ExecutionMode, UpstreamStats};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_database::Database;
use hostrix_database::stores::Stores;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::Level;

/// What kind of trouble a check looks for: what to do about it depends on
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// An instance stopped, or crashes in a loop.
    Process,
    /// An instance answers wrongly: its health check, or its requests.
    Http,
    /// An instance runs but accepts no connection.
    Tcp,
    /// The memory runs out.
    Memory,
    /// The processors are saturated.
    Cpu,
    /// The disk fills up.
    Disk,
    /// The proxy does not answer, or sends requests nowhere.
    Proxy,
    /// A certificate ends, is missing, or was not issued.
    Certificate,
    /// The backups are missing, late, do not restore, or go where they may
    /// not.
    Backup,
    /// What is kept is no longer what was written.
    Corruption,
    /// A node is no longer heard from.
    Node,
}

/// What exactly is seen: two symptoms of one [`Fault`] may call for
/// different repairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Symptom {
    /// The instances crash in a loop: no longer started again.
    CrashLoop,
    /// Left stopped after a crash loop, until a person looks at it.
    Quarantined,
    /// No instance runs.
    Stopped,
    /// Fewer instances run than asked.
    Missing,
    /// Unhealthy instances accept no connection.
    NoConnection,
    /// Unhealthy instances answer their health check wrongly.
    WrongAnswer,
    /// The requests of an application fail.
    RequestsFail,
    /// The server runs out of memory.
    MemoryShort,
    /// The instances of an application near the limit of their memory.
    NearLimit,
    /// The processors are saturated.
    Busy,
    /// The disk fills up.
    DiskFull,
    /// The proxy does not answer on its ports.
    ProxyDown,
    /// Domains lead nowhere.
    NotRouted,
    /// A certificate ends soon, or has ended.
    CertificateEnds,
    /// A certificate could not be issued.
    CertificateFailed,
    /// A certificate issued is not on the server.
    CertificateMissing,
    /// No backup is configured.
    BackupNone,
    /// The last backup is too old.
    BackupLate,
    /// The last backup failed.
    BackupFailed,
    /// The last backup does not restore.
    BackupBroken,
    /// The data of an application is, or goes, where it may not.
    DataAbroad,
    /// The database is damaged.
    DatabaseDamaged,
    /// The audit log was changed.
    AuditBroken,
    /// The artifact of a release running was changed.
    ArtifactDamaged,
    /// A node is no longer heard from.
    NodeLost,
    /// None of the nodes of a region, or of a zone, is heard from.
    RegionLost,
    /// A node back after an incident waits for a person.
    NodeHeld,
    /// A plugin does not do its work: its last run failed, its package is
    /// damaged, or nothing can isolate it.
    PluginDown,
    /// A plugin does not run until a person decides: revoked, changed since
    /// it was approved, not configured whole, or not installed.
    PluginHeld,
    /// A rule a person added holds: a measure stayed at its level.
    RuleHeld,
}

/// How long a connection, then an answer, may take.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);

/// The window a load is judged over, by what it is.
pub(crate) const MEMORY_OVER: Duration = Duration::from_secs(3 * 60);
pub(crate) const CPU_OVER: Duration = Duration::from_secs(10 * 60);
/// The window the answers of an application are judged over.
pub(crate) const TRAFFIC_OVER: Duration = Duration::from_secs(5 * 60);
/// The fewest requests that say something.
const ENOUGH_REQUESTS: u64 = 20;

/// The least of `points` over the last `window`: what lasted, not a peak.
/// `None` until they cover it.
pub(crate) fn lasting(points: &[(DateTime<Utc>, f64)], window: Duration) -> Option<f64> {
    let last = points.last()?.0;
    let window = chrono::Duration::from_std(window).ok()?;
    let within: Vec<_> = points
        .iter()
        .filter(|(at, _)| *at >= last - window)
        .collect();
    let covered = last - within.first()?.0 >= window * 4 / 5;
    covered.then(|| within.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min))
}

/// The memory of the server used for a while, in percent.
pub(crate) fn memory_level(used: f64) -> Level {
    match used {
        u if u >= 95.0 => Level::Critical,
        u if u >= 90.0 => Level::Warning,
        _ => Level::Ok,
    }
}

/// How `seen`, the answers of an application, are; `None` when there are
/// too few to tell.
pub(crate) fn traffic_level(seen: &UpstreamStats) -> Option<Level> {
    if seen.requests < ENOUGH_REQUESTS {
        return None;
    }
    Some(match seen.error_percent() {
        e if e >= 50.0 => Level::Critical,
        e if e >= 10.0 => Level::Warning,
        _ => Level::Ok,
    })
}

/// What the proxy counted of the instances of an application, look after
/// look.
#[derive(Debug, Default)]
pub(crate) struct Traffic(VecDeque<(DateTime<Utc>, BTreeMap<String, UpstreamStats>)>);

impl Traffic {
    /// Notes what was counted at `now`.
    pub(crate) fn note(&mut self, now: DateTime<Utc>, counted: BTreeMap<String, UpstreamStats>) {
        self.0.push_back((now, counted));
        let over = chrono::Duration::from_std(TRAFFIC_OVER).unwrap_or_default();
        while self.0.front().is_some_and(|(at, _)| *at < now - over) {
            self.0.pop_front();
        }
    }

    /// The requests of the instances running at the last look, over the
    /// window. What an instance had before it was first seen is not its
    /// own: its port may have been another's.
    pub(crate) fn recent(&self) -> UpstreamStats {
        let Some((_, last)) = self.0.back() else {
            return UpstreamStats::default();
        };
        last.iter()
            .filter_map(|(upstream, now)| {
                let first = self.0.iter().find_map(|(_, seen)| seen.get(upstream))?;
                Some(now.since(first))
            })
            .fold(UpstreamStats::default(), |all, one| all.plus(&one))
    }
}

/// Whether the port of this server accepts a connection.
pub(crate) async fn accepts(port: u16) -> bool {
    matches!(
        tokio::time::timeout(ANSWER_WITHIN, TcpStream::connect(("127.0.0.1", port))).await,
        Ok(Ok(_))
    )
}

/// Whether what listens on `port` answers HTTP; why not otherwise. Any
/// answer will do: the name asked for is nobody's.
pub(crate) async fn speaks_http(port: u16) -> Result<(), String> {
    let trying = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|_| "accepts no connection".to_owned())?;
        stream
            .write_all(b"HEAD / HTTP/1.1\r\nHost: check.invalid\r\nConnection: close\r\n\r\n")
            .await
            .map_err(|_| "closes the connection".to_owned())?;
        let mut start = [0u8; 7];
        stream
            .read_exact(&mut start)
            .await
            .map_err(|_| "closes the connection without an answer".to_owned())?;
        if &start == b"HTTP/1." {
            Ok(())
        } else {
            Err("does not answer HTTP".to_owned())
        }
    };
    tokio::time::timeout(ANSWER_WITHIN, trying)
        .await
        .unwrap_or_else(|_| Err(format!("does not answer in {} s", ANSWER_WITHIN.as_secs())))
}

/// What is kept on this server, read again to see that it is still what was
/// written: the database page by page, the audit log (and against its copy
/// kept apart), and the artifact of each release running.
#[derive(Clone)]
pub struct Integrity {
    /// The database.
    pub database: Arc<Database>,
    /// What it holds.
    pub stores: Stores,
    /// The artifacts of the native releases.
    pub artifacts: ArtifactStore,
    /// The copy of the audit log kept apart from the database, if any: the
    /// log is checked against it too.
    pub audit_copy: Option<hostrix_database::audit::archive::AuditArchive>,
}

impl Integrity {
    /// What is damaged.
    pub(crate) async fn damages(&self) -> Vec<Damage> {
        let mut damages = Vec::new();
        let mut damaged = |symptom, app, what| damages.push(Damage { symptom, app, what });
        let database = Arc::clone(&self.database);
        match tokio::task::spawn_blocking(move || database.check_integrity()).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(why))) => damaged(
                Symptom::DatabaseDamaged,
                None,
                format!("the database: {why}"),
            ),
            Ok(Err(error)) => tracing::warn!(%error, "the database was not checked"),
            Err(error) => tracing::warn!(%error, "the database was not checked"),
        }
        let audit = match &self.audit_copy {
            Some(copy) => copy.verify_log(self.stores.audit()).await,
            None => self.stores.audit().verify().await,
        };
        if let Err(error) = audit {
            damaged(
                Symptom::AuditBroken,
                None,
                format!("the audit log: {error}"),
            );
        }
        match self.artifacts_damaged().await {
            Ok(found) => damages.extend(found),
            Err(error) => tracing::warn!(%error, "the artifacts were not checked"),
        }
        damages
    }

    async fn artifacts_damaged(&self) -> HostrixResult<Vec<Damage>> {
        let mut damages = Vec::new();
        for app in self.stores.apps().list().await? {
            for environment in self.stores.environments().of_app(app.id).await? {
                let Some(current) = environment.current_release else {
                    continue;
                };
                let release = self.stores.releases().get(current).await?;
                let Ok(frozen) = hostrix_release::ReleaseConfig::parse(&release.config) else {
                    continue;
                };
                if frozen.mode != ExecutionMode::Native {
                    continue;
                }
                let read = match self.artifacts.get(app.id, frozen.artifact.build).await {
                    // Its record could have changed with its files: what the
                    // release was frozen with says the truth.
                    Ok(stored) if stored.sha256 != frozen.artifact.sha256 => {
                        Err(HostrixError::Conflict(
                            "its artifact is not the one it was made with".into(),
                        ))
                    }
                    Ok(stored) => self.artifacts.verify_to_run(&stored).await.map(drop),
                    Err(error) => Err(error),
                };
                if let Err(error) = read {
                    damages.push(Damage {
                        symptom: Symptom::ArtifactDamaged,
                        app: Some((app.id, app.name.clone())),
                        what: format!("v{} ({}): {error}", release.version, environment.name),
                    });
                }
            }
        }
        Ok(damages)
    }
}

/// Something kept that is no longer what was written.
#[derive(Debug, Clone)]
pub(crate) struct Damage {
    pub(crate) symptom: Symptom,
    /// The application it belongs to, and its name.
    pub(crate) app: Option<(AppId, String)>,
    /// What, in words.
    pub(crate) what: String,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap()
    }

    #[test]
    fn a_peak_is_not_a_load_that_lasts() {
        let minutes = |values: &[f64]| -> Vec<(DateTime<Utc>, f64)> {
            (0..)
                .map(|n| at(n * 60))
                .zip(values.iter().copied())
                .collect()
        };
        let over = Duration::from_secs(180);
        assert_eq!(lasting(&[], over), None);
        assert_eq!(lasting(&minutes(&[99.0, 99.0]), over), None, "too short");
        assert_eq!(
            lasting(&minutes(&[99.0, 97.0, 98.0, 99.0]), over),
            Some(97.0)
        );
        assert_eq!(
            lasting(&minutes(&[99.0, 99.0, 20.0, 99.0]), over),
            Some(20.0)
        );
        // What was before the window does not count.
        let long = minutes(&[10.0, 96.0, 96.0, 96.0, 96.0]);
        assert_eq!(lasting(&long, over), Some(96.0));
    }

    fn counted(requests: u64, errors: u64) -> UpstreamStats {
        UpstreamStats {
            requests,
            errors,
            buckets: Vec::new(),
        }
    }

    #[test]
    fn the_answers_of_the_instances_running_are_judged() {
        assert_eq!(traffic_level(&counted(19, 19)), None);
        assert_eq!(traffic_level(&counted(100, 9)), Some(Level::Ok));
        assert_eq!(traffic_level(&counted(100, 10)), Some(Level::Warning));
        assert_eq!(traffic_level(&counted(100, 50)), Some(Level::Critical));

        let look = |seen: &[(&str, u64, u64)]| -> BTreeMap<String, UpstreamStats> {
            seen.iter()
                .map(|(u, r, e)| ((*u).to_owned(), counted(*r, *e)))
                .collect()
        };
        let mut traffic = Traffic::default();
        // Its port had failed for another before.
        traffic.note(at(0), look(&[("a", 500, 500)]));
        assert_eq!(traffic.recent().requests, 0);
        traffic.note(at(60), look(&[("a", 540, 530)]));
        assert_eq!(traffic.recent(), counted(40, 30));
        // Replaced: what the old one did no longer counts.
        traffic.note(at(120), look(&[("b", 0, 0)]));
        assert_eq!(traffic.recent().requests, 0);
        traffic.note(at(180), look(&[("b", 30, 0)]));
        assert_eq!(traffic.recent(), counted(30, 0));
        // And neither does what is older than the window.
        traffic.note(at(600), look(&[("b", 90, 0)]));
        assert_eq!(traffic.recent().requests, 0);
    }

    #[tokio::test]
    async fn a_port_is_tried_for_real() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let answers = tokio::spawn(async move {
            for answer in ["HTTP/1.1 404 Not Found\r\n\r\n", "SSH-2.0-x\r\n", ""] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut asked = [0u8; 256];
                let _ = stream.read(&mut asked).await;
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        assert_eq!(speaks_http(port).await, Ok(()));
        assert!(
            speaks_http(port)
                .await
                .unwrap_err()
                .contains("not answer HTTP")
        );
        assert!(speaks_http(port).await.unwrap_err().contains("closes"));
        answers.await.unwrap();
        assert!(!accepts(port).await);
        assert!(
            speaks_http(port)
                .await
                .unwrap_err()
                .contains("no connection")
        );
    }
}
