//! The disks apart, as QEMU has them: each a folder beside those of the
//! machines, given to one as it starts or while it runs.

use hostrix_contracts::cloud::{MAX_VOLUMES, Plugged, ResourceId, ResourceKind, VolumeStatus};
use serde_json::Value;

use super::*;

/// Where they are, in the folder of the machines.
pub(crate) const VOLUMES: &str = "volumes";
/// The record of a disk: there, it is made.
pub(crate) const VOLUME: &str = "volume.json";
/// How long a machine has to let a disk go.
const LET_GO: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Size {
    size_mib: u64,
}

/// A disk in its place in a machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Slotted {
    /// From 1.
    slot: usize,
    #[serde(flatten)]
    volume: Plugged,
}

impl Slotted {
    fn node(&self) -> String {
        format!("volume{}", self.slot)
    }

    fn device(&self) -> String {
        format!("plug{}", self.slot)
    }

    /// Its file, from the folder of a machine.
    fn file(&self) -> String {
        format!("../{VOLUMES}/{}/{DISK}", self.volume.id)
    }

    fn drive(&self) -> Value {
        json!({
            "driver": "qcow2",
            "node-name": self.node(),
            "discard": "unmap",
            "file": { "driver": "file", "filename": self.file() },
        })
    }

    fn plug(&self) -> Value {
        json!({
            "driver": "virtio-blk-pci",
            "id": self.device(),
            "drive": self.node(),
            "bus": bus(self.slot),
            "serial": self.volume.name,
        })
    }
}

/// Has a device say each of its answers, as the end of its description.
pub(super) const EVERY_ANSWER: &str = ",event_idx=off";

fn bus(slot: usize) -> String {
    format!("slot{slot}")
}

/// What QEMU is told of the disks of a machine as it starts, after all the
/// rest: what was there before stays where it was.
pub(super) fn words(volumes: &[Slotted], microvm: bool) -> Vec<String> {
    let mut words = Vec::new();
    // Where one goes while the machine runs; a microVM has no such place.
    if !microvm {
        for slot in 1..=MAX_VOLUMES {
            let place = format!("pcie-root-port,id={},chassis={slot}", bus(slot));
            words.extend(["-device".to_owned(), place]);
        }
    }
    for volume in volumes {
        let mut device = volume.plug();
        if microvm {
            device["driver"] = "virtio-blk-device".into();
            // As `EVERY_ANSWER`.
            device["event_idx"] = false.into();
            device.as_object_mut().and_then(|all| all.remove("bus"));
        }
        words.extend(["-blockdev".to_owned(), volume.drive().to_string()]);
        words.extend(["-device".to_owned(), device.to_string()]);
    }
    words
}

/// The disks of a folder of machines.
pub(crate) fn all(folder: &Path) -> Vec<(ResourceId, PathBuf)> {
    let all = std::fs::read_dir(folder.join(VOLUMES));
    let all = all.into_iter().flatten().flatten();
    let read = |entry: std::fs::DirEntry| {
        let id: ResourceId = entry.file_name().to_str()?.parse().ok()?;
        (id.kind() == ResourceKind::Volume).then(|| (id, entry.path()))
    };
    all.filter_map(read).collect()
}

pub(crate) fn size(folder: &Path) -> Option<u64> {
    let text = std::fs::read(folder.join(VOLUME)).ok()?;
    match serde_json::from_slice::<Size>(&text) {
        Ok(size) => Some(size.size_mib),
        Err(error) => {
            tracing::error!(folder = %folder.display(), %error, "a disk does not read");
            None
        }
    }
}

/// A disk snapshots are taken of: that of a machine, or one apart.
pub(super) struct Of {
    pub(super) folder: PathBuf,
    /// Its name for the QEMU that has it.
    pub(super) node: String,
    /// The folder of the machine that has it, when its QEMU is there.
    pub(super) with: Option<PathBuf>,
    pub(super) size_mib: u64,
}

impl QemuHost {
    fn volume(&self, id: ResourceId) -> PathBuf {
        self.settings.folder.join(VOLUMES).join(id.to_string())
    }

    /// The machine that has a disk, and where.
    fn holder(&self, id: ResourceId) -> Option<(InstanceId, PathBuf, Slotted)> {
        folders(&self.settings.folder)
            .into_iter()
            .find_map(|(machine, folder)| {
                let all = record(&folder)?.volumes.into_iter();
                let mut its = all.filter(|slotted| slotted.volume.id == id);
                Some((machine, folder, its.next()?))
            })
    }

    pub(super) async fn of(&self, id: ResourceId) -> HostrixResult<Of> {
        if id.kind() != ResourceKind::Volume {
            let (folder, record) = self.made(InstanceId::from_uuid(*id.as_uuid()))?;
            let runs = word(&folder).await?.is_some();
            return Ok(Of {
                with: runs.then(|| folder.clone()),
                folder,
                node: "disk".into(),
                size_mib: record.capacity.disk_mib,
            });
        }
        let folder = self.volume(id);
        let size_mib = size(&folder).ok_or_else(|| HostrixError::not_found("disk", id))?;
        let mut of = Of {
            folder,
            node: String::new(),
            with: None,
            size_mib,
        };
        if let Some((_, machine, slotted)) = self.holder(id)
            && word(&machine).await?.is_some()
        {
            of.node = slotted.node();
            of.with = Some(machine);
        }
        Ok(of)
    }

