//! Friends that meet again by what each has remembered.

use std::net::UdpSocket;

use tempfile::TempDir;

use super::addresses::visit;
use super::direct::{is_direct, stays_with_one_link, switches, wait_for_relays};
use super::joining::{FIND, id_of, member, wait_for};
use super::*;
use crate::node::ports::tests::of_our_own;
use crate::testnet::stranger::{Manners, Stranger};
use crate::{NetworkStatus, Rejection};

const NOT_MEMBER: MemberState = MemberState::Rejected(Rejection::NotMember);

/// Friends that can only reach each other through a relay, or through the home network.
fn hidden() -> TestSwitches {
    TestSwitches {
        relays_on_loopback: true,
        ..Default::default()
    }
}

/// A machine that keeps its identity and its memory when its node is started anew.
struct Machine {
    folder: TempDir,
    bootstrap: Vec<Multiaddr>,
    switches: TestSwitches,
    code: InviteCode,
    /// As in a file.
    memory: Vec<u8>,
    node: Option<Handle>,
}

impl Machine {
    fn new(net: &TestNet, switches: TestSwitches, code: &InviteCode) -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            bootstrap: net.bootstrap(),
            switches,
            code: code.clone(),
            memory: Memory::default().written(),
            node: None,
        }
    }

    /// The same folder with all that is in it on another machine.
    fn copied(&self) -> Self {
        assert!(self.node.is_none(), "it is copied while nothing runs");
        let folder = tempfile::tempdir().unwrap();
        for file in std::fs::read_dir(self.folder.path()).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), folder.path().join(file.file_name())).unwrap();
        }
        Self {
            folder,
            bootstrap: self.bootstrap.clone(),
            switches: self.switches,
            code: self.code.clone(),
            memory: self.memory.clone(),
            node: None,
        }
    }

    fn remembers(&self) -> Memory {
        Memory::read(&self.memory).expect("it is what a node gave")
    }

    /// Starts the node and joins with what was remembered.
    fn start(&mut self) -> &Handle {
        self.start_before_joining();
        self.join()
    }

    fn start_before_joining(&mut self) -> &Handle {
        let mut options = options(self.bootstrap.clone());
        options.identity = Identity::load_or_create(self.folder.path()).unwrap().0;
        options.test = self.switches;
        let memory = self.remembers();
        (options.ports, options.relay) = (memory.ports, memory.relay);
        self.node = Some(start(options).unwrap());
        self.node()
    }

    fn join(&self) -> &Handle {
        let friends = self.remembers().networks.remove(&self.id());
        let friends = friends.unwrap_or_default();
        self.node().join(self.code.clone(), friends);
        wait_until(self.node(), secs(5), "the network", |status| {
            status.networks.iter().any(|n| n.id == self.id())
        });
        self.node()
    }

    /// Ends the node and keeps what it remembers.
    fn stop(&mut self) {
        let node = self.node.take().expect("it runs");
        node.stop();
        self.memory = node.memory().written();
    }

    fn node(&self) -> &Handle {
        self.node.as_ref().expect("it runs")
    }

    fn id(&self) -> NetworkId {
        self.code.network_id()
    }

    fn peer(&self) -> PeerId {
        id_of(self.node())
    }

    /// What the running node remembers of `peer`.
    fn friend(&self, peer: PeerId) -> Option<Friend> {
        let memory = self.node().memory();
        let mut friends = memory.networks.get(&self.id())?.iter();
        friends.find(|friend| friend.peer_id == peer).cloned()
    }

    #[track_caller]
    fn wait(&self, within: Duration, peer: PeerId, expected: MemberState) {
        wait_for(self.node(), within, self.id(), peer, expected);
    }
}

fn pair(net: &TestNet, switches: TestSwitches) -> [Machine; 2] {
    let code = InviteCode::generate();
    [(); 2].map(|()| Machine::new(net, switches, &code))
}

#[track_caller]
fn wait_met(machines: &[Machine; 2], within: Duration) {
    let [a, b] = machines;
    a.wait(within, b.peer(), MemberState::Verified);
    b.wait(within, a.peer(), MemberState::Verified);
}

