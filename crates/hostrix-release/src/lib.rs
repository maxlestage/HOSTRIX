//! # Hostrix hostrix-release
//!
//! Releases, numbered per environment (v1, v2…), each with its
//! configuration frozen when it was made: what runs (the artifact and its
//! digest, the start command, the mode), how (port, instances, limits,
//! health check, volumes), with what (the plain variables and the names of
//! the secrets, never their values), and from what (commit, branch).
//!
//! - [`ReleaseConfig::freeze`] makes it from the plan of a deployment;
//!   [`ReleaseConfig::spec`] gives back exactly the instance it describes,
//!   so a release starts the same way months later (a rollback);
//! - [`ReleaseConfig::digest`] fingerprints it; [`ReleaseConfig::diff`]
//!   says what changed from another release;
//! - [`history`] lists the releases of an environment, the current one
//!   marked. Releases made before the configuration was typed are listed
//!   without it.

use std::collections::BTreeMap;

use hostrix_contracts::execution::Triggers;
use hostrix_contracts::model::{
    Artifact, ExecutionMode, InstanceSpec, PROCESS_VARIABLE, ResourceLimits, Stack, VolumeMount,
    Worker,
};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::{AppId, BuildId, EnvironmentId, InstanceId, ReleaseId};
use hostrix_database::stores::Stores;
use hostrix_manifest::Plan;
use hostrix_manifest::plan::HealthPlan;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The version of the shape of [`ReleaseConfig`].
pub const SCHEMA: u32 = 1;

/// Where a release comes from and how it was decided to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// The commit built.
    pub commit: String,
    /// The branch, when known.
    pub branch: Option<String>,
    /// Who decided the mode (`dashboard`, `manifest`, `project`, `server`).
    pub mode_decided_by: String,
    /// Why.
    pub mode_reasons: Vec<String>,
}

/// The configuration of a release, frozen when it was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseConfig {
    /// The shape of this record ([`SCHEMA`]).
    pub schema: u32,
    /// What runs.
    pub artifact: Artifact,
    /// Native process or container.
    pub mode: ExecutionMode,
    /// Who decided the mode.
    pub mode_decided_by: String,
    /// Why.
    pub mode_reasons: Vec<String>,
    /// The technology.
    pub stack: Stack,
    /// The framework, when one was recognized.
    pub framework: Option<String>,
    /// A fixed port; `None`: HOSTRIX chooses one.
    pub port: Option<u16>,
    /// How many instances run.
    pub instances: u16,
    /// The command run once before they start, when it is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Worker>,
    /// Whether the previews of its pull requests run it, and the processes
    /// beside the web instances.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_previews: bool,
    /// The processes that run beside them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workers: BTreeMap<String, Worker>,
    /// How health is checked.
    pub health: Option<HealthPlan>,
    /// The limits of an instance.
    pub limits: ResourceLimits,
    /// The plain variables.
    pub env: BTreeMap<String, String>,
    /// The names of the secrets given to the instances.
    pub secrets: Vec<String>,
    /// The persistent volumes.
    pub volumes: Vec<VolumeMount>,
    /// The commit built.
    pub commit: String,
    /// The branch, when known.
    pub branch: Option<String>,
    /// How it replaces the one before.
    #[serde(default)]
    pub strategy: hostrix_contracts::model::Strategy,
    /// How the proxy spreads its requests.
    #[serde(default)]
    pub routing: hostrix_contracts::model::Routing,
    /// What is done before its instances.
    #[serde(
        default,
        skip_serializing_if = "hostrix_contracts::edge::EdgePolicy::is_empty"
    )]
    pub edge: hostrix_contracts::edge::EdgePolicy,
    /// Who may enter.
    #[serde(
        default,
        skip_serializing_if = "hostrix_contracts::access::AccessPolicy::is_empty"
    )]
    pub access: hostrix_contracts::access::AccessPolicy,
    /// Where its instances run, in a cluster.
    #[serde(default)]
    pub placement: hostrix_contracts::model::Placement,
    /// How it takes the traffic, when it is a canary.
    #[serde(default)]
    pub canary: hostrix_contracts::model::CanaryPolicy,
    /// What starts its executions.
    #[serde(default, skip_serializing_if = "Triggers::is_empty")]
    pub triggers: Triggers,
    /// Stopped after this many seconds without a request, in production.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep_after_secs: Option<u32>,
    /// The database migrations it was made with; `None` before HOSTRIX
    /// looked at them.
    #[serde(default)]
    pub migrations: Option<migrations::Migrations>,
}

