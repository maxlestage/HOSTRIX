//! # Hostrix hostrix-container
//!
//! Containers, through the API of the Docker Engine on its Unix socket
//! (no `docker` command): images, containers and networks.
//!
//! - [`ContainerEngine`] is what HOSTRIX needs from an engine;
//!   [`DockerEngine`] speaks to Docker (or Podman's compatible socket)
//!   with bollard; [`MemoryEngine`] only pretends, for tests and the
//!   simulated platform;
//! - [`image`] builds images from a Dockerfile, the project's or one
//!   written from the plan;
//! - [`ContainerRuntime`] runs instances as containers behind the
//!   [`Runtime`] port of the core: the image of the artifact, the variables
//!   of the release and `PORT`, the port published on `127.0.0.1` only, the
//!   network of HOSTRIX, labels naming the application, the instance and
//!   the release, restarted when it fails, stopped gracefully then removed;
//!   not as root, with its limits (memory without swap, CPU, processes),
//!   its named volumes kept across deployments, every capability dropped.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use bollard::Docker;
use bollard::exec::StartExecResults;
use bollard::models::{
    ContainerCreateBody, HostConfig, NetworkCreateRequest, PortBinding, RestartPolicy,
    RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, ListContainersOptionsBuilder,
    ListNetworksOptionsBuilder, RemoveContainerOptionsBuilder, StopContainerOptionsBuilder,
};
use futures_util::StreamExt as _;
use hostrix_contracts::model::{
    ExecutionMode, InstanceSpec, InstanceState, InstanceStatus, runs_once,
};
use hostrix_contracts::ports::{CommandCheck, Left, LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::InstanceId;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;

mod buildkit;
pub mod image;
pub mod registries;
mod user;

/// The default socket of the Docker Engine.
pub const DOCKER_SOCKET: &str = "/var/run/docker.sock";
/// The network every container of HOSTRIX joins.
pub const NETWORK: &str = "hostrix";
/// The network they join when applications are kept apart: its containers
/// do not reach each other directly, only what the server lets them.
pub const NETWORK_APART: &str = "hostrix-apart";
/// What tells Docker a bridge network lets its containers reach each
/// other.
const BRIDGE_ICC: &str = "com.docker.network.bridge.enable_icc";
/// The label naming the application of a container.
pub const LABEL_APP: &str = "dev.hostrix.app";
/// The label naming the instance of a container.
pub const LABEL_INSTANCE: &str = "dev.hostrix.instance";
/// The label naming the release of a container.
pub const LABEL_RELEASE: &str = "dev.hostrix.release";
/// The label holding the port of the instance.
pub const LABEL_PORT: &str = "dev.hostrix.port";
/// The label that names the background process it is.
pub const LABEL_PROCESS: &str = "dev.hostrix.process";
/// The label holding how the container was made, its variables apart: the next
/// hostrixd keeps those it would make the same.
pub const LABEL_MADE: &str = "dev.hostrix.made";

/// How [`DockerEngine`] makes what a [`ContainerSpec`] says: to raise when that
/// changes, for the containers there to be made again.
const MADE: u32 = 2;

/// What the engine is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineInfo {
    /// Its version (`28.1.1`).
    pub version: String,
    /// The version of its API (`1.49`).
    pub api_version: String,
    /// `linux`.
    pub os: String,
    /// `amd64`, `arm64`.
    pub arch: String,
}

/// A container to create.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ContainerSpec {
    /// Its name.
    pub name: String,
    /// Its image.
    pub image: String,
    /// The command, when the image's default is not wanted.
    pub command: Option<Vec<String>>,
    /// Its variables.
    pub env: BTreeMap<String, String>,
    /// The port published on `127.0.0.1`.
    pub port: Option<u16>,
    /// The port inside, when it is not the same.
    pub inside: Option<u16>,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// The network it joins.
    pub network: Option<String>,
    /// Whether the engine starts it again when it fails.
    pub restart_on_failure: bool,
    /// The user it runs as (`10001:10001`); `None`: the image's.
    pub user: Option<String>,
    /// The group it is in too: that the files of its image belong to.
    pub group: Option<String>,
    /// Its memory, in mebibytes, without swap.
    pub memory_mib: Option<u32>,
    /// Thousandths of a CPU (1000 = one CPU).
    pub cpu_millis: Option<u32>,
    /// The most processes at once.
    pub pids: Option<u32>,
    /// Named volumes and where they are mounted.
    pub volumes: Vec<(String, String)>,
    /// Drops every capability, forbids gaining privileges, and reaps
    /// zombies with an init.
    pub hardened: bool,
    /// Names added to its hosts file (`host.docker.internal:host-gateway`).
    pub extra_hosts: Vec<String>,
}

impl ContainerSpec {
    /// How it is made, for [`LABEL_MADE`]: all of it but its variables, some
    /// of which are secrets, and its labels.
    fn made(&self) -> String {
        let told = serde_json::json!([
            MADE,
            self.image,
            self.command,
            self.port,
            self.inside,
            self.network,
            self.restart_on_failure,
            self.user,
            self.group,
            self.memory_mib,
            self.cpu_millis,
            self.pids,
            self.volumes,
            self.hardened,
            self.extra_hosts,
        ]);
        told.to_string()
    }
}

/// What the engine says about a container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerInfo {
    /// Its identifier.
    pub id: String,
    /// Whether it runs.
    pub running: bool,
    /// Whether the engine is restarting it.
    pub restarting: bool,
    /// Its exit code, once it ended.
    pub exit_code: Option<i64>,
    /// How many times the engine restarted it.
    pub restarts: u32,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// What the `HEALTHCHECK` of its image says (`starting`, `healthy`,
    /// `unhealthy`), when it has one.
    #[serde(default)]
    pub health: Option<String>,
    /// Its address on its network, while it has one.
    #[serde(default)]
    pub address: Option<std::net::Ipv4Addr>,
}

/// What a container uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ContainerStats {
    /// Its CPU, in percent of one CPU (200 = two CPUs busy).
    pub cpu_percent: f64,
    /// Its memory, in bytes.
    pub memory_bytes: u64,
    /// Bytes received since it started.
    pub rx_bytes: u64,
    /// Bytes sent since it started.
    pub tx_bytes: u64,
}

/// What a command run in a container answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    /// Its exit code.
    pub code: i64,
    /// What it wrote on its standard output.
    pub out: Vec<u8>,
    /// What it wrote on its error output.
    pub err: String,
}

