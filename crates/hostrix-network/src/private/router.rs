//! The router of one private network: what becomes of a frame.
//!
//! It is given each frame a machine sends, and says who it is for. It
//! touches nothing else: no socket, no clock. The machines never see each
//! other: whoever they look for, it is the router that answers, and it
//! carries on what the rules let through. So a machine can neither take the
//! address of another nor listen to what is not for it.
//!
//! What answers something let through passes with it. For TCP this is read
//! in the packet itself (only the first one opens a connection), so that the
//! router can start again without a connection being cut; for UDP it is
//! remembered for a while.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use hostrix_contracts::cloud::{
    Behind, Entrance, NetworkSpec, Protocol, ResourceId, SecurityGroup, SecurityRule, With,
};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, DhcpMessageType, DhcpOption, DhcpPacket, DhcpRepr,
    EthernetAddress, EthernetFrame, EthernetProtocol, Icmpv4Message, Icmpv4Packet, IpAddress,
    IpProtocol, Ipv4Packet, Ipv4Repr, TcpPacket, UdpPacket, UdpRepr,
};

use super::gate::Gate;
use super::vpn::NARROW;

/// The card of the router, the same in every network: they never meet.
pub(crate) const ROUTER: EthernetAddress = EthernetAddress([0x52, 0x54, 0x01, 0, 0, 1]);
/// The longest packet of a private network.
pub(crate) const MTU: usize = 1500;
pub(crate) const HEADER: usize = 14;
/// The longest frame that is carried.
pub(crate) const FRAME: usize = HEADER + MTU;
/// For how long the answers to a packet of UDP are let through.
const ANSWERS: Duration = Duration::from_secs(180);
/// How many exchanges of UDP are remembered, for a network.
const EXCHANGES: usize = 65_536;
/// For how long a machine has its address when nobody answers it.
const LEASE: u32 = 24 * 3600;
/// After how long it asks again: it learns the new routes then.
const RENEW: u32 = 120;
/// How many addresses are said of a name, at most: a packet holds them.
const NAMED: usize = 16;
/// What the names of a network end with.
pub(crate) const INTERNAL: &str = "internal";

/// What becomes of a frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Did {
    /// Nothing: it was for no one, or not let through without a word.
    Nothing,
    /// It was turned into the answer to who sent it.
    Back,
    /// It is for this one.
    To(ResourceId),
    /// A name that is not of here is asked for.
    Ask(Question),
    /// It is for what HOSTRIX itself said in the network ([`Gate`]).
    Own,
}

/// A question about a name of the outside, and where its answer goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Question {
    /// As it was asked.
    pub(crate) asked: Vec<u8>,
    router: Ipv4Addr,
    from: (Ipv4Addr, u16),
    mac: EthernetAddress,
}

impl Question {
    /// The frame that gives `answer` to who asked.
    pub(crate) fn answered(&self, answer: &[u8]) -> Vec<u8> {
        let mut answer = answer.to_vec();
        if answer.len() > MTU - 28 {
            // What it asked, with « there is more ».
            answer = dns_answer(&self.asked, &[], 0);
            if let Some(flags) = answer.get_mut(2) {
                *flags |= 2;
            }
        }
        udp((self.router, 53), self.from, self.mac, &answer)
    }
}

/// A member, as the router reads it.
#[derive(Debug)]
struct At {
    address: Ipv4Addr,
    router: Ipv4Addr,
    mac: EthernetAddress,
    groups: Vec<String>,
    /// The longest packet it takes.
    longest: usize,
}

/// Two ends of an exchange of UDP.
type Exchange = ((Ipv4Addr, u16), (Ipv4Addr, u16));

/// The router of a network.
#[derive(Debug)]
pub(crate) struct Router {
    name: String,
    spec: NetworkSpec,
    about: HashMap<ResourceId, (String, [u8; 6])>,
    members: HashMap<ResourceId, At>,
    addresses: HashMap<Ipv4Addr, ResourceId>,
    names: HashMap<String, Vec<Ipv4Addr>>,
    /// How many names were asked for: who is said first changes each time.
    turn: u8,
    exchanges: HashMap<Exchange, Instant>,
}

