//! A TCP dial that finds its way taken goes out once more, from another port.
//!
//! The library dials from the port where it listens, so that a router opens that one, and there can be
//! one connection between two ports. If there is one already, or was a moment ago, the dial fails. On
//! Unix the library then takes another port. It goes by the error, though, and Windows has another one
//! for this, so there the dial just fails.
//!
//! In a hole punch that is no rare case: both ends dial, from the same ports to the same ports.
//!
//! The swarm is not told of the other port, whoever took it. Whoever goes by that has to ask
//! [`NewPorts`]: the other end sees this node at a port where it does not listen. That is told by
//! where the stream leaves, not by how it was dialled.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, IoSlice, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use futures::future::{BoxFuture, MapOk};
use futures::{AsyncRead, AsyncWrite, FutureExt, TryFutureExt};
use libp2p::core::transport::{DialOpts, ListenerId, PortUse, TransportError, TransportEvent};
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::multiaddr::Protocol;
use libp2p::{PeerId, Transport, tcp};

use super::swarm::peer_of;
use crate::addr::{ip_of, is_relayed};

/// To whom there are connections from another port, and how many. A clone knows the same.
///
/// Which of several to the same peer it is cannot be told: the transport does not learn whose dial it
/// makes, and may be given a name instead of an address.
#[derive(Clone, Default)]
pub(super) struct NewPorts(Arc<Mutex<HashMap<PeerId, usize>>>);

impl NewPorts {
    /// The port of a connection that has just been made to `peer` at `addr`, and was to have that of
    /// `port_use`. If it may be another one it counts as that. Then the port at which `peer` sees this
    /// node is not believed, which does no harm: others see it too.
    pub(super) fn used(&self, peer: PeerId, addr: &Multiaddr, port_use: PortUse) -> PortUse {
        let is_udp = addr.iter().any(|part| matches!(part, Protocol::Udp(_)));
        if !is_udp && !is_relayed(addr) && self.peers().contains_key(&peer) {
            PortUse::New
        } else {
            port_use
        }
    }

    /// `peer` is named by the address that was dialled, if at all.
    fn mark(&self, peer: PeerId) -> Mark {
        *self.peers().entry(peer).or_default() += 1;
        let new_ports = self.clone();
        Mark { new_ports, peer }
    }

    fn peers(&self) -> MutexGuard<'_, HashMap<PeerId, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A stream that can say from which address of this machine it leaves.
pub(super) trait LocalAddr {
    fn local_addr(&self) -> Option<SocketAddr>;
}

impl LocalAddr for tcp::tokio::TcpStream {
    fn local_addr(&self) -> Option<SocketAddr> {
        self.0.local_addr().ok()
    }
}

/// Counts as one connection until it is dropped.
struct Mark {
    new_ports: NewPorts,
    peer: PeerId,
}

impl Drop for Mark {
    fn drop(&mut self) {
        if let Entry::Occupied(mut count) = self.new_ports.peers().entry(self.peer) {
            *count.get_mut() -= 1;
            if *count.get() == 0 {
                count.remove();
            }
        }
    }
}

/// Where this machine listens over TCP. A clone knows the same.
#[derive(Clone, Default)]
struct Listening(Arc<Mutex<Vec<(ListenerId, Multiaddr)>>>);

impl Listening {
    fn hears_of<U, E>(&self, event: &TransportEvent<U, E>) {
        match event {
            TransportEvent::NewAddress {
                listener_id,
                listen_addr,
            } => self.addrs().push((*listener_id, listen_addr.clone())),
            TransportEvent::AddressExpired {
                listener_id,
                listen_addr,
            } => {
                let is_it = |(id, addr): &_| (id, addr) == (listener_id, listen_addr);
                self.addrs().retain(|known| !is_it(known));
            }
            TransportEvent::ListenerClosed { listener_id, .. } => {
                self.addrs().retain(|(id, _)| id != listener_id);
            }
            _ => {}
        }
    }

