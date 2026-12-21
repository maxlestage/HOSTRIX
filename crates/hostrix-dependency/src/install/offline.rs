//! Without the network: what is installed is used only when it is still what
//! was installed, and a refusal says exactly why.
//!
//! - Each installation keeps the list of its files with their SHA-256
//!   (`.files`), written when it is unpacked, after its archive was checked.
//! - When the source cannot be reached, a version already here that fits is
//!   used only if its files still match that list: one changed, missing or
//!   added (or no list at all) and it is not used.
//! - Otherwise the refusal says what was asked and by whom, what cannot be
//!   reached and why, what is installed here and why it does not do, and
//!   what to do.

use std::collections::BTreeMap;
use std::path::Path;

use hostrix_core::error::{HostrixError, HostrixResult};

use super::{COMPLETE, Installer, SIGNED};
use crate::RuntimeRequest;
use crate::install::lifecycle::HELD;

/// The list of the files of an installation, beside them.
pub const FILES: &str = ".files";

/// The markers of HOSTRIX in an installation: not its files.
const MARKERS: &[&str] = &[COMPLETE, SIGNED, HELD, FILES];

/// The files under `dir` (relative path → SHA-256; a link → `link:` and its
/// target), the markers of HOSTRIX left out.
pub fn files_of(dir: &Path) -> HostrixResult<BTreeMap<String, String>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> HostrixResult<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .map_err(|e| HostrixError::other(e.to_string()))?
                .to_string_lossy()
                .into_owned();
            if MARKERS.contains(&relative.as_str()) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                let target = std::fs::read_link(&path)?;
                out.insert(relative, format!("link:{}", target.display()));
            } else if kind.is_dir() {
                walk(root, &path, out)?;
            } else {
                out.insert(relative, super::sha256_of(&path)?);
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// Writes the list of the files of `dir` beside them.
pub fn write_files(dir: &Path) -> HostrixResult<()> {
    let list = files_of(dir)?;
    let text = serde_json::to_string(&list).map_err(|e| HostrixError::other(e.to_string()))?;
    std::fs::write(dir.join(FILES), text)?;
    Ok(())
}

/// Whether the files of `dir` are still those listed when it was installed:
/// `Ok`, or what differs, in words.
pub fn check_files(dir: &Path) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(dir.join(FILES)) else {
        return Err("it was installed without the list of its files: it cannot be checked".into());
    };
    let kept: BTreeMap<String, String> = serde_json::from_str(&text)
        .map_err(|_| "the list of its files cannot be read".to_owned())?;
    let now = files_of(dir).map_err(|e| format!("its files cannot be read ({e})"))?;
    let mut differences = Vec::new();
    for (path, sum) in &kept {
        match now.get(path) {
            None => differences.push(format!("{path} is missing")),
            Some(found) if found != sum => differences.push(format!("{path} changed")),
            Some(_) => {}
        }
    }
    differences.extend(
        now.keys()
            .filter(|path| !kept.contains_key(*path))
            .map(|path| format!("{path} was added")),
    );
    if differences.is_empty() {
        return Ok(());
    }
    let more = differences.len().saturating_sub(3);
    differences.truncate(3);
    let mut said = differences.join(", ");
    if more > 0 {
        said.push_str(&format!(" and {more} more"));
    }
    Err(format!("it is no longer what was installed ({said})"))
}

impl Installer {
    /// The installed version that fits `request` and whose files are still
    /// those installed, to use when `error` keeps the source out of reach;
    /// otherwise the refusal, saying exactly why.
    pub(crate) fn offline(
        &self,
        request: &RuntimeRequest,
        error: &HostrixError,
    ) -> HostrixResult<super::Installed> {
        let runtime = request.runtime;
        let mut why_not = Vec::new();
        for version in self.every_installed(runtime) {
            let fits = request.resolve(std::slice::from_ref(&version)).is_some();
            let reason = if !fits {
                format!("{version}: does not fit {}", request.requirement)
            } else if self.is_held(runtime, &version) {
                format!("{version}: held back")
            } else {
                match check_files(&self.home(runtime, &version)) {
                    Ok(()) => {
                        if let Some(found) = self.ready(runtime, &version) {
                            tracing::warn!(%runtime, %error, %version, "the source cannot be reached: using the installed version, its files checked");
                            return Ok(found);
                        }
                        format!("{version}: not complete")
                    }
                    Err(reason) => format!("{version}: {reason}"),
                }
            };
            why_not.push(reason);
        }
        let installed = if why_not.is_empty() {
            "nothing is installed here".to_owned()
        } else {
            format!("installed here: {}", why_not.join("; "))
        };
        Err(HostrixError::Unavailable(format!(
            "{runtime} {} ({} asks it) cannot be installed: its source cannot be reached ({error}); \
             {installed}. Ask for a version installed here, or try again once the network is back.",
            request.requirement, request.source
        )))
    }
}

/// Whether `error` means the source cannot be reached (rather than a refusal
/// of what it answered).
pub(crate) fn unreachable(error: &HostrixError) -> bool {
    matches!(error, HostrixError::Unavailable(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_checked_against_its_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin/node"), "node").unwrap();
        std::fs::write(dir.path().join(COMPLETE), "sum").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("node", dir.path().join("bin/nodejs")).unwrap();
        write_files(dir.path()).unwrap();
        assert_eq!(check_files(dir.path()), Ok(()));
        // The markers of HOSTRIX are not its files.
        std::fs::write(dir.path().join(HELD), "").unwrap();
        assert_eq!(check_files(dir.path()), Ok(()));

        std::fs::write(dir.path().join("bin/node"), "evil").unwrap();
        std::fs::write(dir.path().join("bin/extra"), "x").unwrap();
        let said = check_files(dir.path()).unwrap_err();
        assert!(said.contains("bin/node changed"), "{said}");
        assert!(said.contains("bin/extra was added"), "{said}");
        std::fs::remove_file(dir.path().join(FILES)).unwrap();
        assert!(
            check_files(dir.path())
                .unwrap_err()
                .contains("cannot be checked")
        );
    }
}