/// A packet, as the rules see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    from: Ipv4Addr,
    to: Ipv4Addr,
    protocol: IpProtocol,
    /// Its ports; none: it says none.
    ports: Option<(u16, u16)>,
    is: Is,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Is {
    /// It begins something: it is to be let through.
    First,
    /// It may answer something.
    Later,
    /// It says why something did not arrive.
    Trouble,
}

impl Router {
    /// The router of the network `name`; `about` its members: how they are
    /// called, and their cards.
    pub(crate) fn new(
        name: String,
        spec: NetworkSpec,
        about: HashMap<ResourceId, (String, [u8; 6])>,
    ) -> Self {
        let mut router = Self {
            members: HashMap::new(),
            addresses: HashMap::new(),
            names: HashMap::new(),
            turn: 0,
            exchanges: HashMap::new(),
            name,
            spec,
            about,
        };
        for member in &router.spec.members {
            let subnet = router.spec.subnet_of(member.address);
            let (Some(subnet), Some((name, mac))) = (subnet, router.about.get(&member.id)) else {
                continue;
            };
            let at = At {
                address: member.address,
                router: subnet.router(),
                mac: EthernetAddress(*mac),
                groups: member.groups.clone(),
                longest: match router.spec.peers.iter().any(|peer| peer.id == member.id) {
                    true => NARROW,
                    false => MTU,
                },
            };
            router.members.insert(member.id, at);
            router.addresses.insert(member.address, member.id);
            router.names.insert(name.clone(), vec![member.address]);
        }
        // What the owner says of a name goes before that of a machine.
        for name in &router.spec.plan.names {
            let there = match &name.to {
                Behind::Address(address) => vec![*address],
                to => router.behind(to).map(|(_, address)| address).collect(),
            };
            router.names.insert(name.name.clone(), there);
        }
        router
    }

    /// The same, which remembers what was let through before.
    pub(crate) fn after(mut self, before: Self) -> Self {
        self.exchanges = before.exchanges;
        self
    }

    /// Whether it is the router of this already.
    pub(crate) fn is(
        &self,
        spec: &NetworkSpec,
        about: &HashMap<ResourceId, (String, [u8; 6])>,
    ) -> bool {
        self.spec == *spec && self.about == *about
    }

    /// The address of the member `name`.
    pub(crate) fn address(&self, name: &str) -> Option<Ipv4Addr> {
        self.names.get(name)?.first().copied()
    }

    /// The members behind something, and their addresses.
    pub(crate) fn behind(&self, to: &Behind) -> impl Iterator<Item = (ResourceId, Ipv4Addr)> {
        let members = self.spec.members.iter().filter(|member| to.has(member));
        let there = members.filter(|member| self.members.contains_key(&member.id));
        there.map(|member| (member.id, member.address))
    }

    /// The entrances of the network.
    pub(crate) fn entrances(&self) -> &[Entrance] {
        &self.spec.plan.entrances
    }

    /// Where HOSTRIX itself speaks from; none: there is nothing to say.
    pub(crate) fn own(&self) -> Option<Ipv4Addr> {
        let subnet = self.spec.plan.subnets.first()?;
        (!self.spec.plan.entrances.is_empty()).then(|| subnet.router())
    }

    /// The frame that gives a packet of HOSTRIX itself to who has the
    /// address `to`.
    pub(crate) fn give(&self, to: Ipv4Addr, packet: &[u8]) -> Option<(ResourceId, Vec<u8>)> {
        let id = *self.addresses.get(&to)?;
        let mac = self.members.get(&id)?.mac;
        let mut frame = ethernet(mac, EthernetProtocol::Ipv4, packet.len());
        frame[HEADER..].copy_from_slice(packet);
        Some((id, frame))
    }

