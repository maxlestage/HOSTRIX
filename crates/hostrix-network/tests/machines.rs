//! Two real machines on a private network, run by QEMU: one that is in it
//! from its first start, one that is plugged while it runs.
//!
//! Only with `HOSTRIX_MACHINE_IMAGE`, the file of a cloud image (qcow2), and
//! `HOSTRIX_MACHINE_USER`, whom its keys open (`debian`); QEMU, passt and
//! ssh are to be there.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hostrix_compute::catalog::Catalog;
use hostrix_compute::images::Images;
use hostrix_compute::launcher::{Served, serve};
use hostrix_compute::qemu::{QemuHost, QemuSettings};
use hostrix_compute::{Compute, NewMachine};
use hostrix_contracts::cloud::{
    Behind, Capacity, Checksum, Entrance, Hypervisor, Image, MachineSpec, NetworkSpec, Protocol,
    Resource, ResourceId, ResourceKind, ResourceStore as _, SecurityRule, With,
};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_dependency::install::Fetch;
use hostrix_network::private::{Join, Networks};
use hostrix_testkit::MemoryResources;
use tokio::io::AsyncReadExt;

#[derive(Debug)]
struct Shelf(PathBuf);

#[async_trait]
impl Fetch for Shelf {
    async fn text(&self, _url: &str) -> HostrixResult<String> {
        let out = Command::new("sha256sum").arg(&self.0).output().unwrap();
        let sum = String::from_utf8(out.stdout).unwrap();
        Ok(format!("{}  image.qcow2\n", &sum[..64]))
    }

    async fn download(&self, _url: &str, dest: &Path) -> HostrixResult<()> {
        std::fs::copy(&self.0, dest)?;
        Ok(())
    }
}

fn key() -> String {
    ResourceId::new(ResourceKind::Network).to_string()
}

struct World {
    store: Arc<MemoryResources>,
    key: PathBuf,
    user: String,
}

