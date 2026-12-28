//! How many connections others may make to this node. Whoever finds its address could else take up
//! its memory and its sockets.
//!
//! Members are not limited, so that no crowd keeps them out. A member that no lookup has named yet
//! is a stranger until it has proven itself. While a connection is being made, nobody knows yet
//! whose it is, so that limit is for all of them.
//!
//! Nor may one machine take every place, under however many names: all that come from one address have a
//! part only, see [`Shares`]. Those that come through a relay all have the relay's address, and a relay
//! can invent as many as it likes. So all that come through the same one have a part of their own.
//!
//! Over QUIC the library takes the first packet of a connection from whatever address it names. One
//! machine can so begin connections from every address there is. They end after 5 s, and until then all
//! of them together leave some places to the others.
//!
//! The library's limits, with one thing set right: it lets those on its list pass, but counts their
//! connections, contrary to what it says. They took the places of others.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::net::{IpAddr, Ipv6Addr};
use std::task::{Context, Poll};

use libp2p::PeerId;
use libp2p::connection_limits::{Behaviour, ConnectionLimits};
use libp2p::core::transport::PortUse;
use libp2p::core::{ConnectedPoint, Endpoint, Multiaddr};
use libp2p::multiaddr::Protocol;
use libp2p::swarm::dummy::ConnectionHandler;
use libp2p::swarm::{ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, ToSwarm};

use crate::addr::{ip_of, is_relayed, relay_in};

/// Connections that others made and that are not members'.
const MOST_INCOMING: u32 = 128;
/// Connections that others are making, members or not.
const MOST_PENDING: u32 = 64;
/// Those of them that come over QUIC and not through a relay.
const MOST_PENDING_QUIC: usize = 48;

/// What all that come from one place may have together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Share {
    /// Connections that they are making, members or not.
    pub being_made: usize,
    /// Connections that they made and that are not members'.
    pub open: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Shares {
    /// From one address.
    pub address: Share,
    /// Through one relay. This node has two in use, so one that is bad leaves something for the other.
    pub relay: Share,
}

impl Default for Shares {
    fn default() -> Self {
        Self {
            address: Share {
                being_made: 8,
                open: 16,
            },
            relay: Share {
                being_made: 24,
                open: 48,
            },
        }
    }
}

#[cfg(any(test, feature = "test-net"))]
impl Share {
    pub(crate) const EVERYTHING: Self = Self {
        being_made: usize::MAX,
        open: usize::MAX,
    };
}

#[cfg(any(test, feature = "test-net"))]
impl Shares {
    /// For whole networks on 127.0.0.1, where everybody has the same address.
    pub(crate) const EVERYTHING: Self = Self {
        address: Share::EVERYTHING,
        relay: Share::EVERYTHING,
    };
}

pub(super) struct Limits {
    inner: Behaviour,
    shares: Shares,
    members: HashSet<PeerId>,
    /// The connections that others are making.
    coming: HashMap<ConnectionId, Coming>,
    /// The open connections that others made.
    incoming: HashMap<ConnectionId, Incoming>,
}

struct Coming {
    source: Option<Source>,
    is_quic: bool,
}

struct Incoming {
    peer: PeerId,
    source: Option<Source>,
}

/// Whose share a connection is part of.
#[derive(PartialEq, Eq)]
enum Source {
    /// An IPv4 address, or an IPv6 network of 64 bits. Every customer has at least one such network, with
    /// all its addresses.
    Address(IpAddr),
    Relay(PeerId),
    /// A relay that connected to this node, by where it comes from. Who it is cannot be told: over QUIC it
    /// can have connections under many names from there. What comes through it comes over the connection
    /// that has the reservation. Should that end, the next one may be on another connection, while what
    /// came over the first is still open. If the two come from different addresses, the relay has a share
    /// under each for that time.
    RelayAt(Multiaddr),
}

