//! The private networks, seen from the machines: each has a real TCP/IP
//! stack at the end of its card.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use boringtun::noise::{Tunn, TunnResult};
use boringtun::x25519::{PublicKey, StaticSecret};
use hostrix_compute::catalog::Catalog;
use hostrix_compute::simulated::{SimulatedCard, SimulatedHost};
use hostrix_compute::{Ask, Compute, NewMachine};
use hostrix_contracts::cloud::{
    Behind, Capacity, Entrance, Hypervisor, Ipv4Net, Link, Name, NetworkPlan, NetworkRoute,
    NetworkSpec, NewResource, Opening, Operation, Protocol, Resource, ResourceId, ResourceKind,
    ResourceStore, SecurityGroup, SecurityRule, Subnet, VpnKey, private_mac,
};
use hostrix_contracts::prelude::*;
use hostrix_core::clock::ManualClock;
use hostrix_network::private::{Join, Networks, NewPeer, VpnSettings};
use hostrix_testkit::MemoryResources;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, icmp, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, Icmpv4Packet, Icmpv4Repr, IpAddress, IpCidr, Ipv4Cidr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The card of a machine, as its system drives it.
struct Card(SimulatedCard);
struct Received(Vec<u8>);
struct Sending<'a>(&'a SimulatedCard);

impl RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Sending<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, f: F) -> R {
        let mut frame = vec![0; length];
        let done = f(&mut frame);
        let _ = self.0.sends.send(frame);
        done
    }
}

impl Device for Card {
    type RxToken<'a> = Received;
    type TxToken<'a> = Sending<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Received, Sending<'_>)> {
        let frame = self.0.receives.try_recv().ok()?;
        Some((Received(frame), Sending(&self.0)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Sending<'_>> {
        Some(Sending(&self.0))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut about = DeviceCapabilities::default();
        about.medium = Medium::Ethernet;
        about.max_transmission_unit = 1514;
        about
    }
}

/// The system of a machine: its card, and what it opened.
struct Guest {
    card: Card,
    network: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    address: Option<Ipv4Addr>,
    dns: Vec<Ipv4Addr>,
}

impl Guest {
    fn new(card: SimulatedCard, mac: [u8; 6]) -> Self {
        let mut card = Card(card);
        let config = Config::new(EthernetAddress(mac).into());
        let network = Interface::new(config, &mut card, Instant::now());
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(dhcpv4::Socket::new());
        Self {
            card,
            network,
            sockets,
            dhcp,
            address: None,
            dns: Vec::new(),
        }
    }

    fn poll(&mut self) {
        self.network
            .poll(Instant::now(), &mut self.card, &mut self.sockets);
        let event = self.sockets.get_mut::<dhcpv4::Socket<'_>>(self.dhcp).poll();
        match event {
            Some(dhcpv4::Event::Configured(given)) => {
                assert_eq!(given.router, None, "the way out is the other card");
                self.dns = given.dns_servers.to_vec();
                let (address, router) = (given.address, given.server.identifier);
                self.set(address, router);
            }
            Some(dhcpv4::Event::Deconfigured) => self.address = None,
            None => {}
        }
    }

    fn set(&mut self, address: Ipv4Cidr, router: Ipv4Addr) {
        self.address = Some(address.address());
        self.network.update_ip_addrs(|all| {
            all.clear();
            all.push(IpCidr::Ipv4(address)).unwrap();
        });
        let routes = self.network.routes_mut();
        routes.add_default_ipv4_route(router).unwrap();
    }

    fn listen(&mut self, port: u16) -> SocketHandle {
        let buffer = || tcp::SocketBuffer::new(vec![0; 4096]);
        let mut socket = tcp::Socket::new(buffer(), buffer());
        socket.listen(port).unwrap();
        self.sockets.add(socket)
    }

    fn open(&mut self, to: Ipv4Addr, port: u16, from: u16) -> SocketHandle {
        let buffer = || tcp::SocketBuffer::new(vec![0; 4096]);
        let handle = self.sockets.add(tcp::Socket::new(buffer(), buffer()));
        let context = self.network.context();
        let socket = self.sockets.get_mut::<tcp::Socket<'_>>(handle);
        socket.connect(context, (to, port), from).unwrap();
        handle
    }

    fn tcp(&mut self, handle: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut(handle)
    }

    fn udp(&mut self, port: u16) -> SocketHandle {
        let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 8192]);
        let mut socket = udp::Socket::new(buffer(), buffer());
        socket.bind(port).unwrap();
        self.sockets.add(socket)
    }

    fn says(&mut self, handle: SocketHandle, to: Ipv4Addr, port: u16, what: &[u8]) {
        let socket = self.sockets.get_mut::<udp::Socket<'_>>(handle);
        socket.send_slice(what, (to, port)).unwrap();
    }

    fn hears(&mut self, handle: SocketHandle) -> Option<Vec<u8>> {
        let socket = self.sockets.get_mut::<udp::Socket<'_>>(handle);
        socket.recv().ok().map(|(what, _)| what.to_vec())
    }
}

