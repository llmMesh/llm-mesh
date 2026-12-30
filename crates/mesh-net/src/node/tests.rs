//! The node against a private network on 127.0.0.1.

mod addresses;
mod changes;
mod dht;
mod direct;
mod joining;
mod limits;
mod memory;
mod shared;
mod strangers;
mod streams;
mod ways;

use std::collections::HashSet;
use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::{Multiaddr, PeerId};

use super::discovery::{AnnounceKeys, Key};
use super::*;
use crate::keys::{Says, hello};
use crate::node::member::{Answer, Request, wire};
use crate::seal::Minutes;
use crate::testnet::stranger::{Manners, Say, Stranger};
use crate::testnet::{next_before, wait_until};
use crate::{
    InviteCode, Link, MemberState, OtherVersion, Phase, PortMapping, Reachable, StepKind, Way,
};

/// Discovery without a network to join.
#[derive(Debug)]
pub(super) enum Raw {
    Announce(AnnounceKeys),
    /// Every announcer goes to the sender, which is dropped at the end.
    Lookup(AnnounceKeys, Sender<Announcer>),
    LastAnnounce(Sender<Option<Instant>>),
    /// As if 12 h had passed since the last announce of each key.
    AnnounceAgain,
    /// Tells the server at this address something.
    Tell(PeerId, Multiaddr),
    /// How many connections to the peer the swarm holds.
    ConnectionsTo(PeerId, Sender<usize>),
    /// What the networks know of the version a peer speaks.
    OtherVersion(PeerId, Sender<Option<OtherVersion>>),
    /// How many connections were opened since the start.
    Opened(Sender<u64>),
    /// As if a lookup had just found this.
    Found(Found),
    /// The open connections to the peer.
    Links(PeerId, Sender<Vec<(ConnectionId, Link)>>),
    Listeners(Sender<Vec<Multiaddr>>),
    /// Makes a connection, whatever there is already.
    Dial(PeerId, Multiaddr),
    Close(ConnectionId),
    /// The network of this machine changed.
    NetworkChanged,
    /// Asks for a lookup of every network, has it begin, and asks this many times more.
    LookUpAnd(usize),
    /// As if this many dials to the peer, which is not connected, had failed in a row.
    FailDials(PeerId, u32),
    /// Ends every listener.
    StopListening,
    Listen(Multiaddr),
    /// Leaves the network and stops, at a moment when its lookups are due and an announce of the key.
    LeaveAndStop(NetworkId, AnnounceKeys),
    /// Somebody else for each of these addresses says that it sees this node there, one after the other.
    SeenAt(Vec<Multiaddr>),
    /// Every address that a hole punch has dialled: what the other end offered.
    Punched(Sender<Vec<Multiaddr>>),
    /// As if the router had opened a port and said so: what the library does then.
    Mapped(Multiaddr),
    /// Every address that this node could tell somebody as its own: where it listens, where the router
    /// or a test found it, and where others see it. Relayed ones are left out.
    Own(Sender<Vec<Multiaddr>>),
}

type Announcer = (PeerId, Vec<Multiaddr>);

/// The lookups under way.
#[derive(Default)]
pub(super) struct Lookups(HashMap<Key, RawLookup>);

#[derive(Default)]
struct RawLookup {
    found: Vec<Announcer>,
    askers: Vec<Sender<Announcer>>,
}

impl Lookups {
    fn add(&mut self, key: Key, asker: Sender<Announcer>) {
        let lookup = self.0.entry(key).or_default();
        // It may be under way already.
        for announcer in &lookup.found {
            let _ = asker.send(announcer.clone());
        }
        lookup.askers.push(asker);
    }

    pub(super) fn on_found(&mut self, found: &Found) {
        match found {
            Found::Announced { .. } => {}
            Found::Machine { key, peer, addrs } => {
                if let Some(lookup) = self.0.get_mut(key) {
                    let addrs = addrs.iter().map(|(addr, _)| addr.clone());
                    let announcer = (*peer, addrs.collect::<Vec<_>>());
                    for asker in &lookup.askers {
                        // It may have stopped waiting.
                        let _ = asker.send(announcer.clone());
                    }
                    lookup.found.push(announcer);
                }
            }
            // Nothing is checked here: this runs on the node's thread, which a test must not end.
            // The askers may also have come late to a lookup that the node began by itself.
            Found::LookupDone { key, .. } => {
                self.0.remove(key);
            }
        }
    }
}

