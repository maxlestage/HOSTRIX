//! What the applications deleted had in their volumes: set aside for a
//! while, in `<root>/.deleted/<id>`, so that a deletion one regrets loses
//! nothing. A rename: an instance still stopping goes on with the folder it
//! mounted.

use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use chrono::{DateTime, Utc};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use hostrix_core::id::AppId;
use serde::{Deserialize, Serialize};

use crate::{Storage, VolumeUsage, measure};

const FOLDER: &str = ".deleted";
const ABOUT: &str = "about.json";
const VOLUMES: &str = "volumes";

/// What is written beside them.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct About {
    app: AppId,
    name: String,
    at: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
}

/// The volumes of an application deleted, set aside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Deleted {
    /// What they are asked for by.
    pub id: String,
    /// The application they were of.
    pub app: AppId,
    /// Its name; its identifier when nothing knew it any more.
    pub name: String,
    /// Since when they are aside.
    pub deleted_at: DateTime<Utc>,
    /// When they go; never when `None`.
    pub until: Option<DateTime<Utc>>,
    /// The volumes, with what they hold.
    pub volumes: Vec<VolumeUsage>,
}

/// Its volumes, in `folder`.
fn names_in(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten();
    let folders = entries.filter_map(Result::ok).filter(|e| e.path().is_dir());
    let mut names: Vec<String> = folders
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

impl Storage {
    fn aside_all(&self) -> PathBuf {
        self.root.join(FOLDER)
    }

    /// The folder of the one asked for by `id`.
    fn aside_one(&self, id: &str) -> HostrixResult<PathBuf> {
        let folder = self.aside_all().join(id);
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        if id.is_empty() || !id.chars().all(plain) || !folder.join(VOLUMES).is_dir() {
            return Err(HostrixError::not_found("volumes set aside", id));
        }
        Ok(folder)
    }

    /// A new folder for volumes of `app`, with what is written beside them.
    fn new_aside(&self, about: &About) -> HostrixResult<PathBuf> {
        let at = about.at.timestamp_millis();
        let folder = self.aside_all().join(format!("{}-{at}", about.app));
        std::fs::create_dir_all(&folder)?;
        write_about(&folder, about)?;
        Ok(folder.join(VOLUMES))
    }

    /// Sets the volumes of `app`, called `name`, aside: it is deleted. They
    /// go at `until`, never when it is `None`. Whether it had any.
    pub fn set_aside(
        &self,
        app: AppId,
        name: &str,
        now: DateTime<Utc>,
        until: Option<DateTime<Utc>>,
    ) -> HostrixResult<bool> {
        let folder = self.root.join(app.to_string());
        self.levels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&app);
        let had = !names_in(&folder).is_empty();
        if had {
            let about = About {
                app,
                name: name.to_owned(),
                at: now,
                until,
            };
            std::fs::rename(&folder, self.new_aside(&about)?)?;
            tracing::info!(%app, name, "the volumes of a deleted application are set aside");
        } else if folder.exists() {
            std::fs::remove_dir_all(&folder)?;
        }
        Ok(had)
    }

    /// Those of `app` set aside stay until somebody deletes them.
    pub fn keep_aside(&self, app: AppId) -> HostrixResult<()> {
        for (folder, mut about) in self.asides() {
            if about.app == app && about.until.is_some() {
                about.until = None;
                write_about(&folder, &about)?;
            }
        }
        Ok(())
    }

    fn asides(&self) -> Vec<(PathBuf, About)> {
        let entries = std::fs::read_dir(self.aside_all()).into_iter().flatten();
        let read = entries.filter_map(|entry| {
            let folder = entry.ok()?.path();
            let about = std::fs::read(folder.join(ABOUT)).ok()?;
            Some((folder, serde_json::from_slice(&about).ok()?))
        });
        read.collect()
    }

    /// What is aside, the last deleted first.
    pub fn deleted(&self) -> HostrixResult<Vec<Deleted>> {
        let mut all = Vec::new();
        for (folder, about) in self.asides() {
            let mut volumes = Vec::new();
            for name in names_in(&folder.join(VOLUMES)) {
                let (bytes, files) = measure(&folder.join(VOLUMES).join(&name))?;
                volumes.push(VolumeUsage { name, bytes, files });
            }
            if volumes.is_empty() {
                continue;
            }
            all.push(Deleted {
                id: folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
                app: about.app,
                name: about.name,
                deleted_at: about.at,
                until: about.until,
                volumes,
            });
        }
        all.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then(a.id.cmp(&b.id)));
        Ok(all)
    }

    /// Gives the volumes set aside as `id` to the application `to`, called
    /// `name`; which ones. What it had under the same names is set aside in
    /// their place, until `until`.
    pub fn give(
        &self,
        id: &str,
        (to, name): (AppId, &str),
        now: DateTime<Utc>,
        until: Option<DateTime<Utc>>,
    ) -> HostrixResult<Vec<String>> {
        let folder = self.aside_one(id)?;
        let names = names_in(&folder.join(VOLUMES));
        let own = self.root.join(to.to_string());
        std::fs::create_dir_all(&own)?;
        let mut aside = None;
        for volume in &names {
            let place = own.join(volume);
            if place.exists() {
                let aside = match &aside {
                    Some(aside) => aside,
                    None => {
                        let about = About {
                            app: to,
                            name: name.to_owned(),
                            at: now,
                            until,
                        };
                        let made = self.new_aside(&about)?;
                        std::fs::create_dir_all(&made)?;
                        aside.insert(made)
                    }
                };
                std::fs::rename(&place, aside.join(volume))?;
            }
            std::fs::rename(folder.join(VOLUMES).join(volume), place)?;
        }
        std::fs::remove_dir_all(&folder)?;
        tracing::info!(id, %to, name, "volumes set aside are given to an application");
        Ok(names)
    }

    /// Deletes the volumes set aside as `id`, for good.
    pub fn delete_aside(&self, id: &str) -> HostrixResult<()> {
        std::fs::remove_dir_all(self.aside_one(id)?)?;
        tracing::info!(id, "volumes set aside deleted");
        Ok(())
    }

    /// Deletes those of `app`.
    pub(crate) fn delete_asides_of(&self, app: AppId) -> HostrixResult<()> {
        for (folder, about) in self.asides() {
            if about.app == app {
                std::fs::remove_dir_all(folder)?;
            }
        }
        Ok(())
    }

    /// Deletes those whose time has come; how many.
    pub fn delete_due(&self, now: DateTime<Utc>) -> HostrixResult<usize> {
        let mut gone = 0;
        for (folder, about) in self.asides() {
            if about.until.is_some_and(|until| until <= now) {
                std::fs::remove_dir_all(&folder)?;
                tracing::info!(app = %about.app, name = about.name, "volumes set aside deleted: their time has come");
                gone += 1;
            }
        }
        Ok(gone)
    }

    /// The applications that have a folder here.
    pub fn apps(&self) -> Vec<AppId> {
        let entries = std::fs::read_dir(&self.root).into_iter().flatten();
        let named = entries.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok());
        named.collect()
    }
}

/// Written whole or not at all.
fn write_about(folder: &Path, about: &About) -> HostrixResult<()> {
    let text = serde_json::to_vec_pretty(about).map_err(|e| HostrixError::other(e.to_string()))?;
    let new = folder.join(".about.new");
    std::fs::write(&new, text)?;
    std::fs::rename(new, folder.join(ABOUT))?;
    Ok(())
}
