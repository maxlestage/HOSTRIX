//! All a volume holds, in one archive.
//!
//! The application writes in it meanwhile, and is not trusted: a file read
//! a moment ago may have become a link to what another one keeps. Each thing
//! is opened from its folder, never by its whole path, without following
//! any link, and it is what was opened that is looked at.

use std::io::{Error, Read as _, Result, Write};
use std::path::Path;

/// How many folders within one another: more is nobody's data, and each
/// one is kept open.
#[cfg(unix)]
const DEEPEST: usize = 200;

/// Adds what is in the folder at `root`.
#[cfg(unix)]
pub(crate) fn folder<W: Write>(archive: &mut tar::Builder<W>, root: &Path) -> Result<()> {
    use rustix::fs::{Mode, OFlags};

    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let here = rustix::fs::open(root, flags, Mode::empty())?;
    within(archive, here, Path::new(""), 0)
}

#[cfg(unix)]
fn within<W: Write>(
    archive: &mut tar::Builder<W>,
    here: rustix::fd::OwnedFd,
    path: &Path,
    depth: usize,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, readlinkat, statat};
    use rustix::io::Errno;

    if depth > DEEPEST {
        return Err(Error::other("too many folders within one another"));
    }
    for entry in rustix::fs::Dir::read_from(&here)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let at = path.join(OsStr::from_bytes(name.to_bytes()));
        let seen = match statat(&here, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(seen) => seen,
            // Removed meanwhile.
            Err(Errno::NOENT) => continue,
            Err(error) => return Err(error.into()),
        };
        let kind = FileType::from_raw_mode(seen.st_mode);
        if kind == FileType::Symlink {
            let to = match readlinkat(&here, name, Vec::new()) {
                Ok(to) => to,
                Err(Errno::NOENT | Errno::INVAL) => continue,
                Err(error) => return Err(error.into()),
            };
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_mtime(u64::try_from(seen.st_mtime).unwrap_or_default());
            archive.append_link(&mut header, &at, OsStr::from_bytes(to.to_bytes()))?;
            continue;
        }
        let folder = kind == FileType::Directory;
        // Neither a socket, a pipe nor a device: nothing to take.
        if !folder && kind != FileType::RegularFile {
            continue;
        }
        let mut flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        if folder {
            flags |= OFlags::DIRECTORY;
        }
        let opened = match openat(&here, name, flags, Mode::empty()) {
            Ok(opened) => opened,
            // Removed meanwhile, or something else by now.
            Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR | Errno::NXIO) => continue,
            Err(error) => return Err(error.into()),
        };
        let file = std::fs::File::from(opened);
        let meta = file.metadata()?;
        let mut header = tar::Header::new_gnu();
        header.set_metadata(&meta);
        if meta.is_dir() {
            archive.append_data(&mut header, &at, std::io::empty())?;
            within(archive, file.into(), &at, depth + 1)?;
        } else if meta.is_file() {
            // As long as it is said to be, even if it is cut meanwhile.
            let whole = file.chain(std::io::repeat(0)).take(meta.len());
            archive.append_data(&mut header, &at, whole)?;
        }
    }
    Ok(())
}

/// Adds what is in the folder at `root`.
#[cfg(not(unix))]
pub(crate) fn folder<W: Write>(_: &mut tar::Builder<W>, _: &Path) -> Result<()> {
    Err(Error::other("volumes are kept on Linux"))
}