    /// Forgets the exchanges that are over.
    pub(crate) fn tidy(&mut self, now: Instant) {
        self.exchanges
            .retain(|_, last| now.duration_since(*last) < ANSWERS);
    }

    /// What becomes of `frame`, that `from` sends; it is changed into what
    /// goes on.
    pub(crate) fn pass(&mut self, from: ResourceId, frame: &mut Vec<u8>, now: Instant) -> Did {
        self.read(from, frame, now).unwrap_or(Did::Nothing)
    }

    /// None: what it is, or what it says, is not something that passes.
    fn read(&mut self, from: ResourceId, frame: &mut Vec<u8>, now: Instant) -> Option<Did> {
        if frame.len() > FRAME {
            return None;
        }
        let ethernet = EthernetFrame::new_checked(frame.as_slice()).ok()?;
        let sender = self.members.get(&from)?;
        if ethernet.src_addr() != sender.mac {
            return None;
        }
        match ethernet.ethertype() {
            EthernetProtocol::Arp => {
                *frame = self.found(sender, ethernet.payload())?;
                Some(Did::Back)
            }
            EthernetProtocol::Ipv4 => {
                let length = Ipv4Packet::new_checked(ethernet.payload())
                    .ok()?
                    .total_len();
                // What a short frame is filled with stays there.
                frame.truncate(HEADER + usize::from(length));
                self.carry(from, frame, now)
            }
            _ => None,
        }
    }

    /// « Who has this address? » The router does, when someone may.
    fn found(&self, sender: &At, packet: &[u8]) -> Option<Vec<u8>> {
        let packet = ArpPacket::new_checked(packet).ok()?;
        let ArpRepr::EthernetIpv4 {
            operation: ArpOperation::Request,
            source_protocol_addr: asks,
            target_protocol_addr: wanted,
            ..
        } = ArpRepr::parse(&packet).ok()?
        else {
            return None;
        };
        let there = wanted == sender.router || self.addresses.contains_key(&wanted);
        // It makes sure nobody has its own.
        if !there || wanted == sender.address {
            return None;
        }
        let answer = ArpRepr::EthernetIpv4 {
            operation: ArpOperation::Reply,
            source_hardware_addr: ROUTER,
            source_protocol_addr: wanted,
            target_hardware_addr: sender.mac,
            target_protocol_addr: asks,
        };
        let mut frame = ethernet(sender.mac, EthernetProtocol::Arp, answer.buffer_len());
        answer.emit(&mut ArpPacket::new_unchecked(&mut frame[HEADER..]));
        Some(frame)
    }

    fn carry(&mut self, from: ResourceId, frame: &mut Vec<u8>, now: Instant) -> Option<Did> {
        let packet = Ipv4Packet::new_checked(&frame[HEADER..]).ok()?;
        if packet.version() != 4 || !packet.verify_checksum() {
            return None;
        }
        let sender = self.members.get(&from)?;
        let (source, target) = (packet.src_addr(), packet.dst_addr());
        let seen = look(&packet)?;
        // Without an address yet, it asks for one.
        if seen.protocol == IpProtocol::Udp && seen.ports == Some((68, 67)) {
            let asked = UdpPacket::new_checked(packet.payload()).ok()?;
            *frame = self.lease(sender, asked.payload())?;
            return Some(Did::Back);
        }
        if !self.is_of(from, sender, source) {
            return None;
        }
        if self.spec.plan.subnets.iter().any(|s| s.router() == target) {
            self.turn = self.turn.wrapping_add(1);
            return self.served(self.members.get(&from)?, frame);
        }
        let Some(to) = self.way(target) else {
            // Nobody has this address: said at once, not after a while.
            let unknown = target.is_multicast() || target.is_broadcast();
            return (!unknown).then(|| refuse(frame, seen, 1))?;
        };
        if to == from {
            return None;
        }
        if !self.lets(seen, now) {
            // The administrator does not want it.
            return refuse(frame, seen, 13);
        }
        let At { mac, longest, .. } = self.members.get(&to)?;
        if frame.len() - HEADER > *longest {
            return refuse(frame, seen, 4);
        }
        let mut ethernet = EthernetFrame::new_unchecked(frame.as_mut_slice());
        ethernet.set_src_addr(ROUTER);
        ethernet.set_dst_addr(*mac);
        Some(Did::To(to))
    }