/// Polls the machines until `done`; false: never, for `for_ms`.
async fn until(
    guests: &mut [Guest],
    for_ms: u64,
    mut done: impl FnMut(&mut [Guest]) -> bool,
) -> bool {
    for _ in 0..for_ms {
        for guest in guests.iter_mut() {
            guest.poll();
        }
        if done(guests) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    false
}

const SOON: u64 = 5000;
/// Beyond the second between two « who has this address? » of a machine.
const NEVER: u64 = 1500;

struct World {
    store: Arc<MemoryResources>,
    host: SimulatedHost,
    compute: Compute,
    networks: Networks,
}

fn asking(servers: Vec<SocketAddr>, openings: Vec<Opening>) -> World {
    let store = Arc::new(MemoryResources::new(Arc::new(ManualClock::default())));
    let host = SimulatedHost::new(Capacity {
        cpu_millis: 64_000,
        memory_mib: 65_536,
        disk_mib: 1_048_576,
        gpus: 0,
    });
    let hosts = || {
        let one: Arc<dyn Hypervisor> = Arc::new(host.clone());
        [("here".to_owned(), one)]
    };
    World {
        compute: Compute::new(store.clone(), hosts(), Catalog::default()),
        networks: Networks::asking(store.clone(), hosts(), servers, openings),
        host,
        store,
    }
}

fn world() -> World {
    asking(Vec::new(), Vec::new())
}

fn key() -> String {
    ResourceId::new(ResourceKind::Network).to_string()
}

fn instance(machine: &Resource) -> InstanceId {
    InstanceId::from_uuid(*machine.id.as_uuid())
}

impl World {
    async fn organization(&self, name: &str) -> OrganizationId {
        let new = NewResource::new(ResourceKind::Organization, name);
        let made = self.store.apply(&Operation::create(key(), new)).await;
        OrganizationId::from_uuid(*made.unwrap().resource.id.as_uuid())
    }

    async fn network(&self, of: OrganizationId, name: &str, range: &str) -> Resource {
        let made = self
            .networks
            .create(key(), None, Some(of), name, range.parse().unwrap());
        made.await.unwrap().resource
    }

    /// Machines of these names that run.
    async fn machines(&self, of: OrganizationId, names: &[&str]) -> Vec<Resource> {
        let mut made = Vec::new();
        for name in names {
            let new = NewMachine {
                organization: Some(of),
                name: (*name).to_owned(),
                image: "debian-13".into(),
                capacity: Capacity {
                    cpu_millis: 1000,
                    memory_mib: 1024,
                    disk_mib: 10_240,
                    gpus: 0,
                },
                ..NewMachine::default()
            };
            made.push(
                self.compute
                    .create(key(), None, new)
                    .await
                    .unwrap()
                    .resource,
            );
        }
        self.compute.settle().await.unwrap();
        made
    }

    async fn now(&self, network: &Resource) -> (Resource, NetworkSpec) {
        let now = self.store.get(network.id).await.unwrap();
        let spec = now.spec().unwrap();
        (now, spec)
    }

    async fn join(&self, network: &Resource, machine: &Resource, how: Join) -> Ipv4Addr {
        let done = self.networks.join(key(), None, network, machine, how).await;
        let spec: NetworkSpec = done.unwrap().resource.spec().unwrap();
        let member = spec.members.iter().find(|m| m.id == machine.id);
        member.unwrap().address
    }

    /// The machines, in the network, with the address they asked for.
    async fn inside(&self, network: &Resource, machines: &[Resource]) -> Vec<Guest> {
        for machine in machines {
            self.join(network, machine, Join::default()).await;
        }
        self.guests(machines).await
    }

    async fn guests(&self, machines: &[Resource]) -> Vec<Guest> {
        self.networks.settle().await.unwrap();
        let mut guests: Vec<Guest> = Vec::new();
        for machine in machines {
            assert_eq!(self.networks.plugged(machine.id), Ok(()));
            let id = instance(machine);
            guests.push(Guest::new(self.host.card(id).unwrap(), private_mac(id)));
        }
        let all = |guests: &mut [Guest]| guests.iter().all(|g| g.address.is_some());
        assert!(until(&mut guests, SOON, all).await, "no address given");
        guests
    }

    async fn plan(&self, network: &Resource, change: impl FnOnce(&mut NetworkPlan)) {
        let (now, spec) = self.now(network).await;
        let mut plan = spec.plan;
        change(&mut plan);
        let done = self.networks.change(key(), None, &now, None, plan).await;
        done.unwrap();
        self.networks.settle().await.unwrap();
    }
}

fn rule(protocol: Protocol, ports: &str, with: &str) -> SecurityRule {
    SecurityRule {
        protocol,
        ports: (!ports.is_empty()).then(|| ports.parse().unwrap()),
        with: with.parse().unwrap(),
    }
}

fn group(name: &str, inbound: Vec<SecurityRule>) -> SecurityGroup {
    SecurityGroup {
        name: name.into(),
        inbound,
        outbound: vec![rule(Protocol::Any, "", "any")],
    }
}

/// Whether `from` opens a connection to `port` of `to`, by their number.
async fn opens(guests: &mut [Guest], from: usize, to: usize, port: u16, by: u16) -> bool {
    let address = guests[to].address.unwrap();
    let there = guests[to].listen(port);
    let here = guests[from].open(address, port, by);
    let done = until(guests, NEVER, |guests| guests[from].tcp(here).may_send()).await;
    guests[to].tcp(there).abort();
    guests[from].tcp(here).abort();
    until(guests, 5, |_| false).await;
    done
}

#[tokio::test(flavor = "multi_thread")]
async fn machines_find_and_reach_each_other() {
    let world = world();
    let of = world.organization("acme").await;
    let network = world.network(of, "office", "10.1.0.0/16").await;
    let machines = world.machines(of, &["web", "db"]).await;
    let mut guests = world.inside(&network, &machines).await;
    assert_eq!(guests[0].address, Some([10, 1, 0, 2].into()));
    assert_eq!(guests[1].address, Some([10, 1, 0, 3].into()));
    assert_eq!(guests[0].dns, [Ipv4Addr::from([10, 1, 0, 1])]);

    // A connection, both ways.
    let there = guests[1].listen(5432);
    let here = guests[0].open([10, 1, 0, 3].into(), 5432, 40_000);
    let open = until(&mut guests, SOON, |g| g[0].tcp(here).may_send()).await;
    assert!(open);
    guests[0].tcp(here).send_slice(b"select 1").unwrap();
    let heard = until(&mut guests, SOON, |g| {
        let socket = g[1].tcp(there);
        let mut what = [0; 8];
        socket.can_recv() && socket.recv_slice(&mut what) == Ok(8) && what == *b"select 1"
    });
    assert!(heard.await);
    guests[1].tcp(there).send_slice(b"1").unwrap();
    assert!(until(&mut guests, SOON, |g| g[0].tcp(here).can_recv()).await);

    // The router, that answers `ping`.
    let buffer = || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0; 256]);
    let mut ping = icmp::Socket::new(buffer(), buffer());
    ping.bind(icmp::Endpoint::Ident(7)).unwrap();
    let echo = Icmpv4Repr::EchoRequest {
        ident: 7,
        seq_no: 1,
        data: b"there?",
    };
    let router = IpAddress::Ipv4([10, 1, 0, 1].into());
    let payload = ping.send(echo.buffer_len(), router).unwrap();
    echo.emit(
        &mut Icmpv4Packet::new_unchecked(payload),
        &smoltcp::phy::ChecksumCapabilities::default(),
    );
    let ping = guests[0].sockets.add(ping);
    let answered = until(&mut guests, SOON, |g| {
        g[0].sockets.get_mut::<icmp::Socket<'_>>(ping).can_recv()
    });
    assert!(answered.await);

    // hostrixd starts again: the connection goes on.
    let host: Arc<dyn Hypervisor> = Arc::new(world.host.clone());
    let again = Networks::asking(
        world.store.clone(),
        [("here".to_owned(), host)],
        vec![],
        vec![],
    );
    drop(world.networks);
    again.settle().await.unwrap();
    for (guest, machine) in guests.iter_mut().zip(&machines) {
        guest.card = Card(world.host.card(instance(machine)).unwrap());
    }
    guests[1].tcp(there).send_slice(b"2").unwrap();
    let mut what = [0; 2];
    let heard = until(&mut guests, SOON, |g| {
        g[0].tcp(here).recv_queue() == 2 && g[0].tcp(here).recv_slice(&mut what) == Ok(2)
    });
    assert!(heard.await);
    assert_eq!(what, *b"12");
}

