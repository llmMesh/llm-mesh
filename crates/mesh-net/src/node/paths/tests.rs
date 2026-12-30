use libp2p::core::Endpoint;
use libp2p::core::transport::PortUse;

use super::*;
use crate::Transport;

const RELAY: &str = "12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN";
const V4: &str = "/ip4/82.64.1.1/udp/1/quic-v1";
const V4_TCP: &str = "/ip4/82.64.1.1/tcp/1";
const V6: &str = "/ip6/2a01:e0a::1/tcp/1";
const PRIVATE: &str = "/ip4/192.168.1.2/tcp/1";
const LOOPBACK: &str = "/ip4/127.0.0.1/udp/1/quic-v1";

const OFF: TestSwitches = TestSwitches {
    allow_loopback: false,
    ipv4_only: false,
    relay_first: false,
    no_lan: false,
    relays_on_loopback: false,
    lan_on_loopback: false,
    proves_after: Duration::ZERO,
    no_quic: false,
    no_tcp: false,
    dialler_is_late: false,
    idle: None,
    pings_every: None,
    relay_alone_for: None,
};
const ALLOW_LOOPBACK: TestSwitches = TestSwitches {
    allow_loopback: true,
    ..OFF
};
const IPV4_ONLY: TestSwitches = TestSwitches {
    ipv4_only: true,
    ..OFF
};

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

fn addr(text: &str) -> Multiaddr {
    text.parse().unwrap()
}

fn addrs(texts: &[&str]) -> Vec<Multiaddr> {
    texts.iter().map(|text| addr(text)).collect()
}

fn ips(texts: &[&str]) -> Vec<IpAddr> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

#[test]
fn candidates_for_a_hole_punch() {
    let relayed = format!("{V4_TCP}/p2p/{RELAY}/p2p-circuit");
    let nowhere = [
        relayed.as_str(),
        "/ip4/0.0.0.0/tcp/1",
        "/ip4/169.254.1.1/tcp/1",
        "/ip4/100.64.0.1/tcp/1",
        "/ip6/fe80::1/tcp/1",
        "/dns4/peer.example/tcp/1",
    ];
    let own = ["/ip6/fd00::1/tcp/1", "/ip6/::1/tcp/1", PRIVATE, LOOPBACK];
    let given = addrs(&[&nowhere[..], &own, &[V4, V6]].concat());
    let candidates = |switches| punch_candidates(&given, switches);
    assert_eq!(candidates(OFF), addrs(&[V4, V6]));
    assert_eq!(candidates(IPV4_ONLY), addrs(&[V4]));
    let all = addrs(&[&own[..], &[V4, V6]].concat());
    assert_eq!(candidates(ALLOW_LOOPBACK), all);
    let both = TestSwitches {
        ipv4_only: true,
        ..ALLOW_LOOPBACK
    };
    assert_eq!(candidates(both), addrs(&[PRIVATE, LOOPBACK, V4]));
}

#[test]
fn targets_on_the_lan() {
    let own = ips(&["127.0.0.1", "192.168.1.5", "2a01:e0a:1:2::1", "fe80::1"]);
    let targets = |theirs: &[&str], switches| lan_targets(&addrs(theirs), &own, switches);
    let quic = "/ip4/192.168.1.20/udp/1/quic-v1";
    let (tcp, v6) = ("/ip4/192.168.1.20/tcp/1", "/ip6/2a01:e0a:1:2::9/tcp/1");
    let named = format!("{quic}/p2p/{RELAY}");
    let relayed = format!("{tcp}/p2p/{RELAY}/p2p-circuit");
    let given = [
        LOOPBACK,
        &named,
        quic,
        tcp,
        v6,
        &relayed,
        "/ip4/192.168.2.20/tcp/1",
        "/ip4/82.64.1.1/tcp/1",
        "/ip6/fe80::9/tcp/1",
        "/ip4/192.168.1.20/tcp/1/ws",
    ];
    assert_eq!(targets(&given, OFF), addrs(&[quic, tcp, v6]));
    assert_eq!(targets(&given, ALLOW_LOOPBACK), addrs(&[quic, tcp, v6]));
    assert_eq!(targets(&given, IPV4_ONLY), addrs(&[quic, tcp]));
    let no_lan = TestSwitches {
        no_lan: true,
        ..ALLOW_LOOPBACK
    };
    assert_eq!(targets(&given, no_lan), []);
    assert_eq!(lan_targets(&addrs(&given), &[], OFF), []);
    // Nobody's network, though both ends have it.
    let link_local = ips(&["169.254.3.1", "fe80::1"]);
    let theirs = addrs(&["/ip4/169.254.3.2/tcp/1", "/ip6/fe80::2/tcp/1"]);
    assert_eq!(lan_targets(&theirs, &link_local, OFF), []);
}

