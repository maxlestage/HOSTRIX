//! What the firewall lets in ([`Policy`]), written as an nftables script:
//! the whole table at once ([`Policy::ruleset`]), or a ban added or lifted
//! ([`ban_script`], [`unban_script`]).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::net::IpAddr;

use hostrix_core::clock::Timestamp;
use serde::{Deserialize, Serialize};

use crate::cidr::Cidr;

/// The nftables table of HOSTRIX (family `inet`: IPv4 and IPv6). HOSTRIX
/// touches no other table: Docker's, or those of the administrator, stay.
pub const TABLE: &str = "hostrix";

/// Where a provider answers, to whoever asks from the server, what it was
/// made with: at some, its keys.
pub const METADATA: [&str; 2] = ["ip daddr 169.254.169.254", "ip6 daddr fd00:ec2::254"];

/// What comes in. Everything else is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// The SSH ports: open, each address limited to
    /// [`Policy::ssh_connections_per_minute`] new connections.
    pub ssh_ports: Vec<u16>,
    /// The other TCP ports open to all (the proxy: 80 and 443).
    pub tcp_ports: Vec<u16>,
    /// The UDP ports open to all.
    pub udp_ports: Vec<u16>,
    /// New SSH connections an address may open in a minute (as many at once).
    pub ssh_connections_per_minute: u32,
    /// Whether the server answers ping (10 a second at most).
    pub ping: bool,
    /// Networks let in on every port and never banned: the administrator's.
    pub trusted: Vec<Cidr>,
    /// Interfaces let in on every port: the containers' bridge (`docker0`),
    /// for them to reach the service ports of the server. `br-*` names
    /// every interface starting with `br-`.
    pub trusted_interfaces: Vec<String>,
    /// Whether what runs here, root apart, may ask the provider about this
    /// server ([`METADATA`]).
    pub metadata: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            ssh_ports: vec![22],
            tcp_ports: vec![80, 443],
            udp_ports: Vec::new(),
            ssh_connections_per_minute: 6,
            ping: true,
            trusted: Vec::new(),
            trusted_interfaces: vec!["docker0".to_owned()],
            metadata: false,
        }
    }
}

/// An address kept out until a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ban {
    /// The address.
    pub address: IpAddr,
    /// When it may come back.
    pub until: Timestamp,
    /// Its how-manieth ban: each one lasts twice the one before.
    pub offence: u32,
}

impl Ban {
    /// The seconds left, at least one; none once over.
    pub fn seconds_left(&self, now: Timestamp) -> Option<i64> {
        let left = (self.until - now).num_seconds();
        (self.until > now).then_some(left.max(1))
    }
}

