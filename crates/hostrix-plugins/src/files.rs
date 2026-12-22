//! Files read and written with care: a package comes from outside, and the
//! state decides what runs.

use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::Path;

use hostrix_core::prelude::{HostrixError, HostrixResult};

/// Opens `path`, a regular file and nothing else: a link could lead to a
/// file of HOSTRIX, a pipe would never answer.
pub(crate) fn open(path: &Path) -> HostrixResult<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(HostrixError::invalid("this is not a file"));
    }
    Ok(file)
}

/// What the regular file `path` holds, `max` bytes at most.
pub(crate) fn read(path: &Path, max: u64) -> HostrixResult<Vec<u8>> {
    let mut bytes = Vec::new();
    // One more than allowed: the size said beforehand may change.
    open(path)?.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(HostrixError::invalid(format!("it is over {max} bytes")));
    }
    Ok(bytes)
}

/// Writes `bytes` in `path`, readable by its owner only: whole or not at
/// all, and still there after a power cut.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> HostrixResult<()> {
    let mut beside = path.as_os_str().to_owned();
    beside.push(".new");
    let beside = Path::new(&beside);
    // Left by a write cut short, maybe with other rights.
    match std::fs::remove_file(beside) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(beside)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(beside, path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(beside);
        return Err(error.into());
    }
    if let Some(dir) = path.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Makes the folder `dir`, for its owner only.
pub(crate) fn folder(dir: &Path) -> HostrixResult<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let private = std::fs::Permissions::from_mode(0o700);
        // Made by somebody else, it may not be ours to change.
        if let Err(error) = std::fs::set_permissions(dir, private) {
            tracing::warn!(dir = %dir.display(), %error, "the folder is not closed to the others");
        }
    }
    Ok(())
}