#[test]
fn at_most_four_targets_of_every_kind() {
    let own = ips(&["172.17.0.1", "192.168.1.5", "2a01:e0a:1:2::1"]);
    let v6 = |n: u32| format!("/ip6/2a01:e0a:1:2::{n}/tcp/1");
    let many: Vec<_> = (2..9).map(v6).collect();
    let mut given: Vec<_> = many.iter().map(String::as_str).collect();
    // A bridge that this machine has as well.
    given.push("/ip4/172.17.0.1/tcp/1");
    given.push("/ip4/192.168.1.20/tcp/1");
    let found = lan_targets(&addrs(&given), &own, OFF);
    let expected = [
        given[0],
        "/ip4/192.168.1.20/tcp/1",
        given[1],
        "/ip4/172.17.0.1/tcp/1",
    ];
    assert_eq!(found, addrs(&expected));
}

#[test]
fn port_mapping_over_time() {
    for (enabled, mapped, since, expected) in [
        (false, false, secs(0), PortMapping::Off),
        (false, false, secs(60), PortMapping::Off),
        (true, false, secs(0), PortMapping::Trying),
        (true, false, secs(29), PortMapping::Trying),
        (true, false, secs(30), PortMapping::Unavailable),
        (true, true, secs(1), PortMapping::Mapped),
        (true, true, secs(31), PortMapping::Mapped),
        (true, true, secs(9000), PortMapping::Mapped),
    ] {
        let state = mapping_state(enabled, mapped, since);
        assert_eq!(state, expected, "{enabled} {mapped} {since:?}");
    }
}

#[test]
fn mapped_address_alone_is_not_reachable() {
    let start = Instant::now();
    let mut reach = Reach::new(true, start);
    assert_eq!(reach.deadline(start), Some(start + secs(30)));
    reach.mapped(addr(V4));
    reach.mapped(addr(V4_TCP));
    assert_eq!(reach.reachable(), Reachable::Unknown);
    assert_eq!(reach.port_mapping(start), PortMapping::Mapped);
    assert_eq!(reach.deadline(start), None);
    // Nor does a test that failed make it so.
    let named = addr(V4).with_p2p(RELAY.parse().unwrap()).unwrap();
    reach.tested(&named, false);
    assert_eq!(reach.reachable(), Reachable::No);
    reach.tested(&named, true);
    assert_eq!(reach.reachable(), Reachable::Yes);
    // One of two is left, then none. What was reached through it is no longer known.
    reach.unmapped(&addr(V4_TCP));
    assert_eq!(reach.port_mapping(start + secs(40)), PortMapping::Mapped);
    reach.unmapped(&addr(V4));
    let later = start + secs(40);
    assert_eq!(reach.port_mapping(later), PortMapping::Unavailable);
    assert_eq!(reach.reachable(), Reachable::Unknown);
    assert_eq!(reach.deadline(later), None);
}

#[test]
fn reachable_by_tests_alone() {
    let mut reach = Reach::new(false, Instant::now());
    assert_eq!(reach.reachable(), Reachable::Unknown);
    reach.tested(&addr(V4), false);
    assert_eq!(reach.reachable(), Reachable::No);
    reach.tested(&addr(V6), true);
    assert_eq!(reach.reachable(), Reachable::Yes);
    assert_eq!(reach.lost("82.64.9.9".parse().unwrap()), []);
    assert_eq!(reach.lost("2a01:e0a::1".parse().unwrap()), addrs(&[V6]));
    assert_eq!(reach.reachable(), Reachable::No);
    // It was not reached there, so nobody was told of it.
    assert_eq!(reach.lost("82.64.1.1".parse().unwrap()), []);
    assert_eq!(reach.reachable(), Reachable::Unknown);
}

