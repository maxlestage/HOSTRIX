//! An application that is an image already built, without a repository.
//!
//! The image chosen (`ghost:5`) is what its registry says it is when it is
//! deployed: its digest, kept with the port and the folders chosen, stands for
//! a commit. Going back starts the very image that ran then.

use std::collections::BTreeMap;
use std::path::Path;

use hostrix_container::Declared;
use hostrix_contracts::prelude::*;
use hostrix_database::models::AppImage;
use hostrix_database::stores::installations::commit_of;
use hostrix_templates::service::Edition;
use serde::{Deserialize, Serialize};

use crate::Deployer;

/// The file that says it, of an edition.
const FILE: &str = "image.json";

/// What is deployed of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pinned {
    /// The image, with its digest.
    image: String,
    port: Option<i64>,
    folders: Vec<String>,
}

/// The volume that keeps `folder`: `/var/lib/ghost` is `var-lib-ghost`, for
/// good, since its data are found by it.
fn volume_of(folder: &str) -> String {
    let plain = |c: char| match c.is_ascii_alphanumeric() {
        true => c.to_ascii_lowercase(),
        false => '-',
    };
    let name: String = folder.trim_matches('/').chars().map(plain).collect();
    let name = name.trim_matches('-');
    match name.is_empty() || name.len() > 40 {
        true => {
            use sha2::{Digest as _, Sha256};
            let digest = Sha256::digest(folder.as_bytes());
            let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
            format!("folder-{hex}")
        }
        false => name.to_owned(),
    }
}

/// `image`, without the digest it may have.
fn without_digest(image: &str) -> &str {
    image.split_once('@').map_or(image, |(name, _)| name)
}

impl Pinned {
    /// Writes in `dir` what is deployed: a Dockerfile and a `hostrix.toml`.
    fn write(&self, says: &Declared, dir: &Path) -> HostrixResult<()> {
        let mut dockerfile = format!("FROM {}\n", self.image);
        if self.port.is_none() && !says.ports.is_empty() {
            let ports: Vec<String> = says.ports.iter().map(u16::to_string).collect();
            dockerfile.push_str(&format!("EXPOSE {}\n", ports.join(" ")));
        }
        let mut volumes = serde_json::Map::new();
        let mut folders: Vec<&str> = Vec::new();
        for folder in self.folders.iter().chain(&says.volumes) {
            let folder = folder.trim_end_matches('/');
            if folder.starts_with('/') && !folders.contains(&folder) {
                folders.push(folder);
                volumes.insert(volume_of(folder), folder.into());
            }
        }
        let mut manifest = hostrix_manifest::Manifest::default();
        manifest.app.mode = Some(ExecutionMode::Container);
        manifest.run.port = self.port.and_then(|port| u16::try_from(port).ok());
        manifest.run.volumes = volumes
            .into_iter()
            .filter_map(|(name, path)| Some((name, path.as_str()?.to_owned())))
            .collect();
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("Dockerfile"), dockerfile)?;
        std::fs::write(dir.join("hostrix.toml"), manifest.to_toml()?)?;
        Ok(())
    }
}

impl Deployer {
    /// The account that reads `image`, that `given` lets it be read with.
    fn account(&self, image: &str, given: bool) -> Option<hostrix_container::registries::Login> {
        self.registries.as_ref().filter(|_| given)?.of(image)
    }

    /// What `its` is now, kept: what stands for its commit.
    pub(crate) async fn newest_image(&self, its: &AppImage) -> HostrixResult<String> {
        let none = || HostrixError::Unavailable("no container engine on this server".into());
        let engine = self.engine.as_ref().ok_or_else(none)?;
        let login = self.account(&its.image, its.given);
        let seen = engine.look(&its.image, login.as_ref()).await;
        let digest = seen.map_err(|error| {
            HostrixError::Unavailable(format!(
                "{error}. If it is private, who administers this HOSTRIX gives an account of \
                 its registry, then chooses the image"
            ))
        })?;
        let pinned = Pinned {
            image: format!("{}@{digest}", without_digest(&its.image)),
            port: its.port,
            folders: serde_json::from_str(&its.folders).unwrap_or_default(),
        };
        let text = serde_json::to_string(&pinned)
            .map_err(|e| HostrixError::other(format!("writing the image: {e}")))?;
        let files = BTreeMap::from([(FILE.to_owned(), text)]);
        let edition = Edition::try_from(files)?;
        let (digest, content) = (edition.digest(), edition.text());
        let installations = self.stores.installations();
        installations.keep(its.app, &digest, &content).await?;
        Ok(commit_of(&digest).to_owned())
    }

