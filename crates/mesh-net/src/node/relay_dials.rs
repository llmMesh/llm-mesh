//! Dials the relays that lead to others, and shares out what each of them does at a time.
//!
//! The library would dial them, but not while any other dial to the same relay is under way: it then
//! gives up the connection through that relay at once. Whoever names a relay at an address that says
//! nothing would keep all who are behind it out of reach.
//!
//! So each address of a relay has a dial of its own here, which goes on whatever becomes of those who
//! asked for it, and serves all who ask for the same. The library is asked for the connection through
//! the relay once there is one to the relay, by whichever dial, and has nothing left to dial.
//!
//! But for a moment only one dial goes to a relay at which this node is to reserve, for one connection
//! is all that there may be: a relay passes callers on over any that it has, and the library takes them
//! on the one that the reservation is on. Whoever wants the relay uses what that dial brings. An address
//! that says nothing can then cost [`ALONE_FOR`] and no more, see [`RelayDials::to_reserve`].
//!
//! It also gives up at once what goes beyond [`AT_ONCE`]. Here that waits for its turn. Turns go round
//! the peers, not the addresses, of which whoever names a peer can invent as many as they like.

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::channel::oneshot::{self, Canceled};
use futures::future::{BoxFuture, Either, select};
use futures::{FutureExt, StreamExt};
use libp2p::core::transport::{DialOpts, ListenerId, PortUse, TransportError, TransportEvent};
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::multiaddr::Protocol;
use libp2p::swarm::dial_opts::{self, PeerCondition};
use libp2p::swarm::dummy::ConnectionHandler;
use libp2p::swarm::{ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, ToSwarm};
use libp2p::{PeerId, Transport};

use super::swarm;

/// How many connections the library opens through one relay at a time. One counts until the relay has
/// answered, even if nobody wants it any more.
const AT_ONCE: usize = 10;
/// How many of these that somebody still wants may lead to the same peer.
const TO_ONE_PEER: usize = 2;
/// The same with those that nobody wants any more. More, for a dial that somebody else's answer has
/// ended is made again at once. But a peer that lets the relay wait is not to take them all.
const TO_ONE_PEER_IN_ALL: usize = 4;
/// For how long a relay at which this node is to reserve is dialled by one alone. A dial that succeeds
/// takes less, even over a slow line or if its first packet is lost, which is sent again after 1 s. And
/// whoever waited for one that does not has most of the 10 s left that a dial through a relay may take.
const ALONE_FOR: Duration = Duration::from_secs(3);

/// `peer` is to be reached through a relay.
struct Ask {
    relay: PeerId,
    addr: Multiaddr,
    peer: PeerId,
    /// Told when it is its turn, with the relay connected. Dropped if that is not reached at `addr`.
    turn: oneshot::Sender<Turn>,
}

#[cfg(test)]
thread_local! {
    /// How often this thread has looked at an ask.
    static LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Ask {
    /// Whoever goes through the asks begins with this.
    fn is_wanted(&self) -> bool {
        #[cfg(test)]
        LOOKED_AT.set(LOOKED_AT.get() + 1);
        !self.turn.is_canceled()
    }
}

enum Message {
    Ask(Ask),
    /// Nobody wants the connection any more that is being opened.
    Left(PeerId, Opening),
    /// It is open, or will not be.
    Over(PeerId, Opening),
}

/// A connection that is being opened through a relay.
#[derive(Clone, Copy, PartialEq)]
struct Opening {
    peer: PeerId,
    is_wanted: bool,
}

/// The right to have one connection opened. It ends when this is dropped.
struct Turn {
    relay: PeerId,
    opening: Opening,
    messages: UnboundedSender<Message>,
}

impl Turn {
    /// The library goes on, but for nobody.
    fn leave(&mut self) {
        let left = Message::Left(self.relay, self.opening);
        let _ = self.messages.unbounded_send(left);
        self.opening.is_wanted = false;
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // Nobody takes it once the swarm is gone.
        let over = Message::Over(self.relay, self.opening);
        let _ = self.messages.unbounded_send(over);
    }
}

/// The library's transport through relays, whose dials wait for the relay and for their turn.
pub(super) struct ThroughRelays<T> {
    inner: T,
    messages: UnboundedSender<Message>,
}

/// `inner` with what dials for it. That must be a part of the same swarm.
pub(super) fn new<T>(inner: T) -> (ThroughRelays<T>, RelayDials) {
    let (sender, messages) = unbounded();
    let dials = RelayDials {
        messages,
        sender: sender.clone(),
        relays: HashMap::new(),
        under_way: HashMap::new(),
        to_dial: VecDeque::new(),
        own: HashMap::new(),
        events: VecDeque::new(),
        changed: HashSet::new(),
        alone_for: ALONE_FOR,
    };
    let messages = sender;
    (ThroughRelays { inner, messages }, dials)
}

impl<T> Transport for ThroughRelays<T>
where
    T: Transport<
            Output: Send + 'static,
            Error: From<Canceled> + Send + 'static,
            Dial: Send + 'static,
        > + Unpin,
{
    type Output = T::Output;
    type Error = T::Error;
    type ListenerUpgrade = T::ListenerUpgrade;
    type Dial = BoxFuture<'static, Result<T::Output, T::Error>>;

    fn listen_on(
        &mut self,
        id: ListenerId,
        addr: Multiaddr,
    ) -> Result<(), TransportError<Self::Error>> {
        self.inner.listen_on(id, addr)
    }

    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.inner.remove_listener(id)
    }

    fn dial(
        &mut self,
        addr: Multiaddr,
        opts: DialOpts,
    ) -> Result<Self::Dial, TransportError<Self::Error>> {
        let route = route_of(&addr);
        // Does nothing before it is polled.
        let dial = self.inner.dial(addr, opts)?;
        let messages = self.messages.clone();
        let in_turn = async move {
            // The library also takes addresses that name the relay before its own address, not after
            // it. Nobody writes them so, and here they lead nowhere.
            let (relay, addr, peer) = route.ok_or(Canceled)?;
            let (turn, is_turn) = oneshot::channel();
            let ask = Ask {
                relay,
                addr,
                peer,
                turn,
            };
            // Nobody takes it once the swarm is gone. Then `turn` is dropped too.
            let _ = messages.unbounded_send(Message::Ask(ask));
            let mut turn = is_turn.await?;
            // By itself, for the library goes on with it when nobody waits any more.
            let (mut tell, end) = oneshot::channel();
            tokio::spawn(async move {
                match select(dial.boxed(), tell.cancellation()).await {
                    Either::Left((result, _)) => {
                        let _ = tell.send(result);
                    }
                    Either::Right(((), dial)) => {
                        turn.leave();
                        let _ = dial.await;
                    }
                }
                drop(turn);
            });
            end.await?
        };
        Ok(in_turn.boxed())
    }

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<TransportEvent<Self::ListenerUpgrade, Self::Error>> {
        Pin::new(&mut self.inner).poll(cx)
    }
}

