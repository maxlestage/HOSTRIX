//! What is installed from the catalogue: where it is, from the click to what
//! runs, then through its updates, until it is gone.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::cloud::{Engine, ResourceId};

/// Where something installed is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallationState {
    /// Its databases are being made.
    Preparing,
    /// It is being deployed for the first time.
    Deploying,
    /// Nothing is under way.
    Running,
    /// It never ran.
    Failed,
    /// Its data is copied before another version.
    Saving,
    /// Its next version is being deployed.
    Updating,
    /// Its data is brought back as it was before its last update.
    Restoring,
    /// The version it had is being deployed again.
    GoingBack,
    /// It is going away.
    Removing,
}

impl InstallationState {
    /// Whether HOSTRIX is at work on it.
    pub const fn is_under_way(self) -> bool {
        !matches!(self, InstallationState::Running | InstallationState::Failed)
    }
}

/// A database made for something installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledDatabase {
    /// What keeps the data.
    pub engine: Engine,
    /// The secret its address is in.
    pub secret: String,
    /// The database.
    pub id: ResourceId,
    /// Its name.
    pub name: String,
}

/// What something was before its last update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeforeUpdate {
    /// The edition it had.
    pub digest: String,
    /// Its version.
    pub version: String,
    /// The backup of its volumes, when it has some.
    pub backup: Option<String>,
    /// Its databases go back to this instant.
    pub at: DateTime<Utc>,
    /// Of each database asked to go back, how many times it was, this one
    /// included: it is back once it says as many.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub restores: BTreeMap<ResourceId, u64>,
}
