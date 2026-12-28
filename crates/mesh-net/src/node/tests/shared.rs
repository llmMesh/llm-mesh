//! Two members that share two networks. What one network has of a member says nothing in the other:
//! whoever holds the code of one can say there what they like of anybody.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::direct::{
    counted_way_to, is_direct, links_until, stays_with_one_link, switches, way_to,
};
use super::joining::{FIND, id_of, join, member, wait_for};
use super::*;

use crate::node::limits::Shares;

/// Less than the first wait after a dial that failed, so nothing here is the work of the next round.
const ONE_ROUND: Duration = secs(20);

/// Two nodes in both networks that hear of each other only from the test.
struct Two {
    node: Handle,
    friend: Handle,
    codes: [InviteCode; 2],
    /// Its servers are somebody else.
    others: TestNet,
}

impl Two {
    fn start() -> Self {
        let codes = [(); 2].map(|()| InviteCode::generate());
        let [node, friend] = [(); 2].map(|()| {
            let mut options = options(vec![dead_address()]);
            options.test.no_lan = true;
            let node = start(options).unwrap();
            codes.iter().for_each(|code| join(&node, code));
            node
        });
        Self {
            node,
            friend,
            codes,
            others: TestNet::start(3),
        }
    }

    /// Where the friend is, with an answer that takes a moment.
    fn good(&self) -> Multiaddr {
        let addr = tcp_of(self.friend.listeners());
        let port = super::changes::tcp_port(&addr).unwrap();
        tcp(way_to(
            ([127, 0, 0, 1], port).into(),
            Duration::from_millis(300),
        ))
    }

    /// Where somebody else is, who answers at once.
    fn wrong(&self) -> Vec<Multiaddr> {
        let is_tcp = |addr: &Multiaddr| addr.to_string().contains("/tcp/");
        let addrs = self.others.bootstrap().into_iter().filter(is_tcp);
        addrs.map(|addr| swarm::without_peer(&addr)).collect()
    }

    /// A lookup of the first network, or the second, finds the friend there.
    fn found(&self, network: usize, addrs: Vec<Multiaddr>) {
        let friend = id_of(&self.friend);
        self.node
            .found_raw(machine(&self.codes[network], friend, addrs));
    }

    /// Waits until the friend is reached for these networks.
    #[track_caller]
    fn meet(&self, networks: &[usize]) {
        let friend = id_of(&self.friend);
        for code in networks.iter().map(|network| &self.codes[*network]) {
            let id = code.network_id();
            wait_for(&self.node, ONE_ROUND, id, friend, MemberState::Verified);
        }
    }
}

fn tcp(port: u16) -> Multiaddr {
    format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap()
}

fn tcp_of(addrs: Vec<Multiaddr>) -> Multiaddr {
    let is_tcp = |addr: &Multiaddr| addr.to_string().contains("/tcp/");
    addrs.into_iter().find(is_tcp).unwrap()
}

/// Addresses that take connections and say nothing, as long as the listeners live.
fn silent(count: usize) -> (Vec<TcpListener>, Vec<Multiaddr>) {
    let listeners = (0..count).map(|_| TcpListener::bind("127.0.0.1:0").unwrap());
    let listeners: Vec<_> = listeners.collect();
    let port = |listener: &TcpListener| listener.local_addr().unwrap().port();
    let addrs = listeners.iter().map(|listener| tcp(port(listener)));
    let addrs = addrs.collect();
    (listeners, addrs)
}

/// A dial ends with whoever answers first.
#[test]
fn somebody_else_who_answers_in_one_network_does_not_keep_a_friend_away_in_the_other() {
    for good_first in [false, true] {
        let two = Two::start();
        let (wrong, good) = (two.wrong(), two.good());
        if good_first {
            two.found(1, vec![good]);
            two.found(0, wrong[..1].to_vec());
        } else {
            two.found(0, wrong[..1].to_vec());
            let (id, friend) = (two.codes[0].network_id(), id_of(&two.friend));
            wait_for(&two.node, secs(5), id, friend, MemberState::Unreachable);
            two.found(1, vec![good]);
        }
        two.meet(&[0, 1]);
    }
}

/// The library dials eight at a time, and the time of those that wait runs all the same.
#[test]
fn eight_that_say_nothing_in_one_network_do_not_keep_a_friend_away_in_the_other() {
    let two = Two::start();
    let (_open, lies) = silent(8);
    let (_open_too, mut addrs) = silent(4);
    addrs.push(two.good());
    two.found(0, lies);
    two.found(1, addrs);
    two.meet(&[0, 1]);
}

