//! The manifest of a backup (`backup-manifest.json`, inside it): every
//! file it holds, with its size and SHA-256. Checked right after the
//! backup is decrypted, before anything is restored: a file missing,
//! changed or added stops the restore.

use std::io::Read;
use std::path::{Path, PathBuf};

use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Its name, at the root of the backup.
pub const MANIFEST: &str = "backup-manifest.json";

/// One file of a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Its path in the backup, with `/`.
    pub path: String,
    /// Its size, in bytes.
    pub bytes: u64,
    /// Its SHA-256, in hexadecimal.
    pub sha256: String,
}

/// Every file of a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The version of the format.
    pub version: u32,
    /// The files, sorted by path.
    pub files: Vec<Entry>,
}

fn sha256_of(path: &Path) -> HostrixResult<(u64, String)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        bytes += n as u64;
    }
    let hex = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((bytes, hex))
}

/// The files under `dir` (links not followed), as paths relative to it.
fn files_under(dir: &Path) -> HostrixResult<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let relative = path
                    .strip_prefix(dir)
                    .map_err(|e| HostrixError::other(e.to_string()))?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                found.push((relative, path));
            }
        }
    }
    found.sort();
    Ok(found)
}

impl Manifest {
    /// The manifest of the files under `dir` (but a manifest there).
    pub fn of(dir: &Path) -> HostrixResult<Self> {
        let files = files_under(dir)?
            .into_iter()
            .filter(|(relative, _)| relative != MANIFEST)
            .map(|(relative, path)| {
                let (bytes, sha256) = sha256_of(&path)?;
                Ok(Entry {
                    path: relative,
                    bytes,
                    sha256,
                })
            })
            .collect::<HostrixResult<Vec<_>>>()?;
        Ok(Manifest { version: 1, files })
    }

    /// Adds `file`, as `path` in the backup.
    pub fn add(&mut self, path: &str, file: &Path) -> HostrixResult<()> {
        let (bytes, sha256) = sha256_of(file)?;
        self.files.retain(|f| f.path != path);
        self.files.push(Entry {
            path: path.to_owned(),
            bytes,
            sha256,
        });
        self.files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(())
    }

    /// Writes it at the root of `dir`.
    pub fn write(&self, dir: &Path) -> HostrixResult<()> {
        let text =
            serde_json::to_vec_pretty(self).map_err(|e| HostrixError::other(e.to_string()))?;
        std::fs::write(dir.join(MANIFEST), text)?;
        Ok(())
    }

    /// Checks `dir` against the manifest at its root: every file there,
    /// unchanged, and none more. Answers the manifest.
    pub fn verify(dir: &Path) -> HostrixResult<Self> {
        let damaged = |why: String| HostrixError::Conflict(format!("the backup is damaged: {why}"));
        let text = std::fs::read(dir.join(MANIFEST))
            .map_err(|_| damaged(format!("{MANIFEST} is missing")))?;
        let expected: Manifest = serde_json::from_slice(&text)
            .map_err(|e| damaged(format!("{MANIFEST} cannot be read: {e}")))?;
        let found = Manifest::of(dir)?;
        for entry in &expected.files {
            match found.files.iter().find(|f| f.path == entry.path) {
                None => return Err(damaged(format!("{} is missing", entry.path))),
                Some(file) if file != entry => {
                    return Err(damaged(format!("{} was changed", entry.path)));
                }
                Some(_) => {}
            }
        }
        if let Some(extra) = found
            .files
            .iter()
            .find(|f| !expected.files.iter().any(|e| e.path == f.path))
        {
            return Err(damaged(format!("{} was added", extra.path)));
        }
        Ok(expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_is_checked_file_by_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("database/wal")).unwrap();
        std::fs::write(dir.path().join("database/pages"), b"pages").unwrap();
        std::fs::write(dir.path().join("database/wal/0001"), b"log").unwrap();
        std::fs::create_dir_all(dir.path().join("server")).unwrap();
        std::fs::write(dir.path().join("server/hostrix.toml"), b"[api]\n").unwrap();
        let manifest = Manifest::of(dir.path()).unwrap();
        let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            ["database/pages", "database/wal/0001", "server/hostrix.toml"]
        );
        assert_eq!(manifest.files[0].bytes, 5);
        assert_eq!(
            manifest.files[0].sha256,
            "bfa062de040f55a15ce910800757061ec3d2fc31d6b7c72d9fa02b75a9ad1133"
        );
        manifest.write(dir.path()).unwrap();
        assert_eq!(Manifest::verify(dir.path()).unwrap(), manifest);

        // Changed, removed, added: refused, saying which.
        std::fs::write(dir.path().join("database/pages"), b"PAGES").unwrap();
        let error = Manifest::verify(dir.path()).unwrap_err().to_string();
        assert!(error.contains("database/pages was changed"), "{error}");
        std::fs::write(dir.path().join("database/pages"), b"pages").unwrap();
        std::fs::remove_file(dir.path().join("database/wal/0001")).unwrap();
        let error = Manifest::verify(dir.path()).unwrap_err().to_string();
        assert!(error.contains("database/wal/0001 is missing"), "{error}");
        std::fs::write(dir.path().join("database/wal/0001"), b"log").unwrap();
        std::fs::write(dir.path().join("intruder"), b"x").unwrap();
        let error = Manifest::verify(dir.path()).unwrap_err().to_string();
        assert!(error.contains("intruder was added"), "{error}");
        std::fs::remove_file(dir.path().join("intruder")).unwrap();
        assert!(Manifest::verify(dir.path()).is_ok());
        std::fs::remove_file(dir.path().join(MANIFEST)).unwrap();
        assert!(
            Manifest::verify(dir.path())
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
    }
}