    /// Whether it does so at the port of `from`. That of IPv6 is another one than that of IPv4.
    fn is_at_port_of(&self, from: SocketAddr) -> bool {
        self.addrs().iter().any(|(_, addr)| {
            let port = addr.iter().find_map(|part| match part {
                Protocol::Tcp(port) => Some(port),
                _ => None,
            });
            let is_ipv4 = ip_of(addr).map(|ip| ip.is_ipv4());
            port == Some(from.port()) && is_ipv4 == Some(from.ip().to_canonical().is_ipv4())
        })
    }

    fn addrs(&self) -> MutexGuard<'_, Vec<(ListenerId, Multiaddr)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What goes over a connection, with the mark of one that has another port.
pub(super) struct Marked<S> {
    inner: S,
    _mark: Option<Mark>,
}

impl<S: Unpin> Marked<S> {
    fn inner(self: Pin<&mut Self>) -> Pin<&mut S> {
        Pin::new(&mut self.get_mut().inner)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Marked<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.inner().poll_read(cx, buf)
    }

    fn poll_read_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
    ) -> Poll<io::Result<usize>> {
        self.inner().poll_read_vectored(cx, bufs)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Marked<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.inner().poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.inner().poll_write_vectored(cx, bufs)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner().poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner().poll_close(cx)
    }
}

fn unmarked<S>(inner: S) -> Marked<S> {
    Marked { inner, _mark: None }
}

pub(super) struct PastTaken<T> {
    inner: T,
    /// For the dials from another port, which begin when `inner` is out of reach.
    other: Arc<Mutex<T>>,
    listening: Listening,
    new_ports: NewPorts,
}

impl<T> PastTaken<T> {
    /// `other` is one more of the same kind.
    pub(super) fn new(inner: T, other: T, new_ports: NewPorts) -> Self {
        let other = Arc::new(Mutex::new(other));
        Self {
            inner,
            other,
            listening: Listening::default(),
            new_ports,
        }
    }
}

impl<T> Transport for PastTaken<T>
where
    T: Transport<Output: LocalAddr + Send, Error = io::Error, Dial: Send> + Send + Unpin + 'static,
{
    type Output = Marked<T::Output>;
    type Error = io::Error;
    type ListenerUpgrade = MapOk<T::ListenerUpgrade, fn(T::Output) -> Marked<T::Output>>;
    type Dial = BoxFuture<'static, io::Result<Marked<T::Output>>>;

    fn listen_on(
        &mut self,
        id: ListenerId,
        addr: Multiaddr,
    ) -> Result<(), TransportError<io::Error>> {
        self.inner.listen_on(id, addr)
    }

    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.inner.remove_listener(id)
    }

