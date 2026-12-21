//! The node side of the protocol: what `hostrix-node` runs on a remote
//! machine, around the same Data Plane as the Control Plane's own machine
//! ([`DataPlane`]): nothing of the runtime is written twice.
//!
//! - it says hello with its name and the versions it speaks, and stops if
//!   it is refused;
//! - it sends a heartbeat every [`NodeAgent::heartbeat`]: what it has free
//!   ([`CapacityProbe`]) and how many instances it runs;
//! - it executes each command in a task of its own (a health check that
//!   waits never delays a heartbeat) and answers it with its outcome.

use std::sync::Arc;
use std::time::Duration;

use hostrix_agent_protocol::{
    Capacity, Command, Message, Outcome, Receiver, Sender, VERSIONS, frame,
};
use hostrix_contracts::node::{DataPlane, NodeInfo};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::SharedClock;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::CONTROL;

/// What the machine has free.
pub trait CapacityProbe: Send + Sync {
    /// Now.
    fn capacity(&self) -> Capacity;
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
        Command::Keep { spec, watch } => {
            node.keep(*spec, watch);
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
    /// The version of its software.
    pub software: String,
}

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
}

impl NodeAgent {
    fn now_ms(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }

    /// Talks with the Control Plane on `stream` until it closes it, or
    /// refuses the node.
    pub async fn run<S>(&self, stream: S) -> HostrixResult<Ended>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut reader, mut writer) = tokio::io::split(stream);
        let mut sender = Sender::new(self.key, &self.name, VERSIONS[VERSIONS.len() - 1])?;
        let mut receiver = Receiver::new(self.key, CONTROL);
        let hello = Message::Hello {
            node: NodeInfo {
                id: self.name.clone(),
                name: self.name.clone(),
            },
            versions: VERSIONS.to_vec(),
            software: self.software.clone(),
        };
        frame::write(&mut writer, &sender.seal(&hello, self.now_ms())?).await?;
        let Some(answer) = frame::read(&mut reader).await? else {
            return Ok(Ended::Closed);
        };
        match receiver.open(&answer, self.now_ms())? {
            Message::Welcome { version } => sender.speak(version),
            Message::Refused { reason, .. } => return Ok(Ended::Refused(reason)),
            other => {
                return Err(HostrixError::Unauthenticated(format!(
                    "the Control Plane answered the hello with {other:?}"
                )));
            }
        }
        tracing::info!(node = %self.name, "welcomed by the Control Plane");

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
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let beat = Message::Heartbeat {
                        capacity: self.capacity.capacity(),
                        instances: u32::try_from(self.node.running()).unwrap_or(u32::MAX),
                    };
                    frame::write(&mut writer, &sender.seal(&beat, self.now_ms())?).await?;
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
                        Message::Command { id, command } => {
                            let node = Arc::clone(&self.node);
                            let done_tx = done_tx.clone();
                            tokio::spawn(async move {
                                let outcome = execute(node.as_ref(), command).await;
                                let _ = done_tx.send(Message::Done { id, outcome }).await;
                            });
                        }
                        Message::Refused { reason, .. } => break Ok(Ended::Refused(reason)),
                        Message::Unknown => {
                            let answer = Message::Unsupported { seq: envelope.seq };
                            frame::write(&mut writer, &sender.seal(&answer, self.now_ms())?).await?;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// A task stopped when its guard goes, however `run` ends (an error, or
/// the agent itself stopped): the connection is never left half open.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