impl Node<'_> {
    pub(super) fn on_raw(&mut self, raw: Raw, now: Instant) {
        match raw {
            Raw::Announce(keys) => self.announces.add(keys, now),
            Raw::Lookup(keys, asker) => {
                if self.discovery.lookup(&mut self.swarm, &keys).is_some() {
                    self.raw_lookups.add(keys.key, asker);
                }
            }
            Raw::LastAnnounce(asker) => {
                let _ = asker.send(self.announces.last());
            }
            Raw::AnnounceAgain => self.announces.repeat_now(now),
            Raw::Tell(peer, addr) => self.discovery.tell_raw(&mut self.swarm, peer, addr),
            Raw::ConnectionsTo(peer, asker) => {
                // Counted by the first behaviour, which hears of every one.
                let open = self.swarm.behaviour().gate.connections_to(&peer);
                let _ = asker.send(open);
            }
            Raw::OtherVersion(peer, asker) => {
                let _ = asker.send(self.networks.other_version(&peer));
            }
            Raw::Opened(asker) => {
                let _ = asker.send(self.opened);
            }
            Raw::Found(found) => self.on_found(found, now),
            Raw::Links(peer, asker) => {
                let _ = asker.send(self.networks.links_to(&peer));
            }
            Raw::Listeners(asker) => {
                let _ = asker.send(self.swarm.listeners().cloned().collect());
            }
            Raw::Dial(peer, addr) => {
                swarm::dial_member(&mut self.swarm, peer, vec![addr]);
            }
            Raw::Close(id) => {
                self.swarm.close_connection(id);
            }
            Raw::NetworkChanged => self.changes.report(),
            Raw::LookUpAnd(more) => {
                self.networks.look_up_now();
                self.advance_networks(now);
                (0..more).for_each(|_| self.networks.look_up_now());
            }
            Raw::FailDials(peer, times) => self.networks.fail_dials(peer, times, now),
            Raw::StopListening => {
                for (listener, _) in &self.listening {
                    self.swarm.remove_listener(*listener);
                }
            }
            Raw::Listen(addr) => {
                let _ = self.swarm.listen_on(addr);
            }
            Raw::LeaveAndStop(id, keys) => {
                self.leave(id, now);
                self.networks.look_up_now();
                self.announces.add(keys, now);
                self.wind_down();
            }
            Raw::SeenAt(addrs) => {
                for addr in &addrs {
                    self.seen.says(PeerId::random(), addr, now);
                }
                self.is_seen();
            }
            Raw::Punched(asker) => {
                let _ = asker.send(self.swarm.behaviour().punch.punched.clone());
            }
            Raw::Mapped(addr) => {
                self.swarm.add_external_address(addr.clone());
                let event = upnp::Event::NewExternalAddr(addr);
                self.on_behaviour_event(BehaviourEvent::Upnp(event), now);
            }
            Raw::Own(asker) => {
                let listens = self.swarm.listeners();
                let seen = self.swarm.behaviour().punch.offered();
                let own = listens.chain(self.swarm.external_addresses()).chain(seen);
                let _ = asker.send(own.filter(|addr| !is_relayed(addr)).cloned().collect());
            }
        }
    }
}

/// Where a node listens for TCP, which it does a moment after its start.
#[track_caller]
fn tcp_addr(node: &Handle) -> Multiaddr {
    let find = || {
        let is_tcp = |addr: &Multiaddr| addr.to_string().contains("/tcp/");
        node.listeners().into_iter().find(is_tcp)
    };
    wait_until(node, secs(20), "a TCP port", |_| find().is_some());
    find().unwrap()
}

impl Handle {
    fn announce_raw(&self, keys: AnnounceKeys) {
        let _ = self.commands.send(Command::Raw(Raw::Announce(keys)));
    }

    fn announce_again(&self) {
        let _ = self.commands.send(Command::Raw(Raw::AnnounceAgain));
    }

    fn tell(&self, peer: PeerId, addr: Multiaddr) {
        let _ = self.commands.send(Command::Raw(Raw::Tell(peer, addr)));
    }

    /// Who announces under `keys`, each once. Returns when the lookup is done or after 60 s, with
    /// what was found by then.
    fn lookup_raw(&self, keys: AnnounceKeys) -> Vec<PeerId> {
        let mut peers = Vec::new();
        for (peer, _) in self.lookup_with_addrs(keys) {
            if !peers.contains(&peer) {
                peers.push(peer);
            }
        }
        peers
    }

    /// The same, as it is found: an announcer comes again when more addresses of it are.
    fn lookup_with_addrs(&self, keys: AnnounceKeys) -> Vec<Announcer> {
        let (asker, found) = channel();
        let _ = self.commands.send(Command::Raw(Raw::Lookup(keys, asker)));
        let deadline = Instant::now() + secs(60);
        let left = || deadline.saturating_duration_since(Instant::now());
        std::iter::from_fn(|| found.recv_timeout(left()).ok()).collect()
    }

    pub(super) fn connections_to(&self, peer: PeerId) -> usize {
        let (asker, open) = channel();
        let _ = self
            .commands
            .send(Command::Raw(Raw::ConnectionsTo(peer, asker)));
        open.recv_timeout(secs(5)).expect("the node runs")
    }

    fn other_version(&self, peer: PeerId) -> Option<OtherVersion> {
        let (asker, version) = channel();
        let _ = self
            .commands
            .send(Command::Raw(Raw::OtherVersion(peer, asker)));
        version.recv_timeout(secs(5)).expect("the node runs")
    }

    fn opened(&self) -> u64 {
        let (asker, opened) = channel();
        let _ = self.commands.send(Command::Raw(Raw::Opened(asker)));
        opened.recv_timeout(secs(5)).expect("the node runs")
    }

    fn found_raw(&self, found: Found) {
        let _ = self.commands.send(Command::Raw(Raw::Found(found)));
    }

    fn links_to(&self, peer: PeerId) -> Vec<(ConnectionId, Link)> {
        let (asker, links) = channel();
        let _ = self.commands.send(Command::Raw(Raw::Links(peer, asker)));
        links.recv_timeout(secs(5)).expect("the node runs")
    }

