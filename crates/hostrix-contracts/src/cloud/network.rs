//! The private networks: resources of the kind
//! [`Network`](super::ResourceKind::Network), and what is in them.
//!
//! A network is one document, its [`NetworkSpec`]: its addresses, its
//! subnets, what may talk to what, its routes, and who has which address.
//! Changed as a whole, against the version it was read at, two machines are
//! never given the same address.

use std::collections::BTreeSet;
use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use async_trait::async_trait;
use hostrix_core::error::{HostrixError, HostrixResult};
use hostrix_core::id::InstanceId;
pub use ipnet::Ipv4Net;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ResourceId;

/// The group of a member no other one was asked for.
pub const DEFAULT_GROUP: &str = "default";
/// The most subnets, groups or routes of a network.
pub const MAX_PARTS: usize = 64;
/// The most rules of a group, one way.
pub const MAX_RULES: usize = 100;
/// The most members of a network.
pub const MAX_MEMBERS: usize = 1000;
/// What the public card of a machine is in, on its server: no private
/// network is there.
pub const OUTSIDE: Ipv4Net = Ipv4Net::new_assert(Ipv4Addr::new(100, 127, 255, 0), 24);

/// What is particular to a private network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSpec {
    /// All of its addresses, chosen once.
    pub range: Ipv4Net,
    /// What its owner wants of it.
    #[serde(default)]
    pub plan: NetworkPlan,
    /// Who is in it, by address.
    #[serde(default)]
    pub members: Vec<Member>,
}

/// What the owner of a network writes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkPlan {
    /// Its parts: an address is in one of them.
    pub subnets: Vec<Subnet>,
    /// Who may talk to whom.
    pub groups: Vec<SecurityGroup>,
    /// What is reached through one of its machines.
    pub routes: Vec<NetworkRoute>,
}

/// A part of a network. Its first address is that of the router, which
/// also answers the names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subnet {
    /// Its name.
    pub name: String,
    /// Its addresses, among those of the network.
    pub range: Ipv4Net,
}

impl Subnet {
    /// The address of the router in it.
    pub fn router(&self) -> Ipv4Addr {
        self.range.hosts().next().unwrap_or(self.range.addr())
    }

    /// Whether a member may have this address.
    pub fn gives(&self, address: Ipv4Addr) -> bool {
        self.range.contains(&address)
            && address != self.range.network()
            && address != self.range.broadcast()
            && address != self.router()
    }
}

/// What the members that are in it may receive and send. In several, a
/// member may do what any of them lets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityGroup {
    /// Its name.
    pub name: String,
    /// What comes in; nothing else does, but the answers.
    #[serde(default)]
    pub inbound: Vec<SecurityRule>,
    /// What goes out; nothing else does, but the answers.
    #[serde(default = "everything")]
    pub outbound: Vec<SecurityRule>,
}

fn everything() -> Vec<SecurityRule> {
    vec![SecurityRule {
        protocol: Protocol::Any,
        ports: None,
        with: With::Any,
    }]
}

/// One thing that is let through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityRule {
    /// Of what.
    #[serde(default)]
    pub protocol: Protocol,
    /// To which ports, `443` or `8000-8100`; none: all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ports: Option<Ports>,
    /// Who with: where it comes from, or goes to.
    #[serde(default)]
    pub with: With,
}

/// What a packet is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// Whatever it is.
    #[default]
    Any,
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
    /// ICMP: `ping`.
    Icmp,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Protocol::Any => "any",
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
            Protocol::Icmp => "icmp",
        })
    }
}

impl FromStr for Protocol {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        [Self::Any, Self::Tcp, Self::Udp, Self::Icmp]
            .into_iter()
            .find(|p| p.to_string() == s)
            .ok_or_else(|| HostrixError::invalid(format!("`{s}` is not any, tcp, udp or icmp")))
    }
}

/// Ports that follow each other, both ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports(pub u16, pub u16);

impl Ports {
    /// Whether this port is one of them.
    pub fn has(self, port: u16) -> bool {
        (self.0..=self.1).contains(&port)
    }
}

impl fmt::Display for Ports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ports(one, last) if one == last => write!(f, "{one}"),
            Ports(first, last) => write!(f, "{first}-{last}"),
        }
    }
}

impl FromStr for Ports {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        let (first, last) = s.split_once('-').unwrap_or((s, s));
        match (first.trim().parse(), last.trim().parse()) {
            (Ok(first), Ok(last)) if 0 < first && first <= last => Ok(Self(first, last)),
            _ => Err(HostrixError::invalid(format!(
                "`{s}` is not a port (`443`) or several (`8000-8100`)"
            ))),
        }
    }
}

/// Who a rule is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum With {
    /// Anyone who can reach the network.
    #[default]
    Any,
    /// These addresses.
    Range(Ipv4Net),
    /// The members that are in this group.
    Group(String),
}

impl fmt::Display for With {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            With::Any => f.write_str("any"),
            With::Range(range) => range.fmt(f),
            With::Group(name) => write!(f, "group:{name}"),
        }
    }
}

