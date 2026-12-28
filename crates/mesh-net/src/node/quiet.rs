//! Closes the connections that serve nothing.
//!
//! The library closes a connection once nothing has used it for a while, but the other end can keep
//! it in use for ever. The node knows what it needs, and closes the rest itself.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId};

use crate::addr::relay_in;

const TICK: Duration = Duration::from_secs(1);
/// How long a connection stays that is one too many. That is enough for a server that has made it to say
/// at once what it is for, as one does that tests whether this node can be reached.
const EXTRA_LASTS: Duration = Duration::from_secs(2);

/// Whether a connection to `peer` serves something. `members` are peers in any state but
/// `Rejected`; `relays` those that a reservation or a relayed connection goes through; `in_flight`
/// those that something under way may still need.
///
/// This says what may stay, [`Networks::kept`](super::networks::Networks::kept) what is held open.
/// Between the two is a peer that has yet to prove itself, which `Networks` disconnects in time.
pub(crate) fn needed(
    peer: &PeerId,
    members: &HashSet<PeerId>,
    relays: &HashSet<PeerId>,
    in_flight: &HashSet<PeerId>,
) -> bool {
    [members, relays, in_flight]
        .iter()
        .any(|peers| peers.contains(peer))
}

/// The open connections, each with how long it has served nothing.
pub(super) struct Quiet {
    /// How long a connection may serve nothing.
    idle: Duration,
    connections: HashMap<ConnectionId, Open>,
    /// The relays that each dial under way may go through.
    dials: HashMap<ConnectionId, HashSet<PeerId>>,
    next_tick: Instant,
    /// Something happened since the last tick.
    changed: bool,
}

struct Open {
    peer: PeerId,
    /// The relay it goes through.
    ///
    /// `None` too if it came in over a connection that the relay itself had dialled. That does no harm
    /// while the relay is one of this node's own, which is needed for that. Nobody else can bring this
    /// node such a connection, except in the moments after a reservation ended.
    relay: Option<PeerId>,
    unneeded_since: Option<Instant>,
}

impl Quiet {
    pub(super) fn new(idle: Duration, now: Instant) -> Self {
        Self {
            idle,
            connections: HashMap::new(),
            dials: HashMap::new(),
            next_tick: now,
            changed: false,
        }
    }

    /// `route` is the address that was dialled or, if the other end dialled, the one it reached. It
    /// names the relay, if there is one.
    pub(super) fn connected(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        route: &Multiaddr,
        now: Instant,
    ) {
        self.dials.remove(&id);
        let open = Open {
            peer,
            relay: relay_in(route),
            unneeded_since: Some(now),
        };
        self.connections.insert(id, open);
    }

    pub(super) fn disconnected(&mut self, id: ConnectionId) {
        self.connections.remove(&id);
    }

    /// A dial on `addrs` is under way.
    pub(super) fn dialled(&mut self, id: ConnectionId, addrs: &[Multiaddr]) {
        self.dials
            .insert(id, addrs.iter().filter_map(relay_in).collect());
    }

    pub(super) fn dial_failed(&mut self, id: ConnectionId) {
        self.dials.remove(&id);
    }

    /// The connection serves something that is over within the time that it may serve nothing.
    pub(super) fn used(&mut self, id: ConnectionId, now: Instant) {
        if let Some(open) = self.connections.get_mut(&id) {
            open.unneeded_since = Some(now);
        }
    }

    /// The open connections, and to whom.
    pub(super) fn open(&self) -> impl Iterator<Item = (ConnectionId, PeerId)> {
        self.connections.iter().map(|(id, open)| (*id, open.peer))
    }

    /// Whoever is connected.
    pub(super) fn peers(&self) -> HashSet<PeerId> {
        self.connections.values().map(|open| open.peer).collect()
    }

    /// The relays that open connections and dials under way go through.
    pub(super) fn relays(&self) -> HashSet<PeerId> {
        let open = self.connections.values().filter_map(|open| open.relay);
        open.chain(self.dials.values().flatten().copied()).collect()
    }