    /// Whether what comes from `source` may come from this member: it has
    /// this address, or passes on what does.
    fn is_of(&self, id: ResourceId, sender: &At, source: Ipv4Addr) -> bool {
        let routes = &self.spec.plan.routes;
        source == sender.address
            || routes
                .iter()
                .any(|route| route.via == id && route.to.contains(&source))
    }

    /// Who what is for `target` goes to.
    fn way(&self, target: Ipv4Addr) -> Option<ResourceId> {
        if let Some(member) = self.addresses.get(&target) {
            return Some(*member);
        }
        let routes = self.spec.plan.routes.iter();
        let to = routes.filter(|route| route.to.contains(&target));
        let closest = to.max_by_key(|route| route.to.prefix_len())?;
        Some(closest.via)
    }

    fn groups(&self, address: Ipv4Addr) -> &[String] {
        let member = self.addresses.get(&address);
        let member = member.and_then(|id| self.members.get(id));
        member.map_or(&[], |member| member.groups.as_slice())
    }

    /// Whether the rules let `from` begin something with `to`; the way that
    /// refuses it, `false` for out and `true` for in.
    fn opens(
        &self,
        from: Ipv4Addr,
        to: Ipv4Addr,
        protocol: IpProtocol,
        port: Option<u16>,
    ) -> Result<(), bool> {
        let of = |address| {
            let groups = self.groups(address);
            let all = self.spec.plan.groups.iter();
            all.filter(move |group| groups.contains(&group.name))
        };
        let passes = |rules: &[SecurityRule], other: Ipv4Addr| {
            rules
                .iter()
                .any(|rule| self.fits(rule, other, protocol, port))
        };
        // What is out of the network is let out, and in, by its other end.
        let inside = |address| self.addresses.contains_key(&address);
        if inside(from) && !of(from).any(|group: &SecurityGroup| passes(&group.outbound, to)) {
            return Err(false);
        }
        if inside(to) && !of(to).any(|group: &SecurityGroup| passes(&group.inbound, from)) {
            return Err(true);
        }
        Ok(())
    }

    fn fits(
        &self,
        rule: &SecurityRule,
        other: Ipv4Addr,
        protocol: IpProtocol,
        port: Option<u16>,
    ) -> bool {
        let kind = match rule.protocol {
            Protocol::Any => true,
            Protocol::Tcp => protocol == IpProtocol::Tcp,
            Protocol::Udp => protocol == IpProtocol::Udp,
            Protocol::Icmp => protocol == IpProtocol::Icmp,
        };
        let port = match (rule.ports, port) {
            (None, _) => true,
            (Some(ports), Some(port)) => ports.has(port),
            // The rest of a packet in pieces: nothing without the first,
            // which has them.
            (Some(_), None) => true,
        };
        let who = match &rule.with {
            With::Any => true,
            With::Range(range) => range.contains(&other),
            With::Group(name) => self.groups(other).contains(name),
        };
        kind && port && who
    }

    /// Whether a packet goes through.
    fn lets(&mut self, seen: Seen, now: Instant) -> bool {
        let Seen {
            from,
            to,
            protocol,
            ports,
            is,
        } = seen;
        let (here, there) = ports.unzip();
        let opens = self.opens(from, to, protocol, there).is_ok();
        if let (IpProtocol::Udp, Some((here, there))) = (protocol, ports) {
            let (this, answered) = (((from, here), (to, there)), ((to, there), (from, here)));
            if opens {
                if self.exchanges.len() >= EXCHANGES {
                    self.tidy(now);
                }
                if self.exchanges.len() < EXCHANGES {
                    self.exchanges.insert(this, now);
                }
                return true;
            }
            let last = self.exchanges.get(&answered);
            return last.is_some_and(|last| now.duration_since(*last) < ANSWERS);
        }
        match is {
            Is::First => opens,
            Is::Later => opens || self.opens(to, from, protocol, here).is_ok(),
            // It opens nothing, and says why what was sent did not arrive.
            Is::Trouble => true,
        }
    }

