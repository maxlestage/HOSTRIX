//! The Control Plane on several servers: this one waits until it leads, and
//! stops as soon as it does not any more. Started again (systemd), it waits.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hostrix_artifacts::ArtifactStore;
use hostrix_config::HostrixConfig;
use hostrix_contracts::ports::Runtime;
use hostrix_contracts::prelude::*;
use hostrix_core::clock::{Clock, SystemClock};
use hostrix_database::{Database, DatabaseOptions};
use hostrix_native::broker::{AgentUnits, SOCKET};
use hostrix_native::systemd::SystemdRuntime;
use hostrix_quorum::kinds::Peer;
use hostrix_quorum::member::{Lead, Rhythm};
use hostrix_quorum::quorum::{Leading, Quorum, Settings, check};
use hostrix_quorum::replica::{Files, Keeper};

/// What every server has of the data directory: the keys, the authorities,
/// the certificates, the internal addresses and the plugins approved.
const SHARED: &[&str] = &[
    "secrets",
    "cluster",
    "region",
    "ssl",
    "network",
    "plugins/installed",
    "plugins/state.json",
    "quorum/ca",
];

/// What a backup has of it: a server that comes back is the one its nodes and
/// its regions know, that deploys again the files that were sent. Its keys are sealed apart; a quorum begins again with it.
pub const SAVED: &[&str] = &[
    "cluster",
    "region",
    "ssl",
    "network",
    "plugins/installed",
    "plugins/state.json",
    "sent",
    hostrix_config::CHOSEN,
    hostrix_config::CHOSEN_BACKUPS,
    hostrix_config::ADDED_CHANNELS,
    hostrix_config::CHOSEN_PROVIDER,
];

/// The database backups kept, one folder for each time this server led.
const LEADS_KEPT: usize = 2;

fn settings(config: &HostrixConfig) -> HostrixResult<Option<Settings>> {
    let Some(listen) = config.quorum.listen else {
        return Ok(None);
    };
    let me = Peer {
        name: config.quorum.name.clone(),
        address: config.quorum.address.clone(),
    };
    check(&me).map_err(|e| HostrixError::Config(format!("[quorum]: {e}")))?;
    Ok(Some(Settings {
        dir: config.paths.data_dir.join("quorum"),
        me,
        listen,
        ticket: config.quorum.ticket.clone(),
        rhythm: Rhythm::default(),
        artifacts: Some(ArtifactStore::new(
            config.paths.artifacts(),
            Arc::new(SystemClock),
        )),
        sent: Some(ArtifactStore::new(
            config.paths.sent(),
            Arc::new(SystemClock),
        )),
    }))
}

fn files(config: &HostrixConfig) -> Files {
    Files::new(&config.paths.data_dir, SHARED)
}

/// This server, chosen by the others.
pub struct Chosen {
    quorum: Quorum,
    lead: Lead,
    fence: u64,
    rebuilt: bool,
}