/// What HOSTRIX needs from a container engine.
#[async_trait]
pub trait ContainerEngine: Send + Sync + std::fmt::Debug {
    /// What the engine is (and whether it answers).
    async fn info(&self) -> HostrixResult<EngineInfo>;
    /// Whether the image is on the server.
    async fn has_image(&self, image: &str) -> HostrixResult<bool>;
    /// The user `image` runs as, in numbers (`1000:1000`); `None`: root, or
    /// one it does not have.
    async fn user_of(&self, image: &str) -> HostrixResult<Option<String>> {
        let _ = image;
        Ok(None)
    }
    /// Pulls the image from its registry.
    async fn pull(&self, image: &str) -> HostrixResult<()>;
    /// The network `name`, created when missing; its identifier. `apart`:
    /// its containers do not reach each other (asked when it is created:
    /// a network that exists is left as it is).
    async fn ensure_network(&self, name: &str, apart: bool) -> HostrixResult<String>;
    /// The address of this server on the bridge of the containers: what
    /// `host.docker.internal` is for them. `None`: there is none.
    async fn bridge(&self) -> HostrixResult<Option<std::net::IpAddr>> {
        Ok(None)
    }
    /// Creates a container; its identifier.
    async fn create(&self, spec: &ContainerSpec) -> HostrixResult<String>;
    /// Starts a container.
    async fn start(&self, id: &str) -> HostrixResult<()>;
    /// Stops a container: `SIGTERM`, then `SIGKILL` after `grace_secs`.
    async fn stop(&self, id: &str, grace_secs: u32) -> HostrixResult<()>;
    /// Removes a container (stopped or not); answers whether it was there.
    async fn remove(&self, id: &str) -> HostrixResult<bool>;
    /// What a running container uses now.
    async fn stats(&self, id: &str) -> HostrixResult<ContainerStats>;
    /// Freezes the processes of a running container (its cgroup).
    async fn pause(&self, id: &str) -> HostrixResult<()>;
    /// Lets a frozen container run again.
    async fn unpause(&self, id: &str) -> HostrixResult<()>;
    /// Runs `command` in a running container, as its user, and gives it
    /// `input`: what it answered.
    async fn run_in(&self, id: &str, command: &[String], input: &[u8]) -> HostrixResult<Ran> {
        let _ = (command, input);
        Err(HostrixError::NotImplemented(format!(
            "no command is run in {id} here"
        )))
    }
    /// The last lines a container wrote, stopped or not.
    async fn said(&self, id: &str, lines: u32) -> HostrixResult<String> {
        let _ = (id, lines);
        Ok(String::new())
    }
    /// Writes to `out` what a container writes, from `after` on (`None`:
    /// from its start), until it stops. Answers where that got, to go on
    /// from there.
    async fn follow(
        &self,
        id: &str,
        after: Option<String>,
        out: &mut (dyn std::io::Write + Send),
    ) -> HostrixResult<Option<String>> {
        let _ = (id, out);
        Ok(after)
    }
    /// What the engine says about a container.
    async fn inspect(&self, id: &str) -> HostrixResult<ContainerInfo>;
    /// The containers carrying the label `key=value`.
    async fn list(&self, key: &str, value: &str) -> HostrixResult<Vec<ContainerInfo>>;
    /// The containers carrying the label `key`, whatever its value.
    async fn labelled(&self, key: &str) -> HostrixResult<Vec<ContainerInfo>>;
    /// The tags of the images of `repository` (`hostrix/<app>`).
    async fn images(&self, repository: &str) -> HostrixResult<Vec<String>>;
    /// Removes the image `reference`; whether it was there. An image a
    /// container uses is refused.
    async fn remove_image(&self, reference: &str) -> HostrixResult<bool>;
    /// Removes the images without a tag that no container uses; the bytes
    /// given back.
    async fn prune_images(&self) -> HostrixResult<u64>;
    /// Asks the registry of `image` whether it is there, for `login` or for
    /// anybody; nothing is fetched. What it is now: its digest.
    async fn look(&self, image: &str, login: Option<&registries::Login>) -> HostrixResult<String> {
        let _ = login;
        Err(HostrixError::NotImplemented(format!(
            "the registry of {image} is not asked here"
        )))
    }
    /// The same as [`ContainerEngine::pull`], as `login`.
    async fn pull_as(&self, image: &str, login: Option<&registries::Login>) -> HostrixResult<()> {
        let _ = login;
        self.pull(image).await
    }
    /// What an image that is here says of itself.
    async fn declared(&self, image: &str) -> HostrixResult<Declared> {
        let _ = image;
        Ok(Declared::default())
    }
    /// Builds the image `tag` from the tar `context`, with its `dockerfile`,
    /// writing the output of the build to `logs`. The base images are pulled
    /// again: a build takes their updates.
    async fn build(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        logs: &dyn LogSink,
    ) -> HostrixResult<()>;
    /// The same, as it is `asked`.
    async fn build_within(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        asked: &BuildAsked,
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        let _ = asked;
        self.build(context, dockerfile, tag, logs).await
    }
    /// Adds the instructions `more` to the image `tag`, that is there.
    async fn add_to(&self, tag: &str, more: &str) -> HostrixResult<()> {
        let _ = (tag, more);
        Ok(())
    }
}

/// `nginx:1.29` → (`nginx`, `1.29`); `ghcr.io/a/b@sha256:…` kept whole.
pub fn split_image(image: &str) -> (&str, &str) {
    if image.contains('@') {
        return (image, "");
    }
    // A `:` after the last `/` is the tag (a registry port comes before).
    match image.rsplit_once(':') {
        Some((name, tag)) if !tag.contains('/') => (name, tag),
        _ => (image, "latest"),
    }
}

fn docker_error(what: &str, error: bollard::errors::Error) -> HostrixError {
    match error {
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            message,
        } => HostrixError::not_found("container engine object", format!("{what}: {message}")),
        bollard::errors::Error::DockerResponseServerError {
            status_code: 409,
            message,
        } => HostrixError::Conflict(format!("{what}: {message}")),
        bollard::errors::Error::DockerResponseServerError {
            status_code: 400,
            message,
        } => HostrixError::invalid(format!("{what}: {message}")),
        other => HostrixError::Unavailable(format!("{what}: {other}")),
    }
}

/// Held while an engine pulls or builds an image: Docker, asked meanwhile to
/// remove the images without a tag, removes parts of that one too, and it
/// fails ("lease does not exist").
type Arriving = std::sync::Arc<tokio::sync::RwLock<()>>;

/// That of the engine at `socket`, that the applications and the databases
/// each connect to.
fn arriving(socket: &str) -> Arriving {
    static ALL: std::sync::Mutex<BTreeMap<String, Arriving>> =
        std::sync::Mutex::new(BTreeMap::new());
    let mut all = ALL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    all.entry(socket.to_owned()).or_default().clone()
}

/// How long the engine may say nothing while it pulls an image.
const SILENT: std::time::Duration = std::time::Duration::from_secs(300);

/// What the engine says next of `image`, unless it says nothing for `long`:
/// a registry that keeps the connection and sends nothing is asked again
/// later, instead of being waited for without end.
async fn heard<T>(
    image: &str,
    long: std::time::Duration,
    next: impl Future<Output = T>,
) -> HostrixResult<T> {
    tokio::time::timeout(long, next).await.map_err(|_| {
        let secs = long.as_secs();
        HostrixError::Unavailable(format!("pulling {image}: nothing came for {secs} s"))
    })
}

/// The Docker Engine, through its socket.
#[derive(Debug, Clone)]
pub struct DockerEngine {
    docker: Docker,
    /// The client speaking the version of the API the engine takes, agreed
    /// on first use: the newest both know (Debian's Docker is older than
    /// this client).
    agreed: std::sync::Arc<tokio::sync::OnceCell<Docker>>,
    builds: BuildLimits,
    arriving: Arriving,
    /// Its own client, for what its API does not limit.
    program: buildkit::Program,
    /// What the build under way is given.
    given: BuildSecrets,
    /// What fetches the images it is made from.
    logins: registries::Logins,
}

/// The secrets a build is given, by name: mounted while the commands that ask
/// for them run (`RUN --mount=type=secret`), in no layer of the image.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BuildSecrets(pub BTreeMap<String, String>);

impl std::fmt::Debug for BuildSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// What an image says of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declared {
    /// The ports it listens on; that of its variable `PORT` alone, when it
    /// has one.
    pub ports: Vec<u16>,
    /// The folders whose data has to outlive its containers.
    pub volumes: Vec<String>,
}

/// How an image is built.
#[derive(Debug, Clone, Default)]
pub struct BuildAsked {
    /// What the project asks for, when it is less than what the engine
    /// allows.
    pub limits: hostrix_contracts::model::ResourceLimits,
    /// Every command is run again, even when nothing changed.
    pub fresh: bool,
    /// What it is given.
    pub secrets: BuildSecrets,
    /// The versions of these secrets, by name.
    pub versions: BTreeMap<String, i64>,
    /// What fetches the private images it is made from.
    pub logins: registries::Logins,
}

/// What building an image may take, and for how long; nothing is said:
/// whatever there is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildLimits {
    /// Its processor, in thousandths of one.
    pub cpu_millis: Option<u32>,
    /// Its memory, in MiB.
    pub memory_mib: Option<u32>,
    /// Past this, it is stopped.
    pub timeout: Option<std::time::Duration>,
    /// The cgroup HOSTRIX is delegated, where the builds that need BuildKit
    /// are held: the engine does not limit them itself.
    pub cgroups: Option<std::path::PathBuf>,
    /// Its commands reach no network.
    pub offline: bool,
    /// Every command is run again, even when nothing changed.
    pub fresh: bool,
}

impl BuildLimits {
    /// These, and those of `asked` when they are less.
    #[must_use]
    fn within(mut self, asked: hostrix_contracts::model::ResourceLimits) -> Self {
        fn least<T: Ord>(one: Option<T>, other: Option<T>) -> Option<T> {
            one.into_iter().chain(other).min()
        }
        let secs = |secs: u32| std::time::Duration::from_secs(secs.into());
        self.memory_mib = least(self.memory_mib, asked.memory_mib);
        self.timeout = least(self.timeout, asked.timeout_secs.map(secs));
        self
    }
}

