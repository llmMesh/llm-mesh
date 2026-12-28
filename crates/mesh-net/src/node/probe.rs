//! Tests from outside: servers are asked to dial this node back at the addresses it seems to have.
//! The library's AutoNAT client, held back in two ways:
//!
//! - It tests only the addresses that it is given here, and not all that anybody names: a test can
//!   cost 100 kB sent.
//! - The library repeats a test that a server refuses every 5 s, for ever.
//!
//! And it can be made to forget: the library tests no address twice, but after a change of network
//! the same address may be reached or not reached for another reason.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use libp2p::PeerId;
use libp2p::autonat::v2::client;
use libp2p::core::transport::PortUse;
use libp2p::core::{ConnectedPoint, Endpoint, Multiaddr};
use libp2p::swarm::behaviour::{ConnectionEstablished, NewExternalAddrCandidate};
use libp2p::swarm::{
    ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, NotifyHandler, THandlerInEvent,
    THandlerOutEvent, ToSwarm,
};
use tokio::time::{Sleep, sleep};

use super::swarm;

/// After so many requests in a row without a result there are none for a while.
const IN_VAIN: u32 = 12;
const REST: Duration = Duration::from_secs(300);

pub(super) struct Probe {
    inner: client::Behaviour,
    me: PeerId,
    /// What the library was given to test. The outcome for any other address is from before
    /// [`Self::forget`].
    given: HashSet<Multiaddr>,
    /// To anyone.
    connections: HashMap<ConnectionId, PeerId>,
    /// Requests since the last result.
    in_vain: u32,
    /// The library is left alone until this is over. It asks when it is polled.
    rest: Option<Pin<Box<Sleep>>>,
    /// It has got something to work on in the meantime.
    news: bool,
    events: VecDeque<Event>,
}

#[derive(PartialEq, Eq)]
pub(super) enum Event {
    /// A server was asked over this connection. The answer takes up to 10 s.
    Asked(ConnectionId),
    /// A server dialled `addr`.
    Tested { addr: Multiaddr, reached: bool },
}

/// Without the address, which is this node's.
impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asked(connection) => write!(f, "Asked({connection})"),
            Self::Tested { reached, .. } => write!(f, "Tested({reached})"),
        }
    }
}

impl Probe {
    pub(super) fn new(me: PeerId) -> Self {
        Self {
            inner: client::Behaviour::default(),
            me,
            given: HashSet::new(),
            connections: HashMap::new(),
            in_vain: 0,
            rest: None,
            news: false,
            events: VecDeque::new(),
        }
    }

    /// Has `addr`, which the router says it forwards from, tested. It may have failed a test before
    /// the router did so, and the library tests no address twice. With the peer id it is another
    /// one to the library.
    pub(super) fn test_mapped(&mut self, addr: &Multiaddr) {
        if let Ok(addr) = addr.clone().with_p2p(self.me) {
            self.test(&addr);
        }
    }

    /// The network of this machine changed. Every address is tested again once it is given again, by
    /// servers that this node connects to from now on: the library does not say which of the
    /// present ones can do it, and they may be out of reach.
    pub(super) fn forget(&mut self) {
        self.inner = client::Behaviour::default();
        self.given.clear();
        // It must know of each connection whose handler may still tell it something.
        let endpoint = ConnectedPoint::Dialer {
            address: Multiaddr::empty(),
            role_override: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        };
        for (&connection_id, &peer_id) in &self.connections {
            let established = ConnectionEstablished {
                peer_id,
                connection_id,
                endpoint: &endpoint,
                failed_addresses: &[],
                other_established: 0,
            };
            self.inner
                .on_swarm_event(FromSwarm::ConnectionEstablished(established));
        }
        self.wake();
    }

    /// Has `addr` tested, unless it was before.
    pub(super) fn test(&mut self, addr: &Multiaddr) {
        self.given.insert(addr.clone());
        let candidate = NewExternalAddrCandidate { addr };
        let event = FromSwarm::NewExternalAddrCandidate(candidate);
        self.inner.on_swarm_event(event);
        self.wake();
    }

    fn wake(&mut self) {
        self.in_vain = 0;
        self.rest = None;
    }
}

impl NetworkBehaviour for Probe {
    type ConnectionHandler = <client::Behaviour as NetworkBehaviour>::ConnectionHandler;
    type ToSwarm = Event;

