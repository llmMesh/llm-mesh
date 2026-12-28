//! Which strangers relay for this node: two reservations, each replaced when it is lost.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use libp2p::core::transport::ListenerId;
use libp2p::multiaddr::Protocol;
use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId};

use super::{TestSwitches, swarm};
use crate::memory::KnownRelay;
use crate::schedule::Retry;
use crate::{Family, Transport};

/// Reservations held.
pub(super) const WANTED: usize = 2;
/// A relay that has not answered by then is given up.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);
/// Within this time after a change of network it shows which connections have not lasted: each is pinged
/// then, and has 20 s to answer.
const ENDS_WITH_NETWORK: Duration = Duration::from_secs(60);
/// Relays remembered. The public network offers far more than are ever needed.
const MOST_KNOWN: usize = 32;

pub(super) struct Relays {
    /// These refuse as a rule, so they come last, and not before `bootstrap_from`.
    bootstrap: HashSet<PeerId>,
    bootstrap_from: Option<Instant>,
    /// In the order they were met.
    known: Vec<Known>,
    /// Friends may know this node by it: it is from the last run, or was lost with this machine's network.
    comes_first: Option<PeerId>,
    changed_at: Option<Instant>,
    to_remember: Option<KnownRelay>,
}

struct Known {
    peer: PeerId,
    /// Without the peer id.
    addr: Multiaddr,
    /// This node has reached it, and `addr` is by that. Else it is from an earlier run.
    has_reached: bool,
    state: State,
    /// Somebody who has proven to be a friend has come through it since it is in use.
    has_brought_a_friend: bool,
    /// Refusals and losses since it last accepted.
    failures: u32,
    retry: Retry,
}

enum State {
    /// Not in use. It may be asked from then on.
    Free(Option<Instant>),
    /// It is to be asked once it is connected.
    Dialled {
        dial: ConnectionId,
        /// When it began.
        is_online: bool,
    },
    /// Since when.
    Asked(ListenerId, Instant),
    /// When it was asked.
    Held(ListenerId, Instant),
}

impl Relays {
    pub(super) fn new(bootstrap: HashSet<PeerId>) -> Self {
        Self {
            bootstrap,
            bootstrap_from: None,
            known: Vec::new(),
            comes_first: None,
            changed_at: None,
            to_remember: None,
        }
    }

    /// The one that this node had in its last run is asked before all others, also if it is a bootstrap
    /// peer: friends may know this node by it. The other one is chosen anew every time, so that one that
    /// has turned bad since is never the only one.
    pub(super) fn remembered(&mut self, relay: KnownRelay) {
        let KnownRelay { peer, addr } = relay;
        self.add(peer, addr, false);
        self.comes_first = Some(peer);
    }

    /// Somebody who has proven to be a friend has come through `peer`.
    pub(super) fn has_brought_a_friend(&mut self, peer: PeerId) {
        if !self.is_in_use(&peer) {
            return;
        }
        if let Some(known) = self.known.iter_mut().find(|known| known.peer == peer) {
            known.has_brought_a_friend = true;
        }
        let stays = self.to_remember.as_ref();
        if !stays.is_some_and(|relay| self.is_in_use(&relay.peer)) {
            self.remember_another();
        }
    }

    /// The one to remember is lost, or there is none. Friends know this node by any through which one has
    /// come. If there is none of these, the lost one stays.
    fn remember_another(&mut self) {
        if let Some(known) = self.known.iter().find(|known| known.has_brought_a_friend) {
            self.to_remember = Some(KnownRelay {
                peer: known.peer,
                addr: known.addr.clone(),
            });
        }
    }

    /// The one to have again in the next run. A relay that has let nobody through is none.
    pub(super) fn to_remember(&self) -> Option<&KnownRelay> {
        self.to_remember.as_ref()
    }

    /// This machine's network changed, or it slept. A reservation from before that ends now is not the
    /// relay's fault.
    pub(super) fn network_changed(&mut self, now: Instant) {
        self.changed_at = Some(now);
    }

    /// Bootstrap peers may be asked from `at` on, or earlier if that was said before.
    pub(super) fn bootstrap_from(&mut self, at: Instant) {
        self.bootstrap_from = Some(self.bootstrap_from.map_or(at, |before| before.min(at)));
    }

    /// `peer`, which this node has reached, offers to relay at `addr`.
    pub(super) fn offered(&mut self, peer: PeerId, addr: Multiaddr) {
        if let Some(known) = self.known.iter_mut().find(|known| known.peer == peer) {
            // The address of one in use is what others are told; it stays.
            if matches!(known.state, State::Free(_)) {
                known.addr = addr;
                known.has_reached = true;
            }
            return;
        }
        self.add(peer, addr, true);
    }