    pub(super) fn volumes_there(&self) -> Vec<VolumeStatus> {
        let read = |(id, folder): (ResourceId, PathBuf)| {
            Some(VolumeStatus {
                id,
                size_mib: size(&folder)?,
                machine: self.holder(id).map(|(machine, ..)| machine),
            })
        };
        let all = all(&self.settings.folder).into_iter();
        all.filter_map(read).collect()
    }

    pub(super) async fn make(&self, id: ResourceId, size_mib: u64) -> HostrixResult<()> {
        let folder = self.volume(id);
        if folder.join(VOLUME).is_file() {
            return Ok(());
        }
        std::fs::create_dir_all(&folder)?;
        // One begun and not finished.
        forget(&folder, DISK)?;
        let disk = folder.join(DISK);
        let size = format!("{size_mib}M");
        let words = ["create", "-q", "-f", "qcow2"].map(std::ffi::OsStr::new);
        qemu_img(&[&words[..], &[disk.as_os_str(), size.as_ref()]].concat()).await?;
        keep(&folder, VOLUME, &Size { size_mib })
    }

    pub(super) async fn enlarge(&self, id: ResourceId, size_mib: u64) -> HostrixResult<()> {
        let _one = self.plugging.lock().await;
        let of = self.of(id).await?;
        if size_mib < of.size_mib {
            return Err(HostrixError::invalid("a disk only grows"));
        }
        match &of.with {
            Some(machine) => {
                let wanted = json!({ "node-name": of.node, "size": size_mib << 20 });
                qmp::ask(&machine.join(QMP), "block_resize", wanted).await?;
            }
            None => grow(&of.folder, &format!("{size_mib}M")).await?,
        }
        keep(&of.folder, VOLUME, &Size { size_mib })
    }

    pub(super) async fn unmake(&self, id: ResourceId) -> HostrixResult<()> {
        let _one = self.plugging.lock().await;
        if self.holder(id).is_some() {
            return Err(HostrixError::Conflict("a machine has this disk".into()));
        }
        let folder = self.volume(id);
        // Half gone, it is no longer one.
        forget(&folder, VOLUME)?;
        match std::fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub(super) async fn give(&self, id: InstanceId, volumes: &[Plugged]) -> HostrixResult<()> {
        let _one = self.plugging.lock().await;
        let (folder, mut record) = self.made(id)?;
        for volume in volumes {
            if size(&self.volume(volume.id)).is_none() {
                return Err(HostrixError::not_found("disk", &volume.name));
            }
            if self.holder(volume.id).is_some_and(|(has, ..)| has != id) {
                return Err(HostrixError::Conflict(format!(
                    "another machine has `{}`",
                    volume.name
                )));
            }
        }
        let runs = word(&folder).await?.is_some_and(|word| runs(&word));
        let wanted = |has: &Slotted| volumes.iter().any(|v| v.id == has.volume.id);
        let same = record.volumes.iter().filter(|has| wanted(has)).count();
        if same == volumes.len() && same == record.volumes.len() {
            return Ok(());
        }
        if runs && self.settings.microvm {
            return Err(HostrixError::Conflict(
                "a microVM takes and leaves its disks as it starts: restart it".into(),
            ));
        }
        let socket = folder.join(QMP);
        for has in record.volumes.clone() {
            if wanted(&has) {
                continue;
            }
            if runs {
                take_back(&socket, &has).await?;
            }
            record.volumes.retain(|other| *other != has);
            keep(&folder, RECORD, &record)?;
        }
        for volume in volumes {
            if record.volumes.iter().any(|has| has.volume.id == volume.id) {
                continue;
            }
            let taken = |slot: &usize| record.volumes.iter().any(|has| has.slot == *slot);
            let slot = (1..=MAX_VOLUMES).find(|slot| !taken(slot));
            let slotted = Slotted {
                slot: slot.ok_or_else(|| {
                    HostrixError::LimitExceeded(format!(
                        "a machine has {MAX_VOLUMES} disks at most"
                    ))
                })?,
                volume: volume.clone(),
            };
            // Written first: it is nobody else's from now on.
            record.volumes.push(slotted.clone());
            keep(&folder, RECORD, &record)?;
            if !runs {
                continue;
            }
            if let Err(error) = hand(&socket, &slotted).await {
                // Written still, when it could not be taken back either.
                take_back(&socket, &slotted).await?;
                record.volumes.pop();
                keep(&folder, RECORD, &record)?;
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Gives a disk to a machine that runs.
async fn hand(socket: &Path, slotted: &Slotted) -> HostrixResult<()> {
    qmp::ask(socket, "blockdev-add", slotted.drive()).await?;
    qmp::ask(socket, "device_add", slotted.plug()).await?;
    Ok(())
}

/// Takes a disk back from a machine that runs, once it lets it go.
async fn take_back(socket: &Path, slotted: &Slotted) -> HostrixResult<()> {
    let end = Instant::now() + LET_GO;
    // Not there: it began to leave before, or never came.
    let _ = qmp::ask(socket, "device_del", json!({ "id": slotted.device() })).await;
    loop {
        let nodes = qmp::ask(socket, "query-named-block-nodes", json!({ "flat": true })).await?;
        let node = slotted.node();
        let mut nodes = nodes.as_array().into_iter().flatten();
        if !nodes.any(|there| there["node-name"] == node.as_str()) {
            return Ok(());
        }
        // Refused while the machine has it.
        if qmp::ask(socket, "blockdev-del", json!({ "node-name": node }))
            .await
            .is_ok()
        {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(HostrixError::Timeout(format!(
                "the machine does not let `{}` go: unmount it there, or stop the machine",
                slotted.volume.name
            )));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
