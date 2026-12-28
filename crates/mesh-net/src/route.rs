//! An address where a machine says that it is, in the few parts that it can have.

use std::net::Ipv6Addr;

use libp2p::multiaddr::Protocol;
use libp2p::multihash::Multihash;
use libp2p::{Multiaddr, PeerId};

pub(crate) const OVER_TCP: u8 = 1;
pub(crate) const RELAYED: u8 = 1 << 1;
/// The relay's id is the SHA-256 hash of its key, not an Ed25519 key.
pub(crate) const RELAY_HASHED: u8 = 1 << 2;

/// Codes of the two kinds of multihash that a peer id is.
const IDENTITY: u64 = 0x00;
const SHA2_256: u64 = 0x12;
/// What stands before the key in the id of a machine with an Ed25519 key.
const ED25519: [u8; 4] = [0x08, 0x01, 0x12, 0x20];

/// Over QUIC or TCP, directly or through a relay. As it was read it need not be one: see
/// [`Self::addr`].
#[derive(Clone, Copy)]
pub(crate) struct Route {
    /// Of the three above. No other bit is ever set by [`Self::of`].
    pub flags: u8,
    /// An IPv4 address is mapped.
    pub ip: Ipv6Addr,
    pub port: u16,
    /// The relay's key or hash, zeros without one.
    pub relay: [u8; 32],
}

impl Route {
    /// `None` for a kind of address that is not announced. The id of `owner` at the end does not matter.
    pub(crate) fn of(owner: &PeerId, addr: &Multiaddr) -> Option<Self> {
        let mut parts: Vec<_> = addr.iter().collect();
        if parts.last() == Some(&Protocol::P2p(*owner)) {
            parts.pop();
        }
        let (ip, parts) = match parts.as_slice() {
            [Protocol::Ip4(ip), parts @ ..] => (ip.to_ipv6_mapped(), parts),
            [Protocol::Ip6(ip), parts @ ..] => (*ip, parts),
            _ => return None,
        };
        let (mut flags, port, parts) = match parts {
            [Protocol::Udp(port), Protocol::QuicV1, parts @ ..] => (0, *port, parts),
            [Protocol::Tcp(port), parts @ ..] => (OVER_TCP, *port, parts),
            _ => return None,
        };
        if port == 0 {
            return None;
        }
        let relay = match parts {
            [] => [0; 32],
            [Protocol::P2p(relay), Protocol::P2pCircuit] => {
                let (hashed, relay) = id_bytes(relay)?;
                flags |= if hashed {
                    RELAYED | RELAY_HASHED
                } else {
                    RELAYED
                };
                relay
            }
            _ => return None,
        };
        Some(Self {
            flags,
            ip,
            port,
            relay,
        })
    }

    /// `None` if the parts do not make one.
    pub(crate) fn addr(&self) -> Option<Multiaddr> {
        let Self {
            flags,
            ip,
            port,
            relay,
        } = self;
        if flags & !(OVER_TCP | RELAYED | RELAY_HASHED) != 0 || *port == 0 {
            return None;
        }
        let addr = Multiaddr::empty().with(match ip.to_ipv4_mapped() {
            Some(ip) => Protocol::Ip4(ip),
            None => Protocol::Ip6(*ip),
        });
        let addr = if flags & OVER_TCP != 0 {
            addr.with(Protocol::Tcp(*port))
        } else {
            addr.with(Protocol::Udp(*port)).with(Protocol::QuicV1)
        };
        let hashed = flags & RELAY_HASHED != 0;
        if flags & RELAYED != 0 {
            let relay = id_of(hashed, relay)?;
            Some(addr.with(Protocol::P2p(relay)).with(Protocol::P2pCircuit))
        } else if hashed || relay.iter().any(|&byte| byte != 0) {
            None
        } else {
            Some(addr)
        }
    }
}

/// What of a peer's id is written, and whether it is a hash. `None` for a kind of key that no flag
/// stands for.
pub(crate) fn id_bytes(peer: &PeerId) -> Option<(bool, [u8; 32])> {
    let id: &Multihash<64> = peer.as_ref();
    let (hashed, bytes) = match id.code() {
        SHA2_256 => (true, id.digest()),
        IDENTITY => (false, id.digest().strip_prefix(&ED25519)?),
        _ => return None,
    };
    Some((hashed, bytes.try_into().ok()?))
}

pub(crate) fn id_of(hashed: bool, bytes: &[u8; 32]) -> Option<PeerId> {
    let id = if hashed {
        Multihash::wrap(SHA2_256, bytes)
    } else {
        Multihash::wrap(IDENTITY, &[&ED25519[..], bytes].concat())
    };
    PeerId::from_multihash(id.ok()?).ok()
}