    fn add(&mut self, peer: PeerId, addr: Multiaddr, has_reached: bool) {
        if self.known.len() >= MOST_KNOWN {
            let worst = (0..self.known.len())
                .filter(|&index| {
                    let known = &self.known[index];
                    matches!(known.state, State::Free(_)) && known.failures > 0
                })
                .max_by_key(|&index| self.known[index].failures);
            let Some(worst) = worst else { return };
            self.known.remove(worst);
        }
        self.known.push(Known {
            peer,
            addr,
            has_reached,
            state: State::Free(None),
            has_brought_a_friend: false,
            failures: 0,
            retry: Retry::new(),
        });
    }

    /// The relay to ask now, if one is missing: rather one that never failed, then the one that
    /// friends may know, then one that is connected, then the one known longest.
    pub(super) fn pick(
        &self,
        now: Instant,
        connected: impl Fn(&PeerId) -> bool,
    ) -> Option<(PeerId, Multiaddr)> {
        if self.missing() == 0 {
            return None;
        }
        self.known
            .iter()
            .filter(|known| self.free_from(known).is_some_and(|from| from <= Some(now)))
            .min_by_key(|known| {
                (
                    self.comes_last(&known.peer),
                    known.failures,
                    self.comes_first != Some(known.peer),
                    !connected(&known.peer),
                )
            })
            .map(|known| (known.peer, known.addr.clone()))
    }

    /// `peer` was picked and is being dialled, for it is not connected or was never reached at its address.
    /// Were it asked instead, the library would dial it, and give up at once if anybody else does: a friend
    /// may be behind the same relay, or a lookup need it. And a relay that is connected elsewhere would
    /// accept, and its old address be told to everybody.
    pub(super) fn dialled(&mut self, peer: PeerId, dial: ConnectionId, is_online: bool) {
        if let Some(known) = self.known.iter_mut().find(|known| known.peer == peer) {
            known.state = State::Dialled { dial, is_online };
        }
    }

    /// Whether this node has reached `peer` at the address that [`Self::pick`] gives. One from memory may
    /// have moved.
    pub(super) fn has_reached(&self, peer: &PeerId) -> bool {
        let known = self.known.iter().find(|known| known.peer == *peer);
        known.is_some_and(|known| known.has_reached)
    }

    /// There is a connection to `peer`, by whichever dial. `addr` is where others can reach it by what that
    /// shows, see [`relay_addr`]. If that was waited for, it can be picked again, for this address.
    ///
    /// `None` if it shows nothing: `peer` has connected to this node by itself, say. Then its own dial
    /// decides, unless `peer` was reached before, for then nothing has to be shown.
    pub(super) fn connected(&mut self, peer: &PeerId, addr: Option<Multiaddr>) {
        let Some(known) = self.known.iter_mut().find(|known| known.peer == *peer) else {
            return;
        };
        let is_waited_for = match known.state {
            State::Dialled { .. } => true,
            State::Free(_) => !known.has_reached,
            State::Asked(..) | State::Held(..) => false,
        };
        if is_waited_for && addr.is_none() && known.has_reached {
            known.state = State::Free(None);
        }
        if is_waited_for && let Some(addr) = addr {
            if !known.has_reached {
                // Whatever has failed was at another address.
                known.failures = 0;
                known.retry.reset();
            }
            // More of those who are told where this node is can dial IPv4.
            if !known.has_reached || !is_ipv4(&known.addr) || is_ipv4(&addr) {
                known.addr = addr;
            }
            known.has_reached = true;
            known.state = State::Free(None);
        }
    }

    /// Whether `dial` is one of these, and nothing has made it needless.
    pub(super) fn waits_for(&self, dial: ConnectionId) -> bool {
        let is_it =
            |known: &Known| matches!(known.state, State::Dialled { dial: own, .. } if own == dial);
        self.known.iter().any(is_it)
    }

    /// A dial, not necessarily one of these, failed. That is the relay's fault if this node was online
    /// when it began, and still is.
    pub(super) fn dial_failed(&mut self, failed: ConnectionId, is_online: bool, now: Instant) {
        let of_these = self.known.iter_mut().find_map(|known| match known.state {
            State::Dialled { dial, is_online } if dial == failed => Some((known, is_online)),
            _ => None,
        });
        let Some((known, was_online)) = of_these else {
            return;
        };
        if was_online && is_online {
            let peer = known.peer;
            self.failed(peer, now);
        } else {
            known.state = State::Free(None);
        }
    }

    pub(super) fn asked(&mut self, peer: PeerId, listener: ListenerId, now: Instant) {
        if let Some(known) = self.known.iter_mut().find(|known| known.peer == peer) {
            known.state = State::Asked(listener, now);
        }
    }

    /// `peer` could not even be asked.
    pub(super) fn not_asked(&mut self, peer: PeerId, now: Instant) {
        self.failed(peer, now);
    }