    fn listeners(&self) -> Vec<Multiaddr> {
        let (asker, addrs) = channel();
        let _ = self.commands.send(Command::Raw(Raw::Listeners(asker)));
        addrs.recv_timeout(secs(5)).expect("the node runs")
    }

    fn dial_raw(&self, peer: PeerId, addr: Multiaddr) {
        let _ = self.commands.send(Command::Raw(Raw::Dial(peer, addr)));
    }

    fn close_raw(&self, id: ConnectionId) {
        let _ = self.commands.send(Command::Raw(Raw::Close(id)));
    }

    fn network_changed(&self) {
        let _ = self.commands.send(Command::Raw(Raw::NetworkChanged));
    }

    fn look_up_and(&self, more: usize) {
        let _ = self.commands.send(Command::Raw(Raw::LookUpAnd(more)));
    }

    fn fail_dials(&self, peer: PeerId, times: u32) {
        let _ = self
            .commands
            .send(Command::Raw(Raw::FailDials(peer, times)));
    }

    fn stop_listening(&self) {
        let _ = self.commands.send(Command::Raw(Raw::StopListening));
    }

    fn listen(&self, addr: Multiaddr) {
        let _ = self.commands.send(Command::Raw(Raw::Listen(addr)));
    }

    fn seen_at(&self, addrs: Vec<Multiaddr>) {
        let _ = self.commands.send(Command::Raw(Raw::SeenAt(addrs)));
    }

    fn punched(&self) -> Vec<Multiaddr> {
        let (asker, addrs) = channel();
        let _ = self.commands.send(Command::Raw(Raw::Punched(asker)));
        addrs.recv_timeout(secs(5)).expect("the node runs")
    }

    fn mapped(&self, addr: Multiaddr) {
        let _ = self.commands.send(Command::Raw(Raw::Mapped(addr)));
    }

    fn own(&self) -> Vec<Multiaddr> {
        let (asker, addrs) = channel();
        let _ = self.commands.send(Command::Raw(Raw::Own(asker)));
        addrs.recv_timeout(secs(5)).expect("the node runs")
    }

    /// Leaves its connections open and does nothing on them until the sender is dropped.
    fn freeze(&self) -> Sender<()> {
        self.streams().freeze_node()
    }

    /// When the last announce that worked ended.
    fn last_announce(&self) -> Option<Instant> {
        let (asker, last) = channel();
        let _ = self.commands.send(Command::Raw(Raw::LastAnnounce(asker)));
        last.recv_timeout(secs(5)).ok().flatten()
    }
}

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// Options for a node that never leaves 127.0.0.1.
fn options(bootstrap: Vec<Multiaddr>) -> Options {
    let mut options = Options::on_loopback(Identity::throwaway(), bootstrap);
    options.test.allow_loopback = true;
    options
}

fn node(bootstrap: Vec<Multiaddr>) -> Handle {
    start(options(bootstrap)).unwrap()
}

/// An address on which nothing listens. Port 1 is never handed out to another test.
fn dead_address() -> Multiaddr {
    "/ip4/127.0.0.1/tcp/1".parse().unwrap()
}

#[test]
fn goes_online_and_holds_two_relays() {
    let net = TestNet::start(3);
    let options = options(net.bootstrap());
    let id = options.identity.peer_id();
    let node = start(options).unwrap();
    let status = wait_until(&node, secs(20), "online with two relays", |status| {
        status.node.phase == Phase::Online
            && status.node.relays == 2
            // The relays say so too, and they are two different ones. Asked here because a relay
            // may note it a moment after the node does.
            && net.relays_of(id).len() == 2
    });
    assert_eq!(status.node.peer_id, id);
    assert!(status.node.connections >= 2);
    assert_eq!(status.node.reachable, Reachable::Unknown);
    assert_eq!(status.networks, []);
}

/// Everyone that the node connects to is told this. The app's name is not to be in it, and whoever
/// says that it speaks Kademlia is asked by others as a server.
#[test]
fn a_node_introduces_itself_as_a_client_without_the_apps_name() {
    let net = TestNet::start(1);
    let node = node(net.bootstrap());
    let id = node.status().node.peer_id;
    wait_until(&node, secs(20), "an introduction", |_| {
        net.introduction_of(0, id).is_some()
    });
    let said = net.introduction_of(0, id).unwrap();
    assert_eq!(said.protocol_version, "ipfs/0.1.0");
    let agent = concat!("mesh-net/", env!("CARGO_PKG_VERSION"));
    assert_eq!(said.agent_version, agent);
    let protocols: Vec<_> = said.protocols.iter().map(AsRef::<str>::as_ref).collect();
    // It lists what it speaks, so what is missing is not spoken.
    assert!(protocols.contains(&"/mesh-net/member/3"), "{protocols:?}");
    assert!(!protocols.contains(&"/ipfs/kad/1.0.0"), "{protocols:?}");
}

#[test]
fn a_lost_relay_is_replaced() {
    let mut net = TestNet::start(3);
    let node = node(net.bootstrap());
    let id = node.status().node.peer_id;
    wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2 && net.relays_of(id).len() == 2
    });
    let before = net.relays_of(id);
    net.stop(before[0]);
    // The status alone could be the one from before the loss.
    wait_until(&node, secs(20), "two relays again", |status| {
        status.node.relays == 2 && net.relays_of(id).len() == 2
    });
    assert_ne!(net.relays_of(id), before);
}

