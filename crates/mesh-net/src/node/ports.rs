//! On which ports the node listens: on those that it had in its last run, for friends may know it by
//! them. If somebody else has one by now, on another.
//!
//! That is found out with plain sockets, before the library listens: it shares the port of another
//! program without saying so, and what comes in would go to either of the two.

use std::io;
use std::net::{IpAddr, SocketAddr};
#[cfg(any(test, not(windows)))]
use std::net::{TcpListener, UdpSocket};

use libp2p::Multiaddr;
use libp2p::multiaddr::Protocol;
#[cfg(windows)]
use socket2::{Domain, Socket, Type};

use crate::Ports;
use crate::addr::{ip_of, is_relayed};

/// How often another port is tried until one is free for IPv4 and IPv6.
const TRIES: usize = 20;

/// `listen` with a port for each address that has none, one for all of UDP and one for all of TCP. Those
/// for which none can be found here stay as they are, and the system gives one to each.
pub(super) fn choose(listen: &[Multiaddr], before: Ports) -> Vec<Multiaddr> {
    let ips = |transport| {
        let without = listen
            .iter()
            .filter(|addr| port_of(addr) == Some((transport, 0)));
        without.filter_map(ip_of).collect::<Vec<_>>()
    };
    let udp = Transport::Udp.free_port(&ips(Transport::Udp), before.udp);
    let tcp = Transport::Tcp.free_port(&ips(Transport::Tcp), before.tcp);
    let with_port = |addr: &Multiaddr| {
        let part = match port_of(addr) {
            Some((Transport::Udp, 0)) => Protocol::Udp(udp?),
            Some((Transport::Tcp, 0)) => Protocol::Tcp(tcp?),
            _ => return None,
        };
        addr.replace(1, |_| Some(part))
    };
    let chosen = listen.iter();
    chosen
        .map(|addr| with_port(addr).unwrap_or_else(|| addr.clone()))
        .collect()
}