impl DockerEngine {
    /// Has the engine build an image itself, `pull`ing again what it is made
    /// from.
    async fn build_from(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        pull: bool,
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        let mut options = bollard::query_parameters::BuildImageOptionsBuilder::default()
            .dockerfile(dockerfile)
            .t(tag)
            .rm(true)
            .forcerm(true)
            .nocache(self.builds.fresh)
            .pull(if pull { "true" } else { "false" });
        if let Some(mib) = self.builds.memory_mib {
            // No swap besides.
            let bytes = i64::from(mib) * 1024 * 1024;
            options = options.memory(bytes).memswap(bytes);
        }
        if let Some(millis) = self.builds.cpu_millis {
            options = options.cpuperiod(100_000).cpuquota(i64::from(millis) * 100);
        }
        if self.builds.offline {
            options = options.networkmode("none");
        }
        let options = options.build();
        let mut progress = self.client().await.build_image(
            options,
            self.logins.credentials(),
            Some(bollard::body_full(context.into())),
        );
        let timeout = self.builds.timeout.unwrap_or(std::time::Duration::MAX);
        // Left there, its connection closes, and the engine stops the build.
        let late = tokio::time::sleep(timeout);
        tokio::pin!(late);
        loop {
            let step = tokio::select! {
                step = progress.next() => step,
                () = &mut late => {
                    return Err(HostrixError::Timeout(format!(
                        "the image was not built in {} s",
                        timeout.as_secs()
                    )));
                }
            };
            let Some(step) = step else { break };
            let step = step.map_err(|e| docker_error(tag, e))?;
            if let Some(detail) = step.error_detail {
                return Err(HostrixError::invalid(format!(
                    "the image build failed: {}",
                    detail.message.unwrap_or_default()
                )));
            }
            if let Some(text) = step.stream {
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    logs.line(line);
                }
            }
        }
        Ok(())
    }

    /// A small text file of a container, empty when it has none.
    async fn file_of(&self, id: &str, path: &str) -> HostrixResult<String> {
        const MOST: usize = 1024 * 1024;
        let options = bollard::query_parameters::DownloadFromContainerOptionsBuilder::default()
            .path(path)
            .build();
        let client = self.client().await;
        let mut sent = client.download_from_container(id, Some(options));
        let mut tar = Vec::new();
        while let Some(part) = sent.next().await {
            match part {
                Ok(part) => tar.extend_from_slice(&part),
                Err(bollard::errors::Error::DockerResponseServerError {
                    status_code: 404, ..
                }) => return Ok(String::new()),
                Err(e) => return Err(docker_error(path, e)),
            }
            if tar.len() > MOST {
                return Err(HostrixError::invalid(format!("{path} is too large")));
            }
        }
        let mut text = String::new();
        if let Some(file) = tar::Archive::new(tar.as_slice()).entries()?.next() {
            std::io::Read::read_to_string(&mut file?, &mut text)?;
        }
        Ok(text)
    }

    /// The identifier of the network of this name, if there is one.
    async fn network_named(&self, name: &str) -> HostrixResult<Option<String>> {
        let filters = HashMap::from([("name", vec![name])]);
        let options = ListNetworksOptionsBuilder::default().filters(&filters);
        let found = self
            .client()
            .await
            .list_networks(Some(options.build()))
            .await
            .map_err(|e| docker_error("networks", e))?;
        let found = found.into_iter().find(|n| n.name.as_deref() == Some(name));
        Ok(found.map(|network| network.id.unwrap_or_default()))
    }

    /// The same engine, each image built within `limits`.
    pub fn with_build_limits(mut self, limits: BuildLimits) -> Self {
        self.builds = limits;
        self
    }

    /// Connects to the engine listening on the Unix socket `path`.
    pub fn connect(path: &str) -> HostrixResult<Self> {
        let docker =
            Docker::connect_with_unix(path, 120, bollard::API_DEFAULT_VERSION).map_err(|e| {
                HostrixError::Unavailable(format!(
                    "cannot reach the container engine at {path}: {e}"
                ))
            })?;
        Ok(DockerEngine {
            docker,
            agreed: std::sync::Arc::default(),
            builds: BuildLimits::default(),
            arriving: arriving(path),
            program: buildkit::Program {
                docker: "docker".into(),
                socket: path.to_owned(),
            },
            given: BuildSecrets::default(),
            logins: registries::Logins::default(),
        })
    }

    /// The client, the version of the API agreed with the engine.
    async fn client(&self) -> &Docker {
        self.agreed
            .get_or_init(|| async {
                match self.docker.clone().negotiate_version().await {
                    Ok(agreed) => agreed,
                    // Unreachable for now: the calls say so themselves.
                    Err(_) => self.docker.clone(),
                }
            })
            .await
    }
}

fn labels_of(labels: Option<HashMap<String, String>>) -> BTreeMap<String, String> {
    labels.unwrap_or_default().into_iter().collect()
}

#[async_trait]
impl ContainerEngine for DockerEngine {
    async fn info(&self) -> HostrixResult<EngineInfo> {
        let version = self
            .client()
            .await
            .version()
            .await
            .map_err(|e| docker_error("version", e))?;
        Ok(EngineInfo {
            version: version.version.unwrap_or_default(),
            api_version: version.api_version.unwrap_or_default(),
            os: version.os.unwrap_or_default(),
            arch: version.arch.unwrap_or_default(),
        })
    }

    async fn images(&self, repository: &str) -> HostrixResult<Vec<String>> {
        let filters = std::collections::HashMap::from([(
            "reference".to_owned(),
            vec![format!("{repository}:*")],
        )]);
        let options = bollard::query_parameters::ListImagesOptionsBuilder::default()
            .filters(&filters)
            .build();
        let found = self
            .client()
            .await
            .list_images(Some(options))
            .await
            .map_err(|e| docker_error(repository, e))?;
        let prefix = format!("{repository}:");
        let mut tags: Vec<String> = found
            .into_iter()
            .flat_map(|image| image.repo_tags)
            .filter(|tag| tag.starts_with(&prefix))
            .collect();
        tags.sort();
        Ok(tags)
    }

    async fn remove_image(&self, reference: &str) -> HostrixResult<bool> {
        match self
            .client()
            .await
            .remove_image(
                reference,
                None::<bollard::query_parameters::RemoveImageOptions>,
                None,
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(false),
            Err(e) => Err(docker_error(reference, e)),
        }
    }