/// The relay that `addr` goes through, where that is said to be, and whom it leads to.
fn route_of(addr: &Multiaddr) -> Option<(PeerId, Multiaddr, PeerId)> {
    let before = addr.iter();
    let before = before.take_while(|part| !matches!(part, Protocol::P2pCircuit));
    let before: Multiaddr = before.collect();
    let relay = swarm::peer_of(&before)?;
    Some((relay, swarm::without_peer(&before), swarm::peer_of(addr)?))
}

/// What there is to know of a relay, or of anyone else who is connected.
#[derive(Default)]
struct Relay {
    /// Those that go through no relay, and where each has reached it, in the order in which they came up.
    /// The library uses the first, for a reservation and for whoever is reached through it.
    connections: Vec<(ConnectionId, Multiaddr)>,
    /// Where it is being dialled, or about to be. While it is not connected, that is wherever somebody
    /// waits for it.
    dials: HashSet<Multiaddr>,
    /// Those who wait, for it to be connected or for their turn, in the order in which they came.
    asks: Vec<Ask>,
    /// No more than [`AT_ONCE`].
    opening: Vec<Opening>,
    /// The peers that had their turn in this round. It lasts until all who may have one had it.
    had_turn: HashSet<PeerId>,
}

impl Relay {
    fn is_connected(&self) -> bool {
        !self.connections.is_empty()
    }

    /// Nothing is left to know.
    fn is_over(&self) -> bool {
        !self.is_connected()
            && self.dials.is_empty()
            && self.asks.is_empty()
            && self.opening.is_empty()
    }

    /// Whether a connection to `peer` may be opened now.
    fn has_room_for(&self, peer: PeerId) -> bool {
        let to_peer = self.opening.iter().filter(|opening| opening.peer == peer);
        let wanted = to_peer.clone().filter(|opening| opening.is_wanted);
        self.is_connected()
            && self.opening.len() < AT_ONCE
            && wanted.count() < TO_ONE_PEER
            && to_peer.count() < TO_ONE_PEER_IN_ALL
    }

    /// Takes out whose turn it is, if anybody may begin.
    ///
    /// In a round each peer has one, however many of its asks wait. Those who know where the relay is
    /// come first in it.
    fn next(&mut self) -> Option<Ask> {
        if !self.is_connected() || self.opening.len() >= AT_ONCE {
            return None;
        }
        self.asks.retain(Ask::is_wanted);
        let asks = self.asks.iter().enumerate();
        let may_begin = asks.filter(|(_, ask)| self.has_room_for(ask.peer));
        let first = may_begin.map(|(index, ask)| {
            let is_there = self.connections.iter().any(|(_, addr)| *addr == ask.addr);
            (self.had_turn.contains(&ask.peer), !is_there, index)
        });
        let first = first.min();
        if first.is_none_or(|(had_turn, ..)| had_turn) {
            self.had_turn = HashSet::new();
        }
        let (_, _, index) = first?;
        let ask = self.asks.remove(index);
        self.had_turn.insert(ask.peer);
        Some(ask)
    }
}

pub(super) struct RelayDials {
    messages: UnboundedReceiver<Message>,
    sender: UnboundedSender<Message>,
    relays: HashMap<PeerId, Relay>,
    /// All dials to somebody, whoever made them, with the address if there is just one. Of those made
    /// here there are no more than relayed addresses in the dials to others of the last seconds, for each
    /// of them asks once.
    under_way: HashMap<ConnectionId, (PeerId, Option<Multiaddr>)>,
    /// Those that are about to be made here.
    to_dial: VecDeque<(PeerId, Multiaddr)>,
    /// The relays at which this node is to reserve and that nobody else is to dial now.
    own: HashMap<PeerId, Own>,
    events: VecDeque<Event>,
    /// The relays at which somebody may begin now, or of which nothing may be left to know. Only
    /// these are looked at, for the swarm polls far more often than anything changes here.
    changed: HashSet<PeerId>,
    /// [`ALONE_FOR`], but for some tests.
    alone_for: Duration,
}

/// A dial to a relay to reserve there.
struct Own {
    id: ConnectionId,
    /// Then everybody may dial.
    until: Instant,
    /// It is to begin once those that were under way before it have failed.
    waits: Option<dial_opts::DialOpts>,
}

#[derive(Debug)]
pub(super) enum Event {
    /// One of [`RelayDials::to_reserve`] is to begin now, if it is still wanted.
    Begin(dial_opts::DialOpts),
    /// [`RelayDials::is_kept_from`] holds no longer for this relay, which is not connected.
    Free(PeerId),
}

impl RelayDials {
    #[cfg(test)]
    pub(super) fn with_alone_for(mut self, alone_for: Duration) -> Self {
        self.alone_for = alone_for;
        self
    }