/// A question about a name, as a machine asks it.
fn asks(name: &str, kind: u16) -> Vec<u8> {
    let mut asked = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        asked.push(u8::try_from(label.len()).unwrap());
        asked.extend(label.as_bytes());
    }
    asked.push(0);
    asked.extend(kind.to_be_bytes());
    asked.extend([0, 1]);
    asked
}

#[tokio::test(flavor = "multi_thread")]
async fn names_are_answered() {
    // Who knows the outside: it says 192.0.2.7 for everything.
    let outside = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let world = asking(vec![outside.local_addr().unwrap()], vec![]);
    tokio::spawn(async move {
        let mut asked = [0; 512];
        loop {
            let (length, from) = outside.recv_from(&mut asked).await.unwrap();
            let mut answer = asked[..length].to_vec();
            answer[2] = 0x81;
            answer[7] = 1;
            answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 30, 0, 4, 192, 0, 2, 7]);
            outside.send_to(&answer, from).await.unwrap();
        }
    });
    let of = world.organization("acme").await;
    let network = world.network(of, "office", "10.1.0.0/16").await;
    let machines = world.machines(of, &["web", "db"]).await;
    let mut guests = world.inside(&network, &machines).await;
    let socket = guests[0].udp(5000);
    for (name, kind, code, address) in [
        ("db.internal", 1, 0, Some([10, 1, 0, 3])),
        ("DB.office.Internal", 1, 0, Some([10, 1, 0, 3])),
        ("web.internal", 28, 0, None),
        ("nobody.internal", 1, 3, None),
        ("internal", 1, 3, None),
        ("example.org", 1, 0, Some([192, 0, 2, 7])),
        ("myinternal", 1, 0, Some([192, 0, 2, 7])),
    ] {
        guests[0].says(socket, [10, 1, 0, 1].into(), 53, &asks(name, kind));
        let mut answer = Vec::new();
        let heard = until(&mut guests, SOON, |g| {
            g[0].hears(socket).map(|what| answer = what).is_some()
        });
        assert!(heard.await, "{name}: no answer");
        assert_eq!(answer[..2], [0x12, 0x34]);
        assert_eq!(answer[3] & 15, code, "{name}");
        match address {
            Some(address) => assert!(answer.ends_with(&address), "{name}: {answer:?}"),
            None => assert_eq!(answer[7], 0, "{name}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_is_let_through_passes() {
    let world = world();
    let of = world.organization("acme").await;
    let network = world.network(of, "shop", "10.2.0.0/16").await;
    world
        .plan(&network, |plan| {
            plan.subnets.push(Subnet {
                name: "data".into(),
                range: "10.2.1.0/24".parse().unwrap(),
            });
            plan.groups = vec![
                group("default", vec![]),
                group("web", vec![rule(Protocol::Tcp, "80", "any")]),
                group("data", vec![rule(Protocol::Tcp, "5432-5433", "group:web")]),
            ];
        })
        .await;
    let machines = world.machines(of, &["web", "db", "other"]).await;
    for (machine, subnet, groups) in [
        (&machines[0], "main", vec!["web"]),
        (&machines[1], "data", vec!["data"]),
        (&machines[2], "main", vec![]),
    ] {
        let how = Join {
            subnet: Some(subnet.into()),
            address: None,
            groups: Some(groups.into_iter().map(str::to_owned).collect()),
        };
        world.join(&network, machine, how).await;
    }
    let mut guests = world.guests(&machines).await;
    let (web, db, other) = (0, 1, 2);
    assert_eq!(guests[db].address, Some([10, 2, 1, 2].into()));
    assert!(opens(&mut guests, web, db, 5432, 1001).await);
    assert!(opens(&mut guests, web, db, 5433, 1002).await);
    assert!(!opens(&mut guests, web, db, 5434, 1003).await);
    assert!(!opens(&mut guests, other, db, 5432, 1004).await);
    assert!(opens(&mut guests, other, web, 80, 1005).await);
    assert!(!opens(&mut guests, db, other, 22, 1006).await);

    // It is told why.
    let (now, _) = world.now(&network).await;
    let check = async |from: usize, to: &str, port| {
        let from = machines[from].id;
        let networks = &world.networks;
        let said = networks.check(&now, from, to, Protocol::Tcp, Some(port));
        said.await.unwrap()
    };
    assert_eq!(check(web, "db", 5432).await, Ok(()));
    let why = check(other, "10.2.1.2", 5432).await.unwrap_err();
    assert!(why.contains("inbound") && why.contains("data"), "{why}");
    assert!(
        check(web, "10.2.7.7", 80)
            .await
            .unwrap_err()
            .contains("nobody")
    );

    // UDP: only the answers come back.
    world
        .plan(&network, |plan| {
            plan.groups[2].inbound = vec![rule(Protocol::Udp, "53", "10.2.0.0/24")];
        })
        .await;
    let (here, there) = (guests[web].udp(6000), guests[db].udp(53));
    let (web_at, db_at) = ([10, 2, 0, 2].into(), [10, 2, 1, 2].into());
    guests[db].says(there, web_at, 6000, b"unasked");
    assert!(!until(&mut guests, NEVER, |g| g[web].hears(here).is_some()).await);
    guests[web].says(here, db_at, 53, b"asked");
    assert!(until(&mut guests, SOON, |g| g[db].hears(there).is_some()).await);
    guests[db].says(there, web_at, 6000, b"answered");
    assert!(until(&mut guests, SOON, |g| g[web].hears(here).is_some()).await);

    // What is no longer allowed stops, what was open included.
    world
        .plan(&network, |plan| {
            plan.groups[2].inbound = vec![rule(Protocol::Tcp, "5432", "group:web")];
        })
        .await;
    let there = guests[db].listen(5432);
    let here = guests[web].open(db_at, 5432, 2000);
    assert!(until(&mut guests, SOON, |g| g[web].tcp(here).may_send()).await);
    world
        .plan(&network, |plan| plan.groups[2].inbound.clear())
        .await;
    guests[web].tcp(here).send_slice(b"still?").unwrap();
    assert!(!until(&mut guests, NEVER, |g| g[db].tcp(there).can_recv()).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_networks_never_meet() {
    let world = world();
    let (one, two) = (
        world.organization("acme").await,
        world.organization("evil").await,
    );
    // The same addresses, on purpose.
    let mine = world.network(one, "office", "10.1.0.0/24").await;
    let theirs = world.network(two, "office", "10.1.0.0/24").await;
    let ours = world.machines(one, &["web", "db"]).await;
    let other = world.machines(two, &["spy", "bait"]).await;
    // Not in the network of someone else.
    let refused = world
        .networks
        .join(key(), None, &mine, &other[0], Join::default())
        .await;
    assert!(matches!(refused, Err(HostrixError::NotFound { .. })));
    let mut guests = world.inside(&mine, &ours).await;
    guests.extend(world.inside(&theirs, &other).await);
    assert_eq!(guests[1].address, guests[3].address);
    // The spy looks for the address of `db`: it finds its own neighbour.
    let (db, bait) = (guests[1].listen(80), guests[3].listen(80));
    let here = guests[2].open([10, 1, 0, 3].into(), 80, 1000);
    assert!(until(&mut guests, SOON, |g| g[2].tcp(here).may_send()).await);
    assert!(guests[3].tcp(bait).is_active());
    assert!(!guests[1].tcp(db).is_active());

    // It takes the address of `web` in its own frames, or its card: nothing.
    let address = "10.1.0.77/24".parse().unwrap();
    guests[2].set(address, [10, 1, 0, 1].into());
    let here = guests[2].open([10, 1, 0, 3].into(), 80, 1001);
    guests[3].listen(80);
    assert!(!until(&mut guests, NEVER, |g| g[2].tcp(here).may_send()).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_given_once_and_comes_back() {
    let world = world();
    let of = world.organization("acme").await;
    let network = world.network(of, "tiny", "10.1.0.0/28").await;
    let names: Vec<String> = (0..14).map(|i| format!("m{i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let machines = world.machines(of, &names).await;
    // All at once: each has its own.
    let all = machines[..13].iter();
    let joined = all.map(|m| world.join(&network, m, Join::default()));
    let mut addresses = futures(joined).await;
    addresses.sort();
    addresses.dedup();
    assert_eq!(addresses.len(), 13);
    let join = async |machine: &Resource, how| {
        world
            .networks
            .join(key(), None, &network, machine, how)
            .await
    };
    let full = join(&machines[13], Join::default()).await;
    assert!(matches!(full, Err(HostrixError::LimitExceeded(_))));
    let taken = Join {
        address: Some(addresses[0]),
        ..Join::default()
    };
    let refused = join(&machines[13], taken.clone()).await;
    assert!(matches!(refused, Err(HostrixError::Conflict(_))));
    for wrong in ["10.1.0.0", "10.1.0.1", "10.1.0.15", "10.9.0.2"] {
        let how = Join {
            address: Some(wrong.parse().unwrap()),
            ..Join::default()
        };
        let refused = join(&machines[13], how).await;
        assert!(
            matches!(refused, Err(HostrixError::InvalidInput(_))),
            "{wrong}"
        );
    }

    // One goes, by itself or removed: its address is there again.
    let (_, spec) = world.now(&network).await;
    let first = spec.members[0].id;
    let gone = machines.iter().find(|m| m.id == first).unwrap();
    let now = world.store.get(gone.id).await.unwrap();
    let asked = world
        .compute
        .ask(key(), None, &now, None, Ask::Remove)
        .await;
    asked.unwrap();
    world.compute.settle().await.unwrap();
    world.networks.settle().await.unwrap();
    assert_eq!(world.now(&network).await.1.members.len(), 12);
    join(&machines[13], taken).await.unwrap();
    let id = instance(&machines[13]);
    world.networks.settle().await.unwrap();
    let plugged = world.host.network(id).unwrap();
    assert!(plugged.ends_with(&addresses[0].to_string()), "{plugged}");

    // Out of it: its card is unplugged. A network with someone stays.
    let (now, _) = world.now(&network).await;
    let refused = world.networks.remove(key(), None, &now).await;
    assert!(matches!(refused, Err(HostrixError::Conflict(_))));
    let leave = |id| world.networks.leave(key(), None, &network, id);
    leave(machines[13].id).await.unwrap();
    assert!(leave(machines[13].id).await.is_err());
    world.networks.settle().await.unwrap();
    assert_eq!(world.host.network(id), None);
    assert_eq!(world.networks.plugged(machines[13].id), Err(None));
}

async fn futures<T>(all: impl Iterator<Item = impl Future<Output = T>>) -> Vec<T> {
    let mut done = Vec::new();
    for one in all {
        done.push(one.await);
    }
    done
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_passes_on_what_a_route_gives_it() {
    let world = world();
    let of = world.organization("acme").await;
    let network = world.network(of, "office", "10.1.0.0/16").await;
    let machines = world.machines(of, &["web", "gate"]).await;
    let mut guests = world.inside(&network, &machines).await;
    let home: Ipv4Addr = [192, 168, 7, 9].into();
    let there = guests[1].listen(80);
    let here = guests[0].open(home, 80, 1000);
    assert!(!until(&mut guests, NEVER, |g| g[0].tcp(here).may_send()).await);
    world
        .plan(&network, |plan| {
            plan.routes.push(NetworkRoute {
                to: "192.168.7.0/24".parse().unwrap(),
                via: machines[1].id,
            });
            // Who is behind it is let in.
            let home = rule(Protocol::Any, "", "192.168.7.0/24");
            plan.groups[0].inbound.push(home);
        })
        .await;
    // It has that address too, here.
    let more = IpCidr::Ipv4("192.168.7.9/32".parse().unwrap());
    guests[1].network.update_ip_addrs(|all| {
        all.push(more).unwrap();
    });
    let here = guests[0].open(home, 80, 1001);
    assert!(until(&mut guests, SOON, |g| g[0].tcp(here).may_send()).await);
    assert!(guests[1].tcp(there).is_active());
    // It is the way there: it does not leave.
    let left = world.networks.leave(key(), None, &network, machines[1].id);
    assert!(matches!(left.await, Err(HostrixError::Conflict(_))));
}

#[test]
fn a_plan_that_does_not_hold_is_refused() {
    for wrong in [
        "8.8.8.0/24",
        "10.0.0.5/24",
        "100.127.255.0/24",
        "100.64.0.0/10",
        "10.0.0.0/30",
    ] {
        assert!(NetworkSpec::new(wrong.parse().unwrap()).is_err(), "{wrong}");
    }
    let good = NetworkSpec::new("10.0.0.0/16".parse().unwrap()).unwrap();
    good.check().unwrap();
    let wrong = |change: fn(&mut NetworkPlan)| {
        let mut spec = good.clone();
        change(&mut spec.plan);
        spec.check().unwrap_err().to_string()
    };
    assert!(
        wrong(|plan| plan.subnets.push(Subnet {
            name: "other".into(),
            range: "10.0.0.128/25".parse().unwrap(),
        }))
        .contains("in common")
    );
    assert!(
        wrong(|plan| plan.subnets[0].range = "10.1.0.0/24".parse().unwrap()).contains("not in")
    );
    assert!(wrong(|plan| plan.groups.clear()).contains("default"));
    let about = wrong(|plan| {
        plan.groups[0]
            .inbound
            .push(rule(Protocol::Tcp, "80", "group:web"));
    });
    assert!(about.contains("`web`"), "{about}");
    assert!(
        wrong(|plan| plan.groups[0]
            .inbound
            .push(rule(Protocol::Icmp, "80", "any")))
        .contains("ports")
    );
    for text in ["0", "80-79", "a", "70000"] {
        assert!(text.parse::<hostrix_contracts::cloud::Ports>().is_err());
    }
}

/// A machine that answers on `port`, in TCP and in UDP: `says`, then what it
/// is told.
fn answering(mut guest: Guest, port: u16, says: &'static [u8]) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut open: Vec<(SocketHandle, bool)> =
            (0..8).map(|_| (guest.listen(port), false)).collect();
        let udp = guest.udp(port);
        loop {
            guest.poll();
            for (handle, said) in &mut open {
                let socket = guest.tcp(*handle);
                if !socket.is_open() {
                    socket.listen(port).unwrap();
                    *said = false;
                }
                if socket.can_send() && !*said {
                    socket.send_slice(says).unwrap();
                    *said = true;
                }
                let room = socket.send_capacity() - socket.send_queue();
                if socket.can_recv() && room > 0 {
                    let mut what = vec![0; room];
                    let length = socket.recv_slice(&mut what).unwrap();
                    socket.send_slice(&what[..length]).unwrap();
                }
                if !socket.may_recv() && !socket.can_recv() && socket.may_send() {
                    socket.close();
                }
            }
            let socket = guest.sockets.get_mut::<udp::Socket<'_>>(udp);
            if let Ok((what, from)) = socket.recv() {
                let answer = [says, what].concat();
                socket.send_slice(&answer, from).unwrap();
            }
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
    })
}

/// A port of the loopback nobody is on.
fn free_port() -> SocketAddr {
    let any = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    any.local_addr().unwrap()
}

/// The name of the machine that answers at `at`; none: nobody does.
async fn who(at: SocketAddr) -> Option<String> {
    let mut stream = tokio::net::TcpStream::connect(at).await.ok()?;
    let mut said = vec![0; 3];
    let read = tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut said));
    read.await.ok()?.ok()?;
    String::from_utf8(said).ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn one_comes_in_by_an_entrance() {
    let world = asking(vec![], vec!["127.0.0.1".parse().unwrap()]);
    let of = world.organization("acme").await;
    let network = world.network(of, "office", "10.1.0.0/16").await;
    let machines = world.machines(of, &["one", "two"]).await;
    let mut guests = world.inside(&network, &machines).await;
    let two = answering(guests.pop().unwrap(), 80, b"two");
    let one = answering(guests.pop().unwrap(), 80, b"one");
    let (web, dns) = (free_port(), free_port());
    let entrance = |name: &str, listen, protocol, to: Behind| Entrance {
        name: name.into(),
        listen,
        protocol,
        to,
        port: 80,
        from: vec![],
    };
    let all = Behind::Group("default".into());
    let wanted = vec![
        entrance("web", web, Protocol::Tcp, all.clone()),
        entrance("dns", dns, Protocol::Udp, Behind::Machine(machines[1].id)),
    ];
    world.plan(&network, |plan| plan.entrances = wanted).await;
    let is = |name: &str| world.networks.entrance(network.id, name);
    let becomes = async |name: &str, wanted: &[Option<bool>]| {
        for _ in 0..200 {
            let state = is(name);
            let up: Vec<Option<bool>> = state.machines.iter().map(|(_, up)| *up).collect();
            if state.trouble.is_none() && up == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{name}: {:?}", is(name));
    };
    becomes("web", &[Some(true), Some(true)]).await;

    // Each its turn.
    let mut had = Vec::new();
    for _ in 0..6 {
        had.push(who(web).await.unwrap());
    }
    had.sort();
    assert_eq!(had, ["one", "one", "one", "two", "two", "two"]);

    // As much as one wants, both ways at once, and nothing is altered.
    let mut stream = tokio::net::TcpStream::connect(web).await.unwrap();
    stream.read_exact(&mut [0; 3]).await.unwrap();
    let sent: Vec<u8> = (0..1_000_000u32).map(|i| (i / 7 % 251) as u8).collect();
    let (mut reads, mut writes) = stream.into_split();
    let told = sent.clone();
    let writing = tokio::spawn(async move {
        writes.write_all(&told).await.unwrap();
        writes.shutdown().await.unwrap();
    });
    let mut came = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(60), reads.read_to_end(&mut came));
    read.await.expect("it stops on the way").unwrap();
    writing.await.unwrap();
    assert!(came == sent, "{} of {}", came.len(), sent.len());

    // UDP.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.connect(dns).await.unwrap();
    let mut answer = [0; 64];
    for what in [b"a", b"b"] {
        socket.send(what).await.unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(10), socket.recv(&mut answer));
        let length = heard.await.unwrap().unwrap();
        assert_eq!(&answer[..length], [b"two", &what[..]].concat());
    }

    // One of them goes: the other answers, at once.
    one.abort();
    for _ in 0..3 {
        assert_eq!(who(web).await.as_deref(), Some("two"));
    }
    becomes("web", &[Some(false), Some(true)]).await;

    // Not for everyone: closed without a word.
    world
        .plan(&network, |plan| {
            plan.entrances[0].from = vec!["192.0.2.0/24".parse().unwrap()];
        })
        .await;
    assert_eq!(who(web).await, None);
    world
        .plan(&network, |plan| {
            plan.entrances[0].from.push("127.0.0.0/8".parse().unwrap());
        })
        .await;
    assert_eq!(who(web).await.as_deref(), Some("two"));

    // Another network does not take it, nor is there one where none may be.
    let theirs = world.organization("evil").await;
    let theirs = world.network(theirs, "office", "10.1.0.0/16").await;
    let refused = async |listen: &str| {
        let (now, spec) = world.now(&theirs).await;
        let mut plan = spec.plan;
        let listen = listen.parse().unwrap();
        plan.entrances = vec![entrance("mine", listen, Protocol::Tcp, all.clone())];
        world.networks.change(key(), None, &now, None, plan).await
    };
    let taken = refused(&web.to_string()).await.unwrap_err();
    assert!(matches!(taken, HostrixError::Conflict(_)), "{taken}");
    let elsewhere = refused("0.0.0.0:80").await.unwrap_err().to_string();
    assert!(elsewhere.contains("127.0.0.1"), "{elsewhere}");

    // Something else is there: it says so.
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = busy.local_addr().unwrap();
    world
        .plan(&network, |plan| plan.entrances[0].listen = at)
        .await;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if is("web")
            .trouble
            .is_some_and(|t| t.contains("something else"))
        {
            break;
        }
    }
    let trouble = is("web").trouble.unwrap();
    assert!(trouble.contains("something else"), "{trouble}");
    // Closed: what was open ends with it.
    drop(busy);
    becomes("web", &[Some(false), Some(true)]).await;
    let mut stream = tokio::net::TcpStream::connect(at).await.unwrap();
    stream.read_exact(&mut [0; 3]).await.unwrap();
    world.plan(&network, |plan| plan.entrances.clear()).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0; 1])).await;
    assert!(!matches!(ended.unwrap(), Ok(1..)));
    assert_eq!(who(at).await, None);
    two.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_gives_names() {
    let world = world();
    let of = world.organization("acme").await;
    let network = world.network(of, "office", "10.1.0.0/16").await;
    let machines = world.machines(of, &["one", "two"]).await;
    let mut guests = world.inside(&network, &machines).await;
    let name = |name: &str, to: Behind| Name {
        name: name.into(),
        to,
    };
    let two = Behind::Machine(machines[1].id);
    let names = vec![
        name("api", Behind::Group("default".into())),
        name("api.example.com", two.clone()),
        name("printer", Behind::Address([10, 1, 9, 9].into())),
        name("one", two),
    ];
    world.plan(&network, |plan| plan.names = names).await;
    let socket = guests[0].udp(5000);
    let mut ask = async |name: &str| {
        guests[0].says(socket, [10, 1, 0, 1].into(), 53, &asks(name, 1));
        let mut answer = Vec::new();
        let heard = until(&mut guests, SOON, |g| {
            g[0].hears(socket).map(|what| answer = what).is_some()
        });
        assert!(heard.await, "{name}: no answer");
        let many = usize::from(answer[7]);
        let end = answer.len();
        let last = (1..=many)
            .rev()
            .map(|i| answer[end - 16 * i + 12..][..4].to_vec());
        last.collect::<Vec<_>>()
    };
    // Both, and not always the same first.
    let (first, then) = (ask("api.internal").await, ask("api.internal").await);
    assert_eq!((first.len(), then.len()), (2, 2));
    assert_ne!(first[0], then[0]);
    assert_eq!(ask("api.example.com").await, [[10, 1, 0, 3]]);
    assert_eq!(ask("printer.office.internal").await, [[10, 1, 9, 9]]);
    assert_eq!(ask("one.internal").await, [[10, 1, 0, 3]]);

    let (now, spec) = world.now(&network).await;
    for wrong in ["api.internal", "", "Api", "a..b"] {
        let mut plan = spec.plan.clone();
        plan.names[0].name = wrong.into();
        let refused = world.networks.change(key(), None, &now, None, plan).await;
        assert!(refused.is_err(), "{wrong}");
    }
    // It leads to a machine that cannot leave without it.
    let leaves = world
        .networks
        .leave(key(), None, &network, machines[1].id)
        .await;
    assert!(matches!(leaves, Err(HostrixError::Conflict(_))));
}

/// The end of the tunnel in a phone.
struct Tunnel {
    noise: Tunn,
    socket: std::net::UdpSocket,
    came: VecDeque<Vec<u8>>,
}

struct Tunnelled<'a>(&'a mut Tunnel);

impl TxToken for Tunnelled<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, f: F) -> R {
        let mut packet = vec![0; length];
        let done = f(&mut packet);
        let mut buffer = [0; 2048];
        if let TunnResult::WriteToNetwork(out) = self.0.noise.encapsulate(&packet, &mut buffer) {
            self.0.socket.send(out).unwrap();
        }
        done
    }
}