    fn handle_established_inbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        self.inner
            .handle_established_inbound_connection(id, peer, local, remote)
    }

    fn handle_established_outbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        role: Endpoint,
        port: PortUse,
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        self.inner
            .handle_established_outbound_connection(id, peer, addr, role, port)
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match &event {
            // It would come from the library, which does not say whose word it was.
            FromSwarm::NewExternalAddrCandidate(_) => return,
            FromSwarm::ConnectionEstablished(event) => {
                self.connections.insert(event.connection_id, event.peer_id);
            }
            FromSwarm::ConnectionClosed(event) => {
                self.connections.remove(&event.connection_id);
            }
            _ => {}
        }
        self.inner.on_swarm_event(event);
    }

    fn on_connection_handler_event(
        &mut self,
        peer: PeerId,
        id: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        self.news = true;
        self.inner.on_connection_handler_event(peer, id, event);
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<ToSwarm<Event, THandlerInEvent<Self>>> {
        if let Some(event) = self.events.pop_front() {
            return Poll::Ready(ToSwarm::GenerateEvent(event));
        }
        if let Some(rest) = &mut self.rest {
            if rest.as_mut().poll(cx).is_ready() {
                self.rest = None;
                // One more round, not all of them again.
                self.in_vain = IN_VAIN - 1;
            } else if !self.news {
                return Poll::Pending;
            }
        }
        let Poll::Ready(asked) = self.inner.poll(cx) else {
            self.news = false;
            return Poll::Pending;
        };
        match &asked {
            ToSwarm::NotifyHandler {
                handler: NotifyHandler::One(connection),
                ..
            } => {
                self.events.push_back(Event::Asked(*connection));
                self.in_vain += 1;
                if self.in_vain >= IN_VAIN && self.rest.is_none() {
                    self.rest = Some(Box::pin(sleep(REST)));
                }
            }
            ToSwarm::GenerateEvent(event) if !self.given.contains(&event.tested_addr) => {
                // The library is polled again, for it may have more to say.
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            ToSwarm::GenerateEvent(_) => self.in_vain = 0,
            ToSwarm::ExternalAddrConfirmed(addr) => {
                let addr = swarm::without_peer(addr);
                return Poll::Ready(ToSwarm::ExternalAddrConfirmed(addr));
            }
            _ => {}
        }
        Poll::Ready(asked.map_out(|event| Event::Tested {
            addr: event.tested_addr,
            reached: event.result.is_ok(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use libp2p::swarm::behaviour::ConnectionClosed;

    use super::*;

    fn addr(port: usize) -> Multiaddr {
        format!("/ip4/82.64.1.1/tcp/{port}").parse().unwrap()
    }

    #[test]
    fn a_result_is_printed_without_the_address() {
        let (addr, reached) = (addr(1), true);
        let tested = Event::Tested { addr, reached };
        assert!(!format!("{tested:?} {tested:#?}").contains("82.64"));
    }

    /// The library panics on the end of a connection that it does not know.
    #[test]
    fn it_forgets_what_was_tested_and_not_who_is_connected() {
        let mut probe = Probe::new(PeerId::random());
        let (peer_id, connection_id) = (PeerId::random(), ConnectionId::new_unchecked(1));
        let endpoint = ConnectedPoint::Dialer {
            address: addr(1),
            role_override: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        };
        probe.on_swarm_event(FromSwarm::ConnectionEstablished(ConnectionEstablished {
            peer_id,
            connection_id,
            endpoint: &endpoint,
            failed_addresses: &[],
            other_established: 0,
        }));
        for port in 0..4 {
            probe.test(&addr(port));
        }
        // What the library makes of what others say.
        let addr_of_5 = &addr(5);
        let candidate = NewExternalAddrCandidate { addr: addr_of_5 };
        probe.on_swarm_event(FromSwarm::NewExternalAddrCandidate(candidate));
        assert_eq!(probe.given, (0..4).map(addr).collect());
        probe.forget();
        assert_eq!(probe.given, HashSet::new());
        probe.test(&addr(4));
        assert_eq!(probe.given, [addr(4)].into());
        probe.on_swarm_event(FromSwarm::ConnectionClosed(ConnectionClosed {
            peer_id,
            connection_id,
            endpoint: &endpoint,
            cause: None,
            remaining_established: 0,
        }));
        probe.forget();
        assert!(probe.connections.is_empty());
    }
}
