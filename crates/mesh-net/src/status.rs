//! What the node tells its caller: a complete snapshot, sent on every change.
//!
//! Every `Duration` that names a moment counts from the node's start.

use std::cmp::Ordering;
use std::net::IpAddr;
use std::time::Duration;

use libp2p::PeerId;

use crate::NetworkId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Goes up with every snapshot sent.
    pub revision: u64,
    pub node: NodeStatus,
    pub networks: Vec<NetworkStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    /// This node's own.
    pub peer_id: PeerId,
    pub phase: Phase,
    /// Relay reservations held.
    pub relays: u8,
    pub reachable: Reachable,
    pub port_mapping: PortMapping,
    /// Open connections, to anyone.
    pub connections: usize,
    /// What the streams on all connections since the start brought in, protocol messages included.
    /// What encryption and the transport add is not counted. At most about a second old while
    /// something happens.
    pub bytes_in: u64,
    /// The same, sent.
    pub bytes_out: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Nobody was reached yet, and not everybody was tried.
    Starting,
    /// Somebody on the internet is connected. Members alone do not count: they may be on the LAN.
    Online,
    /// Nobody on the internet can be reached. Members may still be connected.
    NoConnection,
}

/// Whether a test from outside reached this node. A port mapping alone never makes it `Yes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reachable {
    Unknown,
    No,
    Yes,
}

/// What came of asking the router to open a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortMapping {
    /// Not asked for.
    Off,
    Trying,
    Mapped,
    /// None so far. A later one still turns this to `Mapped`.
    Unavailable,
}

/// The beginning or the end of something that this node asked of the DHT, with the node's totals at
/// that moment. For checks of what each costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub at: Duration,
    pub kind: StepKind,
    /// At the end: requests sent for it, and how many were answered. `None` at the beginning.
    pub requests: Option<Requests>,
    pub connections: usize,
    /// Connections opened since the start.
    pub opened: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// Meeting servers, right after the start as a rule.
    Walk,
    Announce,
    Lookup,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    pub sent: u32,
    pub answered: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkStatus {
    pub id: NetworkId,
    /// When this node was last announced as a member.
    pub announced: Option<Duration>,
    /// The last lookup that ended.
    pub looked_up: Option<Lookup>,
    /// Sorted by peer id.
    pub members: Vec<MemberStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lookup {
    pub at: Duration,
    /// Machines found that hold the network's code, this node not counted.
    pub machines: usize,
    /// Entries under the network's key that nobody who holds the code has made for the machine that
    /// they name. Others put them there, or an older version of this program did.
    pub ignored: usize,
}

/// Whether a friend's app speaks an older or a newer version of our protocols than this one does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherVersion {
    Older,
    Newer,
}

/// A peer found under a network's key, whether or not it proved to be a member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberStatus {
    pub peer_id: PeerId,
    pub state: MemberState,
    /// The best link open.
    pub link: Link,
    /// Round-trip time; not a moment.
    pub rtt: Option<Duration>,
    /// Hole punches that failed since the last direct connection.
    pub failed_punches: u32,
    /// The hole punch failed the last time the two met. Until there is a direct connection, or a dial
    /// reaches nobody: from then on nothing is known of it.
    pub no_direct_link: bool,
    /// The friend's app speaks another version of our protocols, as its introduction said. `None` if
    /// it fits or nothing of its version is known.
    pub other_version: Option<OtherVersion>,
    /// When `state` became what it is.
    pub since: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberState {
    /// Found, with no outcome yet.
    Connecting,
    /// It proved that it holds the secret, and is connected.
    Verified,
    Rejected(Rejection),
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// Its answer does not verify.
    WrongProof,
    /// It says that it has not joined this network.
    NotMember,
}

/// How a member is connected. A better link is greater.
///
/// `None < Relayed < Direct`, and among direct links any LAN one beats any other. Between two
/// direct links alike in that, QUIC beats TCP, then IPv6 beats IPv4. Both ends of a pair see the
/// same transport and family, so they agree on which of two such links to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    None,
    Relayed,
    Direct {
        transport: Transport,
        family: Family,
        /// Whether the other end is on this machine's own LAN.
        lan: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    Quic,
    Tcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    V4,
    V6,
}

impl From<IpAddr> for Family {
    fn from(ip: IpAddr) -> Self {
        if ip.is_ipv4() { Self::V4 } else { Self::V6 }
    }
}