    /// Whether [`Self::tick`] is to be called now. Asked after every event.
    pub(super) fn is_due(&mut self, now: Instant) -> bool {
        self.changed = true;
        self.next_tick <= now
    }

    /// The connections to close: those that have served nothing for as long as an idle one lasts, and
    /// sooner those that are `extra`: their peer is needed, but not they.
    pub(super) fn tick(
        &mut self,
        now: Instant,
        needed: impl Fn(&PeerId) -> bool,
        extra: &HashSet<ConnectionId>,
    ) -> Vec<ConnectionId> {
        self.next_tick = now + TICK;
        self.changed = false;
        let mut close = Vec::new();
        for (&id, open) in &mut self.connections {
            let lasts = if extra.contains(&id) {
                EXTRA_LASTS.min(self.idle)
            } else if needed(&open.peer) {
                open.unneeded_since = None;
                continue;
            } else {
                self.idle
            };
            if *open.unneeded_since.get_or_insert(now) + lasts <= now {
                close.push(id);
            }
        }
        close
    }

    /// When to call [`Self::tick`] if nothing happens before.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let mut open = self.connections.values();
        let waiting = self.changed && !self.connections.is_empty();
        (waiting || open.any(|open| open.unneeded_since.is_some())).then_some(self.next_tick)
    }
}

#[cfg(test)]
mod tests {
    use libp2p::multiaddr::Protocol;

    use super::*;
    use crate::node::swarm::IDLE;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn id(number: usize) -> ConnectionId {
        ConnectionId::new_unchecked(number)
    }

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    fn connect(quiet: &mut Quiet, number: usize, peer: PeerId, now: Instant) {
        quiet.connected(id(number), peer, &addr("/ip4/127.0.0.1/tcp/2"), now);
    }

    /// With no connection too many.
    fn tick(
        quiet: &mut Quiet,
        now: Instant,
        needed: impl Fn(&PeerId) -> bool,
    ) -> Vec<ConnectionId> {
        quiet.tick(now, needed, &HashSet::new())
    }

    #[test]
    fn each_class_is_needed_and_nobody_else() {
        let [member, relay, asked, stranger] = std::array::from_fn(|_| PeerId::random());
        let (members, relays, in_flight) = ([member].into(), [relay].into(), [asked].into());
        let needed = |peer| needed(peer, &members, &relays, &in_flight);
        assert!(needed(&member));
        assert!(needed(&relay));
        assert!(needed(&asked));
        assert!(!needed(&stranger));
    }

    #[test]
    fn what_serves_nothing_is_closed_after_20_s() {
        let start = Instant::now();
        let mut quiet = Quiet::new(IDLE, start);
        let [kept, other] = [PeerId::random(), PeerId::random()];
        connect(&mut quiet, 1, kept, start);
        connect(&mut quiet, 2, other, start);
        connect(&mut quiet, 3, other, start + secs(5));
        let needed = |peer: &PeerId| *peer == kept;
        assert_eq!(tick(&mut quiet, start + secs(19), needed), []);
        assert_eq!(tick(&mut quiet, start + secs(20), needed), [id(2)]);
        quiet.disconnected(id(2));
        assert_eq!(tick(&mut quiet, start + secs(25), needed), [id(3)]);
        quiet.disconnected(id(3));
        assert_eq!(tick(&mut quiet, start + secs(500), needed), []);
        assert_eq!(quiet.peers(), [kept].into());
    }

    #[test]
    fn the_20_s_begin_when_it_is_last_needed() {
        let start = Instant::now();
        let mut quiet = Quiet::new(IDLE, start);
        connect(&mut quiet, 1, PeerId::random(), start);
        assert_eq!(tick(&mut quiet, start + secs(15), |_| true), []);
        assert_eq!(tick(&mut quiet, start + secs(30), |_| false), []);
        assert_eq!(tick(&mut quiet, start + secs(49), |_| false), []);
        assert_eq!(tick(&mut quiet, start + secs(50), |_| false), [id(1)]);
    }

