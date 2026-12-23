//! The machines of a server that moves to another one: out of it with their
//! disks, then in, when the other one can run them.
//!
//! They are off meanwhile. A disk is made whole, without the image it began
//! from: its snapshots stay behind.

use std::ffi::OsStr;
use std::path::Path;

use hostrix_contracts::prelude::*;

use crate::images::qemu_img;
use crate::qemu::disks::{self, VOLUME, VOLUMES};
use crate::qemu::{DISK, RECORD, Record, SEED, arch, folders, record, word};

/// Where they are in the folder of the server that moves.
const MACHINES: &str = "machines";
/// The file of the name this server has as a host.
const HOST: &str = "host";

/// Seals, or opens, a file into another one, under its name.
pub type Passed<'a> = &'a dyn Fn(&str, &Path, &Path) -> HostrixResult<()>;

/// What came to a new server.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Moved {
    /// The names of the machines that are here now.
    pub here: Vec<String>,
    /// How many disks apart are here now.
    pub volumes: usize,
    /// Those this server cannot run, for they are of another architecture.
    pub left: Vec<String>,
}

/// Makes a disk whole in `there`, sealed under `name`.
async fn whole(from: &Path, there: &Path, name: &str, seal: Passed<'_>) -> HostrixResult<()> {
    std::fs::create_dir_all(there)?;
    let whole = there.join("disk.partial");
    let words = ["convert", "-q", "-f", "qcow2", "-O", "qcow2"].map(OsStr::new);
    let disk = from.join(DISK);
    let files = [disk.as_os_str(), whole.as_os_str()];
    qemu_img(&[&words[..], &files].concat()).await?;
    seal(&format!("{name}/{DISK}"), &whole, &there.join(DISK))?;
    Ok(std::fs::remove_file(&whole)?)
}

/// Puts the machines of `folder` in `to`, and the disks apart, each file
/// through `seal`; the names of the machines, and how many disks.
pub async fn take_out(
    folder: &Path,
    to: &Path,
    seal: Passed<'_>,
) -> HostrixResult<(Vec<String>, usize)> {
    let mut all = Vec::new();
    for (id, from) in folders(folder) {
        let Some(record) = record(&from) else {
            continue;
        };
        // All of them, before the first disk.
        if word(&from).await?.is_some() {
            return Err(HostrixError::Conflict(format!(
                "the machine `{}` runs: systemctl stop hostrix-machines first",
                record.name
            )));
        }
        all.push((id, from, record));
    }
    let volumes: Vec<_> = disks::all(folder)
        .into_iter()
        .filter(|(_, from)| disks::size(from).is_some())
        .collect();
    if all.is_empty() && volumes.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let there = to.join(MACHINES);
    std::fs::create_dir_all(&there)?;
    seal("machines/host", &folder.join(HOST), &there.join(HOST))?;
    let mut names = Vec::new();
    for (id, from, record) in all {
        let name = format!("{MACHINES}/{}/{id}", arch());
        let there = to.join(&name);
        whole(&from, &there, &name, seal).await?;
        for file in [SEED, RECORD] {
            seal(
                &format!("{name}/{file}"),
                &from.join(file),
                &there.join(file),
            )?;
        }
        names.push(record.name);
    }
    for (id, from) in &volumes {
        let name = format!("{MACHINES}/{VOLUMES}/{id}");
        let there = to.join(&name);
        whole(from, &there, &name, seal).await?;
        let file = format!("{name}/{VOLUME}");
        seal(&file, &from.join(VOLUME), &there.join(VOLUME))?;
    }
    Ok((names, volumes.len()))
}