/// The addresses of a node, which it has a moment after its start.
#[track_caller]
fn listens_at(node: &Handle) -> Vec<Multiaddr> {
    let listeners = || {
        let mut listeners = node.listeners();
        listeners.retain(|addr| !is_relayed(addr));
        listeners
    };
    wait_until(node, secs(20), "a port", |_| !listeners().is_empty());
    listeners()
}

/// Every status that says something of the network.
fn all_of(machine: &Machine) -> Vec<NetworkStatus> {
    let all = machine.node().all_after(0, Duration::ZERO).into_iter();
    let networks = all.flat_map(|status| status.networks.clone());
    networks.filter(|n| n.id == machine.id()).collect()
}

/// No lookup of `machine` since its start has named anybody.
#[track_caller]
fn assert_nobody_found(machine: &Machine) {
    for network in all_of(machine) {
        assert_eq!(network.looked_up.map_or(0, |lookup| lookup.machines), 0);
    }
}

/// Whether the two know enough to meet again: directly, or if they are [`hidden`] through a relay that
/// the one has kept and at which the other knows it.
fn can_meet_again(machines: &[Machine; 2]) -> bool {
    let knows_way = |a: &Machine, b: &Machine| {
        let Some(friend) = a.friend(b.peer()) else {
            return false;
        };
        if a.switches.allow_loopback {
            return friend.reached.is_some();
        }
        let relay = b.node().memory().relay.clone();
        relay.is_some_and(|relay| {
            let mut said = friend.said.iter();
            said.any(|(addr, _)| crate::addr::relay_in(addr) == Some(relay.peer))
        })
    };
    let [a, b] = machines;
    knows_way(a, b) || knows_way(b, a)
}

#[test]
fn friends_meet_again_while_no_server_knows_the_key() {
    thread::scope(|scope| {
        for switches in [switches(), hidden()] {
            for both in [false, true] {
                scope.spawn(move || meet_again(switches, both));
            }
        }
    });
}

fn meet_again(switches: TestSwitches, both: bool) {
    let net = TestNet::start(3);
    let mut machines = pair(&net, switches);
    for machine in &mut machines {
        machine.start();
    }
    wait_met(&machines, FIND);
    wait_until(machines[0].node(), FIND, "a way to meet again", |_| {
        can_meet_again(&machines)
    });
    net.forget_announcements();
    let again = if both { 2 } else { 1 };
    for machine in &mut machines[..again] {
        machine.stop();
    }
    for machine in &mut machines[..again] {
        machine.start();
    }
    let within = if both {
        // Before the first wait of the schedule is over, though neither was there yet when the other first
        // dialled it.
        secs(25)
    } else {
        // The one that has gone on may have to dial, after 30 s and then after 60.
        secs(120)
    };
    // It may not know yet that the other was away, so that one comes first.
    let peer = machines[1].peer();
    machines[0].wait(within, peer, MemberState::Verified);
    wait_met(&machines, within);
    for machine in &machines[..again] {
        assert_nobody_found(machine);
        // Nobody else has a place there, and it is remembered for the next time.
        assert_eq!(all_of(machine).last().unwrap().members.len(), 1);
    }
    let [a, b] = &machines;
    assert!(a.friend(b.peer()).is_some() && b.friend(a.peer()).is_some());
}

/// Somebody has copied the settings to a second PC, and uses both. To everybody else they are one, so
/// each takes the link to the friend from the other.
#[test]
fn one_identity_on_two_machines_ends_nobody() {
    thread::scope(|scope| {
        for switches in [switches(), hidden()] {
            scope.spawn(move || one_identity_on_two_machines(switches));
        }
    });
}

