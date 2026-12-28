//! Refuses connections to members that are not to be. It and [`super::limits`] come first among the
//! behaviours, so that no other one takes a connection for established that is then refused.
//!
//! With [`TestSwitches::relay_first`]: no direct connection to a member as long as there is no
//! relayed one, whoever dials.
//!
//! [`TestSwitches::relay_first`]: super::TestSwitches::relay_first

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::task::{Context, Poll};

use libp2p::PeerId;
use libp2p::core::transport::PortUse;
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::swarm::dummy::ConnectionHandler;
use libp2p::swarm::{ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, ToSwarm};

use crate::addr::is_relayed;

pub(super) struct Gate {
    relay_first: bool,
    /// Whoever is listed in some network.
    members: HashSet<PeerId>,
    /// To anyone.
    connections: HashMap<ConnectionId, PeerId>,
}

impl Gate {
    pub(super) fn new(relay_first: bool) -> Self {
        Self {
            relay_first,
            members: HashSet::new(),
            connections: HashMap::new(),
        }
    }

    pub(super) fn set_members(&mut self, members: HashSet<PeerId>) {
        self.members = members;
    }

    #[cfg(test)]
    pub(super) fn connections_to(&self, peer: &PeerId) -> usize {
        let to_peer = |connected: &&PeerId| *connected == peer;
        self.connections.values().filter(to_peer).count()
    }

    fn check(&self, peer: PeerId, addr: &Multiaddr) -> Result<ConnectionHandler, ConnectionDenied> {
        // Only relayed ones get past this, but for whoever was connected before it was listed.
        let refused = self.relay_first
            && !is_relayed(addr)
            && self.members.contains(&peer)
            && !self
                .connections
                .values()
                .any(|connected| *connected == peer);
        if refused {
            return Err(ConnectionDenied::new("no relayed connection yet"));
        }
        Ok(ConnectionHandler)
    }
}

impl NetworkBehaviour for Gate {
    type ConnectionHandler = ConnectionHandler;
    type ToSwarm = Infallible;

    fn handle_pending_outbound_connection(
        &mut self,
        _: ConnectionId,
        _: Option<PeerId>,
        _: &[Multiaddr],
        _: Endpoint,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        Ok(Vec::new())
    }

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        peer: PeerId,
        local: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<ConnectionHandler, ConnectionDenied> {
        self.check(peer, local)
    }

    fn handle_established_outbound_connection(
        &mut self,
        _: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> Result<ConnectionHandler, ConnectionDenied> {
        self.check(peer, addr)
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match event {
            FromSwarm::ConnectionEstablished(event) => {
                self.connections.insert(event.connection_id, event.peer_id);
            }
            FromSwarm::ConnectionClosed(event) => {
                self.connections.remove(&event.connection_id);
            }
            _ => {}
        }
    }

    fn on_connection_handler_event(&mut self, _: PeerId, _: ConnectionId, event: Infallible) {
        match event {}
    }

    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Infallible, Infallible>> {
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_is_met_through_a_relay_first() {
        let [relay, member, stranger] = std::array::from_fn(|_| PeerId::random());
        let direct: Multiaddr = "/ip4/82.64.1.1/tcp/1".parse().unwrap();
        let relayed: Multiaddr = format!("{direct}/p2p/{relay}/p2p-circuit").parse().unwrap();
        let mut gate = Gate::new(true);
        gate.set_members([member].into());
        let connects = |gate: &mut Gate, peer, addr: &Multiaddr| {
            let id = ConnectionId::new_unchecked(1);
            let (role, port) = (Endpoint::Dialer, PortUse::Reuse);
            let out = gate.handle_established_outbound_connection(id, peer, addr, role, port);
            let coming = gate.handle_established_inbound_connection(id, peer, addr, addr);
            assert_eq!(out.is_ok(), coming.is_ok());
            out.is_ok()
        };
        assert!(!connects(&mut gate, member, &direct));
        assert!(connects(&mut gate, member, &relayed));
        assert!(connects(&mut gate, stranger, &direct));
        let id = ConnectionId::new_unchecked(2);
        gate.connections.insert(id, member);
        assert!(connects(&mut gate, member, &direct));
        gate.connections.remove(&id);
        assert!(!connects(&mut gate, member, &direct));
        // Without the switch.
        gate.relay_first = false;
        assert!(connects(&mut gate, member, &direct));
    }
}
