//! The repositories the App can reach: those of each installation.

use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{GitHubApp, Method, api_error, decode};

/// A repository the App can reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// `owner/name`.
    pub full_name: String,
    /// The branch GitHub opens first (`main`).
    pub default_branch: String,
    /// Not public.
    pub private: bool,
    /// Read-only.
    #[serde(default)]
    pub archived: bool,
}

/// A repository and the installation that reaches it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reachable {
    /// The installation.
    pub installation: u64,
    /// The repository.
    #[serde(flatten)]
    pub repository: Repository,
}

#[derive(Deserialize)]
struct Page {
    repositories: Vec<Repository>,
}

const PAGE: usize = 100;

impl GitHubApp {
    /// The repositories of `installation`.
    pub async fn repositories(&self, installation: u64) -> HostrixResult<Vec<Repository>> {
        let mut all = Vec::new();
        for page in 1.. {
            let path = format!("/installation/repositories?per_page={PAGE}&page={page}");
            let answer = self.request(installation, Method::Get, &path, None).await?;
            if answer.status != 200 {
                return Err(api_error(
                    &answer,
                    &format!("the repositories of installation {installation}"),
                ));
            }
            let batch: Page = decode(answer.body, "the repositories")?;
            let last = batch.repositories.len() < PAGE;
            all.extend(batch.repositories);
            if last {
                break;
            }
        }
        Ok(all)
    }

    /// Every repository the App reaches, by name, through the installations
    /// that are not suspended.
    pub async fn reachable_repositories(&self) -> HostrixResult<Vec<Reachable>> {
        let mut all = Vec::new();
        for installation in self.installations().await? {
            if installation.suspended_at.is_some() {
                continue;
            }
            for repository in self.repositories(installation.id).await? {
                all.push(Reachable {
                    installation: installation.id,
                    repository,
                });
            }
        }
        all.sort_by(|a, b| a.repository.full_name.cmp(&b.repository.full_name));
        Ok(all)
    }

    /// One repository, through the installation that reaches it; `NotFound`
    /// when the App is not installed there.
    pub async fn reachable(&self, full_name: &str) -> HostrixResult<Reachable> {
        let installation = self.installation_for(full_name).await?;
        let path = format!("/repos/{full_name}");
        let answer = self.request(installation, Method::Get, &path, None).await?;
        if answer.status != 200 {
            return Err(api_error(&answer, full_name));
        }
        Ok(Reachable {
            installation,
            repository: decode(answer.body, "the repository")?,
        })
    }

    /// A token to fetch `full_name` with git: it reads its contents and nothing
    /// else, of no other repository. `None` when the App is not installed there, or there is none: a
    /// public repository is fetched without one.
    pub async fn clone_token(&self, full_name: &str) -> HostrixResult<Option<Secret<String>>> {
        if !self.is_connected() {
            return Ok(None);
        }
        match self.installation_for(full_name).await {
            Ok(installation) => {
                let token = self.reading_token(installation, full_name).await?;
                Ok(Some(token.token))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Where git fetches `full_name` (`owner/name`) from on GitHub.
pub fn clone_url(full_name: &str) -> String {
    format!("https://github.com/{full_name}.git")
}