impl Source {
    /// That of a connection that comes in at `local` from `remote`.
    fn of(local: &Multiaddr, remote: &Multiaddr) -> Option<Self> {
        if !is_relayed(local) {
            return ip_of(remote).map(Self::at);
        }
        // Named if this node dialled it, and then it has proven that it is that one.
        let relay = relay_in(local).map(Self::Relay);
        let at = local.iter();
        let at = at.take_while(|part| *part != Protocol::P2pCircuit);
        Some(relay.unwrap_or_else(|| Self::RelayAt(at.collect())))
    }

    fn at(ip: IpAddr) -> Self {
        Self::Address(match ip {
            IpAddr::V4(_) => ip,
            IpAddr::V6(ip) => {
                let [a, b, c, d, ..] = ip.segments();
                Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0).into()
            }
        })
    }

    fn share(&self, shares: &Shares) -> Share {
        match self {
            Self::Address(_) => shares.address,
            Self::Relay(_) | Self::RelayAt(_) => shares.relay,
        }
    }
}

/// Whether a connection that comes in at `local` does so over QUIC, and not through a relay.
fn is_quic(local: &Multiaddr) -> bool {
    !is_relayed(local) && local.iter().any(|part| part == Protocol::QuicV1)
}

fn limits(members_connections: u32) -> ConnectionLimits {
    ConnectionLimits::default()
        .with_max_pending_incoming(Some(MOST_PENDING))
        .with_max_established_incoming(Some(MOST_INCOMING + members_connections))
}

/// Whether there may be one more besides `there`. The reason names no address.
fn check(there: usize, most: usize) -> Result<(), ConnectionDenied> {
    if there < most {
        Ok(())
    } else {
        Err(ConnectionDenied::new("too many of one kind"))
    }
}

impl Limits {
    pub(super) fn new(shares: Shares) -> Self {
        Self {
            inner: Behaviour::new(limits(0)),
            shares,
            members: HashSet::new(),
            coming: HashMap::new(),
            incoming: HashMap::new(),
        }
    }

    /// Whoever is not limited from now on. A connection that is open stays so.
    pub(super) fn set_members(&mut self, members: HashSet<PeerId>) {
        if members == self.members {
            return;
        }
        for gone in self.members.difference(&members) {
            self.inner.remove_peer_id(gone);
        }
        for new in members.difference(&self.members) {
            self.inner.bypass_peer_id(new);
        }
        self.members = members;
        self.make_up();
    }

    /// Makes up for the members' connections that the library counts.
    fn make_up(&mut self) {
        let is_member = |open: &&Incoming| self.members.contains(&open.peer);
        let members = self.incoming.values().filter(is_member).count();
        *self.inner.limits_mut() = limits(members as u32);
    }
}

impl NetworkBehaviour for Limits {
    type ConnectionHandler = ConnectionHandler;
    type ToSwarm = Infallible;

