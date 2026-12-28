//! How members come from a relayed link to a direct one, and what happens when they cannot.
//!
//! Unless it says otherwise, no test here dials on the LAN: a direct link is then the work of the
//! hole punch, for members announce relayed addresses only.

use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::joining::{FIND, id_of, join, member, wait_for};
use super::*;
use crate::{InviteCode, Link, MemberState, MemberStatus, NetworkId, Reachable};

/// What a pair of nodes is started with.
pub(super) fn switches() -> TestSwitches {
    TestSwitches {
        allow_loopback: true,
        no_lan: true,
        ..Default::default()
    }
}

pub(super) struct Pair {
    /// Each with the peer id of the other.
    pub(super) nodes: [(Handle, PeerId); 2],
    pub(super) id: NetworkId,
    /// Dropped last.
    _net: TestNet,
}

impl Pair {
    /// Two nodes that have just joined the same network.
    pub(super) fn start(switches: TestSwitches) -> Self {
        Self::start_on(TestNet::start(3), switches)
    }

    fn start_on(net: TestNet, switches: TestSwitches) -> Self {
        Self::join_when(net, switches, &[], |_| {})
    }

    /// The same, but each joins once it has both its relays.
    fn start_with_relays(switches: TestSwitches) -> Self {
        Self::join_when(TestNet::start(3), switches, &[], wait_for_relays)
    }

    /// Each joins when `ready` returns. They listen at `also_at` too.
    fn join_when(
        net: TestNet,
        switches: TestSwitches,
        also_at: &[&str],
        ready: impl Fn(&Handle),
    ) -> Self {
        let code = InviteCode::generate();
        let [a, b] = [(); 2].map(|()| {
            let mut options = options(net.bootstrap());
            options.test = switches;
            let also_at = also_at.iter().map(|addr| addr.parse().unwrap());
            options.listen.extend(also_at);
            let node = start(options).unwrap();
            ready(&node);
            join(&node, &code);
            node
        });
        let (a_id, b_id) = (id_of(&a), id_of(&b));
        Self {
            nodes: [(a, b_id), (b, a_id)],
            id: code.network_id(),
            _net: net,
        }
    }

    /// Waits until each lists the other so that `ok`.
    #[track_caller]
    fn wait(&self, within: Duration, what: &str, ok: impl Fn(&MemberStatus) -> bool) {
        let deadline = Instant::now() + within;
        for (node, other) in &self.nodes {
            let left = deadline.saturating_duration_since(Instant::now());
            wait_until(node, left, what, |status| {
                member(status, self.id, *other).is_some_and(&ok)
            });
        }
    }

    #[track_caller]
    fn wait_direct(&self) {
        self.wait(FIND, "verified and direct", |member| {
            member.state == MemberState::Verified && is_direct(member.link)
        });
    }
}

/// A node that joins before that announces itself again when it has the second one. If a new minute has
/// begun by then, that ends a wait of the others.
#[track_caller]
pub(super) fn wait_for_relays(node: &Handle) {
    wait_until(node, secs(20), "two relays", |status| {
        status.node.relays == 2
    });
}

pub(super) fn is_direct(link: Link) -> bool {
    matches!(link, Link::Direct { .. })
}

/// Everything that `node` ever said of the link to `peer` until `ok`. Taken from the log of all
/// statuses, so none is missed.
#[track_caller]
pub(super) fn links_until(
    node: &Handle,
    id: NetworkId,
    peer: PeerId,
    within: Duration,
    mut ok: impl FnMut(&MemberStatus) -> bool,
) -> Vec<Link> {
    let deadline = Instant::now() + within;
    let (mut revision, mut links) = (0, Vec::new());
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "not within {within:?}: {links:?}");
        for status in node.all_after(revision, left) {
            // Without a gap, for that would be one missed.
            assert_eq!(status.revision, revision + 1);
            revision = status.revision;
            // From before the join.
            if !status.networks.iter().any(|network| network.id == id) {
                continue;
            }
            let Some(member) = member(&status, id, peer) else {
                continue;
            };
            if links.last() != Some(&member.link) {
                links.push(member.link);
            }
            if ok(member) {
                return links;
            }
        }
    }
}