impl FromStr for With {
    type Err = HostrixError;

    fn from_str(s: &str) -> HostrixResult<Self> {
        if s == "any" {
            return Ok(With::Any);
        }
        if let Some(name) = s.strip_prefix("group:") {
            return Ok(With::Group(name.to_owned()));
        }
        let alone = s.parse::<Ipv4Addr>().map(Ipv4Net::from);
        let range = s.parse::<Ipv4Net>().ok().or(alone.ok());
        range.map(With::Range).ok_or_else(|| {
            HostrixError::invalid(format!(
                "`{s}` is not `any`, addresses (`10.0.1.0/24`) or a group (`group:web`)"
            ))
        })
    }
}

macro_rules! as_text {
    ($($name:ident)*) => {$(
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = String::deserialize(d)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    )*};
}

as_text!(Ports With);

/// Addresses outside of the network, reached through one of its machines
/// that passes them on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkRoute {
    /// Which ones.
    pub to: Ipv4Net,
    /// The machine, in the network.
    pub via: ResourceId,
}

/// Who has an address of a network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The machine.
    pub id: ResourceId,
    /// Its address, for as long as it is in the network.
    pub address: Ipv4Addr,
    /// The groups it is in.
    pub groups: Vec<String>,
}

/// A name of a part of a network: that of a host in a name of the DNS.
fn check_name(what: &str, name: &str) -> HostrixResult<()> {
    let fine = (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if fine {
        return Ok(());
    }
    Err(HostrixError::invalid(format!(
        "`{name}` is not the name of a {what}: lower-case letters, digits and dashes"
    )))
}

fn meets(a: &Ipv4Net, b: &Ipv4Net) -> bool {
    a.contains(b) || b.contains(a)
}

/// Refuses addresses with something after the prefix: `10.0.1.5/24`.
fn check_range(range: &Ipv4Net) -> HostrixResult<()> {
    match range.trunc() == *range {
        true => Ok(()),
        false => Err(HostrixError::invalid(format!(
            "`{range}` is an address in {}: write that",
            range.trunc()
        ))),
    }
}

impl NetworkSpec {
    /// A network of these addresses, with one subnet, `main`, and what lets
    /// its members talk to each other.
    pub fn new(range: Ipv4Net) -> HostrixResult<Self> {
        let private = [
            Ipv4Net::new_assert(Ipv4Addr::new(10, 0, 0, 0), 8),
            Ipv4Net::new_assert(Ipv4Addr::new(172, 16, 0, 0), 12),
            Ipv4Net::new_assert(Ipv4Addr::new(192, 168, 0, 0), 16),
            Ipv4Net::new_assert(Ipv4Addr::new(100, 64, 0, 0), 10),
        ];
        check_range(&range)?;
        if !private.iter().any(|all| all.contains(&range)) || meets(&range, &OUTSIDE) {
            return Err(HostrixError::invalid(format!(
                "the addresses of a private network are in 10.0.0.0/8, 172.16.0.0/12, \
                 192.168.0.0/16 or 100.64.0.0/10, {OUTSIDE} left out"
            )));
        }
        if !(8..=28).contains(&range.prefix_len()) {
            return Err(HostrixError::invalid(
                "a network has a prefix between /8 and /28",
            ));
        }
        // The first /24, or all when it is smaller.
        let prefix = range.prefix_len().max(24);
        let main = Ipv4Net::new_assert(range.network(), prefix);
        let spec = Self {
            range,
            plan: NetworkPlan {
                subnets: vec![Subnet {
                    name: "main".into(),
                    range: main,
                }],
                groups: vec![SecurityGroup {
                    name: DEFAULT_GROUP.into(),
                    inbound: vec![SecurityRule {
                        protocol: Protocol::Any,
                        ports: None,
                        with: With::Range(range),
                    }],
                    outbound: everything(),
                }],
                routes: Vec::new(),
            },
            members: Vec::new(),
        };
        Ok(spec)
    }

    /// Whether it holds together.
    pub fn check(&self) -> HostrixResult<()> {
        let NetworkPlan {
            subnets,
            groups,
            routes,
        } = &self.plan;
        for (what, many) in [
            ("subnets", subnets.len()),
            ("groups", groups.len()),
            ("routes", routes.len()),
        ] {
            if many > MAX_PARTS {
                return Err(HostrixError::invalid(format!(
                    "a network has {MAX_PARTS} {what} at most"
                )));
            }
        }
        if self.members.len() > MAX_MEMBERS {
            return Err(HostrixError::LimitExceeded(format!(
                "a network has {MAX_MEMBERS} members at most"
            )));
        }
        for (i, subnet) in subnets.iter().enumerate() {
            check_name("subnet", &subnet.name)?;
            check_range(&subnet.range)?;
            if !self.range.contains(&subnet.range) || subnet.range.prefix_len() > 29 {
                return Err(HostrixError::invalid(format!(
                    "the subnet `{}` is not in {}, or is smaller than a /29",
                    subnet.name, self.range
                )));
            }
            for other in &subnets[..i] {
                if other.name == subnet.name || meets(&other.range, &subnet.range) {
                    return Err(HostrixError::invalid(format!(
                        "the subnets `{}` ({}) and `{}` ({}) have a name or addresses in common",
                        other.name, other.range, subnet.name, subnet.range
                    )));
                }
            }
        }
        let mut names = BTreeSet::new();
        for group in groups {
            check_name("group", &group.name)?;
            if !names.insert(group.name.as_str()) {
                return Err(HostrixError::invalid(format!(
                    "there are two groups `{}`",
                    group.name
                )));
            }
            if group.inbound.len().max(group.outbound.len()) > MAX_RULES {
                return Err(HostrixError::invalid(format!(
                    "a group has {MAX_RULES} rules at most, each way"
                )));
            }
        }
        if !names.contains(DEFAULT_GROUP) {
            return Err(HostrixError::invalid(format!(
                "the group `{DEFAULT_GROUP}` stays: the members no other one was asked for are in it"
            )));
        }
        for group in groups {
            for rule in group.inbound.iter().chain(&group.outbound) {
                match &rule.with {
                    With::Group(name) if !names.contains(name.as_str()) => {
                        return Err(HostrixError::invalid(format!(
                            "a rule of `{}` is about the group `{name}`, which is not there",
                            group.name
                        )));
                    }
                    With::Range(range) => check_range(range)?,
                    _ => {}
                }
                if rule.ports.is_some() && !matches!(rule.protocol, Protocol::Tcp | Protocol::Udp) {
                    return Err(HostrixError::invalid(format!(
                        "a rule of `{}` has ports: it is about tcp, or udp",
                        group.name
                    )));
                }
            }
        }
        for (i, route) in routes.iter().enumerate() {
            check_range(&route.to)?;
            let apart = !meets(&route.to, &self.range) && !meets(&route.to, &OUTSIDE);
            if !apart || route.to.prefix_len() == 0 {
                return Err(HostrixError::invalid(format!(
                    "no route to {}: it is in the network already, or it is everything",
                    route.to
                )));
            }
            if routes[..i].iter().any(|other| other.to == route.to) {
                return Err(HostrixError::invalid(format!(
                    "there are two routes to {}",
                    route.to
                )));
            }
            if !self.members.iter().any(|member| member.id == route.via) {
                return Err(HostrixError::Conflict(format!(
                    "the route to {} goes through a machine that is not in the network",
                    route.to
                )));
            }
        }
        let mut addresses = BTreeSet::new();
        for member in &self.members {
            let address = member.address;
            if self.subnet_of(address).is_none() {
                return Err(HostrixError::Conflict(format!(
                    "a machine has {address}, which would be in no subnet: it leaves first"
                )));
            }
            if !addresses.insert(address) {
                return Err(HostrixError::Conflict(format!("{address} is taken")));
            }
            for group in &member.groups {
                if !names.contains(group.as_str()) {
                    return Err(HostrixError::Conflict(format!(
                        "the machine at {address} is in the group `{group}`, which is not there"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The subnet a member of this address is in.
    pub fn subnet_of(&self, address: Ipv4Addr) -> Option<&Subnet> {
        self.plan.subnets.iter().find(|s| s.gives(address))
    }

    /// The first address nobody has in `subnet`; in any, without one.
    pub fn free(&self, subnet: Option<&str>) -> HostrixResult<Ipv4Addr> {
        let taken: BTreeSet<Ipv4Addr> = self.members.iter().map(|m| m.address).collect();
        let wanted = |s: &&Subnet| subnet.is_none_or(|name| s.name == name);
        let mut subnets = self.plan.subnets.iter().filter(wanted).peekable();
        if let Some(name) = subnet
            && subnets.peek().is_none()
        {
            return Err(HostrixError::not_found("subnet", name));
        }
        subnets
            .flat_map(|s| s.range.hosts().filter(|address| s.gives(*address)))
            .find(|address| !taken.contains(address))
            .ok_or_else(|| HostrixError::LimitExceeded("no address is left".into()))
    }
}

/// Where the frames of a machine on its private network pass, on its host:
/// what it sends is received here, what is sent here it receives.
#[async_trait]
pub trait Wire: Send + Sync {
    /// The next frame it sends, in `frame`.
    async fn receive(&self, frame: &mut Vec<u8>) -> std::io::Result<()>;

    /// Gives it a frame; lost when it does not take it, as on any network.
    fn send(&self, frame: &[u8]);

    /// Whether it still is where the machine sends.
    fn is_there(&self) -> bool {
        true
    }
}

/// The card of a machine on its private network, the same for ever.
pub fn private_mac(id: InstanceId) -> [u8; 6] {
    let tail = id.as_uuid().as_bytes();
    [0x52, 0x54, 0x01, tail[13], tail[14], tail[15]]
}