/// Those on which `listening` are. If they are not one for all, that of the first.
pub(super) fn of<'a>(listening: impl IntoIterator<Item = &'a Multiaddr>) -> Ports {
    let ports: Vec<_> = listening.into_iter().filter_map(port_of).collect();
    let first = |transport| {
        let mut ports = ports.iter().copied();
        let (_, port) = ports.find(|(of, port)| *of == transport && *port != 0)?;
        Some(port)
    };
    Ports {
        udp: first(Transport::Udp),
        tcp: first(Transport::Tcp),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    Udp,
    Tcp,
}

impl Transport {
    /// One that is free at each of `ips`, rather the one from `before`. `None` if the system may as well
    /// choose, or if there is none.
    fn free_port(self, ips: &[IpAddr], before: Option<u16>) -> Option<u16> {
        let is_free = |port: &u16| ips.iter().all(|ip| self.is_free(*ip, *port));
        let (first, others) = ips.split_first()?;
        let before = before.filter(|port| *port != 0).filter(is_free);
        if before.is_some() || others.is_empty() {
            return before;
        }
        let any = || self.bind(*first, 0).ok();
        (0..TRIES).map_while(|_| any()).find(is_free)
    }

    fn is_free(self, ip: IpAddr, port: u16) -> bool {
        use io::ErrorKind::{AddrInUse, PermissionDenied};
        match self.bind(ip, port) {
            Ok(_) => true,
            // Windows says the second when it keeps the port for itself, or for one who shares it.
            Err(error) if matches!(error.kind(), AddrInUse | PermissionDenied) => false,
            // This PC has no such address. Whether the library can listen there is its affair.
            Err(_) => true,
        }
    }

    /// Takes the port for a moment. Returns which one it was.
    ///
    /// Unless told otherwise, Windows gives a port on all addresses though another program has it on one.
    #[cfg(windows)]
    fn bind(self, ip: IpAddr, port: u16) -> io::Result<u16> {
        let addr = SocketAddr::new(ip, port);
        let kind = match self {
            Self::Udp => Type::DGRAM,
            Self::Tcp => Type::STREAM,
        };
        let socket = Socket::new(Domain::for_address(addr), kind, None)?;
        socket.set_exclusive_address(true)?;
        socket.bind(&addr.into())?;
        let bound = socket.local_addr()?.as_socket();
        Ok(bound.map_or(port, |addr| addr.port()))
    }

    /// Takes the port for a moment. Returns which one it was.
    #[cfg(not(windows))]
    fn bind(self, ip: IpAddr, port: u16) -> io::Result<u16> {
        let addr = SocketAddr::new(ip, port);
        let bound = match self {
            Self::Udp => UdpSocket::bind(addr)?.local_addr()?,
            Self::Tcp => TcpListener::bind(addr)?.local_addr()?,
        };
        Ok(bound.port())
    }
}

/// `None` for an address that does not begin with an IP address and a port.
fn port_of(addr: &Multiaddr) -> Option<(Transport, u16)> {
    ip_of(addr).filter(|_| !is_relayed(addr))?;
    match addr.iter().nth(1)? {
        Protocol::Udp(port) => Some((Transport::Udp, port)),
        Protocol::Tcp(port) => Some((Transport::Tcp, port)),
        _ => None,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::process;
    use std::sync::atomic::{AtomicU16, Ordering};

    use super::*;

    /// One of each that is free, and that nobody takes between two uses: whoever asks the system for any
    /// gets a higher one, on Windows and on Linux, and no other test gets the same from here.
    pub(in crate::node) fn of_our_own() -> Ports {
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let ips = ["127.0.0.1", "::1"].map(|ip| ip.parse().unwrap());
        let next = |transport: Transport| {
            loop {
                let begin = process::id() % 100 * 100;
                let nth = begin + u32::from(NEXT.fetch_add(1, Ordering::Relaxed));
                let port = 20_000 + (nth % 10_000) as u16;
                if ips.iter().all(|ip| transport.is_free(*ip, port)) {
                    return port;
                }
            }
        };
        Ports {
            udp: Some(next(Transport::Udp)),
            tcp: Some(next(Transport::Tcp)),
        }
    }

    fn addrs(texts: &[&str]) -> Vec<Multiaddr> {
        texts.iter().map(|text| text.parse().unwrap()).collect()
    }

    /// As on every interface, but nobody outside sees it.
    fn both() -> Vec<Multiaddr> {
        addrs(&[
            "/ip4/127.0.0.1/udp/0/quic-v1",
            "/ip4/127.0.0.1/tcp/0",
            "/ip6/::1/udp/0/quic-v1",
            "/ip6/::1/tcp/0",
        ])
    }

    fn ports(listen: &[Multiaddr]) -> Vec<u16> {
        listen.iter().map(|addr| port_of(addr).unwrap().1).collect()
    }

    #[test]
    fn one_port_serves_ipv4_and_ipv6() {
        let chosen = ports(&choose(&both(), Ports::default()));
        assert_eq!(chosen[..2], chosen[2..]);
        assert!(!chosen.contains(&0));
        let before = of_our_own();
        assert!(of(&choose(&both(), before)) == before);
    }

    /// Whichever of the two it is that has it.
    #[test]
    fn a_port_that_somebody_has_is_left_to_them() {
        for ip in ["127.0.0.1", "::1"] {
            let ip: IpAddr = ip.parse().unwrap();
            let udp = UdpSocket::bind((ip, 0)).unwrap();
            let tcp = TcpListener::bind((ip, 0)).unwrap();
            let taken = Ports {
                udp: Some(udp.local_addr().unwrap().port()),
                tcp: Some(tcp.local_addr().unwrap().port()),
            };
            let chosen = of(&choose(&both(), taken));
            assert!(chosen.udp.is_some() && chosen.udp != taken.udp);
            assert!(chosen.tcp.is_some() && chosen.tcp != taken.tcp);
        }
    }

    /// Windows lets a program have a port on every address though another one has it on one of them.
    #[test]
    fn a_port_that_somebody_has_on_one_address_is_not_free_on_all() {
        for (one, all) in [("127.0.0.1", "0.0.0.0"), ("::1", "::")] {
            let (one, all): (IpAddr, IpAddr) = (one.parse().unwrap(), all.parse().unwrap());
            let udp = UdpSocket::bind((one, 0)).unwrap();
            let tcp = TcpListener::bind((one, 0)).unwrap();
            let taken = [
                (Transport::Udp, udp.local_addr().unwrap().port()),
                (Transport::Tcp, tcp.local_addr().unwrap().port()),
            ];
            for (transport, port) in taken {
                assert!(!transport.is_free(all, port), "{all}");
            }
        }
    }

    #[test]
    fn a_port_that_is_asked_for_or_of_no_use_stays() {
        let listen = addrs(&[
            "/ip4/127.0.0.1/tcp/1234",
            "/ip4/127.0.0.1/tcp/0",
            "/dns4/a.example/tcp/0",
        ]);
        // The system gives one that is free.
        assert_eq!(choose(&listen, Ports::default()), listen);
        let none = Ports {
            udp: Some(0),
            tcp: Some(0),
        };
        assert_eq!(choose(&listen, none), listen);
    }
}