    fn handle_pending_inbound_connection(
        &mut self,
        id: ConnectionId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<(), ConnectionDenied> {
        let source = Source::of(local, remote);
        if let Some(from) = &source {
            let from_there = self.coming.values().filter(|other| other.source == source);
            check(from_there.count(), from.share(&self.shares).being_made)?;
        }
        let is_quic = is_quic(local);
        if is_quic {
            let over_quic = self.coming.values().filter(|other| other.is_quic);
            check(over_quic.count(), MOST_PENDING_QUIC)?;
        }
        self.inner
            .handle_pending_inbound_connection(id, local, remote)?;
        self.coming.insert(id, Coming { source, is_quic });
        Ok(())
    }

    fn handle_established_inbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<ConnectionHandler, ConnectionDenied> {
        let source = Source::of(local, remote);
        if let Some(from) = &source
            && !self.members.contains(&peer)
        {
            let from_there = self
                .incoming
                .values()
                .filter(|open| open.source == source && !self.members.contains(&open.peer));
            check(from_there.count(), from.share(&self.shares).open)?;
        }
        self.inner
            .handle_established_inbound_connection(id, peer, local, remote)
    }

    fn handle_pending_outbound_connection(
        &mut self,
        id: ConnectionId,
        peer: Option<PeerId>,
        addrs: &[Multiaddr],
        role: Endpoint,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        self.inner
            .handle_pending_outbound_connection(id, peer, addrs, role)
    }

    fn handle_established_outbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        role: Endpoint,
        port: PortUse,
    ) -> Result<ConnectionHandler, ConnectionDenied> {
        self.inner
            .handle_established_outbound_connection(id, peer, addr, role, port)
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        self.inner.on_swarm_event(event);
        match event {
            FromSwarm::ConnectionEstablished(event) => {
                self.coming.remove(&event.connection_id);
                if let ConnectedPoint::Listener {
                    local_addr,
                    send_back_addr,
                } = event.endpoint
                {
                    let open = Incoming {
                        peer: event.peer_id,
                        source: Source::of(local_addr, send_back_addr),
                    };
                    self.incoming.insert(event.connection_id, open);
                    self.make_up();
                }
            }
            // Refused, here or by another behaviour, or come to nothing.
            FromSwarm::ListenFailure(event) => {
                self.coming.remove(&event.connection_id);
            }
            FromSwarm::ConnectionClosed(event) => {
                self.incoming.remove(&event.connection_id);
                self.make_up();
            }
            _ => {}
        }
    }

