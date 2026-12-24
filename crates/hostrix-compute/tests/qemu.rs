//! A real machine, run by QEMU: made, opened by SSH, turned off from inside,
//! crashed, grown, removed.
//!
//! Only with `HOSTRIX_MACHINE_IMAGE`, the file of a cloud image of Debian
//! (qcow2); QEMU, passt and ssh are to be there. With KVM, a minute.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hostrix_compute::images::Images;
use hostrix_compute::launcher::{Served, serve};
use hostrix_compute::moving::{bring_in, take_out};
use hostrix_compute::qemu::{QemuHost, QemuSettings};
use hostrix_compute::user_data;
use hostrix_contracts::cloud::{
    COPY_DISK, Capacity, Checksum, Hypervisor, Image, MachinePlan, MachineState, MachineStatus,
    Plugged, ResourceId, ResourceKind,
};
use hostrix_contracts::prelude::*;
use hostrix_dependency::install::Fetch;

/// The image as its publisher would give it: a file, and its checksum.
#[derive(Debug)]
struct Shelf(PathBuf);

#[async_trait]
impl Fetch for Shelf {
    async fn text(&self, _url: &str) -> HostrixResult<String> {
        let out = Command::new("sha256sum").arg(&self.0).output().unwrap();
        let sum = String::from_utf8(out.stdout).unwrap();
        Ok(format!("{}  debian.qcow2\n", &sum[..64]))
    }

    async fn download(&self, _url: &str, dest: &Path) -> HostrixResult<()> {
        std::fs::copy(&self.0, dest)?;
        Ok(())
    }
}

struct World {
    host: Arc<QemuHost>,
    id: InstanceId,
    user: &'static str,
    key: PathBuf,
}

impl World {
    async fn status(&self) -> MachineStatus {
        let all = self.host.machines().await.unwrap();
        all.into_iter().find(|m| m.id == self.id).unwrap()
    }

