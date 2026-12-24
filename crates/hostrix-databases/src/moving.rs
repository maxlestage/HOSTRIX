//! The databases of a server that moves to another one: out of it with all
//! they can go back to, then in.
//!
//! They are stopped meanwhile, each in one file, packed and sealed as it is
//! read: nothing of it is written in the clear, nor twice on the disk.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use hostrix_contracts::cloud::{DatabaseHost as _, ResourceId};
use hostrix_contracts::prelude::*;

use crate::server::{GRACE_SECS, Server};

/// Where they are in the folder of the server that moves.
const DATABASES: &str = "databases";
/// What the name of each ends with.
const SEALED: &str = "tar.gz.hxb";

/// Seals what is read into a file, under a name.
pub type Seal<'a> = &'a dyn Fn(&str, &mut dyn Read, &Path) -> HostrixResult<()>;
/// Opens a file, sealed under a name, into what is written.
pub type Open<'a> = &'a dyn Fn(&str, &Path, &mut dyn Write) -> HostrixResult<()>;

/// Adds the folder `from`, as `name`. A file that is there under two names
/// is taken once: [`Server::link`] gives it back the other.
fn pack(
    tar: &mut tar::Builder<impl Write>,
    from: &Path,
    name: &Path,
    seen: &mut HashSet<(u64, u64)>,
) -> std::io::Result<()> {
    tar.append_dir(name, from)?;
    let entries = std::fs::read_dir(from)?.collect::<Result<Vec<_>, _>>()?;
    let mut paths: Vec<_> = entries.iter().map(std::fs::DirEntry::path).collect();
    // What it writes before what is kept of it.
    paths.sort_by_key(|path| (path.ends_with("archive"), path.clone()));
    for path in paths {
        let about = path.symlink_metadata()?;
        let name = name.join(path.file_name().unwrap_or_default());
        if about.is_dir() {
            pack(tar, &path, &name, seen)?;
        } else if about.is_symlink()
            || (about.is_file() && (about.nlink() == 1 || seen.insert((about.dev(), about.ino()))))
        {
            tar.append_path_with_name(&path, &name)?;
        }
    }
    Ok(())
}

fn joined<T>(done: std::thread::Result<HostrixResult<T>>) -> HostrixResult<T> {
    done.unwrap_or_else(|_| Err(HostrixError::other("it was not packed")))
}

impl Server {
    /// Puts the databases in `to`, each through `seal`, stopped before;
    /// their names.
    pub async fn take_out(&self, to: &Path, seal: Seal<'_>) -> HostrixResult<Vec<String>> {
        let all = self.names()?;
        for (id, _) in &all {
            self.stop(*id, GRACE_SECS).await?;
        }
        let there = to.join(DATABASES);
        if !all.is_empty() {
            std::fs::create_dir_all(&there)?;
        }
        for (id, _) in &all {
            let folder = self.folder(*id);
            let (mut read, write) = std::io::pipe()?;
            std::thread::scope(|scope| {
                let packing = scope.spawn(move || {
                    let gzip = GzEncoder::new(write, Compression::fast());
                    let mut tar = tar::Builder::new(gzip);
                    tar.follow_symlinks(false);
                    pack(&mut tar, &folder, Path::new("."), &mut HashSet::new())?;
                    tar.into_inner()?.finish()?.flush()?;
                    Ok(())
                });
                // Whole, or not under its name.
                let partial = there.join(format!("{id}.partial"));
                let sealed = seal(&format!("{DATABASES}/{id}"), &mut read, &partial);
                // Packing stops when no one reads.
                drop(read);
                let packed = joined(packing.join());
                sealed.and(packed)?;
                Ok::<_, HostrixError>(std::fs::rename(
                    partial,
                    there.join(format!("{id}.{SEALED}")),
                )?)
            })?;
        }
        Ok(all.into_iter().map(|(_, name)| name).collect())
    }

    /// Brings here the databases that are in `from`, each through `open`;
    /// their names. One that is here already stays as it is.
    pub fn bring_in(&self, from: &Path, open: Open<'_>) -> HostrixResult<Vec<String>> {
        let files = match std::fs::read_dir(from.join(DATABASES)) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut names = Vec::new();
        for file in files {
            let file = file?.path();
            let name = file.file_name().and_then(|name| name.to_str());
            let id = name.and_then(|name| name.strip_suffix(&format!(".{SEALED}")));
            let Some(id) = id.and_then(|id| id.parse::<ResourceId>().ok()) else {
                continue;
            };
            let here = self.folder(id);
            if here.exists() {
                continue;
            }
            let partial = here.with_extension("partial");
            if partial.exists() {
                std::fs::remove_dir_all(&partial)?;
            }
            let (read, mut write) = std::io::pipe()?;
            let into = partial.clone();
            let brought = std::thread::scope(|scope| {
                let unpacking = scope.spawn(move || {
                    let mut gzip = GzDecoder::new(read);
                    let mut tar = tar::Archive::new(&mut gzip);
                    tar.set_preserve_permissions(true);
                    tar.unpack(into)?;
                    // To its end, for who writes to finish.
                    std::io::copy(&mut gzip, &mut std::io::sink())?;
                    Ok(())
                });
                let opened = open(&format!("{DATABASES}/{id}"), &file, &mut write);
                drop(write);
                match (opened, joined(unpacking.join())) {
                    // Either may have stopped the other.
                    (Err(opened), Err(unpacked)) => {
                        Err(HostrixError::other(format!("{opened}; {unpacked}")))
                    }
                    (opened, unpacked) => opened.and(unpacked),
                }
            });
            if let Err(error) = brought {
                let _ = std::fs::remove_dir_all(&partial);
                return Err(error);
            }
            std::fs::rename(&partial, &here)?;
            File::open(here.parent().unwrap_or(&here))?.sync_all()?;
            names.push(self.arrived(id)?);
        }
        names.sort();
        Ok(names)
    }
}