fn one_identity_on_two_machines(switches: TestSwitches) {
    let net = TestNet::start(3);
    let mut machines = pair(&net, switches);
    for machine in &mut machines {
        machine.start();
    }
    wait_met(&machines, FIND);
    wait_until(machines[0].node(), FIND, "a way to meet again", |_| {
        can_meet_again(&machines)
    });
    let [mut one, friend] = machines;
    one.stop();
    let mut twin = one.copied();
    one.start();
    twin.start();
    let (id, friend_id) = (one.peer(), friend.peer());
    assert_eq!(twin.peer(), id);
    let all = [(&one, friend_id), (&twin, friend_id), (&friend, id)];
    let opened = || all.map(|(machine, _)| machine.node().opened());
    let (before, begun) = (opened(), Instant::now());
    let mut have_met = [false; 3];
    let mut look = || {
        for (has_met, (machine, other)) in have_met.iter_mut().zip(all) {
            assert!(!machine.node().has_ended());
            let status = machine.node().status();
            let other = member(&status, machine.id(), other);
            *has_met |= other.is_some_and(|other| other.state == MemberState::Verified);
        }
        thread::sleep(Duration::from_millis(100));
        have_met == [true; 3]
    };
    while begun.elapsed() < secs(90) {
        look();
    }
    // A few to servers, and one or two each time that the link changes hands, every 30 s or so. There
    // were 9 at most.
    let after = opened();
    for (before, after) in before.into_iter().zip(after) {
        assert!(after - before <= 25, "{before} {after}");
    }
    // Neither shuts the other out for good.
    while !look() {
        assert!(begun.elapsed() < secs(240), "one of them has met nobody");
    }
}

#[test]
fn a_remembered_friend_is_listed_from_the_start_and_must_prove_itself() {
    let net = TestNet::start(2);
    let [mut a, mut b] = pair(&net, switches());
    net.forget_announcements();
    b.start_before_joining();
    let (b_id, b_at) = (b.peer(), listens_at(b.node()));
    let friend = |peer, reached| Friend::new(peer, SystemTime::now(), Vec::new(), Some(reached));
    // Of the other one all that is known is that somebody else is there now.
    let gone = PeerId::random();
    let mut memory = Memory::default();
    let friends = vec![friend(b_id, b_at[0].clone()), friend(gone, b_at[0].clone())];
    memory.networks.insert(a.id(), friends);
    a.memory = memory.written();
    // B is there, and has not joined.
    a.start();
    a.wait(secs(20), b_id, NOT_MEMBER);
    a.wait(secs(20), gone, MemberState::Unreachable);
    let first = &all_of(&a)[0];
    let states: Vec<_> = first.members.iter().map(|m| m.state).collect();
    assert_eq!(states, [MemberState::Connecting; 2]);
    // It is forgotten at once, and the one that said nothing is not.
    assert!(a.friend(b_id).is_none());
    assert!(a.friend(gone).is_some());
    for network in all_of(&a) {
        let is_verified = |m: &crate::MemberStatus| m.state == MemberState::Verified;
        assert!(!network.members.iter().any(is_verified));
    }

    // Now it has joined, and knows A from before.
    let mut memory = Memory::default();
    let a_at = listens_at(a.node());
    let friends = vec![friend(a.peer(), a_at[0].clone())];
    memory.networks.insert(b.id(), friends);
    b.memory = memory.written();
    b.join();
    b.wait(secs(30), a.peer(), MemberState::Verified);
    a.wait(secs(90), b_id, MemberState::Verified);
    assert!(a.friend(b_id).is_some());
}

#[test]
fn both_dial_at_once_and_one_link_stays() {
    let no_quic = TestSwitches {
        no_quic: true,
        ..switches()
    };
    let no_tcp = TestSwitches {
        no_tcp: true,
        ..switches()
    };
    thread::scope(|scope| {
        for switches in [switches(), no_quic, no_tcp] {
            scope.spawn(move || {
                let net = TestNet::start(1);
                net.forget_announcements();
                let mut machines = pair(&net, switches);
                let known = machines.each_mut().map(|machine| {
                    let node = machine.start_before_joining();
                    (id_of(node), listens_at(node))
                });
                for (machine, (peer, at)) in machines.iter_mut().zip(known.iter().rev()) {
                    let said = at
                        .iter()
                        .map(|addr| (addr.clone(), minutes(SystemTime::now())));
                    let friend = Friend::new(*peer, SystemTime::now(), said.collect(), None);
                    let mut memory = Memory::default();
                    memory.networks.insert(machine.id(), vec![friend]);
                    machine.memory = memory.written();
                }
                for machine in &machines {
                    machine.join();
                }
                wait_met(&machines, secs(30));
                let [a, b] = &machines;
                let nodes = [(a.node(), b.peer()), (b.node(), a.peer())];
                stays_with_one_link(nodes, a.id());
                assert_nobody_found(a);
                assert_nobody_found(b);
            });
        }
    });
}

