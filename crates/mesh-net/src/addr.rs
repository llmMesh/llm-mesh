//! What an address says about the path to its owner.
//!
//! An IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) counts as the IPv4 address in it throughout.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use libp2p::multiaddr::Protocol;
use libp2p::{Multiaddr, PeerId};

use crate::{Link, Transport};

/// The link that a connection to `addr` is, where `own` are this node's own addresses.
///
/// [`Link::None`] for an address that is neither relayed nor an IP address over QUIC or TCP: a DNS
/// name, for example, or a transport this node does not speak.
pub(crate) fn link_of(addr: &Multiaddr, own: &[IpAddr]) -> Link {
    if is_relayed(addr) {
        return Link::Relayed;
    }
    let Some(ip) = ip_of(addr) else {
        return Link::None;
    };
    let mut parts = addr
        .iter()
        .skip(1)
        .filter(|part| !matches!(part, Protocol::P2p(_)));
    let transport = match (parts.next(), parts.next(), parts.next()) {
        (Some(Protocol::Udp(_)), Some(Protocol::QuicV1), None) => Transport::Quic,
        (Some(Protocol::Tcp(_)), None, None) => Transport::Tcp,
        _ => return Link::None,
    };
    Link::Direct {
        transport,
        family: ip.into(),
        lan: same_lan(ip, own),
    }
}

/// The IP address that `addr` starts with, if any.
pub(crate) fn ip_of(addr: &Multiaddr) -> Option<IpAddr> {
    match addr.iter().next()? {
        Protocol::Ip4(ip) => Some(IpAddr::V4(ip)),
        Protocol::Ip6(ip) => Some(IpAddr::V6(ip).to_canonical()),
        _ => None,
    }
}

/// Whether the path goes through a relay.
pub(crate) fn is_relayed(addr: &Multiaddr) -> bool {
    addr.iter().any(|part| part == Protocol::P2pCircuit)
}

/// The relay that `addr` goes through. `None` if there is none, or if it is not named: a relay that
/// connected to this node by itself is not.
///
/// An address can hold any names before the relay's. Only the last one is proven when the relay is
/// dialled there.
pub(crate) fn relay_in(addr: &Multiaddr) -> Option<PeerId> {
    let mut before = None;
    for part in addr {
        match (part, before) {
            (Protocol::P2pCircuit, relay) => return relay,
            (Protocol::P2p(peer), _) => before = Some(peer),
            _ => {}
        }
    }
    None
}

/// Whether the address means the same machine from anywhere on the internet.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

/// Whether the address is for use inside a home or an office, or inside this machine.
pub(crate) fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback(),
    }
}

/// Whether the address holds only on one cable or radio, which it does not name.
pub(crate) fn is_link_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let this_network = a == 0; // 0/8, the unspecified address included
    let carrier_nat = a == 100 && (64..128).contains(&b); // 100.64/10
    let protocol_assignments = [a, b, c] == [192, 0, 0]; // what phones on IPv6-only networks have
    let reserved = a >= 240; // 240/4, broadcast included
    !(this_network
        || carrier_nat
        || protocol_assignments
        || reserved
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation())
}

/// Public IPv6 is all in 2000::/3. Loopback, unspecified, link-local, unique-local and multicast
/// addresses are outside it.
fn is_public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    let documentation = (a, b) == (0x2001, 0x0db8) || (a == 0x3fff && b < 0x1000);
    a & 0xe000 == 0x2000 && !documentation
}

/// Whether `a` is in the same IPv4 /24 or IPv6 /64 as one of `own`. Loopback and unspecified
/// addresses are on no LAN.
pub(crate) fn same_lan(a: IpAddr, own: &[IpAddr]) -> bool {
    let a = a.to_canonical();
    on_a_lan(a)
        && own
            .iter()
            .map(IpAddr::to_canonical)
            .any(|own| on_a_lan(own) && same_subnet(a, own))
}

fn on_a_lan(ip: IpAddr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified()
}

