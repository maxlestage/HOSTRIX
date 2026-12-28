//! hostrixd has no privilege; making a systemd service needs one. The root
//! agent serves [`AgentUnits`] on a Unix socket, as narrowly as it can:
//!
//! - only the user of hostrixd may connect (its uid, checked by the kernel:
//!   `SO_PEERCRED`), the socket itself readable by its group only;
//! - it is asked for an instance (an [`InstanceSpec`]), never for a unit:
//!   it writes the unit itself, by its own [`UnitSettings`] (a user of the
//!   application's own, the hardening), so hostrixd cannot ask for root, a
//!   path or a directive;
//! - only the services of instances (`hostrix-<instance>.service`) are
//!   started, stopped or read;
//! - what applications may reach of each other is asked the same way
//!   ([`Segmenter`]): which ports each application listens on and may
//!   reach, never a rule; the agent writes the rules itself, for the ports
//!   it keeps and no other;
//! - one request a connection, a line of JSON, at most [`MAX_REQUEST`].

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::ports::Left;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, InstanceId};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use crate::systemd::UnitHost;

#[cfg(doc)]
use crate::systemd::UnitSettings;

/// The socket of the agent, by default.
pub const SOCKET: &str = "/run/hostrix/units.sock";

/// The largest request.
pub const MAX_REQUEST: u64 = 1024 * 1024;

/// The largest answer: some 200 bytes for each service.
const MAX_ANSWER: u64 = 16 * 1024 * 1024;

/// What hostrixd asks.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Start { spec: Box<InstanceSpec> },
    Stop { instance: InstanceId },
    Show { instance: InstanceId },
    Left,
    Runs { spec: Box<InstanceSpec> },
    Network { apps: Vec<Reach> },
}

/// What one application listens on and may reach, on the server itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reach {
    /// The application.
    pub app: AppId,
    /// The ports of its instances.
    #[serde(default)]
    pub own: BTreeSet<u16>,
    /// The service ports of the applications it may reach.
    #[serde(default)]
    pub reach: BTreeSet<u16>,
    /// The addresses of its containers.
    #[serde(default)]
    pub addresses: BTreeSet<Ipv4Addr>,
}

/// Keeps applications apart on the internal network: each reaches its own
/// instances and what it was given, nothing else.
#[async_trait]
pub trait Segmenter: Send + Sync + std::fmt::Debug {
    /// From now on, `apps` says who reaches what: all of it replaces what
    /// was said before.
    async fn segment(&self, apps: &[Reach]) -> HostrixResult<()>;
}

/// What the agent answers.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Answer {
    #[serde(default)]
    show: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left: Vec<Left>,
    #[serde(default)]
    runs: bool,
    #[serde(default)]
    error: Option<String>,
}

/// The services of the instances, made by `hostrix-agent` on request.
#[derive(Debug, Clone)]
pub struct AgentUnits {
    socket: PathBuf,
    logs: Option<PathBuf>,
}

impl AgentUnits {
    /// Asks the agent listening on `socket`.
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        AgentUnits {
            socket: socket.into(),
            logs: None,
        }
    }

    /// Makes the file of each instance in `logs` before its service: systemd
    /// would make it for root alone, and nobody could collect what it says.
    pub fn with_logs(mut self, logs: impl Into<PathBuf>) -> Self {
        self.logs = Some(logs.into());
        self
    }

    async fn ask(&self, request: &Request) -> HostrixResult<Answer> {
        let mut stream = tokio::net::UnixStream::connect(&self.socket)
            .await
            .map_err(|e| {
                HostrixError::Unavailable(format!(
                    "hostrix-agent does not answer on {}: {e}",
                    self.socket.display()
                ))
            })?;
        let mut line =
            serde_json::to_vec(request).map_err(|e| HostrixError::other(e.to_string()))?;
        line.push(b'\n');
        stream.write_all(&line).await?;
        stream.shutdown().await?;
        let mut text = String::new();
        stream.take(MAX_ANSWER).read_to_string(&mut text).await?;
        let answer: Answer = serde_json::from_str(&text)
            .map_err(|e| HostrixError::other(format!("hostrix-agent answered {text:?}: {e}")))?;
        match answer.error {
            Some(error) => Err(HostrixError::Unavailable(format!("hostrix-agent: {error}"))),
            None => Ok(answer),
        }
    }
}

