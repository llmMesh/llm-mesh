//! For [`TestSwitches::ipv4_only`](super::TestSwitches::ipv4_only): a transport that does not know
//! IPv6 addresses, for whoever dials.

use std::pin::Pin;
use std::task::{Context, Poll};

use libp2p::Multiaddr;
use libp2p::Transport;
use libp2p::core::transport::{DialOpts, ListenerId, TransportError, TransportEvent};

use crate::Family;
use crate::addr::ip_of;

pub(super) struct Ipv4Only<T> {
    inner: T,
    on: bool,
}

impl<T> Ipv4Only<T> {
    /// Changes nothing unless `on`.
    pub(super) fn new(inner: T, on: bool) -> Self {
        Self { inner, on }
    }

    fn refuses(&self, addr: &Multiaddr) -> bool {
        self.on && ip_of(addr).is_some_and(|ip| Family::from(ip) == Family::V6)
    }
}

impl<T: Transport + Unpin> Transport for Ipv4Only<T> {
    type Output = T::Output;
    type Error = T::Error;
    type ListenerUpgrade = T::ListenerUpgrade;
    type Dial = T::Dial;

    fn listen_on(
        &mut self,
        id: ListenerId,
        addr: Multiaddr,
    ) -> Result<(), TransportError<Self::Error>> {
        if self.refuses(&addr) {
            return Err(TransportError::MultiaddrNotSupported(addr));
        }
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
        if self.refuses(&addr) {
            return Err(TransportError::MultiaddrNotSupported(addr));
        }
        self.inner.dial(addr, opts)
    }

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<TransportEvent<Self::ListenerUpgrade, Self::Error>> {
        Pin::new(&mut self.inner).poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use libp2p::core::Endpoint;
    use libp2p::core::transport::PortUse;
    use libp2p::core::transport::dummy::DummyTransport;

    use super::*;

    /// Reaches nothing. It refuses in its own way what it is asked for.
    #[test]
    fn ipv6_is_refused_when_on() {
        let opts = DialOpts {
            role: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        };
        let refuses = |on: bool, text: &str| {
            let transport = Ipv4Only::new(DummyTransport::<()>::new(), on);
            transport.refuses(&text.parse().unwrap())
        };
        assert!(refuses(true, "/ip6/::1/tcp/1"));
        assert!(!refuses(true, "/ip4/127.0.0.1/tcp/1"));
        assert!(!refuses(false, "/ip6/::1/tcp/1"));
        let addr: Multiaddr = "/ip6/::1/udp/1/quic-v1".parse().unwrap();
        let mut transport = Ipv4Only::new(DummyTransport::<()>::new(), true);
        let refused = transport.dial(addr.clone(), opts);
        assert!(matches!(refused, Err(TransportError::MultiaddrNotSupported(a)) if a == addr));
    }
}
