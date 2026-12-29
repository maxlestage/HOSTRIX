//! What the application keeps on this machine, for the person alone: the
//! address of the server, the session, the preferences.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// One file of names and values, that nobody else reads.
#[derive(Debug)]
pub struct Kept {
    file: PathBuf,
    values: Mutex<BTreeMap<String, String>>,
}

impl Kept {
    /// What is kept in `folder`, made when it is not there. A file that does
    /// not read is as nothing: one signs in again.
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("kept.json");
        let values = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Kept {
            file,
            values: Mutex::new(values),
        }
    }

    fn values(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is kept as `name`.
    pub fn get(&self, name: &str) -> Option<String> {
        self.values().get(name).cloned()
    }

    /// Keeps `value` as `name` (`None`: forgets it). When the disk refuses,
    /// it is kept until the application closes.
    pub fn set(&self, name: &str, value: Option<&str>) {
        let mut values = self.values();
        let before = match value {
            Some(value) => values.insert(name.to_owned(), value.to_owned()),
            None => values.remove(name),
        };
        if before.as_deref() != value {
            let _ = self.write(&values);
        }
    }

    /// Forgets all but `names`.
    pub fn forget_but(&self, names: &[&str]) {
        let mut values = self.values();
        values.retain(|name, _| names.contains(&name.as_str()));
        let _ = self.write(&values);
    }

    /// Written beside, then put in place: a power cut leaves one or the other.
    fn write(&self, values: &BTreeMap<String, String>) -> std::io::Result<()> {
        let folder = self.file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let beside = self.file.with_extension("new");
        let _ = std::fs::remove_file(&beside);
        let mut file = private(&beside)?;
        file.write_all(serde_json::to_string(values)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&beside, &self.file)
    }
}

/// A new file at `path` that this person alone reads.
pub(crate) fn private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut new = std::fs::OpenOptions::new();
    new.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
    new.open(path)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn what_is_kept_is_there_the_next_time_for_one_person() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("hostrix");
        let kept = Kept::open(&folder);
        kept.set("server", Some("https://a.example"));
        kept.set("session", Some("hxs_1"));
        kept.set("lang", Some("fr"));
        kept.set("lang", None);
        let again = Kept::open(&folder);
        assert_eq!(again.get("session").as_deref(), Some("hxs_1"));
        assert_eq!(again.get("lang"), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(folder.join("kept.json")).unwrap();
            assert_eq!(mode.permissions().mode() & 0o777, 0o600);
        }
        again.forget_but(&["server"]);
        let last = Kept::open(&folder);
        assert_eq!(last.get("server").as_deref(), Some("https://a.example"));
        assert_eq!(last.get("session"), None);
        std::fs::write(folder.join("kept.json"), "{").unwrap();
        assert_eq!(Kept::open(&folder).get("server"), None);
    }
}
