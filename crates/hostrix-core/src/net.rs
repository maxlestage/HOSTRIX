//! Which addresses are on the Internet, and those this server has there.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

/// Whether `ip` is on the Internet: not this server, its network, nor a
/// network that leads there under another number.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let within = |[a, b, c, d]: [u8; 4], bits: u32| {
        let mask = u32::MAX << (32 - bits);
        u32::from(ip) & mask == u32::from(Ipv4Addr::new(a, b, c, d))
    };
    let reserved = [
        ([0, 0, 0, 0], 8),       // this network, unspecified
        ([10, 0, 0, 0], 8),      // private
        ([100, 64, 0, 0], 10),   // of the provider (CGNAT)
        ([127, 0, 0, 0], 8),     // loopback
        ([169, 254, 0, 0], 16),  // link-local, the metadata of clouds
        ([172, 16, 0, 0], 12),   // private
        ([192, 0, 0, 0], 24),    // protocols
        ([192, 0, 2, 0], 24),    // documentation
        ([192, 88, 99, 0], 24),  // 6to4 relays
        ([192, 168, 0, 0], 16),  // private
        ([198, 18, 0, 0], 15),   // benchmarks
        ([198, 51, 100, 0], 24), // documentation
        ([203, 0, 113, 0], 24),  // documentation
        ([224, 0, 0, 0], 3),     // multicast, reserved, broadcast
    ];
    !reserved.iter().any(|(net, bits)| within(*net, *bits))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    // 2000::/3 is all of the Internet. Outside: loopback, link-local, ULA,
    // multicast, and the IPv4 addresses written in IPv6 (mapped, NAT64).
    a & 0xE000 == 0x2000
        // Protocols and tunnels (Teredo).
        && !(a == 0x2001 && b < 0x0200)
        // Documentation.
        && !(a == 0x2001 && b == 0x0DB8)
        && !(a == 0x3FFF && b < 0x1000)
        // 6to4: an IPv4 address, whatever it is.
        && a != 0x2002
}

/// The addresses this server has on the Internet: those its packets leave
/// with. None behind a router that translates them.
pub fn own() -> Vec<IpAddr> {
    let leaves = |from: &str, to: &str| {
        let socket = UdpSocket::bind(from).ok()?;
        // Nothing is sent: the system only chooses the way.
        socket.connect((to, 53)).ok()?;
        socket.local_addr().ok().as_ref().map(SocketAddr::ip)
    };
    [
        leaves("0.0.0.0:0", "1.1.1.1"),
        leaves("[::]:0", "2606:4700:4700::1111"),
    ]
    .into_iter()
    .flatten()
    .filter(|ip| public(*ip))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_it_says_of_itself_is_on_the_internet() {
        assert!(own().into_iter().all(public));
        for ip in ["127.0.0.1", "10.0.0.4", "100.64.0.1", "::1", "fe80::1"] {
            assert!(ip.parse().is_ok_and(|ip| !public(ip)), "{ip}");
        }
    }
}
