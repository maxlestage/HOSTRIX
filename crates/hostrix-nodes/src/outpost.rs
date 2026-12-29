//! What a node needs to run the instances of the deployments, beside its
//! runtime:
//!
//! - **their artifacts** ([`Outpost::fetch`]): received once, their files
//!   checked against the digest the Control Plane recorded at the build,
//!   kept in the store of the node as long as its retention says;
//! - **their runtimes** ([`Outpost::runtimes`]): Node.js or Go in the
//!   version of the release, installed by the node from its publisher,
//!   checked as on the server of hostrixd;
//! - **their traffic** ([`Outpost::open`]): the node connects to the
//!   instance on its loopback, then to the Control Plane, over mutual TLS
//!   again, and joins the two. Nothing listens on the network of the node;
//! - **their logs** ([`Outpost::logs`]): read from where the Control Plane
//!   stopped.
//!
//! The Control Plane does not know the folders of the node: it writes
//! [`ARTIFACTS`] and [`RUNTIMES`] in their place, which the node replaces
//! ([`Outpost::resolve`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::controls::Controls;
use crate::identity::Credentials;
use base64::Engine as _;
use hostrix_agent_protocol::{ARTIFACTS, LOGS_PART, Outcome, RUNTIMES, tls};
use hostrix_artifacts::{ArtifactStore, StoredArtifact};
use hostrix_contracts::edge::EdgeConfig;
use hostrix_contracts::model::InstanceSpec;
use hostrix_contracts::node::HealthWatch;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId, InstanceId};
use hostrix_dependency::{InstallRequest, Runtime, RuntimeProvider, RuntimeRequest};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// How long a stream has to be opened.
const DIAL_WITHIN: Duration = Duration::from_secs(10);

/// What a bundle may take over the files of its artifact: its record, its
/// headers, what does not compress.
const BUNDLE_MARGIN: u64 = 64 * 1024 * 1024;

/// The most the configuration of an edge may take.
const EDGE_CONFIG_MAX: u64 = 256 * 1024 * 1024;

/// How a node opens a stream to its Control Plane.
#[derive(Clone)]
pub struct Dialer {
    control: Controls,
    credentials: Arc<Credentials>,
}

impl std::fmt::Debug for Dialer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dialer")
            .field("control", &self.control)
            .finish_non_exhaustive()
    }
}

impl Dialer {
    /// Streams to the server `control` says, proved by `credentials`.
    pub fn new(control: Controls, credentials: Arc<Credentials>) -> Self {
        Dialer {
            control,
            credentials,
        }
    }

    /// The stream the Control Plane waits for under `ticket`.
    pub async fn dial(
        &self,
        ticket: &str,
    ) -> HostrixResult<tokio_rustls::client::TlsStream<TcpStream>> {
        let dialing = async {
            let socket = TcpStream::connect(self.control.current()).await?;
            let _ = socket.set_nodelay(true);
            let connector = tokio_rustls::TlsConnector::from(self.credentials.stream()?);
            let mut stream = connector
                .connect(tls::control_server_name(), socket)
                .await
                .map_err(|e| HostrixError::Unavailable(format!("the handshake failed: {e}")))?;
            stream.write_all(ticket.as_bytes()).await?;
            stream.flush().await?;
            HostrixResult::Ok(stream)
        };
        tokio::time::timeout(DIAL_WITHIN, dialing)
            .await
            .map_err(|_| HostrixError::Timeout("the Control Plane did not answer".into()))?
    }
}

/// How long a node keeps what it ran of an application that runs there no
/// more: deleted, or gone to other nodes. Needed again, it is sent again.
const IDLE_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);
/// The most the file of an instance holds on its node, once read.
const LOGS_LARGEST: u64 = 32 * 1024 * 1024;

/// What a node runs the instances of the deployments with.
#[derive(Debug, Clone)]
pub struct Outpost {
    artifacts: ArtifactStore,
    runtimes_root: PathBuf,
    runtimes: Option<Arc<dyn RuntimeProvider>>,
    logs: PathBuf,
    dialer: Dialer,
}

