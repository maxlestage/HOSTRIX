//! What comes before the Control Plane is updated: the release is checked,
//! the server backed up, then the nodes updated, one after the other.
//!
//! `hostrix-agent` asks for it ([`Rollout::begin`]) and replaces `hostrixd`
//! only once it is [`Phase::Ready`]. In this order:
//!
//! 1. the release is fetched, its signature checked, and what it does not go
//!    with **stops everything before anything changes**: this version (or
//!    that of a node) does not go to it directly, a node it would no longer
//!    speak with, a protocol this `hostrixd` does not speak;
//! 2. the server is **backed up** ([`Precaution`]); without a backup,
//!    nothing goes on;
//! 3. each node is held out of placement, given the program, awaited with
//!    its instances, then taken back. **The first that does not come back
//!    stops the others**, and the Control Plane stays as it is.
//!
//! A node that is away, or too old to update by itself, is left as it is
//! when the new release still speaks with it, and said.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hostrix_agent_protocol::{Command, Outcome, VERSIONS};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::SharedClock;
use hostrix_database::models::NodeRecord;
use hostrix_update::{Keys, NODE_PROGRAM, Release, Releases, Signed, is_newer};
use serde::{Deserialize, Serialize};

use crate::Registry;

/// The bytes of the program in one message.
const PART: usize = 256 * 1024;
/// How long a node has to answer a part.
const PART_WITHIN: Duration = Duration::from_secs(60);
/// The version of the protocol the updates of the nodes came with.
const SINCE: i64 = 2;

/// What is done before anything is replaced.
#[async_trait]
pub trait Precaution: Send + Sync {
    /// Backs the server up: the name of the backup.
    async fn take(&self) -> HostrixResult<String>;
}

/// Where the preparation of an update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// The release is fetched and checked.
    Checking,
    /// The server is backed up.
    BackingUp,
    /// The nodes are updated.
    Nodes,
    /// Done: the Control Plane may be replaced.
    Ready,
    /// Stopped: the Control Plane stays as it is.
    Failed,
}

/// Where a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    /// Its turn is to come.
    Waiting,
    /// It is being updated.
    Updating,
    /// It runs the new version.
    Updated,
    /// Left as it is; the note says why.
    Left,
    /// It did not come back on the new version.
    Failed,
}

/// What happens to a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Its name.
    pub node: String,
    /// The version it ran.
    pub from: Option<String>,
    /// Where it is.
    pub state: StepState,
    /// Why it is left, or failed.
    pub note: Option<String>,
}

/// The preparation of an update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preparation {
    /// The version it goes to.
    pub version: String,
    /// Where it is.
    pub phase: Phase,
    /// Whether the release is signed by a key known here.
    pub signed: bool,
    /// The backup made first.
    pub backup: Option<String>,
    /// The nodes, in their order.
    pub nodes: Vec<Step>,
    /// Why it stopped.
    pub error: Option<String>,
    /// When it began.
    pub started_at: DateTime<Utc>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
}

/// Prepares the updates of the Control Plane.
#[derive(Clone)]
pub struct Rollout {
    releases: Arc<dyn Releases>,
    keys: Keys,
    current: String,
    registry: Option<Registry>,
    precaution: Arc<dyn Precaution>,
    clock: SharedClock,
    node_timeout: Duration,
    now: Arc<Mutex<Option<Preparation>>>,
}

impl std::fmt::Debug for Rollout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rollout")
            .field("current", &self.current)
            .field("now", &self.preparation())
            .finish_non_exhaustive()
    }
}

/// What to do with a node, decided before anything changes.
enum Fate {
    Update,
    Done,
    Leave(String),
}

/// What becomes of `node` when the Control Plane at `ours` goes to
/// `release`; an error stops everything.
fn fate(
    node: &NodeRecord,
    connected: bool,
    release: &Release,
    keys: &Keys,
) -> Result<Fate, String> {
    let name = &node.name;
    let Some(software) = node.software.as_deref() else {
        return Ok(Fate::Leave("it never connected".into()));
    };
    if !is_newer(&release.version, software) {
        return Ok(Fate::Done);
    }
    let by_itself = node.protocol.is_some_and(|p| p >= SINCE);
    if connected && by_itself && !keys.is_empty() {
        return match release.refuses(software) {
            Some(why) => Err(format!("{name}: {why}")),
            None if !release.speaks_with(VERSIONS) => Err(format!(
                "{name} would no longer speak with this hostrixd: {:?} there, {VERSIONS:?} here",
                release.protocols
            )),
            None => Ok(Fate::Update),
        };
    }
    let why = if !connected {
        "it is not connected"
    } else if !by_itself {
        "it is too old to update by itself"
    } else {
        "no key of the releases is known"
    };
    let speaks = node
        .protocol
        .and_then(|p| u16::try_from(p).ok())
        .is_some_and(|p| release.speaks_with(&[p]));
    if speaks {
        Ok(Fate::Leave(format!("{why}: still at {software}")))
    } else {
        Err(format!(
            "{name} ({software}) would no longer be spoken with by {}, and {why}: update it or revoke it first",
            release.version
        ))
    }
}