    /// `relay` is to be dialled at `addr` for a reservation. Returns the dial if it is to begin now. Else
    /// one to that relay is under way already, and [`Event::Begin`] gives this one unless that connects.
    pub(super) fn to_reserve(
        &mut self,
        relay: PeerId,
        addr: Multiaddr,
        now: Instant,
    ) -> (ConnectionId, Option<dial_opts::DialOpts>) {
        let options = to_relay(relay, addr);
        let id = options.connection_id();
        let (waits, begins) = if self.is_dialled(relay) {
            (Some(options), None)
        } else {
            (None, Some(options))
        };
        let until = now + self.alone_for;
        self.own.insert(relay, Own { id, until, waits });
        (id, begins)
    }

    /// Whether `relay` is not to be dialled now unless to reserve there. [`Event::Free`] tells when that is
    /// over, if it does not connect.
    pub(super) fn is_kept_from(&self, relay: &PeerId) -> bool {
        self.own.contains_key(relay)
    }

    /// The connections to `relay` that are one too many. Nothing goes through them, nor will: see
    /// [`Relay::connections`].
    pub(super) fn extra(&self, relay: PeerId) -> impl Iterator<Item = ConnectionId> {
        let connections = self.relays.get(&relay).map(|relay| &relay.connections);
        connections.into_iter().flatten().skip(1).map(|(id, _)| *id)
    }

    /// To be called after every event, and at [`Self::deadline`].
    pub(super) fn tick(&mut self, now: Instant) {
        let over = self.own.iter().filter(|(_, own)| own.until <= now);
        for relay in over.map(|(relay, _)| *relay).collect::<Vec<_>>() {
            self.free(relay);
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.own.values().map(|own| own.until).min()
    }

    fn is_dialled(&self, relay: PeerId) -> bool {
        self.under_way.values().any(|(peer, _)| *peer == relay)
    }

    /// Everybody may dial `relay` from now on.
    fn free(&mut self, relay: PeerId) {
        let Some(own) = self.own.remove(&relay) else {
            return;
        };
        self.events.extend(own.waits.map(Event::Begin));
        self.events.push_back(Event::Free(relay));
        self.dial_for_asks(relay);
    }

    /// Those who wait for `id`, which is not connected, need a dial.
    fn dial_for_asks(&mut self, id: PeerId) {
        let Some(relay) = self.relays.get_mut(&id) else {
            return;
        };
        relay.asks.retain(Ask::is_wanted);
        if !relay.is_connected() && !self.own.contains_key(&id) {
            for ask in &relay.asks {
                if relay.dials.insert(ask.addr.clone()) {
                    self.to_dial.push_back((id, ask.addr.clone()));
                }
            }
        }
        self.changed.insert(id);
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Ask(ask) => self.ask(ask),
            Message::Left(relay, opening) => self.opening_changed(relay, opening, true),
            Message::Over(relay, opening) => self.opening_changed(relay, opening, false),
        }
    }

    fn ask(&mut self, ask: Ask) {
        if !ask.is_wanted() {
            return;
        }
        let relay = self.relays.entry(ask.relay).or_default();
        if relay.has_room_for(ask.peer) {
            self.changed.insert(ask.relay);
        } else if !relay.is_connected()
            && !self.own.contains_key(&ask.relay)
            && relay.dials.insert(ask.addr.clone())
        {
            self.to_dial.push_back((ask.relay, ask.addr.clone()));
        }
        relay.asks.push(ask);
    }

    /// `opening` is wanted no longer, but goes on, or is over.
    fn opening_changed(&mut self, id: PeerId, opening: Opening, goes_on: bool) {
        let Some(relay) = self.relays.get_mut(&id) else {
            return;
        };
        if let Some(index) = relay.opening.iter().position(|other| *other == opening) {
            if goes_on {
                relay.opening[index].is_wanted = false;
            } else {
                relay.opening.swap_remove(index);
            }
        }
        self.changed.insert(id);
    }

    /// Lets those begin whose turn it is at a relay that has changed.
    fn give_turns(&mut self, id: PeerId) {
        let Some(relay) = self.relays.get_mut(&id) else {
            return;
        };
        while let Some(ask) = relay.next() {
            let opening = Opening {
                peer: ask.peer,
                is_wanted: true,
            };
            relay.opening.push(opening);
            let turn = Turn {
                relay: id,
                opening,
                messages: self.sender.clone(),
            };
            let _ = ask.turn.send(turn);
        }
        if relay.is_over() {
            self.relays.remove(&id);
        }
    }

    fn next_dial(&mut self) -> Option<dial_opts::DialOpts> {
        while let Some((id, addr)) = self.to_dial.pop_front() {
            if let Some(relay) = self.relays.get_mut(&id)
                && (relay.is_connected() || self.own.contains_key(&id))
            {
                relay.dials.remove(&addr);
                continue;
            }
            let options = to_relay(id, addr.clone());
            let dial = (id, Some(addr));
            self.under_way.insert(options.connection_id(), dial);
            return Some(options);
        }
        None
    }

    /// Somebody dials `peer`.
    fn dial_begun(&mut self, id: ConnectionId, peer: PeerId, addrs: &[Multiaddr]) {
        if self.under_way.contains_key(&id) {
            return;
        }
        let addr = match addrs {
            [only] => Some(swarm::without_peer(only)),
            _ => None,
        };
        if let Some(addr) = &addr {
            let relay = self.relays.entry(peer).or_default();
            if !relay.dials.insert(addr.clone()) {
                // Those who wait for the relay there have this one now.
                self.to_dial.retain(|(id, at)| (id, at) != (&peer, addr));
            }
        }
        self.under_way.insert(id, (peer, addr));
    }

    /// Returns whom the dial was to, and the address if there was just one.
    fn dial_ended(&mut self, id: ConnectionId) -> Option<(PeerId, Option<Multiaddr>)> {
        let (relay, addr) = self.under_way.remove(&id)?;
        if let Some(addr) = &addr
            && let Some(relay) = self.relays.get_mut(&relay)
        {
            relay.dials.remove(addr);
        }
        Some((relay, addr))
    }

