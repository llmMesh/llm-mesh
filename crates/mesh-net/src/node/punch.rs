//! Hole punching: the library's, with five things it does not do.
//!
//! - It waits until the other end has proven that it holds a network's code, for with a punch each end
//!   tells the other its addresses. The end that was dialled begins only then. The end that dialled
//!   leaves the other's message unanswered until then: were it to refuse, there would be no second
//!   one. The other end gives up after 10 s.
//! - It offers only the addresses that it is given, the best first. The other end dials eight at a
//!   time.
//! - After a change of network it offers none of the old ones. The library keeps the last 20 for good,
//!   and to start it anew would lose the connections and punches it knows of, and panic when one of
//!   those connections ends. So the addresses are kept here, and it is given none. The handler of a
//!   relayed connection, which is all that uses them, comes from an instance made for it that is told
//!   them. That is safe because the library notes nothing of a relayed connection when it makes its
//!   handler.
//! - Of two punches between the same two peers one is left out. Two members that find each other at
//!   the same moment dial each other, and get two relayed connections. The end that was dialled
//!   starts the punch, so each would start one, from the same ports to the same ports, and neither
//!   works. Both ends keep the one on the connection that the smaller peer id dialled. That end
//!   cannot know yet whether its dial will work. The other punch is therefore held back rather than
//!   dropped, and starts if the dial fails or its connection ends. It is not held back for long
//!   either: the dial may go to a relay of long ago, and take 10 s to fail. If it comes through after
//!   all, its connection is refused, for the punch on that would be the second one. An end that gets
//!   through twice, for two networks, has one punch as well: that on the other connection is held back
//!   until the first one ends.
//! - It says when a single attempt failed. When it gives up it tells only the end that started.
//!
//! Both ends of a punch dial, and whoever dialled the relayed connection takes the dialler's part in the
//! direct one as well: it speaks first. If the other end's TCP dial comes in before its own, that one
//! finds the way taken and goes out from another port ([`PastTaken`](super::taken::PastTaken)). One case
//! is left in which that does not help: the dialler can be reached from outside, and the router of the
//! other end lets in nothing but what comes from the port which that end has dialled.

use std::collections::{HashMap, HashSet, VecDeque};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::task::noop_waker_ref;
use libp2p::core::transport::PortUse;
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::swarm::handler::{ConnectionEvent, FullyNegotiatedInbound};
use libp2p::swarm::{
    ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent, ConnectionId, FromSwarm,
    NetworkBehaviour, NewExternalAddrCandidate, NotifyHandler, SubstreamProtocol, THandlerInEvent,
    THandlerOutEvent, ToSwarm,
};
use libp2p::{PeerId, dcutr};

use crate::addr::is_relayed;

/// How long a punch is held back for a dial that is still under way. Two members that dial each other
/// at the same moment are rarely further apart.
const DIAL_MAY_TAKE: Duration = Duration::from_millis(500);
/// A failure is told this much later, if the connection that the punch started from still stands.
/// The other end may refuse one, and then has a punch of its own under way.
const REFUSED_WITHIN: Duration = Duration::from_millis(500);

/// The end that begins a punch waits so long for an answer to its message.
const GIVES_UP_AFTER: Duration = Duration::from_secs(10);

pub(super) struct Punch {
    inner: dcutr::Behaviour,
    me: PeerId,
    /// What to offer, the best first.
    offered: Vec<Multiaddr>,
    /// See [`TestSwitches`](super::TestSwitches).
    #[cfg(test)]
    dialler_is_late: bool,
    /// Who is connected and has proven that it holds a network's code.
    proven: HashSet<PeerId>,
    /// This node's own dials through a relay, or that may be, under way or connected.
    relayed: HashMap<ConnectionId, Dial>,
    /// The relayed connections that others dialled.
    theirs: HashMap<ConnectionId, PeerId>,
    /// Those of them on which the punch is held back.
    held: HashMap<ConnectionId, Held>,
    /// Those of them on which it was started, at once or after all.
    started: HashMap<ConnectionId, Started>,
    /// What the handlers of relayed connections are to do now.
    orders: VecDeque<(ConnectionId, PeerId, Order)>,
    /// Punches that failed, with the connection that each started from, and when to tell.
    failures: HashMap<ConnectionId, (PeerId, Instant)>,
    /// What the library asks for.
    asked: VecDeque<Asked>,
    /// What waits for the other end's dial to come in.
    #[cfg(test)]
    late: Vec<Asked>,
    /// The direct connections that others are making.
    #[cfg(test)]
    coming: HashSet<ConnectionId>,
    /// The library's attempts under way.
    attempts: HashSet<ConnectionId>,
    events: VecDeque<Event>,
    /// Every address that an attempt has dialled.
    #[cfg(test)]
    pub(super) punched: Vec<Multiaddr>,
}

type Asked = ToSwarm<Event, <Inner as ConnectionHandler>::FromBehaviour>;

/// One of this node's own.
struct Dial {
    peer: PeerId,
    is_connected: bool,
    /// A punch was not held back for it any longer.
    is_late: bool,
    /// There has been a direct connection since it came up, so the punch on it is over.
    is_done: bool,
}

/// A punch that is over stands in the way only of those that were held back while it was not, for they
/// are over too. The peer's machine may have crashed since and come back: the connections from before
/// look alive for the best part of a minute, and the punch on a new one is not to wait for that.
struct Held {
    peer: PeerId,
    since: Instant,
    /// As in [`Dial`].
    is_done: bool,
}