impl Rollout {
    /// Prepares the updates of the Control Plane at `current` to what
    /// `releases` holds, signed by one of `keys`.
    pub fn new(
        releases: Arc<dyn Releases>,
        keys: Keys,
        current: &str,
        precaution: Arc<dyn Precaution>,
        clock: SharedClock,
    ) -> Self {
        Rollout {
            releases,
            keys,
            current: current.to_owned(),
            registry: None,
            precaution,
            clock,
            node_timeout: Duration::from_secs(300),
            now: Arc::default(),
        }
    }

    /// The nodes it updates first, each having `timeout` to come back.
    #[must_use]
    pub fn with_nodes(mut self, registry: Registry, timeout: Duration) -> Self {
        self.registry = Some(registry);
        self.node_timeout = timeout;
        self
    }

    /// The version that runs here.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// Whether the releases must be signed: a key is known.
    pub fn signed(&self) -> bool {
        !self.keys.is_empty()
    }

    /// The last preparation, or the one under way.
    pub fn preparation(&self) -> Option<Preparation> {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn note(&self, change: impl FnOnce(&mut Preparation)) {
        if let Some(now) = self
            .now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            change(now);
        }
    }

    fn step(&self, node: &str, state: StepState, note: Option<String>) {
        self.note(|now| {
            if let Some(step) = now.nodes.iter_mut().find(|s| s.node == node) {
                step.state = state;
                step.note = note;
            }
        });
    }

    /// Begins to prepare the update to `version`, one at a time; how it
    /// goes is read in [`Rollout::preparation`]. `unsigned`: a release
    /// nobody signed is taken too (never by the nodes).
    pub fn begin(&self, version: &str, unsigned: bool) -> HostrixResult<Preparation> {
        if !hostrix_update::is_version(version) {
            return Err(HostrixError::invalid(format!(
                "`{version}` is not a version"
            )));
        }
        if !is_newer(version, &self.current) {
            return Err(HostrixError::Conflict(format!(
                "{version} is not newer than {}",
                self.current
            )));
        }
        let begun = Preparation {
            version: version.to_owned(),
            phase: Phase::Checking,
            signed: false,
            backup: None,
            nodes: Vec::new(),
            error: None,
            started_at: self.clock.now(),
            ended_at: None,
        };
        {
            let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
            if now.as_ref().is_some_and(|p| p.ended_at.is_none()) {
                return Err(HostrixError::Conflict(
                    "an update is already being prepared".into(),
                ));
            }
            *now = Some(begun.clone());
        }
        let (rollout, version) = (self.clone(), version.to_owned());
        tokio::spawn(async move {
            let outcome = rollout.prepare(&version, unsigned).await;
            let ended = rollout.clock.now();
            rollout.note(|now| {
                now.ended_at = Some(ended);
                match &outcome {
                    Ok(()) => now.phase = Phase::Ready,
                    Err(error) => {
                        now.phase = Phase::Failed;
                        now.error = Some(error.to_string());
                    }
                }
            });
            match outcome {
                Ok(()) => {
                    tracing::info!(%version, "the update is ready: backed up, the nodes done")
                }
                Err(error) => tracing::error!(%version, %error, "the update is stopped"),
            }
        });
        Ok(begun)
    }

