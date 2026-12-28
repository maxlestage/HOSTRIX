//! The preview of each pull request: an environment of its own.
//!
//! With `[deployments] previews`, a pull request opened, reopened or pushed
//! to gets its environment `preview-<number>`, deployed with its last
//! commit, at `preview-<number>-<app>.<base>` when the server has a base
//! domain. It goes when the pull request is closed, or once nothing was
//! pushed to it for `preview_ttl_hours`: its instances stop, its domain
//! and settings are deleted, its releases stay for the audit.
//!
//! The code of a pull request from a fork is not trusted: it is never
//! deployed.

use std::time::Duration;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use hostrix_database::models::{TlsStatus, Trigger};
use hostrix_dependency::CacheOwner;

use crate::{Deployed, Deployer};

/// What the previews of the server are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSettings {
    /// Whether pull requests get their preview.
    pub enabled: bool,
    /// How long a preview lives without a push.
    pub ttl: Duration,
    /// The base of the automatic sub-domains, if any.
    pub base: Option<String>,
}

impl Default for PreviewSettings {
    fn default() -> Self {
        PreviewSettings {
            enabled: false,
            ttl: Duration::from_secs(72 * 3600),
            base: None,
        }
    }
}

/// The environment of the preview of the pull request `number`.
pub fn environment_name(number: u64) -> String {
    format!("preview-{number}")
}

/// Where the preview of the pull request `number` of `app` answers.
pub fn hostname(app: &str, number: u64, base: &str) -> String {
    format!("preview-{number}-{app}.{base}")
}

/// What to do with a change of a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestOutcome {
    /// Deploy its preview.
    Deploy,
    /// Delete its preview.
    Close,
    /// Nothing.
    Ignore,
}

/// Whether the environment `name` is a preview.
pub fn is_preview(name: &str) -> bool {
    name.strip_prefix("preview-")
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// Whose caches the builds of `app` for its environment `name` use.
pub fn caches_of(app: AppId, name: &str) -> CacheOwner {
    if is_preview(name) {
        CacheOwner::preview(app, name)
    } else {
        app.into()
    }
}

/// What `action` on a pull request means for its preview; a fork's is
/// never deployed.
pub fn outcome(action: &str, from_fork: bool) -> PullRequestOutcome {
    match action {
        "closed" => PullRequestOutcome::Close,
        "opened" | "reopened" | "synchronize" if !from_fork => PullRequestOutcome::Deploy,
        _ => PullRequestOutcome::Ignore,
    }
}

impl Deployer {
    /// Deploys `head_commit` (of `head_branch`) as the preview of the pull
    /// request `number` of `app`, its environment made the first time.
    pub async fn preview(
        &self,
        app: AppId,
        number: u64,
        head_branch: &str,
        head_commit: &str,
    ) -> HostrixResult<Deployed> {
        if !self.previews.enabled {
            return Err(HostrixError::invalid(
                "the previews of pull requests are off ([deployments] previews)",
            ));
        }
        let name = environment_name(number);
        let environments = self.stores.environments();
        let environment = match environments.named(app, &name).await {
            Ok(environment) => environment,
            Err(HostrixError::NotFound { .. }) => environments.create(app, &name).await?,
            Err(e) => return Err(e),
        };
        let mut settings = environments.settings(environment.id).await?;
        settings.branch = Some(head_branch.to_owned());
        settings.auto_deploy = false;
        environments.set_settings(settings).await?;

        let record = self.stores.apps().get(app).await?;
        let url = match &self.previews.base {
            Some(base) => {
                let host = hostname(&record.name, number, base);
                match self.stores.domains().by_hostname(&host).await {
                    Ok(domain) if domain.environment == environment.id => Some(host),
                    Ok(_) => {
                        tracing::warn!(%app, %host, "the name of the preview is taken");
                        None
                    }
                    Err(HostrixError::NotFound { .. }) => {
                        // Under the base domain, whose wildcard points here.
                        let domain = self.stores.domains().add(environment.id, &host).await?;
                        self.stores
                            .domains()
                            .set_status(domain.id, true, TlsStatus::None, None)
                            .await?;
                        Some(host)
                    }
                    Err(e) => return Err(e),
                }
            }
            None => None,
        };
        let expires_at = self.stores.now()
            + chrono::Duration::from_std(self.previews.ttl)
                .map_err(|e| HostrixError::invalid(format!("preview_ttl_hours: {e}")))?;
        self.stores
            .previews()
            .record(
                app,
                environment.id,
                i64::try_from(number).unwrap_or(i64::MAX),
                head_branch,
                head_commit,
                url.as_deref(),
                expires_at,
            )
            .await?;
        self.deploy_to(app, &name, head_commit, Trigger::Push).await
    }

    /// Deletes the preview of the pull request `number` of `app`; whether
    /// there was one.
    pub async fn close_preview(&self, app: AppId, number: u64) -> HostrixResult<bool> {
        let name = environment_name(number);
        let environment = match self.stores.environments().named(app, &name).await {
            Ok(environment) => environment,
            Err(HostrixError::NotFound { .. }) => return Ok(false),
            Err(e) => return Err(e),
        };
        self.stores.environments().delete(environment.id).await?;
        let stopped = self.retire_environment(app, environment.id).await?;
        self.reroute(app).await?;
        self.forget_caches(caches_of(app, &name));
        tracing::info!(%app, number, stopped, "preview deleted");
        Ok(true)
    }

    /// Forgets, aside, what the builds of `owner` kept.
    pub(crate) fn forget_caches(&self, owner: CacheOwner) {
        let (dependencies, builds) = (self.toolbox.cache.clone(), self.toolbox.build_cache.clone());
        tokio::task::spawn_blocking(move || {
            let gone = dependencies
                .map_or(Ok(()), |cache| cache.forget(&owner))
                .and_then(|()| builds.map_or(Ok(()), |cache| cache.forget_all(&owner)));
            if let Err(error) = gone {
                tracing::warn!(?owner, %error, "its caches stay");
            }
        });
    }

    /// Deletes the previews nothing was pushed to for their time; how many.
    pub async fn expire_previews(&self) -> HostrixResult<usize> {
        let mut closed = 0;
        for preview in self.stores.previews().expired(self.stores.now()).await? {
            let number = u64::try_from(preview.number).unwrap_or_default();
            match self.close_preview(preview.app, number).await {
                Ok(true) => closed += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(app = %preview.app, number, %error, "an expired preview stays");
                }
            }
        }
        Ok(closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_pull_request_does_to_its_preview() {
        assert_eq!(outcome("opened", false), PullRequestOutcome::Deploy);
        assert_eq!(outcome("synchronize", false), PullRequestOutcome::Deploy);
        assert_eq!(outcome("reopened", false), PullRequestOutcome::Deploy);
        assert_eq!(
            outcome("opened", true),
            PullRequestOutcome::Ignore,
            "a fork"
        );
        assert_eq!(outcome("closed", true), PullRequestOutcome::Close);
        assert_eq!(outcome("closed", false), PullRequestOutcome::Close);
        assert_eq!(outcome("labeled", false), PullRequestOutcome::Ignore);
        assert_eq!(environment_name(42), "preview-42");
        assert_eq!(
            hostname("shop", 42, "apps.example.com"),
            "preview-42-shop.apps.example.com"
        );
    }
}