/// What was known was known of another network.
#[test]
fn a_change_of_network_leaves_nothing_known() {
    let start = Instant::now();
    let changed = start + secs(100);
    let mut reach = Reach::new(true, start);
    reach.mapped(addr(V4));
    reach.tested(&addr(V4), true);
    reach.forget(changed);
    assert_eq!(reach.reachable(), Reachable::Unknown);
    // The router has as long to answer as at the start.
    assert_eq!(reach.port_mapping(changed), PortMapping::Trying);
    assert_eq!(reach.deadline(changed), Some(changed + secs(30)));
    let late = changed + secs(30);
    assert_eq!(reach.port_mapping(late), PortMapping::Unavailable);
    reach.mapped(addr(V4));
    assert_eq!(reach.port_mapping(late), PortMapping::Mapped);

    let mut reach = Reach::new(false, start);
    reach.forget(changed);
    assert_eq!(reach.port_mapping(changed), PortMapping::Off);
}

fn dialled(at: &str) -> ConnectedPoint {
    ConnectedPoint::Dialer {
        address: addr(at),
        role_override: Endpoint::Dialer,
        port_use: PortUse::Reuse,
    }
}

fn came_from(at: &str) -> ConnectedPoint {
    ConnectedPoint::Listener {
        local_addr: addr("/ip4/192.168.1.5/tcp/1"),
        send_back_addr: addr(at),
    }
}

fn lan_of(own: &[&str]) -> Lan {
    let mut lan = Lan::new(OFF);
    lan.moved(&ips(own));
    lan
}

/// The router puts its own LAN address on what it forwards from outside, or from the LAN back into
/// it. So an address on the LAN is not enough.
#[test]
fn a_link_is_on_the_lan_only_if_the_address_is_the_members() {
    let peer = PeerId::random();
    let mut lan = lan_of(&["192.168.1.5"]);
    let on_lan = |lan: &Lan, endpoint, is_proven| match lan.link(&peer, &endpoint, is_proven) {
        Link::Direct {
            transport: Transport::Tcp,
            family: Family::V4,
            lan,
        } => lan,
        other => panic!("{other:?}"),
    };
    let (member, router) = ("/ip4/192.168.1.20/tcp/9", "/ip4/192.168.1.1/tcp/9");
    // Met where it was dialled.
    assert!(on_lan(&lan, dialled(member), true));
    assert!(!on_lan(&lan, dialled(V4_TCP), true));
    // It came, and has not said where it is.
    assert!(!on_lan(&lan, came_from(member), true));
    // The port is another one if it did not listen there.
    lan.told(peer, 1, addrs(&["/ip4/192.168.1.20/tcp/1"]));
    assert!(on_lan(&lan, came_from(member), true));
    assert!(!on_lan(&lan, came_from(router), true));
    assert!(!on_lan(&lan, came_from(V4_TCP), true));
    // What it says is used only once it has proven itself.
    assert!(!on_lan(&lan, came_from(member), false));
    // A home with the same numbers: what it says of itself does not make its public address near.
    let relayed = ConnectedPoint::Dialer {
        address: addr(&format!("{PRIVATE}/p2p/{RELAY}/p2p-circuit")),
        role_override: Endpoint::Dialer,
        port_use: PortUse::Reuse,
    };
    assert_eq!(lan.link(&peer, &relayed, true), Link::Relayed);
    lan.gone(&peer);
    assert!(!on_lan(&lan, came_from(member), true));
}

#[test]
fn what_is_told_is_kept_as_it_came() {
    let [peer, other] = [(); 2].map(|()| PeerId::random());
    let mut lan = lan_of(&["192.168.1.5"]);
    let near = "/ip4/192.168.1.20/tcp/1";
    let elsewhere = "/ip4/192.168.7.20/tcp/1";
    assert_eq!(lan.targets(&peer), []);
    assert!(lan.told(peer, 5, addrs(&[near, elsewhere, V4])));
    assert!(!lan.told(peer, 6, addrs(&[near, elsewhere, V4])));
    assert_eq!(lan.targets(&peer), addrs(&[near]));
    assert_eq!(lan.targets(&other), []);
    // The last list is the one that counts.
    assert!(lan.told(peer, 7, addrs(&[elsewhere])));
    assert_eq!(lan.targets(&peer), []);
    lan.gone(&peer);
    assert!(lan.told(peer, 1, addrs(&[elsewhere])));
}