#[test]
fn one_relay_when_only_one_exists() {
    let net = TestNet::start(1);
    let node = node(net.bootstrap());
    let status = wait_until(&node, secs(20), "one relay", |status| {
        status.node.relays == 1
    });
    assert_eq!(status.node.phase, Phase::Online);
    // Still so once every connection that serves nothing has been closed.
    let until = Instant::now() + secs(25);
    let mut seen = status;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        let Some(status) = node.next(seen.revision, left) else {
            break;
        };
        assert_eq!(status.node.relays, 1, "{status:?}");
        assert_eq!(status.node.phase, Phase::Online, "{status:?}");
        seen = status;
    }
    assert_eq!(seen.node.connections, 1, "{seen:?}");
}

/// The bootstrap query is what finds the others.
#[test]
fn relays_are_found_beyond_the_bootstrap_peers() {
    let net = TestNet::start(4);
    let first = net.bootstrap()[..2].to_vec();
    let node = node(first);
    let id = node.status().node.peer_id;
    wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2 && net.relays_of(id).len() == 2
    });
    let relays = net.relays_of(id);
    assert!(!relays.contains(&0), "{relays:?}");
}

/// The library would go on to ask everyone once for each bucket of its table.
#[test]
fn the_walk_ends_once_there_are_relays() {
    let net = TestNet::start(12);
    let node = node(net.bootstrap());
    wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2
    });
    // Those that began, those that ended, and what these asked.
    let (mut begun, mut ended, mut sent) = (0, 0, 0);
    let mut look = || {
        for step in node.take_steps() {
            match step.requests {
                _ if step.kind != StepKind::Walk => {}
                None => begun += 1,
                Some(requests) => {
                    ended += 1;
                    sent += requests.sent;
                }
            }
        }
        assert!(sent <= 24, "{sent} requests in {ended} walks");
        thread::sleep(Duration::from_millis(50));
        begun > 0 && begun == ended
    };
    let deadline = Instant::now() + secs(20);
    while !look() {
        assert!(Instant::now() < deadline, "a walk that began and ended");
    }
    // No other comes that asks more.
    let until = Instant::now() + secs(5);
    while Instant::now() < until {
        look();
    }
}

#[test]
fn connections_that_serve_nothing_are_closed() {
    let net = TestNet::start(6);
    let node = node(net.bootstrap());
    wait_until(&node, secs(20), "a connection to every server", |status| {
        status.node.connections >= 6
    });
    let status = wait_until(&node, secs(60), "only the relays left", |status| {
        status.node.connections == 2
    });
    assert_eq!(status.node.relays, 2);
}

/// Against servers that keep every connection in use: the library alone would close none.
#[test]
fn unneeded_connections_are_closed() {
    let net = TestNet::start_clinging(12);
    let node = node(net.bootstrap());
    wait_until(&node, secs(20), "a connection to every server", |status| {
        status.node.connections >= 12
    });
    assert_eq!(node.lookup_raw(key(1)), []);
    let quiet = |status: &Status| {
        let members = status.networks.iter().map(|network| network.members.len());
        status.node.connections <= 2 + members.sum::<usize>()
    };
    let looked_up = Instant::now();
    wait_until(&node, secs(60), "only what is needed", quiet);
    while looked_up.elapsed() < secs(60) {
        let status = node.status();
        assert!(quiet(&status), "{status:#?}");
        assert_eq!(status.node.relays, 2, "{status:#?}");
        thread::sleep(Duration::from_millis(200));
    }
}

/// The library would keep both until nothing has used the second one for 20 s, and a relay may keep it in
/// use for ever.
#[test]
fn a_second_connection_to_a_relay_is_closed_soon_and_the_reservation_stays() {
    let net = TestNet::start_clinging(2);
    let node = node(net.bootstrap());
    let me = node.status().node.peer_id;
    let before = wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2
    });
    for (index, relay) in net.peer_ids().into_iter().enumerate() {
        assert_eq!(node.connections_to(relay), 1);
        let had = net.connections_of(index, me);
        node.dial_raw(relay, net.bootstrap()[2 * index].clone());
        wait_until(&node, secs(10), "the second one", |_| {
            net.connections_of(index, me) == had + 1
        });
        wait_until(&node, secs(8), "only one", |_| {
            node.connections_to(relay) == 1
        });
    }
    // It was not lost and made again.
    let since = node.all_after(before.revision, secs(3));
    assert!(since.iter().all(|status| status.node.relays == 2));
    assert_eq!(net.relays_of(me), [0, 1]);
}

#[test]
fn bytes_are_counted() {
    let net = TestNet::start(3);
    let node = node(net.bootstrap());
    let bytes = |status: &Status| (status.node.bytes_in, status.node.bytes_out);
    let online = wait_until(&node, secs(20), "online, with bytes both ways", |status| {
        let (bytes_in, bytes_out) = bytes(status);
        status.node.phase == Phase::Online && bytes_in > 0 && bytes_out > 0
    });
    let mut last = online.clone();
    // Long enough for a ping, which comes every 15 s.
    let until = Instant::now() + secs(20);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        let Some(status) = node.next(last.revision, left) else {
            break;
        };
        let (before, after) = (bytes(&last), bytes(&status));
        assert!(
            after.0 >= before.0 && after.1 >= before.1,
            "{before:?}, {after:?}"
        );
        last = status;
    }
    let (first, last) = (bytes(&online), bytes(&last));
    assert!(last.0 > first.0 && last.1 > first.1, "{first:?}, {last:?}");
}