impl World {
    /// What `command` says inside, once SSH answers.
    async fn inside(&self, machine: &Resource, command: &str) -> String {
        let end = Instant::now() + Duration::from_secs(400);
        loop {
            let now = self.store.get(machine.id).await.unwrap();
            let spec: MachineSpec = now.spec().unwrap();
            if let Some(ssh) = spec.seen.ssh.filter(|_| spec.seen.running) {
                let (address, port) = ssh.rsplit_once(':').unwrap();
                let out = tokio::process::Command::new("ssh")
                    .args(["-i", self.key.to_str().unwrap(), "-p", port])
                    .args(["-o", "StrictHostKeyChecking=no"])
                    .args(["-o", "UserKnownHostsFile=/dev/null"])
                    .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
                    .arg(format!("{}@{address}", self.user))
                    .arg(command)
                    .output()
                    .await
                    .unwrap();
                if out.status.code() != Some(255) {
                    return String::from_utf8(out.stdout).unwrap().trim().to_owned();
                }
            }
            assert!(Instant::now() < end, "no SSH: {:?}", spec.seen.note);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// `command` says `wanted`, in a while.
    async fn becomes(&self, machine: &Resource, command: &str, wanted: &str) {
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            let said = self.inside(machine, command).await;
            if said == wanted {
                return;
            }
            if Instant::now() > end {
                let about = "ip -br a; ip r; cat /etc/resolv.conf; ls /etc/netplan \
                             /etc/NetworkManager/system-connections; cloud-init status --long; \
                             sudo cloud-init schema --system; nmcli device show private; \
                             ls /etc/NetworkManager/conf.d";
                let about = self.inside(machine, about).await;
                panic!("{command}: `{said}`\n{about}");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

/// `0` when `address` answers. Ubuntu comes without `ping`: python, that
/// cloud-init needs, does the same.
fn ping(address: &str) -> String {
    let same = format!(
        "import socket as s; k = s.socket(s.AF_INET, s.SOCK_RAW, s.IPPROTO_ICMP); \
         k.settimeout(5); k.sendto(bytes([8, 0, 247, 255, 0, 0, 0, 0]), (\"{address}\", 0)); \
         k.recv(99)"
    );
    format!(
        "if command -v ping >/dev/null; then ping -c 2 -W 5 {address} >/dev/null; \
         else sudo python3 -c '{same}' 2>/dev/null; fi; echo $?"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn two_real_machines() {
    let Some(image) = std::env::var_os("HOSTRIX_MACHINE_IMAGE") else {
        return;
    };
    let user = std::env::var("HOSTRIX_MACHINE_USER").unwrap_or("debian".into());
    let dir = tempfile::tempdir().unwrap();
    let ssh = dir.path().join("key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&ssh)
        .status();
    assert!(made.unwrap().success());
    let public = std::fs::read_to_string(ssh.with_extension("pub")).unwrap();
    let size = |machines: u64| Capacity {
        cpu_millis: 2000 * machines,
        memory_mib: 1024 * machines,
        disk_mib: 12_288 * machines,
        gpus: 0,
    };
    let settings = QemuSettings {
        folder: dir.path().join("machines"),
        offers: size(2),
        listen: [127, 0, 0, 1].into(),
        ports: 27_230..=27_239,
        emulate: true,
        microvm: false,
    };
    let folder = settings.folder.clone();
    std::fs::create_dir_all(&folder).unwrap();
    let socket = dir.path().join("machines.sock");
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = tokio::spawn(serve(folder, socket.clone(), stopped));
    let images = Images::new(dir.path().join("images"), Arc::new(Shelf(image.into())));
    let host: Arc<dyn Hypervisor> =
        Arc::new(QemuHost::new(settings, images, Arc::new(Served(socket))).unwrap());
    let catalog = Catalog::default().with(Image {
        name: "tried".into(),
        title: "Tried".into(),
        arch: host.arch(),
        url: "https://example.test/image.qcow2".into(),
        checksum: Checksum::Listed("https://example.test/SHA256SUMS".into()),
        user: user.clone(),
        min_memory_mib: 256,
        min_disk_mib: 1024,
    });
    let store = Arc::new(MemoryResources::new(Arc::new(ManualClock::default())));
    let hosts = || [("here".to_owned(), Arc::clone(&host))];
    let compute = Compute::new(store.clone(), hosts(), catalog.unwrap());
    let openings = vec!["127.0.0.1".parse().unwrap()];
    let networks = Networks::open(store.clone(), hosts(), openings);
    let (end, ended) = tokio::sync::watch::channel(false);
    let looking = tokio::spawn(compute.clone().run(ended.clone()));
    let carrying = tokio::spawn(networks.clone().run(ended.clone()));

    let mut machines = Vec::new();
    for name in ["web", "db"] {
        let new = NewMachine {
            name: name.into(),
            image: "tried".into(),
            capacity: size(1),
            keys: vec![public.trim().to_owned()],
            ..NewMachine::default()
        };
        machines.push(compute.create(key(), None, new).await.unwrap().resource);
    }
    let range = "10.0.0.0/16".parse().unwrap();
    let made = networks.create(key(), None, None, "office", range).await;
    let office = made.unwrap().resource;
    let (web, db) = (&machines[0], &machines[1]);
    let join = async |machine| {
        let how = Join::default();
        let done = networks.join(key(), None, &office, machine, how).await;
        done.unwrap();
    };
    join(web).await;
    let w = World {
        store,
        key: ssh,
        user,
    };
    let began = Instant::now();
    let address = "ip -4 -br addr show private | awk '{print $3}'";
    w.becomes(web, address, "10.0.0.2/24").await;
    println!("the first has its address after {:?}", began.elapsed());

    // The other one runs, its card unplugged; then plugged.
    assert_eq!(w.inside(db, address).await, "");
    join(db).await;
    let began = Instant::now();
    w.becomes(db, address, "10.0.0.3/24").await;
    println!("the second was plugged in {:?}", began.elapsed());

    // By its address, by its name; and still the Internet by the other card.
    let ssh = |to: &str| {
        format!("timeout 10 bash -c 'read -r a < /dev/tcp/{to}/22; echo ${{a:0:7}}' 2>/dev/null")
    };
    w.becomes(web, &ssh("10.0.0.3"), "SSH-2.0").await;
    w.becomes(web, &ping("10.0.0.1"), "0").await;
    let way = "ip route get 9.9.9.9 | grep -o 'dev [a-z0-9]*'";
    w.becomes(web, way, "dev public").await;
    let named = "getent ahostsv4 db.internal | awk 'NR==1 {print $1}'";
    w.becomes(web, named, "10.0.0.3").await;
    w.becomes(db, &ssh("web.internal"), "SSH-2.0").await;
    let speed = "dd if=/dev/zero bs=1M count=64 2>/dev/null | timeout 60 \
                 bash -c 'cat > /dev/tcp/10.0.0.3/9000'";
    let sink = "sudo timeout 90 python3 -c 'import socket\n\
                s=socket.create_server((\"10.0.0.3\",9000)); c,_=s.accept(); n=0\n\
                while (b:=c.recv(65536)): n+=len(b)\n\
                print(n)'";
    let (heard, ()) = tokio::join!(w.inside(db, sink), async {
        tokio::time::sleep(Duration::from_secs(8)).await;
        let began = Instant::now();
        w.inside(web, speed).await;
        let took = began.elapsed();
        println!("64 MiB in {took:?}, SSH included");
    });
    assert_eq!(heard, "67108864");

    // From outside: SSH answers at an entrance.
    let now = w.store.get(office.id).await.unwrap();
    let mut spec: NetworkSpec = now.spec().unwrap();
    let listen: std::net::SocketAddr = ([127, 0, 0, 1], 27_240).into();
    spec.plan.entrances = vec![Entrance {
        name: "ssh".into(),
        listen,
        protocol: Protocol::Tcp,
        to: Behind::Machine(db.id),
        port: 22,
        from: vec![],
    }];
    let changed = networks.change(key(), None, &now, None, spec.plan).await;
    changed.unwrap();
    let mut said = [0; 7];
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Ok(mut stream) = tokio::net::TcpStream::connect(listen).await else {
            continue;
        };
        let read = tokio::time::timeout(Duration::from_secs(20), stream.read_exact(&mut said));
        if matches!(read.await, Ok(Ok(_))) {
            break;
        }
    }
    assert_eq!(
        &said,
        b"SSH-2.0",
        "{:?}",
        networks.entrance(office.id, "ssh")
    );

    // The rules, at once; the plan that is not of this network is refused.
    let now = w.store.get(office.id).await.unwrap();
    let mut spec: NetworkSpec = now.spec().unwrap();
    spec.plan.entrances.clear();
    spec.plan.groups[0].inbound = vec![SecurityRule {
        protocol: Protocol::Icmp,
        ports: None,
        with: With::Any,
    }];
    let changed = networks.change(key(), None, &now, None, spec.plan).await;
    changed.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(w.inside(web, &ssh("10.0.0.3")).await, "");
    let ping = &ping("10.0.0.3");
    assert_eq!(w.inside(web, ping).await, "0");

    // hostrixd ends, and starts again.
    end.send_replace(true);
    looking.await.unwrap();
    carrying.await.unwrap();
    drop(networks);
    assert_ne!(w.inside(web, ping).await, "0");
    let networks = Networks::new(w.store.clone(), hosts());
    networks.settle().await.unwrap();
    assert_eq!(w.inside(web, ping).await, "0");

    // Out of the network.
    networks.leave(key(), None, &office, db.id).await.unwrap();
    networks.settle().await.unwrap();
    w.becomes(db, address, "").await;
    stop.send_replace(true);
    service.await.unwrap().unwrap();
}