    /// `peer` is lost, or was not to be had.
    fn failed(&mut self, peer: PeerId, now: Instant) {
        if let Some(known) = self.known.iter_mut().find(|known| known.peer == peer) {
            known.failed(now);
        }
        let to_remember = self.to_remember.as_ref();
        if to_remember.is_some_and(|relay| relay.peer == peer) {
            self.remember_another();
        }
    }

    pub(super) fn accepted(&mut self, peer: PeerId) {
        if let Some(known) = self.known.iter_mut().find(|known| known.peer == peer)
            && let State::Asked(listener, at) = known.state
        {
            known.state = State::Held(listener, at);
            known.failures = 0;
            known.retry.reset();
            // It may have moved since it was lost.
            if let Some(relay) = self.to_remember.as_mut().filter(|relay| relay.peer == peer) {
                relay.addr = known.addr.clone();
            }
        }
    }

    /// The reservation, or the attempt at one, behind `listener` is over. Returns the relay if
    /// it was one of these.
    pub(super) fn closed(
        &mut self,
        listener: ListenerId,
        now: Instant,
    ) -> Option<(PeerId, Multiaddr)> {
        let known = self.known.iter_mut().find(|known| match known.state {
            State::Free(_) | State::Dialled { .. } => false,
            State::Asked(own, _) | State::Held(own, _) => own == listener,
        })?;
        let closed = (known.peer, known.addr.clone());
        let went_with_network = |asked| {
            let changed = self.changed_at;
            changed.is_some_and(|at| asked <= at && now < at + ENDS_WITH_NETWORK)
        };
        if matches!(known.state, State::Held(_, asked) if went_with_network(asked)) {
            known.state = State::Free(None);
            if self
                .to_remember
                .as_ref()
                .is_some_and(|relay| relay.peer == closed.0)
            {
                self.comes_first = Some(closed.0);
            }
        } else {
            self.failed(closed.0, now);
        }
        Some(closed)
    }

    /// Whether `peer` is on the internet for this node to use: a bootstrap peer, or a relay with a
    /// reservation on it, held or asked for.
    pub(super) fn serves(&self, peer: &PeerId) -> bool {
        self.bootstrap.contains(peer) || self.is_in_use(peer)
    }

    /// Those for which [`Self::serves`] holds.
    pub(super) fn serving(&self) -> HashSet<PeerId> {
        self.bootstrap
            .iter()
            .copied()
            .chain(self.in_use())
            .collect()
    }

    /// Whether a reservation on `peer` is held or asked for, or is to be once it is connected.
    pub(super) fn is_in_use(&self, peer: &PeerId) -> bool {
        let known = self.known.iter().find(|known| known.peer == *peer);
        known.is_some_and(|known| !matches!(known.state, State::Free(_)))
    }

    /// Those for which [`Self::is_in_use`] holds.
    pub(super) fn in_use(&self) -> impl Iterator<Item = PeerId> {
        let in_use = |known: &&Known| !matches!(known.state, State::Free(_));
        self.known.iter().filter(in_use).map(|known| known.peer)
    }

    /// Those with a reservation of this node, held or asked for.
    pub(super) fn reserved(&self) -> impl Iterator<Item = PeerId> {
        let is_reserved =
            |known: &&Known| matches!(known.state, State::Asked(..) | State::Held(..));
        self.known
            .iter()
            .filter(is_reserved)
            .map(|known| known.peer)
    }

    /// The attempts that have had no answer for too long.
    pub(super) fn overdue(&self, now: Instant) -> Vec<ListenerId> {
        let overdue = |known: &Known| match known.state {
            State::Asked(listener, since) if since + ANSWER_WITHIN <= now => Some(listener),
            _ => None,
        };
        self.known.iter().filter_map(overdue).collect()
    }

    pub(super) fn held(&self) -> u8 {
        let held = |known: &&Known| matches!(known.state, State::Held(..));
        // At most `WANTED`.
        self.known.iter().filter(held).count() as u8
    }

    /// The next moment after `now` at which [`Self::pick`] or [`Self::overdue`] may say something
    /// new without anything having happened.
    pub(super) fn deadline(&self, now: Instant) -> Option<Instant> {
        let missing = self.missing() > 0;
        self.known
            .iter()
            .filter_map(|known| match known.state {
                State::Asked(_, since) => Some(since + ANSWER_WITHIN),
                _ if missing => self.free_from(known).flatten(),
                _ => None,
            })
            .filter(|&at| at > now)
            .min()
    }

    fn missing(&self) -> usize {
        WANTED.saturating_sub(self.in_use().count())
    }

    fn comes_last(&self, peer: &PeerId) -> bool {
        self.bootstrap.contains(peer) && self.comes_first != Some(*peer)
    }

    /// From when on `known` may be asked: `None` if it cannot be, `Some(None)` if it could always
    /// have been.
    fn free_from(&self, known: &Known) -> Option<Option<Instant>> {
        let State::Free(from) = known.state else {
            return None;
        };
        if self.comes_last(&known.peer) {
            // `None` is less than any moment.
            return Some(from.max(Some(self.bootstrap_from?)));
        }
        Some(from)
    }
}