    /// Whether `from` may reach `to`, and what refuses it.
    pub(crate) fn may(
        &self,
        from: ResourceId,
        to: Ipv4Addr,
        protocol: Protocol,
        port: Option<u16>,
    ) -> Result<(), String> {
        let sender = self.members.get(&from);
        let sender = sender.ok_or("it is not in this network")?;
        if self.way(to).is_none() {
            return Err(format!("nobody has {to}, and no route goes there"));
        }
        let protocol = match protocol {
            Protocol::Udp => IpProtocol::Udp,
            Protocol::Icmp => IpProtocol::Icmp,
            _ => IpProtocol::Tcp,
        };
        let groups = |address| self.groups(address).join(", ");
        self.opens(sender.address, to, protocol, port)
            .map_err(|inbound| match inbound {
                false => format!(
                    "no outbound rule of its groups ({}) lets it out",
                    groups(sender.address)
                ),
                true => format!(
                    "no inbound rule of the groups of {to} ({}) lets it in",
                    groups(to)
                ),
            })
    }

    /// What is for the router itself: `ping`, and the names.
    fn served(&self, sender: &At, frame: &mut Vec<u8>) -> Option<Did> {
        let packet = Ipv4Packet::new_checked(&frame[HEADER..]).ok()?;
        let router = packet.dst_addr();
        // Not what someone passes on.
        if packet.src_addr() != sender.address {
            return None;
        }
        let seen = look(&packet)?;
        let own = self.own() == Some(router);
        match packet.next_header() {
            IpProtocol::Tcp if own => Some(Did::Own),
            IpProtocol::Udp if own && seen.ports.is_some_and(|(_, to)| Gate::hears(to)) => {
                Some(Did::Own)
            }
            IpProtocol::Icmp => {
                let mut echo = packet.payload().to_vec();
                let mut icmp = Icmpv4Packet::new_checked(&mut echo).ok()?;
                if icmp.msg_type() != Icmpv4Message::EchoRequest || !icmp.verify_checksum() {
                    return None;
                }
                icmp.set_msg_type(Icmpv4Message::EchoReply);
                icmp.fill_checksum();
                let ends = (router, sender.address);
                *frame = ip(ends, sender.mac, IpProtocol::Icmp, &echo);
                Some(Did::Back)
            }
            IpProtocol::Udp if seen.ports.is_some_and(|(_, to)| to == 53) => {
                let udp_packet = UdpPacket::new_checked(packet.payload()).ok()?;
                let from = (sender.address, udp_packet.src_port());
                let asked = udp_packet.payload().to_vec();
                match self.named(&asked)? {
                    Some(answer) => {
                        *frame = udp((router, 53), from, sender.mac, &answer);
                        Some(Did::Back)
                    }
                    None => Some(Did::Ask(Question {
                        asked,
                        router,
                        from,
                        mac: sender.mac,
                    })),
                }
            }
            _ => refuse(frame, seen, 3),
        }
    }

    /// The answer to a question about a name of here (`web.internal`,
    /// `web.office.internal`), or that the owner gave; `Some(None)`: it is
    /// about another one.
    #[allow(clippy::option_option)]
    fn named(&self, asked: &[u8]) -> Option<Option<Vec<u8>>> {
        let (name, kind) = question(asked)?;
        if name.contains('.')
            && let Some(there) = self.names.get(&name)
        {
            return Some(Some(self.answer(asked, kind, there)));
        }
        let Some(name) = name.strip_suffix(INTERNAL) else {
            return Some(None);
        };
        // `myinternal` is not of here either.
        let Some(name) = name.strip_suffix('.').or(name.is_empty().then_some("")) else {
            return Some(None);
        };
        let name = name
            .strip_suffix(self.name.as_str())
            .and_then(|name| name.strip_suffix('.'))
            .unwrap_or(name);
        Some(Some(match self.names.get(name) {
            Some(there) => self.answer(asked, kind, there),
            None => dns_answer(asked, &[], 3),
        }))
    }