    fn connected(&mut self, id: ConnectionId, peer: PeerId, addr: &Multiaddr) {
        self.dial_ended(id);
        let relay = self.relays.entry(peer).or_default();
        relay.connections.push((id, swarm::without_peer(addr)));
        self.changed.insert(peer);
        // Only the node knows whether this connection will do.
        let own = self.own.remove(&peer);
        let waits = own.and_then(|own| own.waits);
        self.events.extend(waits.map(Event::Begin));
    }

    fn disconnected(&mut self, id: ConnectionId, peer: PeerId) {
        let Some(relay) = self.relays.get_mut(&peer) else {
            return;
        };
        let before = relay.connections.len();
        relay.connections.retain(|(open, _)| *open != id);
        if relay.connections.len() < before && !relay.is_connected() {
            self.dial_for_asks(peer);
        }
    }

    fn dial_failed(&mut self, id: ConnectionId) {
        let Some((peer, addr)) = self.dial_ended(id) else {
            return;
        };
        if let Some(addr) = addr
            && let Some(relay) = self.relays.get_mut(&peer)
            && !relay.is_connected()
        {
            relay.asks.retain(|ask| ask.is_wanted() && ask.addr != addr);
        }
        self.changed.insert(peer);
        let Some(own) = self.own.get(&peer) else {
            return;
        };
        if own.id == id {
            self.free(peer);
        } else if !self.is_dialled(peer) {
            let own = self.own.get_mut(&peer);
            let waits = own.and_then(|own| own.waits.take());
            self.events.extend(waits.map(Event::Begin));
        }
    }
}

/// A dial only there: if somebody else answered at another address, that would end it.
fn to_relay(relay: PeerId, addr: Multiaddr) -> dial_opts::DialOpts {
    dial_opts::DialOpts::peer_id(relay)
        .condition(PeerCondition::Always)
        .addresses(vec![addr])
        .build()
}

impl NetworkBehaviour for RelayDials {
    type ConnectionHandler = ConnectionHandler;
    type ToSwarm = Event;

    fn handle_pending_outbound_connection(
        &mut self,
        id: ConnectionId,
        peer: Option<PeerId>,
        addrs: &[Multiaddr],
        _: Endpoint,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        if let Some(peer) = peer {
            self.dial_begun(id, peer, addrs);
        }
        Ok(Vec::new())
    }

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<ConnectionHandler, ConnectionDenied> {
        Ok(ConnectionHandler)
    }

    fn handle_established_outbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> Result<ConnectionHandler, ConnectionDenied> {
        Ok(ConnectionHandler)
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match event {
            FromSwarm::ConnectionEstablished(event) if event.endpoint.is_relayed() => {
                self.dial_ended(event.connection_id);
                self.changed.insert(event.peer_id);
            }
            FromSwarm::ConnectionEstablished(event) => {
                let addr = event.endpoint.get_remote_address();
                self.connected(event.connection_id, event.peer_id, addr);
            }
            FromSwarm::ConnectionClosed(event) => {
                self.disconnected(event.connection_id, event.peer_id);
            }
            FromSwarm::DialFailure(event) => {
                self.dial_failed(event.connection_id);
            }
            _ => {}
        }
    }