impl Known {
    fn failed(&mut self, now: Instant) {
        self.failures += 1;
        self.has_brought_a_friend = false;
        self.state = State::Free(Some(now + self.retry.next_delay()));
    }
}

fn is_ipv4(addr: &Multiaddr) -> bool {
    matches!(addr.iter().next(), Some(Protocol::Ip4(_)))
}

/// Where a relay that was reached at `reached` is best reserved on, `None` if it is of no use.
///
/// Having been reached on a public address shows that others can reach it there, so if that is an
/// IPv4 one, which the most peers can dial, it is taken. If not, IPv4 comes first among the
/// addresses it lists, then TCP.
pub(super) fn relay_addr(
    reached: &Multiaddr,
    listed: &[Multiaddr],
    switches: TestSwitches,
) -> Option<Multiaddr> {
    let rank = |addr: &Multiaddr| {
        let (transport, family) = swarm::open_to_all(addr, switches.for_servers())?;
        Some((family == Family::V6, transport == Transport::Quic))
    };
    if let (false, _) = rank(reached)? {
        return Some(swarm::without_peer(reached));
    }
    let best = std::iter::once(reached)
        .chain(listed)
        .filter_map(|addr| Some((rank(addr)?, addr)))
        .min_by_key(|(rank, _)| *rank);
    best.map(|(_, addr)| swarm::without_peer(addr))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    fn peers<const N: usize>() -> [PeerId; N] {
        std::array::from_fn(|_| PeerId::random())
    }

    /// Relays that know `bootstrap`, then `others`, in the order they are met on the network.
    fn relays(bootstrap: &[PeerId], others: &[PeerId]) -> Relays {
        let mut relays = Relays::new(bootstrap.iter().copied().collect());
        for &peer in bootstrap.iter().chain(others) {
            relays.offered(peer, addr("/ip4/82.64.1.1/tcp/1"));
        }
        relays
    }

    /// Asks whatever is to be asked now.
    fn ask(relays: &mut Relays, now: Instant) -> Vec<(PeerId, ListenerId)> {
        let mut asked = Vec::new();
        while let Some((peer, _)) = relays.pick(now, |_| false) {
            let listener = ListenerId::next();
            relays.asked(peer, listener, now);
            asked.push((peer, listener));
        }
        asked
    }

    fn ids(asked: &[(PeerId, ListenerId)]) -> Vec<PeerId> {
        asked.iter().map(|(peer, _)| *peer).collect()
    }

    #[test]
    fn bootstrap_peers_are_not_chosen_as_relays_when_others_exist() {
        let now = Instant::now();
        let (bootstrap, others) = (peers::<2>(), peers::<3>());
        let mut relays = relays(&bootstrap, &others);
        relays.bootstrap_from(now);
        assert_eq!(ids(&ask(&mut relays, now)), others[..2]);
    }

    #[test]
    fn bootstrap_peers_are_chosen_when_there_is_nobody_else() {
        let now = Instant::now();
        let bootstrap = peers::<2>();
        let mut relays = relays(&bootstrap, &[]);
        assert_eq!(ask(&mut relays, now), []);
        assert_eq!(relays.deadline(now), None);
        // Others get a chance to show up first.
        relays.bootstrap_from(now + secs(5));
        assert_eq!(ask(&mut relays, now), []);
        assert_eq!(relays.deadline(now), Some(now + secs(5)));
        relays.bootstrap_from(now + secs(2));
        relays.bootstrap_from(now + secs(9));
        assert_eq!(ids(&ask(&mut relays, now + secs(2))), bootstrap);
    }

    #[test]
    fn two_are_held_and_a_lost_one_is_replaced_at_once() {
        let now = Instant::now();
        let others = peers::<3>();
        let mut relays = relays(&[], &others);
        let asked = ask(&mut relays, now);
        assert_eq!(relays.held(), 0);
        relays.accepted(others[0]);
        relays.accepted(others[1]);
        relays.accepted(others[2]); // never asked
        assert_eq!(relays.held(), 2);
        let in_use = others.map(|peer| relays.is_in_use(&peer));
        assert_eq!(in_use, [true, true, false]);
        assert_eq!(relays.in_use().collect::<Vec<_>>(), others[..2]);
        assert!(!relays.is_in_use(&PeerId::random()));
        assert_eq!(relays.deadline(now), None);
        let lost = relays.closed(asked[0].1, now).unwrap();
        assert_eq!(lost, (others[0], addr("/ip4/82.64.1.1/tcp/1")));
        assert_eq!(relays.held(), 1);
        assert_eq!(ids(&ask(&mut relays, now)), [others[2]]);
        assert_eq!(relays.closed(asked[0].1, now), None);
    }

    fn known_relay(peer: PeerId) -> KnownRelay {
        let addr = addr("/ip4/82.64.1.7/udp/4001/quic-v1");
        KnownRelay { peer, addr }
    }

    /// Those that know this node by it can come through it again.
    #[test]
    fn the_remembered_relay_is_asked_first_at_its_address() {
        let now = Instant::now();
        let ([bootstrap], others) = (peers(), peers::<3>());
        let known = known_relay(PeerId::random());
        let mut relays = Relays::new(HashSet::from([bootstrap]));
        for peer in others {
            relays.offered(peer, addr("/ip4/82.64.1.1/tcp/1"));
        }
        relays.remembered(known.clone());
        // Though the others are connected.
        let first = relays.pick(now, |peer| *peer != known.peer);
        assert!(first == Some((known.peer, known.addr.clone())));
        // The second one is chosen as ever.
        assert_eq!(ids(&ask(&mut relays, now)), [known.peer, others[0]]);
        // Also if it is one that is asked last otherwise.
        let mut relays = Relays::new(HashSet::from([bootstrap]));
        relays.remembered(known_relay(bootstrap));
        relays.offered(others[0], addr("/ip4/82.64.1.1/tcp/1"));
        assert_eq!(ids(&ask(&mut relays, now)), [bootstrap, others[0]]);
    }

    #[test]
    fn a_remembered_relay_that_refuses_is_one_of_many() {
        let now = Instant::now();
        let others = peers::<2>();
        let known = known_relay(PeerId::random());
        let mut relays = Relays::new(HashSet::new());
        relays.remembered(known.clone());
        let asked = ask(&mut relays, now);
        assert_eq!(ids(&asked), [known.peer]);
        relays.closed(asked[0].1, now);
        for peer in others {
            relays.offered(peer, addr("/ip4/82.64.1.1/tcp/1"));
        }
        assert_eq!(ids(&ask(&mut relays, now + secs(30))), others);
    }

    fn dial() -> ConnectionId {
        ConnectionId::new_unchecked(1)
    }

    fn first(relays: &Relays, now: Instant) -> Option<(PeerId, Multiaddr)> {
        relays.pick(now, |_| false)
    }

    /// The library asks a relay that is not connected only if nobody else is dialling it.
    #[test]
    fn a_relay_is_dialled_before_it_is_asked_and_has_a_place_meanwhile() {
        let now = Instant::now();
        let ([only, other, third], known) = (peers(), known_relay(PeerId::random()));
        let mut relays = relays(&[], &[only, other, third]);
        relays.remembered(known.clone());
        let (peer, at) = (known.peer, Some(known.addr.clone()));
        assert_eq!(first(&relays, now).unwrap().0, peer);
        relays.dialled(peer, dial(), true);
        assert!(relays.is_in_use(&peer));
        assert_eq!(ids(&ask(&mut relays, now)), [only]);
        relays.connected(&PeerId::random(), at.clone());
        assert_eq!(first(&relays, now), None);
        relays.connected(&peer, at.clone());
        assert_eq!(first(&relays, now).unwrap().0, peer);
        relays.dial_failed(dial(), true, now);
        assert_eq!(ids(&ask(&mut relays, now)), [peer]);
        // One that is asked already is left alone.
        relays.connected(&peer, at);
        assert_eq!(first(&relays, now), None);
    }

    /// The library would have everybody told that this node is behind the old address.
    #[test]
    fn a_remembered_relay_that_has_moved_is_never_asked_at_its_old_address() {
        let now = Instant::now();
        let known = known_relay(PeerId::random());
        let (peer, new) = (known.peer, addr("/ip4/82.64.1.8/tcp/4001"));
        let remembering = || {
            let mut relays = Relays::new(HashSet::new());
            relays.remembered(known.clone());
            assert!(!relays.has_reached(&peer));
            relays.dialled(peer, dial(), true);
            relays
        };
        // Something else connects to it while the dial to the old one is silent.
        let mut relays = remembering();
        relays.connected(&peer, Some(new.clone()));
        assert!(relays.has_reached(&peer));
        assert_eq!(first(&relays, now), Some((peer, new.clone())));
        relays.dial_failed(dial(), true, now);
        assert_eq!(first(&relays, now), Some((peer, new.clone())));
        // Or after that has failed. What failed was the old one, so it need not wait.
        let mut relays = remembering();
        relays.dial_failed(dial(), true, now);
        assert_eq!(first(&relays, now), None);
        relays.connected(&peer, Some(new.clone()));
        assert_eq!(first(&relays, now), Some((peer, new.clone())));
        // It connects by itself, which does not say where it can be reached.
        let mut relays = remembering();
        relays.connected(&peer, None);
        assert_eq!(first(&relays, now), None);
        assert!(relays.is_in_use(&peer) && !relays.has_reached(&peer));
        relays.connected(&peer, Some(known.addr.clone()));
        assert_eq!(first(&relays, now), Some((peer, known.addr.clone())));
        // The same with one that was dialled for its introduction.
        let mut relays = Relays::new(HashSet::new());
        relays.offered(peer, new.clone());
        assert!(relays.has_reached(&peer));
        relays.dialled(peer, dial(), true);
        relays.connected(&peer, Some(known.addr.clone()));
        assert_eq!(first(&relays, now), Some((peer, known.addr.clone())));
        // Its address is known, so any connection will do.
        assert!(!relays.waits_for(dial()));
        relays.dialled(peer, dial(), true);
        assert!(relays.waits_for(dial()));
        relays.connected(&peer, None);
        assert!(!relays.waits_for(dial()));
        assert_eq!(first(&relays, now), Some((peer, known.addr.clone())));
    }

    #[test]
    fn a_dial_from_before_the_internet_is_there_does_not_count_against_a_relay() {
        let now = Instant::now();
        let (others, known) = (peers::<2>(), known_relay(PeerId::random()));
        let mut relays = relays(&[], &others);
        relays.remembered(known.clone());
        relays.dialled(known.peer, dial(), false);
        relays.dial_failed(ConnectionId::new_unchecked(2), true, now);
        assert!(relays.is_in_use(&known.peer));
        for (began_online, ends_online) in [(false, false), (false, true), (true, false)] {
            relays.dialled(known.peer, dial(), began_online);
            relays.dial_failed(dial(), ends_online, now);
            assert_eq!(first(&relays, now).unwrap().0, known.peer);
        }
        relays.dialled(known.peer, dial(), true);
        relays.dial_failed(dial(), true, now);
        assert_eq!(ids(&ask(&mut relays, now)), others);
    }

    /// Of a run, the one kept is a relay through which a friend came in that run.
    #[test]
    fn of_two_relays_one_at_most_is_from_memory() {
        let now = Instant::now();
        let [first, second, third] = peers();
        let known = known_relay(first);
        let mut relays = Relays::new(HashSet::new());
        relays.remembered(known.clone());
        relays.offered(second, addr("/ip4/82.64.1.1/tcp/1"));
        relays.offered(third, addr("/ip4/82.64.1.1/tcp/1"));
        let asked = ask(&mut relays, now);
        assert_eq!(ids(&asked), [first, second]);
        relays.accepted(first);
        relays.accepted(second);
        // Nobody came through it this time.
        assert!(relays.to_remember().is_none());
        relays.has_brought_a_friend(second);
        let kept = relays.to_remember().unwrap().clone();
        assert!((kept.peer, kept.addr) == (second, addr("/ip4/82.64.1.1/tcp/1")));
        // It stays the one while it is in use, or the file would change with every friend.
        relays.has_brought_a_friend(first);
        assert_eq!(relays.to_remember().unwrap().peer, second);
        // Once it is lost, friends still know this node by the other.
        relays.closed(asked[1].1, now);
        assert!(relays.to_remember() == Some(&known));
        // Not one of its own.
        relays.has_brought_a_friend(PeerId::random());
        assert_eq!(relays.to_remember().unwrap().peer, first);
        // A lost one is still better than none.
        relays.closed(asked[0].1, now);
        assert!(relays.to_remember() == Some(&known));
        // Nobody has come through this one since it has it back.
        relays.asked(second, asked[1].1, now);
        relays.accepted(second);
        assert!(relays.to_remember() == Some(&known));
        relays.has_brought_a_friend(second);
        assert_eq!(relays.to_remember().unwrap().peer, second);
    }

    /// Whatever sleeps or changes its network loses every connection. If that counted against the relays,
    /// friends would know this node by another one after each time.
    #[test]
    fn a_relay_lost_with_the_network_of_this_machine_is_asked_again_first() {
        let start = Instant::now();
        let [others @ .., first, second] = peers::<4>();
        let set_up = || {
            let mut relays = relays(&[], &[first, second]);
            let asked = ask(&mut relays, start);
            assert_eq!(ids(&asked), [first, second]);
            relays.accepted(first);
            relays.accepted(second);
            relays.has_brought_a_friend(first);
            for peer in others {
                relays.offered(peer, addr("/ip4/82.64.1.1/tcp/1"));
            }
            (relays, asked)
        };
        // The pings of the old connections fail one after the other.
        let (mut relays, asked) = set_up();
        relays.network_changed(start + secs(100));
        relays.closed(asked[1].1, start + secs(101));
        relays.closed(asked[0].1, start + secs(120));
        // Though others are connected.
        let now = start + secs(121);
        let again = relays.pick(now, |peer| others.contains(peer)).unwrap().0;
        assert_eq!(again, first);
        relays.asked(first, ListenerId::next(), now);
        relays.accepted(first);
        assert_eq!(relays.to_remember().unwrap().peer, first);

        // One that is lost long after, or that was asked since, is lost by its own fault.
        let (mut relays, asked) = set_up();
        relays.network_changed(start + secs(100));
        relays.closed(asked[0].1, start + secs(200));
        assert_eq!(ids(&ask(&mut relays, start + secs(200))), [others[0]]);
        let (mut relays, asked) = set_up();
        relays.network_changed(start + secs(100));
        relays.closed(asked[0].1, start + secs(101));
        let again = ask(&mut relays, start + secs(101));
        assert_eq!(ids(&again), [first]);
        relays.accepted(first);
        relays.closed(again[0].1, start + secs(102));
        assert_eq!(ids(&ask(&mut relays, start + secs(102))), [others[0]]);
    }

    /// As when its reservation ends. It had a place again when the friend came through the other one.
    #[test]
    fn once_the_relay_to_remember_fails_another_takes_its_place() {
        let now = Instant::now();
        let at = Some(addr("/ip4/82.64.1.1/tcp/1"));
        let fails: [fn(&mut Relays, PeerId, Instant); 2] = [
            |relays, _, now| relays.dial_failed(dial(), true, now),
            |relays, peer, now| relays.not_asked(peer, now),
        ];
        for fails in fails {
            let [first, second] = peers();
            let mut relays = relays(&[], &[first, second]);
            let asked = ask(&mut relays, now);
            relays.accepted(first);
            relays.accepted(second);
            relays.has_brought_a_friend(first);
            relays.closed(asked[0].1, now);
            relays.dialled(first, dial(), true);
            relays.has_brought_a_friend(second);
            assert_eq!(relays.to_remember().unwrap().peer, first);
            fails(&mut relays, first, now);
            assert_eq!(relays.to_remember().unwrap().peer, second);
            // If there is no other, a lost one stays.
            relays.closed(asked[1].1, now);
            relays.dialled(second, dial(), true);
            fails(&mut relays, second, now);
            assert_eq!(relays.to_remember().unwrap().peer, second);
            assert!(relays.to_remember().map(|relay| relay.addr.clone()) == at);
        }
    }

    /// More of those who are told where this node is can dial IPv4.
    #[test]
    fn a_relay_reached_at_an_ipv4_address_is_not_moved_to_an_ipv6_one() {
        let now = Instant::now();
        let [peer] = peers();
        let [v4, other_v4] = ["/ip4/82.64.1.8/tcp/4001", "/ip4/82.64.1.9/tcp/4001"].map(addr);
        let v6 = addr("/ip6/2a01:e0a::1/tcp/4001");
        let mut relays = Relays::new(HashSet::new());
        relays.offered(peer, v4.clone());
        let mut comes_at = |addr: &Multiaddr| {
            relays.dialled(peer, dial(), true);
            relays.connected(&peer, Some(addr.clone()));
            // It is connected, whichever way, so it need not be waited for any more.
            first(&relays, now).unwrap().1
        };
        assert_eq!(comes_at(&v6), v4);
        assert_eq!(comes_at(&other_v4), other_v4);
        // One that was reached at none yet, though it is remembered at one.
        let known = known_relay(PeerId::random());
        let mut relays = Relays::new(HashSet::new());
        relays.remembered(known.clone());
        relays.dialled(known.peer, dial(), true);
        relays.connected(&known.peer, Some(v6.clone()));
        assert_eq!(first(&relays, now), Some((known.peer, v6.clone())));
        // And from there to a better one.
        relays.dialled(known.peer, dial(), true);
        relays.connected(&known.peer, Some(v4.clone()));
        assert_eq!(first(&relays, now), Some((known.peer, v4)));
    }

    #[test]
    fn the_relay_to_remember_is_where_it_was_reached_last() {
        let now = Instant::now();
        let known = known_relay(PeerId::random());
        let (peer, new) = (known.peer, addr("/ip4/82.64.1.8/tcp/4001"));
        let mut relays = Relays::new(HashSet::new());
        relays.offered(peer, known.addr.clone());
        let asked = ask(&mut relays, now);
        relays.accepted(peer);
        relays.has_brought_a_friend(peer);
        relays.closed(asked[0].1, now);
        assert!(relays.to_remember() == Some(&known));
        relays.offered(peer, new.clone());
        relays.asked(peer, ListenerId::next(), now);
        assert!(relays.to_remember() == Some(&known));
        relays.accepted(peer);
        assert_eq!(relays.to_remember().unwrap().addr, new);
    }

    #[test]
    fn who_serves_this_node() {
        let now = Instant::now();
        let ([bootstrap], [used, other]) = (peers(), peers());
        let mut relays = relays(&[bootstrap], &[used, other]);
        relays.asked(used, ListenerId::next(), now);
        let serves = [bootstrap, used, other, PeerId::random()].map(|peer| relays.serves(&peer));
        assert_eq!(serves, [true, true, false, false]);
    }

    #[test]
    fn one_that_refuses_waits_longer_each_time() {
        let mut now = Instant::now();
        let [only] = peers();
        let mut relays = relays(&[], &[only]);
        for wait in [30, 60, 120] {
            let asked = ask(&mut relays, now);
            assert_eq!(ids(&asked), [only]);
            relays.closed(asked[0].1, now);
            assert_eq!(relays.deadline(now), Some(now + secs(wait)));
            assert_eq!(ask(&mut relays, now + secs(wait - 1)), []);
            now += secs(wait);
        }
        // Accepting starts the schedule over.
        let asked = ask(&mut relays, now);
        relays.accepted(only);
        relays.closed(asked[0].1, now);
        assert_eq!(relays.deadline(now), Some(now + secs(30)));
    }

    #[test]
    fn silence_is_a_refusal() {
        let now = Instant::now();
        let mut relays = relays(&[], &peers::<1>());
        let asked = ask(&mut relays, now);
        assert_eq!(relays.deadline(now), Some(now + secs(20)));
        assert_eq!(relays.overdue(now + secs(19)), []);
        assert_eq!(relays.overdue(now + secs(20)), [asked[0].1]);
        // One that answered is not overdue.
        relays.accepted(asked[0].0);
        assert_eq!(relays.overdue(now + secs(20)), []);
    }

    #[test]
    fn the_order_of_choice() {
        let now = Instant::now();
        let [failed, met_first, connected] = peers();
        let mut relays = relays(&[], &[failed, met_first, connected]);
        relays.not_asked(failed, now);
        let now = now + secs(30);
        let pick = |relays: &Relays| relays.pick(now, |peer| *peer != met_first).unwrap().0;
        assert_eq!(pick(&relays), connected);
        relays.asked(connected, ListenerId::next(), now);
        assert_eq!(pick(&relays), met_first);
        relays.not_asked(met_first, now);
        assert_eq!(pick(&relays), failed);
    }

    #[test]
    fn a_full_list_drops_only_what_failed() {
        let now = Instant::now();
        let first = peers::<MOST_KNOWN>();
        let mut relays = relays(&[], &first);
        let [refused, added] = peers();
        relays.offered(refused, addr("/ip4/82.64.1.1/tcp/1"));
        assert!(relays.known.iter().all(|known| known.peer != refused));
        relays.not_asked(first[7], now);
        relays.offered(added, addr("/ip4/82.64.1.1/tcp/1"));
        assert_eq!(relays.known.len(), MOST_KNOWN);
        assert!(relays.known.iter().any(|known| known.peer == added));
        assert!(relays.known.iter().all(|known| known.peer != first[7]));
    }

    #[test]
    fn where_to_reserve() {
        let on = TestSwitches {
            allow_loopback: true,
            ..Default::default()
        };
        let ipv4_only = TestSwitches {
            ipv4_only: true,
            ..Default::default()
        };
        let off = TestSwitches::default();
        let best = |reached: &str, listed: &[&str], switches| {
            let listed: Vec<_> = listed.iter().map(|text| addr(text)).collect();
            relay_addr(&addr(reached), &listed, switches).map(|addr| addr.to_string())
        };
        let (quic, tcp) = ("/ip4/82.64.1.1/udp/1/quic-v1", "/ip4/82.64.1.1/tcp/1");
        let (v6, lan) = ("/ip6/2a01:e0a::1/tcp/1", "/ip4/192.168.1.2/tcp/1");
        assert_eq!(best(quic, &[], off).as_deref(), Some(quic));
        // What it was reached on works; what it lists may not.
        assert_eq!(best(quic, &[v6, lan, tcp], off).as_deref(), Some(quic));
        assert_eq!(best(tcp, &[quic], off).as_deref(), Some(tcp));
        assert_eq!(best(v6, &[lan, quic, tcp], off).as_deref(), Some(tcp));
        assert_eq!(best(v6, &[lan, quic], off).as_deref(), Some(quic));
        assert_eq!(
            best(v6, &["/ip4/82.64.1.1/tcp/1/ws"], off).as_deref(),
            Some(v6)
        );
        // Not reached on a public address: what it lists proves nothing.
        assert_eq!(best(lan, &[tcp], off), None);
        assert_eq!(best("/dns4/relay.example/tcp/1", &[tcp], off), None);
        assert_eq!(best("/ip4/127.0.0.1/tcp/1", &[tcp], off), None);
        assert_eq!(
            best("/ip4/127.0.0.1/tcp/1", &[], on).as_deref(),
            Some("/ip4/127.0.0.1/tcp/1")
        );
        assert_eq!(best(v6, &[tcp], ipv4_only), None);
        assert_eq!(best(quic, &[v6], ipv4_only).as_deref(), Some(quic));
        // The peer id is left out.
        let named = format!("{tcp}/p2p/{}", PeerId::random());
        assert_eq!(best(&named, &[], off).as_deref(), Some(tcp));
    }
}