struct Started {
    peer: PeerId,
    /// As in [`Dial`].
    is_done: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Event {
    /// The library has given up. A direct connection may exist all the same.
    Failed(PeerId),
    /// One attempt failed.
    Failing(PeerId),
}

impl Punch {
    pub(super) fn new(me: PeerId) -> Self {
        Self {
            inner: dcutr::Behaviour::new(me),
            me,
            offered: Vec::new(),
            #[cfg(test)]
            dialler_is_late: false,
            proven: HashSet::new(),
            relayed: HashMap::new(),
            theirs: HashMap::new(),
            held: HashMap::new(),
            started: HashMap::new(),
            orders: VecDeque::new(),
            failures: HashMap::new(),
            asked: VecDeque::new(),
            #[cfg(test)]
            late: Vec::new(),
            #[cfg(test)]
            coming: HashSet::new(),
            attempts: HashSet::new(),
            events: VecDeque::new(),
            #[cfg(test)]
            punched: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn with_late_dialler(mut self, is_late: bool) -> Self {
        self.dialler_is_late = is_late;
        self
    }

    /// `peer`, which is connected, has proven that it holds a network's code. That is good until its
    /// last connection ends, or [`Self::retain_proven`] says otherwise.
    pub(super) fn proven(&mut self, peer: PeerId) {
        if self.proven.insert(peer) {
            self.order(peer, Order::Start);
            self.release(peer);
        }
    }

    /// Whoever is not proven any more is told nothing from now on.
    pub(super) fn retain_proven(&mut self, is_proven: impl Fn(&PeerId) -> bool) {
        let gone: Vec<_> = self.proven.extract_if(|peer| !is_proven(peer)).collect();
        for peer in gone {
            self.order(peer, Order::Hold);
        }
    }

    /// Orders this on all relayed connections to `peer` but those on which a punch is held back for
    /// another one.
    fn order(&mut self, peer: PeerId, order: Order) {
        let own = self.relayed.iter();
        let own = own.filter(|(_, dial)| dial.peer == peer && dial.is_connected);
        let theirs = self.theirs.iter();
        let theirs =
            theirs.filter(|(id, dialler)| **dialler == peer && !self.held.contains_key(id));
        let ids = own.map(|(id, _)| id).chain(theirs.map(|(id, _)| id));
        self.orders.extend(ids.map(|id| (*id, peer, order)));
    }

    /// From now on it offers these, the best first, for punches on relayed connections that come up.
    /// Those there are go on with what they were given.
    pub(super) fn offer(&mut self, addrs: Vec<Multiaddr>) {
        self.offered = addrs;
    }

    /// Every address that this node may offer.
    #[cfg(test)]
    pub(super) fn offered(&self) -> &[Multiaddr] {
        &self.offered
    }

    /// The library, to make the handler of one relayed connection.
    fn offering(&self) -> dcutr::Behaviour {
        let mut library = dcutr::Behaviour::new(self.me);
        // It offers them in the order in which it is told.
        for addr in &self.offered {
            let seen = NewExternalAddrCandidate { addr };
            library.on_swarm_event(FromSwarm::NewExternalAddrCandidate(seen));
        }
        library
    }

    /// Whether a punch on a relayed connection that `peer` dialled, and that comes up now, would meet
    /// another one.
    fn is_left_out(&self, peer: PeerId) -> bool {
        let mut started = self.started.values();
        started.any(|started| started.peer == peer && !started.is_done)
            || self.dials_before(peer, false).next().is_some()
    }

    /// This node's dials to `peer`, under way or connected, for which one of its punches is held back.
    /// Those that are done count only if that punch `is_done` too.
    fn dials_before(&self, peer: PeerId, is_done: bool) -> impl Iterator<Item = &Dial> {
        let own = self.relayed.values().filter(move |dial| dial.peer == peer);
        own.filter(move |dial| self.me < peer && (is_done || !dial.is_done))
    }

    /// Starts a punch that was held back for a dial to `peer`, if that dial and its connection are
    /// gone.
    fn release(&mut self, peer: PeerId) {
        self.start(peer, false);
    }

    /// Starts one of the punches that are held back, if nothing stands in its way any more: no dial, or
    /// no connected one if it is `late`. One is enough: on the newest connection, which is the least
    /// likely to be dead.
    fn start(&mut self, peer: PeerId, late: bool) {
        let held = self.held.iter().filter(|(_, held)| held.peer == peer);
        let free = held.filter(|(_, held)| self.is_free(held, late));
        if let Some(id) = free.map(|(id, _)| *id).max() {
            self.held.remove(&id);
            self.has_begun(id, peer);
            self.orders.push_back((id, peer, Order::Start));
        }
    }

    /// Not before the proof, nor while another one that was started still has its connection.
    fn is_free(&self, held: &Held, late: bool) -> bool {
        let mut dials = self.dials_before(held.peer, held.is_done);
        let mut started = self.started.values();
        self.proven.contains(&held.peer)
            && dials.all(|dial| late && !dial.is_connected)
            && !started.any(|other| other.peer == held.peer && (held.is_done || !other.is_done))
    }

    fn has_begun(&mut self, id: ConnectionId, peer: PeerId) {
        let started = Started {
            peer,
            is_done: false,
        };
        self.started.insert(id, started);
    }

    fn has_started(&self, peer: PeerId) -> bool {
        self.started.values().any(|started| started.peer == peer)
    }

    /// When the punches that are held back for a dial still under way are to start, and for whom. One
    /// that waits for a proof has no such time: the proof starts it.
    fn waits(&self) -> impl Iterator<Item = (PeerId, Instant)> {
        let waits = self.held.values().filter(|held| self.is_free(held, true));
        waits.map(|held| (held.peer, held.since + DIAL_MAY_TAKE))
    }

    /// Does what has come due. To be called after every event.
    pub(super) fn tick(&mut self, now: Instant) {
        let due: Vec<_> = self.waits().filter(|(_, at)| *at <= now).collect();
        for (peer, _) in due {
            for dial in self.relayed.values_mut().filter(|dial| dial.peer == peer) {
                dial.is_late = true;
            }
            self.start(peer, true);
        }
        let events = &mut self.events;
        self.failures.retain(|_, (peer, at)| {
            let is_due = *at <= now;
            if is_due {
                events.push_back(Event::Failed(*peer));
            }
            !is_due
        });
    }

    /// When to call [`Self::tick`] if nothing happens before.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let failures = self.failures.values().map(|(_, at)| *at);
        self.waits().map(|(_, at)| at).chain(failures).min()
    }

    /// Takes over what the library asks for. `from` is the connection whose handler had it do so.
    fn take_asked(&mut self, from: Option<ConnectionId>) {
        // It keeps no waker: all it has to say is there after each call.
        let mut cx = Context::from_waker(noop_waker_ref());
        while let Poll::Ready(asked) = self.inner.poll(&mut cx) {
            if let ToSwarm::Dial { opts } = &asked {
                self.attempts.insert(opts.connection_id());
            }
            if let ToSwarm::GenerateEvent(event) = asked {
                let peer = event.remote_peer_id;
                match (event.result, from) {
                    // The connection itself is told of anyway.
                    (Ok(_), _) => {}
                    (Err(_), None) => self.events.push_back(Event::Failed(peer)),
                    (Err(_), Some(from)) => {
                        self.events.push_back(Event::Failing(peer));
                        let at = Instant::now() + REFUSED_WITHIN;
                        self.failures.insert(from, (peer, at));
                    }
                }
                continue;
            }
            let asked = asked.map_out(|event| Event::Failed(event.remote_peer_id));
            // Whoever dialled the relayed connection takes the dialler's part.
            #[cfg(test)]
            if self.dialler_is_late
                && self.coming.is_empty()
                && matches!(asked, ToSwarm::Dial { .. })
                && from.is_some_and(|from| self.relayed.contains_key(&from))
            {
                self.late.push(asked);
                continue;
            }
            self.asked.push_back(asked);
        }
    }
}

type Inner = <dcutr::Behaviour as NetworkBehaviour>::ConnectionHandler;

/// The library's, which can be held back. It asks for its first stream as soon as it is polled if
/// the other end dialled, and answers on the other's as soon as it has it if this end did. So while it
/// is held it is not polled, and gets no stream.
pub(super) struct Handler {
    inner: Inner,
    held: bool,
    /// The last stream that came while it was held, and when.
    came: Option<(Instant, Came)>,
}

type Came = FullyNegotiatedInbound<
    <Inner as ConnectionHandler>::InboundProtocol,
    <Inner as ConnectionHandler>::InboundOpenInfo,
>;

#[derive(Clone, Copy, Debug)]
pub(super) enum Order {
    /// Hold it back no longer.
    Start,
    /// Hold it back.
    Hold,
}

#[derive(Debug)]
pub(super) enum ToHandler {
    Order(Order),
    Inner(<Inner as ConnectionHandler>::FromBehaviour),
}

impl ConnectionHandler for Handler {
    type FromBehaviour = ToHandler;
    type ToBehaviour = <Inner as ConnectionHandler>::ToBehaviour;
    type InboundProtocol = <Inner as ConnectionHandler>::InboundProtocol;
    type OutboundProtocol = <Inner as ConnectionHandler>::OutboundProtocol;
    type InboundOpenInfo = <Inner as ConnectionHandler>::InboundOpenInfo;
    type OutboundOpenInfo = <Inner as ConnectionHandler>::OutboundOpenInfo;

    fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol, Self::InboundOpenInfo> {
        self.inner.listen_protocol()
    }

    fn connection_keep_alive(&self) -> bool {
        self.inner.connection_keep_alive()
    }

    fn on_behaviour_event(&mut self, event: ToHandler) {
        match event {
            // The connection is polled after this.
            ToHandler::Order(Order::Start) => {
                self.held = false;
                // Nobody waits at the other end of an older one, so an answer would count as a try.
                if let Some((at, came)) = self.came.take()
                    && at.elapsed() < GIVES_UP_AFTER
                {
                    let came = ConnectionEvent::FullyNegotiatedInbound(came);
                    self.inner.on_connection_event(came);
                }
            }
            ToHandler::Order(Order::Hold) => self.held = true,
            ToHandler::Inner(event) => self.inner.on_behaviour_event(event),
        }
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<
        ConnectionHandlerEvent<Self::OutboundProtocol, Self::OutboundOpenInfo, Self::ToBehaviour>,
    > {
        if self.held {
            return Poll::Pending;
        }
        self.inner.poll(cx)
    }

    fn on_connection_event(
        &mut self,
        event: ConnectionEvent<
            Self::InboundProtocol,
            Self::OutboundProtocol,
            Self::InboundOpenInfo,
            Self::OutboundOpenInfo,
        >,
    ) {
        match event {
            ConnectionEvent::FullyNegotiatedInbound(came) if self.held => {
                self.came = Some((Instant::now(), came));
            }
            event => self.inner.on_connection_event(event),
        }
    }
}

impl NetworkBehaviour for Punch {
    type ConnectionHandler = Handler;
    type ToSwarm = Event;

    #[cfg(test)]
    fn handle_pending_inbound_connection(
        &mut self,
        id: ConnectionId,
        local: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<(), ConnectionDenied> {
        if !is_relayed(local) {
            self.coming.insert(id);
            self.asked.extend(self.late.drain(..));
        }
        Ok(())
    }

    fn handle_established_inbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        #[cfg(test)]
        self.coming.remove(&id);
        let inner = if is_relayed(local) {
            self.offering()
                .handle_established_inbound_connection(id, peer, local, remote)?
        } else {
            self.inner
                .handle_established_inbound_connection(id, peer, local, remote)?
        };
        let held = is_relayed(local) && (self.is_left_out(peer) || !self.proven.contains(&peer));
        if held {
            let held = Held {
                peer,
                since: Instant::now(),
                is_done: false,
            };
            self.held.insert(id, held);
        } else if is_relayed(local) {
            self.has_begun(id, peer);
        }
        if is_relayed(local) {
            self.theirs.insert(id, peer);
        }
        Ok(Handler {
            inner,
            held,
            came: None,
        })
    }