/// Whether `name` can be an interface name (written in the script as is).
pub fn valid_interface(name: &str) -> bool {
    let stem = name.strip_suffix('*').unwrap_or(name);
    !stem.is_empty()
        && name.len() < 16
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

fn set_name(address: &IpAddr, stem: &str) -> String {
    format!("{stem}{}", if address.is_ipv4() { 4 } else { 6 })
}

fn element(ban: &Ban, now: Timestamp) -> Option<String> {
    ban.seconds_left(now)
        .map(|left| format!("{} timeout {left}s", ban.address))
}

/// The script banning `ban.address` until `ban.until`: in one transaction,
/// so a ban made again starts over.
pub fn ban_script(ban: &Ban, now: Timestamp) -> Option<String> {
    let element = element(ban, now)?;
    let set = set_name(&ban.address, "banned");
    let address = ban.address;
    Some(format!(
        "add element inet {TABLE} {set} {{ {element} }}\n\
         delete element inet {TABLE} {set} {{ {address} }}\n\
         add element inet {TABLE} {set} {{ {element} }}\n"
    ))
}

/// The script lifting the ban of `address` (if any).
pub fn unban_script(address: IpAddr) -> String {
    let set = set_name(&address, "banned");
    format!(
        "add element inet {TABLE} {set} {{ {address} timeout 1s }}\n\
         delete element inet {TABLE} {set} {{ {address} }}\n"
    )
}

fn ports(ports: impl IntoIterator<Item = u16>) -> String {
    let ports: BTreeSet<u16> = ports.into_iter().collect();
    let list: Vec<String> = ports.iter().map(u16::to_string).collect();
    format!("{{ {} }}", list.join(", "))
}

/// `ports` as the kernel lists them: in order, one port without braces.
fn listed_ports(ports: &BTreeSet<u16>) -> String {
    let said: Vec<String> = ports.iter().map(u16::to_string).collect();
    match said.as_slice() {
        [one] => one.clone(),
        _ => format!("{{ {} }}", said.join(", ")),
    }
}

impl Policy {
    /// What is wrong with it, in sentences.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ssh_ports.is_empty() {
            out.push("no SSH port: the server could no longer be reached".to_owned());
        }
        let all = self
            .ssh_ports
            .iter()
            .chain(&self.tcp_ports)
            .chain(&self.udp_ports);
        if all.clone().any(|port| *port == 0) {
            out.push("port 0 cannot be opened".to_owned());
        }
        if !(1..=10_000).contains(&self.ssh_connections_per_minute) {
            out.push(format!(
                "{} new SSH connections a minute: from 1 to 10000",
                self.ssh_connections_per_minute
            ));
        }
        for name in &self.trusted_interfaces {
            if !valid_interface(name) {
                out.push(format!("`{name}` is not an interface name"));
            }
        }
        out
    }

    /// What the table read back must hold for the server to stay
    /// reachable: the chain that drops, and each SSH port let in.
    pub fn must_hold(&self) -> Vec<String> {
        let mut holding = vec!["policy drop".to_owned(), "iif \"lo\" accept".to_owned()];
        let open: BTreeSet<u16> = self
            .ssh_ports
            .iter()
            .chain(&self.tcp_ports)
            .copied()
            .collect();
        holding.push(format!("tcp dport {} accept", listed_ports(&open)));
        holding
    }

    /// The whole table, `bans` included, as `nft -f` reads it: the table
    /// is replaced in one transaction, never left half written nor open.
    pub fn ruleset(&self, bans: &[Ban], now: Timestamp) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "# The firewall of HOSTRIX, replaced as a whole on each change."
        );
        let _ = writeln!(s, "table inet {TABLE}");
        let _ = writeln!(s, "delete table inet {TABLE}");
        let _ = writeln!(s, "table inet {TABLE} {{");

        for family in [4, 6] {
            let kind = if family == 4 {
                "ipv4_addr"
            } else {
                "ipv6_addr"
            };
            let trusted: Vec<String> = self
                .trusted
                .iter()
                .filter(|net| net.is_ipv4() == (family == 4))
                .map(Cidr::to_string)
                .collect();
            let banned: Vec<String> = bans
                .iter()
                .filter(|ban| ban.address.is_ipv4() == (family == 4))
                .filter_map(|ban| element(ban, now))
                .collect();
            let elements = |list: &[String]| {
                if list.is_empty() {
                    String::new()
                } else {
                    format!(" elements = {{ {} }};", list.join(", "))
                }
            };
            let _ = writeln!(
                s,
                "\tset trusted{family} {{ type {kind}; flags interval;{} }}",
                elements(&trusted)
            );
            let _ = writeln!(
                s,
                "\tset banned{family} {{ type {kind}; flags timeout;{} }}",
                elements(&banned)
            );
            let _ = writeln!(
                s,
                "\tset ssh{family} {{ type {kind}; size 65535; flags dynamic, timeout; timeout 1m; }}"
            );
        }

        let _ = writeln!(s);
        let _ = writeln!(s, "\tchain input {{");
        let _ = writeln!(
            s,
            "\t\ttype filter hook input priority filter; policy drop;"
        );
        let _ = writeln!(s, "\t\tiif \"lo\" accept");
        let _ = writeln!(s, "\t\tct state established,related accept");
        let _ = writeln!(s, "\t\tct state invalid drop");
        for name in self
            .trusted_interfaces
            .iter()
            .filter(|n| valid_interface(n))
        {
            let _ = writeln!(s, "\t\tiifname \"{name}\" accept");
        }
        let _ = writeln!(s, "\t\tip saddr @trusted4 accept");
        let _ = writeln!(s, "\t\tip6 saddr @trusted6 accept");
        let _ = writeln!(s, "\t\tip saddr @banned4 drop");
        let _ = writeln!(s, "\t\tip6 saddr @banned6 drop");
        // What IPv4 and IPv6 need to work at all: errors, and the
        // neighbours of IPv6; the addresses given by DHCP.
        let _ = writeln!(
            s,
            "\t\ticmp type {{ destination-unreachable, time-exceeded, parameter-problem }} accept"
        );
        let _ = writeln!(
            s,
            "\t\ticmpv6 type {{ destination-unreachable, packet-too-big, time-exceeded, parameter-problem, nd-router-advert, nd-neighbor-solicit, nd-neighbor-advert }} accept"
        );
        let _ = writeln!(s, "\t\tudp sport 67 udp dport 68 accept");
        let _ = writeln!(s, "\t\tudp sport 547 udp dport 546 accept");
        if self.ping {
            let _ = writeln!(s, "\t\ticmp type echo-request limit rate 10/second accept");
            let _ = writeln!(
                s,
                "\t\ticmpv6 type echo-request limit rate 10/second accept"
            );
        }
        if !self.ssh_ports.is_empty() {
            let ssh = ports(self.ssh_ports.iter().copied());
            let rate = self.ssh_connections_per_minute;
            for (family, field) in [(4, "ip saddr"), (6, "ip6 saddr")] {
                let _ = writeln!(
                    s,
                    "\t\ttcp dport {ssh} ct state new add @ssh{family} {{ {field} limit rate over {rate}/minute burst {rate} packets }} drop"
                );
            }
        }
        let tcp: Vec<u16> = self
            .ssh_ports
            .iter()
            .chain(&self.tcp_ports)
            .copied()
            .collect();
        if !tcp.is_empty() {
            // Written as the kernel lists it: what is read back is compared.
            let open: BTreeSet<u16> = tcp.into_iter().collect();
            let _ = writeln!(s, "\t\ttcp dport {} accept", listed_ports(&open));
        }
        if !self.udp_ports.is_empty() {
            let _ = writeln!(
                s,
                "\t\tudp dport {} accept",
                ports(self.udp_ports.iter().copied())
            );
        }
        let _ = writeln!(s, "\t}}");
        if !self.metadata {
            // By HTTP only: some providers answer the names there too. What
            // root runs (cloud-init) still asks.
            for (chain, who) in [("output", "meta skuid != 0 "), ("forward", "")] {
                let _ = writeln!(s, "\n\tchain {chain} {{");
                let _ = writeln!(
                    s,
                    "\t\ttype filter hook {chain} priority filter; policy accept;"
                );
                for to in METADATA {
                    let _ = writeln!(
                        s,
                        "\t\t{to} tcp dport {{ 80, 443 }} {who}reject with tcp reset"
                    );
                }
                let _ = writeln!(s, "\t}}");
            }
        }
        let _ = writeln!(s, "}}");
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn now() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
    }

    fn ban(address: &str, minutes: i64) -> Ban {
        Ban {
            address: address.parse().unwrap(),
            until: now() + chrono::Duration::minutes(minutes),
            offence: 1,
        }
    }

    #[test]
    fn the_default_lets_in_ssh_and_the_web_only() {
        let script = Policy::default().ruleset(&[], now());
        assert!(script.starts_with("# The firewall of HOSTRIX"));
        assert!(script.contains("table inet hostrix\ndelete table inet hostrix\n"));
        assert!(script.contains("policy drop;"));
        assert!(script.contains("tcp dport { 22, 80, 443 } accept"));
        assert!(script.contains(
            "tcp dport { 22 } ct state new add @ssh4 { ip saddr limit rate over 6/minute burst 6 packets } drop"
        ));
        assert!(script.contains("add @ssh6 { ip6 saddr limit rate over 6/minute"));
        assert!(script.contains("iifname \"docker0\" accept"));
        assert!(script.contains("icmp type echo-request limit rate 10/second accept"));
        assert!(script.contains("nd-neighbor-solicit"));
        assert!(script.contains("udp sport 67 udp dport 68 accept"));
        let asks = "ip daddr 169.254.169.254 tcp dport { 80, 443 }";
        assert!(script.contains(&format!("{asks} meta skuid != 0 reject")));
        assert!(script.contains(&format!("{asks} reject")), "containers");
        let told = Policy {
            metadata: true,
            ..Policy::default()
        };
        assert!(!told.ruleset(&[], now()).contains("169.254"));
        assert!(!script.contains("udp dport {"));
        assert!(!script.contains("elements"));
        // The rate limit comes before the port is let in.
        assert!(script.find("add @ssh4").unwrap() < script.find("tcp dport { 22, 80").unwrap());
        // Bans before anything is let in, trusted networks before bans.
        assert!(script.find("@trusted4 accept").unwrap() < script.find("@banned4 drop").unwrap());
        assert!(script.find("@banned4 drop").unwrap() < script.find("icmp type").unwrap());
    }

    #[test]
    fn bans_trusted_networks_and_ports_are_written_in() {
        let policy = Policy {
            ssh_ports: vec![2222, 22],
            tcp_ports: vec![443, 80, 443],
            udp_ports: vec![443],
            ssh_connections_per_minute: 3,
            ping: false,
            trusted: vec![
                "198.51.100.0/24".parse().unwrap(),
                "2001:db8::/32".parse().unwrap(),
            ],
            trusted_interfaces: vec!["br-*".to_owned()],
            metadata: true,
        };
        let bans = [
            ban("203.0.113.5", 60),
            ban("2001:db8:1::5", 2),
            ban("203.0.113.6", -1),
        ];
        let script = policy.ruleset(&bans, now());
        assert!(script.contains(
            "set trusted4 { type ipv4_addr; flags interval; elements = { 198.51.100.0/24 }; }"
        ));
        assert!(script.contains(
            "set trusted6 { type ipv6_addr; flags interval; elements = { 2001:db8::/32 }; }"
        ));
        assert!(script.contains("set banned4 { type ipv4_addr; flags timeout; elements = { 203.0.113.5 timeout 3600s }; }"));
        assert!(script.contains("elements = { 2001:db8:1::5 timeout 120s }"));
        assert!(
            !script.contains("203.0.113.6"),
            "an expired ban is left out"
        );
        assert!(script.contains("tcp dport { 22, 80, 443, 2222 } accept"));
        assert!(script.contains("tcp dport { 22, 2222 } ct state new add @ssh4 { ip saddr limit rate over 3/minute burst 3 packets }"));
        assert!(script.contains("udp dport { 443 } accept"));
        assert!(script.contains("iifname \"br-*\" accept"));
        assert!(!script.contains("echo-request"));
    }

    #[test]
    fn a_ban_is_made_again_from_scratch_and_lifted() {
        let script = ban_script(&ban("203.0.113.5", 60), now()).unwrap();
        assert_eq!(
            script,
            "add element inet hostrix banned4 { 203.0.113.5 timeout 3600s }\n\
             delete element inet hostrix banned4 { 203.0.113.5 }\n\
             add element inet hostrix banned4 { 203.0.113.5 timeout 3600s }\n"
        );
        assert!(ban_script(&ban("203.0.113.5", -1), now()).is_none());
        assert_eq!(
            unban_script("2001:db8::7".parse().unwrap()),
            "add element inet hostrix banned6 { 2001:db8::7 timeout 1s }\n\
             delete element inet hostrix banned6 { 2001:db8::7 }\n"
        );
    }

    #[test]
    fn a_policy_that_would_lock_out_or_inject_is_refused() {
        assert!(Policy::default().problems().is_empty());
        let policy = Policy {
            ssh_ports: Vec::new(),
            tcp_ports: vec![0],
            ssh_connections_per_minute: 0,
            trusted_interfaces: vec!["eth0\" accept; #".to_owned(), String::new(), "*".to_owned()],
            ..Policy::default()
        };
        let problems = policy.problems();
        assert_eq!(problems.len(), 6, "{problems:?}");
        assert!(problems[0].contains("no SSH port"));
        // An invalid name never reaches the script.
        assert!(!policy.ruleset(&[], now()).contains("eth0\""));
        assert!(
            valid_interface("docker0") && valid_interface("br-*") && valid_interface("eth0.10")
        );
        assert!(!valid_interface("averyveryverylongname"));
    }
}
