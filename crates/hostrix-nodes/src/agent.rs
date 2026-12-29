//! The node side of the protocol: what `hostrix-node` runs on a remote
//! machine, around the same Data Plane as the Control Plane's own machine
//! ([`DataPlane`]): nothing of the runtime is written twice.
//!
//! - it says hello with its name and the versions it speaks, and stops if
//!   it is refused;
//! - it sends a heartbeat every [`NodeAgent::heartbeat`]: what it has free
//!   ([`CapacityProbe`]) and how many instances it runs;
//! - it executes each command in a task of its own (a health check that
//!   waits never delays a heartbeat) and answers it with its outcome;
//! - alone ([`crate::journal`]): it keeps on its disk the instances it was
//!   told to keep and starts them again when it restarts
//!   ([`NodeAgent::restore`]); it queues its events; connected again, it
//!   sends what it runs ([`Message::Inventory`]) and its events, dropped once
//!   acknowledged ([`Message::Ack`]);
//! - it takes another program of itself, signed, and restarts on it
//!   ([`crate::software`]).

use std::sync::Arc;
use std::time::Duration;

use hostrix_agent_protocol::{
    Capacity, Command, HELLO, InstanceUsage, Machine, Message, Outcome, Receiver, Sender,
    TAKES_INSTANCES, VERSIONS, frame,
};
use hostrix_contracts::cloud::ResourceId;
use hostrix_contracts::edge::{EdgeConfig, EdgeReport, Purge};
use hostrix_contracts::node::{DataPlane, NodeInfo, NodeInstance};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::SharedClock;
use hostrix_core::id::AppId;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::CONTROL;
use crate::identity::Credentials;
use crate::journal::Journal;
use crate::outpost::Outpost;
use crate::software::Software;

/// What the machine has free.
pub trait CapacityProbe: Send + Sync {
    /// Now.
    fn capacity(&self) -> Capacity;

    /// What the machine is made of; `None`: it cannot say.
    fn machine(&self) -> Option<Machine> {
        None
    }

    /// What `instances` use now, those that can be measured.
    fn usage(&self, instances: &[NodeInstance]) -> Vec<InstanceUsage> {
        let _ = instances;
        Vec::new()
    }
}

/// A capacity that does not change (tests, or a machine that cannot say).
#[derive(Debug, Clone, Copy, Default)]
pub struct FixedCapacity(pub Capacity);

impl CapacityProbe for FixedCapacity {
    fn capacity(&self) -> Capacity {
        self.0
    }
}

/// Executes `command` on `node`.
pub async fn execute(node: &dyn DataPlane, command: Command) -> Outcome {
    let failed = |error: HostrixError| Outcome::Failed {
        error: error.to_string(),
    };
    match command {
        Command::Reserve { app, instance } => match node.reserve(app, instance) {
            Ok(port) => Outcome::Port { port },
            Err(error) => failed(error),
        },
        Command::Start { spec } => match node.start(&spec).await {
            Ok(()) => Outcome::Ok,
            Err(error) => failed(error),
        },
        Command::WaitHealthy {
            instance,
            port,
            watch,
        } => match node.wait_healthy(instance, port, &watch).await {
            Ok(()) => Outcome::Ok,
            Err(error) => failed(error),
        },
        Command::Keep {
            spec,
            watch,
            restart,
        } => {
            if restart {
                node.keep(*spec, watch);
            } else {
                node.watch(spec.instance, spec.port, watch);
            }
            Outcome::Ok
        }
        Command::Retire { instance, grace } => {
            node.retire(instance, grace).await;
            Outcome::Ok
        }
        Command::Forget { instance } => {
            node.forget(instance);
            Outcome::Ok
        }
        Command::Instances { app } => Outcome::Instances {
            instances: node.instances_of(app),
        },
        // Asked of the node itself ([`NodeAgent::perform`]).
        Command::Fetch { .. } | Command::Open { .. } | Command::Logs { .. } => Outcome::Failed {
            error: "this node does not take the instances of the deployments".into(),
        },
        Command::Database { .. } | Command::OpenDatabase { .. } => Outcome::Failed {
            error: "this node runs no database".into(),
        },
        Command::EdgeReport | Command::EdgeConfig { .. } | Command::EdgePurge { .. } => {
            Outcome::Failed {
                error: "this node is not an edge".into(),
            }
        }
        // Taken by the node itself, in its session.
        Command::UpdateOffer { .. } | Command::UpdateChunk { .. } | Command::UpdateSwitch => {
            Outcome::Failed {
                error: "this node does not update by itself".into(),
            }
        }
        Command::Identity { .. } => Outcome::Failed {
            error: "this node keeps no certificate".into(),
        },
    }
}