#[test]
fn pair_goes_direct_on_loopback() {
    let pair = Pair::start(switches());
    pair.wait_direct();
    for (node, other) in &pair.nodes {
        let status = node.status();
        let member = member(&status, pair.id, *other).unwrap();
        // Loopback is no LAN.
        assert!(
            matches!(member.link, Link::Direct { lan: false, .. }),
            "{member:?}"
        );
        assert_eq!(member.failed_punches, 0);
    }
}

#[test]
fn relay_first_has_a_relayed_link_first() {
    let pair = Pair::start(TestSwitches {
        relay_first: true,
        ..switches()
    });
    for (node, other) in &pair.nodes {
        let links = links_until(node, pair.id, *other, FIND, |m| is_direct(m.link));
        let before = &links[..links.len() - 1];
        assert!(before.contains(&Link::Relayed), "{links:?}");
    }
}

/// Members that can be reached from outside announce where, so nothing but the switch keeps them
/// from dialling each other there.
#[test]
fn relay_first_holds_for_members_with_an_open_address() {
    let net = TestNet::start_dialling_back(3);
    let code = InviteCode::generate();
    let nodes = [(); 2].map(|()| {
        let mut options = options(net.bootstrap());
        options.test = TestSwitches {
            relay_first: true,
            ..switches()
        };
        start(options).unwrap()
    });
    for node in &nodes {
        wait_until(node, secs(40), "reachable", |status| {
            status.node.reachable == Reachable::Yes
        });
    }
    for node in &nodes {
        join(node, &code);
    }
    let ids = nodes.each_ref().map(id_of);
    for (node, other) in [(&nodes[0], ids[1]), (&nodes[1], ids[0])] {
        let id = code.network_id();
        let links = links_until(node, id, other, FIND, |m| is_direct(m.link));
        let before = &links[..links.len() - 1];
        assert!(before.contains(&Link::Relayed), "{links:?}");
    }
}

#[test]
fn no_direct_path_counts_failed_punches_and_backs_off() {
    let pair = Pair::start_with_relays(TestSwitches {
        allow_loopback: false,
        relays_on_loopback: true,
        ..switches()
    });
    for (node, other) in &pair.nodes {
        // Verified although the punch fails at once, for lack of an address to give.
        let mut verified = false;
        let links = links_until(node, pair.id, *other, secs(90), |member| {
            verified |= member.state == MemberState::Verified;
            // Said from the first failure on, whichever end sees it.
            assert_eq!(member.no_direct_link, member.failed_punches >= 1);
            member.failed_punches >= 1 && verified && member.link == Link::None
        });
        assert!(!links.iter().copied().any(is_direct), "{links:?}");
        assert!(links.contains(&Link::Relayed), "{links:?}");
    }
    // It is tried again after 30 s, not at once, and the member stays listed all the while.
    let given_up = Instant::now();
    let punches = |node: &Handle, other| {
        let status = node.status();
        let member = member(&status, pair.id, other).expect("it stays listed");
        assert!(!is_direct(member.link), "{member:?}");
        assert!(member.no_direct_link, "{member:?}");
        (member.failed_punches, member.link)
    };
    let [(node, other), _] = &pair.nodes;
    let (first, _) = punches(node, *other);
    while given_up.elapsed() < secs(20) {
        for (node, other) in &pair.nodes {
            assert_eq!(punches(node, *other).1, Link::None);
        }
        thread::sleep(Duration::from_millis(100));
    }
    pair.wait(secs(40), "another failed punch", |member| {
        assert!(!is_direct(member.link), "{member:?}");
        member.failed_punches > first
    });
}

