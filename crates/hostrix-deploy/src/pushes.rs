//! Whether a push deploys an application: what `hostrix.toml` says of it, and
//! whether the push is about this application at all, when its repository
//! holds several.

use hostrix_contracts::prelude::*;
use hostrix_database::audit::{Actor, NewEntry};
use hostrix_git::FetchRequest;
use hostrix_manifest::proposal::{FOLDER, Proposal};

use crate::Deployer;

/// `folder`, without what does not change it.
fn tidy(folder: &str) -> &str {
    folder.trim_start_matches("./").trim_matches('/')
}

impl Deployer {
    /// Whether the push is left aside, saying why. When that cannot be known,
    /// it deploys, and says what is wrong.
    pub(crate) async fn leaves(
        &self,
        app: AppId,
        environment: &str,
        branch: Option<&str>,
        commit: &str,
    ) -> bool {
        match self.left_aside(app, environment, branch, commit).await {
            Ok(Some(why)) => {
                tracing::info!(%app, environment, commit, why, "the push deploys nothing");
                // For who expected it, in the journal of the application.
                let entry = NewEntry::new(Actor::System("hostrixd".into()), "push.left_aside")
                    .target(commit.to_owned())
                    .app(app)
                    .details(serde_json::json!({ "environment": environment, "why": why }));
                if let Err(error) = self.stores.audit().record(entry).await {
                    tracing::warn!(%app, %error, "the audit log did not take it");
                }
                true
            }
            Ok(None) => false,
            Err(error) => {
                tracing::debug!(%app, commit, %error, "what the push changes is not known");
                false
            }
        }
    }

    /// Why the push of `commit` to `branch` does not deploy `app`; `None` when
    /// it does.
    ///
    /// - `[deploy] auto = false`, or another `branch`, in the `hostrix.toml`
    ///   of this commit;
    /// - nothing changed since what `environment` runs but the folders of the
    ///   other applications of the repository, and these do not use one
    ///   another.
    pub async fn left_aside(
        &self,
        app: AppId,
        environment: &str,
        branch: Option<&str>,
        commit: &str,
    ) -> HostrixResult<Option<String>> {
        let record = self.stores.apps().get(app).await?;
        let Some(repository) = &record.repository else {
            return Ok(None);
        };
        let request = FetchRequest::commit((self.url_of)(repository), commit)
            .on_branch(branch.unwrap_or(&record.branch));
        let (repositories, _) = self.fetching(&record).await?;
        repositories.fetch(repository, request).await?;

        let proposal = match self.stores.needs().proposal(app).await? {
            Some(record) => serde_json::from_str(&record.body).unwrap_or_default(),
            None => Proposal::default(),
        };
        let usual = proposal.item(FOLDER);
        let chosen = self.folder_of(app).await?;
        let folder = (chosen.as_deref()).or(usual.map(|item| item.value.as_str()));

        if environment == "production" {
            let manifest = repositories.manifest(repository, commit, folder).await?;
            let said = manifest.map(|manifest| manifest.deploy).unwrap_or_default();
            if said.auto == Some(false) {
                return Ok(Some("auto = false in [deploy] of hostrix.toml".to_owned()));
            }
            if let (Some(said), Some(pushed)) = (said.branch.as_deref(), branch)
                && said != pushed
            {
                return Ok(Some(format!(
                    "branch = {said:?} in [deploy] of hostrix.toml, not {pushed:?}"
                )));
            }
        }

        let (Some(folder), Some(item), true) = (folder, usual, proposal.apart) else {
            return Ok(None);
        };
        let folder = tidy(folder);
        let within = |a: &str, b: &str| a == b || a.starts_with(&format!("{b}/"));
        let others: Vec<String> = (item.choices.iter())
            .map(|other| tidy(other))
            .filter(|other| *other != "." && !within(other, folder) && !within(folder, other))
            .map(str::to_owned)
            .collect();
        let place = self.stores.environments().named(app, environment).await?;
        let (Some(current), false) = (place.current_release, others.is_empty()) else {
            return Ok(None);
        };
        let release = self.stores.releases().get(current).await?;
        let running = self.stores.builds().get(release.build).await?.commit;
        let touched = repositories
            .differ(repository, &running, commit, others)
            .await?;
        Ok((!touched).then(|| format!("nothing changed for {folder} since {running}")))
    }
}