    /// The addresses of a name, another one first each time.
    fn answer(&self, asked: &[u8], kind: u16, there: &[Ipv4Addr]) -> Vec<u8> {
        if kind != 1 {
            // It is there, without what is asked of it (an address of IPv6).
            return dns_answer(asked, &[], 0);
        }
        let mut there = there.to_vec();
        if !there.is_empty() {
            let first = usize::from(self.turn) % there.len();
            there.rotate_left(first);
        }
        there.truncate(NAMED);
        dns_answer(asked, &there, 0)
    }

    /// The answer to a machine that asks for its address.
    fn lease(&self, sender: &At, asked: &[u8]) -> Option<Vec<u8>> {
        let asked = DhcpPacket::new_checked(asked).ok()?;
        let asked = DhcpRepr::parse(&asked).ok()?;
        let subnet = self.spec.subnet_of(sender.address)?;
        let mut kind = match asked.message_type {
            DhcpMessageType::Discover => DhcpMessageType::Offer,
            DhcpMessageType::Request | DhcpMessageType::Inform => DhcpMessageType::Ack,
            _ => return None,
        };
        if asked.message_type == DhcpMessageType::Request {
            let wanted = asked.requested_ip.unwrap_or(asked.client_ip);
            if wanted != sender.address {
                kind = DhcpMessageType::Nak;
            }
        }
        let given = kind != DhcpMessageType::Nak;
        // The rest of the network, and what its routes reach, is through the
        // router; everything else is not: that is the other card's.
        let mut ways = Vec::new();
        let routes = self.spec.plan.routes.iter().map(|route| route.to);
        for to in std::iter::once(self.spec.range).chain(routes) {
            let prefix = to.prefix_len();
            ways.push(prefix);
            let bytes = usize::from(prefix.div_ceil(8));
            ways.extend(&to.network().octets()[..bytes]);
            ways.extend(sender.router.octets());
        }
        // As many as an option holds: the network itself is the first.
        ways.truncate(255);
        let mut search = vec![INTERNAL.len() as u8];
        search.extend(INTERNAL.as_bytes());
        search.push(0);
        let mtu = (MTU as u16).to_be_bytes();
        let more = [
            DhcpOption {
                kind: 26,
                data: &mtu,
            },
            DhcpOption {
                kind: 15,
                data: INTERNAL.as_bytes(),
            },
            DhcpOption {
                kind: 119,
                data: &search,
            },
            DhcpOption {
                kind: 121,
                data: &ways,
            },
        ];
        let answer = DhcpRepr {
            message_type: kind,
            transaction_id: asked.transaction_id,
            secs: 0,
            client_hardware_address: asked.client_hardware_address,
            client_ip: Ipv4Addr::UNSPECIFIED,
            your_ip: match given && asked.message_type != DhcpMessageType::Inform {
                true => sender.address,
                false => Ipv4Addr::UNSPECIFIED,
            },
            server_ip: Ipv4Addr::UNSPECIFIED,
            router: None,
            subnet_mask: given.then(|| subnet.range.netmask()),
            relay_agent_ip: Ipv4Addr::UNSPECIFIED,
            broadcast: asked.broadcast,
            requested_ip: None,
            client_identifier: None,
            server_identifier: Some(sender.router),
            parameter_request_list: None,
            dns_servers: given.then(|| std::iter::once(sender.router).collect()),
            max_size: None,
            lease_duration: given.then_some(LEASE),
            renew_duration: given.then_some(RENEW),
            rebind_duration: given.then_some(LEASE / 8 * 7),
            additional_options: if given { &more } else { &[] },
        };
        let mut payload = vec![0; answer.buffer_len()];
        answer
            .emit(&mut DhcpPacket::new_unchecked(payload.as_mut_slice()))
            .ok()?;
        let to = match given && !asked.broadcast {
            true => sender.address,
            false => Ipv4Addr::BROADCAST,
        };
        let mac = match to.is_broadcast() {
            true => EthernetAddress::BROADCAST,
            false => sender.mac,
        };
        Some(udp((sender.router, 67), (to, 68), mac, &payload))
    }
}

