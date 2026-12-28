//! The introduction that every connected peer gets, member or not: the library's, without an address
//! of this node.
//!
//! The library would name all that this node listens on and all that it can be reached at. The first
//! it can leave out itself. Of the second it is not told here.
//!
//! A peer says in turn at which address it sees this node. Over a connection from another port than one
//! where this node listens that is of no use, and is left out. The library would put every port where
//! this node listens over TCP in the place of the one it was told, those of IPv6 behind an IPv4
//! address too. What it makes of these addresses is passed on to nobody: it does not say whose word it
//! was. The event that somebody was introduced has the address, or an empty one instead.

use std::collections::HashMap;
use std::task::{Context, Poll, ready};

use libp2p::core::transport::PortUse;
use libp2p::core::{ConnectedPoint, Endpoint, Multiaddr};
use libp2p::identity::PublicKey;
use libp2p::swarm::{
    ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, THandler, THandlerInEvent,
    THandlerOutEvent, ToSwarm,
};
use libp2p::{PeerId, identify};

use super::taken::NewPorts;

pub(super) struct Introduction {
    inner: identify::Behaviour,
    new_ports: NewPorts,
    /// What was said over each connection of where this node is seen. Those from another port are not
    /// here.
    said: HashMap<ConnectionId, Option<Multiaddr>>,
}

impl Introduction {
    pub(super) fn new(key: PublicKey, new_ports: NewPorts) -> Self {
        let agent = concat!("mesh-net/", env!("CARGO_PKG_VERSION"));
        let config = identify::Config::new("ipfs/0.1.0".into(), key)
            .with_agent_version(agent.into())
            .with_hide_listen_addrs(true);
        Self {
            inner: identify::Behaviour::new(config),
            new_ports,
            said: HashMap::new(),
        }
    }

    /// What is said from now on counts, also if it is the same as before.
    pub(super) fn network_changed(&mut self) {
        self.said.values_mut().for_each(|said| *said = None);
    }

    /// `addr`, which was just said over this connection, if it is worth something: once, for it is
    /// said again every few minutes, and may be from before a change of network.
    fn worth(&mut self, id: ConnectionId, addr: Multiaddr) -> Option<Multiaddr> {
        let said = self.said.get_mut(&id)?;
        let is_new = said.as_ref() != Some(&addr);
        *said = Some(addr);
        said.clone().filter(|_| is_new)
    }
}

impl NetworkBehaviour for Introduction {
    type ConnectionHandler = THandler<identify::Behaviour>;
    type ToSwarm = identify::Event;

    fn handle_pending_inbound_connection(
        &mut self,
        id: ConnectionId,
        local: &Multiaddr,
        remote: &Multiaddr,
    ) -> Result<(), ConnectionDenied> {
        self.inner
            .handle_pending_inbound_connection(id, local, remote)
    }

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
    ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
        self.inner
            .handle_established_outbound_connection(id, peer, addr, role, port)
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        match &event {
            FromSwarm::ExternalAddrConfirmed(_) => return,
            FromSwarm::ConnectionEstablished(event) => {
                let is_own = match event.endpoint {
                    ConnectedPoint::Dialer {
                        address, port_use, ..
                    } => {
                        let used = self.new_ports.used(event.peer_id, address, *port_use);
                        used == PortUse::Reuse
                    }
                    ConnectedPoint::Listener { .. } => true,
                };
                if is_own {
                    self.said.insert(event.connection_id, None);
                }
            }
            FromSwarm::ConnectionClosed(event) => {
                self.said.remove(&event.connection_id);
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
        self.inner.on_connection_handler_event(peer, id, event);
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        loop {
            let mut event = ready!(self.inner.poll(cx));
            match &mut event {
                ToSwarm::NewExternalAddrCandidate(_) => continue,
                ToSwarm::GenerateEvent(identify::Event::Received {
                    connection_id,
                    info,
                    ..
                }) => {
                    let said = std::mem::replace(&mut info.observed_addr, Multiaddr::empty());
                    if let Some(worth) = self.worth(*connection_id, said) {
                        info.observed_addr = worth;
                    }
                }
                _ => {}
            }
            return Poll::Ready(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use libp2p::identity::Keypair;
    use libp2p::swarm::behaviour::{ConnectionClosed, ConnectionEstablished};

    use super::*;

    #[test]
    fn what_is_said_counts_once_and_not_over_a_connection_from_another_port() {
        let key = Keypair::generate_ed25519().public();
        let mut introduction = Introduction::new(key, NewPorts::default());
        let peer_id = PeerId::random();
        let address: Multiaddr = "/ip4/82.64.1.1/tcp/1".parse().unwrap();
        let dialled = |port_use| ConnectedPoint::Dialer {
            address: address.clone(),
            role_override: Endpoint::Dialer,
            port_use,
        };
        let taken = ConnectedPoint::Listener {
            local_addr: address.clone(),
            send_back_addr: address.clone(),
        };
        let endpoints = [dialled(PortUse::Reuse), taken, dialled(PortUse::New)];
        let ids = [1, 2, 3].map(ConnectionId::new_unchecked);
        for (connection_id, endpoint) in ids.into_iter().zip(&endpoints) {
            let established = ConnectionEstablished {
                peer_id,
                connection_id,
                endpoint,
                failed_addresses: &[],
                other_established: 0,
            };
            introduction.on_swarm_event(FromSwarm::ConnectionEstablished(established));
        }
        let seen = |port: u16| -> Multiaddr {
            let addr = format!("/ip4/82.64.1.2/tcp/{port}");
            addr.parse().unwrap()
        };
        for id in &ids[..2] {
            for port in [1, 2, 1] {
                assert_eq!(introduction.worth(*id, seen(port)), Some(seen(port)));
                assert_eq!(introduction.worth(*id, seen(port)), None);
            }
        }
        // Not even the first time, nor with a port where this node does listen.
        for port in [1, 2] {
            assert_eq!(introduction.worth(ids[2], seen(port)), None);
        }

        // After a change of network the same is worth something once more.
        introduction.network_changed();
        for id in &ids[..2] {
            assert_eq!(introduction.worth(*id, seen(1)), Some(seen(1)));
            assert_eq!(introduction.worth(*id, seen(1)), None);
        }
        assert_eq!(introduction.worth(ids[2], seen(1)), None);

        for (connection_id, endpoint) in ids.into_iter().zip(&endpoints) {
            let closed = ConnectionClosed {
                peer_id,
                connection_id,
                endpoint,
                cause: None,
                remaining_established: 0,
            };
            introduction.on_swarm_event(FromSwarm::ConnectionClosed(closed));
            assert_eq!(introduction.worth(connection_id, seen(3)), None);
        }
        assert!(introduction.said.is_empty());
    }
}