/// One difference between two releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// What changed (`commit`, `env.RUST_LOG`, `limits.memory_mib`…).
    pub field: String,
    /// Before, as text (`None`: it was not there).
    pub before: Option<String>,
    /// After, as text (`None`: it is gone).
    pub after: Option<String>,
}

/// The digest of a configuration as it was frozen, whatever this version of
/// HOSTRIX adds to what it reads of it.
fn digest_of(frozen: &str) -> String {
    // As `to_value` writes it: the keys in order.
    let digest = Sha256::digest(frozen);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

impl ReleaseConfig {
    /// Freezes what `plan` says, for `artifact` built from `origin`, with
    /// the secrets named `secrets`.
    pub fn freeze(plan: &Plan, artifact: Artifact, origin: Origin, secrets: Vec<String>) -> Self {
        let mut secrets = secrets;
        secrets.sort();
        secrets.dedup();
        ReleaseConfig {
            schema: SCHEMA,
            mode: artifact.mode,
            artifact,
            mode_decided_by: origin.mode_decided_by,
            mode_reasons: origin.mode_reasons,
            stack: plan.stack,
            framework: plan.framework.clone(),
            port: plan.port,
            instances: plan.instances,
            before: plan.before.clone(),
            in_previews: plan.in_previews,
            workers: plan.workers.clone(),
            health: plan.health.clone(),
            limits: plan.run_limits,
            env: plan
                .production()
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .chain(plan.env.clone())
                .collect(),
            secrets,
            volumes: plan.volumes.clone(),
            commit: origin.commit,
            branch: origin.branch,
            strategy: plan.strategy,
            routing: plan.routing,
            edge: plan.edge.clone(),
            access: plan.access.clone(),
            placement: plan.placement.clone(),
            canary: plan.canary.clone(),
            triggers: plan.triggers.clone(),
            sleep_after_secs: plan.sleep_after_secs,
            migrations: None,
        }
    }

    /// The record, as stored with the release.
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// Reads a stored record; an error for another shape (an older release).
    pub fn parse(text: &str) -> HostrixResult<Self> {
        let value: serde_json::Value = serde_json::from_str(text).map_err(|e| {
            HostrixError::invalid(format!("the release configuration cannot be read: {e}"))
        })?;
        match value.get("schema").and_then(serde_json::Value::as_u64) {
            Some(schema) if schema == u64::from(SCHEMA) => {
                serde_json::from_value(value).map_err(|e| {
                    HostrixError::invalid(format!("the release configuration cannot be read: {e}"))
                })
            }
            Some(schema) => Err(HostrixError::invalid(format!(
                "the release configuration has the shape {schema}, this HOSTRIX reads {SCHEMA}"
            ))),
            None => Err(HostrixError::invalid(
                "the release was made before configurations were frozen",
            )),
        }
    }

    /// Its SHA-256: the same configuration, the same digest.
    pub fn digest(&self) -> String {
        digest_of(&self.to_value().to_string())
    }

    /// The instance this release describes, on `port`; `secrets` are the
    /// values of its secrets (decrypted by the caller).
    pub fn spec(
        &self,
        app: AppId,
        release: ReleaseId,
        version: i64,
        instance: InstanceId,
        port: u16,
        secrets: &BTreeMap<String, String>,
    ) -> HostrixResult<InstanceSpec> {
        let mut env = self.env.clone();
        for name in &self.secrets {
            let value = secrets.get(name).ok_or_else(|| {
                HostrixError::not_found("secret", format!("{name} (asked by release v{version})"))
            })?;
            env.insert(name.clone(), value.clone());
        }
        env.insert("HOSTRIX_RELEASE".into(), format!("v{version}"));
        // Its web instances are none.
        env.remove(PROCESS_VARIABLE);
        Ok(InstanceSpec {
            placement: self.placement.clone(),
            instance,
            app,
            release,
            artifact: self.artifact.clone(),
            port,
            // What its image or `run.port` says; natively, `$PORT` alone does.
            listens: self
                .port
                .filter(|_| self.artifact.mode == ExecutionMode::Container),
            env,
            limits: self.limits,
            volumes: self.volumes.clone(),
            secrets: self.secrets.iter().cloned().collect(),
        })
    }

    /// `web`, an instance of this release, as one of its background process
    /// `name`. It runs on this server, wherever the others do.
    pub fn as_worker(&self, mut web: InstanceSpec, name: &str, worker: &Worker) -> InstanceSpec {
        web.env.insert(PROCESS_VARIABLE.to_owned(), name.to_owned());
        web.artifact.start_command = Some(worker.command.clone());
        web.limits = worker.limits;
        web.placement.nodes = false;
        web.listens = None;
        web
    }

    /// What changed from `before` to this release.
    pub fn diff(&self, before: &ReleaseConfig) -> Vec<Change> {
        fn flatten(value: &serde_json::Value, prefix: &str, out: &mut BTreeMap<String, String>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, value) in map {
                        let path = if prefix.is_empty() {
                            key.clone()
                        } else {
                            format!("{prefix}.{key}")
                        };
                        flatten(value, &path, out);
                    }
                }
                serde_json::Value::Null => {}
                serde_json::Value::String(text) => {
                    out.insert(prefix.to_owned(), text.clone());
                }
                other => {
                    out.insert(prefix.to_owned(), other.to_string());
                }
            }
        }
        let (mut old, mut new) = (BTreeMap::new(), BTreeMap::new());
        flatten(&before.to_value(), "", &mut old);
        flatten(&self.to_value(), "", &mut new);
        let mut fields: Vec<&String> = old.keys().chain(new.keys()).collect();
        fields.sort();
        fields.dedup();
        fields
            .into_iter()
            .filter(|field| old.get(*field) != new.get(*field))
            // The digest of the build changes with every build: the commit says it.
            .filter(|field| {
                field.as_str() != "artifact.build" && field.as_str() != "artifact.location"
            })
            .map(|field| Change {
                field: field.clone(),
                before: old.get(field).cloned(),
                after: new.get(field).cloned(),
            })
            .collect()
    }
}