/// What the rules need to know of a packet; none: it does not hold.
fn look(packet: &Ipv4Packet<&[u8]>) -> Option<Seen> {
    let protocol = packet.next_header();
    let mut seen = Seen {
        from: packet.src_addr(),
        to: packet.dst_addr(),
        protocol,
        ports: None,
        is: Is::First,
    };
    let payload = packet.payload();
    match packet.frag_offset() {
        0 => {}
        // It would be written over what was read of the first piece.
        1..64 => return None,
        _ => {
            seen.is = Is::Later;
            return Some(seen);
        }
    }
    match protocol {
        IpProtocol::Tcp => {
            let tcp = TcpPacket::new_unchecked(payload);
            // A first piece too short to say what it is.
            if payload.len() < 20 {
                return None;
            }
            seen.ports = Some((tcp.src_port(), tcp.dst_port()));
            if tcp.ack() || !tcp.syn() {
                seen.is = Is::Later;
            }
        }
        IpProtocol::Udp => {
            if payload.len() < 8 {
                return None;
            }
            let udp = UdpPacket::new_unchecked(payload);
            seen.ports = Some((udp.src_port(), udp.dst_port()));
        }
        IpProtocol::Icmp => {
            seen.is = match Icmpv4Message::from(*payload.first()?) {
                Icmpv4Message::EchoReply => Is::Later,
                Icmpv4Message::DstUnreachable | Icmpv4Message::TimeExceeded => Is::Trouble,
                _ => Is::First,
            };
        }
        _ => {}
    }
    Some(seen)
}

/// A frame for `to`, whose content is to be written.
fn ethernet(to: EthernetAddress, kind: EthernetProtocol, length: usize) -> Vec<u8> {
    let mut frame = vec![0; HEADER + length];
    let mut ethernet = EthernetFrame::new_unchecked(frame.as_mut_slice());
    ethernet.set_src_addr(ROUTER);
    ethernet.set_dst_addr(to);
    ethernet.set_ethertype(kind);
    frame
}

fn ip(
    (from, to): (Ipv4Addr, Ipv4Addr),
    mac: EthernetAddress,
    protocol: IpProtocol,
    payload: &[u8],
) -> Vec<u8> {
    let header = Ipv4Repr {
        src_addr: from,
        dst_addr: to,
        next_header: protocol,
        payload_len: payload.len(),
        hop_limit: 64,
    };
    let length = header.buffer_len();
    let mut frame = ethernet(mac, EthernetProtocol::Ipv4, length + payload.len());
    header.emit(
        &mut Ipv4Packet::new_unchecked(&mut frame[HEADER..]),
        &ChecksumCapabilities::default(),
    );
    frame[HEADER + length..].copy_from_slice(payload);
    frame
}

fn udp(
    from: (Ipv4Addr, u16),
    to: (Ipv4Addr, u16),
    mac: EthernetAddress,
    payload: &[u8],
) -> Vec<u8> {
    let header = UdpRepr {
        src_port: from.1,
        dst_port: to.1,
    };
    let packet = ip_packet((from.0, to.0), header, payload);
    let mut frame = ethernet(mac, EthernetProtocol::Ipv4, packet.len());
    frame[HEADER..].copy_from_slice(&packet);
    frame
}

