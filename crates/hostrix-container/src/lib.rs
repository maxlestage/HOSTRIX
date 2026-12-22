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
use bollard::models::{
    ContainerCreateBody, HostConfig, NetworkCreateRequest, PortBinding, RestartPolicy,
    RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, ListContainersOptionsBuilder,
    ListNetworksOptionsBuilder, RemoveContainerOptionsBuilder, StopContainerOptionsBuilder,
};
use futures_util::StreamExt as _;
use hostrix_contracts::model::{InstanceSpec, InstanceState, InstanceStatus};
use hostrix_contracts::ports::{LogSink, Runtime};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::clock::Clock;
use hostrix_core::id::InstanceId;
use serde::{Deserialize, Serialize};

pub mod image;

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
    /// The port published on `127.0.0.1`, the same inside.
    pub port: Option<u16>,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// The network it joins.
    pub network: Option<String>,
    /// Whether the engine starts it again when it fails.
    pub restart_on_failure: bool,
    /// The user it runs as (`10001:10001`); `None`: the image's.
    pub user: Option<String>,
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

/// What HOSTRIX needs from a container engine.
#[async_trait]
pub trait ContainerEngine: Send + Sync + std::fmt::Debug {
    /// What the engine is (and whether it answers).
    async fn info(&self) -> HostrixResult<EngineInfo>;
    /// Whether the image is on the server.
    async fn has_image(&self, image: &str) -> HostrixResult<bool>;
    /// Pulls the image from its registry.
    async fn pull(&self, image: &str) -> HostrixResult<()>;
    /// The network `name`, created when missing; its identifier. `apart`:
    /// its containers do not reach each other (asked when it is created:
    /// a network that exists is left as it is).
    async fn ensure_network(&self, name: &str, apart: bool) -> HostrixResult<String>;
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
    /// What the engine says about a container.
    async fn inspect(&self, id: &str) -> HostrixResult<ContainerInfo>;
    /// The containers carrying the label `key=value`.
    async fn list(&self, key: &str, value: &str) -> HostrixResult<Vec<ContainerInfo>>;
    /// The tags of the images of `repository` (`hostrix/<app>`).
    async fn images(&self, repository: &str) -> HostrixResult<Vec<String>>;
    /// Removes the image `reference`; whether it was there. An image a
    /// container uses is refused.
    async fn remove_image(&self, reference: &str) -> HostrixResult<bool>;
    /// Removes the images without a tag that no container uses; the bytes
    /// given back.
    async fn prune_images(&self) -> HostrixResult<u64>;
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

/// The Docker Engine, through its socket.
#[derive(Debug, Clone)]
pub struct DockerEngine {
    docker: Docker,
    /// The client speaking the version of the API the engine takes, agreed
    /// on first use: the newest both know (Debian's Docker is older than
    /// this client).
    agreed: std::sync::Arc<tokio::sync::OnceCell<Docker>>,
}

impl DockerEngine {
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
        let filters =
            std::collections::HashMap::from([("dangling".to_owned(), vec!["true".to_owned()])]);
        let options = bollard::query_parameters::PruneImagesOptionsBuilder::default()
            .filters(&filters)
            .build();
        let pruned = self
            .client()
            .await
            .prune_images(Some(options))
            .await
            .map_err(|e| docker_error("the unused images", e))?;
        Ok(u64::try_from(pruned.space_reclaimed.unwrap_or(0)).unwrap_or(0))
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