    async fn until(&self, what: &str, seen: impl Fn(&MachineState) -> bool) {
        let end = Instant::now() + Duration::from_secs(240);
        loop {
            let status = self.status().await;
            if seen(&status.state) {
                return;
            }
            assert!(Instant::now() < end, "never {what}: {status:?}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// What `command` says inside, once SSH answers.
    async fn inside(&self, command: &str) -> String {
        let ssh = self.status().await.ssh.unwrap();
        let (address, port) = ssh.rsplit_once(':').unwrap();
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            let out = Command::new("ssh")
                .args(["-i", self.key.to_str().unwrap(), "-p", port])
                .args(["-o", "StrictHostKeyChecking=no"])
                .args(["-o", "UserKnownHostsFile=/dev/null"])
                .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
                .arg(format!("{}@{address}", self.user))
                .arg(command)
                .output()
                .unwrap();
            if out.status.code() != Some(255) {
                return String::from_utf8(out.stdout).unwrap().trim().to_owned();
            }
            if Instant::now() > end {
                let console = self.host.console(self.id, 0).await.unwrap().0;
                let console = String::from_utf8_lossy(&console).into_owned();
                let last: Vec<&str> = console.lines().rev().take(60).collect();
                let last: Vec<&str> = last.into_iter().rev().collect();
                let said = String::from_utf8_lossy(&out.stderr);
                panic!("SSH: {said}\n{}", last.join("\n"));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

fn size(memory_mib: u64, disk_mib: u64) -> Capacity {
    Capacity {
        cpu_millis: 2000,
        memory_mib,
        disk_mib,
        gpus: 0,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_machine() {
    a_machine(false, 27_200..=27_209).await;
}

#[cfg(target_arch = "x86_64")]
#[tokio::test(flavor = "multi_thread")]
async fn a_real_micro_vm() {
    // Without KVM, Linux may wait for ever for a clock as it starts so.
    if std::env::var_os("HOSTRIX_MACHINE_KVM").is_none() {
        return;
    }
    a_machine(true, 27_210..=27_219).await;
}

async fn a_machine(microvm: bool, ports: std::ops::RangeInclusive<u16>) {
    let Some(image) = std::env::var_os("HOSTRIX_MACHINE_IMAGE") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status();
    assert!(made.unwrap().success());
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();

    let settings = QemuSettings {
        folder: dir.path().join("machines"),
        offers: size(4096, 50_000),
        listen: [127, 0, 0, 1].into(),
        ports,
        emulate: true,
        microvm,
    };
    let folder = settings.folder.clone();
    std::fs::create_dir_all(&folder).unwrap();
    let socket = dir.path().join("machines.sock");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = tokio::spawn(serve(folder.clone(), socket.clone(), stopped));
    let images = Images::new(dir.path().join("images"), Arc::new(Shelf(image.into())));
    let host = QemuHost::new(settings.clone(), images, Arc::new(Served(socket))).unwrap();
    assert_eq!(host.offers().await.unwrap(), size(4096, 50_000));
    println!("{}", host.about());
    if std::env::var_os("HOSTRIX_MACHINE_KVM").is_some() {
        assert!(host.about().ends_with("KVM"), "{}", host.about());
    }

    let id = InstanceId::new();
    let plan = MachinePlan {
        id,
        name: "web-1".into(),
        image: Image {
            name: "debian".into(),
            title: "Debian".into(),
            arch: host.arch(),
            url: "https://example.test/debian.qcow2".into(),
            checksum: Checksum::Listed("https://example.test/SHA256SUMS".into()),
            user: "debian".into(),
            min_memory_mib: 256,
            min_disk_mib: 1024,
        },
        capacity: size(768, 4096),
        keys: vec![public.trim().to_owned()],
        setup: "#!/bin/sh\necho made > /made\n".into(),
    };
    // Twice: once done, it changes nothing.
    host.prepare(&plan).await.unwrap();
    host.prepare(&plan).await.unwrap();
    let w = World {
        host: Arc::new(host),
        id,
        user: "debian",
        key,
    };
    assert_eq!(w.status().await.state, MachineState::Stopped);
    let began = Instant::now();
    w.host.start(id).await.unwrap();
    w.host.start(id).await.unwrap();
    assert_eq!(w.status().await.state, MachineState::Running);
    assert_eq!(w.inside("hostname").await, "web-1");
    println!("SSH after {:?}", began.elapsed());
    w.inside("cloud-init status --wait").await;
    assert_eq!(w.inside("cat /made").await, "made");
    assert_eq!(w.inside("nproc").await, "2");

    // It goes out; what the server keeps for itself does not answer it.
    let private = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = private.local_addr().unwrap().port();
    let gateway = "$(ip route | awk '/default/ {print $3; exit}')";
    let reach = format!(
        "for a in {gateway} 100.127.255.1 127.0.0.1; do timeout 5 bash -c \"echo > /dev/tcp/$a/{port}\" 2>/dev/null && echo reached $a; done; echo end"
    );
    assert_eq!(w.inside(&reach).await, "end");
    // What the server gives to everyone does, by its address.
    let open = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = open.local_addr().unwrap().port();
    let route = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    // Nothing is sent: it says by which address one leaves.
    route.connect("192.0.2.1:9").unwrap();
    let server = route.local_addr().unwrap().ip();
    let reach =
        format!("timeout 10 bash -c 'echo > /dev/tcp/{server}/{port}' && echo reached {server}");
    assert_eq!(w.inside(&reach).await, format!("reached {server}"));
    // The Internet and its names, where the server has them itself.
    if std::env::var_os("HOSTRIX_MACHINE_KVM").is_some() {
        let out = "curl -fsS --max-time 30 -o /dev/null https://deb.debian.org/ && echo out";
        assert_eq!(w.inside(out).await, "out");
    }
    let grown = "df --output=size -BM / | tail -1 | tr -dc 0-9";
    let before: u64 = w.inside(grown).await.parse().unwrap();

    // What it takes, while it works.
    w.inside("nohup sh -c 'timeout 5 yes > /dev/null' > /dev/null 2>&1 &")
        .await;
    let used = w.host.used(id).await.unwrap();
    println!("{used:?}");
    assert!((20.0..400.0).contains(&used.cpu_percent));
    assert!(used.cpu_secs > 1.0 && used.memory_bytes > 100 << 20);
    // The image it was made from is shared: only what it wrote.
    assert!(used.disk_bytes > 10 << 20);

    // Its console says how it started, and asks who comes.
    let console = async || {
        let said = w.host.console(id, 0).await.unwrap().0;
        String::from_utf8_lossy(&said).into_owned()
    };
    assert!(console().await.contains("cloud-init"));
    let before_typing = console().await.matches("Password:").count();
    w.host.type_in(id, b"\nnobody\n").await.unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while console().await.matches("Password:").count() == before_typing {
        assert!(Instant::now() < end, "{}", console().await);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Kept as it is, running.
    w.inside("sync").await;
    w.host.snapshot(id.into(), "running").await.unwrap();
    let twice = w.host.snapshot(id.into(), "running").await.unwrap_err();
    assert_eq!(twice.kind(), ErrorKind::Conflict);
    w.inside("echo lost > /tmp/x; sudo cp /tmp/x /made; sync")
        .await;
    assert_eq!(w.inside("cat /made").await, "lost");

    // Turned off from inside.
    w.inside("sudo systemctl poweroff").await;
    w.until("off", |s| *s == MachineState::TurnedOff).await;
    assert_eq!(w.status().await.state, MachineState::TurnedOff);

    // Larger, it finds its files again.
    w.host.resize(id, &size(1024, 8192)).await.unwrap();
    w.host.start(id).await.unwrap();
    let running = w.host.resize(id, &size(1024, 9000)).await.unwrap_err();
    assert_eq!(running.kind(), ErrorKind::Conflict);
    assert_eq!(w.inside("cat /made").await, "lost");
    w.inside("cloud-init status --wait").await;
    let after: u64 = w.inside(grown).await.parse().unwrap();
    assert!(after > before + 3000, "{before} then {after}");

    // Back to what it was, and as large as it has become since.
    let running = w.host.restore(id.into(), "running").await.unwrap_err();
    assert_eq!(running.kind(), ErrorKind::Conflict);
    w.host.stop(id, 0).await.unwrap();
    w.host.snapshot(id.into(), "stopped").await.unwrap();
    let used = w.host.used(id).await.unwrap();
    assert_eq!((used.memory_bytes, used.cpu_secs), (0, 0.0));
    let unknown = w.host.restore(id.into(), "none").await.unwrap_err();
    assert_eq!(unknown.kind(), ErrorKind::NotFound);
    w.host.restore(id.into(), "running").await.unwrap();
    w.host.forget_snapshot(id.into(), "stopped").await.unwrap();
    w.host.start(id).await.unwrap();
    assert_eq!(w.inside("cat /made").await, "made");
    w.inside("cloud-init status --wait").await;
    let again: u64 = w.inside(grown).await.parse().unwrap();
    assert!(again > before + 3000, "{before} then {again}");
    let taken = w.host.snapshots(id.into()).await.unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].name, "running");
    w.host.forget_snapshot(id.into(), "running").await.unwrap();
    assert_eq!(w.host.snapshots(id.into()).await.unwrap(), []);

    // Killed: it is said, and it starts again.
    let killed = Command::new("pkill")
        .args(["-KILL", "-f", &id.as_uuid().to_string()])
        .status();
    assert!(killed.unwrap().success());
    w.until("crashed", |s| matches!(s, MachineState::Crashed(_)))
        .await;
    w.host.start(id).await.unwrap();
    assert_eq!(w.inside("cat /made").await, "made");

    // So is the end of its network, without which nobody reaches it.
    let network = std::fs::read_to_string(folder.join(id.to_string()).join("net.pid")).unwrap();
    let ended = Command::new("kill").arg(network.trim()).status();
    assert!(ended.unwrap().success());
    w.until("without its network", |s| {
        matches!(s, MachineState::Crashed(_))
    })
    .await;
    w.host.start(id).await.unwrap();
    assert_eq!(w.inside("cat /made").await, "made");

    its_disks(&w, microvm).await;
    from_one_text(&w, &plan, public.trim()).await;

    // The server stops: the machine is shut down properly first.
    stop.send_replace(true);
    service.await.unwrap().unwrap();
    assert_eq!(w.status().await.state, MachineState::Stopped);

    // The server moves: the machine starts on the new one, as it was.
    let moved = dir.path().join("move");
    let copied = |_: &str, from: &Path, to: &Path| Ok(std::fs::copy(from, to).map(drop)?);
    std::fs::write(folder.join("host"), "server").unwrap();
    let gone = take_out(&folder, &moved, &copied).await.unwrap();
    assert_eq!(gone, (vec!["web-1".to_owned()], 1));
    for volume in w.host.volumes().await.unwrap() {
        w.host.plug(id, &[]).await.unwrap();
        w.host.remove_volume(volume.id).await.unwrap();
    }

    w.host.remove(id).await.unwrap();
    w.host.remove(id).await.unwrap();
    assert!(!folder.join(id.to_string()).exists());
    assert_eq!(w.host.machines().await.unwrap(), []);

    // Not even the image it was made from is there.
    let new = dir.path().join("new-server");
    let came = bring_in(&moved, &new, &copied).unwrap();
    assert_eq!((came.here, came.left), (vec!["web-1".into()], vec![]));
    assert_eq!(came.volumes, 1);
    let socket = dir.path().join("new.sock");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = tokio::spawn(serve(new.clone(), socket.clone(), stopped));
    let nowhere = Shelf(dir.path().join("nowhere"));
    let images = Images::new(dir.path().join("no-images"), Arc::new(nowhere));
    let settings = QemuSettings {
        folder: new.clone(),
        ..settings
    };
    let host = QemuHost::new(settings, images, Arc::new(Served(socket))).unwrap();
    let w = World {
        host: Arc::new(host),
        ..w
    };
    w.host.start(id).await.unwrap();
    assert_eq!(w.inside("cat /made").await, "made");
    let holds = "sudo mount /dev/disk/by-id/virtio-data /mnt && cat /mnt/kept";
    assert_eq!(w.inside(holds).await, "kept", "its disk came with it");
    let running = take_out(&new, &moved, &copied).await.unwrap_err();
    assert_eq!(running.kind(), ErrorKind::Conflict);
    stop.send_replace(true);
    service.await.unwrap().unwrap();
    w.host.remove(id).await.unwrap();
}

/// Disks apart: given and taken back while it runs, larger, as they were,
/// and there after a start. One stays.
async fn its_disks(w: &World, microvm: bool) {
    let (host, id) = (&w.host, w.id);
    let volume = |name: &str| Plugged {
        id: ResourceId::new(ResourceKind::Volume),
        name: name.to_owned(),
    };
    let (data, more) = (volume("data"), volume("more"));
    let absent = host.plug(id, std::slice::from_ref(&data)).await;
    assert_eq!(absent.unwrap_err().kind(), ErrorKind::NotFound);
    for volume in [&data, &more] {
        host.make_volume(volume.id, 1024).await.unwrap();
        host.make_volume(volume.id, 1024).await.unwrap();
    }
    let both = [data.clone(), more.clone()];
    // One that takes nothing while it runs says so.
    let plug = async |volumes: &[Plugged]| {
        let done = host.plug(id, volumes).await;
        if !microvm {
            return done.unwrap();
        }
        assert_eq!(done.unwrap_err().kind(), ErrorKind::Conflict);
        host.stop(id, 60).await.unwrap();
        host.plug(id, volumes).await.unwrap();
        host.start(id).await.unwrap();
    };
    plug(&both).await;
    host.plug(id, &both).await.unwrap();
    let seen = "ls /dev/disk/by-id | grep -c -e ^virtio-data$ -e ^virtio-more$";
    let until = async |wanted: &str| {
        let end = Instant::now() + Duration::from_secs(60);
        while w.inside(seen).await != wanted {
            assert!(Instant::now() < end, "never {wanted}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    until("2").await;
    let write = "sudo mkfs.ext4 -q /dev/disk/by-id/virtio-data && \
                 sudo mount /dev/disk/by-id/virtio-data /mnt && \
                 echo kept | sudo tee /mnt/kept && sync";
    assert_eq!(w.inside(write).await, "kept");
    let has = host.remove_volume(data.id).await.unwrap_err();
    assert_eq!(has.kind(), ErrorKind::Conflict);

    // Larger, and kept as it is, under a machine that runs.
    host.grow_volume(data.id, 2048).await.unwrap();
    let bytes = "sudo blockdev --getsize64 /dev/disk/by-id/virtio-data";
    assert_eq!(w.inside(bytes).await, (2048_u64 << 20).to_string());
    host.snapshot(data.id, "full").await.unwrap();
    assert_eq!(host.snapshots(id.into()).await.unwrap(), []);
    w.inside("sudo rm /mnt/kept; sync; sudo umount /mnt").await;
    let runs = host.restore(data.id, "full").await.unwrap_err();
    assert_eq!(runs.kind(), ErrorKind::Conflict);

    plug(std::slice::from_ref(&more)).await;
    until("1").await;
    host.restore(data.id, "full").await.unwrap();
    host.forget_snapshot(data.id, "full").await.unwrap();
    plug(&both).await;
    until("2").await;
    let read = "sudo mount /dev/disk/by-id/virtio-data /mnt && cat /mnt/kept";
    assert_eq!(w.inside(read).await, "kept");
    assert_eq!(w.inside(bytes).await, (2048_u64 << 20).to_string());

    // It starts with them; without one, the other is still there.
    w.inside("sudo umount /mnt").await;
    host.stop(id, 60).await.unwrap();
    host.plug(id, std::slice::from_ref(&data)).await.unwrap();
    host.remove_volume(more.id).await.unwrap();
    host.start(id).await.unwrap();
    until("1").await;
    assert_eq!(w.inside(read).await, "kept");
    let there = host.volumes().await.unwrap();
    assert_eq!(there.len(), 1);
    assert_eq!((there[0].size_mib, there[0].machine), (2048, Some(id)));
    copied_and_put_back(w, &data).await;
}

/// The disk of a machine and one apart, read out while it writes in them,
/// then put back once changed, or lost.
async fn copied_and_put_back(w: &World, data: &Plugged) {
    let (host, id) = (&w.host, w.id);
    let there = "echo here | sudo tee /root/before /mnt/before; sync; \
                 sudo sh -c 'while true; do head -c 8M /dev/urandom > /mnt/noise; \
                 head -c 8M /dev/urandom > /root/noise; sync; done' > /dev/null 2>&1 &";
    w.inside(there).await;
    let dir = tempfile::tempdir().unwrap();
    let all: [(&str, ResourceId); 2] = [("machine", id.into()), ("disk", data.id)];
    for (name, of) in all {
        let to = dir.path().join(name);
        std::fs::create_dir(&to).unwrap();
        host.snapshot(of, "copied").await.unwrap();
        host.copy_out(of, "copied", &to).await.unwrap();
        host.forget_snapshot(of, "copied").await.unwrap();
        assert!(to.join(COPY_DISK).is_file());
    }
    let (machine, disk) = (dir.path().join("machine"), dir.path().join("disk"));
    let runs = host.copy_in(id.into(), &machine).await.unwrap_err();
    assert_eq!(runs.kind(), ErrorKind::Conflict);
    w.inside("sudo rm /root/before /mnt/before; sync").await;
    host.stop(id, 0).await.unwrap();
    // One changed, the other lost.
    host.copy_in(id.into(), &machine).await.unwrap();
    host.plug(id, &[]).await.unwrap();
    host.remove_volume(data.id).await.unwrap();
    host.copy_in(data.id, &disk).await.unwrap();
    host.plug(id, std::slice::from_ref(data)).await.unwrap();
    host.start(id).await.unwrap();
    let read = "sudo cat /root/before; sudo mount /dev/disk/by-id/virtio-data /mnt; \
                cat /mnt/before /mnt/kept";
    assert_eq!(w.inside(read).await, "here\nhere\nkept");
}

/// The text a provider of servers is given, read by a real cloud-init: the
/// user of the image and its key, and what the owner asked for beside.
async fn from_one_text(beside: &World, plan: &MachinePlan, key: &str) {
    let id = InstanceId::new();
    let mut theirs = MachinePlan {
        id,
        name: "theirs".into(),
        keys: vec![key.to_owned()],
        setup: "#cloud-config\nusers:\n  - name: second\nruncmd:\n  - echo été > /made\n".into(),
        ..plan.clone()
    };
    theirs.image.user = "visitor".into();
    let given = MachinePlan {
        name: "not-this-one".into(),
        keys: Vec::new(),
        setup: user_data(&theirs),
        ..theirs
    };
    let w = World {
        host: Arc::clone(&beside.host),
        id,
        user: "visitor",
        key: beside.key.clone(),
    };
    w.host.prepare(&given).await.unwrap();
    w.host.start(id).await.unwrap();
    assert_eq!(w.inside("sudo id -u").await, "0");
    w.inside("cloud-init status --wait").await;
    assert_eq!(w.inside("cat /made").await, "été");
    assert_eq!(w.inside("hostname").await, "theirs");
    assert_ne!(w.inside("id -u second").await, "", "both users are there");
    w.host.remove(id).await.unwrap();
}
