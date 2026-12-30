//! Folders written by someone else: a repository, what a build left. HOSTRIX
//! reads and writes them with its own rights, so a link in them must not
//! lead it out: to its keys, to another application.

use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf};

fn out(base: &Path, relative: &Path) -> Error {
    Error::new(
        ErrorKind::InvalidInput,
        format!(
            "{} leads out of {} (a link?)",
            relative.display(),
            base.file_name().unwrap_or_default().display()
        ),
    )
}

fn plain(relative: &Path) -> bool {
    relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Where `relative` really is, its links followed: under `base`, or it is an
/// error. `None`: there is nothing there.
pub fn inside(base: &Path, relative: impl AsRef<Path>) -> Result<Option<PathBuf>> {
    let relative = relative.as_ref();
    if !plain(relative) {
        return Err(out(base, relative));
    }
    let base = base.canonicalize()?;
    match base.join(relative).canonicalize() {
        Ok(found) if found.starts_with(&base) => Ok(Some(found)),
        Ok(_) => Err(out(&base, relative)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Where to write `relative` under `base`: the folders above it are made when
/// they are missing, and lead nowhere else. A link at that very place is
/// taken away, never followed.
pub fn place(base: &Path, relative: impl AsRef<Path>) -> Result<PathBuf> {
    let relative = relative.as_ref();
    let Some(name) = relative.file_name().filter(|_| plain(relative)) else {
        return Err(out(base, relative));
    };
    let base = base.canonicalize()?;
    let mut folder = base.clone();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        folder.push(part);
        match std::fs::create_dir(&folder) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        // Refused at the first one that leaves: nothing is made beyond it.
        folder = folder.canonicalize()?;
        if !folder.starts_with(&base) {
            return Err(out(&base, relative));
        }
    }
    let place = folder.join(name);
    if std::fs::symlink_metadata(&place).is_ok_and(|meta| meta.is_symlink()) {
        std::fs::remove_file(&place)?;
    }
    Ok(place)
}

/// What is never of a project: of the computer it is written on, or made again
/// by its build.
const OF_THE_COMPUTER: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".DS_Store",
    "__MACOSX",
    "__pycache__",
    ".venv",
    "node_modules",
    "Thumbs.db",
    "desktop.ini",
];

/// Whether a file or a folder of this name is left out of a project that is
/// sent: what is of the computer it comes from, and the files of secrets that a
/// repository would not have (`.env`, `.env.local`).
pub fn left_out(name: &str) -> bool {
    let secret = name == ".env" || (name.starts_with(".env.") && name.ends_with("local"));
    secret || OF_THE_COMPUTER.contains(&name)
}

/// Copies the folder `from` into `to` (made): its folders, its files, and its
/// links as links. What is none of them (a pipe, a socket) is left out:
/// reading one could wait for ever.
pub fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &target)?;
        } else {
            copy_one(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copies a file, or a link as a link, to `to`; leaves the rest out, as
/// [`copy`].
pub fn copy_one(from: &Path, to: &Path) -> Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else if kind.is_file() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Takes the folder `dir` away with all it holds, even what whoever wrote it
/// closed (the modules of Go are read-only). Nothing there is no failure.
pub fn remove(dir: &Path) -> Result<()> {
    let gone = |result: Result<()>| match result {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    };
    let first = gone(std::fs::remove_dir_all(dir));
    if first.is_ok() {
        return first;
    }
    open(dir);
    gone(std::fs::remove_dir_all(dir))
}

/// Opens `dir` and the folders under it to who owns them.
fn open(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // Of the entry itself: a link is not followed.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            open(&entry.path());
        }
    }
}

/// How many bytes the files of `dir` hold, links not followed; what cannot be
/// read counts for nothing.
pub fn size(dir: &Path) -> u64 {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => size(&entry.path()),
            Ok(meta) if meta.is_file() => meta.len(),
            _ => 0,
        })
        .sum()
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::os::unix::fs::symlink;

    /// A folder for a test, taken away at its end.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let folder =
                std::env::temp_dir().join(format!("hostrix-tree-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(folder.join("project/real")).unwrap();
            std::fs::create_dir_all(folder.join("secrets")).unwrap();
            std::fs::write(folder.join("secrets/key"), "k").unwrap();
            std::fs::write(folder.join("project/real/file"), "f").unwrap();
            Folder(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_link_does_not_lead_out() {
        let folder = Folder::new();
        let project = folder.0.join("project");
        symlink(folder.0.join("secrets"), project.join("out")).unwrap();
        symlink("../secrets", project.join("up")).unwrap();
        symlink("real", project.join("near")).unwrap();
        for bad in [
            "out",
            "out/key",
            "up/key",
            "../secrets",
            "/etc",
            "real/../../secrets",
        ] {
            assert!(inside(&project, bad).is_err(), "{bad}");
        }
        let real = project.canonicalize().unwrap().join("real");
        assert_eq!(inside(&project, "near").unwrap(), Some(real.clone()));
        assert_eq!(inside(&project, "./real").unwrap(), Some(real));
        assert_eq!(inside(&project, "none/at/all").unwrap(), None);
        assert_eq!(inside(&project, "real/file/more").unwrap(), None);

        for bad in ["out/new", "up/new/deeper", "../new", "", "."] {
            assert!(place(&project, bad).is_err(), "{bad}");
        }
        assert!(!folder.0.join("secrets/new").exists());
        let made = place(&project, "a/b/c").unwrap();
        assert!(made.parent().unwrap().is_dir() && !made.exists());
        // At the very place, the link goes and not what it leads to.
        let made = place(&project, "out").unwrap();
        assert!(std::fs::symlink_metadata(made).is_err());
        assert!(folder.0.join("secrets/key").exists());
    }

    #[test]
    fn a_pipe_is_not_waited_for() {
        let folder = Folder::new();
        let project = folder.0.join("project");
        let pipe = project.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        symlink("/nowhere", project.join("link")).unwrap();
        let copied = folder.0.join("copied");
        copy(&project, &copied).unwrap();
        assert_eq!(std::fs::read(copied.join("real/file")).unwrap(), b"f");
        assert_eq!(
            std::fs::read_link(copied.join("link")).unwrap(),
            Path::new("/nowhere")
        );
        assert!(!copied.join("pipe").exists());
    }
}
