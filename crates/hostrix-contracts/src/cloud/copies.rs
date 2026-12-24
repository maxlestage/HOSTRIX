//! What is copied elsewhere, and put back from there: the disks, the
//! buckets.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use hostrix_core::error::HostrixResult;

use super::{Resource, ResourceId, ResourceKind};

/// The file of a copy that holds a disk, whole, as its machine reads it.
pub const COPY_DISK: &str = "disk.raw";

/// A file of what is copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyFile {
    /// Its name in the copy.
    pub name: String,
    /// Where it is now.
    pub path: PathBuf,
    /// Whether what is under this name never changes: it is not read again.
    pub fixed: bool,
}

/// What keeps something worth a copy elsewhere.
#[async_trait]
pub trait CopySource: Send + Sync {
    /// The kinds of resources it keeps.
    fn kinds(&self) -> &'static [ResourceKind];

    /// Those there are to copy now.
    async fn to_copy(&self) -> HostrixResult<Vec<Resource>>;

    /// One that is there, whatever its state.
    async fn one(&self, id: ResourceId) -> HostrixResult<Resource>;

    /// The files of one of them, all of the same moment. Those made for the
    /// copy are written in `work`, which goes away after it.
    async fn take(&self, of: &Resource, work: &Path) -> HostrixResult<Vec<CopyFile>>;

    /// Whether it has this file already: it is not fetched.
    fn has(&self, _of: &Resource, _file: &str) -> bool {
        false
    }

    /// Puts back the files of a copy, which are in `from`.
    async fn put_back(&self, of: &Resource, from: &Path) -> HostrixResult<()>;
}
