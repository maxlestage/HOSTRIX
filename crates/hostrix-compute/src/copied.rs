//! The disks read out for a copy, and put back from one.
//!
//! What is read is a snapshot: the QEMU that writes in the disk meanwhile
//! never touches what one refers to.

use std::ffi::OsStr;

use hostrix_contracts::cloud::{COPY_DISK, ResourceKind};

use super::disks::{VOLUME, VOLUMES};
use super::*;

/// The processor a machine is for.
const ARCH: &str = "arch";
/// What is left free on the server, whatever is written.
const LEFT: u64 = 1 << 30;

/// Whether `bytes` fit in the folder, and leave some room.
async fn fits(folder: &Path, bytes: u64) -> HostrixResult<()> {
    if room(folder).await? < bytes.saturating_add(LEFT) {
        return Err(HostrixError::StorageFull(format!(
            "the server has no room for what this disk holds ({} MiB)",
            bytes >> 20
        )));
    }
    Ok(())
}

/// The bytes a disk holds, at this snapshot.
async fn holds(disk: &Path, snapshot: &OsStr) -> HostrixResult<u64> {
    #[derive(Deserialize)]
    struct Measure {
        required: u64,
    }
    let words = [
        "measure",
        "--output=json",
        "-U",
        "-f",
        "qcow2",
        "-O",
        "qcow2",
        "-l",
    ];
    let words = words.map(OsStr::new);
    let said = qemu_img(&[&words[..], &[snapshot, disk.as_os_str()]].concat()).await?;
    serde_json::from_slice::<Measure>(&said)
        .map(|measure| measure.required)
        .map_err(|e| HostrixError::other(format!("what a disk holds: {e}")))
}

impl QemuHost {
    pub(super) async fn read_out(
        &self,
        id: ResourceId,
        name: &str,
        to: &Path,
    ) -> HostrixResult<()> {
        let of = self.of(id).await?;
        let (disk, whole) = (of.folder.join(DISK), to.join(COPY_DISK));
        let snapshot = format!("snapshot.name={name}");
        let snapshot = OsStr::new(&snapshot);
        fits(to, holds(&disk, snapshot).await?).await?;
        let words = ["convert", "-q", "-U", "-f", "qcow2", "-O", "raw", "-l"].map(OsStr::new);
        let files = [snapshot, disk.as_os_str(), whole.as_os_str()];
        qemu_img(&[&words[..], &files].concat()).await?;
        if id.kind() == ResourceKind::Volume {
            std::fs::copy(of.folder.join(VOLUME), to.join(VOLUME))?;
            return Ok(());
        }
        for file in [RECORD, SEED] {
            std::fs::copy(of.folder.join(file), to.join(file))?;
        }
        Ok(std::fs::write(to.join(ARCH), arch())?)
    }

    pub(super) async fn write_in(&self, id: ResourceId, from: &Path) -> HostrixResult<()> {
        // It is given to no machine meanwhile.
        let _one = self.plugging.lock().await;
        let came = from.join(COPY_DISK);
        let all = &self.settings.folder;
        let folder = match id.kind() {
            ResourceKind::Volume => all.join(VOLUMES).join(id.to_string()),
            _ => self.folder(InstanceId::from_uuid(*id.as_uuid())),
        };
        let there = match self.of(id).await {
            Ok(of) if of.with.is_some() => {
                return Err(HostrixError::Conflict(
                    "a machine that runs has this disk: stop it first".into(),
                ));
            }
            Ok(of) => Some(of),
            Err(HostrixError::NotFound { .. }) => None,
            Err(error) => return Err(error),
        };
        if let Ok(of) = std::fs::read_to_string(from.join(ARCH))
            && id.kind() != ResourceKind::Volume
            && of != arch()
        {
            return Err(HostrixError::Conflict(format!(
                "this machine is made for {of}: this server is {}",
                arch()
            )));
        }
        let held = std::fs::metadata(&came)?;
        if let Some(of) = &there
            && held.len() > of.size_mib << 20
        {
            return Err(HostrixError::Conflict(format!(
                "what it held takes {} MiB: this disk has {}",
                held.len() >> 20,
                of.size_mib
            )));
        }
        // Aside until it is whole.
        let partial = folder.with_extension("partial");
        let _ = std::fs::remove_dir_all(&partial);
        std::fs::create_dir_all(&partial)?;
        fits(
            &partial,
            std::os::unix::fs::MetadataExt::blocks(&held) * 512,
        )
        .await?;
        let disk = partial.join(DISK);
        let words = ["convert", "-q", "-f", "raw", "-O", "qcow2"].map(OsStr::new);
        qemu_img(&[&words[..], &[came.as_os_str(), disk.as_os_str()]].concat()).await?;
        std::fs::File::open(&disk)?.sync_all()?;
        match there {
            Some(of) => {
                // It may have grown since: it stays as large as it is said
                // to be.
                grow(&partial, &format!("{}M", of.size_mib)).await?;
                std::fs::rename(&disk, folder.join(DISK))?;
                std::fs::remove_dir(&partial)?;
            }
            None if id.kind() == ResourceKind::Volume => {
                std::fs::copy(from.join(VOLUME), partial.join(VOLUME))?;
                std::fs::rename(&partial, &folder)?;
            }
            None => {
                let mut record = record(from)
                    .ok_or_else(|| HostrixError::other("the machine of the copy does not read"))?;
                // They are given to it again if it is still to have them.
                record.volumes.clear();
                std::fs::copy(from.join(SEED), partial.join(SEED))?;
                let _port = self.making.lock().await;
                keep(&partial, RECORD, &record)?;
                std::fs::rename(&partial, &folder)?;
            }
        }
        Ok(())
    }
}