/// The friend's address may be somebody else's by now.
#[test]
fn somebody_else_who_answers_does_not_keep_a_friend_away_in_the_same_network() {
    let two = Two::start();
    let mut addrs = two.wrong();
    assert_eq!(addrs.len(), 3);
    addrs.push(two.good());
    two.found(1, addrs);
    two.meet(&[1]);
}

/// The same two, but the friend is behind a relay, to which the node has no connection. It has two
/// relays of its own.
struct Behind {
    two: Two,
    relay: PeerId,
    /// The port at which the relay is reached, with an answer that takes a moment.
    port: u16,
    /// How many connections were made there.
    came: Arc<AtomicUsize>,
    /// The node's, and the friend's.
    nets: [TestNet; 2],
}

/// A node with a reservation on every server of `net`.
fn relayed_by(net: &TestNet) -> Handle {
    let mut options = options(net.bootstrap());
    options.test = switches();
    let node = start(options).unwrap();
    let (me, all) = (id_of(&node), net.peer_ids().len());
    wait_until(&node, secs(20), "its relays", |status| {
        usize::from(status.node.relays) == all && net.relays_of(me).len() == all
    });
    node
}

impl Behind {
    fn start() -> Self {
        let nets = [2, 1].map(TestNet::start);
        let codes = [(); 2].map(|()| InviteCode::generate());
        let [node, friend] = nets.each_ref().map(|net| {
            let node = relayed_by(net);
            codes.iter().for_each(|code| join(&node, code));
            node
        });
        let addr = tcp_of(nets[1].bootstrap());
        let server = super::changes::tcp_port(&addr).unwrap();
        let server = ([127, 0, 0, 1], server).into();
        let (port, came) = counted_way_to(server, Duration::from_millis(300));
        Self {
            two: Two {
                node,
                friend,
                codes,
                others: TestNet::start(3),
            },
            relay: nets[1].peer_ids()[0],
            port,
            came,
            nets,
        }
    }

    /// The friend's, through its relay, if that is at `addr`.
    fn through_relay_at(&self, addr: Multiaddr) -> Multiaddr {
        swarm::through(self.relay, addr)
    }

    fn good(&self) -> Multiaddr {
        self.through_relay_at(tcp(self.port))
    }

    /// Waits until the friend is reached for these networks, each at its first attempt.
    #[track_caller]
    fn meet(&self, networks: &[usize]) {
        let friend = id_of(&self.two.friend);
        wait_until(&self.two.node, ONE_ROUND, "a friend", |status| {
            networks.iter().all(|network| {
                let id = self.two.codes[*network].network_id();
                let state = member(status, id, friend).map(|member| member.state);
                assert_ne!(state, Some(MemberState::Unreachable));
                state == Some(MemberState::Verified)
            })
        });
    }

    fn came(&self) -> usize {
        self.came.load(Ordering::Relaxed)
    }
}

/// They answer before the relay is reached.
#[test]
fn somebody_else_who_answers_does_not_keep_a_friend_behind_a_relay_away() {
    let behind = Behind::start();
    let mut addrs = behind.two.wrong();
    addrs.push(behind.good());
    behind.two.found(0, addrs);
    behind.meet(&[0]);
    assert_eq!(behind.came(), 1);
}

#[test]
fn two_networks_reach_a_friend_through_the_same_relay_at_once() {
    let behind = Behind::start();
    let mut addrs = behind.two.wrong();
    addrs.push(behind.good());
    behind.two.found(0, addrs);
    behind.two.found(1, vec![behind.good()]);
    behind.meet(&[0, 1]);
    assert_eq!(behind.came(), 1);
}

#[test]
fn several_friends_behind_one_relay_take_one_connection_to_it() {
    let behind = Behind::start();
    let two = &behind.two;
    let another = relayed_by(&behind.nets[1]);
    let ids = [&two.friend, &another].map(id_of);
    join(&another, &two.codes[0]);
    for id in ids {
        two.node
            .found_raw(machine(&two.codes[0], id, vec![behind.good()]));
    }
    let network = two.codes[0].network_id();
    for id in ids {
        wait_for(&two.node, ONE_ROUND, network, id, MemberState::Verified);
    }
    assert_eq!(behind.came(), 1);
}

