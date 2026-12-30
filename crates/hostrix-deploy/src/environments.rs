//! What an environment changes for its deployments.
//!
//! An application has `production`, and as many other environments as it
//! wants (`development`, `staging`, `preview-42`…), each with its releases,
//! its instances, its domains and its settings:
//!
//! - its **variables** replace those of `hostrix.toml`, which replace those
//!   that its project gives to all its applications;
//! - its **resources** (instances, memory, CPU) replace those of
//!   `hostrix.toml`;
//! - its **secrets**: those of the application, replaced by those named
//!   `NAME@environment`;
//! - its **volumes** are its own outside production (`staging_data` for
//!   `data`): a staging never writes into the data of production;
//! - a deployment of one environment never stops the instances of another;
//!   only production is reached on the service port of the application.

use std::collections::{BTreeMap, BTreeSet};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_database::models::{EnvironmentSettings, ProjectVariables, ScaleBounds};
use hostrix_manifest::Plan;

/// The name of the volume `name` in the environment `environment`.
pub fn volume_name(environment: &str, name: &str) -> String {
    if environment == "production" {
        name.to_owned()
    } else {
        format!("{environment}_{name}")
    }
}

/// `instances` within `bounds`.
pub fn within_bounds(instances: u16, bounds: &ScaleBounds) -> u16 {
    let min = u16::try_from(bounds.min_instances.max(1)).unwrap_or(1);
    let max = u16::try_from(bounds.max_instances.max(1)).unwrap_or(u16::MAX);
    instances.clamp(min, max.max(min))
}

/// The variables written as `env` for `whose`.
fn written(env: &str, whose: &str) -> HostrixResult<BTreeMap<String, String>> {
    serde_json::from_str(env)
        .map_err(|e| HostrixError::invalid(format!("the variables of {whose}: {e}")))
}

/// Adds to `plan` the variables that its project gives, but those it has;
/// answers with the names of the ones it had of its own.
pub fn share(plan: &mut Plan, variables: &ProjectVariables) -> HostrixResult<BTreeSet<String>> {
    let own = plan.env.keys().cloned().collect();
    for (name, value) in written(&variables.env, "the project")? {
        plan.env.entry(name).or_insert(value);
    }
    Ok(own)
}

/// Applies to `plan` what the environment `environment` changes.
pub fn apply(
    plan: &mut Plan,
    environment: &str,
    settings: &EnvironmentSettings,
) -> HostrixResult<()> {
    plan.env.extend(written(&settings.env, environment)?);
    if let Some(instances) = settings.instances {
        plan.instances = u16::try_from(instances)
            .map_err(|_| HostrixError::invalid(format!("{instances} instances")))?;
    }
    if let Some(memory) = settings.memory_mib {
        plan.run_limits.memory_mib = u32::try_from(memory).ok();
    }
    if let Some(cpu) = settings.cpu_millis {
        plan.run_limits.cpu_millis = u32::try_from(cpu).ok();
    }
    for volume in &mut plan.volumes {
        let own = volume_name(environment, &volume.name);
        if own.len() > 64 {
            return Err(HostrixError::invalid(format!(
                "the volume {} of {environment} would be named {own}, longer than 64: give it \
                 a shorter name",
                volume.name
            )));
        }
        volume.name = own;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn plan() -> Plan {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("hostrix.toml"),
            "[app]\nstack = \"docker\"\nmode = \"container\"\n[run]\ninstances = 3\nmemory_mib = 512\nvolumes = { data = \"/var/lib/data\" }\n[env]\nLOG_LEVEL = \"info\"\nREGION = \"eu\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("Dockerfile"), "FROM scratch\n").unwrap();
        hostrix_manifest::plan::plan_for(dir.path()).unwrap()
    }

    fn settings(env: &str) -> EnvironmentSettings {
        EnvironmentSettings {
            id: 0,
            environment: hostrix_core::id::EnvironmentId::new(),
            branch: None,
            auto_deploy: false,
            instances: None,
            memory_mib: None,
            cpu_millis: None,
            env: env.to_owned(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn production_as_the_manifest_says_unless_changed() {
        let mut production = plan();
        apply(&mut production, "production", &settings("{}")).unwrap();
        assert_eq!(production, plan());
    }

    #[test]
    fn an_environment_has_its_variables_resources_and_volumes() {
        let mut staging = plan();
        let mut changes = settings(r#"{"LOG_LEVEL":"debug"}"#);
        changes.instances = Some(1);
        changes.memory_mib = Some(256);
        changes.cpu_millis = Some(500);
        apply(&mut staging, "staging", &changes).unwrap();
        assert_eq!(staging.env.get("LOG_LEVEL").unwrap(), "debug");
        assert_eq!(staging.env.get("REGION").unwrap(), "eu");
        assert_eq!(staging.instances, 1);
        assert_eq!(staging.run_limits.memory_mib, Some(256));
        assert_eq!(staging.run_limits.cpu_millis, Some(500));
        assert_eq!(staging.volumes[0].name, "staging_data");
        assert_eq!(staging.volumes[0].path, "/var/lib/data");

        let mut long = plan();
        long.volumes[0].name = "v".repeat(32);
        assert!(apply(&mut long, &"e".repeat(32), &settings("{}")).is_err());
        assert!(apply(&mut plan(), "staging", &settings("[]")).is_err());
    }
}