fn same_subnet(a: IpAddr, b: IpAddr) -> bool {
    match (a, b) {
        (IpAddr::V4(a), IpAddr::V4(b)) => a.octets()[..3] == b.octets()[..3],
        (IpAddr::V6(a), IpAddr::V6(b)) => a.segments()[..4] == b.segments()[..4],
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Family;

    const RELAY: &str = "12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN";

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn link(addr: &str, own: &[&str]) -> Link {
        let own: Vec<_> = own.iter().map(|text| ip(text)).collect();
        link_of(&addr.parse().unwrap(), &own)
    }

    #[test]
    fn public_addresses() {
        for text in [
            "10.1.2.3",
            "192.168.0.9",
            "172.16.0.1",
            "172.20.1.1",
            "172.31.255.255",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.1.1",
            "127.0.0.1",
            "0.0.0.0",
            "0.1.2.3",
            "192.0.0.4",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.251",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "febf::1",
            "fc00::1",
            "fd00::1",
            "ff02::1",
            "2001:db8::1",
            "3fff::1",
            "::ffff:192.168.0.9",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public(ip(text)), "{text}");
        }
        for text in [
            "82.64.1.1",
            "172.15.0.1",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "223.255.255.1",
            "2a01:e0a::1",
            "2001:4860::1",
            "3fff:1000::1",
            "::ffff:82.64.1.1",
        ] {
            assert!(is_public(ip(text)), "{text}");
        }
    }

    #[test]
    fn local_addresses() {
        for text in [
            "10.1.2.3",
            "192.168.0.9",
            "172.20.1.1",
            "127.0.0.1",
            "::1",
            "fd00::1",
            "::ffff:192.168.0.9",
        ] {
            assert!(is_local(ip(text)) && !is_link_local(ip(text)), "{text}");
        }
        for text in ["169.254.1.1", "fe80::1"] {
            assert!(!is_local(ip(text)) && is_link_local(ip(text)), "{text}");
        }
        for text in ["82.64.1.1", "0.0.0.0", "::", "100.64.0.1", "224.0.0.251"] {
            assert!(!is_local(ip(text)) && !is_link_local(ip(text)), "{text}");
        }
    }

    #[test]
    fn same_lan_rules() {
        let same = |a: &str, own: &[&str]| {
            let own: Vec<_> = own.iter().map(|text| ip(text)).collect();
            same_lan(ip(a), &own)
        };
        assert!(same("192.168.1.20", &["192.168.1.5"]));
        assert!(!same("192.168.1.20", &["192.168.2.5"]));
        assert!(same("192.168.1.20", &["192.168.2.5", "192.168.1.5"]));
        assert!(!same("192.168.1.20", &[]));
        assert!(same("fd00:1:2:3::9", &["fd00:1:2:3::1"]));
        assert!(!same("fd00:1:2:4::9", &["fd00:1:2:3::1"]));
        assert!(same("2a01:e0a:1:2::9", &["2a01:e0a:1:2:aaaa::1"]));
        assert!(!same("2a01:e0a:1:3::9", &["2a01:e0a:1:2:aaaa::1"]));
        // Loopback and unspecified addresses are on no LAN.
        for text in ["127.0.0.1", "0.0.0.0", "::1", "::"] {
            assert!(!same(text, &[text]), "{text}");
        }
        assert!(!same("0.0.0.9", &["0.0.0.0"]));
        assert!(!same("::9", &["::1", "::"]));
        // The two families never meet; an IPv4-mapped address is an IPv4 one.
        assert!(!same("192.168.1.20", &["fd00:1:2:3::1"]));
        assert!(!same("fd00:1:2:3::1", &["192.168.1.20"]));
        assert!(!same("::ffff:192.168.1.20", &["::ffff:82.64.1.1"]));
        assert!(same("::ffff:192.168.1.20", &["192.168.1.5"]));
    }

    #[test]
    fn link_of_addresses() {
        let direct = |transport, family, lan| Link::Direct {
            transport,
            family,
            lan,
        };
        let own = ["192.168.1.5", "2a01:e0a:1:2::1"];
        assert_eq!(
            link("/ip4/82.64.1.1/udp/1/quic-v1", &own),
            direct(Transport::Quic, Family::V4, false)
        );
        assert_eq!(
            link("/ip4/192.168.1.20/tcp/1", &own),
            direct(Transport::Tcp, Family::V4, true)
        );
        assert_eq!(
            link("/ip6/2a01:e0a:1:3::1/tcp/1", &own),
            direct(Transport::Tcp, Family::V6, false)
        );
        assert_eq!(
            link("/ip6/2a01:e0a:1:2::9/udp/1/quic-v1", &own),
            direct(Transport::Quic, Family::V6, true)
        );
        assert_eq!(
            link(&format!("/ip4/82.64.1.1/udp/1/quic-v1/p2p/{RELAY}"), &own),
            direct(Transport::Quic, Family::V4, false)
        );
    }

    #[test]
    fn relayed_addresses() {
        // The relay being on the LAN does not make the link a LAN one.
        for text in [
            format!("/ip4/192.168.1.20/tcp/1/p2p/{RELAY}/p2p-circuit"),
            format!("/ip4/82.64.1.1/udp/1/quic-v1/p2p/{RELAY}/p2p-circuit/p2p/{RELAY}"),
            format!("/dns4/relay.example/tcp/1/p2p/{RELAY}/p2p-circuit"),
        ] {
            assert!(is_relayed(&text.parse().unwrap()), "{text}");
            assert_eq!(link(&text, &["192.168.1.5"]), Link::Relayed, "{text}");
        }
        assert!(!is_relayed(&"/ip4/82.64.1.1/tcp/1".parse().unwrap()));
    }

    #[test]
    fn the_relay_is_the_last_one_named_before_the_circuit() {
        let [relay, other, peer] = std::array::from_fn(|_| PeerId::random());
        let at = "/ip4/82.64.1.1/tcp/1";
        for (text, expected) in [
            (format!("{at}/p2p/{relay}/p2p-circuit"), Some(relay)),
            (
                format!("{at}/p2p/{relay}/p2p-circuit/p2p/{peer}"),
                Some(relay),
            ),
            (
                format!("{at}/p2p/{other}/p2p/{relay}/p2p-circuit"),
                Some(relay),
            ),
            (
                format!("/ip4/82.64.1.1/p2p/{other}/tcp/1/p2p/{relay}/p2p-circuit"),
                Some(relay),
            ),
            (format!("{at}/p2p-circuit/p2p/{peer}"), None),
            (format!("{at}/p2p/{peer}"), None),
        ] {
            assert_eq!(relay_in(&text.parse().unwrap()), expected, "{text}");
        }
    }

    #[test]
    fn addresses_that_are_no_link() {
        for text in [
            String::new(),
            format!("/p2p/{RELAY}"),
            "/dns4/peer.example/tcp/1".into(),
            "/ip4/82.64.1.1".into(),
            "/ip4/82.64.1.1/udp/1".into(),
            "/ip4/82.64.1.1/udp/1/quic".into(),
            "/ip4/82.64.1.1/udp/1/quic-v1/webtransport".into(),
            "/ip4/82.64.1.1/tcp/1/ws".into(),
            "/memory/1".into(),
        ] {
            assert_eq!(link(&text, &["192.168.1.5"]), Link::None, "{text:?}");
        }
    }
}