impl Tunnel {
    fn listen(&mut self) {
        let (mut came, mut buffer) = ([0; 2048], [0; 2048]);
        while let Ok(length) = self.socket.recv(&mut came) {
            let mut said = self.noise.decapsulate(None, &came[..length], &mut buffer);
            while let TunnResult::WriteToNetwork(out) = said {
                self.socket.send(out).unwrap();
                said = self.noise.decapsulate(None, &[], &mut buffer);
            }
            if let TunnResult::WriteToTunnelV4(packet, _) = said {
                self.came.push_back(packet.to_vec());
            }
        }
        if let TunnResult::WriteToNetwork(out) = self.noise.update_timers(&mut buffer) {
            self.socket.send(out).unwrap();
        }
    }
}

impl Device for Tunnel {
    type RxToken<'a> = Received;
    type TxToken<'a> = Tunnelled<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Received, Tunnelled<'_>)> {
        let packet = self.came.pop_front()?;
        Some((Received(packet), Tunnelled(self)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tunnelled<'_>> {
        Some(Tunnelled(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut about = DeviceCapabilities::default();
        about.medium = Medium::Ip;
        about.max_transmission_unit = 1420;
        about
    }
}

/// A phone, set by the file it was given.
struct Phone {
    tunnel: Tunnel,
    network: Interface,
    sockets: SocketSet<'static>,
}

impl Phone {
    fn new(file: &str) -> Self {
        // As the application of WireGuard reads it.
        let said = |name: &str| {
            let of = |line: &str| Some(line.strip_prefix(name)?.strip_prefix(" = ")?.to_owned());
            file.lines().find_map(of).unwrap()
        };
        let key = |name: &str| said(name).parse::<VpnKey>().unwrap().0;
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(said("Endpoint")).unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut tunnel = Tunnel {
            noise: Tunn::new(
                StaticSecret::from(key("PrivateKey")),
                PublicKey::from(key("PublicKey")),
                None,
                None,
                1,
                None,
            ),
            socket,
            came: VecDeque::new(),
        };
        let address: Ipv4Net = said("Address").parse().unwrap();
        let config = Config::new(smoltcp::wire::HardwareAddress::Ip);
        let mut network = Interface::new(config, &mut tunnel, Instant::now());
        network.update_ip_addrs(|all| {
            all.push(IpCidr::new(address.addr().into(), 32)).unwrap();
        });
        let routes = network.routes_mut();
        routes.add_default_ipv4_route(address.addr()).unwrap();
        Self {
            tunnel,
            network,
            sockets: SocketSet::new(Vec::new()),
        }
    }

    fn poll(&mut self) {
        self.tunnel.listen();
        self.network
            .poll(Instant::now(), &mut self.tunnel, &mut self.sockets);
    }

    /// Whether it opens a connection to `port` of a machine, which says
    /// `what` to it.
    async fn reads(&mut self, guest: &mut Guest, port: u16, by: u16, what: &[u8]) -> bool {
        self.reads_within(SOON, guest, port, by, what).await
    }

    /// The same, given as long as what must not come.
    async fn reads_never(&mut self, guest: &mut Guest, port: u16, by: u16, what: &[u8]) -> bool {
        !self.reads_within(NEVER, guest, port, by, what).await
    }

    async fn reads_within(
        &mut self,
        turns: u64,
        guest: &mut Guest,
        port: u16,
        by: u16,
        what: &[u8],
    ) -> bool {
        let buffer = || tcp::SocketBuffer::new(vec![0; 65_536]);
        let here = self.sockets.add(tcp::Socket::new(buffer(), buffer()));
        let to = guest.address.unwrap();
        self.sockets
            .get_mut::<tcp::Socket<'_>>(here)
            .connect(self.network.context(), (to, port), by)
            .unwrap();
        let there = guest.listen(port);
        let (mut told, mut heard) = (0, Vec::new());
        for _ in 0..turns {
            self.poll();
            guest.poll();
            let socket = guest.tcp(there);
            if socket.can_send() && told < what.len() {
                told += socket.send_slice(&what[told..]).unwrap();
            }
            let socket = self.sockets.get_mut::<tcp::Socket<'_>>(here);
            if socket.can_recv() {
                socket
                    .recv(|came| {
                        heard.extend_from_slice(came);
                        (came.len(), ())
                    })
                    .unwrap();
            }
            if heard == what {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        false
    }
}

/// Where a server listens for WireGuard, and is found.
fn vpn(secret: u8) -> VpnSettings {
    let any = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let listen = any.local_addr().unwrap();
    VpnSettings {
        secret: [secret; 32],
        address: listen.to_string(),
        listen,
    }
}

/// Until the port of WireGuard is open.
async fn listens(world: &World, network: &Resource) {
    for _ in 0..200 {
        if world.networks.vpn(network.id).unwrap().trouble.is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{:?}", world.networks.vpn(network.id));
}

fn peer(name: &str) -> NewPeer {
    NewPeer {
        name: name.into(),
        ..NewPeer::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_in_the_network() {
    let mut world = world();
    let of = world.organization("acme").await;
    let network = world.network(of, "office", "10.7.0.0/16").await;
    let refused = world.networks.welcome(key(), None, &network, peer("phone"));
    assert!(matches!(refused.await, Err(HostrixError::Unavailable(_))));

    let settings = vpn(1);
    world.networks = world.networks.clone().with_vpn(settings.clone());
    let machines = world.machines(of, &["db"]).await;
    let mut guests = world.inside(&network, &machines).await;
    let asked = key();
    let (done, file) = world
        .networks
        .welcome(asked.clone(), None, &network, peer("phone"))
        .await
        .unwrap();
    let file = file.unwrap();
    assert!(file.contains("Address = 10.7.0.3/32"), "{file}");
    assert!(file.contains("DNS = 10.7.0.1, internal"), "{file}");
    assert!(file.contains("AllowedIPs = 10.7.0.0/16"), "{file}");
    // Its key is kept nowhere.
    let own = file.lines().nth(1).unwrap();
    let own = own.strip_prefix("PrivateKey = ").unwrap();
    let kept = serde_json::to_string(&done.resource).unwrap();
    assert!(!kept.contains(own));
    // Its name is taken.
    let twice = world.networks.welcome(key(), None, &network, peer("phone"));
    assert!(matches!(twice.await, Err(HostrixError::Conflict(_))));

    world.networks.settle().await.unwrap();
    listens(&world, &network).await;
    let mut phone = Phone::new(&file);
    let db = &mut guests[0];
    // The rules are for it too: it is in `default`, with the others. What
    // it is told is longer than a packet.
    let long = vec![7; 20_000];
    assert!(phone.reads(db, 5432, 50_001, &long).await);
    let (_, spec) = world.now(&network).await;
    let (ago, _) = world
        .networks
        .heard(network.id, &spec.peers[0].key)
        .unwrap();
    assert!(ago < Duration::from_secs(60));
    // It has a name.
    let dns = db.udp(5353);
    db.says(dns, [10, 7, 0, 1].into(), 53, &asks("phone.internal", 1));
    let mut answer = None;
    until(&mut guests, SOON, |g| {
        answer = g[0].hears(dns);
        answer.is_some()
    })
    .await;
    assert!(answer.unwrap().ends_with(&[10, 7, 0, 3]));

    world
        .plan(&network, |plan| plan.groups[0].inbound.clear())
        .await;
    assert!(phone.reads_never(&mut guests[0], 5433, 50_002, b"no").await);
    world
        .plan(&network, |plan| {
            plan.groups[0].inbound = vec![rule(Protocol::Any, "", "any")];
        })
        .await;
    assert!(phone.reads(&mut guests[0], 5434, 50_003, b"yes").await);

    // hostrixd starts again: the phone finds it with the same file.
    let host: Arc<dyn Hypervisor> = Arc::new(world.host.clone());
    let hosts = [("here".to_owned(), host)];
    let again = Networks::asking(world.store.clone(), hosts, vec![], vec![]);
    world.networks = again;
    tokio::time::sleep(Duration::from_millis(50)).await;
    world.networks = world.networks.clone().with_vpn(settings);
    guests = world.guests(&machines).await;
    listens(&world, &network).await;
    let mut phone = Phone::new(&file);
    assert!(phone.reads(&mut guests[0], 5435, 50_004, b"again").await);

    // It is lost: nobody comes in with what it holds.
    let out = world.networks.dismiss(key(), None, &network, "phone").await;
    let spec: NetworkSpec = out.unwrap().resource.spec().unwrap();
    assert!(spec.peers.is_empty() && spec.members.len() == 1);
    world.networks.settle().await.unwrap();
    assert!(phone.reads_never(&mut guests[0], 5436, 50_005, b"no").await);
    let mut phone = Phone::new(&file);
    assert!(phone.reads_never(&mut guests[0], 5437, 50_006, b"no").await);
    let none = world.networks.dismiss(key(), None, &network, "phone").await;
    assert!(matches!(none, Err(HostrixError::NotFound { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_regions_are_linked() {
    let (mut paris, mut tokyo) = (world(), world());
    let mut networks = Vec::new();
    let mut machines = Vec::new();
    let mut guests = Vec::new();
    for (i, world) in [&mut paris, &mut tokyo].into_iter().enumerate() {
        world.networks = world
            .networks
            .clone()
            .with_vpn(vpn(1 + u8::try_from(i).unwrap()));
        let of = world.organization("acme").await;
        let range = ["10.1.0.0/16", "10.2.0.0/16"][i];
        networks.push(world.network(of, "office", range).await);
        machines.push(world.machines(of, &["db"]).await);
        guests.extend(world.inside(&networks[i], &machines[i]).await);
    }
    // Each says what it is to the other: nothing of it is a secret.
    let says = |world: &World, network: &Resource, range: &str| {
        let is = world.networks.vpn(network.id).unwrap();
        let link = Link {
            key: is.key,
            endpoint: is.address,
            range: range.parse().unwrap(),
        };
        assert_eq!(link.to_string().parse::<Link>().unwrap(), link);
        link
    };
    let of_paris = says(&paris, &networks[0], "10.1.0.0/16");
    let of_tokyo = says(&tokyo, &networks[1], "10.2.0.0/16");
    let link = |name: &str, link: Link| NewPeer {
        name: name.into(),
        key: Some(link.key),
        endpoint: Some(link.endpoint),
        routes: vec![link.range],
        how: Join::default(),
    };
    let done = paris
        .networks
        .welcome(key(), None, &networks[0], link("tokyo", of_tokyo))
        .await
        .unwrap();
    assert_eq!(done.1, None, "it has its key");
    paris.networks.settle().await.unwrap();
    // One of the two alone: nothing.
    assert!(!opens(&mut guests, 0, 1, 80, 41_000).await);
    tokyo
        .networks
        .welcome(key(), None, &networks[1], link("paris", of_paris))
        .await
        .unwrap();
    tokyo.networks.settle().await.unwrap();

    let mut heard = false;
    for _ in 0..100 {
        let (_, spec) = paris.now(&networks[0]).await;
        let there = &spec.peers[0].key;
        heard = paris.networks.heard(networks[0].id, there).is_some();
        if heard {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(heard, "the two networks are not linked");
    // The rules of each say who comes from the other: nobody, at first.
    assert!(!opens(&mut guests, 0, 1, 81, 41_001).await);
    let from_paris = |plan: &mut NetworkPlan| {
        let paris = rule(Protocol::Tcp, "82", "10.1.0.0/16");
        plan.groups[0].inbound.push(paris);
    };
    tokyo.plan(&networks[1], from_paris).await;
    assert!(opens(&mut guests, 0, 1, 82, 41_002).await);
    assert!(!opens(&mut guests, 0, 1, 83, 41_003).await);
    assert!(!opens(&mut guests, 1, 0, 82, 41_004).await);
    // A machine of the other region has a name here, when one wants it.
    let there = guests[1].address.unwrap();
    paris
        .plan(&networks[0], |plan| {
            plan.names.push(Name {
                name: "tokyo-db".into(),
                to: Behind::Address(there),
            });
        })
        .await;
    let dns = guests[0].udp(5353);
    guests[0].says(dns, [10, 1, 0, 1].into(), 53, &asks("tokyo-db.internal", 1));
    let mut answer = None;
    until(&mut guests, SOON, |g| {
        answer = g[0].hears(dns);
        answer.is_some()
    })
    .await;
    assert!(answer.unwrap().ends_with(&there.octets()));
    // Apart again: the way is no more.
    tokyo
        .networks
        .dismiss(key(), None, &networks[1], "paris")
        .await
        .unwrap();
    tokyo.networks.settle().await.unwrap();
    assert!(!opens(&mut guests, 0, 1, 82, 41_005).await);
}
