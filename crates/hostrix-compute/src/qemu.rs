//! Machines run by QEMU, on this server.
//!
//! Each has a folder: its disk, over the image it was made from and which
//! it never writes; what it reads at its first start (its name, its keys, its script); and
//! the sockets of its programs. Two run for it, without any privilege:
//!
//! - **QEMU**, with KVM, in its own sandbox: it can neither start a program
//!   nor become another user;
//! - **passt**, its network: what the machine sends goes out as if this
//!   server's user had, and nothing of the server answers it on `127.0.0.1`,
//!   where the applications and hostrixd listen. One port of the server
//!   leads to its SSH.
//!
//! The folder says everything: hostrixd starts again without a machine
//! noticing.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::cloud::{
    Capacity, Hypervisor, MachinePlan, MachineSnapshot, MachineState, MachineStatus, MachineUse,
    Plugged, ResourceId, VolumeStatus, Wire, private_mac,
};
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::Instant;

#[path = "cards.rs"]
mod cards;
#[path = "copied.rs"]
mod copied;
#[path = "disks.rs"]
pub(crate) mod disks;

use crate::console::Consoles;
use crate::images::{Images, qemu_img};
use crate::launcher::{Launcher, PROGRAMS, Program, Ready};
use crate::{qmp, seed};
use cards::{CARD, HERE, WIRE};

/// The record of a machine: there, it is made.
pub(crate) const RECORD: &str = "machine.json";
/// Written before it is started, removed once it is stopped: the start of
/// the server it runs in.
const RUNNING: &str = "running";
/// There since it was turned off from inside.
const OFF: &str = "off";
pub(crate) const DISK: &str = "disk.qcow2";
pub(crate) const SEED: &str = "seed.iso";
const QMP: &str = "qmp.sock";
const CONSOLE: &str = "console.sock";
/// The public address of a machine, and its way out: in what no private
/// network has ([`OUTSIDE`](hostrix_contracts::cloud::OUTSIDE)).
const OUTSIDE_ADDRESS: (&str, &str) = ("100.127.255.15", "100.127.255.1");
const NETWORK_PID: &str = "net.pid";
const PID: &str = "qemu.pid";
const LOG: &str = "qemu.log";

/// What the machines of this server are given.
#[derive(Debug, Clone)]
pub struct QemuSettings {
    /// Where their folders are.
    pub folder: PathBuf,
    /// What they have, all together.
    pub offers: Capacity,
    /// Where their SSH answers.
    pub listen: IpAddr,
    /// On which ports, one for each.
    pub ports: RangeInclusive<u16>,
    /// Whether they may run without KVM: many times slower.
    pub emulate: bool,
    /// Whether they are microVMs: without a PCI bus nor a screen, less of
    /// QEMU for a machine to attack. On x86_64, with the images that start so.
    pub microvm: bool,
}

/// QEMU on this server.
pub struct QemuHost {
    settings: QemuSettings,
    images: Images,
    launcher: Arc<dyn Launcher>,
    version: OnceLock<String>,
    /// One port is not given twice.
    making: tokio::sync::Mutex<()>,
    /// The disks apart change hands one at a time.
    plugging: tokio::sync::Mutex<()>,
    consoles: Consoles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Record {
    pub(crate) name: String,
    capacity: Capacity,
    image: PathBuf,
    port: u16,
    /// The disks apart it has.
    #[serde(default)]
    volumes: Vec<disks::Slotted>,
}

pub(crate) fn arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    }
}

fn program() -> String {
    // Red Hat keeps its own apart, and out of the path.
    let red_hat = "/usr/libexec/qemu-kvm";
    let usual = format!("qemu-system-{}", arch());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let there = std::env::split_paths(&path).any(|dir| dir.join(&usual).is_file());
    if !there && Path::new(red_hat).is_file() {
        return red_hat.to_owned();
    }
    usual
}

/// The name servers in the text of a `resolv.conf`, those of the loopback
/// left out: a machine does not reach them.
fn name_servers(resolv: &str) -> Vec<IpAddr> {
    let named = resolv.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("nameserver")).then(|| words.next())?
    });
    // `fe80::1%eth0` means nothing in a machine: it does not parse.
    let named = named.filter_map(|address| address.parse().ok());
    named
        .filter(|address: &IpAddr| !address.is_loopback())
        .collect()
}