    fn handle_pending_outbound_connection(
        &mut self,
        id: ConnectionId,
        peer: Option<PeerId>,
        addrs: &[Multiaddr],
        role: Endpoint,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        #[cfg(test)]
        if self.attempts.contains(&id) {
            self.punched.extend_from_slice(addrs);
        }
        // Without an address when a lookup dials: Kademlia adds them later, and most members have
        // relayed ones only. If it turns out to be direct, it is taken out again.
        if let Some(peer) = peer
            && (addrs.is_empty() || addrs.iter().any(is_relayed))
        {
            let dial = Dial {
                peer,
                is_connected: false,
                is_late: false,
                is_done: false,
            };
            self.relayed.insert(id, dial);
        }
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
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        if !is_relayed(addr) {
            self.relayed.remove(&id);
        } else if self.relayed.get(&id).is_some_and(|dial| dial.is_late) && self.has_started(peer) {
            return Err(ConnectionDenied::new("a hole punch is under way"));
        } else if let Some(dial) = self.relayed.get_mut(&id) {
            dial.is_connected = true;
        }
        let inner = if is_relayed(addr) {
            self.offering()
                .handle_established_outbound_connection(id, peer, addr, role, port)?
        } else {
            self.inner
                .handle_established_outbound_connection(id, peer, addr, role, port)?
        };
        Ok(Handler {
            inner,
            held: is_relayed(addr) && !self.proven.contains(&peer),
            came: None,
        })
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match &event {
            // It would come from the library, which does not say whose word it was.
            FromSwarm::NewExternalAddrCandidate(_) => {
                return;
            }
            FromSwarm::ConnectionEstablished(event) => {
                self.attempts.remove(&event.connection_id);
                if !event.endpoint.is_relayed() {
                    let own = self.relayed.values_mut();
                    for dial in own.filter(|dial| dial.peer == event.peer_id) {
                        dial.is_done = dial.is_connected;
                    }
                    let held = self.held.values_mut();
                    for held in held.filter(|held| held.peer == event.peer_id) {
                        held.is_done = true;
                    }
                    let started = self.started.values_mut();
                    for started in started.filter(|started| started.peer == event.peer_id) {
                        started.is_done = true;
                    }
                }
            }
            FromSwarm::ConnectionClosed(event) => {
                if event.remaining_established == 0 {
                    self.proven.remove(&event.peer_id);
                }
                self.relayed.remove(&event.connection_id);
                self.theirs.remove(&event.connection_id);
                self.held.remove(&event.connection_id);
                self.started.remove(&event.connection_id);
                self.failures.remove(&event.connection_id);
                self.release(event.peer_id);
            }
            // Among others, if another behaviour refuses it.
            FromSwarm::ListenFailure(event) => {
                #[cfg(test)]
                self.coming.remove(&event.connection_id);
                self.theirs.remove(&event.connection_id);
                self.held.remove(&event.connection_id);
                self.started.remove(&event.connection_id);
            }
            FromSwarm::DialFailure(event) => {
                if let Some(dial) = self.relayed.remove(&event.connection_id) {
                    self.release(dial.peer);
                }
                if self.attempts.remove(&event.connection_id)
                    && let Some(peer) = event.peer_id
                {
                    self.events.push_back(Event::Failing(peer));
                }
            }
            _ => {}
        }
        self.inner.on_swarm_event(event);
        self.take_asked(None);
    }