    fn dial(
        &mut self,
        addr: Multiaddr,
        opts: DialOpts,
    ) -> Result<Self::Dial, TransportError<io::Error>> {
        let dial = self.inner.dial(addr.clone(), opts)?;
        // The listener of a hole punch does not speak first. If the way is taken, then by the other end's
        // dial, which is the right one. On one more both ends would wait.
        let goes_again = opts.port_use == PortUse::Reuse && opts.role == Endpoint::Dialer;
        let (listening, new_ports) = (self.listening.clone(), self.new_ports.clone());
        let other = self.other.clone();
        let past = async move {
            let inner = match dial.await {
                Err(error) if goes_again && error.kind() == io::ErrorKind::AddrInUse => {
                    let again = {
                        let mut other = other.lock().unwrap_or_else(PoisonError::into_inner);
                        let port_use = PortUse::New;
                        other.dial(addr.clone(), DialOpts { port_use, ..opts })
                    };
                    let again = again.map_err(|error| match error {
                        TransportError::Other(error) => error,
                        error => io::Error::other(error),
                    });
                    again?.await?
                }
                end => end?,
            };
            let from = inner.local_addr();
            let is_own = from.is_some_and(|from| listening.is_at_port_of(from));
            let peer = peer_of(&addr).filter(|_| !is_own);
            let _mark = peer.map(|peer| new_ports.mark(peer));
            Ok(Marked { inner, _mark })
        };
        Ok(past.boxed())
    }

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<TransportEvent<Self::ListenerUpgrade, io::Error>> {
        let event = Pin::new(&mut self.inner).poll(cx);
        if let Poll::Ready(event) = &event {
            self.listening.hears_of(event);
        }
        event.map(|event| event.map_upgrade(|upgrade| upgrade.map_ok(unmarked as fn(_) -> _)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::{Ready, ready};
    use std::io::ErrorKind;

    use futures::task::noop_waker_ref;

    use super::*;

    /// Each dial ends as the next of these says, at once.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<State>>);

    #[derive(Default)]
    struct State {
        ends: VecDeque<Result<From, ErrorKind>>,
        dialled: Vec<(Multiaddr, Endpoint, PortUse)>,
        events: VecDeque<TransportEvent<Ready<io::Result<From>>, io::Error>>,
    }

    /// A stream that leaves this machine from there.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct From(&'static str);

    impl LocalAddr for From {
        fn local_addr(&self) -> Option<SocketAddr> {
            self.0.parse().ok()
        }
    }

    impl Transport for Fake {
        type Output = From;
        type Error = io::Error;
        type ListenerUpgrade = Ready<io::Result<From>>;
        type Dial = Ready<io::Result<From>>;

        fn listen_on(
            &mut self,
            _: ListenerId,
            _: Multiaddr,
        ) -> Result<(), TransportError<io::Error>> {
            Ok(())
        }

        fn remove_listener(&mut self, _: ListenerId) -> bool {
            false
        }

        fn dial(
            &mut self,
            addr: Multiaddr,
            opts: DialOpts,
        ) -> Result<Self::Dial, TransportError<io::Error>> {
            let mut state = self.0.lock().unwrap();
            state.dialled.push((addr, opts.role, opts.port_use));
            let end = state.ends.pop_front().expect("one dial more than expected");
            Ok(ready(end.map_err(io::Error::from)))
        }

        fn poll(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<TransportEvent<Self::ListenerUpgrade, io::Error>> {
            let event = self.0.lock().unwrap().events.pop_front();
            event.map_or(Poll::Pending, Poll::Ready)
        }
    }

    /// What comes of a dial if those of the transport below end like this, and from which ports they
    /// went out.
    fn dial(
        ends: &[Result<From, ErrorKind>],
        role: Endpoint,
        port_use: PortUse,
    ) -> (Result<From, ErrorKind>, Vec<PortUse>) {
        let addr: Multiaddr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
        let fake = Fake::default();
        fake.0.lock().unwrap().ends.extend(ends);
        let mut transport = PastTaken::new(fake.clone(), fake.clone(), NewPorts::default());
        let dialled = transport.dial(addr.clone(), DialOpts { role, port_use });
        let end = dialled.unwrap().now_or_never().expect("nothing is slow");
        let mut ports = Vec::new();
        for (to, as_role, port) in fake.0.lock().unwrap().dialled.drain(..) {
            assert_eq!((to, as_role), (addr.clone(), role));
            ports.push(port);
        }
        let end = end.map(|stream| stream.inner);
        (end.map_err(|error| error.kind()), ports)
    }

    const IN_USE: Result<From, ErrorKind> = Err(ErrorKind::AddrInUse);
    const REFUSED: Result<From, ErrorKind> = Err(ErrorKind::ConnectionRefused);
    /// From the port where [`listening`] listens, and from another one.
    const OWN: Result<From, ErrorKind> = Ok(From("127.0.0.1:4001"));
    const OTHER: Result<From, ErrorKind> = Ok(From("127.0.0.1:50000"));

    fn at(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    /// The transport hears of these.
    fn happens(
        transport: &mut PastTaken<Fake>,
        events: impl IntoIterator<Item = TransportEvent<Ready<io::Result<From>>, io::Error>>,
    ) {
        transport.inner.0.lock().unwrap().events.extend(events);
        let mut cx = Context::from_waker(noop_waker_ref());
        while Pin::new(&mut *transport).poll(&mut cx).is_ready() {}
    }

    /// One that listens on 127.0.0.1:4001, by this listener.
    fn listening() -> (PastTaken<Fake>, NewPorts, ListenerId) {
        let (fake, new_ports) = (Fake::default(), NewPorts::default());
        let mut transport = PastTaken::new(fake.clone(), fake, new_ports.clone());
        let listener_id = ListenerId::next();
        let listen_addr = at("/ip4/127.0.0.1/tcp/4001");
        let begins = TransportEvent::NewAddress {
            listener_id,
            listen_addr,
        };
        happens(&mut transport, [begins]);
        (transport, new_ports, listener_id)
    }

    /// A connection to `peer`, whose dials end like this.
    fn dial_to(
        transport: &mut PastTaken<Fake>,
        peer: PeerId,
        ends: &[Result<From, ErrorKind>],
        port_use: PortUse,
    ) -> io::Result<Marked<From>> {
        transport.inner.0.lock().unwrap().ends.extend(ends);
        let addr = at("/ip4/127.0.0.1/tcp/1").with(Protocol::P2p(peer));
        let role = Endpoint::Dialer;
        let dialled = transport.dial(addr, DialOpts { role, port_use });
        dialled.unwrap().now_or_never().expect("nothing is slow")
    }

    #[test]
    fn a_dial_that_finds_the_way_taken_takes_another_port_once() {
        let twice = vec![PortUse::Reuse, PortUse::New];
        for end in [OTHER, IN_USE, REFUSED] {
            let dialled = dial(&[IN_USE, end], Endpoint::Dialer, PortUse::Reuse);
            assert_eq!(dialled, (end, twice.clone()));
        }
    }

    #[test]
    fn every_other_end_of_a_dial_passes_through() {
        for end in [OWN, REFUSED, Err(ErrorKind::TimedOut)] {
            let dialled = dial(&[end], Endpoint::Dialer, PortUse::Reuse);
            assert_eq!(dialled, (end, vec![PortUse::Reuse]));
        }
        // It had one of its own.
        let dialled = dial(&[IN_USE], Endpoint::Dialer, PortUse::New);
        assert_eq!(dialled, (IN_USE, vec![PortUse::New]));
    }

    #[test]
    fn it_is_known_to_whom_there_is_a_connection_from_another_port() {
        let [peer, other] = [(); 2].map(|()| PeerId::random());
        let addr = at("/ip4/127.0.0.1/tcp/1").with(Protocol::P2p(peer));
        let (mut transport, new_ports, _) = listening();
        let mut dial = |ends: &[_]| dial_to(&mut transport, peer, ends, PortUse::Reuse);
        let used = |peer, addr: &Multiaddr| new_ports.used(peer, addr, PortUse::Reuse);
        let _free = dial(&[OWN]);
        let _failed = dial(&[IN_USE, REFUSED]);
        assert_eq!(used(peer, &addr), PortUse::Reuse);
        let two = [(); 2].map(|()| dial(&[IN_USE, OTHER]));
        for stream in two {
            assert_eq!(used(peer, &addr), PortUse::New);
            // By whatever name it was dialled.
            assert_eq!(used(peer, &at("/dnsaddr/a.example")), PortUse::New);
            assert_eq!(used(other, &addr), PortUse::Reuse);
            for addr in [
                "/ip4/127.0.0.1/udp/1/quic-v1",
                "/ip4/127.0.0.1/tcp/1/p2p-circuit",
            ] {
                assert_eq!(used(peer, &at(addr)), PortUse::Reuse);
            }
            drop(stream);
        }
        assert_eq!(used(peer, &addr), PortUse::Reuse);
        assert_eq!(new_ports.used(peer, &addr, PortUse::New), PortUse::New);
        assert!(new_ports.peers().is_empty());
    }

    /// On Unix the library itself takes another port when the way is taken, and does not say so.
    #[test]
    fn a_stream_has_another_port_by_where_it_leaves_and_not_by_how_it_was_dialled() {
        let peer = PeerId::random();
        let addr = at("/ip4/127.0.0.1/tcp/1");
        let (mut transport, new_ports, listener_id) = listening();
        let port_of = |transport: &mut _, from, port_use| {
            let _stream = dial_to(transport, peer, &[Ok(From(from))], port_use).unwrap();
            new_ports.used(peer, &addr, PortUse::Reuse)
        };
        for port_use in [PortUse::Reuse, PortUse::New] {
            for (from, port) in [
                ("127.0.0.1:4001", PortUse::Reuse),
                ("127.0.0.1:50000", PortUse::New),
                // It listens there over IPv4 only.
                ("[::1]:4001", PortUse::New),
                ("[::ffff:127.0.0.1]:4001", PortUse::Reuse),
                // Nobody knows.
                ("", PortUse::New),
            ] {
                assert_eq!(port_of(&mut transport, from, port_use), port, "{from}");
            }
        }

        let begins = |listener_id, addr| TransportEvent::NewAddress {
            listener_id,
            listen_addr: at(addr),
        };
        let second = ListenerId::next();
        happens(
            &mut transport,
            [
                begins(listener_id, "/ip4/192.168.1.2/tcp/4001"),
                begins(second, "/ip6/::1/tcp/4002"),
            ],
        );
        let own = |transport: &mut _, from| port_of(transport, from, PortUse::Reuse);
        let own = |transport: &mut _, from| own(transport, from) == PortUse::Reuse;
        assert!(own(&mut transport, "[::1]:4002"));
        assert!(!own(&mut transport, "127.0.0.1:4002"));
        // One address less is not the end of the port.
        let expired = TransportEvent::AddressExpired {
            listener_id,
            listen_addr: at("/ip4/127.0.0.1/tcp/4001"),
        };
        happens(&mut transport, [expired]);
        assert!(own(&mut transport, "127.0.0.1:4001"));
        let closed = TransportEvent::ListenerClosed {
            listener_id,
            reason: Ok(()),
        };
        happens(&mut transport, [closed]);
        assert!(!own(&mut transport, "127.0.0.1:4001"));
        assert!(own(&mut transport, "[::1]:4002"));
    }

    /// The library's own streams do say where they leave.
    #[tokio::test]
    async fn a_real_stream_from_a_port_of_its_own_is_marked() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let there = listener.local_addr().unwrap().port();
        let peer = PeerId::random();
        let addr = at(&format!("/ip4/127.0.0.1/tcp/{there}")).with(Protocol::P2p(peer));
        let tcp = || tcp::tokio::Transport::new(tcp::Config::default());
        let new_ports = NewPorts::default();
        let mut transport = PastTaken::new(tcp(), tcp(), new_ports.clone());
        let listens = at("/ip4/127.0.0.1/tcp/0");
        transport.listen_on(ListenerId::next(), listens).unwrap();
        let begun = std::future::poll_fn(|cx| Pin::new(&mut transport).poll(cx)).await;
        assert!(matches!(begun, TransportEvent::NewAddress { .. }));
        for port_use in [PortUse::Reuse, PortUse::New] {
            let role = Endpoint::Dialer;
            let dial = transport.dial(addr.clone(), DialOpts { role, port_use });
            let _stream = dial.unwrap().await.unwrap();
            assert_eq!(new_ports.used(peer, &addr, PortUse::Reuse), port_use);
        }
    }

    /// The listener of a hole punch waits for the other end to speak. The connection that has taken the
    /// way is the right one, and on one more both ends would wait.
    #[test]
    fn the_listener_of_a_punch_leaves_the_way_to_the_other_end() {
        let dialled = dial(&[IN_USE], Endpoint::Listener, PortUse::Reuse);
        assert_eq!(dialled, (IN_USE, vec![PortUse::Reuse]));
    }
}