#[test]
fn who_left_or_says_it_is_no_member_is_forgotten() {
    let net = TestNet::start(3);
    let mut machines = pair(&net, switches());
    for machine in &mut machines {
        machine.start();
    }
    wait_met(&machines, FIND);
    let [mut a, mut b] = machines;
    // It is in there from the status on that says so.
    assert!(a.friend(b.peer()).is_some());
    b.node().leave(b.id());
    wait_until(a.node(), secs(20), "forgotten", |_| {
        a.friend(b.peer()).is_none()
    });
    // Whoever leaves forgets them all.
    wait_until(b.node(), secs(20), "no network", |status| {
        status.networks.is_empty()
    });
    assert!(b.node().memory().networks.is_empty());

    // They are friends again. Then B leaves while A is not there to be told.
    b.join();
    wait_met_again(&a, &b);
    a.stop();
    let b_id = b.peer();
    assert_eq!(a.remembers().networks[&a.id()].len(), 1);
    b.node().leave(b.id());
    wait_until(b.node(), secs(20), "no network", |status| {
        status.networks.is_empty()
    });
    b.stop();
    b.start_before_joining();
    a.start();
    a.wait(FIND, b_id, NOT_MEMBER);
    assert!(a.friend(b_id).is_none());
}

#[track_caller]
fn wait_met_again(a: &Machine, b: &Machine) {
    a.wait(secs(120), b.peer(), MemberState::Verified);
    b.wait(secs(20), a.peer(), MemberState::Verified);
}

/// Where it listens, as [`Memory`] has it.
#[track_caller]
fn ports_of(node: &Handle) -> Ports {
    wait_until(node, secs(20), "two ports", |_| {
        let ports = node.memory().ports;
        let listens = node.listeners();
        listens.len() >= 2 && crate::node::ports::of(&listens) == ports
    });
    node.memory().ports
}

#[test]
fn the_same_ports_are_used_again_and_others_if_they_are_taken() {
    let start_at = |ports| {
        let mut options = options(vec![dead_address()]);
        options.ports = ports;
        start(options).unwrap()
    };
    let ports = of_our_own();
    let first = start_at(ports);
    assert!(ports_of(&first) == ports);
    // The library would share both with it.
    let beside = start_at(ports);
    let others = ports_of(&beside);
    assert!(others.udp.is_some_and(|port| Some(port) != ports.udp));
    assert!(others.tcp.is_some_and(|port| Some(port) != ports.tcp));
    first.shutdown();
    let second = start_at(ports);
    assert!(ports_of(&second) == ports);
    // It can still be asked for when the node is gone.
    second.stop();
    assert!(second.memory().ports == ports);
    // One of the two may be free.
    let udp = UdpSocket::bind(("127.0.0.1", ports.udp.unwrap())).unwrap();
    let third = ports_of(&start_at(ports));
    assert!(third.udp != ports.udp && third.tcp == ports.tcp);
    drop(udp);
}

#[test]
fn a_relay_is_remembered_only_if_a_proven_friend_came_through_it() {
    let net = TestNet::start(3);
    let [mut a, mut b] = pair(&net, hidden());
    a.start();
    wait_for_relays(a.node());
    let relays = |node: &Handle| {
        let listeners = node.listeners();
        let relays = listeners.iter().filter_map(crate::addr::relay_in);
        relays.collect::<Vec<_>>()
    };
    // Somebody who holds no code comes through one.
    let keys = InviteCode::generate().keys();
    let stranger = Stranger::start(net.bootstrap(), &keys, Manners::default());
    visit(&stranger, a.node());
    assert!(a.node().memory().relay.is_none());
    // So does a friend, through one of either.
    b.start();
    let machines = [a, b];
    wait_met(&machines, FIND);
    let kept = machines.each_ref().map(|machine| {
        let relay = machine.node().memory().relay.clone();
        relay.map(|relay| (relay.peer, relays(machine.node()).contains(&relay.peer)))
    });
    // Whoever was dialled has it from the moment of the proof.
    assert!(kept.iter().any(Option::is_some));
    let own: Vec<_> = kept.iter().flatten().map(|(_, is_own)| *is_own).collect();
    assert!(own.iter().all(|is_own| *is_own));

    // In a run in which nobody comes, it is asked again and then forgotten.
    let [a, b] = machines;
    let mut machine = if kept[0].is_some() { a } else { b };
    machine.stop();
    let known = machine.remembers().relay.expect("it was kept").peer;
    machine.memory = {
        let mut memory = machine.remembers();
        memory.networks.clear();
        memory.written()
    };
    let node = machine.start_before_joining();
    wait_for_relays(node);
    assert!(relays(node).contains(&known));
    assert!(node.memory().relay.is_none());
}