#[test]
fn no_connection_then_online() {
    // Two nodes at once, to save time.
    let alone = node(vec![dead_address()]);
    let mut net = TestNet::start(1);
    net.stop(0);
    let early = node(net.bootstrap());

    let status = wait_until(&alone, secs(15), "no connection", |status| {
        status.node.phase == Phase::NoConnection
    });
    assert_eq!(status.node.connections, 0);
    wait_until(&early, secs(15), "no connection", |status| {
        status.node.phase == Phase::NoConnection
    });
    net.restart(0);
    wait_until(&early, secs(60), "online", |status| {
        status.node.phase == Phase::Online
    });
}

#[test]
fn losing_every_connection_is_shown() {
    let mut net = TestNet::start(1);
    let node = node(net.bootstrap());
    wait_until(&node, secs(20), "a relay", |status| status.node.relays == 1);
    net.stop(0);
    let status = wait_until(&node, secs(60), "no connection", |status| {
        status.node.phase == Phase::NoConnection
    });
    assert_eq!((status.node.connections, status.node.relays), (0, 0));
}

/// As the last status of a node that has ended is to be.
#[track_caller]
fn assert_no_link(status: &Status) {
    let node = &status.node;
    assert_eq!(node.phase, Phase::NoConnection, "{status:#?}");
    assert_eq!((node.connections, node.relays), (0, 0), "{status:#?}");
    for member in status.networks.iter().flat_map(|network| &network.members) {
        assert_eq!((member.link, member.rtt), (Link::None, None), "{member:?}");
        assert_ne!(member.state, MemberState::Verified, "{member:?}");
    }
}

#[test]
fn shutdown_returns_within_five_seconds() {
    let net = TestNet::start(2);
    let node = node(net.bootstrap());
    wait_until(&node, secs(20), "online", |status| {
        status.node.phase == Phase::Online
    });
    assert!(!node.has_ended());
    let begun = Instant::now();
    thread::scope(|scope| {
        // A caller that waits is let go too.
        let waiting = scope.spawn(|| node.next(u64::MAX, secs(60)));
        node.stop();
        assert!(begun.elapsed() < secs(5));
        assert_eq!(waiting.join().unwrap(), None);
    });
    assert_eq!(node.next(0, secs(60)), None);
    assert!(begun.elapsed() < secs(5));
    // The last status stays readable, and claims nothing that is over.
    assert!(node.has_ended());
    assert_no_link(&node.status());
    node.shutdown();
    assert!(begun.elapsed() < secs(5));
}

#[test]
fn a_node_that_panicked_hangs_nobody() {
    let node = node(vec![dead_address()]);
    node.commands.send(Command::Panic).unwrap();
    let begun = Instant::now();
    assert_eq!(node.next(u64::MAX, secs(60)), None);
    assert!(node.has_ended());
    assert_no_link(&node.status());
    node.shutdown();
    assert!(begun.elapsed() < secs(5));
}

#[test]
fn status_is_published_only_on_change() {
    let net = TestNet::start(3);
    let node = node(net.bootstrap());
    wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2
    });
    let log = node.log();
    assert!(log.len() > 1);
    for pair in log.windows(2) {
        let [(last, last_memory, last_way), (next, memory, way)] = pair else {
            unreachable!()
        };
        assert_eq!(next.revision, last.revision + 1);
        let same_revision = Status {
            revision: last.revision,
            ..Status::clone(next)
        };
        // What the next run is to have is news too, and what an invitation says.
        let is_same = same_revision == **last && (memory, way) == (last_memory, last_way);
        assert!(!is_same);
    }
}

#[test]
fn the_revision_counts_changes() {
    let node = Identity::throwaway().peer_id();
    let status = Status::starting(node, PortMapping::Off);
    let shared = Shared::new(status, Memory::default());
    let memory = shared.memory();
    let mut status = Status::clone(&shared.status());
    shared.publish(status.clone(), &memory, None);
    assert_eq!(shared.status().revision, 0);
    status.node.relays = 1;
    shared.publish(status.clone(), &memory, None);
    shared.publish(status.clone(), &memory, None);
    assert_eq!(shared.status().revision, 1);
    status.node.relays = 2;
    shared.publish(status.clone(), &memory, None);
    assert_eq!(
        (shared.status().revision, shared.status().node.relays),
        (2, 2)
    );
    // Whoever waits for a status is to hear of a new memory too.
    let mut other = Memory::default();
    other.ports.tcp = Some(1);
    let other = Arc::new(other);
    shared.publish(status.clone(), &other, None);
    shared.publish(status.clone(), &other, None);
    assert_eq!(shared.status().revision, 3);
    // And of where the node is now.
    let way = Way::new(node, [dead_address()]);
    shared.publish(status.clone(), &other, way.clone());
    shared.publish(status, &other, way);
    assert_eq!(shared.status().revision, 4);
    assert!(shared.memory() == other);
}

#[test]
fn next_times_out() {
    let node = node(vec![dead_address()]);
    let begun = Instant::now();
    assert_eq!(node.next(u64::MAX, Duration::from_millis(200)), None);
    assert!(begun.elapsed() >= Duration::from_millis(200));
}