/// A node, as it runs on its machine.
#[derive(Clone)]
pub struct NodeAgent {
    /// Its name, that of its certificate.
    pub name: String,
    /// The key of its messages.
    pub key: [u8; 32],
    /// What runs its instances.
    pub node: Arc<dyn DataPlane>,
    /// What it has free.
    pub capacity: Arc<dyn CapacityProbe>,
    /// Its clock.
    pub clock: SharedClock,
    /// Between two heartbeats.
    pub heartbeat: Duration,
    /// For how long the Control Plane may say nothing before it is left for
    /// the next one ([`QUIET`]).
    pub quiet: Duration,
    /// The version of its software.
    pub software: String,
    /// What it keeps on its disk: its last validated configuration, its
    /// events.
    pub journal: Arc<Journal>,
    /// How its own program is replaced; `None`: it is not.
    pub updates: Option<Arc<Software>>,
    /// What it proves itself with, replaced when the Control Plane says so.
    pub credentials: Arc<Credentials>,
    /// What it runs the instances of the deployments with; `None`: it
    /// takes none.
    pub outpost: Option<Arc<Outpost>>,
    /// Its databases; `None`: it runs none.
    pub databases: Option<Arc<dyn NodeDatabases>>,
    /// What answers the visitors near them; `None`: it is not an edge.
    pub edge: Option<Arc<dyn NodeEdge>>,
}

/// What a node does as an edge.
#[async_trait::async_trait]
pub trait NodeEdge: Send + Sync {
    /// What it does now.
    async fn report(&self) -> EdgeReport;

    /// Applies `config`, whose digest is `digest`, from the next request,
    /// and keeps it for its next start.
    async fn apply(&self, digest: &str, config: EdgeConfig) -> HostrixResult<()>;

    /// No longer gives `purges` from its cache; nothing at all when `all`.
    async fn purge(&self, all: bool, purges: Vec<(AppId, Purge)>) -> HostrixResult<()>;
}

/// The databases of a node.
#[async_trait::async_trait]
pub trait NodeDatabases: Send + Sync {
    /// Does what is asked of them ([`Command::Database`]).
    async fn call(&self, call: serde_json::Value) -> HostrixResult<serde_json::Value>;

    /// The port of the loopback one listens on.
    async fn port(&self, id: ResourceId) -> HostrixResult<u16>;
}

/// Between two looks at what runs.
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// Whether `command` is about the program of the node itself.
fn is_update(command: &Command) -> bool {
    matches!(
        command,
        Command::UpdateOffer { .. } | Command::UpdateChunk { .. } | Command::UpdateSwitch
    )
}

/// For how long the Control Plane may say nothing: it is asked three times
/// meanwhile.
pub const QUIET: Duration = Duration::from_secs(15);