    fn on_connection_handler_event(
        &mut self,
        peer: PeerId,
        id: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        self.inner.on_connection_handler_event(peer, id, event);
        self.take_asked(Some(id));
    }

    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Event, THandlerInEvent<Self>>> {
        if let Some(event) = self.events.pop_front() {
            return Poll::Ready(ToSwarm::GenerateEvent(event));
        }
        if let Some((connection, peer_id, order)) = self.orders.pop_front() {
            return Poll::Ready(ToSwarm::NotifyHandler {
                peer_id,
                handler: NotifyHandler::One(connection),
                event: ToHandler::Order(order),
            });
        }
        match self.asked.pop_front() {
            Some(asked) => Poll::Ready(asked.map_in(ToHandler::Inner)),
            None => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use libp2p::core::ConnectedPoint;
    use libp2p::swarm::behaviour::{
        ConnectionClosed, ConnectionEstablished, DialFailure, ListenFailure,
    };
    use libp2p::swarm::handler::DialUpgradeError;
    use libp2p::swarm::{DialError, ListenError, StreamUpgradeError};

    use super::*;

    const RELAY: &str = "12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN";

    fn id(number: usize) -> ConnectionId {
        ConnectionId::new_unchecked(number)
    }

    fn relayed() -> Multiaddr {
        let text = format!("/ip4/127.0.0.1/tcp/1/p2p/{RELAY}/p2p-circuit");
        text.parse().unwrap()
    }

    /// The smaller one first.
    fn pair() -> (PeerId, PeerId) {
        let (a, b) = (PeerId::random(), PeerId::random());
        (a.min(b), a.max(b))
    }

    fn punch(me: PeerId) -> Punch {
        Punch::new(me)
    }

    fn dial(punch: &mut Punch, number: usize, peer: PeerId, addr: Multiaddr) {
        dial_on(punch, number, peer, &[addr]);
    }

    fn dial_on(punch: &mut Punch, number: usize, peer: PeerId, addrs: &[Multiaddr]) {
        let dialled = punch.handle_pending_outbound_connection(
            id(number),
            Some(peer),
            addrs,
            Endpoint::Dialer,
        );
        assert_eq!(dialled.unwrap(), []);
    }

    /// Whether this end starts a punch on a relayed connection that `peer` dialled, and that ends then.
    fn starts(punch: &mut Punch, peer: PeerId) -> bool {
        let starts = has_started(&mut dialled_by(punch, 1000, peer));
        close_one_of_several(punch, 1000, peer);
        starts
    }

    /// A relayed connection that `peer` dialled, which has proven that it holds the code.
    fn dialled_by(punch: &mut Punch, number: usize, peer: PeerId) -> Handler {
        punch.proven(peer);
        dialled_by_anyone(punch, number, peer)
    }

    /// The same of one that has not, unless it has on another connection.
    fn dialled_by_anyone(punch: &mut Punch, number: usize, peer: PeerId) -> Handler {
        let (local, remote) = (relayed(), Multiaddr::empty().with_p2p(peer).unwrap());
        let handler =
            punch.handle_established_inbound_connection(id(number), peer, &local, &remote);
        handler.unwrap()
    }

    /// Whether a punch has been started there since the last call.
    fn has_started(handler: &mut Handler) -> bool {
        let mut cx = Context::from_waker(noop_waker_ref());
        match handler.poll(&mut cx) {
            Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { .. }) => true,
            Poll::Ready(_) => panic!("something else"),
            Poll::Pending => false,
        }
    }

    /// Does as the swarm would with what the behaviour has for handlers.
    fn tell(punch: &mut Punch, handlers: &mut [(usize, &mut Handler)]) {
        let mut cx = Context::from_waker(noop_waker_ref());
        while let Poll::Ready(asked) = punch.poll(&mut cx) {
            let ToSwarm::NotifyHandler {
                handler: NotifyHandler::One(to),
                event,
                ..
            } = asked
            else {
                panic!("{asked:?}");
            };
            let to = handlers.iter_mut().find(|(number, _)| id(*number) == to);
            to.expect("a connection there is")
                .1
                .on_behaviour_event(event);
        }
    }

    /// The last connection to `peer`.
    fn close(punch: &mut Punch, number: usize, peer: PeerId) {
        close_and_leave(punch, number, peer, 0);
    }

    fn close_one_of_several(punch: &mut Punch, number: usize, peer: PeerId) {
        close_and_leave(punch, number, peer, 1);
    }

    fn close_and_leave(punch: &mut Punch, number: usize, peer: PeerId, others: usize) {
        let endpoint = ConnectedPoint::Listener {
            local_addr: relayed(),
            send_back_addr: Multiaddr::empty(),
        };
        punch.on_swarm_event(FromSwarm::ConnectionClosed(ConnectionClosed {
            peer_id: peer,
            connection_id: id(number),
            endpoint: &endpoint,
            cause: None,
            remaining_established: others,
        }));
    }

    fn fail(punch: &mut Punch, number: usize, peer: PeerId) {
        punch.on_swarm_event(FromSwarm::DialFailure(DialFailure {
            peer_id: Some(peer),
            error: &DialError::Aborted,
            connection_id: id(number),
        }));
    }

    #[test]
    fn of_two_that_dial_each_other_one_starts_a_punch() {
        let (small, great) = pair();
        for (me, peer, expected) in [(small, great, false), (great, small, true)] {
            let mut punch = punch(me);
            // Not dialled back: whoever was dialled starts.
            assert!(starts(&mut punch, peer));
            // Dialled back, connected or not.
            dial(&mut punch, 1, peer, relayed());
            assert_eq!(starts(&mut punch, peer), expected);
            punch
                .handle_established_outbound_connection(
                    id(1),
                    peer,
                    &relayed(),
                    Endpoint::Dialer,
                    PortUse::Reuse,
                )
                .unwrap();
            assert_eq!(starts(&mut punch, peer), expected);
            // Others have nothing to do with it.
            assert!(starts(&mut punch, PeerId::random()));
        }
    }

    /// This node's own dial of `number` to `peer`, which comes through a relay.
    fn dialled(punch: &mut Punch, number: usize, peer: PeerId) -> Handler {
        dial(punch, number, peer, relayed());
        let (role, port) = (Endpoint::Dialer, PortUse::Reuse);
        let handler =
            punch.handle_established_outbound_connection(id(number), peer, &relayed(), role, port);
        handler.unwrap()
    }

    /// Both ends of both connections, with the proofs in any order.
    #[test]
    fn of_two_that_dial_each_other_through_relays_still_one_punches() {
        let (small, great) = pair();
        for great_is_first in [false, true] {
            let ends = [(small, great), (great, small)];
            let mut ends = ends.map(|(me, peer)| {
                let mut punch = punch(me);
                let own = dialled(&mut punch, 1, peer);
                let other = dialled_by_anyone(&mut punch, 2, peer);
                (punch, peer, own, other)
            });
            let starts = |ends: &mut [(Punch, PeerId, Handler, Handler); 2]| {
                ends.each_mut().map(|(punch, _, own, other)| {
                    punch.tick(Instant::now() + Duration::from_secs(60));
                    tell(punch, &mut [(1, own), (2, other)]);
                    // Whoever dialled never begins one.
                    assert!(!has_started(own));
                    has_started(other)
                })
            };
            assert_eq!(starts(&mut ends), [false, false]);
            let order = if great_is_first { [1, 0] } else { [0, 1] };
            let mut begun = [0, 0];
            for end in order {
                let (punch, peer, ..) = &mut ends[end];
                punch.proven(*peer);
                // It is said again with each right challenge and answer.
                punch.proven(*peer);
                let starts = starts(&mut ends);
                begun = [0, 1].map(|end| begun[end] + usize::from(starts[end]));
            }
            assert_eq!(
                begun,
                [0, 1],
                "on the connection that the smaller id dialled"
            );
        }
    }

    #[test]
    fn waiting_for_a_proof_is_no_failed_punch_and_no_busy_loop() {
        let (small, great) = pair();
        for is_dialled_too in [false, true] {
            let mut punch = punch(small);
            if is_dialled_too {
                // Under way for longer than a punch is held back for it.
                dial(&mut punch, 1, great, relayed());
            }
            let mut held = dialled_by_anyone(&mut punch, 2, great);
            let late = Instant::now() + Duration::from_secs(60);
            // Nothing that is due already, or the node would do nothing else.
            assert_eq!(punch.deadline(), None);
            punch.tick(late);
            assert_eq!(punch.deadline(), None);
            tell(&mut punch, &mut [(2, &mut held)]);
            assert!(!has_started(&mut held));
            assert_eq!(told(&mut punch), []);

            punch.proven(great);
            punch.tick(late);
            assert_eq!(punch.deadline(), None);
            tell(&mut punch, &mut [(2, &mut held)]);
            assert!(has_started(&mut held));
        }
    }

    /// Whatever would start one that was held back for a dial.
    #[test]
    fn no_punch_starts_without_the_proof() {
        let (small, great) = pair();
        type Change = fn(&mut Punch, PeerId);
        let changes: [Change; 3] = [
            |punch, _| punch.tick(Instant::now() + Duration::from_secs(60)),
            |punch, peer| fail(punch, 1, peer),
            |punch, peer| {
                assert!(comes_through(punch, 1, peer));
                close_one_of_several(punch, 1, peer);
            },
        ];
        for change in changes {
            let mut punch = punch(small);
            dial(&mut punch, 1, great, relayed());
            let mut held = dialled_by_anyone(&mut punch, 2, great);
            // That somebody else has proven itself is nothing to this one.
            punch.proven(PeerId::random());
            change(&mut punch, great);
            tell(&mut punch, &mut [(2, &mut held)]);
            assert!(!has_started(&mut held));
            punch.proven(great);
            punch.tick(Instant::now() + Duration::from_secs(60));
            tell(&mut punch, &mut [(2, &mut held)]);
            assert!(has_started(&mut held));
        }
    }

    /// The end that dialled would answer the punch of the other one with its addresses.
    #[test]
    fn the_end_that_dialled_does_nothing_before_the_proof() {
        // Only the smaller one leaves out a punch.
        let (peer, me) = pair();
        let mut punch = punch(me);
        let mut own = dialled(&mut punch, 1, peer);
        tell(&mut punch, &mut [(1, &mut own)]);
        assert!(own.held);
        punch.proven(peer);
        tell(&mut punch, &mut [(1, &mut own)]);
        assert!(!own.held);
        // On all that there are, and those that come later.
        assert!(!dialled(&mut punch, 2, peer).held);
        assert!(dialled(&mut punch, 3, PeerId::random()).held);

        // It has left the last network that the two shared.
        let mut handlers = [own, dialled_by_anyone(&mut punch, 4, peer)];
        assert!(handlers.iter().all(|handler| !handler.held));
        punch.retain_proven(|_| false);
        let [own, other] = &mut handlers;
        tell(&mut punch, &mut [(1, own), (2, &mut dummy()), (4, other)]);
        assert!(handlers.iter().all(|handler| handler.held));
        // The proof is good until the last connection ends.
        punch.proven(peer);
        close_one_of_several(&mut punch, 4, peer);
        assert!(!dialled(&mut punch, 5, peer).held);
        close(&mut punch, 5, peer);
        assert!(dialled(&mut punch, 6, peer).held);
    }

    fn dummy() -> Handler {
        dialled(&mut punch(PeerId::random()), 1, PeerId::random())
    }

    /// A direct connection comes up beside the others.
    fn direct(punch: &mut Punch, number: usize, peer: PeerId) {
        let endpoint = ConnectedPoint::Listener {
            local_addr: "/ip4/127.0.0.1/tcp/1".parse().unwrap(),
            send_back_addr: "/ip4/127.0.0.1/tcp/2".parse().unwrap(),
        };
        punch.on_swarm_event(FromSwarm::ConnectionEstablished(ConnectionEstablished {
            peer_id: peer,
            connection_id: id(number),
            endpoint: &endpoint,
            failed_addresses: &[],
            other_established: 1,
        }));
    }

    /// A machine that crashed and comes back dials anew, and the connection from before looks alive for
    /// the best part of a minute. The punch on that one is over: it has led to a direct link.
    #[test]
    fn a_relayed_connection_that_a_direct_one_has_followed_leaves_out_no_later_punch() {
        let (small, great) = pair();
        let mut punch = punch(small);
        punch.proven(great);
        let mut own = dialled(&mut punch, 1, great);
        // To somebody else.
        direct(&mut punch, 2, PeerId::random());
        let mut held = dialled_by(&mut punch, 3, great);
        assert!(held.held);
        direct(&mut punch, 4, great);
        // The one that met the punch under way stays left out.
        tell(&mut punch, &mut [(1, &mut own), (3, &mut held)]);
        assert!(held.held);
        assert!(!dialled_by(&mut punch, 5, great).held);
        // A dial since then is the beginning of another one.
        dial(&mut punch, 6, great, relayed());
        assert!(dialled_by(&mut punch, 7, great).held);
    }

    /// The later one is held back for a reason of its own. When that is gone, the old connection, which
    /// may be dead, is none either.
    #[test]
    fn a_punch_that_is_over_holds_back_no_later_one() {
        let (small, great) = pair();
        type Case = fn(&mut Punch, PeerId) -> Handler;
        let dial_fails: Case = |punch, peer| {
            dial(punch, 6, peer, relayed());
            let held = dialled_by(punch, 7, peer);
            assert!(held.held);
            fail(punch, 6, peer);
            held
        };
        let dial_hangs: Case = |punch, peer| {
            dial(punch, 6, peer, relayed());
            let held = dialled_by(punch, 7, peer);
            assert!(held.held);
            punch.tick(punch.deadline().expect("it is not held back for ever"));
            held
        };
        let proof_comes: Case = |punch, peer| {
            punch.retain_proven(|_| false);
            let held = dialled_by_anyone(punch, 7, peer);
            assert!(held.held);
            punch.proven(peer);
            held
        };
        for case in [dial_fails, dial_hangs, proof_comes] {
            // This end's own punch is over, or one that the peer's dial brought.
            for is_own in [true, false] {
                let mut punch = punch(small);
                punch.proven(great);
                let (mut old, mut left_out) = if is_own {
                    let own = dialled(&mut punch, 1, great);
                    (own, Some(dialled_by(&mut punch, 2, great)))
                } else {
                    (dialled_by(&mut punch, 1, great), None)
                };
                direct(&mut punch, 3, great);
                let mut held = case(&mut punch, great);
                let mut handlers = vec![(1, &mut old), (7, &mut held)];
                handlers.extend(left_out.as_mut().map(|left_out| (2, left_out)));
                tell(&mut punch, &mut handlers);
                assert!(has_started(&mut held));
                // It met the one that is over.
                assert!(!left_out.is_some_and(|mut left_out| has_started(&mut left_out)));
            }
        }
    }

    /// One that was not held back is one that has started.
    #[test]
    fn no_punch_starts_beside_one_that_started_at_once() {
        let (small, great) = pair();
        let mut punch = punch(small);
        punch.proven(great);
        let _own = dialled(&mut punch, 1, great);
        let mut left_out = dialled_by(&mut punch, 2, great);
        direct(&mut punch, 3, great);
        assert!(has_started(&mut dialled_by(&mut punch, 4, great)));
        // Now it is known to be dead.
        close_one_of_several(&mut punch, 1, great);
        punch.tick(Instant::now() + Duration::from_secs(60));
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(!has_started(&mut left_out));
        // Nor when that one has led to a direct connection.
        direct(&mut punch, 5, great);
        punch.tick(Instant::now() + Duration::from_secs(60));
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(!has_started(&mut left_out));

        // One that another behaviour refused has not started.
        let mut punch = Punch::new(small);
        dialled_by(&mut punch, 1, great);
        let from = relayed();
        punch.on_swarm_event(FromSwarm::ListenFailure(ListenFailure {
            local_addr: &from,
            send_back_addr: &from,
            error: &ListenError::Aborted,
            connection_id: id(1),
            peer_id: Some(great),
        }));
        dial(&mut punch, 2, great, relayed());
        let mut held = dialled_by(&mut punch, 3, great);
        fail(&mut punch, 2, great);
        tell(&mut punch, &mut [(3, &mut held)]);
        assert!(has_started(&mut held));
    }

    /// It dials for each network that the two share, and may get through at two relays.
    #[test]
    fn of_two_that_one_end_dialled_one_has_the_punch() {
        let (small, great) = pair();
        for (me, peer) in [(small, great), (great, small)] {
            let mut punch = Punch::new(me);
            let mut first = dialled_by(&mut punch, 1, peer);
            let mut second = dialled_by(&mut punch, 2, peer);
            assert!(has_started(&mut first));
            tell(&mut punch, &mut [(1, &mut first), (2, &mut second)]);
            punch.tick(Instant::now() + Duration::from_secs(60));
            assert!(!has_started(&mut second));
            close_one_of_several(&mut punch, 1, peer);
            tell(&mut punch, &mut [(2, &mut second)]);
            assert!(has_started(&mut second));
        }
    }

    #[test]
    fn a_dial_that_gave_no_relayed_connection_leaves_nothing_out() {
        let (small, great) = pair();
        let mut punch = punch(small);
        dial(&mut punch, 1, great, relayed());
        fail(&mut punch, 1, great);
        assert!(starts(&mut punch, great));
        let direct: Multiaddr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
        dial(&mut punch, 2, great, direct.clone());
        assert!(starts(&mut punch, great));
        dial(&mut punch, 3, great, relayed());
        punch
            .handle_established_outbound_connection(
                id(3),
                great,
                &direct,
                Endpoint::Dialer,
                PortUse::Reuse,
            )
            .unwrap();
        assert!(starts(&mut punch, great));
    }

    /// As a lookup dials: the addresses come from the behaviours, and this one is not told them.
    #[test]
    fn a_dial_without_addresses_counts_as_relayed_until_it_proves_direct() {
        let (small, great) = pair();
        let direct: Multiaddr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
        let mut punch = punch(small);
        let connected = |punch: &mut Punch, number, addr: &Multiaddr| {
            let (role, port) = (Endpoint::Dialer, PortUse::Reuse);
            let handler =
                punch.handle_established_outbound_connection(id(number), great, addr, role, port);
            handler.unwrap();
        };
        dial_on(&mut punch, 1, great, &[]);
        assert!(!starts(&mut punch, great));
        connected(&mut punch, 1, &relayed());
        assert!(!starts(&mut punch, great));

        let mut punch = Punch::new(small);
        dial_on(&mut punch, 2, great, &[]);
        connected(&mut punch, 2, &direct);
        assert!(starts(&mut punch, great));
        dial_on(&mut punch, 3, great, &[]);
        fail(&mut punch, 3, great);
        assert!(starts(&mut punch, great));
        assert!(punch.relayed.is_empty());
    }

    /// After a restart the first dial often goes to a relay that no longer has a reservation of the
    /// other end, whose own dial arrives meanwhile.
    #[test]
    fn a_punch_left_out_for_a_dial_that_fails_is_started_then() {
        let (small, great) = pair();
        let mut punch = punch(small);
        dial(&mut punch, 1, great, relayed());
        let mut left_out = dialled_by(&mut punch, 2, great);
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(!has_started(&mut left_out));
        // Somebody else's.
        fail(&mut punch, 9, PeerId::random());
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(!has_started(&mut left_out));
        fail(&mut punch, 1, great);
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(has_started(&mut left_out));
        // Once.
        fail(&mut punch, 1, great);
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(!has_started(&mut left_out));
    }

    /// The own dial of `number` has come through a relay. Whether it is taken.
    fn comes_through(punch: &mut Punch, number: usize, peer: PeerId) -> bool {
        let (role, port) = (Endpoint::Dialer, PortUse::Reuse);
        punch
            .handle_established_outbound_connection(id(number), peer, &relayed(), role, port)
            .is_ok()
    }

    /// The end of the dial is 10 s away if its address swallows what is sent there.
    #[test]
    fn a_punch_left_out_does_not_wait_long_for_a_dial_under_way() {
        let (small, great) = pair();
        let mut punch = punch(small);
        dial(&mut punch, 1, great, relayed());
        assert_eq!(punch.deadline(), None);
        let mut older = dialled_by(&mut punch, 2, great);
        let mut left_out = dialled_by(&mut punch, 3, great);
        let handlers = &mut [(2, &mut older), (3, &mut left_out)];
        // Both came up at about the same time.
        let due = punch.deadline().unwrap() + Duration::from_millis(100);
        assert!(due < Instant::now() + Duration::from_secs(1));
        punch.tick(due - Duration::from_millis(200));
        tell(&mut punch, handlers);
        assert_eq!(handlers.each_mut().map(|(_, h)| has_started(h)), [false; 2]);
        punch.tick(due);
        tell(&mut punch, handlers);
        let started = handlers.each_mut().map(|(_, h)| has_started(h));
        assert_eq!(started, [false, true]);

        // Nothing starts another one: not the time, nor the end of the dial, nor one more link.
        assert_eq!(punch.deadline(), None);
        let mut third = dialled_by(&mut punch, 4, great);
        fail(&mut punch, 1, great);
        punch.tick(due + Duration::from_secs(60));
        let handlers = &mut [(2, &mut older), (3, &mut left_out), (4, &mut third)];
        tell(&mut punch, handlers);
        let started = handlers.each_mut().map(|(_, h)| has_started(h));
        assert_eq!(started, [false, false, false]);
    }

    /// The other end starts a punch on it as soon as it is there.
    #[test]
    fn a_dial_that_comes_through_when_the_punch_has_started_is_refused() {
        let (small, great) = pair();
        for link_ends in [false, true] {
            let mut punch = punch(small);
            dial(&mut punch, 1, great, relayed());
            let mut left_out = dialled_by(&mut punch, 2, great);
            punch.tick(punch.deadline().unwrap());
            tell(&mut punch, &mut [(2, &mut left_out)]);
            assert!(has_started(&mut left_out));
            if link_ends {
                close(&mut punch, 2, great);
            }
            assert_eq!(comes_through(&mut punch, 1, great), link_ends);
            // One that was begun later is wanted for some other reason.
            dial(&mut punch, 3, great, relayed());
            assert!(comes_through(&mut punch, 3, great));
        }
    }

    #[test]
    fn a_dial_that_came_through_has_the_punch_for_good() {
        let (small, great) = pair();
        let mut punch = punch(small);
        dial(&mut punch, 1, great, relayed());
        let mut left_out = dialled_by(&mut punch, 2, great);
        assert!(comes_through(&mut punch, 1, great));
        assert_eq!(punch.deadline(), None);
        punch.tick(Instant::now() + Duration::from_secs(60));
        tell(&mut punch, &mut [(2, &mut left_out)]);
        assert!(!has_started(&mut left_out));
    }

    /// The punch that was started there comes to nothing.
    fn punch_fails(punch: &mut Punch, number: usize, peer: PeerId, handler: &mut Handler) {
        let error = StreamUpgradeError::Timeout;
        // Of the same type as the one that is meant, and says as little.
        let (_, info) = handler.listen_protocol().into_upgrade();
        let error = DialUpgradeError { info, error };
        handler.on_connection_event(ConnectionEvent::DialUpgradeError(error));
        let mut cx = Context::from_waker(noop_waker_ref());
        let Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(failure)) = handler.poll(&mut cx)
        else {
            panic!("it says that it failed");
        };
        punch.on_connection_handler_event(peer, id(number), failure);
    }