impl Outpost {
    /// The artifacts of the instances in `artifacts`, their runtimes in
    /// `runtimes_root`, what they write in `logs` (`<instance>.log`), and
    /// the streams opened with `dialer`.
    pub fn new(
        artifacts: ArtifactStore,
        runtimes_root: impl Into<PathBuf>,
        logs: impl Into<PathBuf>,
        dialer: Dialer,
    ) -> Self {
        Outpost {
            artifacts,
            runtimes_root: runtimes_root.into(),
            runtimes: None,
            logs: logs.into(),
            dialer,
        }
    }

    /// The same, installing the runtimes the instances need with `provider`.
    #[must_use]
    pub fn with_runtimes(mut self, provider: Arc<dyn RuntimeProvider>) -> Self {
        self.runtimes = Some(provider);
        self
    }

    fn here(&self, path: &str) -> Option<String> {
        let (root, rest) = if let Some(rest) = path.strip_prefix(ARTIFACTS) {
            (self.artifacts.root(), rest)
        } else {
            let rest = path.strip_prefix(RUNTIMES)?;
            (self.runtimes_root.as_path(), rest)
        };
        Some(format!("{}{rest}", root.display()))
    }

    fn path_variable(&self, env: &mut std::collections::BTreeMap<String, String>) {
        if let Some(path) = env.get_mut("PATH") {
            let parts: Vec<String> = path
                .split(':')
                .map(|part| self.here(part).unwrap_or_else(|| part.to_owned()))
                .collect();
            *path = parts.join(":");
        }
    }

    /// Puts the folders of this node in `spec`.
    pub fn resolve(&self, spec: &mut InstanceSpec) {
        if let Some(here) = self.here(&spec.artifact.location) {
            spec.artifact.location = here;
        }
        self.path_variable(&mut spec.env);
    }

    /// Puts the folders of this node in `watch`.
    pub fn resolve_watch(&self, watch: &mut HealthWatch) {
        if let Some(here) = watch
            .dir
            .as_deref()
            .and_then(Path::to_str)
            .and_then(|dir| self.here(dir))
        {
            watch.dir = Some(here.into());
        }
        self.path_variable(&mut watch.env);
    }

    /// Makes the runtimes in the `PATH` of `spec` (resolved) ready.
    pub async fn runtimes(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        let path = spec.env.get("PATH").map(String::as_str).unwrap_or_default();
        for dir in path.split(':').map(Path::new) {
            let Ok(inside) = dir.strip_prefix(&self.runtimes_root) else {
                continue;
            };
            if dir.is_dir() {
                continue;
            }
            let mut parts = inside.iter().filter_map(|p| p.to_str());
            let (Some(name), Some(version)) = (parts.next(), parts.next()) else {
                return Err(HostrixError::invalid(format!(
                    "{} is not the folder of a runtime",
                    dir.display()
                )));
            };
            let missing = || {
                HostrixError::Unavailable(format!(
                    "this node has not {name} {version} and does not install it"
                ))
            };
            let runtime = Runtime::ALL
                .into_iter()
                .find(|r| r.name() == name)
                .ok_or_else(missing)?;
            let provider = self
                .runtimes
                .as_ref()
                .filter(|p| p.provides(runtime))
                .ok_or_else(missing)?;
            provider
                .install(&InstallRequest::for_this_server(&RuntimeRequest {
                    runtime,
                    requirement: version.parse()?,
                    source: "the release".to_owned(),
                }))
                .await?;
            if !dir.is_dir() {
                return Err(missing());
            }
        }
        Ok(())
    }