/// The relay has another address since. A connection to it that comes about otherwise is there long before
/// the dial to the old one has failed.
#[test]
fn a_relay_that_has_moved_is_held_and_remembered_where_it_is_now() {
    let net = TestNet::start(3);
    let mut machines = pair(&net, hidden());
    // Nobody answers there.
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let old: Multiaddr = format!("/ip4/127.0.0.1/udp/{port}/quic-v1")
        .parse()
        .unwrap();
    let relay = net.peer_ids()[0];
    for machine in &mut machines {
        let addr = old.clone();
        let memory = Memory {
            relay: Some(KnownRelay { peer: relay, addr }),
            ..Memory::default()
        };
        machine.memory = memory.written();
        machine.start();
    }
    let is_old = |addr: &Multiaddr| addr.to_string().contains(&old.to_string());
    let is_there = |addr: &Multiaddr| crate::addr::relay_in(addr) == Some(relay);
    for machine in &machines {
        wait_for_relays(machine.node());
        // It is still asked first. A place is in the status a moment before it is among the listeners. Were
        // two others taken, this one would never come.
        wait_until(machine.node(), secs(5), "a place at that relay", |_| {
            machine.node().listeners().iter().any(is_there)
        });
    }
    wait_met(&machines, FIND);
    // What each has announced, as the other knows it.
    let [a, b] = &machines;
    for (machine, other) in [(a, b), (b, a)] {
        let friend = || machine.friend(other.peer()).unwrap();
        wait_until(machine.node(), FIND, "both relays", |_| {
            friend().said.len() == 2
        });
        assert!(!friend().said.iter().any(|(addr, _)| is_old(addr)));
    }
    let kept = machines.each_ref().map(|m| m.node().memory().relay.clone());
    assert!(kept.iter().any(Option::is_some));
    assert!(!kept.iter().flatten().any(|relay| is_old(&relay.addr)));
}

/// Two that are [`hidden`] and have one relay in common, the first of `net`. Each remembers it at `own`, and
/// the other one behind it at each of `said`. They enter the network by other servers, and no server
/// tells who else is there.
fn behind_one_relay(net: &TestNet, own: &Multiaddr, said: &[Multiaddr]) -> [Machine; 2] {
    let relay = net.peer_ids()[0];
    let mut machines = pair(net, hidden());
    let ids = machines.each_ref().map(|machine| {
        let identity = Identity::load_or_create(machine.folder.path()).unwrap().0;
        identity.peer_id()
    });
    let said: Vec<_> = said
        .iter()
        .map(|addr| {
            let way = addr.clone().with(Protocol::P2p(relay));
            (way.with(Protocol::P2pCircuit), minutes(SystemTime::now()))
        })
        .collect();
    for (machine, other) in machines.iter_mut().zip([ids[1], ids[0]]) {
        machine
            .bootstrap
            .retain(|addr| swarm::peer_of(addr) != Some(relay));
        let friend = Friend::new(other, SystemTime::now(), said.clone(), None);
        let addr = own.clone();
        let memory = Memory {
            relay: Some(KnownRelay { peer: relay, addr }),
            networks: [(machine.code.network_id(), vec![friend])].into(),
            ..Memory::default()
        };
        machine.memory = memory.written();
        // The dial there is on this machine. On a busy one it can take longer than the usual 3 s, after
        // which others may dial the relay too.
        machine.switches.relay_alone_for = Some(secs(60));
    }
    net.forget_announcements();
    machines
}

/// Over TCP and over QUIC.
fn addrs_of_first(net: &TestNet) -> [Multiaddr; 2] {
    let addrs = net.bootstrap();
    [0, 1].map(|index| swarm::without_peer(&addrs[index]))
}

