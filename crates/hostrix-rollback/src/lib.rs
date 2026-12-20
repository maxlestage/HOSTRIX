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

use hostrix_core::id::EnvironmentId;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_database::models::Release;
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

#[cfg(test)]
mod tests;