/// The name servers a machine is told of: those of this server, behind the
/// one systemd keeps on the loopback when it does; public ones otherwise
/// (Quad9 and Cloudflare).
fn told_name_servers() -> Vec<IpAddr> {
    ["/etc/resolv.conf", "/run/systemd/resolve/resolv.conf"]
        .into_iter()
        .map(|file| name_servers(&std::fs::read_to_string(file).unwrap_or_default()))
        .find(|servers| !servers.is_empty())
        .unwrap_or_else(|| vec![[9, 9, 9, 9].into(), [1, 1, 1, 1].into()])
}

fn is_root() -> bool {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0)
}

/// Whether KVM is there, and may be used.
fn has_kvm() -> bool {
    let kvm = std::fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/kvm");
    kvm.is_ok()
}

/// What tells a start of the server from another.
fn boot() -> String {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id");
    id.unwrap_or_default().trim().to_owned()
}

/// The firmware of the machines of aarch64, where the distributions put it.
fn firmware() -> Option<&'static str> {
    [
        "/usr/share/AAVMF/AAVMF_CODE.fd",
        "/usr/share/qemu-efi-aarch64/QEMU_EFI.fd",
        "/usr/share/edk2/aarch64/QEMU_EFI.fd",
    ]
    .into_iter()
    .find(|path| Path::new(path).is_file())
}

/// The socket between a machine and its network. Under `/tmp`, where the
/// AppArmor profile that Debian and Ubuntu give to passt lets it make one;
/// that of the service alone.
fn network_socket(id: InstanceId) -> PathBuf {
    std::env::temp_dir().join(format!("hostrix-{id}.sock"))
}

/// The programs of a machine: its network, then QEMU. What they read is in
/// the folder they start in.
fn programs(
    id: InstanceId,
    record: &Record,
    settings: &QemuSettings,
    kvm: bool,
) -> HostrixResult<[Program; 2]> {
    let ports = format!("{}/{}:22", settings.listen, record.port);
    let network_socket = network_socket(id);
    let socket = network_socket.to_string_lossy();
    let mut network: Vec<String> = [
        "passt",
        "--quiet",
        "--foreground",
        "--one-off",
        "--socket",
        &socket,
        "--no-map-gw",
        // An address of its own: with that of the server, which passt gives
        // otherwise, it could not reach the sites of the server.
        "--address",
        OUTSIDE_ADDRESS.0,
        "--netmask",
        "255.255.255.0",
        "--gateway",
        OUTSIDE_ADDRESS.1,
        "--tcp-ports",
        &ports,
        "--udp-ports",
        "none",
    ]
    .map(str::to_owned)
    .into();
    for server in told_name_servers() {
        network.extend(["--dns".to_owned(), server.to_string()]);
    }
    // It would become `nobody`, who may not enter the folder.
    if is_root() {
        network.extend(["--runas".to_owned(), "0".to_owned()]);
    }
    let machine = match arch() {
        "aarch64" => "virt,gic-version=max",
        _ if settings.microvm => "microvm,acpi=on,pcie=off,rtc=on",
        _ => "q35",
    };
    // What a device is plugged in.
    let bus = if settings.microvm { "device" } else { "pci" };
    // A microVM has no MSI: an interrupt said once may be lost between KVM
    // and QEMU, and its disk then waits for ever
    // (https://gitlab.com/qemu-project/qemu/-/work_items/4816). Said for
    // each answer, the next one makes up for it.
    let told = if settings.microvm {
        disks::EVERY_ANSWER
    } else {
        ""
    };
    let (accel, cpu) = if kvm { ("kvm", "host") } else { ("tcg", "max") };
    let mac = seed::told(seed::public_mac(id));
    let private = seed::told(private_mac(id));
    let mut qemu: Vec<String> = [
        program().as_str(),
        "-nodefaults",
        "-no-user-config",
        "-display",
        "none",
        "-name",
        &record.name,
        "-uuid",
        &id.as_uuid().to_string(),
        "-machine",
        machine,
        "-accel",
        accel,
        "-cpu",
        cpu,
        "-smp",
        &(record.capacity.cpu_millis / 1000).to_string(),
        "-m",
        &format!("{}M", record.capacity.memory_mib),
        "-blockdev",
        &format!("driver=qcow2,node-name=disk,discard=unmap,file.driver=file,file.filename={DISK}"),
        "-device",
        &format!("virtio-blk-{bus},drive=disk,bootindex=0{told}"),
        "-blockdev",
        &format!("driver=raw,node-name=seed,read-only=on,file.driver=file,file.filename={SEED}"),
        "-device",
        &format!("virtio-blk-{bus},drive=seed{told}"),
        "-netdev",
        &format!("stream,id=net,server=off,addr.type=unix,addr.path={socket}"),
        "-device",
        &format!("virtio-net-{bus},netdev=net,mac={mac}{told}"),
        "-netdev",
        &format!(
            "dgram,id={CARD},local.type=unix,local.path={HERE},remote.type=unix,remote.path={WIRE}"
        ),
        "-device",
        &format!("virtio-net-{bus},netdev={CARD},mac={private}{told}"),
        "-device",
        &format!("virtio-rng-{bus}{told}"),
        "-chardev",
        &format!("socket,id=console,path={CONSOLE},server=on,wait=off"),
        "-serial",
        "chardev:console",
        "-qmp",
        &format!("unix:{QMP},server=on,wait=off"),
        // Turned off from inside, it stays there to say it.
        "-no-shutdown",
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
    ]
    .map(str::to_owned)
    .into();
    if arch() == "aarch64" {
        let firmware = firmware().ok_or_else(|| {
            HostrixError::Unavailable(
                "the firmware of the machines is not on this server: install qemu-efi-aarch64"
                    .into(),
            )
        })?;
        qemu.extend(["-bios".to_owned(), firmware.to_owned()]);
    } else if !settings.microvm {
        // Shown to nobody, but some do not start without a screen (the GRUB
        // of Debian waits for it).
        qemu.extend(["-device".to_owned(), "VGA".to_owned()]);
    }
    qemu.extend(disks::words(&record.volumes, settings.microvm));
    Ok([
        Program {
            command: network,
            ready: Ready::Exists(network_socket),
            pid: NETWORK_PID.into(),
            log: "network.log".into(),
        },
        Program {
            command: qemu,
            ready: Ready::Listens(QMP.into()),
            pid: PID.into(),
            log: LOG.into(),
        },
    ])
}