impl Status {
    /// The snapshot of a node that has just started. `port_mapping` is `Off` or `Trying`, as the
    /// node was told.
    pub(crate) fn starting(peer_id: PeerId, port_mapping: PortMapping) -> Self {
        Self {
            revision: 0,
            node: NodeStatus {
                peer_id,
                phase: Phase::Starting,
                relays: 0,
                reachable: Reachable::Unknown,
                port_mapping,
                connections: 0,
                bytes_in: 0,
                bytes_out: 0,
            },
            networks: Vec::new(),
        }
    }

    /// What is left of this one when the node ends, at the moment `now`: no connection. A member
    /// is shown as one that was just lost.
    pub(crate) fn end(&mut self, now: Duration) {
        self.node.phase = Phase::NoConnection;
        self.node.relays = 0;
        self.node.connections = 0;
        for member in self.networks.iter_mut().flat_map(|n| &mut n.members) {
            member.link = Link::None;
            member.rtt = None;
            if member.state == MemberState::Verified {
                member.state = MemberState::Unreachable;
                member.since = now;
            }
        }
    }
}

impl Link {
    /// Compared left to right. No two links share a rank, which keeps `Ord` in step with `Eq`.
    fn rank(self) -> (u8, bool, bool, bool) {
        match self {
            Self::None => (0, false, false, false),
            Self::Relayed => (1, false, false, false),
            Self::Direct {
                transport,
                family,
                lan,
            } => (2, lan, transport == Transport::Quic, family == Family::V6),
        }
    }
}

impl Ord for Link {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for Link {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_order() {
        let direct = |lan, transport, family| Link::Direct {
            transport,
            family,
            lan,
        };
        // Worst to best, every value there is.
        let links = [
            Link::None,
            Link::Relayed,
            direct(false, Transport::Tcp, Family::V4),
            direct(false, Transport::Tcp, Family::V6),
            direct(false, Transport::Quic, Family::V4),
            direct(false, Transport::Quic, Family::V6),
            direct(true, Transport::Tcp, Family::V4),
            direct(true, Transport::Tcp, Family::V6),
            direct(true, Transport::Quic, Family::V4),
            direct(true, Transport::Quic, Family::V6),
        ];
        for (i, a) in links.iter().enumerate() {
            for (j, b) in links.iter().enumerate() {
                assert_eq!(a.cmp(b), i.cmp(&j), "{a:?} and {b:?}");
                assert_eq!(a == b, i == j, "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn an_ended_node_has_no_link() {
        let (then, now) = (Duration::from_secs(3), Duration::from_secs(9));
        let member = |state, link, since| MemberStatus {
            peer_id: PeerId::from_bytes(&[0, 0]).unwrap(),
            state,
            link,
            rtt: (link != Link::None).then_some(then),
            failed_punches: 2,
            no_direct_link: false,
            other_version: None,
            since,
        };
        let mut status = Status::starting(PeerId::random(), PortMapping::Off);
        status.node.phase = Phase::Online;
        (status.node.relays, status.node.connections) = (2, 7);
        (status.node.bytes_in, status.node.bytes_out) = (10, 11);
        let rejected = MemberState::Rejected(Rejection::NotMember);
        status.networks.push(NetworkStatus {
            id: NetworkId([1; 8]),
            announced: Some(then),
            looked_up: None,
            members: vec![
                member(MemberState::Verified, Link::Relayed, then),
                member(MemberState::Connecting, Link::Relayed, then),
                member(rejected, Link::Relayed, then),
                member(MemberState::Unreachable, Link::None, then),
            ],
        });
        let mut expected = status.clone();
        expected.node.phase = Phase::NoConnection;
        (expected.node.relays, expected.node.connections) = (0, 0);
        expected.networks[0].members = vec![
            member(MemberState::Unreachable, Link::None, now),
            member(MemberState::Connecting, Link::None, then),
            member(rejected, Link::None, then),
            member(MemberState::Unreachable, Link::None, then),
        ];
        status.end(now);
        assert_eq!(status, expected);
    }

    #[test]
    fn a_node_just_started_knows_nothing() {
        let peer_id = PeerId::random();
        assert_eq!(
            Status::starting(peer_id, PortMapping::Trying),
            Status {
                revision: 0,
                node: NodeStatus {
                    peer_id,
                    phase: Phase::Starting,
                    relays: 0,
                    reachable: Reachable::Unknown,
                    port_mapping: PortMapping::Trying,
                    connections: 0,
                    bytes_in: 0,
                    bytes_out: 0,
                },
                networks: Vec::new(),
            }
        );
    }
}