#[test]
fn one_link_per_member() {
    // On the LAN too, so that each pair makes every connection that two members can.
    let on_lan = TestSwitches {
        no_lan: false,
        lan_on_loopback: true,
        ..switches()
    };
    // With a punch whose first connection is of no use, and is given up only after 10 s.
    let late = TestSwitches {
        no_quic: true,
        dialler_is_late: true,
        ..switches()
    };
    // The app listens over IPv6 too, at another port.
    let ipv6: &[&str] = &["/ip6/::1/tcp/0"];
    thread::scope(|scope| {
        for (switches, also_at) in [
            (switches(), &[][..]),
            (on_lan, &[]),
            (late, &[]),
            (late, ipv6),
        ] {
            scope.spawn(move || one_link_is_left(switches, also_at));
        }
    });
}

fn one_link_is_left(switches: TestSwitches, also_at: &[&str]) {
    let pair = Pair::join_when(TestNet::start(3), switches, also_at, |_| {});
    pair.wait_direct();
    let [(a, b_id), (b, a_id)] = &pair.nodes;
    stays_with_one_link([(a, *b_id), (b, *a_id)], pair.id);
    // A dial from another port leads nobody to believe that this node listens there.
    for (node, _) in &pair.nodes {
        let (own, listens) = (node.own(), node.listeners());
        assert!(own.iter().all(|addr| listens.contains(addr)), "{own:?}");
    }
}