/// How the QEMU of a folder is: its word for it; none: it does not run.
pub(crate) async fn word(folder: &Path) -> HostrixResult<Option<String>> {
    let socket = folder.join(QMP);
    if !qmp::listens(&socket).await {
        return Ok(None);
    }
    let status = match qmp::ask(&socket, "query-status", json!({})).await {
        Ok(status) => status,
        // It ended between the two.
        Err(_) if !qmp::listens(&socket).await => return Ok(None),
        Err(error) => return Err(error),
    };
    let word = status.get("status").and_then(serde_json::Value::as_str);
    Ok(Some(word.unwrap_or("unknown").to_owned()))
}

/// Whether a word of QEMU is that of a machine that runs, or is about to.
fn runs(word: &str) -> bool {
    ["running", "prelaunch", "paused", "inmigrate", "suspended"].contains(&word)
}

/// Whether a program of a machine is still there, by the file `pid` it wrote
/// its number in. The number may be that of another by now: it has to name
/// the machine as well.
fn is_there(folder: &Path, pid: &str, id: &str) -> bool {
    let pid = std::fs::read_to_string(folder.join(pid)).unwrap_or_default();
    let command = std::fs::read(format!("/proc/{}/cmdline", pid.trim()));
    let command = command.unwrap_or_default();
    !id.is_empty() && String::from_utf8_lossy(&command).contains(id)
}

fn id_of(folder: &Path) -> Option<InstanceId> {
    folder.file_name()?.to_str()?.parse().ok()
}

/// Whether QEMU is still there: its socket closes before it lets its disk
/// go.
fn qemu_is_there(folder: &Path) -> bool {
    let id = id_of(folder).map(|id| id.as_uuid().to_string());
    is_there(folder, PID, &id.unwrap_or_default())
}

/// Whether the network of a machine is still there.
fn network_is_there(folder: &Path) -> bool {
    let id = id_of(folder).map(|id| id.to_string());
    is_there(folder, NETWORK_PID, &id.unwrap_or_default())
}