/// The relay is the friend's, its address is not. Whoever holds the code can say so of any number of
/// machines.
#[test]
fn a_false_address_of_a_relay_in_one_network_does_not_keep_a_friend_away_in_the_other() {
    let behind = Behind::start();
    let two = &behind.two;
    let (_open, lies) = silent(8);
    let lies = lies.into_iter().map(|addr| behind.through_relay_at(addr));
    let lies: Vec<_> = lies.collect();
    for _ in 0..3 {
        let nobody = PeerId::random();
        two.node
            .found_raw(machine(&two.codes[0], nobody, lies.clone()));
    }
    two.found(0, lies);
    two.found(1, vec![behind.good()]);
    behind.meet(&[0, 1]);
    // The dial of the first network is still under way, and does not hold the punch up.
    let (id, friend) = (two.codes[1].network_id(), id_of(&two.friend));
    let links = links_until(&two.node, id, friend, secs(8), |m| is_direct(m.link));
    assert!(!links[1..].contains(&Link::None), "{links:?}");
}

/// Whoever is behind the false address: nobody who speaks, and somebody else.
#[test]
fn a_false_address_of_a_relay_does_not_keep_a_friend_away_in_the_same_network() {
    for speaks in [false, true] {
        let behind = Behind::start();
        let (_open, mut lies) = silent(1);
        if speaks {
            lies = behind.two.wrong();
        }
        let lies = lies.into_iter().map(|addr| behind.through_relay_at(addr));
        let addrs = lies.chain([behind.good()]).collect();
        behind.two.found(0, addrs);
        behind.meet(&[0]);
    }
}

/// What a pair is told of each other: in each network that they share, where the other is.
fn told(wheres: [Vec<Vec<Multiaddr>>; 2], nodes: [&Handle; 2], codes: &[InviteCode]) -> Duration {
    let ids = nodes.map(id_of);
    let begun = Instant::now();
    for (code, nth) in codes.iter().zip(0..) {
        for (node, other) in [(0, 1), (1, 0)] {
            let addrs = wheres[other][nth].clone();
            nodes[node].found_raw(machine(code, ids[other], addrs));
        }
    }
    for (node, other) in [(nodes[0], ids[1]), (nodes[1], ids[0])] {
        for code in codes {
            let id = code.network_id();
            wait_for(node, FIND, id, other, MemberState::Verified);
            let links = links_until(node, id, other, secs(15), |m| is_direct(m.link));
            // On the first links: none is lost and made again.
            assert!(!links[1..].contains(&Link::None), "{links:?}");
        }
    }
    begun.elapsed()
}

/// Both ends dial for both networks, each at another address of the other.
fn ends_with_one_link(relayed: bool) {
    let mut took = [Duration::ZERO; 2];
    for shared in [1, 2] {
        // So that neither is connected to a relay of the other.
        let nets = [(); 2].map(|()| TestNet::start(2));
        let codes: Vec<_> = (0..shared).map(|_| InviteCode::generate()).collect();
        let nodes = nets.each_ref().map(|net| {
            let mut options = options(net.bootstrap());
            options.test = switches();
            options.shares = Shares::default();
            let node = start(options).unwrap();
            codes.iter().for_each(|code| join(&node, code));
            let me = id_of(&node);
            wait_until(&node, secs(20), "two relays", |status| {
                status.node.relays == 2 && net.relays_of(me).len() == 2
            });
            node
        });
        let wheres = [0, 1].map(|n: usize| {
            let addrs = if relayed {
                // One of each relay.
                let addrs = nets[n].bootstrap().into_iter();
                let is_tcp = |addr: &Multiaddr| addr.to_string().contains("/tcp/");
                let relayed = addrs.filter(is_tcp);
                relayed
                    .map(|addr| addr.with(Protocol::P2pCircuit))
                    .collect()
            } else {
                nodes[n].listeners()
            };
            let of_loopback: Vec<_> = addrs
                .into_iter()
                .filter(|addr: &Multiaddr| {
                    // A node lists its own relayed ones among those it listens on.
                    relayed == is_relayed(addr) && addr.to_string().starts_with("/ip4/127.0.0.1/")
                })
                .collect();
            assert!(of_loopback.len() >= 2, "{of_loopback:?}");
            of_loopback.into_iter().map(|addr| vec![addr]).collect()
        });
        took[shared - 1] = told(wheres, nodes.each_ref(), &codes);
        let ids = nodes.each_ref().map(id_of);
        let pairs = [(&nodes[0], ids[1]), (&nodes[1], ids[0])];
        stays_with_one_link(pairs, codes[0].network_id());
    }
    // A round is a few round trips. A punch that has to be made again takes 10 s more, and the next round
    // comes after 30 s.
    let [one, two] = took;
    assert!(
        one.max(two) < secs(25),
        "{one:?} with one network, {two:?} with two"
    );
}

#[test]
fn two_shared_networks_with_different_direct_addresses_end_with_one_link() {
    ends_with_one_link(false);
}

#[test]
fn two_shared_networks_with_different_relays_end_with_one_link() {
    ends_with_one_link(true);
}