#[async_trait]
impl UnitHost for AgentUnits {
    async fn start(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        if let Some(logs) = &self.logs {
            std::fs::create_dir_all(logs)?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs.join(format!("{}.log", spec.instance)))?;
        }
        self.ask(&Request::Start {
            spec: Box::new(spec.clone()),
        })
        .await
        .map(|_| ())
    }

    async fn stop(&self, instance: InstanceId) -> HostrixResult<()> {
        self.ask(&Request::Stop { instance }).await.map(|_| ())
    }

    async fn show(&self, instance: InstanceId) -> HostrixResult<String> {
        Ok(self
            .ask(&Request::Show { instance })
            .await?
            .show
            .unwrap_or_default())
    }

    async fn left(&self) -> HostrixResult<Vec<Left>> {
        Ok(self.ask(&Request::Left).await?.left)
    }

    async fn runs(&self, spec: &InstanceSpec) -> HostrixResult<bool> {
        let spec = Box::new(spec.clone());
        Ok(self.ask(&Request::Runs { spec }).await?.runs)
    }
}

#[async_trait]
impl Segmenter for AgentUnits {
    async fn segment(&self, apps: &[Reach]) -> HostrixResult<()> {
        self.ask(&Request::Network {
            apps: apps.to_vec(),
        })
        .await
        .map(|_| ())
    }
}

/// Opens `path` for the broker: the old socket replaced, readable and
/// writable by its owner and group only.
pub fn bind(path: &Path) -> HostrixResult<tokio::net::UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(path);
    let listener = tokio::net::UnixListener::bind(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    }
    Ok(listener)
}

/// Serves `host` to the clients of `listener` whose uid is `allowed`
/// (anyone when `None`: tests), until the listener fails. `segmenter`
/// keeps the applications apart; without one, asking for it is refused.
pub async fn serve(
    listener: tokio::net::UnixListener,
    host: Arc<dyn UnitHost>,
    segmenter: Option<Arc<dyn Segmenter>>,
    allowed: Option<u32>,
) -> HostrixResult<()> {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                // Out of files for a moment, most often.
                tracing::warn!(%error, "a request for a service was not accepted");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let host = Arc::clone(&host);
        let segmenter = segmenter.clone();
        tokio::spawn(async move {
            if let Err(error) = answer(stream, host.as_ref(), segmenter.as_deref(), allowed).await {
                tracing::warn!(%error, "a request for a service failed");
            }
        });
    }
}

fn done(outcome: HostrixResult<()>) -> HostrixResult<Answer> {
    outcome.map(|()| Answer::default())
}

async fn answer(
    stream: tokio::net::UnixStream,
    host: &dyn UnitHost,
    segmenter: Option<&dyn Segmenter>,
    allowed: Option<u32>,
) -> HostrixResult<()> {
    let uid = stream.peer_cred()?.uid();
    let (reader, mut writer) = stream.into_split();
    // Read in every case: a socket closed on unread bytes is reset, and the
    // client would not get the answer.
    let mut line = String::new();
    BufReader::new(reader.take(MAX_REQUEST))
        .read_line(&mut line)
        .await?;
    let reply = if allowed.is_some_and(|a| a != uid) {
        Answer {
            error: Some(format!("uid {uid} may not ask for services")),
            ..Answer::default()
        }
    } else {
        match serde_json::from_str::<Request>(&line) {
            Err(e) => Answer {
                error: Some(format!("not a request: {e}")),
                ..Answer::default()
            },
            Ok(request) => {
                let outcome = match request {
                    Request::Start { spec } => done(host.start(&spec).await),
                    Request::Stop { instance } => done(host.stop(instance).await),
                    Request::Show { instance } => host.show(instance).await.map(|show| Answer {
                        show: Some(show),
                        ..Answer::default()
                    }),
                    Request::Left => host.left().await.map(|left| Answer {
                        left,
                        ..Answer::default()
                    }),
                    Request::Runs { spec } => host.runs(&spec).await.map(|runs| Answer {
                        runs,
                        ..Answer::default()
                    }),
                    Request::Network { apps } => match segmenter {
                        Some(segmenter) => done(segmenter.segment(&apps).await),
                        None => Err(HostrixError::Unavailable(
                            "the applications are not kept apart on this server ([network] \
                             between_apps and [firewall] enabled)"
                                .into(),
                        )),
                    },
                };
                outcome.unwrap_or_else(|e| Answer {
                    error: Some(e.to_string()),
                    ..Answer::default()
                })
            }
        }
    };
    let text = serde_json::to_vec(&reply).map_err(|e| HostrixError::other(e.to_string()))?;
    writer.write_all(&text).await?;
    writer.shutdown().await?;
    Ok(())
}