    async fn prepare(&self, version: &str, unsigned: bool) -> HostrixResult<()> {
        let unsigned = unsigned && self.keys.is_empty();
        let (release, signed) =
            hostrix_update::latest(self.releases.as_ref(), &self.keys, unsigned).await?;
        if release.version != version {
            return Err(HostrixError::Conflict(format!(
                "the latest release is {}, not {version}",
                release.version
            )));
        }
        if let Some(why) = release.refuses(&self.current) {
            return Err(HostrixError::Conflict(why));
        }
        self.note(|now| now.signed = !unsigned);

        // Every node looked at before anything changes.
        let mut steps = Vec::new();
        let mut blocked = Vec::new();
        if let Some(registry) = &self.registry {
            for node in registry.nodes().await? {
                if node.state == "revoked" {
                    continue;
                }
                let (state, note) =
                    match fate(&node, registry.connected(&node.name), &release, &self.keys) {
                        Ok(Fate::Update) => (StepState::Waiting, None),
                        Ok(Fate::Done) => (StepState::Updated, None),
                        Ok(Fate::Leave(why)) => (StepState::Left, Some(why)),
                        Err(why) => {
                            blocked.push(why.clone());
                            (StepState::Failed, Some(why))
                        }
                    };
                steps.push(Step {
                    node: node.name,
                    from: node.software,
                    state,
                    note,
                });
            }
        }
        self.note(|now| now.nodes = steps.clone());
        if !blocked.is_empty() {
            return Err(HostrixError::Conflict(blocked.join("; ")));
        }

        self.note(|now| now.phase = Phase::BackingUp);
        let backup = self.precaution.take().await?;
        tracing::info!(%backup, "backed up before the update");
        self.note(|now| {
            now.backup = Some(backup);
            now.phase = Phase::Nodes;
        });

        steps.retain(|step| step.state == StepState::Waiting);
        let Some(registry) = self.registry.as_ref().filter(|_| !steps.is_empty()) else {
            return Ok(());
        };
        let archive = hostrix_update::archive(self.releases.as_ref(), &release).await?;
        let program = hostrix_update::program(&archive, NODE_PROGRAM)?;
        for step in steps {
            self.step(&step.node, StepState::Updating, None);
            let done = registry
                .update_node(&step.node, &release, &signed, &program, self.node_timeout)
                .await;
            match done {
                Ok(()) => self.step(&step.node, StepState::Updated, None),
                Err(error) => {
                    self.step(&step.node, StepState::Failed, Some(error.to_string()));
                    return Err(HostrixError::Unavailable(format!(
                        "{} did not take {version}: {error}; the others and the Control Plane stay as they are",
                        step.node
                    )));
                }
            }
        }
        Ok(())
    }
}

impl Registry {
    /// Gives `node` the `program` of `release` and waits until it is back on
    /// it with its instances, at most `within`; held out of placement
    /// meanwhile, and after when it is not back at all.
    pub async fn update_node(
        &self,
        node: &str,
        release: &Release,
        signed: &Signed,
        program: &[u8],
        within: Duration,
    ) -> HostrixResult<()> {
        let before = self.stores.nodes().settings(node).await?;
        let mut held = before.clone();
        held.held = true;
        held.reason = Some(format!("updated to {}", release.version));
        self.stores.nodes().set_settings(held).await?;
        self.publish(node, "updating");
        let outcome = self.replace(node, release, signed, program, within).await;
        // Back, on one version or the other: as it was before.
        if self.connected(node) {
            let mut settings = self.stores.nodes().settings(node).await?;
            settings.held = before.held;
            settings.reason = before.reason;
            self.stores.nodes().set_settings(settings).await?;
        }
        self.publish(
            node,
            if outcome.is_ok() {
                "updated"
            } else {
                "update_failed"
            },
        );
        outcome
    }

    async fn replace(
        &self,
        node: &str,
        release: &Release,
        signed: &Signed,
        program: &[u8],
        within: Duration,
    ) -> HostrixResult<()> {
        let was = self.stores.nodes().get(node).await?;
        let link = self.link(node);
        let ask = async |command: Command, within: Duration| match self
            .command(node, command, within)
            .await?
        {
            Outcome::Failed { error } => Err(HostrixError::Unavailable(error)),
            _ => Ok(()),
        };
        ask(
            Command::UpdateOffer {
                manifest: signed.manifest.clone(),
                signature: signed.signature.clone(),
            },
            PART_WITHIN,
        )
        .await?;
        let mut offset = 0u64;
        for part in program.chunks(PART) {
            let data = base64::engine::general_purpose::STANDARD.encode(part);
            ask(Command::UpdateChunk { offset, data }, PART_WITHIN).await?;
            offset += part.len() as u64;
        }
        // What it runs stops and starts with it: not to be moved meanwhile.
        self.expect_back(node, within);
        match self.command(node, Command::UpdateSwitch, PART_WITHIN).await {
            Ok(Outcome::Failed { error }) => return Err(HostrixError::Unavailable(error)),
            // It may go before its answer comes: whether it is back says all.
            Ok(_) | Err(HostrixError::Unavailable(_)) => {}
            Err(error) => return Err(error),
        }

        let deadline = tokio::time::Instant::now() + within;
        loop {
            // Another connection than the one it left by.
            let again = self
                .link(node)
                .filter(|new| !link.as_ref().is_some_and(|old| old.same_channel(new)))
                .is_some_and(|new| !new.is_closed());
            let now = self.stores.nodes().get(node).await?;
            let software = now.software.as_deref().unwrap_or_default();
            if again && software == release.version && now.instances >= was.instances {
                return Ok(());
            }
            if again && software != release.version {
                return Err(HostrixError::Unavailable(format!(
                    "it came back on {software}: the new program did not work there"
                )));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(HostrixError::Timeout(if again {
                    format!(
                        "{} of its {} instances are back after {within:?}",
                        now.instances, was.instances
                    )
                } else {
                    format!("it is not back after {within:?}")
                }));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The connection of `name` now.
    fn link(&self, name: &str) -> Option<tokio::sync::mpsc::Sender<crate::Outgoing>> {
        self.links
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }
}
