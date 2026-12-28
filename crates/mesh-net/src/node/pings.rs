//! The library's pings, which can be sent at once. By itself it pings a connection every 15 s, and
//! nothing can hurry it.
//!
//! After a change of network a dead connection is to be known as one soon. For that its handler is
//! replaced by a new one, which pings first thing. If nothing answers, that one asks twice more, 10 s
//! apart, as the old one would have done after its next ping was lost.
//!
//! The old handler takes its streams with it. If the other end is the library too, its next ping
//! finds no stream and fails, and the one after that opens a new one. A single failure is told to
//! nobody there.

use std::collections::VecDeque;
use std::task::{Context, Poll};

use libp2p::core::transport::PortUse;
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::swarm::handler::ConnectionEvent;
use libp2p::swarm::{
    ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent, ConnectionId, FromSwarm,
    NetworkBehaviour, NotifyHandler, SubstreamProtocol, THandlerInEvent, THandlerOutEvent, ToSwarm,
};
use libp2p::{PeerId, ping};

type Inner = <ping::Behaviour as NetworkBehaviour>::ConnectionHandler;

pub(super) struct Pings {
    inner: ping::Behaviour,
    config: ping::Config,
    /// The connections to ping now.
    now: VecDeque<(ConnectionId, PeerId)>,
}

impl Pings {
    pub(super) fn new(config: ping::Config) -> Self {
        Self {
            inner: ping::Behaviour::new(config.clone()),
            config,
            now: VecDeque::new(),
        }
    }

    /// Pings these connections without waiting for their next turn. One that has ended is passed over.
    pub(super) fn ping_now(
        &mut self,
        connections: impl IntoIterator<Item = (ConnectionId, PeerId)>,
    ) {
        self.now.extend(connections);
    }

    fn handler(&self, inner: Inner) -> Handler {
        Handler {
            inner,
            config: self.config.clone(),
        }
    }
}

pub(super) struct Handler {
    inner: Inner,
    config: ping::Config,
}

/// Ping now.
#[derive(Debug)]
pub(super) struct Now;

impl ConnectionHandler for Handler {
    type FromBehaviour = Now;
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

    /// The connection is polled after this.
    fn on_behaviour_event(&mut self, _: Now) {
        self.inner = Inner::new(self.config.clone());
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<
        ConnectionHandlerEvent<Self::OutboundProtocol, Self::OutboundOpenInfo, Self::ToBehaviour>,
    > {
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
        self.inner.on_connection_event(event);
    }
}

impl NetworkBehaviour for Pings {
    type ConnectionHandler = Handler;
    type ToSwarm = ping::Event;

    fn handle_established_inbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<Handler, ConnectionDenied> {
        let inner = self
            .inner
            .handle_established_inbound_connection(id, peer, local, remote)?;
        Ok(self.handler(inner))
    }

    fn handle_established_outbound_connection(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        role: Endpoint,
        port: PortUse,
    ) -> Result<Handler, ConnectionDenied> {
        let inner = self
            .inner
            .handle_established_outbound_connection(id, peer, addr, role, port)?;
        Ok(self.handler(inner))
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        self.inner.on_swarm_event(event);
    }

    fn on_connection_handler_event(
        &mut self,
        peer: PeerId,
        id: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        self.inner.on_connection_handler_event(peer, id, event);
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<ToSwarm<ping::Event, THandlerInEvent<Self>>> {
        // These come between two polls of the swarm, so there is nobody to wake.
        if let Some((connection, peer_id)) = self.now.pop_front() {
            return Poll::Ready(ToSwarm::NotifyHandler {
                peer_id,
                handler: NotifyHandler::One(connection),
                event: Now,
            });
        }
        let event = self.inner.poll(cx);
        event.map(|event| event.map_in(|never| match never {}))
    }
}