#[test]
fn an_older_list_does_not_replace_a_newer_one() {
    let [peer, other] = [(); 2].map(|()| PeerId::random());
    let mut lan = lan_of(&["192.168.1.5"]);
    let [old, new] = ["/ip4/192.168.1.20/tcp/1", "/ip4/192.168.1.20/tcp/2"];
    assert!(lan.told(peer, 7, addrs(&[new])));
    for number in [0, 6, 7] {
        assert!(!lan.told(peer, number, addrs(&[old])), "{number}");
        assert_eq!(lan.targets(&peer), addrs(&[new]));
    }
    // Each has its own numbers.
    assert!(lan.told(other, 1, addrs(&[old])));
    assert!(lan.told(peer, 8, addrs(&[old])));
    assert_eq!(lan.targets(&peer), addrs(&[old]));
}

/// A machine that was started anew proves itself while the list from before is still known, and nobody
/// answers there any more. A dial to that would hold up the one to the new list.
#[test]
fn a_list_from_before_the_last_connection_is_not_dialled_after_a_proof_on_that() {
    let peer = PeerId::random();
    let mut lan = lan_of(&["192.168.1.5"]);
    let [old, new] = ["/ip4/192.168.1.20/tcp/1", "/ip4/192.168.1.20/tcp/2"];
    // Without a list there is nothing to forget.
    lan.connected(&peer);
    lan.proven(&peer);
    // On each connection it is told once more, before the proof or after it.
    assert!(lan.told(peer, 5, addrs(&[old])));
    lan.proven(&peer);
    assert!(!lan.told(peer, 5, addrs(&[old])));
    lan.proven(&peer);
    assert!(!lan.told(peer, 5, addrs(&[old])));
    assert_eq!(lan.targets(&peer), addrs(&[old]));

    // Not each connection comes with a proof, and this machine may move.
    lan.connected(&peer);
    assert_eq!(lan.targets(&peer), addrs(&[old]));
    lan.proven(&peer);
    assert_eq!(lan.targets(&peer), []);
    // Here with a clock that was put back.
    assert!(lan.told(peer, 3, addrs(&[new])));
    assert_eq!(lan.targets(&peer), addrs(&[new]));

    // The same list overtakes the proof.
    lan.connected(&peer);
    assert!(!lan.told(peer, 3, addrs(&[new])));
    lan.proven(&peer);
    assert_eq!(lan.targets(&peer), addrs(&[new]));
    // One that was overtaken itself says nothing of the last.
    lan.connected(&peer);
    assert!(!lan.told(peer, 2, addrs(&[old])));
    lan.proven(&peer);
    assert_eq!(lan.targets(&peer), []);
}

/// Whoever knew it before may still hold its last number.
#[test]
fn the_numbers_of_the_lists_rise_also_over_a_new_start() {
    let begun = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let first = next_number(0, begun);
    // Several in a moment, and with a clock that is put back.
    let second = next_number(first, begun);
    assert!(second > first);
    let third = next_number(second, begun - Duration::from_secs(3600));
    assert!(third > second);
    assert!(next_number(0, begun + Duration::from_secs(1)) > third);
    // A clock that says nothing of use is no reason to fail.
    assert!(next_number(third, SystemTime::UNIX_EPOCH - Duration::from_secs(1)) > third);
}

#[test]
fn this_pc_moves_into_the_home_network_of_who_is_known() {
    let [near, far] = [(); 2].map(|()| PeerId::random());
    let mut lan = lan_of(&["10.0.0.5"]);
    let friend = "/ip4/192.168.1.20/tcp/1";
    lan.told(near, 1, addrs(&[friend]));
    lan.told(far, 1, addrs(&["/ip4/192.168.7.20/tcp/1"]));
    assert_eq!(lan.targets(&near), []);
    assert!(lan.moved(&ips(&["10.0.0.5", "192.168.1.5"])));
    assert_eq!(lan.targets(&near), addrs(&[friend]));
    assert_eq!(lan.targets(&far), []);
    // The same addresses in another order, or twice: one for each port.
    assert!(!lan.moved(&ips(&["192.168.1.5", "10.0.0.5", "192.168.1.5"])));
    // And out of it.
    assert!(lan.moved(&ips(&["10.0.0.5"])));
    assert_eq!(lan.targets(&near), []);
}