/// Ends the QEMU of a folder, at once; done once it is.
async fn quit(folder: &Path) -> HostrixResult<()> {
    let socket = folder.join(QMP);
    let end = Instant::now() + Duration::from_secs(20);
    while qmp::listens(&socket).await || qemu_is_there(folder) || network_is_there(folder) {
        if Instant::now() > end {
            return Err(HostrixError::Timeout("QEMU did not end".into()));
        }
        let _ = qmp::ask(&socket, "quit", json!({})).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

fn forget(folder: &Path, name: &str) -> HostrixResult<()> {
    match std::fs::remove_file(folder.join(name)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Has the machine of a folder shut down; cut after `grace`.
async fn shut_down(folder: &Path, grace: Duration) -> HostrixResult<()> {
    let end = Instant::now() + grace;
    let mut pressed: Option<Instant> = None;
    while let Some(word) = word(folder).await? {
        // Only what runs hears its button.
        if !runs(&word) || Instant::now() > end {
            quit(folder).await?;
            break;
        }
        // One that is still starting does not hear it: pressed again.
        if pressed.is_none_or(|at| at.elapsed() > Duration::from_secs(10)) {
            qmp::ask(&folder.join(QMP), "system_powerdown", json!({})).await?;
            pressed = Some(Instant::now());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    forget(folder, RUNNING)?;
    forget(folder, OFF)
}

/// Has every machine of a folder shut down, all at once: they start again
/// with the server.
pub(crate) async fn stop_all(folder: &Path, grace: Duration) {
    let mut stopping = tokio::task::JoinSet::new();
    for (id, folder) in folders(folder) {
        stopping.spawn(async move {
            if let Err(error) = shut_down(&folder, grace).await {
                tracing::warn!(machine = %id, %error, "not shut down");
            }
        });
    }
    while stopping.join_next().await.is_some() {}
}

/// The folders of the machines.
pub(crate) fn folders(folder: &Path) -> Vec<(InstanceId, PathBuf)> {
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    all.filter_map(|entry| Some((entry.file_name().to_str()?.parse().ok()?, entry.path())))
        .collect()
}

pub(crate) fn record(folder: &Path) -> Option<Record> {
    let text = std::fs::read(folder.join(RECORD)).ok()?;
    match serde_json::from_slice(&text) {
        Ok(record) => Some(record),
        Err(error) => {
            tracing::error!(folder = %folder.display(), %error, "a machine does not read");
            None
        }
    }
}

fn keep(folder: &Path, name: &str, what: &impl Serialize) -> HostrixResult<()> {
    use std::io::Write as _;
    let text = serde_json::to_vec_pretty(what).map_err(|e| HostrixError::other(e.to_string()))?;
    let partial = folder.join(format!("{name}.partial"));
    let mut file = std::fs::File::create(&partial)?;
    file.write_all(&text)?;
    file.sync_all()?;
    std::fs::rename(partial, folder.join(name))?;
    Ok(())
}

impl QemuHost {
    /// Gives machines `settings`. Nothing is looked at yet: without QEMU,
    /// it is [`offers`](Hypervisor::offers) that says so.
    pub fn new(
        settings: QemuSettings,
        images: Images,
        launcher: Arc<dyn Launcher>,
    ) -> HostrixResult<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(&settings.folder)?;
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(&settings.folder, private)?;
        Ok(Self {
            settings,
            images,
            launcher,
            version: OnceLock::new(),
            making: tokio::sync::Mutex::default(),
            plugging: tokio::sync::Mutex::default(),
            consoles: Consoles::default(),
        })
    }

    /// The version of QEMU, asked once.
    async fn version(&self) -> HostrixResult<&str> {
        if let Some(version) = self.version.get() {
            return Ok(version);
        }
        let program = program();
        let asked = tokio::process::Command::new(&program)
            .arg("--version")
            .output();
        let said = asked.await.map_err(|_| {
            HostrixError::Unavailable(format!("{program} is not on this server: install QEMU"))
        })?;
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        let version = said.split(" version ").nth(1).unwrap_or_default();
        let version = version.split([' ', '\n']).next().unwrap_or_default();
        Ok(self.version.get_or_init(|| version.to_owned()))
    }

    fn folder(&self, id: InstanceId) -> PathBuf {
        self.settings.folder.join(id.to_string())
    }

    /// The folder and the record of a machine that is made.
    fn made(&self, id: InstanceId) -> HostrixResult<(PathBuf, Record)> {
        let folder = self.folder(id);
        let record = record(&folder).ok_or_else(|| HostrixError::not_found("machine", id))?;
        Ok((folder, record))
    }

    /// A port none has.
    fn port(&self) -> HostrixResult<u16> {
        let all = folders(&self.settings.folder).into_iter();
        let taken: BTreeSet<u16> = all
            .filter_map(|(_, folder)| record(&folder))
            .map(|record| record.port)
            .collect();
        let free = |port: &u16| {
            !taken.contains(port)
                && std::net::TcpListener::bind((self.settings.listen, *port)).is_ok()
        };
        let mut ports = self.settings.ports.clone();
        ports
            .find(free)
            .ok_or_else(|| HostrixError::Unavailable("no port is left for its SSH".into()))
    }

    async fn status(&self, id: InstanceId, folder: &Path, record: &Record) -> MachineStatus {
        let state = match word(folder).await {
            Ok(Some(word)) => match word.as_str() {
                "shutdown" => {
                    // Said once and for all: it is let go.
                    if let Err(error) = self.let_go(folder).await {
                        tracing::warn!(machine = %id, %error, "a machine that is off is still there");
                    }
                    MachineState::TurnedOff
                }
                word if runs(word) && network_is_there(folder) => MachineState::Running,
                word if runs(word) => MachineState::Crashed("its network ended".into()),
                wrong => MachineState::Crashed(wrong.to_owned()),
            },
            Ok(None) if folder.join(OFF).exists() => MachineState::TurnedOff,
            Ok(None) => match std::fs::read_to_string(folder.join(RUNNING)) {
                Ok(then) if then == boot() => {
                    let said = std::fs::read_to_string(folder.join(LOG)).unwrap_or_default();
                    let last = said.lines().last().unwrap_or("QEMU ended").to_owned();
                    MachineState::Crashed(last)
                }
                _ => MachineState::Stopped,
            },
            // It is there, and too busy to say more.
            Err(_) => MachineState::Running,
        };
        MachineStatus {
            id,
            state,
            capacity: record.capacity,
            ssh: Some(format!("{}:{}", self.settings.listen, record.port)),
        }
    }

    async fn let_go(&self, folder: &Path) -> HostrixResult<()> {
        std::fs::write(folder.join(OFF), "")?;
        quit(folder).await?;
        forget(folder, RUNNING)
    }
}

#[async_trait]
impl Hypervisor for QemuHost {
    fn about(&self) -> String {
        let with = if has_kvm() { "KVM" } else { "emulation" };
        match self.version.get() {
            Some(version) => format!("QEMU {version}, {with}"),
            None => "QEMU".to_owned(),
        }
    }

    fn arch(&self) -> String {
        arch().to_owned()
    }

    fn allows(&self, capacity: &Capacity) -> HostrixResult<()> {
        if capacity.cpu_millis == 0 || !capacity.cpu_millis.is_multiple_of(1000) {
            return Err(HostrixError::invalid(
                "a machine takes whole processors: 1000, 2000…",
            ));
        }
        if capacity.gpus > 0 {
            return Err(HostrixError::invalid(
                "a machine takes no graphics card here",
            ));
        }
        Ok(())
    }

    async fn offers(&self) -> HostrixResult<Capacity> {
        self.version().await?;
        if self.settings.microvm && arch() != "x86_64" {
            return Err(HostrixError::Config(
                "QEMU has microVMs on x86_64 only: `microvm = false` in [compute]".into(),
            ));
        }
        if self.settings.microvm && !has_kvm() {
            // Linux finds no clock to measure its own by, and may wait for
            // ever as it starts.
            return Err(HostrixError::Unavailable(
                "microVMs need KVM (/dev/kvm): `microvm = false` in [compute] without it".into(),
            ));
        }
        if !has_kvm() && !self.settings.emulate {
            return Err(HostrixError::Unavailable(
                "this server has no KVM (/dev/kvm): machines would be many times slower; \
                 `emulate = true` in [compute] accepts it"
                    .into(),
            ));
        }
        Ok(self.settings.offers)
    }

    async fn machines(&self) -> HostrixResult<Vec<MachineStatus>> {
        let mut all = Vec::new();
        for (id, folder) in folders(&self.settings.folder) {
            if let Some(record) = record(&folder) {
                let status = self.status(id, &folder, &record).await;
                if status.state == MachineState::Running {
                    // hostrixd started again, not the machine.
                    self.consoles.read(id, &folder.join(CONSOLE), false).await;
                }
                all.push(status);
            }
        }
        Ok(all)
    }

    async fn prepare(&self, plan: &MachinePlan) -> HostrixResult<()> {
        self.allows(&plan.capacity)?;
        let folder = self.folder(plan.id);
        if folder.join(RECORD).is_file() {
            return Ok(());
        }
        let image = self.images.get(&plan.image).await?;
        if image.disk_mib > plan.capacity.disk_mib {
            return Err(HostrixError::invalid(format!(
                "{} takes {} MiB of disk at least",
                plan.image.name, image.disk_mib
            )));
        }
        std::fs::create_dir_all(&folder)?;
        let disk = folder.join(DISK);
        // One begun and not finished.
        forget(&folder, DISK)?;
        qemu_img(&[
            "create".as_ref(),
            "-q".as_ref(),
            "-f".as_ref(),
            "qcow2".as_ref(),
            "-F".as_ref(),
            image.format.as_ref(),
            "-b".as_ref(),
            image.file.as_os_str(),
            disk.as_os_str(),
            format!("{}M", plan.capacity.disk_mib).as_ref(),
        ])
        .await?;
        std::fs::write(folder.join(SEED), seed::disk(plan))?;
        let _one = self.making.lock().await;
        let record = Record {
            name: plan.name.clone(),
            capacity: plan.capacity,
            image: image.file,
            port: self.port()?,
            volumes: Vec::new(),
        };
        keep(&folder, RECORD, &record)
    }

    async fn start(&self, id: InstanceId) -> HostrixResult<()> {
        let (folder, record) = self.made(id)?;
        match word(&folder).await? {
            Some(word) if runs(&word) && network_is_there(&folder) => return Ok(()),
            // Without its network: it still may shut down properly.
            Some(word) if runs(&word) => shut_down(&folder, Duration::from_secs(30)).await?,
            // Off, or broken: it begins again.
            Some(_) => quit(&folder).await?,
            None => quit(&folder).await?,
        }
        for left in [OFF, QMP, CONSOLE, LOG, PID, NETWORK_PID] {
            forget(&folder, left)?;
        }
        let programs = programs(id, &record, &self.settings, has_kvm())?;
        keep(&folder, PROGRAMS, &programs)?;
        std::fs::write(folder.join(RUNNING), boot())?;
        let mut launched = self.launcher.launch(&folder).await;
        if launched.is_ok() {
            launched = cards::settle(&folder).await;
        }
        match launched {
            Ok(()) => self.consoles.read(id, &folder.join(CONSOLE), true).await,
            Err(_) => forget(&folder, RUNNING)?,
        }
        launched
    }

    async fn stop(&self, id: InstanceId, grace_secs: u64) -> HostrixResult<()> {
        let (folder, _) = self.made(id)?;
        shut_down(&folder, Duration::from_secs(grace_secs)).await
    }

    async fn resize(&self, id: InstanceId, capacity: &Capacity) -> HostrixResult<()> {
        self.allows(capacity)?;
        let (folder, mut record) = self.made(id)?;
        if word(&folder).await?.is_some() {
            return Err(HostrixError::Conflict("it runs: stop it first".into()));
        }
        if capacity.disk_mib < record.capacity.disk_mib {
            return Err(HostrixError::invalid("a disk only grows"));
        }
        if capacity.disk_mib > record.capacity.disk_mib {
            grow(&folder, &format!("{}M", capacity.disk_mib)).await?;
        }
        record.capacity = *capacity;
        keep(&folder, RECORD, &record)
    }

    async fn remove(&self, id: InstanceId) -> HostrixResult<()> {
        let folder = self.folder(id);
        quit(&folder).await?;
        match std::fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let all = folders(&self.settings.folder).into_iter();
        let used: Vec<PathBuf> = all
            .filter_map(|(_, folder)| record(&folder))
            .map(|record| record.image)
            .collect();
        self.images.clean(&used).await;
        self.consoles.forget(id);
        Ok(())
    }

    async fn used(&self, id: InstanceId) -> HostrixResult<MachineUse> {
        let (folder, _) = self.made(id)?;
        let disk_bytes = disk(&folder).await?.takes;
        let pid = std::fs::read_to_string(folder.join(PID)).unwrap_or_default();
        let about = PathBuf::from(format!("/proc/{}", pid.trim()));
        let of = |file: &str| std::fs::read_to_string(about.join(file)).ok();
        let read = || Some((processor(&of("stat")?)?, memory(&of("status")?)?));
        let Some((before, _)) = read().filter(|_| qemu_is_there(&folder)) else {
            return Ok(MachineUse {
                disk_bytes,
                ..MachineUse::default()
            });
        };
        let since = Instant::now();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (now, memory_bytes) = read().unwrap_or((before, 0));
        Ok(MachineUse {
            cpu_percent: (now - before) * 100.0 / since.elapsed().as_secs_f64(),
            cpu_secs: now,
            memory_bytes,
            disk_bytes,
        })
    }

    async fn console(&self, id: InstanceId, after: u64) -> HostrixResult<(Vec<u8>, u64)> {
        self.made(id)?;
        Ok(self.consoles.said(id, after))
    }

    async fn type_in(&self, id: InstanceId, text: &[u8]) -> HostrixResult<()> {
        self.made(id)?;
        self.consoles.type_in(id, text).await
    }

    fn wires(&self) -> bool {
        true
    }

    async fn wire(&self, id: InstanceId) -> HostrixResult<Arc<dyn Wire>> {
        let (folder, _) = self.made(id)?;
        Ok(Arc::new(cards::Served::new(&folder)?))
    }

    async fn connect(&self, id: InstanceId, to: Option<&str>) -> HostrixResult<()> {
        let (folder, _) = self.made(id)?;
        cards::plug(&folder, to).await
    }

    fn keeps_volumes(&self) -> bool {
        true
    }

    async fn volumes(&self) -> HostrixResult<Vec<VolumeStatus>> {
        Ok(self.volumes_there())
    }

    async fn make_volume(&self, id: ResourceId, size_mib: u64) -> HostrixResult<()> {
        self.make(id, size_mib).await
    }

    async fn grow_volume(&self, id: ResourceId, size_mib: u64) -> HostrixResult<()> {
        self.enlarge(id, size_mib).await
    }

    async fn remove_volume(&self, id: ResourceId) -> HostrixResult<()> {
        self.unmake(id).await
    }

    async fn plug(&self, id: InstanceId, volumes: &[Plugged]) -> HostrixResult<()> {
        self.give(id, volumes).await
    }

    async fn snapshots(&self, of: ResourceId) -> HostrixResult<Vec<MachineSnapshot>> {
        let of = self.of(of).await?;
        let mut taken: Vec<MachineSnapshot> = disk(&of.folder).await?.snapshots;
        taken.sort_by_key(|snapshot| snapshot.taken_at);
        Ok(taken)
    }

    async fn snapshot(&self, of: ResourceId, name: &str) -> HostrixResult<()> {
        let of = self.of(of).await?;
        let now = disk(&of.folder).await?;
        if now.snapshots.iter().any(|s| s.name == name) {
            return Err(HostrixError::Conflict(format!(
                "it has a snapshot named `{name}` already"
            )));
        }
        // From now on, all it holds may be written a second time.
        if room(&of.folder).await? < now.takes {
            return Err(HostrixError::StorageFull(format!(
                "the server has less room left than this disk takes ({} MiB)",
                now.takes >> 20
            )));
        }
        if let Some(machine) = &of.with {
            let asked = json!({ "device": of.node, "name": name });
            let socket = machine.join(QMP);
            qmp::ask(&socket, "blockdev-snapshot-internal-sync", asked).await?;
            return Ok(());
        }
        on_disk(&of.folder, &["snapshot", "-c", name]).await
    }

    async fn restore(&self, of: ResourceId, name: &str) -> HostrixResult<()> {
        let of = self.of(of).await?;
        if of.with.is_some() {
            return Err(HostrixError::Conflict(
                "a machine that runs has this disk: stop it first".into(),
            ));
        }
        has(&of.folder, name).await?;
        on_disk(&of.folder, &["snapshot", "-a", name]).await?;
        // It may have grown since: it stays as large as it is said to be.
        grow(&of.folder, &format!("{}M", of.size_mib)).await
    }

    async fn forget_snapshot(&self, of: ResourceId, name: &str) -> HostrixResult<()> {
        let of = self.of(of).await?;
        has(&of.folder, name).await?;
        if let Some(machine) = &of.with {
            let asked = json!({ "device": of.node, "name": name });
            let socket = machine.join(QMP);
            qmp::ask(&socket, "blockdev-snapshot-delete-internal-sync", asked).await?;
            return Ok(());
        }
        on_disk(&of.folder, &["snapshot", "-d", name]).await
    }

    fn gives_copies(&self) -> bool {
        true
    }

    async fn copy_out(&self, of: ResourceId, name: &str, to: &Path) -> HostrixResult<()> {
        self.read_out(of, name, to).await
    }

    async fn copy_in(&self, of: ResourceId, from: &Path) -> HostrixResult<()> {
        self.write_in(of, from).await
    }
}

/// The seconds of processor of a process, in the text of its
/// `/proc/PID/stat`.
fn processor(stat: &str) -> Option<f64> {
    // Its name, before the last parenthesis, may hold anything.
    let after = stat.rsplit_once(')')?.1;
    // Fields 14 and 15 of proc(5), the name being the second.
    let mut ticks = after.split_whitespace().skip(11).take(2);
    let ticks = ticks.next()?.parse::<u32>().ok()? + ticks.next()?.parse::<u32>().ok()?;
    // A hundred a second, on x86_64 and on ARM64.
    Some(f64::from(ticks) / 100.0)
}

/// The bytes of memory of a process, in the text of its `/proc/PID/status`.
fn memory(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kib: u64 = line.trim().strip_suffix(" kB")?.trim().parse().ok()?;
    Some(kib * 1024)
}

/// What is read of the disk of a machine, running or not.
struct Disk {
    /// The bytes it takes on the server.
    takes: u64,
    snapshots: Vec<MachineSnapshot>,
}

async fn disk(folder: &Path) -> HostrixResult<Disk> {
    #[derive(Deserialize)]
    struct Taken {
        name: String,
        #[serde(rename = "date-sec")]
        at: i64,
    }
    #[derive(Deserialize)]
    struct Info {
        #[serde(rename = "actual-size")]
        takes: u64,
        #[serde(default)]
        snapshots: Vec<Taken>,
    }
    let asked = tokio::process::Command::new("qemu-img")
        // `-U`: beside a QEMU that writes in it.
        .args(["info", "-U", "--output=json", "-f", "qcow2"])
        .arg(folder.join(DISK))
        .output()
        .await?;
    let info: Info = serde_json::from_slice(&asked.stdout).map_err(|_| {
        let said = String::from_utf8_lossy(&asked.stderr);
        HostrixError::other(format!("the disk does not read: {}", said.trim()))
    })?;
    let taken = info.snapshots.into_iter().map(|taken| MachineSnapshot {
        name: taken.name,
        taken_at: Timestamp::from_timestamp(taken.at, 0).unwrap_or_default(),
    });
    Ok(Disk {
        takes: info.takes,
        snapshots: taken.collect(),
    })
}

/// The bytes left where the machines are.
async fn room(folder: &Path) -> HostrixResult<u64> {
    let mut df = tokio::process::Command::new("df");
    let said = df.args(["--output=avail", "-B1"]).arg(folder).output();
    let said = String::from_utf8_lossy(&said.await?.stdout).into_owned();
    let left = said
        .lines()
        .last()
        .and_then(|line| line.trim().parse().ok());
    left.ok_or_else(|| HostrixError::other("the room left on the server is not known"))
}

async fn has(folder: &Path, name: &str) -> HostrixResult<()> {
    let taken = disk(folder).await?.snapshots;
    match taken.iter().any(|snapshot| snapshot.name == name) {
        true => Ok(()),
        false => Err(HostrixError::not_found("snapshot", name)),
    }
}

/// Does something to the disk of a machine that is off.
async fn on_disk(folder: &Path, what: &[&str]) -> HostrixResult<()> {
    let disk = folder.join(DISK);
    let mut words: Vec<&std::ffi::OsStr> = what.iter().map(AsRef::as_ref).collect();
    words.push(disk.as_os_str());
    qemu_img(&words).await.map(drop)
}

async fn grow(folder: &Path, size: &str) -> HostrixResult<()> {
    let disk = folder.join(DISK);
    qemu_img(&[
        "resize".as_ref(),
        "-q".as_ref(),
        "-f".as_ref(),
        "qcow2".as_ref(),
        disk.as_os_str(),
        size.as_ref(),
    ])
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_process_takes_is_read_whatever_its_name() {
        let stat = "42 (a) R 9) S 1 42 42 0 -1 4 1 2 3 4 250 50 0 0 20 0 5 0 99 1 2 3";
        assert_eq!(processor(stat), Some(3.0));
        assert_eq!(processor("42 (qemu"), None);
        assert_eq!(
            memory("Name:\tqemu\nVmRSS:\t    2048 kB\nRssAnon:\t1 kB\n"),
            Some(2 << 20)
        );
        assert_eq!(memory("Name:\tkthreadd\n"), None);
    }

    #[test]
    fn a_machine_is_not_told_of_the_name_server_of_the_loopback() {
        let stub = "# systemd\nnameserver 127.0.0.53\noptions edns0\nsearch lan\n";
        assert!(name_servers(stub).is_empty());
        let real = "nameserver 192.0.2.53\nnameserver ::1\nnameserver\t2001:db8::53\n\
                    nameserver fe80::1%eth0\n";
        let expected: [IpAddr; 2] = [
            [192, 0, 2, 53].into(),
            [0x2001, 0xdb8, 0, 0, 0, 0, 0, 0x53].into(),
        ];
        assert_eq!(name_servers(real), expected);
        assert!(!told_name_servers().is_empty());
    }
}