    /// Looks at what the images followed by an application are now, and tells
    /// of the new ones as a push does; how many. One that was deployed is not
    /// told of again, whatever runs since: going back stays.
    pub async fn look_at_images(&self) -> HostrixResult<usize> {
        let mut told = 0;
        for app in self.stores.apps().list().await? {
            if app.repository.is_some() || !app.auto_deploy {
                continue;
            }
            let Some(its) = self.stores.installations().image_of(app.id).await? else {
                continue;
            };
            let recent = self.stores.deployments().recent(app.id, 50).await?;
            // Never deployed: who made it says when it begins.
            if recent.is_empty() {
                continue;
            }
            let commit = match self.newest_image(&its).await {
                Ok(commit) => commit,
                Err(error) => {
                    tracing::debug!(app = %app.name, %error, "not looked at: the next time will");
                    continue;
                }
            };
            if recent.iter().any(|one| one.commit == commit) {
                continue;
            }
            tracing::info!(app = %app.name, image = %its.image, commit, "a new image, seen by looking");
            let kind = EventKind::GitPushed {
                repository: its.image,
                branch: None,
                tag: None,
                commit,
                pusher: String::new(),
                message: None,
                deploy: true,
            };
            let event = Event::new(self.clock.as_ref(), Some(app.id), kind);
            self.events.publish(event);
            told += 1;
        }
        Ok(told)
    }

    /// Writes in `dir` what is deployed of the edition `files`, when it is that
    /// of an image: fetched first, and asked what it says of itself.
    pub(crate) async fn written_image(
        &self,
        app: AppId,
        files: &Edition,
        dir: &Path,
    ) -> HostrixResult<bool> {
        let Some(text) = files.files().get(FILE) else {
            return Ok(false);
        };
        let pinned: Pinned = serde_json::from_str(text)
            .map_err(|e| HostrixError::other(format!("reading the image: {e}")))?;
        let none = || HostrixError::Unavailable("no container engine on this server".into());
        let engine = self.engine.as_ref().ok_or_else(none)?;
        if !engine.has_image(&pinned.image).await? {
            let its = self.stores.installations().image_of(app).await?;
            let login = self.account(&pinned.image, its.is_some_and(|its| its.given));
            engine.pull_as(&pinned.image, login.as_ref()).await?;
        }
        let says = engine.declared(&pinned.image).await?;
        let dir = dir.to_owned();
        tokio::task::spawn_blocking(move || pinned.write(&says, &dir))
            .await
            .map_err(|e| HostrixError::other(e.to_string()))??;
        Ok(true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_always_has_the_same_volume() {
        assert_eq!(volume_of("/var/lib/ghost/content"), "var-lib-ghost-content");
        assert_eq!(volume_of("/data"), "data");
        assert_eq!(volume_of("/Été"), volume_of("/Été"));
        let long = volume_of(&format!("/{}", "a".repeat(60)));
        assert!(long.starts_with("folder-") && long.len() == 19, "{long}");
    }

    #[test]
    fn what_an_image_says_is_taken_unless_it_was_chosen() {
        let says = Declared {
            ports: vec![2368, 9000],
            volumes: vec!["/data/".into(), "/var/lib/ghost".into()],
        };
        let mut pinned = Pinned {
            image: "ghost:5@sha256:ab".into(),
            port: None,
            folders: vec!["/data".into()],
        };
        let dir = tempfile::tempdir().unwrap();
        pinned.write(&says, dir.path()).unwrap();
        let read = |file: &str| std::fs::read_to_string(dir.path().join(file)).unwrap();
        assert_eq!(
            read("Dockerfile"),
            "FROM ghost:5@sha256:ab\nEXPOSE 2368 9000\n"
        );
        let manifest = hostrix_manifest::Manifest::read(dir.path())
            .unwrap()
            .unwrap();
        let kept: Vec<_> = manifest.run.volumes.into_iter().collect();
        let two = [("data", "/data"), ("var-lib-ghost", "/var/lib/ghost")];
        assert_eq!(kept, two.map(|(a, b)| (a.to_owned(), b.to_owned())));
        assert_eq!(manifest.run.port, None);

        pinned.port = Some(8080);
        pinned.write(&says, dir.path()).unwrap();
        assert_eq!(read("Dockerfile"), "FROM ghost:5@sha256:ab\n");
        let manifest = hostrix_manifest::Manifest::read(dir.path())
            .unwrap()
            .unwrap();
        assert_eq!(manifest.run.port, Some(8080));
    }
}
