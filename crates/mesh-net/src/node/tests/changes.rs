//! What a node does when the network of its machine changes. Most tests just tell it so: the
//! network of the machine they run on stays as it is.

use super::direct::{is_direct, switches, wait_for_relays};
use super::joining::{id_of, join, joined, member};
use super::streams::{Two, echo};
use super::*;
use crate::{InviteCode, Need, Transport};

/// A node that has just announced itself in a network and looked it up, on a server that counts the
/// lookups. The next one is due 20 s after the last.
fn looked_up() -> (TestNet, Handle) {
    let net = TestNet::start(1);
    let node = joined(&net, &InviteCode::generate());
    wait_until(&node, secs(40), "an announce and a lookup", |status| {
        let network = &status.networks[0];
        network.announced.is_some() && network.looked_up.is_some()
    });
    // An announce that worked has it looked up once more.
    thread::sleep(secs(2));
    (net, node)
}

/// Waits until the server was asked in `expected` lookups, and no more.
#[track_caller]
fn wait_asked(net: &TestNet, expected: usize, within: Duration) {
    let deadline = Instant::now() + within;
    while net.asked(0).1 < expected {
        assert!(Instant::now() < deadline, "{:?}", net.asked(0));
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(secs(1));
    assert_eq!(net.asked(0).1, expected);
}

/// Whatever it is asked for, the one under way may have passed by what is new.
#[test]
fn a_lookup_asked_for_during_another_comes_after_it() {
    let (net, node) = looked_up();
    let before = net.asked(0).1;
    node.look_up_and(0);
    wait_asked(&net, before + 1, secs(3));
    node.look_up_and(3);
    wait_asked(&net, before + 3, secs(3));
}

#[test]
fn every_network_is_looked_up_at_once_and_again_after_10_s() {
    let (net, node) = looked_up();
    let before = net.asked(0).1;
    let first = Instant::now();
    node.network_changed();
    wait_asked(&net, before + 1, secs(5));
    // As when a cable is pulled and another network takes over.
    for _ in 0..3 {
        node.network_changed();
        thread::sleep(secs(1));
    }
    while first.elapsed() < Duration::from_millis(9500) {
        assert_eq!(net.asked(0).1, before + 1);
        thread::sleep(Duration::from_millis(50));
    }
    wait_asked(&net, before + 2, secs(3));
    assert!(first.elapsed() < secs(15), "that was the schedule");
    // What it knows is still there.
    let status = node.status();
    assert_eq!(status.networks.len(), 1);
    assert_eq!(status.node.phase, Phase::Online);
}

/// Seen by the node itself. The connections may go with the listeners, so the servers do not hear of
/// every lookup.
#[test]
fn an_address_that_goes_or_comes_is_a_change() {
    let (_net, node) = looked_up();
    let last = |status: &Status| status.networks[0].looked_up.map(|lookup| lookup.at);
    let looks_up = |change: &dyn Fn()| {
        let before = last(&node.status());
        change();
        wait_until(&node, secs(4), "a lookup", |status| last(status) > before);
    };
    looks_up(&|| node.stop_listening());
    // The one through the relay goes by itself.
    assert!(node.listeners().iter().all(is_relayed));
    thread::sleep(secs(10));
    looks_up(&|| node.listen("/ip4/127.0.0.1/tcp/0".parse().unwrap()));
}

/// It counts as online until a round of dials has failed, and the round is up to 30 s away.
#[test]
fn a_network_that_returns_soon_is_used_at_once() {
    let mut net = TestNet::start(1);
    let begun = Instant::now();
    // Over TCP the end of the server is known at once.
    let mut bootstrap = net.bootstrap();
    bootstrap.retain(|addr| addr.to_string().contains("/tcp/"));
    let node = node(bootstrap);
    wait_until(&node, secs(10), "online", |status| {
        status.node.phase == Phase::Online
    });
    net.stop(0);
    let alone = wait_until(&node, secs(10), "nobody", |status| {
        status.node.connections == 0
    });
    assert_eq!(alone.node.phase, Phase::Online);
    net.restart(0);
    node.network_changed();
    wait_until(&node, secs(5), "the server", |status| {
        status.node.connections > 0
    });
    assert!(begun.elapsed() < secs(25), "that was the next round");
}

#[test]
fn what_works_stays() {
    thread::scope(|scope| {
        for transport in [Transport::Tcp, Transport::Quic] {
            scope.spawn(move || {
                let mut two = Two::over(transport);
                let mut stream = two.stream(0, Need::Any);
                let before = two.links();
                // Both ends at once, then one of them once more.
                two.nodes.iter().for_each(Handle::network_changed);
                thread::sleep(secs(12));
                two.nodes[0].network_changed();
                // Longer than it takes to give up a connection that does not answer.
                let until = Instant::now() + secs(35);
                while Instant::now() < until {
                    echo(&mut stream);
                    assert_eq!(two.links(), before);
                    thread::sleep(secs(1));
                }
                for (node, other) in [(0, 1), (1, 0)] {
                    let status = two.nodes[node].status();
                    let member = member(&status, two.code.network_id(), two.ids[other]);
                    let member = member.expect("the other");
                    assert_eq!(member.state, MemberState::Verified);
                    assert!(member.rtt.is_some());
                }
            });
        }
    });
}

/// Without a change, only the next ping tells, and its loss is not enough: that takes about a minute.
#[test]
fn a_connection_that_is_dead_goes_soon() {
    let two = Two::over(Transport::Tcp);
    let _frozen = two.nodes[1].freeze();
    let begun = Instant::now();
    two.nodes[0].network_changed();
    while !two.nodes[0].links_to(two.ids[1]).is_empty() {
        assert!(begun.elapsed() < secs(40), "it is still there");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn whether_it_can_be_reached_is_tested_anew() {
    let net = TestNet::start_dialling_back(3);
    let node = node(net.bootstrap());
    let is = |reachable| move |status: &Status| status.node.reachable == reachable;
    let before = wait_until(&node, secs(40), "reachable", is(Reachable::Yes));
    node.network_changed();
    wait_until(&node, secs(5), "unknown", is(Reachable::Unknown));
    // The servers it stays connected to are not asked again, but whoever it connects to is.
    for addr in net.bootstrap() {
        node.dial_raw(swarm::peer_of(&addr).unwrap(), addr);
    }
    let after = wait_until(&node, secs(40), "reachable again", is(Reachable::Yes));
    assert!(after.revision > before.revision);
}

/// Addresses on which nothing listens, without the peer id that a punch adds.
fn dead_ports(ports: std::ops::RangeInclusive<u16>) -> Vec<Multiaddr> {
    let addr = |port| format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();
    ports.map(addr).collect()
}

/// The dead ones of the ports at which a member that connects to `node` through a relay is told to
/// dial it for a hole punch, in this order. Those at which it really was seen are high.
fn offered(node: &Handle, code: &InviteCode, net: &TestNet) -> Vec<u16> {
    let id = id_of(node);
    let mut options = options(net.bootstrap());
    options.test = switches();
    let other = start(options).unwrap();
    join(&other, code);
    // It has been seen somewhere by then, or it would have nothing to offer itself.
    wait_until(&other, secs(20), "a relay", |status| status.node.relays > 0);
    let relayed = node.listeners().into_iter().find(is_relayed);
    other.dial_raw(id, relayed.expect("it has a relay"));
    let deadline = Instant::now() + secs(20);
    loop {
        // An attempt that failed is repeated, with the same ones.
        let punched = other.punched();
        if !punched.is_empty() {
            let mut ports = Vec::new();
            for port in punched.iter().filter_map(tcp_port) {
                if port < 1024 && !ports.contains(&port) {
                    ports.push(port);
                }
            }
            return ports;
        }
        assert!(Instant::now() < deadline, "no punch");
        thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn tcp_port(addr: &Multiaddr) -> Option<u16> {
    addr.iter().find_map(|part| match part {
        Protocol::Tcp(port) => Some(port),
        _ => None,
    })
}

/// The other end dials eight at a time, and those of the old network do not even refuse.
#[test]
fn a_hole_punch_after_a_change_is_offered_the_new_addresses() {
    let net = TestNet::start(1);
    let mut options = options(net.bootstrap());
    options.test = switches();
    let node = start(options).unwrap();
    // Nobody else is offered any.
    let code = InviteCode::generate();
    join(&node, &code);
    wait_until(&node, secs(20), "a relay", |status| status.node.relays > 0);
    node.seen_at(dead_ports(1..=20));
    // The latest is the likeliest.
    assert_eq!(offered(&node, &code, &net)[..3], [20, 19, 18]);
    node.network_changed();
    node.seen_at(dead_ports(21..=22));
    assert_eq!(offered(&node, &code, &net), [22, 21]);
}

/// Two members that had found each other, lost each other, and then dialled in vain so often that
/// their next dials are 8 min away.
struct Lost {
    net: TestNet,
    nodes: [Handle; 2],
    code: InviteCode,
}

impl Lost {
    /// `meanwhile` happens while the two are still connected, directly.
    fn after(meanwhile: impl FnOnce(&mut TestNet, &[Handle; 2])) -> Self {
        let mut net = TestNet::start(2);
        let code = InviteCode::generate();
        let nodes = [(); 2].map(|()| {
            let mut options = options(net.bootstrap());
            options.test = switches();
            let node = start(options).unwrap();
            wait_for_relays(&node);
            join(&node, &code);
            node
        });
        let lost = |net, nodes| Self { net, nodes, code };
        let ids = nodes.each_ref().map(id_of);
        let pairs = [(0, 1), (1, 0)];
        for (node, other) in pairs {
            wait_until(&nodes[node], secs(60), "a direct link", |status| {
                let network = &status.networks[0];
                member(status, network.id, ids[other]).is_some_and(|member| {
                    member.state == MemberState::Verified && is_direct(member.link)
                })
            });
        }
        meanwhile(&mut net, &nodes);
        let deadline = Instant::now() + secs(10);
        loop {
            let links = pairs.map(|(node, other)| nodes[node].links_to(ids[other]));
            if links.iter().all(Vec::is_empty) {
                break;
            }
            assert!(Instant::now() < deadline, "{links:?}");
            for (id, _) in &links[0] {
                nodes[0].close_raw(*id);
            }
            thread::sleep(Duration::from_millis(50));
        }
        for (node, other) in pairs {
            nodes[node].fail_dials(ids[other], 5);
        }
        lost(net, nodes)
    }

    fn are(&self, state: MemberState) -> bool {
        [(0, 1), (1, 0)].iter().all(|&(node, other)| {
            let status = self.nodes[node].status();
            member(&status, self.code.network_id(), id_of(&self.nodes[other]))
                .is_some_and(|member| member.state == state)
        })
    }

    #[track_caller]
    fn meet(&self, within: Duration) {
        let deadline = Instant::now() + within;
        while !self.are(MemberState::Verified) {
            assert!(Instant::now() < deadline, "{:#?}", self.nodes[0].status());
            thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn members_that_lost_each_other_meet_soon_after_a_change() {
    let lost = Lost::after(|_, _| {});
    // Lookups name them all the time.
    thread::sleep(secs(3));
    lost.nodes.iter().for_each(|node| node.look_up_and(0));
    thread::sleep(secs(2));
    assert!(lost.are(MemberState::Unreachable));
    lost.nodes.iter().for_each(Handle::network_changed);
    lost.meet(secs(15));
}

#[test]
fn members_meet_soon_after_the_internet_is_back() {
    let mut lost = Lost::after(|net, nodes| {
        net.stop(0);
        net.stop(1);
        for node in nodes {
            wait_until(node, secs(60), "no connection", |status| {
                status.node.phase == Phase::NoConnection
            });
        }
    });
    lost.net.restart(0);
    lost.net.restart(1);
    for node in &lost.nodes {
        wait_until(node, secs(90), "online", |status| {
            status.node.phase == Phase::Online
        });
    }
    // The servers have forgotten who announced itself. It is said again once there is a relay for
    // 10 s, and the lookups after that come every 20 s.
    lost.meet(secs(40));
}