#[test]
fn start_fails_only_when_nothing_can_be_listened_on() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let taken: Multiaddr = format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();

    let mut nowhere = options(vec![dead_address()]);
    nowhere.listen = vec![taken.clone()];
    let error = start(nowhere).unwrap_err();
    assert!(matches!(error, StartError::Listen(_)), "{error:?}");
    let begins = format!("cannot listen on any address: {taken}: ");
    let reason = error.to_string().strip_prefix(&begins).map(str::len);
    assert!(reason.is_some_and(|len| len > 0), "{error}");

    let mut somewhere = options(vec![dead_address()]);
    somewhere.listen.push(taken);
    start(somewhere).unwrap();
}

/// With it on, a node would speak to the router: no test may start one. What the status says then
/// is tested in `paths`.
#[test]
fn port_mapping_is_off_when_not_asked_for() {
    let node = node(vec![dead_address()]);
    let status = wait_until(&node, secs(15), "no connection", |status| {
        status.node.phase == Phase::NoConnection
    });
    assert_eq!(status.node.port_mapping, PortMapping::Off);
}

/// Looked at, not started: such a node would leave 127.0.0.1.
#[test]
fn default_options() {
    let options = Options::new(Identity::throwaway());
    assert_eq!(options.bootstrap, public_bootstrap());
    assert!(options.port_mapping);
    let TestSwitches {
        allow_loopback,
        ipv4_only,
        relay_first,
        no_lan,
        relays_on_loopback,
        lan_on_loopback,
        proves_after,
        no_quic,
        no_tcp,
        dialler_is_late,
        idle,
        pings_every,
        relay_alone_for,
    } = options.test;
    assert!(!(allow_loopback || ipv4_only || relay_first || no_lan));
    assert!(!(relays_on_loopback || lan_on_loopback || no_quic || no_tcp));
    assert!(!dialler_is_late);
    assert_eq!((proves_after, idle, pings_every), (Duration::ZERO, None, None));
    assert_eq!(relay_alone_for, None);
    let Shares { address, relay } = options.shares;
    assert_eq!((address.being_made, address.open), (8, 16));
    assert_eq!((relay.being_made, relay.open), (24, 48));
    let listen: Vec<_> = options.listen.iter().map(Multiaddr::to_string).collect();
    assert_eq!(
        listen,
        [
            "/ip4/0.0.0.0/udp/0/quic-v1",
            "/ip4/0.0.0.0/tcp/0",
            "/ip6/::/udp/0/quic-v1",
            "/ip6/::/tcp/0"
        ]
    );
}

/// What other crates start their nodes with. That such nodes find each other is in `tests/`.
#[test]
fn options_on_a_test_net_stay_on_this_machine() {
    let net = TestNet::start(1);
    let options = Options::on_test_net(Identity::throwaway(), &net);
    assert_eq!(options.bootstrap, net.bootstrap());
    assert!(!options.port_mapping);
    assert!(options.test.lan_on_loopback());
    assert!(!options.test.allow_loopback);
    for addr in options.bootstrap.iter().chain(&options.listen) {
        assert!(addr.to_string().starts_with("/ip4/127.0.0.1/"), "{addr}");
    }
}

#[test]
fn the_public_bootstrap_peers_are_named() {
    let peers = public_bootstrap();
    assert_eq!(peers.len(), 6);
    let ids: std::collections::HashSet<_> = peers
        .iter()
        .map(|addr| match addr.iter().last() {
            Some(Protocol::P2p(id)) => id,
            _ => panic!("{addr} names no peer"),
        })
        .collect();
    assert_eq!(ids.len(), 6);
}

#[test]
fn a_handle_can_be_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Handle>();
}

fn member_of<'a>(
    status: &'a Status,
    id: NetworkId,
    peer: PeerId,
) -> Option<&'a crate::MemberStatus> {
    let network = status.networks.iter().find(|network| network.id == id)?;
    network.members.iter().find(|member| member.peer_id == peer)
}