/// What is written to the Control Plane, that fails when it takes nothing of it
/// for too long: its machine stopped.
struct Taken<W> {
    into: W,
    quiet: Duration,
    /// Until when, since it takes nothing.
    until: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl<W> Taken<W> {
    fn new(into: W, quiet: Duration) -> Self {
        Taken {
            into,
            quiet,
            until: None,
        }
    }

    /// `done`, or an error when that has been awaited for too long.
    fn or_silent<T>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        done: std::task::Poll<std::io::Result<T>>,
    ) -> std::task::Poll<std::io::Result<T>> {
        if done.is_ready() {
            self.until = None;
            return done;
        }
        let quiet = self.quiet;
        let until = self
            .until
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(quiet)));
        until.as_mut().poll(cx).map(|()| {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                silent().to_string(),
            ))
        })
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for Taken<W> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let done = std::pin::Pin::new(&mut self.into).poll_write(cx, bytes);
        self.or_silent(cx, done)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let done = std::pin::Pin::new(&mut self.into).poll_flush(cx);
        self.or_silent(cx, done)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.into).poll_shutdown(cx)
    }
}

fn silent() -> HostrixError {
    HostrixError::Timeout("the Control Plane says nothing any more".into())
}

/// The most events sent in one message.
const EVENTS_PER_MESSAGE: usize = 500;

impl std::fmt::Debug for NodeAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeAgent")
            .field("name", &self.name)
            .field("heartbeat", &self.heartbeat)
            .finish_non_exhaustive()
    }
}

/// How a session with the Control Plane ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It closed the connection: connect again.
    Closed,
    /// It refused the node: do not connect again before something changes.
    Refused(String),
    /// It gave the node another program, checked and in place: start on it.
    Updated,
}

impl NodeAgent {
    fn now_ms(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }

    /// Talks with the Control Plane on `stream` until it closes it, or
    /// refuses the node. A connection cut while the node writes is closed
    /// too, not an error.
    pub async fn run<S>(&self, stream: S) -> HostrixResult<Ended>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        match self.session(stream).await {
            Err(HostrixError::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(Ended::Closed)
            }
            other => other,
        }
    }

    async fn session<S>(&self, stream: S) -> HostrixResult<Ended>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, writer) = tokio::io::split(stream);
        let mut writer = Taken::new(writer, self.quiet);
        let mut sender = Sender::new(self.key, &self.name, HELLO)?;
        let mut receiver = Receiver::new(self.key, CONTROL);
        let hello = Message::Hello {
            node: NodeInfo {
                id: self.name.clone(),
                name: self.name.clone(),
            },
            versions: VERSIONS.to_vec(),
            software: self.software.clone(),
            arch: Some(hostrix_update::ARCH.to_owned()),
            machine: self.capacity.machine(),
        };
        frame::write(&mut writer, &sender.seal(&hello, self.now_ms())?).await?;
        let quiet = self.quiet;
        let answer = tokio::time::timeout(quiet, frame::read(&mut reader)).await;
        let Some(answer) = answer.map_err(|_| silent())?? else {
            return Ok(Ended::Closed);
        };
        let version = match receiver.open(&answer, self.now_ms())? {
            Message::Welcome { version, fence } => {
                self.journal.obey(fence)?;
                sender.speak(version);
                version
            }
            Message::Refused { reason, .. } => return Ok(Ended::Refused(reason)),
            other => {
                return Err(HostrixError::Unauthenticated(format!(
                    "the Control Plane answered the hello with {other:?}"
                )));
            }
        };
        tracing::info!(node = %self.name, "welcomed by the Control Plane");
        // The program of an update proved itself: it is kept.
        if let Some(updates) = &self.updates {
            updates.confirm();
        }

        // Resynchronized: what runs here, then what happened while alone.
        let lost = self.journal.take_lost()?;
        if lost > 0 {
            self.journal.push(hostrix_contracts::events::Event::new(
                self.clock.as_ref(),
                None,
                hostrix_contracts::events::EventKind::Alert {
                    severity: hostrix_contracts::events::Severity::Warning,
                    message: format!(
                        "{lost} events of the node {} were lost while it was alone (queue full)",
                        self.name
                    ),
                },
            ))?;
        }
        let mut said = self.node.all_instances();
        let inventory = Message::Inventory {
            instances: said.clone(),
        };
        frame::write(&mut writer, &sender.seal(&inventory, self.now_ms())?).await?;
        let mut sent_upto = 0;
        self.flush(&mut writer, &mut sender, &mut sent_upto).await?;

        // Frames read in a task of their own: reading is not cancellable.
        let (incoming_tx, mut incoming) = mpsc::channel(64);
        let _reading = AbortOnDrop(tokio::spawn(async move {
            loop {
                let next = frame::read(&mut reader).await;
                let stop = !matches!(next, Ok(Some(_)));
                if incoming_tx.send(next).await.is_err() || stop {
                    break;
                }
            }
        }));
        let (done_tx, mut done) = mpsc::channel::<Message>(64);
        let mut tick = tokio::time::interval(self.heartbeat);
        // Looked at in a task of its own: a container engine that does not
        // answer never delays a heartbeat.
        let node = Arc::clone(&self.node);
        let _looking = AbortOnDrop(tokio::spawn(async move {
            loop {
                node.refresh().await;
                tokio::time::sleep(LOOK_EVERY).await;
            }
        }));
        let mut look = tokio::time::interval(LOOK_EVERY);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ask = tokio::time::interval(quiet / 3);
        ask.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut alive = tokio::time::Instant::now() + quiet;
        loop {
            tokio::select! {
                // Its machine stopped, or the way to it: nothing closes such
                // a connection before a quarter of an hour, and another server
                // may lead already.
                () = tokio::time::sleep_until(alive) => break Err(silent()),
                _ = tick.tick() => {
                    let beat = Message::Heartbeat {
                        capacity: self.capacity.capacity(),
                        instances: u32::try_from(self.node.running()).unwrap_or(u32::MAX),
                    };
                    frame::write(&mut writer, &sender.seal(&beat, self.now_ms())?).await?;
                    if version >= TAKES_INSTANCES {
                        let instances = self.capacity.usage(&self.node.all_instances());
                        if !instances.is_empty() {
                            let usage = Message::Usage { instances };
                            frame::write(&mut writer, &sender.seal(&usage, self.now_ms())?).await?;
                        }
                    }
                    self.flush(&mut writer, &mut sender, &mut sent_upto).await?;
                }
                // None, and it answers how far it has them: so it is there.
                _ = ask.tick() => {
                    let none = Message::Events { events: Vec::new() };
                    frame::write(&mut writer, &sender.seal(&none, self.now_ms())?).await?;
                }
                // What runs, as it is after the answers sent already: said
                // when it changed.
                _ = look.tick(), if version >= TAKES_INSTANCES => {
                    let now = self.node.all_instances();
                    if now != said {
                        said.clone_from(&now);
                        let changed = Message::Inventory { instances: now };
                        frame::write(&mut writer, &sender.seal(&changed, self.now_ms())?).await?;
                    }
                }
                Some(answer) = done.recv() => {
                    frame::write(&mut writer, &sender.seal(&answer, self.now_ms())?).await?;
                }
                next = incoming.recv() => {
                    let envelope = match next {
                        Some(Ok(Some(envelope))) => envelope,
                        Some(Err(error)) => break Err(error),
                        Some(Ok(None)) | None => break Ok(Ended::Closed),
                    };
                    match receiver.open(&envelope, self.now_ms())? {
                        Message::Command { id, command } if is_update(&command) => {
                            let last = matches!(command, Command::UpdateSwitch);
                            let outcome = match &self.updates {
                                Some(updates) => updates.take(command).await,
                                None => execute(self.node.as_ref(), command).await,
                            };
                            let switched = last && outcome == Outcome::Ok;
                            let answer = Message::Done { id, outcome };
                            frame::write(&mut writer, &sender.seal(&answer, self.now_ms())?).await?;
                            if switched {
                                break Ok(Ended::Updated);
                            }
                        }
                        Message::Command {
                            id,
                            command: Command::Identity { ca_pem, cert_pem, key_pem },
                        } => {
                            let kept = self.credentials.take(Some(ca_pem), cert_pem, key_pem);
                            let outcome = match kept {
                                Ok(()) => Outcome::Ok,
                                Err(error) => Outcome::Failed { error: error.to_string() },
                            };
                            let answer = Message::Done { id, outcome };
                            frame::write(&mut writer, &sender.seal(&answer, self.now_ms())?).await?;
                        }
                        Message::Command { id, mut command } => {
                            self.resolve(&mut command);
                            // The configuration validated: kept on the disk.
                            match &command {
                                Command::Keep {
                                    spec,
                                    watch,
                                    restart,
                                } => {
                                    self.journal
                                        .keep((**spec).clone(), watch.clone(), *restart)?;
                                }
                                Command::Retire { instance, .. } | Command::Forget { instance } => {
                                    self.journal.drop_instance(*instance)?;
                                }
                                _ => {}
                            }
                            let agent = self.clone();
                            let done_tx = done_tx.clone();
                            tokio::spawn(async move {
                                let outcome = agent.perform(command).await;
                                let _ = done_tx.send(Message::Done { id, outcome }).await;
                            });
                        }
                        Message::Refused { reason, .. } => break Ok(Ended::Refused(reason)),
                        Message::Ack { upto } => self.journal.ack(upto)?,
                        Message::Unknown => {
                            let answer = Message::Unsupported { seq: envelope.seq };
                            frame::write(&mut writer, &sender.seal(&answer, self.now_ms())?).await?;
                        }
                        _ => {}
                    }
                    // An update takes a while, here.
                    alive = tokio::time::Instant::now() + quiet;
                }
            }
        }
    }
}