    /// What the book hears of since the last call.
    fn told(punch: &mut Punch) -> Vec<Event> {
        let mut cx = Context::from_waker(noop_waker_ref());
        let mut told = Vec::new();
        while let Poll::Ready(asked) = punch.poll(&mut cx) {
            let ToSwarm::GenerateEvent(event) = asked else {
                panic!("{asked:?}");
            };
            told.push(event);
        }
        told
    }

    /// The other end refuses a connection if it has started a punch on another one. The failure
    /// here can be known before the end of the connection is.
    #[test]
    fn a_punch_that_ends_with_its_connection_has_not_failed() {
        let (small, great) = pair();
        for refused in [false, true] {
            let mut punch = punch(great);
            let mut handler = dialled_by(&mut punch, 1, small);
            assert!(has_started(&mut handler));
            punch_fails(&mut punch, 1, small, &mut handler);
            // If the other end closes it later, that is for this failure.
            assert_eq!(told(&mut punch), [Event::Failing(small)]);
            let due = punch.deadline().unwrap();
            assert!(due < Instant::now() + Duration::from_secs(1));
            if refused {
                close(&mut punch, 1, small);
                assert_eq!(punch.deadline(), None);
            }
            punch.tick(due);
            let expected = if refused {
                vec![]
            } else {
                vec![Event::Failed(small)]
            };
            assert_eq!(told(&mut punch), expected);
            assert_eq!(punch.deadline(), None);
        }
    }