    async fn prune_images(&self) -> HostrixResult<u64> {
        // The next deployment will do it.
        let Ok(_alone) = self.arriving.try_write() else {
            return Ok(0);
        };
        let filters =
            std::collections::HashMap::from([("dangling".to_owned(), vec!["true".to_owned()])]);
        let options = bollard::query_parameters::PruneImagesOptionsBuilder::default()
            .filters(&filters)
            .build();
        match self.client().await.prune_images(Some(options)).await {
            Ok(pruned) => Ok(u64::try_from(pruned.space_reclaimed.unwrap_or(0)).unwrap_or(0)),
            // Another application's deployment is doing it.
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 409, ..
            }) => Ok(0),
            Err(e) => Err(docker_error("the unused images", e)),
        }
    }

    async fn has_image(&self, image: &str) -> HostrixResult<bool> {
        match self
            .client()
            .await
            .inspect_image(
                image,
                None::<bollard::query_parameters::InspectImageOptions>,
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(false),
            Err(e) => Err(docker_error(image, e)),
        }
    }

    async fn user_of(&self, image: &str) -> HostrixResult<Option<String>> {
        let none = None::<bollard::query_parameters::InspectImageOptions>;
        let found = self.client().await.inspect_image(image, none).await;
        let found = found.map_err(|e| docker_error(image, e))?;
        let said = found.config.and_then(|config| config.user);
        let said = said.unwrap_or_default();
        if said.is_empty() || user::numbers(&said).is_some() {
            return Ok(user::numbers(&said).flatten());
        }
        // A name: what the files of the image say of it. They are read from a
        // container that never starts.
        let looked = ContainerSpec {
            name: format!("hostrix-look-{}", InstanceId::new()),
            image: image.to_owned(),
            command: Some(vec!["true".to_owned()]),
            ..ContainerSpec::default()
        };
        let id = self.create(&looked).await?;
        let users = self.file_of(&id, "/etc/passwd").await;
        let groups = self.file_of(&id, "/etc/group").await;
        self.remove(&id).await?;
        Ok(user::named(&said, &users?, &groups?))
    }

    async fn pull(&self, image: &str) -> HostrixResult<()> {
        self.pull_as(image, None).await
    }

    async fn declared(&self, image: &str) -> HostrixResult<Declared> {
        let none = None::<bollard::query_parameters::InspectImageOptions>;
        let found = self.client().await.inspect_image(image, none).await;
        let found = found.map_err(|e| docker_error(image, e))?;
        let Some(config) = found.config else {
            return Ok(Declared::default());
        };
        let env = config.env.unwrap_or_default();
        let told = env.iter().find_map(|one| one.strip_prefix("PORT="));
        let mut ports: Vec<u16> = match told.and_then(|port| port.parse().ok()) {
            Some(port) => vec![port],
            None => {
                let all = config.exposed_ports.unwrap_or_default().into_iter();
                all.filter_map(|port| port.strip_suffix("/tcp")?.parse().ok())
                    .collect()
            }
        };
        ports.sort_unstable();
        let mut volumes: Vec<String> = config.volumes.unwrap_or_default().into_iter().collect();
        volumes.sort_unstable();
        Ok(Declared { ports, volumes })
    }

    async fn pull_as(&self, image: &str, login: Option<&registries::Login>) -> HostrixResult<()> {
        let _arriving = self.arriving.read().await;
        let login = login.map(|login| login.credentials(registries::registry_of(image)));
        let (name, tag) = split_image(image);
        let mut options = CreateImageOptionsBuilder::default().from_image(name);
        if !tag.is_empty() {
            options = options.tag(tag);
        }
        let mut progress = self
            .client()
            .await
            .create_image(Some(options.build()), None, login);
        while let Some(step) = heard(image, SILENT, progress.next()).await? {
            let step = step.map_err(|e| docker_error(image, e))?;
            if let Some(detail) = step.error_detail {
                return Err(HostrixError::Unavailable(format!(
                    "pulling {image}: {}",
                    detail.message.unwrap_or_default()
                )));
            }
        }
        Ok(())
    }

    async fn look(&self, image: &str, login: Option<&registries::Login>) -> HostrixResult<String> {
        let login = login.map(|login| login.credentials(registries::registry_of(image)));
        let client = self.client().await;
        let seen = client.inspect_registry_image(image, login).await;
        let seen = seen.map_err(|error| match error {
            // Told at length, and each registry in its own way.
            bollard::errors::Error::DockerResponseServerError {
                status_code: 401 | 403 | 404,
                ..
            } => {
                HostrixError::not_found("image", format!("{image} (its registry does not show it)"))
            }
            other => docker_error(image, other),
        })?;
        let digest = seen.descriptor.digest;
        digest.ok_or_else(|| HostrixError::Unavailable(format!("{image}: no digest was said")))
    }

    async fn bridge(&self) -> HostrixResult<Option<std::net::IpAddr>> {
        let found = self.client().await.inspect_network("bridge", None).await;
        let bridge = found.map_err(|e| docker_error("bridge", e))?;
        let ranges = bridge.ipam.and_then(|ipam| ipam.config).unwrap_or_default();
        let mut addresses = ranges.into_iter().filter_map(|range| range.gateway);
        Ok(addresses.find_map(|address| {
            let address = address.parse::<std::net::Ipv4Addr>().ok()?;
            Some(address.into())
        }))
    }

    async fn ensure_network(&self, name: &str, apart: bool) -> HostrixResult<String> {
        if let Some(id) = self.network_named(name).await? {
            return Ok(id);
        }
        let created = self
            .client()
            .await
            .create_network(NetworkCreateRequest {
                name: name.to_owned(),
                driver: Some("bridge".to_owned()),
                labels: Some(HashMap::from([(
                    "dev.hostrix".to_owned(),
                    "true".to_owned(),
                )])),
                options: apart
                    .then(|| HashMap::from([(BRIDGE_ICC.to_owned(), "false".to_owned())])),
                ..Default::default()
            })
            .await
            .map_err(|e| docker_error(name, e));
        match created {
            Ok(created) => Ok(created.id),
            // Another container that starts made it meanwhile.
            Err(error @ HostrixError::Conflict(_)) => self.network_named(name).await?.ok_or(error),
            Err(error) => Err(error),
        }
    }

    async fn create(&self, spec: &ContainerSpec) -> HostrixResult<String> {
        let inside = spec.inside.or(spec.port);
        let port_bindings = spec.port.zip(inside).map(|(port, inside)| {
            HashMap::from([(
                format!("{inside}/tcp"),
                Some(vec![PortBinding {
                    host_ip: Some("127.0.0.1".to_owned()),
                    host_port: Some(port.to_string()),
                }]),
            )])
        });
        let memory = spec.memory_mib.map(|mib| i64::from(mib) * 1024 * 1024);
        let body = ContainerCreateBody {
            user: spec.user.clone(),
            image: Some(spec.image.clone()),
            cmd: spec.command.clone(),
            env: Some(spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect()),
            exposed_ports: inside.map(|port| vec![format!("{port}/tcp")]),
            labels: Some(spec.labels.clone().into_iter().collect()),
            host_config: Some(HostConfig {
                port_bindings,
                network_mode: spec.network.clone(),
                restart_policy: Some(RestartPolicy {
                    name: Some(if spec.restart_on_failure {
                        RestartPolicyNameEnum::ON_FAILURE
                    } else {
                        RestartPolicyNameEnum::NO
                    }),
                    maximum_retry_count: spec.restart_on_failure.then_some(5),
                }),
                group_add: spec.group.clone().map(|group| vec![group]),
                memory,
                // The same as the memory: no swap.
                memory_swap: memory,
                nano_cpus: spec.cpu_millis.map(|millis| i64::from(millis) * 1_000_000),
                pids_limit: spec.pids.map(i64::from),
                // Kept by the engine for a while only: HOSTRIX reads them.
                log_config: Some(bollard::models::HostConfigLogConfig {
                    typ: Some("json-file".to_owned()),
                    config: Some(HashMap::from([
                        ("max-size".to_owned(), "10m".to_owned()),
                        ("max-file".to_owned(), "3".to_owned()),
                    ])),
                }),
                binds: (!spec.volumes.is_empty()).then(|| {
                    spec.volumes
                        .iter()
                        .map(|(name, path)| format!("{name}:{path}"))
                        .collect()
                }),
                extra_hosts: (!spec.extra_hosts.is_empty()).then(|| spec.extra_hosts.clone()),
                cap_drop: spec.hardened.then(|| vec!["ALL".to_owned()]),
                security_opt: spec
                    .hardened
                    .then(|| vec!["no-new-privileges:true".to_owned()]),
                init: spec.hardened.then_some(true),
                // No core dump: the memory of an instance holds its secrets.
                ulimits: spec.hardened.then(|| {
                    vec![bollard::models::ResourcesUlimits {
                        name: Some("core".to_owned()),
                        soft: Some(0),
                        hard: Some(0),
                    }]
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::default()
            .name(&spec.name)
            .build();
        let created = self
            .client()
            .await
            .create_container(Some(options), body)
            .await
            .map_err(|e| docker_error(&spec.name, e))?;
        Ok(created.id)
    }

    async fn start(&self, id: &str) -> HostrixResult<()> {
        // Already started counts as started.
        self.client()
            .await
            .start_container(id, None::<bollard::query_parameters::StartContainerOptions>)
            .await
            .map(|_| ())
            .map_err(|e| docker_error(id, e))
    }

    async fn stop(&self, id: &str, grace_secs: u32) -> HostrixResult<()> {
        let grace = i32::try_from(grace_secs).unwrap_or(i32::MAX);
        let options = StopContainerOptionsBuilder::default().t(grace).build();
        // Already stopped counts as stopped.
        self.client()
            .await
            .stop_container(id, Some(options))
            .await
            .map(|_| ())
            .map_err(|e| docker_error(id, e))
    }

    async fn stats(&self, id: &str) -> HostrixResult<ContainerStats> {
        let options = bollard::query_parameters::StatsOptions {
            stream: false,
            one_shot: false,
        };
        let stats = self
            .client()
            .await
            .stats(id, Some(options))
            .next()
            .await
            .ok_or_else(|| HostrixError::Unavailable(format!("no statistics for {id}")))?
            .map_err(|e| docker_error(id, e))?;
        let usage = |s: &Option<bollard::models::ContainerCpuStats>| {
            let s = s.as_ref();
            (
                s.and_then(|s| s.cpu_usage.as_ref())
                    .and_then(|u| u.total_usage)
                    .unwrap_or(0),
                s.and_then(|s| s.system_cpu_usage).unwrap_or(0),
            )
        };
        let (cpu, system) = usage(&stats.cpu_stats);
        let (pre_cpu, pre_system) = usage(&stats.precpu_stats);
        let cpus = stats
            .cpu_stats
            .as_ref()
            .and_then(|s| s.online_cpus)
            .unwrap_or(1);
        let cpu_delta = cpu.saturating_sub(pre_cpu);
        let system_delta = system.saturating_sub(pre_system);
        #[allow(clippy::cast_precision_loss)]
        let cpu_percent = if system_delta == 0 {
            0.0
        } else {
            cpu_delta as f64 / system_delta as f64 * f64::from(cpus) * 100.0
        };
        let (rx_bytes, tx_bytes) = stats
            .networks
            .as_ref()
            .map(|n| {
                n.values().fold((0, 0), |(rx, tx), i| {
                    (rx + i.rx_bytes.unwrap_or(0), tx + i.tx_bytes.unwrap_or(0))
                })
            })
            .unwrap_or_default();
        Ok(ContainerStats {
            cpu_percent,
            memory_bytes: stats.memory_stats.and_then(|m| m.usage).unwrap_or(0),
            rx_bytes,
            tx_bytes,
        })
    }

    async fn pause(&self, id: &str) -> HostrixResult<()> {
        self.client()
            .await
            .pause_container(id)
            .await
            .map_err(|e| docker_error(id, e))
    }

    async fn unpause(&self, id: &str) -> HostrixResult<()> {
        self.client()
            .await
            .unpause_container(id)
            .await
            .map_err(|e| docker_error(id, e))
    }

    async fn remove(&self, id: &str) -> HostrixResult<bool> {
        let options = RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(true)
            .build();
        match self
            .client()
            .await
            .remove_container(id, Some(options))
            .await
        {
            Ok(()) => Ok(true),
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(false),
            Err(e) => Err(docker_error(id, e)),
        }
    }

    async fn run_in(&self, id: &str, command: &[String], input: &[u8]) -> HostrixResult<Ran> {
        use bollard::container::LogOutput;
        let client = self.client().await;
        let config = bollard::models::ExecConfig {
            attach_stdin: Some(true),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(command.to_vec()),
            ..Default::default()
        };
        let made = client.create_exec(id, config).await;
        let exec = made.map_err(|e| docker_error(id, e))?.id;
        let started = client.start_exec(&exec, None).await;
        let mut ran = Ran::default();
        if let StartExecResults::Attached {
            mut output,
            input: mut into,
        } = started.map_err(|e| docker_error(id, e))?
        {
            // It may end without reading all of it.
            let give = async {
                let _ = into.write_all(input).await;
                let _ = into.shutdown().await;
            };
            let read = async {
                while let Some(said) = output.next().await {
                    match said.map_err(|e| docker_error(id, e))? {
                        LogOutput::StdErr { message } => {
                            ran.err.push_str(&String::from_utf8_lossy(&message));
                        }
                        LogOutput::StdOut { message } | LogOutput::Console { message } => {
                            ran.out.extend_from_slice(&message);
                        }
                        LogOutput::StdIn { .. } => {}
                    }
                }
                HostrixResult::Ok(())
            };
            tokio::join!(give, read).1?;
        }
        let ended = client.inspect_exec(&exec).await;
        let ended = ended.map_err(|e| docker_error(id, e))?;
        ran.code = ended.exit_code.unwrap_or(-1);
        Ok(ran)
    }

    async fn said(&self, id: &str, lines: u32) -> HostrixResult<String> {
        let options = bollard::query_parameters::LogsOptionsBuilder::default()
            .stdout(true)
            .stderr(true)
            .tail(&lines.to_string())
            .build();
        let client = self.client().await;
        let mut all = client.logs(id, Some(options));
        let mut said = String::new();
        while let Some(line) = all.next().await {
            said.push_str(&line.map_err(|e| docker_error(id, e))?.to_string());
        }
        Ok(said)
    }

    async fn follow(
        &self,
        id: &str,
        after: Option<String>,
        out: &mut (dyn std::io::Write + Send),
    ) -> HostrixResult<Option<String>> {
        // The engine goes back to a second; each line comes with its own
        // moment, always as long, and what was read is known by it.
        let since = after.as_deref().and_then(|at| {
            let at: hostrix_core::clock::Timestamp = at.parse().ok()?;
            i32::try_from(at.timestamp()).ok()
        });
        let options = bollard::query_parameters::LogsOptionsBuilder::default()
            .stdout(true)
            .stderr(true)
            .timestamps(true)
            .follow(true)
            .since(since.unwrap_or_default())
            .build();
        let client = self.client().await;
        let mut all = client.logs(id, Some(options));
        let mut last = after;
        while let Some(line) = all.next().await {
            let line = line.map_err(|e| docker_error(id, e))?.into_bytes();
            let Some(at) = line.iter().position(|byte| *byte == b' ') else {
                continue;
            };
            let when = String::from_utf8_lossy(&line[..at]);
            if last.as_deref().is_some_and(|last| *when <= *last) {
                continue;
            }
            out.write_all(&line[at + 1..])?;
            last = Some(when.into_owned());
        }
        Ok(last)
    }

    async fn inspect(&self, id: &str) -> HostrixResult<ContainerInfo> {
        let found = self
            .client()
            .await
            .inspect_container(
                id,
                None::<bollard::query_parameters::InspectContainerOptions>,
            )
            .await
            .map_err(|e| docker_error(id, e))?;
        let state = found.state.unwrap_or_default();
        Ok(ContainerInfo {
            id: found.id.unwrap_or_else(|| id.to_owned()),
            running: state.running.unwrap_or(false),
            restarting: state.restarting.unwrap_or(false),
            exit_code: (!state.running.unwrap_or(false))
                .then_some(state.exit_code)
                .flatten(),
            restarts: u32::try_from(found.restart_count.unwrap_or(0)).unwrap_or(0),
            address: found
                .network_settings
                .and_then(|n| n.networks)
                .and_then(|networks| {
                    networks
                        .into_values()
                        .find_map(|n| n.ip_address.and_then(|a| a.parse().ok()))
                }),
            labels: labels_of(found.config.and_then(|c| c.labels)),
            health: state
                .health
                .and_then(|h| h.status)
                .map(|status| status.to_string())
                .filter(|status| !status.is_empty() && status != "none"),
        })
    }

    async fn list(&self, key: &str, value: &str) -> HostrixResult<Vec<ContainerInfo>> {
        self.labelled(&format!("{key}={value}")).await
    }

    async fn labelled(&self, key: &str) -> HostrixResult<Vec<ContainerInfo>> {
        // For the engine, a label is `key` or `key=value`.
        let label = key.to_owned();
        let filters = HashMap::from([("label", vec![label.as_str()])]);
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        let found = self
            .client()
            .await
            .list_containers(Some(options))
            .await
            .map_err(|e| docker_error("containers", e))?;
        Ok(found
            .into_iter()
            .map(|c| {
                let running = c
                    .state
                    .map(|s| format!("{s:?}").eq_ignore_ascii_case("running"))
                    .unwrap_or(false);
                ContainerInfo {
                    id: c.id.unwrap_or_default(),
                    running,
                    restarting: false,
                    exit_code: None,
                    restarts: 0,
                    address: c
                        .network_settings
                        .and_then(|n| n.networks)
                        .and_then(|networks| {
                            networks
                                .into_values()
                                .find_map(|n| n.ip_address.and_then(|a| a.parse().ok()))
                        }),
                    labels: labels_of(c.labels),
                    health: None,
                }
            })
            .collect())
    }

    async fn build(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        let _arriving = self.arriving.read().await;
        if let Some(text) = buildkit::text_of(&context, dockerfile)? {
            for line in buildkit::unheard(&text, &self.given) {
                logs.line(&line);
            }
            if let Some(why) = buildkit::needs(&text) {
                let file = (dockerfile, text.as_str());
                let with = (&self.builds, &self.given, &self.logins);
                return self
                    .program
                    .build(context, file, &why, tag, with, logs)
                    .await;
            }
        }
        self.build_from(context, dockerfile, tag, true, logs).await
    }

    async fn build_within(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        asked: &BuildAsked,
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        let mut less = self.clone();
        less.builds = less.builds.within(asked.limits);
        less.builds.fresh = asked.fresh;
        less.given = asked.secrets.clone();
        less.logins = asked.logins.clone();
        less.build(context, dockerfile, tag, logs).await
    }

    async fn add_to(&self, tag: &str, more: &str) -> HostrixResult<()> {
        let text = format!("FROM {tag}\n{more}");
        let mut tar = tar::Builder::new(Vec::new());
        image::add(&mut tar, image::GENERATED, &text)?;
        let context = tar.into_inner()?;
        let _arriving = self.arriving.read().await;
        // What it is made from is here, and in no registry.
        self.build_from(
            context,
            image::GENERATED,
            tag,
            false,
            &hostrix_contracts::ports::NullLogs,
        )
        .await
    }
}

/// An engine that only pretends.
#[derive(Debug, Default)]
pub struct MemoryEngine {
    state: Mutex<MemoryState>,
}

#[derive(Debug, Default)]
struct MemoryState {
    images: Vec<String>,
    networks: BTreeMap<String, String>,
    containers: BTreeMap<String, (ContainerSpec, ContainerInfo)>,
    next: u32,
    pulls: Vec<String>,
    /// What the registries hold: the digest of each image, and what it says.
    published: BTreeMap<String, (String, Declared)>,
    builds: Vec<(String, String, Vec<String>)>,
    given: Vec<BuildSecrets>,
    paused: std::collections::BTreeSet<String>,
    /// The networks whose containers do not reach each other.
    apart: std::collections::BTreeSet<String>,
    stats: BTreeMap<String, ContainerStats>,
    said: BTreeMap<String, Vec<String>>,
    dangling: u64,
    /// The users of the images that say one.
    users: BTreeMap<String, String>,
}

impl MemoryState {
    /// The identifier of the container `id`, or named so.
    fn named(&self, id: &str) -> String {
        let named = self
            .containers
            .iter()
            .find(|(_, (spec, _))| spec.name == id);
        named.map_or(id, |(id, _)| id).to_owned()
    }
}

impl MemoryEngine {
    /// Has a registry hold `image`, that is `digest` and says `says`.
    pub fn publish(&self, image: &str, digest: &str, says: Declared) {
        let kept = (digest.to_owned(), says);
        self.lock().published.insert(image.to_owned(), kept);
    }

    /// An engine holding no image.
    pub fn new() -> Arc<Self> {
        Arc::new(MemoryEngine::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MemoryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The container `name` writes `line`.
    pub fn says(&self, name: &str, line: &str) {
        let mut state = self.lock();
        let said = state.said.entry(name.to_owned()).or_default();
        said.push(line.to_owned());
    }

    /// Whether the containers of the network `name` are kept from
    /// reaching each other.
    pub fn is_apart(&self, name: &str) -> bool {
        self.lock().apart.contains(name)
    }

    /// Pretends `image` is on the server.
    pub fn add_image(&self, image: &str) {
        self.lock().images.push(image.to_owned());
    }

    /// Pretends `image` runs as `user`.
    pub fn runs_as(&self, image: &str, user: &str) {
        self.lock().users.insert(image.to_owned(), user.to_owned());
    }

    /// The images built: their tag, their Dockerfile and the files of their
    /// context.
    pub fn builds(&self) -> Vec<(String, String, Vec<String>)> {
        self.lock().builds.clone()
    }

    /// What each image was given to be built, in order.
    pub fn given(&self) -> Vec<BuildSecrets> {
        self.lock().given.clone()
    }

    /// The images pulled, in order.
    pub fn pulls(&self) -> Vec<String> {
        self.lock().pulls.clone()
    }

    /// The spec a container was created with.
    pub fn spec_of(&self, id: &str) -> Option<ContainerSpec> {
        self.lock().containers.get(id).map(|(spec, _)| spec.clone())
    }

    /// Pretends the container exited with `code`.
    pub fn exit(&self, id: &str, code: i64) {
        if let Some((_, info)) = self.lock().containers.get_mut(id) {
            info.running = false;
            info.exit_code = Some(code);
        }
    }

    /// Pretends the container uses `stats`.
    pub fn set_stats(&self, id: &str, stats: ContainerStats) {
        self.lock().stats.insert(id.to_owned(), stats);
    }

    /// Whether the container is frozen.
    pub fn is_paused(&self, id: &str) -> bool {
        self.lock().paused.contains(id)
    }

    /// How many containers exist.
    pub fn containers(&self) -> usize {
        self.lock().containers.len()
    }

    /// Pretends the `HEALTHCHECK` of the container says `health`.
    pub fn set_health(&self, id: &str, health: &str) {
        if let Some((_, info)) = self.lock().containers.get_mut(id) {
            info.health = Some(health.to_owned());
        }
    }

    /// Pretends images without a tag hold `bytes`.
    pub fn leave_dangling(&self, bytes: u64) {
        self.lock().dangling += bytes;
    }

    /// Every image on the engine.
    pub fn all_images(&self) -> Vec<String> {
        self.lock().images.clone()
    }
}

#[async_trait]
impl ContainerEngine for MemoryEngine {
    async fn info(&self) -> HostrixResult<EngineInfo> {
        Ok(EngineInfo {
            version: "simulated".into(),
            api_version: "1.51".into(),
            os: "linux".into(),
            arch: "amd64".into(),
        })
    }

    async fn images(&self, repository: &str) -> HostrixResult<Vec<String>> {
        let prefix = format!("{repository}:");
        let mut tags: Vec<String> = self
            .lock()
            .images
            .iter()
            .filter(|i| i.starts_with(&prefix))
            .cloned()
            .collect();
        tags.sort();
        tags.dedup();
        Ok(tags)
    }

    async fn remove_image(&self, reference: &str) -> HostrixResult<bool> {
        let mut state = self.lock();
        if state
            .containers
            .values()
            .any(|(spec, _)| spec.image == reference)
        {
            return Err(HostrixError::Conflict(format!(
                "a container uses the image {reference}"
            )));
        }
        let before = state.images.len();
        state.images.retain(|i| i != reference);
        Ok(state.images.len() != before)
    }

    async fn prune_images(&self) -> HostrixResult<u64> {
        let mut state = self.lock();
        let pruned = std::mem::take(&mut state.dangling);
        Ok(pruned)
    }

    async fn user_of(&self, image: &str) -> HostrixResult<Option<String>> {
        Ok(self.lock().users.get(image).cloned())
    }

    async fn add_to(&self, tag: &str, more: &str) -> HostrixResult<()> {
        let mut state = self.lock();
        let user = more.lines().rev().find_map(|l| l.strip_prefix("USER "));
        if let Some(user) = user {
            state.users.insert(tag.to_owned(), user.to_owned());
        }
        Ok(())
    }

    async fn has_image(&self, image: &str) -> HostrixResult<bool> {
        Ok(self.lock().images.iter().any(|i| i == image))
    }

    async fn look(&self, image: &str, _: Option<&registries::Login>) -> HostrixResult<String> {
        let state = self.lock();
        let seen = state.published.get(image);
        seen.map(|(digest, _)| digest.clone())
            .ok_or_else(|| HostrixError::not_found("image", image))
    }

    async fn declared(&self, image: &str) -> HostrixResult<Declared> {
        let state = self.lock();
        let mut all = state.published.values();
        let its = all.find(|(digest, _)| image.ends_with(digest.as_str()));
        Ok(its.map(|(_, says)| says.clone()).unwrap_or_default())
    }

    async fn pull(&self, image: &str) -> HostrixResult<()> {
        let mut state = self.lock();
        state.pulls.push(image.to_owned());
        state.images.push(image.to_owned());
        Ok(())
    }

    async fn follow(
        &self,
        id: &str,
        after: Option<String>,
        out: &mut (dyn std::io::Write + Send),
    ) -> HostrixResult<Option<String>> {
        let state = self.lock();
        let Some((spec, _)) = state.containers.get(id) else {
            return Err(HostrixError::not_found("container", id));
        };
        let read = after.and_then(|n| n.parse().ok()).unwrap_or(0);
        let said = state.said.get(&spec.name).map_or(&[][..], Vec::as_slice);
        for line in said.iter().skip(read) {
            writeln!(out, "{line}")?;
        }
        Ok(Some(said.len().to_string()))
    }

    async fn ensure_network(&self, name: &str, apart: bool) -> HostrixResult<String> {
        let mut state = self.lock();
        let next = state.networks.len() + 1;
        if apart && !state.networks.contains_key(name) {
            state.apart.insert(name.to_owned());
        }
        Ok(state
            .networks
            .entry(name.to_owned())
            .or_insert_with(|| format!("net{next}"))
            .clone())
    }

    async fn create(&self, spec: &ContainerSpec) -> HostrixResult<String> {
        let mut state = self.lock();
        if !state.images.contains(&spec.image) {
            return Err(HostrixError::not_found("image", &spec.image));
        }
        if state.containers.values().any(|(s, _)| s.name == spec.name) {
            return Err(HostrixError::Conflict(format!(
                "the name {} is taken",
                spec.name
            )));
        }
        state.next += 1;
        let id = format!("c{:063}", state.next);
        let info = ContainerInfo {
            id: id.clone(),
            running: false,
            restarting: false,
            exit_code: None,
            restarts: 0,
            labels: spec.labels.clone(),
            health: None,
            // One address each, as on a bridge network.
            address: Some(std::net::Ipv4Addr::from(
                u32::from(std::net::Ipv4Addr::new(172, 18, 0, 1)) + state.next,
            )),
        };
        state.containers.insert(id.clone(), (spec.clone(), info));
        Ok(id)
    }

    async fn start(&self, id: &str) -> HostrixResult<()> {
        let mut state = self.lock();
        let id = &state.named(id);
        let (_, info) = state
            .containers
            .get_mut(id)
            .ok_or_else(|| HostrixError::not_found("container", id))?;
        info.running = true;
        info.exit_code = None;
        Ok(())
    }

    async fn stats(&self, id: &str) -> HostrixResult<ContainerStats> {
        let state = self.lock();
        let running = state
            .containers
            .get(id)
            .ok_or_else(|| HostrixError::not_found("container", id))?
            .1
            .running;
        if !running {
            return Err(HostrixError::Conflict(format!(
                "the container {id} is not running"
            )));
        }
        Ok(state.stats.get(id).copied().unwrap_or_default())
    }

    async fn pause(&self, id: &str) -> HostrixResult<()> {
        let mut state = self.lock();
        let running = state
            .containers
            .get(id)
            .ok_or_else(|| HostrixError::not_found("container", id))?
            .1
            .running;
        if !running {
            return Err(HostrixError::Conflict(format!(
                "the container {id} is not running"
            )));
        }
        state.paused.insert(id.to_owned());
        Ok(())
    }

    async fn unpause(&self, id: &str) -> HostrixResult<()> {
        let mut state = self.lock();
        if !state.paused.remove(id) {
            return Err(HostrixError::Conflict(format!(
                "the container {id} is not paused"
            )));
        }
        Ok(())
    }

    async fn stop(&self, id: &str, _grace_secs: u32) -> HostrixResult<()> {
        let mut state = self.lock();
        let id = &state.named(id);
        let (_, info) = state
            .containers
            .get_mut(id)
            .ok_or_else(|| HostrixError::not_found("container", id))?;
        if info.running {
            info.running = false;
            info.exit_code = Some(0);
        }
        Ok(())
    }

    async fn remove(&self, id: &str) -> HostrixResult<bool> {
        let mut state = self.lock();
        let id = state.named(id);
        Ok(state.containers.remove(&id).is_some())
    }

    async fn inspect(&self, id: &str) -> HostrixResult<ContainerInfo> {
        let state = self.lock();
        state
            .containers
            .get(&state.named(id))
            .map(|(_, info)| info.clone())
            .ok_or_else(|| HostrixError::not_found("container", id))
    }

    async fn build(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        self.lock().users.remove(tag);
        let mut archive = tar::Archive::new(context.as_slice());
        let mut files = Vec::new();
        for entry in archive.entries()? {
            files.push(entry?.path()?.to_string_lossy().into_owned());
        }
        if !files.iter().any(|f| f == dockerfile) {
            return Err(HostrixError::invalid(format!(
                "the context has no {dockerfile}"
            )));
        }
        logs.line(&format!("Successfully tagged {tag}"));
        let mut state = self.lock();
        state.images.push(tag.to_owned());
        state
            .builds
            .push((tag.to_owned(), dockerfile.to_owned(), files));
        Ok(())
    }

    async fn build_within(
        &self,
        context: Vec<u8>,
        dockerfile: &str,
        tag: &str,
        asked: &BuildAsked,
        logs: &dyn LogSink,
    ) -> HostrixResult<()> {
        self.lock().given.push(asked.secrets.clone());
        self.build(context, dockerfile, tag, logs).await
    }

    async fn labelled(&self, key: &str) -> HostrixResult<Vec<ContainerInfo>> {
        Ok(self
            .lock()
            .containers
            .values()
            .filter(|(_, info)| info.labels.contains_key(key))
            .map(|(_, info)| info.clone())
            .collect())
    }

    async fn list(&self, key: &str, value: &str) -> HostrixResult<Vec<ContainerInfo>> {
        Ok(self
            .lock()
            .containers
            .values()
            .filter(|(_, info)| info.labels.get(key).is_some_and(|v| v == value))
            .map(|(_, info)| info.clone())
            .collect())
    }
}

/// When a file was last written, as the engine says the moment of a line.
fn moment(at: std::io::Result<std::time::SystemTime>) -> Option<String> {
    // The clock of the files is late, by a hundredth of a second at most: the
    // last line would be taken for the next one.
    let at = at.ok()? + std::time::Duration::from_millis(10);
    let at = hostrix_core::clock::Timestamp::from(at);
    Some(at.format("%Y-%m-%dT%H:%M:%S%.9fZ").to_string())
}

/// The name of the container of `instance`.
pub fn container_name(instance: InstanceId) -> String {
    format!("hostrix-{instance}")
}

/// Who the folder of a volume is of, unless it is root. A server without any
/// privilege cannot give the folder to the user of the containers: the
/// container is then of the user of its folder, without which it could not
/// write there, nor the server keep, copy and remove what it wrote.
fn owner(folder: &str) -> HostrixResult<Option<String>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let of = std::fs::metadata(folder)?;
        Ok((of.uid() != 0).then(|| format!("{}:{}", of.uid(), of.gid())))
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        Ok(None)
    }
}

/// The user containers run as, unless told otherwise: not root.
pub const DEFAULT_USER: &str = "10001:10001";
/// The most processes a container may run at once.
pub const DEFAULT_PIDS: u32 = 4096;

/// The name of the volume `name` of `app`.
pub fn volume_name(app: hostrix_core::id::AppId, name: &str) -> String {
    format!("hostrix-{app}-{name}")
}

/// Removes the images HOSTRIX built for `app` but those of `keep` (the
/// releases running, and those to roll back to), then the images without a
/// tag; the tags removed. An image still used by a container stays.
pub async fn clean_images(
    engine: &dyn ContainerEngine,
    app: hostrix_core::id::AppId,
    keep: &[String],
) -> HostrixResult<Vec<String>> {
    let mut removed = Vec::new();
    for tag in engine.images(&format!("hostrix/{app}")).await? {
        if keep.contains(&tag) {
            continue;
        }
        match engine.remove_image(&tag).await {
            Ok(true) => removed.push(tag),
            Ok(false) => {}
            Err(error) => tracing::warn!(%tag, %error, "an old image stays"),
        }
    }
    let freed = engine.prune_images().await?;
    if !removed.is_empty() || freed > 0 {
        tracing::info!(%app, removed = removed.len(), freed, "old images removed");
    }
    Ok(removed)
}

/// Runs instances as containers.
#[derive(Clone)]
pub struct ContainerRuntime {
    engine: Arc<dyn ContainerEngine>,
    clock: Arc<dyn Clock>,
    ids: Arc<Mutex<HashMap<InstanceId, String>>>,
    user: Option<String>,
    storage: Option<hostrix_storage::Storage>,
    secrets_dir: Option<std::path::PathBuf>,
    logs: Option<std::path::PathBuf>,
    apart: bool,
    /// The instances whose health is being checked by a command.
    checking: Arc<Mutex<std::collections::HashSet<InstanceId>>>,
}

/// The names of its variables, never their values: some are secrets.
impl std::fmt::Debug for ContainerSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerSpec")
            .field("name", &self.name)
            .field("image", &self.image)
            .field("command", &self.command)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("port", &self.port)
            .field("labels", &self.labels)
            .field("network", &self.network)
            .field("volumes", &self.volumes)
            .finish_non_exhaustive()
    }
}

/// Where a container finds its secrets, one file each, read-only.
pub const SECRETS_MOUNT: &str = "/run/secrets";

impl std::fmt::Debug for ContainerRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerRuntime")
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}

impl ContainerRuntime {
    /// Runs containers on `engine`.
    pub fn new(engine: Arc<dyn ContainerEngine>, clock: Arc<dyn Clock>) -> Self {
        ContainerRuntime {
            engine,
            clock,
            ids: Arc::default(),
            user: Some(DEFAULT_USER.to_owned()),
            storage: None,
            secrets_dir: None,
            logs: None,
            apart: false,
            checking: Arc::default(),
        }
    }

    /// The same runtime, its containers on a network where they do not
    /// reach each other directly ([`NETWORK_APART`]): what applications
    /// reach of each other is then what the server lets them.
    #[must_use]
    pub fn kept_apart(mut self, apart: bool) -> Self {
        self.apart = apart;
        self
    }

    /// The network its containers join.
    pub fn network(&self) -> &'static str {
        if self.apart { NETWORK_APART } else { NETWORK }
    }

    /// The same runtime, giving each container its secrets as files too
    /// (`/run/secrets/NAME`, read-only), kept in `dir` on the server
    /// (readable by HOSTRIX only) while it runs: never in an image.
    pub fn with_secrets_dir(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.secrets_dir = Some(dir.into());
        self
    }

    /// The same runtime, what each container writes going to
    /// `<instance>.log` in `dir`, as for the instances that run natively.
    pub fn with_logs(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.logs = Some(dir.into());
        self
    }

    /// Writes down what the container `id` of `instance` says, until it is
    /// gone; what it said until its file was last written is there already.
    fn follow(&self, instance: InstanceId, id: String) -> HostrixResult<()> {
        let Some(dir) = &self.logs else {
            return Ok(());
        };
        std::fs::create_dir_all(dir)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("{instance}.log")))?;
        let there = file.metadata()?;
        let mut read = (there.len() > 0)
            .then(|| moment(there.modified()))
            .flatten();
        let engine = Arc::clone(&self.engine);
        tokio::spawn(async move {
            loop {
                // Asked before: what it says as it ends is read still.
                let ended = match engine.inspect(&id).await {
                    Ok(info) => !info.running && !info.restarting,
                    Err(e) => e.kind() == hostrix_core::ErrorKind::NotFound,
                };
                match engine.follow(&id, read.clone(), &mut file).await {
                    Ok(until) => read = until,
                    Err(error) => tracing::debug!(%instance, %error, "its logs are not read"),
                }
                if ended {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        Ok(())
    }

    /// The container of `spec`, as it is to be made; its label
    /// [`LABEL_MADE`] says so.
    async fn describe(&self, spec: &InstanceSpec) -> HostrixResult<ContainerSpec> {
        let user = match &self.user {
            // That of its image, which its files may belong to, unless it is
            // root.
            Some(usual) => {
                let own = self.engine.user_of(&spec.artifact.location).await?;
                Some(own.unwrap_or_else(|| usual.clone()))
            }
            None => None,
        };
        // Its own port, whatever the one of the server: many images listen on
        // theirs alone.
        let inside = spec.listens.unwrap_or(spec.port);
        let mut env = spec.env.clone();
        env.insert("PORT".into(), inside.to_string());
        env.entry("HOST".into())
            .or_insert_with(|| "0.0.0.0".to_owned());
        let volumes: Vec<(String, String)> = spec
            .volumes
            .iter()
            .map(|v| {
                let source = match &self.storage {
                    Some(storage) => storage.ensure(spec.app, &v.name)?.display().to_string(),
                    None => volume_name(spec.app, &v.name),
                };
                Ok((source, v.path.clone()))
            })
            .collect::<HostrixResult<_>>()?;
        let mut container = ContainerSpec {
            name: container_name(spec.instance),
            image: spec.artifact.location.clone(),
            command: spec
                .artifact
                .start_command
                .as_ref()
                .map(|command| vec!["/bin/sh".to_owned(), "-c".to_owned(), command.clone()]),
            env,
            port: Some(spec.port),
            inside: Some(inside),
            labels: BTreeMap::from([
                (LABEL_APP.to_owned(), spec.app.to_string()),
                (LABEL_INSTANCE.to_owned(), spec.instance.to_string()),
                (LABEL_RELEASE.to_owned(), spec.release.to_string()),
                (LABEL_PORT.to_owned(), spec.port.to_string()),
            ]),
            network: Some(self.network().to_owned()),
            // A migration half done is not done again by itself.
            restart_on_failure: !runs_once(spec.process()),
            user: user.clone(),
            group: None,
            memory_mib: spec.limits.memory_mib,
            cpu_millis: spec.limits.cpu_millis,
            pids: Some(DEFAULT_PIDS),
            volumes,
            hardened: true,
            // The server, for the service ports of the other applications.
            extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
        };
        if let Some(process) = spec.process() {
            let label = (LABEL_PROCESS.to_owned(), process.to_owned());
            container.labels.extend([label]);
        }
        if let (Some(_), Some(_), Some((folder, _))) =
            (&self.user, &self.storage, container.volumes.first())
            && let Some(owner) = owner(folder)?
        {
            // It still reaches what is written for that of its image.
            container.group = user
                .as_deref()
                .and_then(|user| Some(user.split_once(':')?.1.to_owned()));
            container.user = Some(owner);
        }
        if let Some(dir) = self.secrets_of(spec) {
            container
                .volumes
                .push((dir.display().to_string(), format!("{SECRETS_MOUNT}:ro")));
        }
        let made = container.made();
        container.labels.insert(LABEL_MADE.to_owned(), made);
        Ok(container)
    }

    /// The folder of the secrets of `spec`, when it has some.
    fn secrets_of(&self, spec: &InstanceSpec) -> Option<std::path::PathBuf> {
        let root = self.secrets_dir.as_ref()?;
        (!spec.secrets.is_empty()).then(|| root.join(spec.instance.to_string()))
    }

    /// Writes the secrets of `spec` as files.
    fn write_secrets(&self, spec: &InstanceSpec) -> HostrixResult<()> {
        let (Some(root), Some(dir)) = (&self.secrets_dir, self.secrets_of(spec)) else {
            return Ok(());
        };
        std::fs::create_dir_all(root)?;
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // HOSTRIX alone reaches them on the server; in the container, its
            // user reads them, whoever it is.
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
        }
        for name in &spec.secrets {
            let valid =
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            let Some(value) = spec.env.get(name).filter(|_| valid) else {
                continue;
            };
            let file = dir.join(name);
            std::fs::write(&file, value)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444))?;
            }
        }
        Ok(())
    }

    fn forget_secrets(&self, instance: InstanceId) {
        if let Some(root) = &self.secrets_dir {
            let _ = std::fs::remove_dir_all(root.join(instance.to_string()));
        }
    }

    /// The same runtime, the volumes being folders of `storage` (measured
    /// against a quota) rather than volumes of the engine.
    pub fn with_storage(mut self, storage: hostrix_storage::Storage) -> Self {
        self.storage = Some(storage);
        self
    }

    /// The same runtime, running containers as `user` (`None`: as the
    /// image says, which may be root).
    pub fn as_user(mut self, user: Option<String>) -> Self {
        self.user = user;
        self
    }

    fn id_of(&self, instance: InstanceId) -> String {
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&instance)
            .cloned()
            .unwrap_or_else(|| container_name(instance))
    }

    async fn status_of(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        let id = self.id_of(instance);
        let state = match self.engine.inspect(&id).await {
            Ok(info) => {
                let state = if info.running && info.health.as_deref() == Some("unhealthy") {
                    // The HEALTHCHECK of its image says so.
                    InstanceState::Unhealthy
                } else if info.running || info.restarting {
                    InstanceState::Starting
                } else {
                    match info.exit_code {
                        Some(0) | None => InstanceState::Stopped,
                        Some(_) => InstanceState::Crashed,
                    }
                };
                return Ok(InstanceStatus {
                    instance,
                    state,
                    handle: Some(info.id),
                    since: self.clock.now(),
                    restarts: info.restarts,
                });
            }
            // Removed: stopped and gone.
            Err(e) if e.kind() == hostrix_core::ErrorKind::NotFound => InstanceState::Stopped,
            Err(e) => return Err(e),
        };
        Ok(InstanceStatus {
            instance,
            state,
            handle: None,
            since: self.clock.now(),
            restarts: 0,
        })
    }
}