impl NodeAgent {
    /// Puts the folders of this node in `command`.
    fn resolve(&self, command: &mut Command) {
        let Some(outpost) = &self.outpost else {
            return;
        };
        match command {
            Command::Start { spec } => outpost.resolve(spec),
            Command::WaitHealthy { watch, .. } => outpost.resolve_watch(watch),
            Command::Keep { spec, watch, .. } => {
                outpost.resolve(spec);
                outpost.resolve_watch(watch);
            }
            _ => {}
        }
    }

    /// Does what `command` asks: what is for the node itself, or for its
    /// Data Plane.
    async fn perform(&self, command: Command) -> Outcome {
        let Some(outpost) = &self.outpost else {
            return execute(self.node.as_ref(), command).await;
        };
        let answer = match command {
            Command::Database { call } => match &self.databases {
                Some(databases) => {
                    let done = databases.call(call).await;
                    done.map(|answer| Outcome::Database { answer })
                }
                None => return execute(self.node.as_ref(), Command::Database { call }).await,
            },
            Command::OpenDatabase { id, ticket } => match &self.databases {
                Some(databases) => match databases.port(id).await {
                    Ok(port) => outpost.open(port, &ticket).await.map(|()| Outcome::Ok),
                    Err(error) => Err(error),
                },
                None => {
                    let command = Command::OpenDatabase { id, ticket };
                    return execute(self.node.as_ref(), command).await;
                }
            },
            Command::EdgeReport => match &self.edge {
                Some(edge) => Ok(Outcome::Edge {
                    report: Box::new(edge.report().await),
                }),
                None => return execute(self.node.as_ref(), Command::EdgeReport).await,
            },
            Command::EdgeConfig { digest, ticket } => match &self.edge {
                Some(edge) => {
                    let applied = async {
                        let config = outpost.edge_config(&digest, &ticket).await?;
                        edge.apply(&digest, config).await
                    };
                    applied.await.map(|()| Outcome::Ok)
                }
                None => {
                    let command = Command::EdgeConfig { digest, ticket };
                    return execute(self.node.as_ref(), command).await;
                }
            },
            Command::EdgePurge { all, purges } => match &self.edge {
                Some(edge) => edge.purge(all, purges).await.map(|()| Outcome::Ok),
                None => {
                    let command = Command::EdgePurge { all, purges };
                    return execute(self.node.as_ref(), command).await;
                }
            },
            Command::Fetch { record, ticket } => {
                let in_use: Vec<_> = self
                    .journal
                    .kept()
                    .iter()
                    .map(|k| (k.spec.app, k.spec.artifact.build))
                    .collect();
                outpost
                    .fetch(record, ticket.as_deref(), &in_use)
                    .await
                    .map(|()| Outcome::Ok)
            }
            Command::Open { instance, ticket } => match self.node.instance(instance) {
                Ok(found) => outpost
                    .open(found.port, &ticket)
                    .await
                    .map(|()| Outcome::Ok),
                Err(error) => Err(error),
            },
            Command::Logs {
                instance,
                offset,
                last,
            } => outpost.logs(instance, offset, last),
            Command::Start { spec } => match outpost.runtimes(&spec).await {
                Ok(()) => return execute(self.node.as_ref(), Command::Start { spec }).await,
                Err(error) => Err(error),
            },
            other => return execute(self.node.as_ref(), other).await,
        };
        answer.unwrap_or_else(|error| Outcome::Failed {
            error: error.to_string(),
        })
    }