/// Waits until the networks have `expected` of the version of `peer`.
#[track_caller]
fn wait_other_version(node: &Handle, peer: PeerId, expected: Option<OtherVersion>) {
    let deadline = Instant::now() + secs(20);
    loop {
        let version = node.other_version(peer);
        if version == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the version of {peer} is {version:?}, not {expected:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_remembered_friend_of_another_version_stays_newer_until_it_returns_with_ours() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let keypair = Keypair::generate_ed25519();
    let peer = keypair.public().to_peer_id();
    let node = node(net.bootstrap());
    let me = node.status().node.peer_id;
    let friend = Friend::new(peer, SystemTime::now(), Vec::new(), None);
    node.join(code.clone(), vec![friend]);
    wait_until(&node, secs(5), "joined", |status| {
        status.networks.iter().any(|network| network.id == id)
    });
    let newer = Stranger::start_as(
        keypair.clone(),
        Vec::new(),
        &InviteCode::generate().keys(),
        Manners {
            member: 4,
            ..Manners::default()
        },
    );
    newer.dial(tcp_addr(&node));
    wait_until(&node, secs(30), "the friend is newer", |status| {
        member_of(status, id, peer)
            .is_some_and(|member| member.other_version == Some(OtherVersion::Newer))
    });
    drop(newer);
    wait_until(
        &node,
        secs(30),
        "still newer without a connection",
        |status| {
            member_of(status, id, peer).is_some_and(|member| {
                member.other_version == Some(OtherVersion::Newer) && member.link == Link::None
            })
        },
    );

    let ours = Stranger::start_as(
        keypair,
        net.bootstrap(),
        &code.keys(),
        Manners {
            member: 3,
            proves: Some(streams::proves(&code, Duration::ZERO)),
            ..Manners::default()
        },
    );
    ours.dial(tcp_addr(&node));
    wait_until(&node, secs(30), "verified with our version", |status| {
        member_of(status, id, peer).is_some_and(|member| {
            member.state == MemberState::Verified && member.other_version.is_none()
        })
    });

    let nonce = [0x5a; 32];
    let hello = hello(
        &code.keys().hello,
        Says::Left,
        &peer.to_bytes(),
        &me.to_bytes(),
        &nonce,
    );
    let request = wire::of_request(Request::Left { hello, nonce });
    let answer = ours.ask(me, Say::Bytes(request)).expect("an answer");
    assert_eq!(wire::to_answer(&answer[..]).unwrap(), Answer::Noted);
    wait_until(&node, secs(20), "the friend that left is gone", |status| {
        member_of(status, id, peer).is_none()
    });
}

#[test]
fn a_stranger_of_another_version_is_in_no_status_and_is_gone_when_it_leaves() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let node = node(net.bootstrap());
    node.join(code.clone(), Vec::new());
    wait_until(&node, secs(5), "joined", |status| {
        status.networks.iter().any(|network| network.id == id)
    });
    let keypair = Keypair::generate_ed25519();
    let peer = keypair.public().to_peer_id();
    let stranger = Stranger::start_as(
        keypair,
        Vec::new(),
        &InviteCode::generate().keys(),
        Manners {
            member: 4,
            ..Manners::default()
        },
    );
    stranger.dial(tcp_addr(&node));
    wait_other_version(&node, peer, Some(OtherVersion::Newer));
    let status = node.status();
    for network in &status.networks {
        assert!(
            network.members.iter().all(|member| member.peer_id != peer),
            "{status:#?}"
        );
    }
    drop(stranger);
    wait_other_version(&node, peer, None);
}

/// What a lookup that has just ended or goes on says of `peer`.
fn machine(code: &InviteCode, peer: PeerId, addrs: Vec<Multiaddr>) -> Found {
    machine_at(code, peer, addrs, 0)
}

/// The same, announced `at` this time.
fn machine_at(code: &InviteCode, peer: PeerId, addrs: Vec<Multiaddr>, at: Minutes) -> Found {
    let key = AnnounceKeys::of(&code.keys()).key;
    let addrs = addrs.into_iter().map(|addr| (addr, at)).collect();
    Found::Machine { key, peer, addrs }
}

/// Of no network. The DHT accepts the form of the first.
const fn key(byte: u8) -> AnnounceKeys {
    let mut key = [byte; 34];
    [key[0], key[1]] = [0x12, 0x20];
    AnnounceKeys {
        key,
        announcement: [byte; 32],
    }
}

/// A node that has announced itself under `keys`.
fn announcer(net: &TestNet, keys: AnnounceKeys) -> (Handle, PeerId) {
    let node = node(net.bootstrap());
    node.announce_raw(keys);
    wait_until(&node, secs(20), "an announce", |_| {
        node.last_announce().is_some()
    });
    let id = node.status().node.peer_id;
    (node, id)
}

/// Looks `keys` up until exactly `expected` are found. Servers note an announce a moment after the
/// announcer is done with it, and a node that just started knows no server.
#[track_caller]
fn finds_exactly(node: &Handle, keys: AnnounceKeys, expected: &[PeerId]) {
    let expected: HashSet<_> = expected.iter().copied().collect();
    let deadline = Instant::now() + secs(20);
    loop {
        let found: HashSet<_> = node.lookup_raw(keys).into_iter().collect();
        if found == expected {
            return;
        }
        // Too few may be too early. One too many is wrong at any time.
        assert!(found.is_subset(&expected), "{found:?}, not {expected:?}");
        assert!(Instant::now() < deadline, "{found:?}, not {expected:?}");
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn lookup_returns_exactly_the_announcers() {
    let net = TestNet::start(3);
    let (_a, a) = announcer(&net, key(1));
    let (_b, b) = announcer(&net, key(1));
    let c = node(net.bootstrap());
    finds_exactly(&c, key(1), &[a, b]);
}

#[test]
fn another_key_returns_nobody() {
    let net = TestNet::start(3);
    let (_a, a) = announcer(&net, key(1));
    let c = node(net.bootstrap());
    // From here on a lookup by `c` finds what there is.
    finds_exactly(&c, key(1), &[a]);
    assert_eq!(c.lookup_raw(key(2)), []);
}

#[test]
fn own_announce_is_not_counted() {
    let net = TestNet::start(3);
    let (a, _) = announcer(&net, key(1));
    let (_b, b) = announcer(&net, key(1));
    finds_exactly(&a, key(1), &[b]);
}

/// What a member is dialled on.
#[test]
fn announcers_come_with_the_addresses_they_announced() {
    let net = TestNet::start(3);
    let (a_node, a) = announcer(&net, key(1));
    let c = node(net.bootstrap());
    finds_exactly(&c, key(1), &[a]);
    let relays: HashSet<_> = {
        let ids = net.peer_ids();
        wait_until(&a_node, secs(20), "two relays", |_| {
            net.relays_of(a).len() == 2
        });
        net.relays_of(a).iter().map(|&index| ids[index]).collect()
    };
    let deadline = Instant::now() + secs(30);
    loop {
        let found = c.lookup_with_addrs(key(1));
        let (_, addrs) = found.last().expect("the announcer");
        assert!(!addrs.is_empty());
        let mut through = HashSet::new();
        for addr in addrs {
            let text = addr.to_string();
            assert!(text.starts_with("/ip4/127.0.0.1/"), "{addr}");
            let (relay, end) = text.split_once("/p2p-circuit").expect("a relayed address");
            assert_eq!(end, "", "it is the announcer's, which is named beside it");
            through.insert(swarm::peer_of(&relay.parse().unwrap()).unwrap());
        }
        // The second one is announced 10 s after it was reserved.
        if through == relays {
            return;
        }
        assert!(through.is_subset(&relays), "{addrs:?}");
        assert!(Instant::now() < deadline, "{addrs:?}");
        thread::sleep(secs(1));
    }
}

#[test]
fn announce_waits_for_an_address() {
    let mut net = TestNet::start_with(&[false, true]);
    net.stop(1);
    let node = node(net.bootstrap());
    node.announce_raw(key(1));
    wait_until(&node, secs(20), "online", |status| {
        status.node.phase == Phase::Online
    });
    // Connected to a server that would take the announce.
    let until = Instant::now() + secs(12);
    while Instant::now() < until {
        assert_eq!(node.last_announce(), None);
        assert_eq!(node.status().node.relays, 0);
        thread::sleep(Duration::from_millis(100));
    }
    net.restart(1);
    // A lookup is what leads the node to the server that is back.
    let status = wait_until(&node, secs(40), "a relay", |status| {
        status.node.relays == 1 || {
            node.lookup_raw(key(2));
            false
        }
    });
    assert_eq!(status.node.relays, 1);
    wait_until(&node, secs(15), "an announce", |_| {
        node.last_announce().is_some()
    });
}

#[test]
fn announces_again_when_its_relays_change() {
    let mut net = TestNet::start(3);
    let (node, id) = announcer(&net, key(1));
    wait_until(&node, secs(20), "two relays", |_| {
        net.relays_of(id).len() == 2
    });
    // The first announce may still have been under way then. The one for the second relay comes
    // 10 s after it.
    let settled = Instant::now() + secs(5);
    wait_until(&node, secs(30), "both relays announced", |_| {
        node.last_announce() > Some(settled)
    });
    let before = node.last_announce();

    let stopped = Instant::now();
    net.stop(net.relays_of(id)[0]);
    wait_until(&node, secs(40), "another announce", |_| {
        node.last_announce() > before
    });
    let waited = node.last_announce().unwrap() - stopped;
    assert!(waited >= secs(10), "{waited:?}");
    // It was not for the loss alone.
    assert_eq!(net.relays_of(id).len(), 2);
}

#[test]
fn a_lookup_without_a_connection_ends() {
    let node = node(vec![dead_address()]);
    // Never begun, for lack of an address.
    node.announce_raw(key(1));
    let begun = Instant::now();
    assert_eq!(node.lookup_raw(key(1)), []);
    assert!(begun.elapsed() < secs(5));
    assert_eq!(node.last_announce(), None);
}

/// The node knows a server then, and tries it.
#[test]
fn a_lookup_ends_when_every_server_is_gone() {
    let mut net = TestNet::start(1);
    let (node, _) = announcer(&net, key(1));
    net.stop(0);
    wait_until(&node, secs(60), "no connection", |status| {
        status.node.connections == 0
    });
    let begun = Instant::now();
    assert_eq!(node.lookup_raw(key(1)), []);
    assert!(begun.elapsed() < secs(30), "{:?}", begun.elapsed());
}

#[test]
fn a_node_that_ended_finds_nobody() {
    let node = node(vec![dead_address()]);
    node.stop();
    let begun = Instant::now();
    node.announce_raw(key(1));
    assert_eq!(node.lookup_raw(key(1)), []);
    assert_eq!(node.last_announce(), None);
    assert!(begun.elapsed() < secs(5));
}

/// Another network could take its place there.
#[test]
fn kademlia_stays_inside_discovery() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // Written so that this file does not contain them.
    let names = [
        concat!("kad", "::"),
        concat!(".", "kad"),
        concat!("BehaviourEvent", "::Kad"),
    ];
    let mut naming = Vec::new();
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && let text = fs::read_to_string(&path).unwrap()
                && names.iter().any(|name| text.contains(name))
            {
                let path = path.strip_prefix(&root).unwrap();
                naming.push(path.to_str().unwrap().replace('\\', "/"));
            }
        }
    }
    naming.sort();
    assert_eq!(
        naming,
        [
            // The search for servers, a part of discovery: it measures distances as the library does.
            "node/dht/search.rs",
            "node/discovery.rs",
            "node/discovery/tests.rs",
            "node/discovery/tests/slow.rs",
            "node/swarm.rs",
            "testnet.rs",
            "testnet/stranger.rs"
        ]
    );
}