    #[test]
    fn a_punch_under_way_at_a_change_ends_in_a_result() {
        let (small, great) = pair();
        let mut punch = punch(small);
        let mut handler = dialled_by(&mut punch, 1, great);
        assert!(has_started(&mut handler));
        punch.attempts.insert(id(2));
        punch.offer(vec![direct_addr()]);
        // No second one beside it.
        assert_eq!(punch.deadline(), None);
        tell(&mut punch, &mut [(1, &mut handler)]);
        assert!(!has_started(&mut handler));
        fail(&mut punch, 2, great);
        assert_eq!(told(&mut punch), [Event::Failing(great)]);
        punch_fails(&mut punch, 1, great, &mut handler);
        assert_eq!(told(&mut punch), [Event::Failing(great)]);
        punch.tick(punch.deadline().unwrap());
        assert_eq!(told(&mut punch), [Event::Failed(great)]);
    }

    fn direct_addr() -> Multiaddr {
        "/ip4/127.0.0.1/tcp/1".parse().unwrap()
    }

    /// The library panics at the end of a direct connection that it was not asked about.
    #[test]
    fn a_direct_connection_from_before_a_change_may_end_after_it() {
        let peer = PeerId::random();
        let mut punch = punch(PeerId::random());
        let direct = direct_addr();
        let handler = punch.handle_established_inbound_connection(id(1), peer, &direct, &direct);
        handler.unwrap();
        let endpoint = ConnectedPoint::Listener {
            local_addr: direct.clone(),
            send_back_addr: direct,
        };
        punch.on_swarm_event(FromSwarm::ConnectionEstablished(ConnectionEstablished {
            peer_id: peer,
            connection_id: id(1),
            endpoint: &endpoint,
            failed_addresses: &[],
            other_established: 0,
        }));
        punch.offer(vec![direct_addr()]);
        punch.on_swarm_event(FromSwarm::ConnectionClosed(ConnectionClosed {
            peer_id: peer,
            connection_id: id(1),
            endpoint: &endpoint,
            cause: None,
            remaining_established: 0,
        }));
        assert_eq!(told(&mut punch), []);
    }

