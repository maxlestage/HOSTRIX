//! What is installed from the catalogue, and the files it is deployed from.

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::{Stores, missing};
use crate::db_error;
use crate::models::{App, AppEdition, AppFiles, AppImage, Installation};

/// The file of an edition that says which files were sent.
const SENT: &str = "sent";

/// What is installed.
#[derive(Debug, Clone, Copy)]
pub struct InstallationStore<'a>(pub(super) &'a Stores);

/// What stands for the commit of the edition `digest`.
pub fn commit_of(digest: &str) -> &str {
    digest.get(..40).unwrap_or(digest)
}

/// The digest of the files that were sent, when `content` is that of an
/// edition of them.
pub fn sent_in(content: &str) -> Option<String> {
    let read: serde_json::Value = serde_json::from_str(content).ok()?;
    let read = read.as_object().filter(|read| read.len() == 1)?;
    Some(read.get(SENT)?.as_str()?.to_owned())
}

impl InstallationStore<'_> {
    /// Keeps a new one.
    pub async fn add(&self, mut new: Installation) -> HostrixResult<Installation> {
        new.insert(self.0.db()).await.map_err(db_error)?;
        Ok(new)
    }

    /// That of the application `app`.
    pub async fn of_app(&self, app: AppId) -> HostrixResult<Option<Installation>> {
        Installation::query()
            .filter(Installation::APP.eq(app))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }

    /// One, as it is now.
    pub async fn get(&self, id: InstallationId) -> HostrixResult<Installation> {
        Installation::find(self.0.db(), id)
            .await
            .map_err(db_error)?
            .ok_or_else(|| missing("installation", id))
    }

    /// Every one (of `organization`), by name.
    pub async fn list(
        &self,
        organization: Option<OrganizationId>,
    ) -> HostrixResult<Vec<Installation>> {
        let mut query = Installation::query();
        if let Some(organization) = organization {
            query = query.filter(Installation::ORGANIZATION.eq(organization));
        }
        query
            .order_by(Installation::NAME.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Writes one again.
    pub async fn save(&self, installation: &Installation) -> HostrixResult<()> {
        installation.update(self.0.db()).await.map_err(db_error)
    }

    /// Forgets one.
    pub async fn forget(&self, id: InstallationId) -> HostrixResult<()> {
        Installation::delete_by_key(self.0.db(), id)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// The image `app` is deployed from, when it is; a repository goes before.
    pub async fn image_of(&self, app: AppId) -> HostrixResult<Option<AppImage>> {
        AppImage::find(self.0.db(), app).await.map_err(db_error)
    }

    /// Deploys an application from `image`, in place of the one it had.
    pub async fn set_image(&self, mut image: AppImage) -> HostrixResult<AppImage> {
        image.updated_at = self.0.now();
        let done = match self.image_of(image.app).await? {
            Some(_) => image.update(self.0.db()).await.map(drop),
            None => image.insert(self.0.db()).await.map(drop),
        };
        done.map_err(db_error)?;
        self.forget_files(image.app).await?;
        Ok(image)
    }

    /// The files `app` is deployed from, when they were sent; a repository
    /// goes before.
    pub async fn files_of(&self, app: AppId) -> HostrixResult<Option<AppFiles>> {
        AppFiles::find(self.0.db(), app).await.map_err(db_error)
    }

    /// Deploys an application from `files`, in place of what it had: what
    /// stands for their commit is written in them.
    pub async fn set_files(&self, mut files: AppFiles) -> HostrixResult<AppFiles> {
        let content = serde_json::json!({ SENT: files.sha256 }).to_string();
        // Not that of an edition of the catalogue nor of an image, whatever
        // the files are.
        let digest = files.sha256.clone();
        self.keep(files.app, &digest, &content).await?;
        files.commit = commit_of(&digest).to_owned();
        files.updated_at = self.0.now();
        let done = match self.files_of(files.app).await? {
            Some(_) => files.update(self.0.db()).await.map(drop),
            None => files.insert(self.0.db()).await.map(drop),
        };
        done.map_err(db_error)?;
        AppImage::delete_by_key(self.0.db(), files.app)
            .await
            .map_err(db_error)?;
        Ok(files)
    }

    /// Does not deploy `app` from the files that were sent any more.
    pub async fn forget_files(&self, app: AppId) -> HostrixResult<()> {
        AppFiles::delete_by_key(self.0.db(), app)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// The digests of the files `app` runs from now, in each environment, and
    /// of those sent last.
    pub async fn files_in_use(&self, app: AppId) -> HostrixResult<Vec<String>> {
        let mut found: Vec<String> = Vec::new();
        found.extend(self.files_of(app).await?.map(|its| its.sha256));
        for environment in self.0.environments().of_app(app).await? {
            let Some(release) = environment.current_release else {
                continue;
            };
            let release = self.0.releases().get(release).await?;
            let build = self.0.builds().get(release.build).await?;
            if let Some(edition) = self.edition(app, &build.commit).await? {
                found.extend(sent_in(&edition.content));
            }
        }
        Ok(found)
    }

    /// Refuses `app` when there is nothing to deploy it from: no repository,
    /// no image, no files, and it was not installed from the catalogue.
    pub async fn deployable(&self, app: &App) -> HostrixResult<()> {
        if app.repository.is_none()
            && self.of_app(app.id).await?.is_none()
            && self.image_of(app.id).await?.is_none()
            && self.files_of(app.id).await?.is_none()
        {
            return Err(HostrixError::invalid(format!(
                "the application {} has no repository to deploy from",
                app.name
            )));
        }
        Ok(())
    }

    /// Keeps the files of an edition of `app`, once.
    pub async fn keep(&self, app: AppId, digest: &str, content: &str) -> HostrixResult<()> {
        if self.edition(app, digest).await?.is_some() {
            return Ok(());
        }
        let mut edition = AppEdition {
            id: 0,
            app,
            digest: digest.to_owned(),
            commit: commit_of(digest).to_owned(),
            content: content.to_owned(),
            created_at: self.0.now(),
        };
        edition.insert(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// The files of the edition `digest` of `app`; its first 40 digits, as
    /// its deployments say them, are enough.
    pub async fn edition(&self, app: AppId, digest: &str) -> HostrixResult<Option<AppEdition>> {
        AppEdition::query()
            .filter(AppEdition::APP.eq(app))
            .filter(AppEdition::COMMIT.eq(commit_of(digest)))
            .first(self.0.db())
            .await
            .map_err(db_error)
    }
}