    /// Makes the artifact of `record` ready: see
    /// [`hostrix_agent_protocol::Command::Fetch`]. The artifacts of its
    /// application no longer needed go, but those of the builds `in_use`;
    /// all those of the applications that left this node long ago, too.
    pub async fn fetch(
        &self,
        record: serde_json::Value,
        ticket: Option<&str>,
        in_use: &[(AppId, BuildId)],
    ) -> HostrixResult<()> {
        let expected: StoredArtifact = serde_json::from_value(record)
            .map_err(|e| HostrixError::invalid(format!("the record does not read: {e}")))?;
        if let Ok(have) = self.artifacts.get(expected.app, expected.build).await
            && have.sha256 == expected.sha256
            && self.artifacts.verify(&have).await.is_ok()
        {
            self.artifacts.touch(expected.app)?;
            return Ok(());
        }
        let Some(ticket) = ticket else {
            return Err(HostrixError::not_found("artifact", expected.build));
        };
        let incoming = self.artifacts.root().join(".incoming");
        tokio::fs::create_dir_all(&incoming).await?;
        let file = incoming.join(format!("{}.bundle", expected.build));
        let received = async {
            let limit = expected.bytes.saturating_add(BUNDLE_MARGIN);
            let mut stream = self.dialer.dial(ticket).await?.take(limit);
            let mut out = tokio::fs::File::create(&file).await?;
            tokio::io::copy(&mut stream, &mut out).await?;
            out.sync_all().await?;
            self.artifacts.receive(&file, &expected).await
        }
        .await;
        let _ = tokio::fs::remove_file(&file).await;
        received?;
        let keep = in_use.iter().map(|(_, build)| *build);
        let keep: Vec<BuildId> = keep.chain([expected.build]).collect();
        if let Err(error) = self.artifacts.clean(expected.app, &keep).await {
            tracing::warn!(app = %expected.app, %error, "old artifacts not removed");
        }
        let apps = in_use.iter().map(|(app, _)| *app);
        let apps = apps.chain([expected.app]).collect();
        match self.artifacts.forget_idle(&apps, IDLE_KEPT).await {
            Ok(0) => {}
            Ok(apps) => tracing::info!(apps, "what applications left here removed"),
            Err(error) => tracing::warn!(%error, "what applications left here stays"),
        }
        Ok(())
    }

    /// What this node answers for as an edge, read from the stream of
    /// `ticket`: whole, as its `digest` says.
    pub async fn edge_config(&self, digest: &str, ticket: &str) -> HostrixResult<EdgeConfig> {
        let mut bytes = Vec::new();
        self.dialer
            .dial(ticket)
            .await?
            .take(EDGE_CONFIG_MAX)
            .read_to_end(&mut bytes)
            .await?;
        if crate::digest(&bytes) != digest {
            return Err(HostrixError::invalid(
                "the configuration of the edge did not come whole",
            ));
        }
        serde_json::from_slice(&bytes).map_err(|e| {
            HostrixError::invalid(format!("the configuration of the edge does not read: {e}"))
        })
    }

    /// Joins the instance listening on `port` to the stream of `ticket`.
    pub async fn open(&self, port: u16, ticket: &str) -> HostrixResult<()> {
        let mut instance =
            tokio::time::timeout(DIAL_WITHIN, TcpStream::connect(("127.0.0.1", port)))
                .await
                .map_err(|_| {
                    HostrixError::Timeout("the instance does not accept connections".into())
                })??;
        let _ = instance.set_nodelay(true);
        let mut stream = self.dialer.dial(ticket).await?;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut instance, &mut stream).await;
        });
        Ok(())
    }

    /// What `instance` wrote from `offset`; its file removed once read to
    /// its end, when it is over (`last`).
    pub fn logs(&self, instance: InstanceId, offset: u64, last: bool) -> HostrixResult<Outcome> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let path = self.logs.join(format!("{instance}.log"));
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Outcome::Logs {
                    data: String::new(),
                    next: offset,
                });
            }
            Err(e) => return Err(e.into()),
        };
        let length = file.metadata()?.len();
        // Emptied since (the whole of it is asked to forget it).
        let offset = if offset > length && !last { 0 } else { offset };
        // Read whole, or written too fast to be: it starts again from
        // nothing, rather than fill the disk.
        let behind = length.saturating_sub(offset);
        if !last && length >= LOGS_LARGEST && (behind == 0 || behind > LOGS_LARGEST * 4) {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_len(0)?;
            return Ok(Outcome::Logs {
                data: String::new(),
                next: 0,
            });
        }
        let mut bytes = Vec::new();
        if offset < length {
            file.seek(SeekFrom::Start(offset))?;
            file.take(LOGS_PART).read_to_end(&mut bytes)?;
        }
        let next = offset + bytes.len() as u64;
        if last && next >= length {
            std::fs::remove_file(&path)?;
        }
        Ok(Outcome::Logs {
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
            next,
        })
    }
}
