//! The streams between the Control Plane and a node: an artifact on its
//! way, a connection to an instance.
//!
//! A node listens on nothing: the Control Plane asks for a stream on the
//! session of the node, with a **ticket** (random, for one node, used once,
//! forgotten when it is not used in time); the node dials the same address
//! as for its session, over mutual TLS too, says in the handshake that it is
//! a stream ([`STREAM`](hostrix_agent_protocol::tls::STREAM)) and starts with the ticket.

use std::path::Path;
use std::sync::PoisonError;
use std::time::Duration;

use hostrix_agent_protocol::{Command, Outcome};
use hostrix_artifacts::{ArtifactStore, StoredArtifact};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::InstanceId;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use crate::Registry;

/// A stream, as the Control Plane holds it.
pub type Stream = tokio_rustls::server::TlsStream<TcpStream>;

/// The length of a ticket.
const TICKET: usize = 64;

/// How long a node has to open a stream asked for.
const OPEN_WITHIN: Duration = Duration::from_secs(15);

/// How long an artifact has to reach a node.
const SEND_WITHIN: Duration = Duration::from_secs(900);

/// The streams asked for: their node, and who waits for them.
pub(crate) type Awaited =
    std::sync::Mutex<std::collections::HashMap<String, (String, oneshot::Sender<Stream>)>>;

/// A ticket, forgotten with its guard when it was not used.
pub(crate) struct Ticket<'a> {
    registry: &'a Registry,
    pub(crate) text: String,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.registry
            .awaited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.text);
    }
}

/// The error a node answered, if it did.
pub(crate) fn done(outcome: Outcome) -> HostrixResult<Outcome> {
    match outcome {
        Outcome::Failed { error } => Err(HostrixError::Unavailable(error)),
        done => Ok(done),
    }
}

impl Registry {
    pub(crate) fn ticket(
        &self,
        node: &str,
    ) -> HostrixResult<(Ticket<'_>, oneshot::Receiver<Stream>)> {
        let mut random = [0u8; TICKET / 2];
        getrandom::fill(&mut random)
            .map_err(|e| HostrixError::other(format!("no randomness for a ticket: {e}")))?;
        let text = crate::hex(&random);
        let (tx, rx) = oneshot::channel();
        self.awaited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(text.clone(), (node.to_owned(), tx));
        Ok((
            Ticket {
                registry: self,
                text,
            },
            rx,
        ))
    }

    /// Hands `stream`, opened by `node`, to who asked for it.
    pub(crate) async fn arrived(&self, node: &str, mut stream: Stream) -> HostrixResult<()> {
        let mut ticket = [0u8; TICKET];
        tokio::time::timeout(OPEN_WITHIN, stream.read_exact(&mut ticket))
            .await
            .map_err(|_| HostrixError::Timeout(format!("{node} opened a stream for nothing")))??;
        let ticket = String::from_utf8_lossy(&ticket).into_owned();
        let mut awaited = self.awaited.lock().unwrap_or_else(PoisonError::into_inner);
        // A ticket of another node stays for that one.
        if awaited.get(&ticket).is_none_or(|(of, _)| of != node) {
            return Err(HostrixError::Unauthenticated(format!(
                "{node} opened a stream nobody asked for"
            )));
        }
        if let Some((_, waiting)) = awaited.remove(&ticket) {
            let _ = waiting.send(stream);
        }
        Ok(())
    }

    /// A connection to `instance`, which runs on `node`.
    pub async fn connect(&self, node: &str, instance: InstanceId) -> HostrixResult<Stream> {
        let (ticket, stream) = self.ticket(node)?;
        let command = Command::Open {
            instance,
            ticket: ticket.text.clone(),
        };
        done(self.command(node, command, OPEN_WITHIN).await?)?;
        tokio::time::timeout(OPEN_WITHIN, stream)
            .await
            .map_err(|_| HostrixError::Timeout(format!("{node} opened no stream")))?
            .map_err(|_| HostrixError::Unavailable(format!("{node} opened no stream")))
    }

    /// Makes sure `node` has `artifact`, of `store`: sent unless it has it.
    /// The bundle is made in `scratch`.
    pub async fn send_artifact(
        &self,
        node: &str,
        store: &ArtifactStore,
        artifact: &StoredArtifact,
        scratch: &Path,
    ) -> HostrixResult<()> {
        let record =
            serde_json::to_value(artifact).map_err(|e| HostrixError::other(e.to_string()))?;
        let fetch = |ticket: Option<String>| Command::Fetch {
            record: record.clone(),
            ticket,
        };
        if done(self.command(node, fetch(None), SEND_WITHIN).await?).is_ok() {
            return Ok(());
        }
        tokio::fs::create_dir_all(scratch).await?;
        let file = scratch.join(format!("{}-{node}.bundle", artifact.build));
        let sent = async {
            store.bundle(artifact.app, artifact.build, &file).await?;
            let (ticket, stream) = self.ticket(node)?;
            let mut bundle = tokio::fs::File::open(&file).await?;
            let _sending = crate::agent::AbortOnDrop(tokio::spawn(async move {
                if let Ok(mut stream) = stream.await {
                    let sent = tokio::io::copy(&mut bundle, &mut stream).await;
                    // Cut short, the node refuses it.
                    if let Err(error) = sent {
                        tracing::warn!(%error, "an artifact was not sent whole");
                    }
                    let _ = stream.shutdown().await;
                }
            }));
            let command = fetch(Some(ticket.text.clone()));
            done(self.command(node, command, SEND_WITHIN).await?)
        }
        .await;
        let _ = tokio::fs::remove_file(&file).await;
        sent?;
        tracing::info!(node, build = %artifact.build, bytes = artifact.bytes, "artifact sent");
        Ok(())
    }
}