    fn on_connection_handler_event(&mut self, _: PeerId, _: ConnectionId, event: Infallible) {
        match event {}
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<ToSwarm<Event, Infallible>> {
        // What else changes here comes between two polls of the swarm, so there is nobody to wake.
        while let Poll::Ready(Some(message)) = self.messages.poll_next_unpin(cx) {
            self.take(message);
        }
        for relay in std::mem::take(&mut self.changed) {
            self.give_turns(relay);
        }
        // Before the dials: one that begins now may do for those who wait.
        if let Some(event) = self.events.pop_front() {
            return Poll::Ready(ToSwarm::GenerateEvent(event));
        }
        match self.next_dial() {
            Some(opts) => Poll::Ready(ToSwarm::Dial { opts }),
            None => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures::future::Pending;
    use futures::task::noop_waker_ref;
    use libp2p::core::ConnectedPoint;
    use libp2p::swarm::behaviour::{ConnectionClosed, ConnectionEstablished, DialFailure};
    use libp2p::swarm::{ConnectionError, DialError};
    use tokio::task::{JoinHandle, yield_now};

    use super::*;

    const ONE: &str = "/ip4/82.64.1.1/tcp/1";
    const OTHER: &str = "/ip4/82.64.1.1/tcp/2";
    /// So many machines that may not exist are dialled for one network at a time, each at so many
    /// addresses.
    const LIARS: usize = 64;
    const ADDRS: usize = 8;

    type Waits = oneshot::Receiver<Turn>;

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    fn peers<const N: usize>() -> [PeerId; N] {
        std::array::from_fn(|_| PeerId::random())
    }

    fn dialled(at: &str) -> ConnectedPoint {
        ConnectedPoint::Dialer {
            address: addr(at),
            role_override: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        }
    }

    /// The library counts its own from 1.
    fn not_dialled_here(id: usize) -> ConnectionId {
        ConnectionId::new_unchecked(usize::MAX - id)
    }

    /// What dials the relays of a transport that nobody else asks.
    struct Bench(RelayDials);

    impl Bench {
        fn new() -> Self {
            Self(new(()).1)
        }

        /// `peer` is to be reached through `relay`, which is said to be there.
        fn ask(&mut self, relay: PeerId, at: &str, peer: PeerId) -> Waits {
            let (turn, is_turn) = oneshot::channel();
            let addr = addr(at);
            let ask = Ask {
                relay,
                addr,
                peer,
                turn,
            };
            self.0.sender.unbounded_send(Message::Ask(ask)).unwrap();
            is_turn
        }

        /// The dials that are made now, or that the node is to make.
        fn dials(&mut self) -> Vec<ConnectionId> {
            let mut dials = Vec::new();
            let cx = &mut Context::from_waker(noop_waker_ref());
            while let Poll::Ready(action) = self.0.poll(cx) {
                match action {
                    ToSwarm::Dial { opts } | ToSwarm::GenerateEvent(Event::Begin(opts)) => {
                        dials.push(opts.connection_id());
                    }
                    ToSwarm::GenerateEvent(Event::Free(_)) => {}
                    _ => panic!("{action:?}"),
                }
            }
            dials
        }

        /// `relay` is to be dialled to reserve there, which begins now if nobody else dials it.
        fn reserve(&mut self, relay: PeerId, at: &str, now: Instant) -> (ConnectionId, bool) {
            let (id, begins) = self.0.to_reserve(relay, addr(at), now);
            if begins.is_some() {
                self.others_dial(id, relay, &[at]);
            }
            (id, begins.is_some())
        }

        /// A dial that is not made here.
        fn others_dial(&mut self, id: ConnectionId, relay: PeerId, at: &[&str]) {
            let at: Vec<_> = at.iter().map(|at| addr(at)).collect();
            let begun =
                self.0
                    .handle_pending_outbound_connection(id, Some(relay), &at, Endpoint::Dialer);
            begun.unwrap();
        }

        fn dial_fails(&mut self, dial: ConnectionId) {
            self.0.on_swarm_event(FromSwarm::DialFailure(DialFailure {
                peer_id: None,
                error: &DialError::Aborted,
                connection_id: dial,
            }));
        }

        /// The swarm has the relay's name in the address that it dialled.
        fn connects(&mut self, id: ConnectionId, relay: PeerId, at: &str) {
            let endpoint = &dialled(&format!("{at}/p2p/{relay}"));
            let event = ConnectionEstablished {
                peer_id: relay,
                connection_id: id,
                endpoint,
                failed_addresses: &[],
                other_established: 0,
            };
            self.0
                .on_swarm_event(FromSwarm::ConnectionEstablished(event));
        }

        fn disconnects(&mut self, id: ConnectionId, relay: PeerId) {
            let event = ConnectionClosed {
                peer_id: relay,
                connection_id: id,
                endpoint: &dialled(ONE),
                cause: None::<&ConnectionError>,
                remaining_established: 0,
            };
            self.0.on_swarm_event(FromSwarm::ConnectionClosed(event));
        }

        /// Nothing is kept of anybody.
        fn is_empty(&self) -> bool {
            self.0.relays.is_empty() && self.0.under_way.is_empty() && self.0.to_dial.is_empty()
        }
    }

    /// Whether whoever waits may begin, still waits, or is told that it is over.
    fn state(waits: &mut Waits) -> Result<Option<Turn>, Canceled> {
        waits.try_recv()
    }

    fn still_waits(waits: &mut Waits) -> bool {
        matches!(state(waits), Ok(None))
    }

    /// The turns that were given since the last time.
    fn turns<'a>(waiting: impl IntoIterator<Item = &'a mut Waits>) -> Vec<Turn> {
        let turns = waiting.into_iter().filter_map(|waits| state(waits).ok());
        turns.flatten().collect()
    }

    #[test]
    fn a_relay_is_dialled_once_at_each_address() {
        let mut bench = Bench::new();
        let [relay, another, peer, friend] = peers();
        let gone = bench.ask(relay, ONE, peer);
        assert_eq!(bench.dials().len(), 1);
        // The dial goes on without the one that asked first, for all who ask for the same.
        drop(gone);
        let mut waiting = [peer, peer, friend].map(|peer| bench.ask(relay, ONE, peer));
        assert_eq!(bench.dials(), []);
        assert!(waiting.iter_mut().all(still_waits));
        let _others = [(relay, OTHER), (another, ONE)].map(|(relay, at)| {
            let waits = bench.ask(relay, at, peer);
            assert_eq!(bench.dials().len(), 1);
            waits
        });
    }

    #[test]
    fn a_dial_that_fails_ends_no_other() {
        let mut bench = Bench::new();
        let [relay, peer] = peers();
        let mut at_one = bench.ask(relay, ONE, peer);
        let mut at_other = bench.ask(relay, OTHER, peer);
        let dials = bench.dials();
        bench.dial_fails(dials[0]);
        assert_eq!(bench.dials(), []);
        assert!(state(&mut at_one).is_err());
        assert!(still_waits(&mut at_other));
        // The next who asks has a dial again.
        let mut at_one = bench.ask(relay, ONE, peer);
        let again = bench.dials();
        assert_eq!(again.len(), 1);
        // Both may begin, wherever the relay was reached, and nobody needs a dial any more.
        bench.connects(dials[1], relay, OTHER);
        assert_eq!(bench.dials(), []);
        assert_eq!(turns([&mut at_one, &mut at_other]).len(), 2);
        bench.dial_fails(again[0]);
        // Until it is connected no longer.
        bench.disconnects(dials[1], relay);
        let waits = bench.ask(relay, ONE, peer);
        let dials = bench.dials();
        assert_eq!(dials.len(), 1);
        drop(waits);
        bench.dial_fails(dials[0]);
        assert_eq!(bench.dials(), []);
        assert!(bench.is_empty());
    }

    #[test]
    fn while_a_relay_is_dialled_to_reserve_there_nobody_else_dials_it() {
        let mut bench = Bench::new();
        let [relay, another, peer] = peers();
        let now = Instant::now();
        // This one was asked for, but not begun.
        let mut waiting = vec![bench.ask(relay, OTHER, peer)];
        let cx = &mut Context::from_waker(noop_waker_ref());
        while let Poll::Ready(Some(message)) = bench.0.messages.poll_next_unpin(cx) {
            bench.0.take(message);
        }
        let (own, begins) = bench.reserve(relay, ONE, now);
        assert!(begins);
        waiting.extend([ONE, OTHER].map(|at| bench.ask(relay, at, peer)));
        assert_eq!(bench.dials(), []);
        assert!(bench.0.is_kept_from(&relay) && !bench.0.is_kept_from(&another));
        // Those who want another relay do not wait.
        let _waits = bench.ask(another, ONE, peer);
        assert_eq!(bench.dials().len(), 1);
        bench.0.tick(now + ALONE_FOR - Duration::from_millis(1));
        assert_eq!(bench.dials(), []);
        // All use what it brings.
        bench.connects(own, relay, ONE);
        assert_eq!(bench.dials(), []);
        assert_eq!(turns(&mut waiting).len(), TO_ONE_PEER);
        assert!(!bench.0.is_kept_from(&relay));
        assert_eq!(bench.0.deadline(), None);
        bench.disconnects(own, relay);
        assert_eq!(bench.dials().len(), 1);
    }

    #[test]
    fn a_dial_to_reserve_that_fails_or_is_silent_holds_up_the_others_no_longer() {
        for fails in [true, false] {
            let mut bench = Bench::new();
            let [relay, peer] = peers();
            let now = Instant::now();
            let (own, _) = bench.reserve(relay, ONE, now);
            let mut there = bench.ask(relay, ONE, peer);
            let mut elsewhere = bench.ask(relay, OTHER, peer);
            assert_eq!(bench.dials(), []);
            if fails {
                bench.dial_fails(own);
            } else {
                assert_eq!(bench.0.deadline(), Some(now + ALONE_FOR));
                bench.0.tick(now + ALONE_FOR);
            }
            // Where it was silent there is no other dial.
            let dials = bench.dials();
            assert_eq!(dials.len(), 1);
            assert_eq!(state(&mut there).is_err(), fails);
            assert!(still_waits(&mut elsewhere));
            bench.connects(dials[0], relay, OTHER);
            assert_eq!(bench.dials(), []);
            assert_eq!(turns([&mut elsewhere]).len(), 1);
            if !fails {
                bench.dial_fails(own);
            }
            drop(there);
            bench.disconnects(dials[0], relay);
            assert_eq!(bench.dials(), []);
            assert!(bench.is_empty());
        }
    }

    /// As when a relay is lost: those who were behind it are dialled at once.
    #[test]
    fn a_dial_to_reserve_waits_for_one_that_somebody_else_has_under_way() {
        let begun = || {
            let mut bench = Bench::new();
            let [relay, peer] = peers();
            let now = Instant::now();
            let waits = bench.ask(relay, OTHER, peer);
            let mut others = bench.dials();
            others.push(not_dialled_here(1));
            bench.others_dial(others[1], relay, &[ONE, OTHER]);
            let (own, begins) = bench.reserve(relay, ONE, now);
            assert!(!begins);
            assert_eq!(bench.dials(), []);
            (bench, relay, waits, others, own, now)
        };
        // One of them connects. The node decides whether that will do.
        let (mut bench, relay, mut waits, others, own, _) = begun();
        bench.connects(others[1], relay, ONE);
        assert_eq!(bench.dials(), [own]);
        assert_eq!(turns([&mut waits]).len(), 1);
        // All fail.
        let (mut bench, relay, _, others, own, now) = begun();
        bench.dial_fails(others[0]);
        assert_eq!(bench.dials(), []);
        bench.dial_fails(others[1]);
        assert_eq!(bench.dials(), [own]);
        bench.others_dial(own, relay, &[ONE]);
        assert!(bench.0.is_kept_from(&relay));
        bench.0.tick(now + ALONE_FOR);
        assert!(!bench.0.is_kept_from(&relay));
        // They say nothing. Whoever asks for the same address meanwhile has this dial.
        let (mut bench, relay, _waits, _, own, now) = begun();
        let peer = PeerId::random();
        let mut asks = [ONE, OTHER].map(|at| bench.ask(relay, at, peer));
        assert_eq!(bench.dials(), []);
        bench.0.tick(now + ALONE_FOR);
        let cx = &mut Context::from_waker(noop_waker_ref());
        let Poll::Ready(ToSwarm::GenerateEvent(Event::Begin(options))) = bench.0.poll(cx) else {
            panic!("it begins first");
        };
        assert_eq!(options.connection_id(), own);
        bench.others_dial(own, relay, &[ONE]);
        assert_eq!(bench.dials(), []);
        assert!(asks.iter_mut().all(still_waits));
    }

    #[test]
    fn nothing_is_kept_of_a_dial_through_a_relay_that_is_over() {
        for connects in [true, false] {
            let mut bench = Bench::new();
            let [relay, friend] = peers();
            let id = not_dialled_here(1);
            let through = format!("{ONE}/p2p/{relay}/p2p-circuit");
            bench.others_dial(id, friend, &[&through]);
            assert!(!bench.is_empty());
            if connects {
                bench.connects(id, friend, &through);
            } else {
                bench.dial_fails(id);
            }
            assert_eq!(bench.dials(), []);
            assert!(bench.is_empty());
        }
    }

    #[test]
    fn the_first_connection_is_the_one_that_is_not_too_many() {
        let mut bench = Bench::new();
        let relay = PeerId::random();
        // The order in which they were begun is another.
        let ids = [2, 3, 1].map(not_dialled_here);
        let extra = |bench: &Bench| bench.0.extra(relay).collect::<Vec<_>>();
        assert_eq!(extra(&bench), []);
        for id in ids {
            bench.connects(id, relay, ONE);
        }
        assert_eq!(extra(&bench), ids[1..]);
        bench.disconnects(ids[0], relay);
        assert_eq!(extra(&bench), ids[2..]);
        bench.disconnects(ids[1], relay);
        assert_eq!(extra(&bench), []);
    }

    #[test]
    fn whoever_waits_for_a_turn_has_a_dial_again_when_the_relay_is_gone() {
        let mut bench = Bench::new();
        let [relay, peer] = peers();
        let [first, second] = [1, 2].map(not_dialled_here);
        bench.connects(first, relay, ONE);
        bench.connects(second, relay, OTHER);
        let mut begun = [ONE; 2].map(|at| bench.ask(relay, at, peer));
        let mut waiting = [ONE, ONE, OTHER].map(|at| bench.ask(relay, at, peer));
        assert_eq!(bench.dials(), []);
        let begun = turns(&mut begun);
        assert_eq!(begun.len(), 2);
        bench.disconnects(first, relay);
        assert_eq!(bench.dials(), []);
        // One for each address, and if one is under way already, no other.
        bench.disconnects(second, relay);
        let dials = bench.dials();
        assert_eq!(dials.len(), 2);
        bench.connects(first, relay, ONE);
        bench.disconnects(first, relay);
        assert_eq!(bench.dials(), []);
        assert!(waiting.iter_mut().all(still_waits));
        bench.connects(dials[0], relay, ONE);
        assert_eq!(bench.dials(), []);
        drop(begun);
        assert_eq!(bench.dials(), []);
        assert_eq!(turns(&mut waiting).len(), 2);
    }

    #[test]
    fn a_relay_that_connects_before_it_is_dialled_needs_no_dial() {
        let mut bench = Bench::new();
        let [relay, another, peer] = peers();
        let id = not_dialled_here(1);
        let mut waiting = [another, relay].map(|relay| bench.ask(relay, ONE, peer));
        let cx = &mut Context::from_waker(noop_waker_ref());
        assert!(bench.0.poll(cx).is_ready());
        bench.connects(id, relay, ONE);
        assert_eq!(bench.dials(), []);
        assert_eq!(turns(&mut waiting).len(), 1);
        bench.disconnects(id, relay);
        let _waits = bench.ask(relay, ONE, peer);
        assert_eq!(bench.dials().len(), 1);
    }

    #[test]
    fn what_is_more_than_the_library_opens_waits_for_its_turn() {
        let mut bench = Bench::new();
        let [relay, liar, friend] = peers();
        let id = not_dialled_here(1);
        bench.connects(id, relay, ONE);
        // One peer does not take the turns of the others.
        let mut to_liar = [ONE; ADDRS].map(|at| bench.ask(relay, at, liar));
        assert_eq!(bench.dials(), []);
        let mut liars = turns(&mut to_liar);
        assert_eq!(liars.len(), TO_ONE_PEER);
        let mut to_others = peers::<AT_ONCE>().map(|peer| bench.ask(relay, ONE, peer));
        assert_eq!(bench.dials(), []);
        let others = turns(&mut to_others);
        assert_eq!(others.len(), AT_ONCE - TO_ONE_PEER);
        let mut to_friend = bench.ask(relay, ONE, friend);
        assert_eq!(bench.dials(), []);
        assert!(still_waits(&mut to_friend));
        // Those that nobody waits for are passed over.
        drop((to_others, to_liar));
        liars.pop();
        assert_eq!(bench.dials(), []);
        assert_eq!(turns([&mut to_friend]).len(), 1);
        drop((liars, others));
        assert_eq!(bench.dials(), []);
        assert!(bench.0.relays[&relay].had_turn.is_empty());
        bench.disconnects(id, relay);
        assert_eq!(bench.dials(), []);
        assert!(bench.is_empty());
    }

    /// In which round of turns a friend has its own, after machines that are each said to be behind
    /// the same relay at all of `lies`, and that ask again if they are `eager`. The relay is connected
    /// at `ONE`, before they ask or after it.
    fn round_of_a_friend(at: &str, lies: &[&str], eager: bool, is_connected: bool) -> usize {
        let mut bench = Bench::new();
        let [relay, friend] = peers();
        let id = not_dialled_here(1);
        if is_connected {
            bench.connects(id, relay, ONE);
        }
        let liars = peers::<LIARS>().into_iter();
        let asks = liars.flat_map(|liar| lies.iter().map(move |at| (liar, *at)));
        let asks = asks.collect::<Vec<_>>().into_iter();
        let mut lies: Vec<_> = asks.map(|(liar, at)| bench.ask(relay, at, liar)).collect();
        let mut to_friend = bench.ask(relay, at, friend);
        if !is_connected {
            bench.dials();
            bench.connects(id, relay, ONE);
        }
        for round in 1..1000 {
            assert_eq!(bench.dials(), []);
            if !still_waits(&mut to_friend) {
                return round;
            }
            let given = turns(&mut lies);
            assert_eq!(given.len(), AT_ONCE);
            if eager {
                let again = given
                    .iter()
                    .map(|turn| bench.ask(relay, ONE, turn.opening.peer));
                let again: Vec<_> = again.collect();
                lies.extend(again);
            }
        }
        panic!("no turn");
    }

    #[test]
    fn a_friend_does_not_wait_for_all_addresses_that_others_are_given() {
        let everybody = (LIARS + 1).div_ceil(AT_ONCE);
        let both = [OTHER, OTHER, ONE, OTHER, ONE, OTHER, OTHER, OTHER];
        for is_connected in [false, true] {
            let round = |at, lies: &[&str], eager| round_of_a_friend(at, lies, eager, is_connected);
            // Those that are named where the relay is come first.
            assert_eq!(round(ONE, &[OTHER; ADDRS], false), 1);
            // A liar can say so too. Then nobody has a second turn before everybody had one.
            for lies in [&[ONE; ADDRS], &both] {
                for at in [ONE, OTHER] {
                    let round = round(at, lies, false);
                    assert!(round <= everybody, "{round}");
                }
            }
            // Not even whoever is done with the first.
            for at in [ONE, OTHER] {
                let round = round(at, &[ONE], true);
                assert!(round <= everybody, "{round}");
            }
        }
    }

    #[test]
    fn asks_cost_no_more_than_their_number() {
        const ASKS: usize = 1024;
        let mut bench = Bench::new();
        let relay = PeerId::random();
        let looked_at = |bench: &mut Bench, polls: usize| {
            let before = LOOKED_AT.get();
            (0..polls).for_each(|_| assert_eq!(bench.dials(), []));
            LOOKED_AT.get() - before
        };
        // One by one, each at an address that says nothing.
        let mut waiting = Vec::new();
        for port in 1..=ASKS {
            let at = format!("/ip4/82.64.1.1/tcp/{port}");
            waiting.push(bench.ask(relay, &at, PeerId::random()));
            assert_eq!(bench.dials().len(), 1);
        }
        let asked = LOOKED_AT.replace(0);
        assert!(asked <= 2 * ASKS, "{asked}");
        assert_eq!(looked_at(&mut bench, 1000), 0);
        // All at once.
        let ports = ASKS + 1..=2 * ASKS;
        let asks = ports.map(|port| format!("/ip4/82.64.1.1/tcp/{port}"));
        waiting.extend(asks.map(|at| bench.ask(relay, &at, PeerId::random())));
        assert_eq!(bench.dials().len(), ASKS);
        let asked = LOOKED_AT.replace(0);
        assert!(asked <= 2 * ASKS, "{asked}");
        assert_eq!(looked_at(&mut bench, 1000), 0);
        // Once for each turn, and not again for those who come later.
        bench.connects(not_dialled_here(1), relay, ONE);
        let given = looked_at(&mut bench, 1);
        assert!(given <= (AT_ONCE + 1) * waiting.len(), "{given}");
        for _ in 0..ASKS {
            waiting.push(bench.ask(relay, ONE, PeerId::random()));
            assert!(looked_at(&mut bench, 1) <= 1);
        }
        // Once more for a turn that is over.
        let mut begun = turns(&mut waiting);
        assert_eq!(begun.len(), AT_ONCE);
        begun.pop();
        let given = looked_at(&mut bench, 1);
        assert!(given <= waiting.len(), "{given}");
        assert_eq!(looked_at(&mut bench, 1000), 0);
        // Nor for those who have to wait though the relay could do more.
        let mut bench = Bench::new();
        let peer = PeerId::random();
        bench.connects(not_dialled_here(1), relay, ONE);
        let mut waiting = Vec::new();
        for _ in 0..ASKS {
            waiting.push(bench.ask(relay, ONE, peer));
            let looked = looked_at(&mut bench, 1);
            assert!(looked <= 5, "{looked}");
        }
        let begun = turns(&mut waiting);
        assert_eq!(begun.len(), TO_ONE_PEER);
        assert_eq!(looked_at(&mut bench, 1000), 0);
    }

    /// Asks a relay that answers when the test says so. What it holds are the connections that were
    /// begun and have no answer.
    #[derive(Clone, Default)]
    struct Slow(Arc<Mutex<Vec<oneshot::Sender<()>>>>);

    impl Transport for Slow {
        type Output = ();
        type Error = Canceled;
        type ListenerUpgrade = Pending<Result<(), Canceled>>;
        type Dial = BoxFuture<'static, Result<(), Canceled>>;

        fn listen_on(
            &mut self,
            _: ListenerId,
            addr: Multiaddr,
        ) -> Result<(), TransportError<Canceled>> {
            Err(TransportError::MultiaddrNotSupported(addr))
        }

        fn remove_listener(&mut self, _: ListenerId) -> bool {
            false
        }

        fn dial(
            &mut self,
            _: Multiaddr,
            _: DialOpts,
        ) -> Result<Self::Dial, TransportError<Canceled>> {
            let begun = self.0.clone();
            let dial = async move {
                let (answer, is_open) = oneshot::channel();
                begun.lock().unwrap().push(answer);
                is_open.await
            };
            Ok(dial.boxed())
        }

        fn poll(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<TransportEvent<Self::ListenerUpgrade, Canceled>> {
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn attempts_that_nobody_wants_leave_room_for_new_ones() {
        let slow = Slow::default();
        let (mut transport, dials) = new(slow.clone());
        let mut bench = Bench(dials);
        let [relay, friend, another] = peers();
        bench.connects(not_dialled_here(1), relay, ONE);
        let mut dial = |peer: PeerId| -> JoinHandle<Result<(), Canceled>> {
            let at = addr(&format!("{ONE}/p2p/{relay}/p2p-circuit/p2p/{peer}"));
            let opts = DialOpts {
                role: Endpoint::Dialer,
                port_use: PortUse::Reuse,
            };
            tokio::spawn(transport.dial(at, opts).unwrap())
        };
        // Everything runs on this thread, so what can happen has happened after some turns of it.
        let mut begun = async || {
            for _ in 0..20 {
                assert_eq!(bench.dials(), []);
                yield_now().await;
            }
            slow.0.lock().unwrap().len()
        };
        let mut dials: Vec<_> = (0..3).map(|_| dial(friend)).collect();
        assert_eq!(begun().await, 2);
        // The library goes on with both.
        dials.drain(..2).for_each(|dial| dial.abort());
        assert_eq!(begun().await, 3);
        dials.push(dial(friend));
        assert_eq!(begun().await, 4);
        // But whoever lets the relay wait does not get all that it does at a time.
        dials.drain(..).for_each(|dial| dial.abort());
        let to_friend = dial(friend);
        assert_eq!(begun().await, 4);
        let to_another = dial(another);
        assert_eq!(begun().await, 5);
        // An answer that nobody waits for makes room again.
        slow.0.lock().unwrap().remove(0).send(()).unwrap();
        assert_eq!(begun().await, 5);
        for answer in slow.0.lock().unwrap().drain(..) {
            let _ = answer.send(());
        }
        assert_eq!(to_friend.await.unwrap(), Ok(()));
        assert_eq!(to_another.await.unwrap(), Ok(()));
    }

    #[test]
    fn the_route_is_read_from_the_address() {
        let [relay, peer] = peers();
        let relayed = addr(&format!("{ONE}/p2p/{relay}/p2p-circuit/p2p/{peer}"));
        assert_eq!(route_of(&relayed), Some((relay, addr(ONE), peer)));
        let nameless = addr(&format!("{ONE}/p2p-circuit/p2p/{peer}"));
        assert_eq!(route_of(&nameless), None);
    }
}