    #[test]
    fn a_punch_left_out_waits_for_the_last_dial_and_the_end_of_its_connection() {
        let (small, great) = pair();
        let mut punch = punch(small);
        dial(&mut punch, 1, great, relayed());
        dial(&mut punch, 2, great, relayed());
        let mut left_out = dialled_by(&mut punch, 3, great);
        fail(&mut punch, 1, great);
        let connected = punch.handle_established_outbound_connection(
            id(2),
            great,
            &relayed(),
            Endpoint::Dialer,
            PortUse::Reuse,
        );
        connected.unwrap();
        tell(&mut punch, &mut [(3, &mut left_out)]);
        // Two connections, and the other end has the punch on the other one.
        assert!(!has_started(&mut left_out));
        close_one_of_several(&mut punch, 2, great);
        tell(&mut punch, &mut [(3, &mut left_out)]);
        assert!(has_started(&mut left_out));
    }

    #[test]
    fn of_several_punches_left_out_one_is_started() {
        let (small, great) = pair();
        let mut punch = punch(small);
        dial(&mut punch, 1, great, relayed());
        let [mut a, mut b, mut c] = [2, 3, 4].map(|n| dialled_by(&mut punch, n, great));
        // One that is gone by then is not chosen.
        close_one_of_several(&mut punch, 4, great);
        fail(&mut punch, 1, great);
        let handlers = &mut [(2, &mut a), (3, &mut b), (4, &mut c)];
        tell(&mut punch, handlers);
        assert_eq!([a, b, c].each_mut().map(has_started), [false, true, false]);
    }

    #[test]
    fn a_failed_attempt_is_told_and_other_dials_are_not() {
        let peer = PeerId::random();
        let mut punch = punch(PeerId::random());
        let mut cx = Context::from_waker(noop_waker_ref());
        punch.attempts.extend([id(1), id(2)]);
        fail(&mut punch, 1, peer);
        fail(&mut punch, 3, peer);
        // This one works.
        let endpoint = ConnectedPoint::Dialer {
            address: "/ip4/127.0.0.1/tcp/1".parse().unwrap(),
            role_override: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        };
        punch.on_swarm_event(FromSwarm::ConnectionEstablished(ConnectionEstablished {
            peer_id: peer,
            connection_id: id(2),
            endpoint: &endpoint,
            failed_addresses: &[],
            other_established: 0,
        }));
        fail(&mut punch, 2, peer);
        let told = punch.poll(&mut cx);
        let Poll::Ready(ToSwarm::GenerateEvent(event)) = told else {
            panic!("{told:?}");
        };
        assert_eq!(event, Event::Failing(peer));
        assert!(punch.poll(&mut cx).is_pending());
    }
}