/// The relays of the public network pass a caller on over any connection that they have. The library
/// takes it only on the one that the reservation is on.
#[test]
fn a_relay_that_friends_are_behind_too_has_one_connection() {
    // Where it is remembered, where the friends say that it is, and whether it is a bootstrap peer too.
    let cases: [(usize, &[usize], bool); 5] = [
        (0, &[0], false),
        (0, &[1], false),
        (1, &[0], true),
        (0, &[0], true),
        (1, &[0, 1], false),
    ];
    thread::scope(|scope| {
        for (own, said, is_bootstrap) in cases {
            scope.spawn(move || {
                let net = TestNet::start(3);
                let addrs = addrs_of_first(&net);
                let said: Vec<_> = said.iter().map(|index| addrs[*index].clone()).collect();
                let mut machines = behind_one_relay(&net, &addrs[own], &said);
                if is_bootstrap {
                    for machine in &mut machines {
                        machine.bootstrap = net.bootstrap();
                    }
                }
                let first = id_of(machines[0].start());
                wait_until(machines[0].node(), FIND, "the reservation", |_| {
                    net.relays_of(first).contains(&0)
                });
                assert_eq!(net.connections_of(0, first), 1);
                // It dials the one that was there before at once.
                machines[1].start();
                wait_met(&machines, secs(25));
                let has_one = || {
                    for machine in &machines {
                        assert_eq!(net.connections_of(0, machine.peer()), 1);
                    }
                };
                has_one();
                machines.iter().for_each(|m| m.node().network_changed());
                thread::sleep(secs(3));
                has_one();
            });
        }
    });
}

/// What this node knows of the relay is wrong, and what it knows of the friend is right.
#[test]
fn a_relay_that_is_silent_where_it_was_does_not_keep_a_friend_away() {
    let net = TestNet::start(3);
    let [good, _] = addrs_of_first(&net);
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let old = format!("/ip4/127.0.0.1/udp/{port}/quic-v1");
    let [friend, mut machine] = behind_one_relay(&net, &good, std::slice::from_ref(&good));
    let mut friend = friend;
    let id = id_of(friend.start());
    wait_until(friend.node(), FIND, "the reservation", |_| {
        net.relays_of(id).contains(&0)
    });
    let mut memory = machine.remembers();
    memory.relay.as_mut().unwrap().addr = old.parse().unwrap();
    machine.memory = memory.written();
    machine.start();
    // The first dial reaches it. The next one would come 30 s after that has failed.
    machine.wait(secs(20), id, MemberState::Verified);
}

/// Everything here is on 127.0.0.1, which counts as the home network.
#[test]
fn an_address_on_the_home_network_is_not_remembered() {
    let net = TestNet::start(3);
    let at_home = TestSwitches {
        allow_loopback: true,
        lan_on_loopback: true,
        ..Default::default()
    };
    let mut machines = pair(&net, at_home);
    for machine in &mut machines {
        machine.start();
    }
    wait_met(&machines, FIND);
    let [a, b] = &machines;
    for (machine, other) in [(a, b.peer()), (b, a.peer())] {
        wait_until(machine.node(), FIND, "a link at home", |status| {
            let member = member(status, machine.id(), other);
            member.is_some_and(|m| matches!(m.link, Link::Direct { lan: true, .. }))
        });
        wait_until(machine.node(), secs(20), "no address at home", |_| {
            machine
                .friend(other)
                .is_some_and(|friend| friend.reached.is_none())
        });
        let friend = machine.friend(other).unwrap();
        assert!(friend.said.iter().all(|(addr, _)| is_relayed(addr)));
    }
}

/// So that a program which saves at its end has the time until which they were together.
#[test]
fn what_is_remembered_can_be_had_after_the_end() {
    let net = TestNet::start(3);
    let mut machines = pair(&net, switches());
    for machine in &mut machines {
        machine.start();
    }
    wait_met(&machines, FIND);
    let [a, b] = machines;
    let peer = b.peer();
    wait_until(a.node(), FIND, "a direct link", |status| {
        member(status, a.id(), peer).is_some_and(|m| is_direct(m.link))
    });
    let before = a.friend(peer).unwrap().last_met;
    thread::sleep(Duration::from_millis(1100));
    a.node().stop();
    assert!(a.friend(peer).unwrap().last_met > before);
}