/// The proofs of both ends and the addresses come within moments of each other, and each asks for a
/// dial.
#[test]
fn a_peer_is_dialled_once_at_a_time() {
    let peer = PeerId::random();
    let mut lan = lan_of(&["192.168.1.5"]);
    let [first, second] = ["/ip4/192.168.1.20/tcp/1", "/ip4/192.168.1.20/tcp/2"];
    let dial = ConnectionId::new_unchecked(1);
    lan.told(peer, 1, addrs(&[first]));
    lan.dialled(dial, peer, lan.targets(&peer));
    assert_eq!(lan.targets(&peer), []);
    lan.told(peer, 2, addrs(&[first, second]));
    assert_eq!(lan.targets(&peer), []);
    // Another dial is not this one.
    assert_eq!(lan.ended(ConnectionId::new_unchecked(2)), None);
    assert_eq!(lan.targets(&peer), []);
    // There is an address now that was not dialled.
    assert_eq!(lan.ended(dial), Some(peer));
    assert_eq!(lan.targets(&peer), addrs(&[first, second]));

    // Without one it is not dialled again and again.
    lan.dialled(dial, peer, lan.targets(&peer));
    lan.told(peer, 3, addrs(&[second]));
    assert_eq!(lan.ended(dial), None);
    // Nor once it is gone.
    lan.dialled(dial, peer, lan.targets(&peer));
    lan.told(peer, 4, addrs(&[first]));
    lan.gone(&peer);
    assert_eq!(lan.ended(dial), None);
}

/// In a home with IPv6 the addresses of all machines are public ones, and share the first 64 bits.
#[test]
fn a_public_ipv6_address_of_the_same_64_is_still_the_home_network() {
    let peer = PeerId::random();
    let (here, there) = ("/ip6/2a01:e0a:1:2::1/tcp/1", "/ip6/2a01:e0a:1:2::9/tcp/1");
    // It is told, though everyone could dial it.
    let told = home_addrs(&addrs(&[there, "/ip6/fe80::9/tcp/1"]), OFF);
    assert_eq!(told, addrs(&[there]));
    let mut lan = lan_of(&["2a01:e0a:1:2::1"]);
    lan.told(
        peer,
        1,
        [told, addrs(&["/ip6/2a01:e0a:1:3::9/tcp/1"])].concat(),
    );
    assert_eq!(lan.targets(&peer), addrs(&[there]));
    let came = ConnectedPoint::Listener {
        local_addr: addr(here),
        send_back_addr: addr("/ip6/2a01:e0a:1:2::9/tcp/9"),
    };
    let link = Link::Direct {
        transport: Transport::Tcp,
        family: Family::V6,
        lan: true,
    };
    assert_eq!(lan.link(&peer, &came, true), link);
}

#[test]
fn addresses_that_are_told_at_home() {
    let given = [
        LOOPBACK,
        "/ip4/192.168.1.5/udp/1/quic-v1",
        "/ip4/169.254.1.1/tcp/1",
        "/ip4/192.168.1.5/tcp/1",
        "/ip6/::1/tcp/1",
        "/ip6/fe80::1/tcp/1",
        "/ip4/192.168.1.5/tcp/2",
        &format!("{V4_TCP}/p2p/{RELAY}/p2p-circuit"),
        V6,
    ];
    let told = home_addrs(&addrs(&given), OFF);
    // The second port of a kind comes last.
    let expected = addrs(&[given[1], given[3], V6, given[6]]);
    assert_eq!(told, expected);
    let on_loopback = TestSwitches {
        lan_on_loopback: true,
        ..OFF
    };
    assert!(home_addrs(&addrs(&given), on_loopback).contains(&addr(LOOPBACK)));

    // A machine with many networks: one way into each comes before a second into any.
    let many = |port| (0..20).map(move |n| addr(&format!("/ip4/10.0.{n}.1/tcp/{port}")));
    let told = home_addrs(&many(1).chain(many(2)).collect::<Vec<_>>(), OFF);
    assert_eq!(told.len(), 32);
    assert!(many(1).all(|addr| told.contains(&addr)));
}