/// Brings in `folder` the machines that are in `from`, each file through
/// `open`. One that is here already stays as it is.
pub fn bring_in(from: &Path, folder: &Path, open: Passed<'_>) -> HostrixResult<Moved> {
    let there = from.join(MACHINES);
    let mut moved = Moved::default();
    if !there.join(HOST).is_file() {
        return Ok(moved);
    }
    std::fs::create_dir_all(folder)?;
    if !folder.join(HOST).exists() {
        // They look for their host by its name.
        open("machines/host", &there.join(HOST), &folder.join(HOST))?;
    }
    // Whatever runs there: they are read everywhere.
    for (id, from) in disks::all(&there) {
        let here = folder.join(VOLUMES).join(id.to_string());
        if here.exists() {
            continue;
        }
        let partial = folder.join(VOLUMES).join(format!("{id}.partial"));
        std::fs::create_dir_all(&partial)?;
        for file in [VOLUME, DISK] {
            let name = format!("{MACHINES}/{VOLUMES}/{id}/{file}");
            open(&name, &from.join(file), &partial.join(file))?;
        }
        std::fs::rename(&partial, &here)?;
        moved.volumes += 1;
    }
    for kind in std::fs::read_dir(&there)? {
        let kind = kind?;
        let of = kind.file_name().to_string_lossy().into_owned();
        for (id, from) in folders(&kind.path()) {
            let here = folder.join(id.to_string());
            if here.exists() {
                continue;
            }
            // Under another name until it is whole.
            let partial = folder.join(format!("{id}.partial"));
            std::fs::create_dir_all(&partial)?;
            let bring = |file: &str| {
                let name = format!("{MACHINES}/{of}/{id}/{file}");
                open(&name, &from.join(file), &partial.join(file))
            };
            bring(RECORD)?;
            let Record { name, .. } = record(&partial)
                .ok_or_else(|| HostrixError::other(format!("the machine {id} does not read")))?;
            if of != arch() {
                std::fs::remove_file(partial.join(RECORD))?;
                std::fs::remove_dir(&partial)?;
                moved.left.push(name);
                continue;
            }
            bring(SEED)?;
            bring(DISK)?;
            std::fs::rename(&partial, &here)?;
            moved.here.push(name);
        }
    }
    moved.here.sort();
    moved.left.sort();
    Ok(moved)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use hostrix_contracts::cloud::{ResourceId, ResourceKind};

    #[test]
    fn a_machine_comes_where_it_can_run_and_nowhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let (from, folder) = (dir.path().join("from"), dir.path().join("machines"));
        let copied = |_: &str, from: &Path, to: &Path| Ok(std::fs::copy(from, to).map(drop)?);
        assert_eq!(bring_in(&from, &folder, &copied).unwrap(), Moved::default());
        let put = |of: &str, name: &str| {
            let id = InstanceId::new().to_string();
            let there = from.join(MACHINES).join(of).join(&id);
            std::fs::create_dir_all(&there).unwrap();
            let record = serde_json::json!({
                "name": name, "image": "/old/image", "port": 42000, "capacity": {
                    "cpu_millis": 1000, "memory_mib": 512, "disk_mib": 4096, "gpus": 0 }
            });
            std::fs::write(there.join(RECORD), record.to_string()).unwrap();
            std::fs::write(there.join(SEED), "seed").unwrap();
            std::fs::write(there.join(DISK), "disk").unwrap();
            id
        };
        let web = put(arch(), "web");
        let other = put("other", "far");
        std::fs::write(from.join(MACHINES).join(HOST), "cloud-1").unwrap();
        let volume = ResourceId::new(ResourceKind::Volume).to_string();
        let there = from.join(MACHINES).join(VOLUMES).join(&volume);
        std::fs::create_dir_all(&there).unwrap();
        std::fs::write(there.join(VOLUME), "{\"size_mib\":1024}").unwrap();
        std::fs::write(there.join(DISK), "data").unwrap();
        let moved = bring_in(&from, &folder, &copied).unwrap();
        let named = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(moved.here, named(&["web"]));
        assert_eq!(moved.left, named(&["far"]));
        let read = |path: &Path| std::fs::read_to_string(path).unwrap();
        assert_eq!(read(&folder.join(HOST)), "cloud-1");
        assert_eq!(read(&folder.join(&web).join(DISK)), "disk");
        assert!(!folder.join(other).exists());
        assert_eq!(moved.volumes, 1);
        let volume = folder.join(VOLUMES).join(volume);
        assert_eq!(read(&volume.join(DISK)), "data");
        assert_eq!(disks::size(&volume), Some(1024));
        assert_eq!(
            std::fs::read_dir(&folder).unwrap().count(),
            3,
            "nothing half made"
        );
        // Again: what is here is not written over.
        std::fs::write(folder.join(&web).join(DISK), "newer").unwrap();
        let again = bring_in(&from, &folder, &copied).unwrap();
        assert_eq!((again.here, again.volumes), (named(&[]), 0));
        assert_eq!(read(&folder.join(&web).join(DISK)), "newer");
    }
}