#[async_trait]
impl Runtime for ContainerRuntime {
    async fn start(
        &self,
        spec: &InstanceSpec,
        logs: &dyn LogSink,
    ) -> HostrixResult<InstanceStatus> {
        let image = &spec.artifact.location;
        if !self.engine.has_image(image).await? {
            logs.line(&format!("pulling {image}"));
            self.engine.pull(image).await?;
        }
        self.engine
            .ensure_network(self.network(), self.apart)
            .await?;
        let container = self.describe(spec).await?;
        // A container left by a crash of HOSTRIX would hold the name.
        self.engine.remove(&container.name).await?;
        self.write_secrets(spec)?;
        let id = match self.engine.create(&container).await {
            Ok(id) => id,
            Err(error) => {
                self.forget_secrets(spec.instance);
                return Err(error);
            }
        };
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(spec.instance, id.clone());
        if let Err(error) = self.engine.start(&id).await {
            let _ = self.engine.remove(&id).await;
            return Err(error);
        }
        if let Err(error) = self.follow(spec.instance, id) {
            tracing::warn!(instance = %spec.instance, %error, "its logs are not kept");
        }
        logs.line(&format!(
            "started the container {} on port {}",
            container.name, spec.port
        ));
        self.status_of(spec.instance).await
    }

    async fn stop(&self, instance: InstanceId, grace_secs: u32) -> HostrixResult<InstanceStatus> {
        let id = self.id_of(instance);
        self.engine.stop(&id, grace_secs).await?;
        let status = self.status_of(instance).await?;
        self.engine.remove(&id).await?;
        self.forget_secrets(instance);
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&instance);
        Ok(InstanceStatus {
            state: if status.state == InstanceState::Crashed {
                InstanceState::Crashed
            } else {
                InstanceState::Stopped
            },
            ..status
        })
    }

    async fn command_check(&self, instance: InstanceId, command: &str) -> CommandCheck {
        // What it writes is not read: nobody would, and it may never end.
        const QUIET: &str = "exec /bin/sh -c \"$1\" check >/dev/null 2>&1";
        let words = ["/bin/sh", "-c", QUIET, "check", command].map(str::to_owned);
        let name = container_name(instance);
        // One at a time, followed to its end even when nobody waits for it any
        // more: those that never end would add up in the container.
        let held = move |checking: &Mutex<std::collections::HashSet<InstanceId>>, on: bool| {
            let mut checking = checking.lock().unwrap_or_else(PoisonError::into_inner);
            if on {
                checking.insert(instance)
            } else {
                checking.remove(&instance)
            }
        };
        if !held(&self.checking, true) {
            return CommandCheck::Failed("the check before is not over".to_owned());
        }
        let (engine, checking) = (Arc::clone(&self.engine), Arc::clone(&self.checking));
        let ran = tokio::spawn(async move {
            let ran = engine.run_in(&name, &words, &[]).await;
            held(&checking, false);
            ran
        });
        match ran.await {
            Ok(Ok(ran)) if ran.code == 0 => CommandCheck::Passed,
            Ok(Ok(ran)) => CommandCheck::Failed(format!("the check exited with {}", ran.code)),
            Ok(Err(error)) => CommandCheck::Failed(format!("cannot run the check: {error}")),
            Err(error) => CommandCheck::Failed(format!("cannot run the check: {error}")),
        }
    }

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.status_of(instance).await
    }

    async fn left(&self) -> HostrixResult<Vec<Left>> {
        let found = self.engine.labelled(LABEL_INSTANCE).await?;
        Ok(found
            .iter()
            .filter_map(|container| {
                let said = |key: &str| container.labels.get(key);
                Some(Left {
                    instance: said(LABEL_INSTANCE)?.parse().ok()?,
                    mode: ExecutionMode::Container,
                    app: said(LABEL_APP).and_then(|app| app.parse().ok()),
                    release: said(LABEL_RELEASE).and_then(|release| release.parse().ok()),
                    port: said(LABEL_PORT).and_then(|port| port.parse().ok()),
                    process: said(LABEL_PROCESS).cloned(),
                })
            })
            .collect())
    }

    async fn take_back(&self, spec: &InstanceSpec) -> HostrixResult<Option<InstanceStatus>> {
        let made = self.describe(spec).await?.made();
        let found = self.engine.inspect(&container_name(spec.instance)).await?;
        if !found.running || found.restarting || found.labels.get(LABEL_MADE) != Some(&made) {
            return Ok(None);
        }
        self.ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(spec.instance, found.id.clone());
        if let Err(error) = self.follow(spec.instance, found.id) {
            tracing::warn!(instance = %spec.instance, %error, "its logs are not kept");
        }
        self.status_of(spec.instance).await.map(Some)
    }
}

#[cfg(test)]
mod tests;