/// Waits until this server leads, then puts the state of the quorum in
/// place of its own. `None`: it is alone, there is nothing to wait for;
/// `Some(None)`: asked to stop meanwhile.
///
/// The ports of the proxy that systemd keeps open (`inherited`) close each
/// connection meanwhile: whoever tries goes to another server, instead of
/// waiting for an answer.
pub async fn wait(
    config: &HostrixConfig,
    inherited: &[std::net::TcpListener],
) -> HostrixResult<Option<Option<Chosen>>> {
    let Some(settings) = settings(config)? else {
        return Ok(None);
    };
    let shutdown = crate::Shutdown::listen()?;
    let name = settings.me.name.clone();
    let quorum = Quorum::open(settings).await?;
    tracing::info!(%name, "this server waits: it leads when the others choose it");
    let app = hostrix_api::quorum::standby(quorum.clone());
    let server = hostrix_api::bind(app, config.api.listen).await?;
    let (chosen, over) = tokio::sync::oneshot::channel::<()>();
    let answering = tokio::spawn(server.with_graceful_shutdown(async move {
        let _ = over.await;
    }));
    let copying = {
        let quorum = quorum.clone();
        tokio::spawn(async move { quorum.follow_artifacts().await })
    };
    let mut closing = tokio::task::JoinSet::new();
    for port in inherited {
        port.set_nonblocking(true)?;
        let port = tokio::net::TcpListener::from_std(port.try_clone()?)?;
        closing.spawn(async move {
            loop {
                if port.accept().await.is_err() {
                    // Out of files for now, or the port is gone.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        });
    }
    // Another may lead, and run the applications: what this one ran before goes.
    let stopping = tokio::spawn(stop_instances(config.clone()));
    let lead = tokio::select! {
        lead = quorum.lead() => Some(lead?),
        signal = shutdown.asked() => {
            tracing::info!(signal = signal?, "stopping: this server was waiting");
            None
        }
    };
    if let Err(error) = stopping.await {
        tracing::warn!(%error, "the applications left here were not all looked at");
    }
    // The artifacts are those of this server from now on.
    copying.abort();
    let _ = copying.await;
    closing.shutdown().await;
    // Its port is the one of the API.
    let _ = chosen.send(());
    let _ = answering.await;
    let Some(lead) = lead else {
        quorum.stop().await?;
        return Ok(Some(None));
    };
    tracing::info!(%name, term = lead.term(), "this server leads");
    let rebuilt = quorum
        .rebuild(&lead, &files(config), &config.paths.database())
        .await?;
    // Unlike the term, it never begins again.
    let fence = quorum.fence(&lead).await?;
    if rebuilt {
        apart(config, fence)?;
    }
    Ok(Some(Some(Chosen {
        quorum,
        lead,
        fence,
        rebuilt,
    })))
}

/// Stops the instances of this server that outlived hostrixd: containers, and
/// services (`native_isolation = "systemd"`).
async fn stop_instances(config: HostrixConfig) {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let mut runtimes: Vec<Arc<dyn Runtime>> = Vec::new();
    if config.deployments.native_isolation == "systemd" {
        let agent = Arc::new(AgentUnits::new(SOCKET));
        runtimes.push(Arc::new(SystemdRuntime::new(agent, Arc::clone(&clock))));
    }
    if let Ok(engine) = hostrix_container::DockerEngine::connect(hostrix_container::DOCKER_SOCKET) {
        let containers = hostrix_container::ContainerRuntime::new(Arc::new(engine), clock);
        runtimes.push(Arc::new(
            containers.with_secrets_dir(crate::instance_secrets(&config)),
        ));
    }
    let mut stopping = tokio::task::JoinSet::new();
    for runtime in runtimes {
        let left = match runtime.left().await {
            Ok(left) => left,
            Err(error) => {
                tracing::warn!(%error, "the applications left here are not known");
                continue;
            }
        };
        for one in left {
            let runtime = Arc::clone(&runtime);
            stopping.spawn(async move {
                match runtime.stop(one.instance, 10).await {
                    Ok(_) => tracing::info!(instance = %one.instance, "stopped: this server waits"),
                    Err(error) => {
                        tracing::warn!(instance = %one.instance, %error, "not stopped");
                    }
                }
            });
        }
    }
    stopping.join_all().await;
}

/// What this server wrote by itself the last time it led may hold what no
/// majority had: the copy of the audit log starts anew, the one there was
/// is kept beside.
fn apart(config: &HostrixConfig, fence: u64) -> HostrixResult<()> {
    let head = crate::audit_head_file(config);
    if head.exists() {
        std::fs::remove_file(head)?;
    }
    let audit = config.paths.backups().join("audit");
    if audit.is_dir() {
        std::fs::rename(
            &audit,
            audit.with_file_name(format!("audit-before-{fence}")),
        )?;
    }
    Ok(())
}

/// The backups of the database of one lead do not follow those of another:
/// each has its folder. The last ones are kept.
fn backups_of(dir: &Path, fence: u64) -> HostrixResult<PathBuf> {
    let mine = dir.join(format!("leader-{fence:020}"));
    std::fs::create_dir_all(&mine)?;
    let mut leads: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str()?.strip_prefix("leader-"))
                .is_some_and(|fence| fence.len() == 20 && fence.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect();
    leads.sort();
    let old = leads.len().saturating_sub(LEADS_KEPT);
    for lead in &leads[..old] {
        std::fs::remove_dir_all(lead)?;
    }
    Ok(mine)
}

impl Chosen {
    /// The database of this server as the leader opens it.
    pub fn options(&self, mut options: DatabaseOptions) -> HostrixResult<DatabaseOptions> {
        options.replication = Some(Keeper::replication(&self.lead));
        if let Some(backup) = &mut options.backup {
            backup.dir = backups_of(&backup.dir, self.fence)?;
            // Empty for each lead: what the others have is what counts.
            backup.restore_required = false;
        }
        Ok(options)
    }

    /// Whether the state comes from the others.
    pub fn rebuilt(&self) -> bool {
        self.rebuilt
    }

    /// Leads, with the `database` open: everything done from now on goes to
    /// the others, and the process ends the moment it may not lead any more.
    pub async fn lead(
        self,
        config: &HostrixConfig,
        database: Arc<Database>,
    ) -> HostrixResult<Leader> {
        let retiring = Arc::new(AtomicBool::new(false));
        let asked = Arc::clone(&retiring);
        let watched = self.lead.clone();
        // On a thread of its own: whatever the others are busy with.
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("quorum-watch".into())
            .spawn(move || {
                runtime.block_on(watched.lost());
                if asked.load(Ordering::SeqCst) {
                    return;
                }
                tracing::error!(
                    "this server does not lead any more: it stops at once, and waits once started again"
                );
                // Nothing may be done past this: another may lead in a moment.
                std::process::exit(EXIT_NOT_LEADING);
            })?;
        let leading = Leading::open(&self.quorum, self.lead, files(config), database).await?;
        let leading = Arc::new(leading);
        let tending = Arc::clone(&leading);
        tokio::spawn(async move { tending.tend().await });
        Ok(Leader {
            quorum: self.quorum,
            leading,
            retiring,
        })
    }
}

/// This server while it leads.
pub struct Leader {
    quorum: Quorum,
    leading: Arc<Leading>,
    retiring: Arc<AtomicBool>,
}

/// How long a leader that stops waits for another to take its place.
const HANDOVER: Duration = Duration::from_secs(2);

impl Leader {
    /// What it leads.
    pub fn leading(&self) -> Arc<Leading> {
        Arc::clone(&self.leading)
    }

    /// Stops leading, this server being stopped: the others have everything,
    /// and one of them leads at once.
    pub async fn retire(self) -> HostrixResult<()> {
        if let Err(error) = self.leading.keep().await {
            tracing::error!(%error, "the others do not have what was done last");
        }
        self.retiring.store(true, Ordering::SeqCst);
        let lead = self.leading.lead();
        lead.member().step_aside().await?;
        let _ = tokio::time::timeout(HANDOVER, lead.lost()).await;
        self.quorum.stop().await
    }
}

/// How hostrixd ends when it does not lead any more: an error for systemd,
/// which starts it again.
pub const EXIT_NOT_LEADING: i32 = 75;

/// `--quorum-alone`: this server goes on without the others, lost for good.
pub async fn go_on_alone(config: &HostrixConfig) -> HostrixResult<usize> {
    let settings = settings(config)?
        .ok_or_else(|| HostrixError::Config("[quorum] listen is not set".into()))?;
    Quorum::go_on_alone(&settings).await
}