    async fn pull(&self, image: &str) -> HostrixResult<()> {
        let (name, tag) = split_image(image);
        let mut options = CreateImageOptionsBuilder::default().from_image(name);
        if !tag.is_empty() {
            options = options.tag(tag);
        }
        let mut progress = self
            .client()
            .await
            .create_image(Some(options.build()), None, None);
        while let Some(step) = progress.next().await {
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

    async fn ensure_network(&self, name: &str, apart: bool) -> HostrixResult<String> {
        let filters = HashMap::from([("name", vec![name])]);
        let found = self
            .client()
            .await
            .list_networks(Some(
                ListNetworksOptionsBuilder::default()
                    .filters(&filters)
                    .build(),
            ))
            .await
            .map_err(|e| docker_error("networks", e))?;
        if let Some(network) = found.into_iter().find(|n| n.name.as_deref() == Some(name)) {
            return Ok(network.id.unwrap_or_default());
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
            .map_err(|e| docker_error(name, e))?;
        Ok(created.id)
    }

    async fn create(&self, spec: &ContainerSpec) -> HostrixResult<String> {
        let port_bindings = spec.port.map(|port| {
            HashMap::from([(
                format!("{port}/tcp"),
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
            exposed_ports: spec.port.map(|port| vec![format!("{port}/tcp")]),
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
                memory,
                // The same as the memory: no swap.
                memory_swap: memory,
                nano_cpus: spec.cpu_millis.map(|millis| i64::from(millis) * 1_000_000),
                pids_limit: spec.pids.map(i64::from),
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
        let label = format!("{key}={value}");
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
        let options = bollard::query_parameters::BuildImageOptionsBuilder::default()
            .dockerfile(dockerfile)
            .t(tag)
            .rm(true)
            .forcerm(true)
            .pull("true")
            .build();
        let mut progress = self.client().await.build_image(
            options,
            None,
            Some(bollard::body_full(context.into())),
        );
        while let Some(step) = progress.next().await {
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
    builds: Vec<(String, String, Vec<String>)>,
    paused: std::collections::BTreeSet<String>,
    /// The networks whose containers do not reach each other.
    apart: std::collections::BTreeSet<String>,
    stats: BTreeMap<String, ContainerStats>,
    dangling: u64,
}

impl MemoryEngine {
    /// An engine holding no image.
    pub fn new() -> Arc<Self> {
        Arc::new(MemoryEngine::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MemoryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// The images built: their tag, their Dockerfile and the files of their
    /// context.
    pub fn builds(&self) -> Vec<(String, String, Vec<String>)> {
        self.lock().builds.clone()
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

    async fn has_image(&self, image: &str) -> HostrixResult<bool> {
        Ok(self.lock().images.iter().any(|i| i == image))
    }

    async fn pull(&self, image: &str) -> HostrixResult<()> {
        let mut state = self.lock();
        state.pulls.push(image.to_owned());
        state.images.push(image.to_owned());
        Ok(())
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
        Ok(self.lock().containers.remove(id).is_some())
    }

    async fn inspect(&self, id: &str) -> HostrixResult<ContainerInfo> {
        self.lock()
            .containers
            .get(id)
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

/// The name of the container of `instance`.
pub fn container_name(instance: InstanceId) -> String {
    format!("hostrix-{instance}")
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
    apart: bool,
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
            apart: false,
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

    /// Writes the secrets of `spec` as files; the folder to mount.
    fn write_secrets(&self, spec: &InstanceSpec) -> HostrixResult<Option<std::path::PathBuf>> {
        let Some(root) = &self.secrets_dir else {
            return Ok(None);
        };
        if spec.secrets.is_empty() {
            return Ok(None);
        }
        std::fs::create_dir_all(root)?;
        let dir = root.join(spec.instance.to_string());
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
        Ok(Some(dir))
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
        let image = spec.artifact.location.clone();
        if !self.engine.has_image(&image).await? {
            logs.line(&format!("pulling {image}"));
            self.engine.pull(&image).await?;
        }
        self.engine
            .ensure_network(self.network(), self.apart)
            .await?;
        let name = container_name(spec.instance);
        // A container left by a crash of HOSTRIX would hold the name.
        self.engine.remove(&name).await?;
        let mut env = spec.env.clone();
        env.insert("PORT".into(), spec.port.to_string());
        env.entry("HOST".into())
            .or_insert_with(|| "0.0.0.0".to_owned());
        let container = ContainerSpec {
            name: name.clone(),
            image,
            command: spec
                .artifact
                .start_command
                .as_ref()
                .map(|command| vec!["/bin/sh".to_owned(), "-c".to_owned(), command.clone()]),
            env,
            port: Some(spec.port),
            labels: BTreeMap::from([
                (LABEL_APP.to_owned(), spec.app.to_string()),
                (LABEL_INSTANCE.to_owned(), spec.instance.to_string()),
                (LABEL_RELEASE.to_owned(), spec.release.to_string()),
            ]),
            network: Some(self.network().to_owned()),
            restart_on_failure: true,
            user: self.user.clone(),
            memory_mib: spec.limits.memory_mib,
            cpu_millis: spec.limits.cpu_millis,
            pids: Some(DEFAULT_PIDS),
            volumes: spec
                .volumes
                .iter()
                .map(|v| {
                    let source = match &self.storage {
                        Some(storage) => storage.ensure(spec.app, &v.name)?.display().to_string(),
                        None => volume_name(spec.app, &v.name),
                    };
                    Ok((source, v.path.clone()))
                })
                .collect::<HostrixResult<_>>()?,
            hardened: true,
            // The server, for the service ports of the other applications.
            extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
        };
        let mut container = container;
        if let Some(dir) = self.write_secrets(spec)? {
            container
                .volumes
                .push((dir.display().to_string(), format!("{SECRETS_MOUNT}:ro")));
        }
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
        logs.line(&format!(
            "started the container {name} on port {}",
            spec.port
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

    async fn status(&self, instance: InstanceId) -> HostrixResult<InstanceStatus> {
        self.status_of(instance).await
    }
}

#[cfg(test)]
mod tests;