/// A packet of UDP, whole.
pub(crate) fn ip_packet(
    (from, to): (Ipv4Addr, Ipv4Addr),
    header: UdpRepr,
    payload: &[u8],
) -> Vec<u8> {
    let mut packet = vec![0; header.header_len() + payload.len()];
    header.emit(
        &mut UdpPacket::new_unchecked(packet.as_mut_slice()),
        &IpAddress::Ipv4(from),
        &IpAddress::Ipv4(to),
        payload.len(),
        |buffer| buffer.copy_from_slice(payload),
        &ChecksumCapabilities::default(),
    );
    let mut frame = ip((from, to), ROUTER, IpProtocol::Udp, &packet);
    frame.split_off(HEADER)
}

/// Turns `frame` into the word that it was not delivered (`code`: why), for
/// who sent it.
fn refuse(frame: &mut Vec<u8>, seen: Seen, code: u8) -> Option<Did> {
    // Never about such a word itself, nor for a piece.
    if seen.is == Is::Trouble || (seen.is == Is::Later && seen.ports.is_none()) {
        return None;
    }
    let packet = Ipv4Packet::new_checked(&frame[HEADER..]).ok()?;
    let kept = usize::from(packet.header_len()) + 8;
    let sent = frame.get(HEADER..(HEADER + kept).min(frame.len()))?;
    let mut word = vec![3, code, 0, 0, 0, 0, 0, 0];
    if code == 4 {
        // Too long for the way: how long it may be.
        word[6..].copy_from_slice(&(NARROW as u16).to_be_bytes());
    }
    word.extend(sent);
    Icmpv4Packet::new_unchecked(word.as_mut_slice()).fill_checksum();
    let to = EthernetFrame::new_checked(frame.as_slice())
        .ok()?
        .src_addr();
    // It comes from who it was for: the router has no other address there.
    *frame = ip((seen.to, seen.from), to, IpProtocol::Icmp, &word);
    Some(Did::Back)
}

/// The name that is asked for, in lower case, and what of it (1: its
/// address). None: it is not one question.
fn question(asked: &[u8]) -> Option<(String, u16)> {
    let header = asked.get(..12)?;
    let is_question = header[2] & 0xf8 == 0 && header[4..6] == [0, 1];
    if !is_question {
        return None;
    }
    let end = question_end(asked)?;
    let kind = u16::from_be_bytes([asked[end - 4], asked[end - 3]]);
    let mut name = String::new();
    let mut at = 12;
    while let Some(length @ 1..) = asked.get(at).copied().map(usize::from) {
        if !name.is_empty() {
            name.push('.');
        }
        let label = asked.get(at + 1..at + 1 + length)?;
        name.push_str(&String::from_utf8_lossy(label).to_ascii_lowercase());
        at += 1 + length;
    }
    Some((name, kind))
}

/// Where the question ends.
fn question_end(asked: &[u8]) -> Option<usize> {
    let mut at = 12;
    loop {
        match asked.get(at).copied()? {
            0 => break,
            length @ 1..=63 => at += 1 + usize::from(length),
            // Said elsewhere: not in a question.
            _ => return None,
        }
        if at > 12 + 255 {
            return None;
        }
    }
    (at + 5 <= asked.len()).then_some(at + 5)
}

/// The answer to `asked`: these addresses, or `code` (3: no such name).
fn dns_answer(asked: &[u8], addresses: &[Ipv4Addr], code: u8) -> Vec<u8> {
    let end = question_end(asked).unwrap_or(asked.len().min(12));
    let mut answer = asked[..end].to_vec();
    if let Some(header) = answer.get_mut(2..12) {
        // An answer, that we are the ones to give; what was wanted (RD) is
        // said again, and is there.
        header[0] = 0x84 | (header[0] & 1);
        header[1] = 0x80 | code;
        header[2..].copy_from_slice(&[0, 1, 0, addresses.len() as u8, 0, 0, 0, 0]);
    }
    for address in addresses {
        // The name of the question, its address, for 30 seconds.
        answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 30, 0, 4]);
        answer.extend(address.octets());
    }
    answer
}