    #[test]
    fn one_that_is_too_many_goes_soon_though_its_peer_is_needed() {
        let start = Instant::now();
        let mut quiet = Quiet::new(IDLE, start);
        let relay = PeerId::random();
        connect(&mut quiet, 1, relay, start);
        connect(&mut quiet, 2, relay, start);
        let needed = |_: &PeerId| true;
        assert_eq!(tick(&mut quiet, start, needed), []);
        let extra = HashSet::from([id(2)]);
        // From when it is.
        let now = start + secs(100);
        assert_eq!(quiet.tick(now, needed, &extra), []);
        assert!(quiet.deadline().is_some());
        assert_eq!(quiet.tick(now + secs(1), needed, &extra), []);
        assert_eq!(quiet.tick(now + secs(2), needed, &extra), [id(2)]);
    }

    #[test]
    fn a_connection_in_use_has_another_20_s() {
        let start = Instant::now();
        let mut quiet = Quiet::new(IDLE, start);
        connect(&mut quiet, 1, PeerId::random(), start);
        quiet.used(id(1), start + secs(15));
        quiet.used(id(2), start + secs(15)); // gone already
        assert_eq!(tick(&mut quiet, start + secs(34), |_| false), []);
        assert_eq!(tick(&mut quiet, start + secs(35), |_| false), [id(1)]);
    }

    /// Closing the relay's connection would cut the one inside it.
    #[test]
    fn a_relay_is_known_from_what_goes_through_it() {
        let now = Instant::now();
        let mut quiet = Quiet::new(IDLE, now);
        let [relay, other_relay, peer] = std::array::from_fn(|_| PeerId::random());
        let through = |relay| addr(&format!("/ip4/127.0.0.1/tcp/1/p2p/{relay}/p2p-circuit"));
        let plain = addr("/ip4/127.0.0.1/tcp/2");

        // One that this node dialled, and one that came in.
        quiet.dialled(id(1), &[through(relay), plain.clone()]);
        assert_eq!(quiet.relays(), [relay].into());
        let route = through(relay).with(Protocol::P2p(peer));
        quiet.connected(id(1), peer, &route, now);
        assert_eq!(quiet.relays(), [relay].into());
        quiet.connected(id(2), peer, &through(other_relay), now);
        assert_eq!(quiet.relays(), [relay, other_relay].into());
        quiet.disconnected(id(1));
        quiet.disconnected(id(2));
        assert_eq!(quiet.relays(), HashSet::new());

        quiet.dialled(id(3), &[through(relay)]);
        quiet.dial_failed(id(3));
        assert_eq!(quiet.relays(), HashSet::new());
        // A peer named at the end is no relay.
        connect(&mut quiet, 4, peer, now);
        quiet.dialled(id(5), &[plain.with(Protocol::P2p(peer))]);
        assert_eq!(quiet.relays(), HashSet::new());
    }

    #[test]
    fn it_wakes_the_node_only_while_there_is_something_to_wait_for() {
        let start = Instant::now();
        let mut quiet = Quiet::new(IDLE, start);
        assert!(quiet.is_due(start));
        tick(&mut quiet, start, |_| true);
        assert_eq!(quiet.deadline(), None);
        connect(&mut quiet, 1, PeerId::random(), start);
        assert_eq!(quiet.deadline(), Some(start + secs(1)));
        tick(&mut quiet, start + secs(1), |_| true);
        assert_eq!(quiet.deadline(), None);
        // An event too soon after the last tick is looked at later.
        assert!(!quiet.is_due(start + secs(1)));
        assert_eq!(quiet.deadline(), Some(start + secs(2)));
        assert!(quiet.is_due(start + secs(2)));
        tick(&mut quiet, start + secs(2), |_| false);
        assert_eq!(quiet.deadline(), Some(start + secs(3)));
    }
}