/// The two are verified and have a direct link. Of all the others that came up one is left.
#[track_caller]
pub(super) fn stays_with_one_link(nodes: [(&Handle, PeerId); 2], id: NetworkId) {
    let direct = Instant::now();
    // One that comes when there is a better one goes once that has answered its next ping, and there
    // is one every 15 s.
    while direct.elapsed() < secs(25) {
        thread::sleep(Duration::from_millis(100));
    }
    // For as long as another one could still come and go.
    while direct.elapsed() < secs(35) {
        for (node, other) in nodes {
            let status = node.status();
            assert_eq!(node.connections_to(other), 1, "{status:#?}");
            let member = member(&status, id, other).unwrap();
            assert!(is_direct(member.link), "{member:?}");
            assert_eq!(member.state, MemberState::Verified);
        }
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn rtt_is_reported() {
    let pair = Pair::start(switches());
    pair.wait(secs(40), "a round-trip time", |member| {
        is_direct(member.link) && member.rtt.is_some_and(|rtt| rtt < secs(1))
    });
}

/// Without a hole punch: neither end has an address to give for one.
#[test]
fn two_friends_on_one_home_network_take_the_way_through_it() {
    let hidden = TestSwitches {
        relays_on_loopback: true,
        lan_on_loopback: true,
        ..Default::default()
    };
    let pair = Pair::start(hidden);
    pair.wait(FIND, "a LAN link", |member| {
        member.state == MemberState::Verified
            && matches!(member.link, Link::Direct { lan: true, .. })
    });
    pair.wait(secs(15), "no failed punch left", |member| {
        member.failed_punches == 0
    });
}

/// Each hole punch is started by the end that was dialled, so here each end would start one. The
/// proof that only one does is in the unit tests of `punch`: without it this passes 3 times in 4.
#[test]
fn members_that_dial_each_other_at_once_go_direct() {
    let net = TestNet::start(3);
    let nodes = [(); 2].map(|()| {
        let mut options = options(net.bootstrap());
        options.test = switches();
        start(options).unwrap()
    });
    let ids = nodes.each_ref().map(id_of);
    let addrs = [0, 1].map(|index: usize| {
        let id = ids[index];
        wait_until(&nodes[index], secs(20), "two relays", |status| {
            status.node.relays == 2 && net.relays_of(id).len() == 2
        });
        // Its first relay, by the server's first address.
        let relay = net.relays_of(id)[0];
        vec![
            net.bootstrap()[relay * 2]
                .clone()
                .with(Protocol::P2pCircuit),
        ]
    });
    let code = InviteCode::generate();
    let id = code.network_id();
    for node in &nodes {
        join(node, &code);
    }
    for (node, peer, addrs) in [
        (&nodes[0], ids[1], addrs[1].clone()),
        (&nodes[1], ids[0], addrs[0].clone()),
    ] {
        node.found_raw(machine(&code, peer, addrs));
    }
    for (node, other) in [(&nodes[0], ids[1]), (&nodes[1], ids[0])] {
        wait_for(node, FIND, id, other, MemberState::Verified);
        let links = links_until(node, id, other, secs(15), |m| is_direct(m.link));
        // On the first links: none is lost and made again.
        assert!(!links[1..].contains(&Link::None), "{links:?}");
    }
    // Nor is the link given up later: 30 s after it came up a relayed one would be.
    let direct = Instant::now();
    while direct.elapsed() < secs(35) {
        for (node, other) in [(&nodes[0], ids[1]), (&nodes[1], ids[0])] {
            let status = node.status();
            let member = member(&status, id, other).unwrap();
            assert!(is_direct(member.link), "{member:?}");
            assert_eq!(member.state, MemberState::Verified, "{member:?}");
        }
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn both_ends_told_at_once_still_end_with_one_link() {
    thread::scope(|scope| {
        for were_away in [false, true] {
            scope.spawn(move || told_at_once(were_away));
        }
    });
}

/// Two members learn at the same moment where the other is. If they `were_away`, each has the other
/// in its list, and its next dial would be 16 min away.
fn told_at_once(were_away: bool) {
    // No lookup of theirs names the other.
    let nets = [(); 2].map(|()| TestNet::start(1));
    let code = InviteCode::generate();
    let id = code.network_id();
    let nodes = nets.each_ref().map(|net| {
        let mut options = options(net.bootstrap());
        options.test = switches();
        let node = start(options).unwrap();
        join(&node, &code);
        let peer = id_of(&node);
        wait_until(&node, secs(20), "a relay", |status| {
            status.node.relays == 1 && net.relays_of(peer) == [0]
        });
        node
    });
    let ids = nodes.each_ref().map(id_of);
    let pairs = [(&nodes[0], ids[1]), (&nodes[1], ids[0])];
    if were_away {
        for (node, other) in pairs {
            node.found_raw(machine_at(&code, other, vec![dead_address()], 0));
            wait_for(node, secs(20), id, other, MemberState::Unreachable);
            node.fail_dials(other, 6);
        }
    }
    let relays = nets.each_ref().map(|net| {
        let addrs = net.bootstrap().into_iter();
        let relayed = addrs.map(|addr| addr.with(Protocol::P2pCircuit));
        relayed.collect::<Vec<_>>()
    });
    for ((node, other), relays) in pairs.into_iter().zip([&relays[1], &relays[0]]) {
        node.found_raw(machine_at(&code, other, relays.clone(), 1));
    }
    for (node, other) in pairs {
        let links = links_until(node, id, other, secs(15), |member| {
            is_direct(member.link) && member.state == MemberState::Verified
        });
        // On the first links: none is lost and made again.
        assert!(!links[1..].contains(&Link::None), "{links:?}");
    }
    stays_with_one_link(pairs, id);
}

/// Both ends of a hole punch dial, and nobody can say whose dial comes in first. Over TCP the later one
/// finds the way between the two ports taken. If that is the dialler's, the connection that has it is
/// of no use, for each end waits for the other to speak.
#[test]
fn a_punch_works_when_the_listener_is_first() {
    listener_is_first(&[]);
}

/// Of the addresses where a machine was seen, some answer nobody. That is known only when the dial there
/// is given up, and the others are not to wait for it.
#[test]
fn a_punch_works_when_the_listener_is_first_and_an_address_is_silent() {
    // It takes connections and says nothing.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    listener_is_first(&[format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap()]);
}

/// Both ends were seen at `seen_at` too.
fn listener_is_first(seen_at: &[Multiaddr]) {
    let switches = TestSwitches {
        no_quic: true,
        dialler_is_late: true,
        ..switches()
    };
    let pair = Pair::join_when(TestNet::start(3), switches, &[], |node| {
        node.seen_at(seen_at.to_vec());
    });
    for (node, other) in &pair.nodes {
        // Less than the time after which such a connection is given up.
        let links = links_until(node, pair.id, *other, secs(8), |m| is_direct(m.link));
        // On the first relayed link. The member is listed without one before, or not, for the other end
        // may come before the lookup names it.
        let [.., Link::Relayed, Link::Direct { .. }] = links[..] else {
            panic!("{links:?}");
        };
        assert!(!links[1..].contains(&Link::None), "{links:?}");
        let punched = node.punched();
        let is_dialled =
            |addr: &Multiaddr| punched.iter().any(|at| swarm::without_peer(at) == *addr);
        assert!(seen_at.iter().all(is_dialled), "{punched:?}");
    }
}

/// As after a restart, when the addresses found are those of the last run. The smaller id leaves
/// the punch to its own dial, but not for the 10 s that this one hangs before it fails.
#[test]
fn a_dial_that_hangs_does_not_hold_up_the_direct_link() {
    let net = TestNet::start(3);
    let mut nodes = [(); 2].map(|()| {
        let mut options = options(net.bootstrap());
        options.test = switches();
        start(options).unwrap()
    });
    nodes.sort_by_key(id_of);
    let [small, great] = &nodes;
    let (small_id, great_id) = (id_of(small), id_of(great));
    for (node, id) in [(small, small_id), (great, great_id)] {
        wait_until(node, secs(20), "two relays", |status| {
            status.node.relays == 2 && net.relays_of(id).len() == 2
        });
    }
    // It takes connections and says nothing.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let relay = PeerId::random();
    let old = format!("/ip4/127.0.0.1/tcp/{port}/p2p/{relay}/p2p-circuit");
    let good = net.bootstrap()[net.relays_of(small_id)[0] * 2].clone();

    let code = InviteCode::generate();
    let id = code.network_id();
    let found = |peer, addr| machine(&code, peer, vec![addr]);
    join(small, &code);
    small.found_raw(found(great_id, old.parse().unwrap()));
    wait_for(small, secs(5), id, great_id, MemberState::Connecting);
    join(great, &code);
    great.found_raw(found(small_id, good.with(Protocol::P2pCircuit)));

    // Before the dial fails, and on the first link.
    for (node, other) in [(small, great_id), (great, small_id)] {
        let links = links_until(node, id, other, secs(8), |m| is_direct(m.link));
        assert_eq!(links[..2], [Link::None, Link::Relayed], "{links:?}");
        assert_eq!(links.len(), 3, "{links:?}");
    }
}

/// Passes on what comes to it, both ways, but nothing in the first `wait`. Returns its port.
pub(super) fn way_to(server: SocketAddr, wait: Duration) -> u16 {
    counted_way_to(server, wait).0
}

/// The same, and how many have come to it.
pub(super) fn counted_way_to(server: SocketAddr, wait: Duration) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let came = Arc::new(AtomicUsize::new(0));
    let count = came.clone();
    // Lives as long as the test program: it has nothing to do once the test is over.
    thread::spawn(move || {
        for near in listener.incoming() {
            count.fetch_add(1, Ordering::Relaxed);
            let (near, far) = (near.unwrap(), TcpStream::connect(server).unwrap());
            thread::sleep(wait);
            for (mut from, mut to) in [
                (near.try_clone().unwrap(), far.try_clone().unwrap()),
                (far, near),
            ] {
                thread::spawn(move || {
                    let _ = io::copy(&mut from, &mut to);
                    let _ = to.shutdown(Shutdown::Both);
                });
            }
        }
    });
    (port, came)
}

/// The smaller id has begun the punch on the other's connection when its own dial comes through. If
/// it took that connection, the other end would start a second punch on it.
#[test]
fn a_dial_that_is_slow_does_not_cost_the_pair_its_direct_link() {
    // So that neither is connected to the relay of the other.
    let nets = [(); 2].map(|()| TestNet::start(1));
    let mut nodes = nets.each_ref().map(|net| {
        let mut options = options(net.bootstrap());
        options.test = switches();
        (start(options).unwrap(), net)
    });
    nodes.sort_by_key(|(node, _)| id_of(node));
    for (node, net) in &nodes {
        wait_until(node, secs(20), "a relay", |status| {
            status.node.relays == 1 && net.relays_of(id_of(node)) == [0]
        });
    }
    let [(small, small_net), (great, great_net)] = &nodes;
    let (small_id, great_id) = (id_of(small), id_of(great));
    let tcp = |net: &TestNet| {
        let mut addrs = net.bootstrap().into_iter();
        addrs
            .find(|addr| addr.to_string().contains("/tcp/"))
            .unwrap()
    };
    let relay = tcp(great_net);
    let port = relay.iter().find_map(|part| match part {
        Protocol::Tcp(port) => Some(port),
        _ => None,
    });
    let port = way_to(([127, 0, 0, 1], port.unwrap()).into(), secs(2));
    let relay = great_net.peer_ids()[0];
    let slow = format!("/ip4/127.0.0.1/tcp/{port}/p2p/{relay}/p2p-circuit");

    let code = InviteCode::generate();
    let id = code.network_id();
    let found = |peer, addr| machine(&code, peer, vec![addr]);
    let begun = Instant::now();
    join(small, &code);
    small.found_raw(found(great_id, slow.parse().unwrap()));
    wait_for(small, secs(5), id, great_id, MemberState::Connecting);
    join(great, &code);
    great.found_raw(found(small_id, tcp(small_net).with(Protocol::P2pCircuit)));

    let mut slow_was_relayed = false;
    // The dial takes some round trips once the 2 s are over.
    while begun.elapsed() < secs(6) {
        let links = small.links_to(great_id);
        let relayed = links.iter().filter(|(_, link)| *link == Link::Relayed);
        slow_was_relayed |= relayed.count() > 1;
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!slow_was_relayed);
    let watched = Instant::now();
    for (node, other) in [(small, great_id), (great, small_id)] {
        // A busy machine can miss the moment of the first attempt. That fails after 10 s, each of the
        // two that follow after 5 s, and only then does the punch count as failed.
        let links = links_until(node, id, other, secs(20), |member| {
            assert!(
                !member.no_direct_link && member.failed_punches == 0,
                "{:?} after the join: {member:?}",
                begun.elapsed()
            );
            is_direct(member.link) && member.state == MemberState::Verified
        });
        // A user would have waited for it. `eprintln!` would show nothing, for the test passes.
        let took = watched.elapsed();
        if took > secs(1) {
            let _ = writeln!(io::stderr(), "a slow dial: direct only after {took:?} more");
        }
        assert_eq!(links[..2], [Link::None, Link::Relayed], "{links:?}");
        assert_eq!(links.len(), 3, "{links:?}");
        let status = node.status();
        let member = member(&status, id, other).unwrap();
        assert!(is_direct(member.link), "{member:?}");
        assert!(!member.no_direct_link, "{member:?}");
    }
}

#[test]
fn a_server_that_dials_back_makes_it_reachable() {
    let net = TestNet::start_dialling_back(3);
    let node = node(net.bootstrap());
    let status = wait_until(&node, secs(40), "reachable", |status| {
        status.node.reachable == Reachable::Yes
    });
    assert_eq!(status.node.port_mapping, PortMapping::Off);
    // The connections that this took are not kept.
    wait_until(&node, secs(60), "only the relays left", |status| {
        status.node.connections == 2
    });
    assert_eq!(node.status().node.reachable, Reachable::Yes);
}