    fn on_connection_handler_event(&mut self, _: PeerId, _: ConnectionId, event: Infallible) {
        match event {}
    }

    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Infallible, Infallible>> {
        // The library's has nothing to say.
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use libp2p::swarm::ListenError;
    use libp2p::swarm::behaviour::{ConnectionClosed, ConnectionEstablished, ListenFailure};

    use super::*;

    struct Bench {
        limits: Limits,
        next: usize,
        /// Where those come in that come now, and from where.
        local: Multiaddr,
        remote: Multiaddr,
    }

    impl Bench {
        fn new() -> Self {
            Self {
                limits: Limits::new(Shares::EVERYTHING),
                next: 0,
                local: "/ip4/82.64.1.1/tcp/1".parse().unwrap(),
                remote: "/ip4/82.64.1.2/tcp/1".parse().unwrap(),
            }
        }

        fn with_shares() -> Self {
            Self {
                limits: Limits::new(Shares::default()),
                ..Self::new()
            }
        }

        /// From now on they come from there.
        fn from(&mut self, remote: &str) -> &mut Self {
            let local = match remote.ends_with("/quic-v1") {
                true => "/ip4/82.64.1.1/udp/1/quic-v1",
                false => "/ip4/82.64.1.1/tcp/1",
            };
            self.local = local.parse().unwrap();
            self.remote = remote.parse().unwrap();
            self
        }

        /// From now on they come through this relay, which is at 82.64.1.2.
        fn relayed(&mut self, relay: PeerId) -> &mut Self {
            let local = format!("/ip4/82.64.1.2/tcp/1/p2p/{relay}/p2p-circuit");
            self.relayed_at(&local)
        }

        fn relayed_at(&mut self, local: &str) -> &mut Self {
            self.local = local.parse().unwrap();
            self.remote = Multiaddr::empty().with_p2p(PeerId::random()).unwrap();
            self
        }

        /// Whether one that `peer` makes now comes through.
        fn gets_in(&mut self, peer: PeerId) -> bool {
            self.connect(peer).is_some()
        }

        /// A connection begins to come in.
        fn comes(&mut self) -> Option<ConnectionId> {
            self.next += 1;
            let id = ConnectionId::new_unchecked(self.next);
            let (local, remote) = (&self.local, &self.remote);
            let pending = self
                .limits
                .handle_pending_inbound_connection(id, local, remote);
            if pending.is_err() {
                self.fails(id, None);
            }
            pending.is_ok().then_some(id)
        }

        /// As many as may.
        fn come(&mut self) -> Vec<ConnectionId> {
            std::iter::from_fn(|| self.comes()).collect()
        }

        /// It has come to nothing.
        fn fails(&mut self, id: ConnectionId, peer: Option<PeerId>) {
            self.limits
                .on_swarm_event(FromSwarm::ListenFailure(ListenFailure {
                    local_addr: &self.local,
                    send_back_addr: &self.remote,
                    error: &ListenError::Aborted,
                    connection_id: id,
                    peer_id: peer,
                }));
        }

        /// It turns out to be `peer`'s. Whether these limits let it in: another behaviour may refuse it
        /// all the same.
        fn may_be_from(&mut self, id: ConnectionId, peer: PeerId) -> bool {
            let (local, remote) = (&self.local, &self.remote);
            let limits = &mut self.limits;
            let made = limits.handle_established_inbound_connection(id, peer, local, remote);
            made.is_ok()
        }

        /// The same, and no other behaviour does.
        fn is_from(&mut self, id: ConnectionId, peer: PeerId) -> bool {
            let is_let_in = self.may_be_from(id, peer);
            if is_let_in {
                let endpoint = ConnectedPoint::Listener {
                    local_addr: self.local.clone(),
                    send_back_addr: self.remote.clone(),
                };
                self.limits.on_swarm_event(FromSwarm::ConnectionEstablished(
                    ConnectionEstablished {
                        peer_id: peer,
                        connection_id: id,
                        endpoint: &endpoint,
                        failed_addresses: &[],
                        other_established: 0,
                    },
                ));
            } else {
                self.fails(id, Some(peer));
            }
            is_let_in
        }

        fn connect(&mut self, peer: PeerId) -> Option<ConnectionId> {
            let id = self.comes().expect("not many at once");
            self.is_from(id, peer).then_some(id)
        }

        fn disconnect(&mut self, id: ConnectionId, peer: PeerId) {
            let endpoint = &ConnectedPoint::Listener {
                local_addr: self.local.clone(),
                send_back_addr: self.remote.clone(),
            };
            self.limits
                .on_swarm_event(FromSwarm::ConnectionClosed(ConnectionClosed {
                    peer_id: peer,
                    connection_id: id,
                    endpoint,
                    cause: None,
                    remaining_established: 0,
                }));
        }

        /// How many strangers get in.
        fn fill(&mut self) -> usize {
            let strangers = std::iter::repeat_with(PeerId::random);
            strangers
                .take_while(|&peer| self.connect(peer).is_some())
                .count()
        }
    }

    #[test]
    fn a_member_s_connections_take_nobody_s_place() {
        let mut bench = Bench::new();
        let [member, other] = std::array::from_fn(|_| PeerId::random());
        bench.limits.set_members([member].into());
        for _ in 0..10 {
            assert!(bench.connect(member).is_some());
        }
        assert_eq!(bench.fill(), 128);
        assert!(bench.connect(other).is_none());
        let last = bench.connect(member).expect("a member gets in");
        // Its going makes no room for others.
        bench.disconnect(last, member);
        assert_eq!(bench.fill(), 0);
    }

    #[test]
    fn a_peer_is_limited_by_what_it_is_now() {
        let mut bench = Bench::new();
        let [peer, other] = std::array::from_fn(|_| PeerId::random());
        // Its connections were a stranger's when they were made.
        let first = bench.connect(peer).unwrap();
        assert!(bench.connect(peer).is_some());
        assert_eq!(bench.fill(), 126);
        bench.limits.set_members([peer, other].into());
        assert_eq!(bench.fill(), 2);
        assert!(bench.connect(peer).is_some());
        // No longer listed, and none of its three connections goes for that.
        bench.limits.set_members([other].into());
        assert!(bench.connect(peer).is_none());
        assert_eq!(bench.fill(), 0);
        bench.disconnect(first, peer);
        assert_eq!(bench.fill(), 0);
        assert!(bench.connect(other).is_some());
    }

    #[test]
    fn so_many_can_be_on_their_way() {
        let mut bench = Bench::new();
        let member = PeerId::random();
        bench.limits.set_members([member].into());
        let coming: Vec<_> = std::iter::from_fn(|| bench.comes()).collect();
        assert_eq!(coming.len(), 64);
        // Whether they get in or not, they make room.
        assert!(bench.is_from(coming[0], member));
        assert!(bench.is_from(coming[1], PeerId::random()));
        assert_eq!(std::iter::from_fn(|| bench.comes()).count(), 2);
    }

    #[test]
    fn this_node_connects_to_as_many_as_it_likes() {
        let mut bench = Bench::new();
        for id in 0..1000 {
            let (id, peer) = (ConnectionId::new_unchecked(id), PeerId::random());
            let addrs = [bench.remote.clone()];
            let endpoint = &ConnectedPoint::Dialer {
                address: addrs[0].clone(),
                role_override: Endpoint::Dialer,
                port_use: PortUse::Reuse,
            };
            let limits = &mut bench.limits;
            limits
                .handle_pending_outbound_connection(id, Some(peer), &addrs, Endpoint::Dialer)
                .unwrap();
            limits
                .handle_established_outbound_connection(
                    id,
                    peer,
                    &addrs[0],
                    Endpoint::Dialer,
                    PortUse::Reuse,
                )
                .unwrap();
            limits.on_swarm_event(FromSwarm::ConnectionEstablished(ConnectionEstablished {
                peer_id: peer,
                connection_id: id,
                endpoint,
                failed_addresses: &[],
                other_established: 0,
            }));
        }
        assert_eq!(bench.fill(), 128);
    }

    /// Ways to come from one place, and one from next to it.
    const PLACES: [(&[&str], &str); 2] = [
        (
            &[
                "/ip4/93.184.1.1/tcp/1000",
                "/ip4/93.184.1.1/tcp/1001",
                "/ip4/93.184.1.1/udp/1000/quic-v1",
                "/ip6/::ffff:93.184.1.1/tcp/1000",
            ],
            "/ip4/93.184.1.2/tcp/1000",
        ),
        (
            &[
                "/ip6/2a01:e0a:1:2::1/tcp/1000",
                "/ip6/2a01:e0a:1:2::2/tcp/1000",
                "/ip6/2a01:e0a:1:2:ffff:ffff:ffff:ffff/udp/1/quic-v1",
            ],
            "/ip6/2a01:e0a:1:3::1/tcp/1000",
        ),
    ];

    #[test]
    fn from_one_address_8_connections_being_made_and_16_open_ones() {
        for (place, elsewhere) in PLACES {
            // Somebody who goes on as long as anything is taken, by all ways in turn.
            let mut bench = Bench::with_shares();
            let mut ways = place.iter().cycle();
            let mut every_way = |bench: &mut Bench, take: &mut dyn FnMut(&mut Bench) -> bool| {
                let (mut taken, mut refused) = (0, 0);
                while refused < place.len() {
                    match take(bench.from(ways.next().unwrap())) {
                        true => (taken, refused) = (taken + 1, 0),
                        false => refused += 1,
                    }
                }
                taken
            };
            let mut coming = Vec::new();
            let made = every_way(&mut bench, &mut |bench| {
                let id = bench.comes();
                coming.extend(id);
                id.is_some()
            });
            assert_eq!(made, 8);
            // Whoever is next door has a share too.
            let from_there = bench.from(elsewhere).come();
            assert_eq!(from_there.len(), 8);
            for id in from_there {
                bench.fails(id, None);
            }

            bench.from(place[0]);
            for id in coming {
                assert!(bench.is_from(id, PeerId::random()));
            }
            let more = every_way(&mut bench, &mut |bench| {
                bench.connect(PeerId::random()).is_some()
            });
            assert_eq!(more, 8);

            // A friend behind the same router is let in, as often as it likes.
            let friend = PeerId::random();
            assert!(bench.from(place[0]).connect(friend).is_none());
            bench.limits.set_members([friend].into());
            for way in place.iter().cycle().take(20) {
                assert!(bench.from(way).connect(friend).is_some());
            }
            assert_eq!(bench.from(place[0]).fill(), 0);
            assert_eq!(bench.from(elsewhere).fill(), 16);
        }
    }

    /// What a friend has is nobody's share. Who is a friend is known by now, and not when it came.
    #[test]
    fn a_member_s_connections_are_no_part_of_a_share() {
        let mut bench = Bench::with_shares();
        let [friend, other] = std::array::from_fn(|_| PeerId::random());
        bench.limits.set_members([friend].into());
        for _ in 0..20 {
            assert!(bench.connect(friend).is_some());
        }
        assert!(bench.connect(other).is_some());
        assert_eq!(bench.fill(), 15);
        bench.limits.set_members([friend, other].into());
        assert_eq!(bench.fill(), 1);
        // It has left. What it has open stays, and makes the share more than full.
        bench.limits.set_members([other].into());
        assert!(bench.connect(friend).is_none());
        assert_eq!(bench.fill(), 0);
        assert!(bench.connect(other).is_some());
    }

    /// A relay can bring as many as it likes, for nobody else sees who they are.
    #[test]
    fn a_relay_that_brings_200_leaves_room_for_the_other_one() {
        let mut bench = Bench::with_shares();
        let [bad, good, friend] = std::array::from_fn(|_| PeerId::random());
        let mut coming = Vec::new();
        for _ in 0..200 {
            coming.extend(bench.relayed(bad).comes());
        }
        assert_eq!(coming.len(), 24);
        // Through the other one, and directly, also from where the bad one is.
        assert!(bench.relayed(good).gets_in(friend));
        assert!(bench.from("/ip4/82.64.1.3/tcp/1").gets_in(friend));
        assert!(bench.from("/ip4/82.64.1.2/tcp/1").gets_in(friend));

        bench.relayed(bad);
        for id in coming {
            assert!(bench.is_from(id, PeerId::random()));
        }
        let more = (0..200).filter(|_| bench.gets_in(PeerId::random())).count();
        assert_eq!(more, 24);
        // Not known yet to be a friend.
        assert!(!bench.gets_in(friend));
        assert!(bench.relayed(good).gets_in(friend));
        assert!(bench.from("/ip4/82.64.1.3/tcp/1").gets_in(friend));
        bench.limits.set_members([friend].into());
        for _ in 0..20 {
            assert!(bench.relayed(bad).gets_in(friend));
        }
        assert!(!bench.gets_in(PeerId::random()));

        // Two that are bad do not have all either.
        assert_eq!(bench.relayed(good).fill(), 48);
        assert_eq!(bench.from("/ip4/82.64.1.3/tcp/1").fill(), 16);
    }

    #[test]
    fn a_relay_s_share_is_given_back() {
        let mut bench = Bench::with_shares();
        bench.relayed(PeerId::random());
        for _ in 0..3 {
            let coming = bench.come();
            assert_eq!(coming.len(), 24);
            for id in coming {
                bench.fails(id, None);
            }
        }
        let strangers: Vec<_> = (0..48)
            .map(|_| {
                let peer = PeerId::random();
                (bench.connect(peer).unwrap(), peer)
            })
            .collect();
        assert_eq!(bench.fill(), 0);
        for (id, peer) in strangers {
            bench.disconnect(id, peer);
        }
        assert_eq!(bench.fill(), 48);
    }

    /// If the relay made the connection, the address of whoever comes over it does not name the relay.
    #[test]
    fn a_relay_that_connected_to_this_node_has_the_same_share() {
        let first = "/ip4/82.64.1.2/tcp/1/p2p-circuit";
        let others = [
            // Another relay behind the same router.
            "/ip4/82.64.1.2/tcp/2/p2p-circuit".to_owned(),
            "/ip4/82.64.1.4/tcp/1/p2p-circuit".to_owned(),
            // One that this node dialled there.
            format!("/ip4/82.64.1.2/tcp/1/p2p/{}/p2p-circuit", PeerId::random()),
        ];
        for other in &others {
            let mut bench = Bench::with_shares();
            assert_eq!(bench.relayed_at(first).come().len(), 24);
            assert_eq!(bench.relayed_at(other).come().len(), 24);
            assert_eq!(bench.relayed_at(first).come(), []);

            let mut bench = Bench::with_shares();
            assert_eq!(bench.relayed_at(first).fill(), 48);
            let friend = PeerId::random();
            assert!(!bench.gets_in(friend));
            assert!(bench.relayed_at(other).gets_in(friend));
            assert_eq!(bench.fill(), 47);
            bench.limits.set_members([friend].into());
            assert!(bench.relayed_at(first).gets_in(friend));
            assert_eq!(bench.fill(), 0);
        }
    }

    /// An address can hold more names than one, and only the last has been proven when it was dialled. A
    /// relay can say that it is to be reached at one with the other relay's name in it.
    #[test]
    fn a_relay_cannot_use_the_share_of_another_whose_name_is_in_its_address() {
        let [bad, good] = std::array::from_fn(|_| PeerId::random());
        let through = format!("/ip4/82.64.1.2/tcp/1/p2p/{good}/p2p/{bad}/p2p-circuit");
        let mut bench = Bench::with_shares();
        assert_eq!(bench.relayed_at(&through).come().len(), 24);
        assert_eq!(bench.relayed(bad).come(), []);
        assert_eq!(bench.relayed(good).come().len(), 24);

        let mut bench = Bench::with_shares();
        assert_eq!(bench.relayed_at(&through).fill(), 48);
        assert_eq!(bench.relayed(bad).fill(), 0);
        assert_eq!(bench.relayed(good).fill(), 48);
    }

    /// Over QUIC many connections can come from one port, each under another name. Whichever of them
    /// ends, what came through the relay stays the relay's.
    #[test]
    fn a_relay_that_connected_cannot_move_its_share_to_another_name() {
        let from = "/ip4/82.64.1.2/udp/1/quic-v1";
        let through = format!("{from}/p2p-circuit");
        let names = |bench: &mut Bench| -> Vec<_> {
            let names = std::iter::repeat_with(PeerId::random).take(16);
            names
                .map(|name| (bench.from(from).connect(name).unwrap(), name))
                .collect()
        };
        let mut bench = Bench::with_shares();
        let mut coming = Vec::new();
        for (id, name) in names(&mut bench) {
            coming.extend(bench.relayed_at(&through).come());
            bench.disconnect(id, name);
        }
        coming.extend(bench.relayed_at(&through).come());
        assert_eq!(coming.len(), 24);

        let mut bench = Bench::with_shares();
        let mut open = 0;
        for (id, name) in names(&mut bench) {
            open += bench.relayed_at(&through).fill();
            bench.disconnect(id, name);
        }
        open += bench.relayed_at(&through).fill();
        assert_eq!(open, 48);
        // Which leaves the other relay its share.
        assert_eq!(bench.relayed(PeerId::random()).fill(), 48);
    }

    /// Over QUIC the first packet is taken from whatever address it names, so one machine can come from
    /// all addresses there are.
    #[test]
    fn those_being_made_over_quic_leave_room_for_tcp_and_for_relays() {
        let mut bench = Bench::with_shares();
        let mut coming = Vec::new();
        for n in 0..100 {
            coming.extend(
                bench
                    .from(&format!("/ip4/93.184.1.{n}/udp/1/quic-v1"))
                    .comes(),
            );
            coming.extend(
                bench
                    .from(&format!("/ip6/2a01:e0a:1:{n}::1/udp/1/quic-v1"))
                    .comes(),
            );
        }
        assert_eq!(coming.len(), 48);
        let friend = PeerId::random();
        assert!(bench.from("/ip4/82.64.1.3/tcp/1").gets_in(friend));
        assert!(bench.relayed(PeerId::random()).gets_in(friend));
        // A relay that this node has a QUIC connection to.
        let relay = PeerId::random();
        let relayed = format!("/ip4/82.64.1.5/udp/1/quic-v1/p2p/{relay}/p2p-circuit");
        assert_eq!(bench.relayed_at(&relayed).come().len(), 16);
        // One less, one more.
        bench.from("/ip4/93.184.1.200/udp/1/quic-v1");
        assert_eq!(bench.come(), []);
        let mut bench = Bench::with_shares();
        for n in 0..48 {
            let id = bench
                .from(&format!("/ip4/93.184.1.{n}/udp/1/quic-v1"))
                .comes();
            bench.fails(id.unwrap(), None);
        }
        for n in 0..48 {
            // Those that are open do not count.
            let from = format!("/ip4/93.184.1.{n}/udp/1/quic-v1");
            assert!(bench.from(&from).gets_in(PeerId::random()));
        }
        assert_eq!(
            bench.from("/ip4/93.184.1.200/udp/1/quic-v1").come().len(),
            8
        );
    }

    #[test]
    fn many_addresses_together_have_no_more_than_there_is() {
        let mut bench = Bench::with_shares();
        let from = |nth: usize| format!("/ip4/93.184.1.{nth}/tcp/1");
        let coming = (0..20).map(|nth| bench.from(&from(nth)).come().len());
        assert_eq!(coming.sum::<usize>(), 64);
        let mut bench = Bench::with_shares();
        let open = (0..20).map(|nth| bench.from(&from(nth)).fill());
        assert_eq!(open.sum::<usize>(), 128);
    }

    #[test]
    fn a_refused_connection_gives_its_share_back() {
        let mut bench = Bench::with_shares();
        let mut coming = bench.come();
        assert_eq!(coming.len(), 8);
        // One too many was refused at once, and took nothing from those that are there.
        assert_eq!(bench.come(), []);
        // As if somebody began and did not go on, for hours.
        for _ in 0..100 {
            bench.fails(coming.remove(0), None);
            let more = bench.come();
            assert_eq!(more.len(), 1);
            coming.extend(more);
        }
        for id in coming {
            bench.fails(id, None);
        }

        assert_eq!(bench.fill(), 16);
        // Refused when it was known whose they are.
        for _ in 0..100 {
            assert!(bench.connect(PeerId::random()).is_none());
        }
        assert_eq!(bench.come().len(), 8);

        // Taken here, and refused by another behaviour.
        let mut bench = Bench::with_shares();
        for _ in 0..100 {
            let (id, peer) = (bench.comes().unwrap(), PeerId::random());
            assert!(bench.may_be_from(id, peer));
            bench.fails(id, Some(peer));
        }
        assert_eq!(bench.fill(), 16);
        assert!(bench.limits.coming.is_empty());
    }

    #[test]
    fn a_closed_connection_gives_its_share_back() {
        let mut bench = Bench::with_shares();
        let strangers: Vec<_> = std::iter::repeat_with(|| {
            let peer = PeerId::random();
            bench.connect(peer).map(|id| (id, peer))
        })
        .map_while(|open| open)
        .collect();
        assert_eq!(strangers.len(), 16);
        for (id, peer) in &strangers[..3] {
            bench.disconnect(*id, *peer);
        }
        assert_eq!(bench.fill(), 3);
    }
}