    /// Sends the events queued after `sent_upto`, if any.
    async fn flush<W>(
        &self,
        writer: &mut W,
        sender: &mut Sender,
        sent_upto: &mut u64,
    ) -> HostrixResult<()>
    where
        W: AsyncWrite + Unpin,
    {
        let events = self.journal.pending(*sent_upto, EVENTS_PER_MESSAGE);
        let Some(last) = events.last() else {
            return Ok(());
        };
        *sent_upto = last.seq;
        let message = Message::Events { events };
        frame::write(writer, &sender.seal(&message, self.now_ms())?).await
    }

    /// Starts again what the node keeps and does not run (it restarted,
    /// alone or not): its applications go on without the Control Plane.
    /// Answers how many were started.
    pub async fn restore(&self) -> HostrixResult<usize> {
        let mut started = 0;
        for kept in self.journal.kept() {
            let id = kept.spec.instance;
            if self
                .node
                .instance(id)
                .is_ok_and(|i| i.status.state.is_alive())
            {
                continue;
            }
            let mut spec = kept.spec;
            let outcome = async {
                spec.port = self.node.reserve(spec.app, id)?;
                self.node.start(&spec).await?;
                self.node.wait_healthy(id, spec.port, &kept.watch).await?;
                if kept.restart {
                    self.node.keep(spec.clone(), kept.watch.clone());
                } else {
                    self.node.watch(id, spec.port, kept.watch.clone());
                }
                self.journal
                    .keep(spec.clone(), kept.watch.clone(), kept.restart)
            }
            .await;
            match outcome {
                Ok(()) => {
                    tracing::info!(instance = %id, port = spec.port, "started again from the journal");
                    started += 1;
                }
                Err(error) => {
                    tracing::warn!(instance = %id, %error, "not started again");
                    self.node.forget(id);
                }
            }
        }
        Ok(started)
    }
}

/// A task stopped when its guard goes, however `run` ends (an error, or
/// the agent itself stopped): the connection is never left half open.
pub(crate) struct AbortOnDrop(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test(start_paused = true)]
    async fn a_control_plane_that_takes_nothing_is_left() {
        let quiet = Duration::from_secs(15);
        let (mut there, here) = tokio::io::duplex(1024);
        let mut writer = Taken::new(here, quiet);
        // Slow, but it takes some of it each time.
        let reading = tokio::spawn(async move {
            let mut some = [0; 1024];
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_secs(10)).await;
                there.read_exact(&mut some).await.unwrap();
            }
            there
        });
        writer.write_all(&[7; 10 * 1024]).await.unwrap();
        let _there = reading.await.unwrap();
        // Nothing more, and nothing closes the connection.
        let since = tokio::time::Instant::now();
        let error = writer.write_all(&[7; 2048]).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(since.elapsed().as_secs(), quiet.as_secs());
    }
}
