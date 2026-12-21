//! Addresses and networks: `203.0.113.7`, `203.0.113.0/24`, `2001:db8::/32`.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

/// An address as the firewall sees it: an IPv4 address written in IPv6
/// (`::ffff:203.0.113.7`, as a dual-stack server logs it) is the IPv4
/// address.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// A network: an address and how many of its leading bits are fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cidr {
    address: IpAddr,
    prefix: u8,
}

impl Cidr {
    /// The network of `address` with `prefix` fixed bits (its other bits
    /// are cleared).
    pub fn new(address: IpAddr, prefix: u8) -> HostrixResult<Self> {
        let address = canonical(address);
        let max = if address.is_ipv4() { 32 } else { 128 };
        if prefix > max {
            return Err(HostrixError::Config(format!(
                "`{address}/{prefix}`: an {} network has at most {max} bits",
                if address.is_ipv4() { "IPv4" } else { "IPv6" }
            )));
        }
        let address = match address {
            IpAddr::V4(v4) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
                IpAddr::V4((u32::from(v4) & mask).into())
            }
            IpAddr::V6(v6) => {
                let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
                IpAddr::V6((u128::from(v6) & mask).into())
            }
        };
        Ok(Cidr { address, prefix })
    }

    /// The network of one address.
    pub fn host(address: IpAddr) -> Self {
        let address = canonical(address);
        let prefix = if address.is_ipv4() { 32 } else { 128 };
        Cidr { address, prefix }
    }

    /// Its first address.
    pub fn address(&self) -> IpAddr {
        self.address
    }

    /// How many leading bits are fixed.
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    /// Whether it is an IPv4 network.
    pub fn is_ipv4(&self) -> bool {
        self.address.is_ipv4()
    }

    /// Whether `ip` is in it.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        ip.is_ipv4() == self.is_ipv4()
            && Cidr::new(ip, self.prefix).is_ok_and(|network| network.address == self.address)
    }
}

impl FromStr for Cidr {
    type Err = HostrixError;

    fn from_str(text: &str) -> HostrixResult<Self> {
        let text = text.trim();
        let invalid = || HostrixError::Config(format!("`{text}` is not an address or a network"));
        match text.split_once('/') {
            None => text.parse().map(Cidr::host).map_err(|_| invalid()),
            Some((address, prefix)) => {
                let address: IpAddr = address.parse().map_err(|_| invalid())?;
                let prefix: u8 = prefix.parse().map_err(|_| invalid())?;
                Cidr::new(address, prefix)
            }
        }
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn networks_are_read_and_contain_their_addresses() {
        let net: Cidr = "203.0.113.77/24".parse().unwrap();
        assert_eq!(net.to_string(), "203.0.113.0/24");
        assert!(net.contains(ip("203.0.113.1")));
        assert!(net.contains(ip("::ffff:203.0.113.200")));
        assert!(!net.contains(ip("203.0.114.1")));
        assert!(!net.contains(ip("2001:db8::1")));

        let host: Cidr = "198.51.100.9".parse().unwrap();
        assert_eq!(host.to_string(), "198.51.100.9/32");
        assert!(host.contains(ip("198.51.100.9")));
        assert!(!host.contains(ip("198.51.100.10")));

        let v6: Cidr = "2001:db8:abcd::1/48".parse().unwrap();
        assert_eq!(v6.to_string(), "2001:db8:abcd::/48");
        assert!(v6.contains(ip("2001:db8:abcd:ffff::9")));
        assert!(!v6.contains(ip("2001:db8:abce::1")));
        assert!(!v6.contains(ip("203.0.113.1")));

        let all: Cidr = "0.0.0.0/0".parse().unwrap();
        assert!(all.contains(ip("8.8.8.8")));
        assert!(!all.contains(ip("::1")));
    }

    #[test]
    fn what_is_not_a_network_is_refused() {
        for text in [
            "",
            "server",
            "203.0.113.1/33",
            "2001:db8::/129",
            "1.2.3.4/x",
            "1.2.3/8",
        ] {
            assert!(text.parse::<Cidr>().is_err(), "{text}");
        }
    }

    #[test]
    fn mapped_addresses_are_ipv4() {
        assert_eq!(canonical(ip("::ffff:192.0.2.1")), ip("192.0.2.1"));
        assert_eq!(canonical(ip("2001:db8::1")), ip("2001:db8::1"));
    }
}