/// A release, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseView {
    /// The release.
    pub id: ReleaseId,
    /// Its number in the environment.
    pub version: i64,
    /// The build it runs.
    pub build: BuildId,
    /// When it was made.
    pub created_at: hostrix_core::clock::Timestamp,
    /// Whether it is the one running.
    pub current: bool,
    /// Its frozen configuration, when it has one.
    pub config: Option<ReleaseConfig>,
    /// The digest of that configuration.
    pub digest: Option<String>,
    /// Whether the release before it can still be gone back to: `false`
    /// once it made a destructive migration.
    pub reversible: bool,
    /// Why this release can no longer be gone back to from the one running;
    /// `None` when it can.
    pub blocked: Option<String>,
}

/// The `limit` newest releases of `environment`, the current one marked.
pub async fn history(
    stores: &Stores,
    environment: EnvironmentId,
    limit: u64,
) -> HostrixResult<Vec<ReleaseView>> {
    let current = stores
        .environments()
        .get(environment)
        .await?
        .current_release;
    let running = match current {
        Some(current) => {
            let release = stores.releases().get(current).await?;
            ReleaseConfig::parse(&release.config).ok()
        }
        None => None,
    };
    let releases = stores.releases().of_environment(environment, limit).await?;
    // The newest first: what the ones already seen did is what a release
    // older than them may not know.
    let mut newer = BTreeMap::new();
    let mut views = Vec::with_capacity(releases.len());
    for release in releases {
        let config = ReleaseConfig::parse(&release.config).ok();
        let blocked = match (&running, &config) {
            (Some(running), Some(config)) if current != Some(release.id) => {
                migrations::unknown_to(config, running, &newer)
            }
            _ => None,
        };
        if let Some(made) = config.as_ref().and_then(|c| c.migrations.as_ref()) {
            newer.extend(made.destructive.clone());
        }
        views.push(ReleaseView {
            id: release.id,
            version: release.version,
            build: release.build,
            created_at: release.created_at,
            current: current == Some(release.id),
            digest: config.is_some().then(|| digest_of(&release.config)),
            reversible: config
                .as_ref()
                .and_then(|c| c.migrations.as_ref())
                .is_none_or(|m| m.destructive.is_empty()),
            blocked,
            config,
        });
    }
    Ok(views)
}

pub mod canary;
pub mod migrations;
pub mod switch;

#[cfg(test)]
mod tests;
