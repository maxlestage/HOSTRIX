//! # Hostrix hostrix-rollback
//!
//! Going back to an earlier release, in one action.
//!
//! [`target`] chooses where to go: the release before the current one, or
//! a version given. It must have its configuration frozen (releases made
//! before that cannot be started again exactly) and must not be the one
//! running. The deployer then starts it again from its frozen
//! configuration, with no build, and switches the traffic as for any
//! deployment: no interruption, and the current release stays if the
//! earlier one does not become healthy.
//!
//! [`last_healthy`] chooses where the automatic rollback goes when the
//! current release crashes in a loop: the newest earlier release that
//! went live (one of its deployments succeeded), so never a release that
//! failed its health checks, and never forward: a release that crashes in
//! a loop too sends further back, never back and forth.

use std::collections::HashSet;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::EnvironmentId;
use hostrix_database::models::{Release, RunStatus};
use hostrix_database::stores::Stores;
use hostrix_release::ReleaseConfig;

/// How far back releases are looked for.
pub const LOOKBACK: u64 = 100;

/// The release to go back to in `environment`: version `to`, or the one
/// before the current release.
pub async fn target(
    stores: &Stores,
    environment: EnvironmentId,
    to: Option<i64>,
) -> HostrixResult<(Release, ReleaseConfig)> {
    let current = stores
        .environments()
        .get(environment)
        .await?
        .current_release
        .ok_or_else(|| {
            HostrixError::Conflict("nothing runs yet: there is nothing to go back from".into())
        })?;
    let current = stores.releases().get(current).await?;
    let releases = stores
        .releases()
        .of_environment(environment, LOOKBACK)
        .await?;
    let candidate = match to {
        Some(version) => {
            if version == current.version {
                return Err(HostrixError::Conflict(format!(
                    "v{version} is the release running"
                )));
            }
            releases
                .into_iter()
                .find(|r| r.version == version)
                .ok_or_else(|| HostrixError::not_found("release", format!("v{version}")))?
        }
        None => releases
            .into_iter()
            .filter(|r| r.version < current.version)
            .find(|r| ReleaseConfig::parse(&r.config).is_ok())
            .ok_or_else(|| {
                HostrixError::Conflict(format!(
                    "no earlier release to go back to from v{}",
                    current.version
                ))
            })?,
    };
    let config = ReleaseConfig::parse(&candidate.config).map_err(|e| {
        HostrixError::Conflict(format!(
            "v{} cannot be started again: {e}",
            candidate.version
        ))
    })?;
    Ok((candidate, config))
}

/// How many deployments are looked at to know which releases went live.
pub const DEPLOYMENTS_LOOKED_AT: u64 = 500;

/// The release the automatic rollback goes to in `environment`: the newest
/// one older than the current release that went live and can be started
/// again exactly.
pub async fn last_healthy(
    stores: &Stores,
    environment: EnvironmentId,
) -> HostrixResult<(Release, ReleaseConfig)> {
    let environment = stores.environments().get(environment).await?;
    let current = environment.current_release.ok_or_else(|| {
        HostrixError::Conflict("nothing runs yet: there is nothing to go back from".into())
    })?;
    let current = stores.releases().get(current).await?;
    let live: HashSet<_> = stores
        .deployments()
        .recent(environment.app, DEPLOYMENTS_LOOKED_AT)
        .await?
        .into_iter()
        .filter(|d| d.status == RunStatus::Succeeded && d.environment == environment.id)
        .filter_map(|d| d.release)
        .collect();
    stores
        .releases()
        .of_environment(environment.id, LOOKBACK)
        .await?
        .into_iter()
        .filter(|r| r.version < current.version && live.contains(&r.id))
        .find_map(|r| ReleaseConfig::parse(&r.config).ok().map(|c| (r, c)))
        .ok_or_else(|| {
            HostrixError::Conflict(format!(
                "no earlier release went live before v{}: nothing healthy to go back to",
                current.version
            ))
        })
}

#[cfg(test)]
mod tests;
