//! Addresses as they are announced: only a holder of the code can read one or make one, and each
//! holds for the machine that announced it alone.
//!
//! Sealed they are 96 bytes, whatever the address: a nonce, the encrypted [`Plain`] and its tag.
//! They travel as the three `certhash` parts of a dummy address.

use std::net::Ipv6Addr;
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::aead::AeadInPlace;
use chacha20poly1305::{KeyInit, Tag, XChaCha20Poly1305};
use libp2p::multiaddr::Protocol;
use libp2p::multihash::Multihash;
use libp2p::{Multiaddr, PeerId};

use crate::route::Route;

const LABEL: &[u8] = b"mesh-net/v1/announcement";
const VERSION: u8 = 1;

const NONCE: usize = 24;
const TAG: usize = 16;
const PLAIN: usize = 56;
const SEALED: usize = NONCE + PLAIN + TAG;
/// An address and its time as they travel. Whether somebody has sealed it is yet to be seen.
pub(crate) type Sealed = [u8; SEALED];
/// What one `certhash` holds.
const HASH: usize = 32;

/// The code of the kind of multihash that a `certhash` is.
const SHA2_256: u64 = 0x12;

/// In a range set aside for examples, so nobody has it. Public servers keep addresses of this one,
/// and throw away those of the other such ranges.
const DUMMY_IP: Ipv6Addr = Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 1);

/// Since 1970.
pub(crate) type Minutes = u32;

/// `time` as it is sealed. A clock that is before 1970 counts as at its beginning.
pub(crate) fn minutes(time: SystemTime) -> Minutes {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    Minutes::try_from(since.as_secs() / 60).unwrap_or(Minutes::MAX)
}

/// An address and the time, as they are encrypted: version, then the parts of its [`Route`]
/// with the time (4 bytes) behind the flags. Numbers are big-endian.
type Plain = [u8; PLAIN];

/// `plain` as `announcer` announces it at `at`. No two are alike.
///
/// `None` for a kind of address that is not announced. The announcer's own id at the end does not
/// matter: it is not sealed.
pub(crate) fn seal(
    key: &[u8; 32],
    announcer: &PeerId,
    at: Minutes,
    plain: &Multiaddr,
) -> Option<Multiaddr> {
    let mut nonce = [0; NONCE];
    getrandom::fill(&mut nonce).expect("the operating system provides random bytes");
    seal_with(nonce, key, announcer, at, plain)
}

/// `nonce` is random and used once: who has two addresses sealed with the same one could make
/// others that open.
fn seal_with(
    nonce: [u8; NONCE],
    key: &[u8; 32],
    announcer: &PeerId,
    at: Minutes,
    plain: &Multiaddr,
) -> Option<Multiaddr> {
    let plain = write(announcer, at, plain)?;
    Some(dummy_with(&encrypt(key, announcer, nonce, plain)))
}

/// [`open_sealed`] for what is in `given`. `None` too if there is nothing.
#[cfg(test)]
pub(crate) fn open(
    key: &[u8; 32],
    announcer: &PeerId,
    given: &Multiaddr,
) -> Option<(Multiaddr, Minutes)> {
    open_sealed(key, announcer, &sealed_in(given)?)
}

/// The address that `announcer` sealed, without the announcer's id, and when. `sealed` comes from
/// [`sealed_in`].
///
/// `None` if it was sealed with another key or by another machine, or if this version cannot read
/// it.
pub(crate) fn open_sealed(
    key: &[u8; 32],
    announcer: &PeerId,
    sealed: &Sealed,
) -> Option<(Multiaddr, Minutes)> {
    read(&decrypt(key, announcer, sealed)?)
}

fn write(announcer: &PeerId, at: Minutes, addr: &Multiaddr) -> Option<Plain> {
    let route = Route::of(announcer, addr)?;
    let mut plain = [0; PLAIN];
    plain[0] = VERSION;
    plain[1] = route.flags;
    plain[2..6].copy_from_slice(&at.to_be_bytes());
    plain[6..22].copy_from_slice(&route.ip.octets());
    plain[22..24].copy_from_slice(&route.port.to_be_bytes());
    plain[24..].copy_from_slice(&route.relay);
    Some(plain)
}

fn read(plain: &Plain) -> Option<(Multiaddr, Minutes)> {
    let (&[version, flags], rest) = plain.split_first_chunk()?;
    let (at, rest) = rest.split_first_chunk()?;
    let (ip, rest) = rest.split_first_chunk::<16>()?;
    let (port, relay) = rest.split_first_chunk()?;
    if version != VERSION {
        return None;
    }
    let route = Route {
        flags,
        ip: Ipv6Addr::from(*ip),
        port: u16::from_be_bytes(*port),
        relay: relay.try_into().ok()?,
    };
    Some((route.addr()?, u32::from_be_bytes(*at)))
}

fn encrypt(key: &[u8; 32], announcer: &PeerId, nonce: [u8; NONCE], mut plain: Plain) -> Sealed {
    let tag = XChaCha20Poly1305::new(key.into())
        .encrypt_in_place_detached(&nonce.into(), &covered(announcer), &mut plain)
        .expect("56 bytes are far below what the cipher takes");
    let mut sealed = [0; SEALED];
    sealed[..NONCE].copy_from_slice(&nonce);
    sealed[NONCE..NONCE + PLAIN].copy_from_slice(&plain);
    sealed[NONCE + PLAIN..].copy_from_slice(&tag);
    sealed
}

fn decrypt(key: &[u8; 32], announcer: &PeerId, sealed: &Sealed) -> Option<Plain> {
    let (nonce, rest) = sealed.split_first_chunk::<NONCE>()?;
    let (plain, tag) = rest.split_first_chunk::<PLAIN>()?;
    let tag: [u8; TAG] = tag.try_into().ok()?;
    let mut plain = *plain;
    XChaCha20Poly1305::new(key.into())
        .decrypt_in_place_detached(
            nonce.into(),
            &covered(announcer),
            &mut plain,
            &Tag::from(tag),
        )
        .ok()?;
    Some(plain)
}

/// What the tag covers besides what is encrypted: what this is for, and who announces it.
fn covered(announcer: &PeerId) -> Vec<u8> {
    let id = announcer.to_bytes();
    let len = u16::try_from(id.len()).expect("a peer id is far below 64 KiB");
    [LABEL, &len.to_be_bytes(), &id].concat()
}

fn dummy_with(sealed: &Sealed) -> Multiaddr {
    let dummy = Multiaddr::empty()
        .with(Protocol::Ip6(DUMMY_IP))
        .with(Protocol::Udp(1))
        .with(Protocol::QuicV1)
        .with(Protocol::WebTransport);
    sealed.chunks(HASH).fold(dummy, |addr, part| {
        let hash = Multihash::wrap(SHA2_256, part).expect("32 bytes fit into 64");
        addr.with(Protocol::Certhash(hash))
    })
}

/// The 96 bytes in an address with exactly three `certhash` parts of the right kind. What else the
/// address says does not matter, so that another dummy can be used one day.
pub(crate) fn sealed_in(given: &Multiaddr) -> Option<Sealed> {
    let mut hashes = given.iter().filter_map(|part| match part {
        Protocol::Certhash(hash) => Some(hash),
        _ => None,
    });
    let mut sealed = [0; SEALED];
    for part in sealed.chunks_mut(HASH) {
        let hash = hashes.next()?;
        if hash.code() != SHA2_256 || hash.digest().len() != HASH {
            return None;
        }
        part.copy_from_slice(hash.digest());
    }
    hashes.next().is_none().then_some(sealed)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use super::*;
    use crate::examples::{SECRET, hex, peer};
    use crate::keys::NetworkKeys;

    const AT: Minutes = 29_712_345;
    const DIRECT: &str = "/ip4/203.0.113.7/udp/4001/quic-v1";
    const ED25519_RELAY: &str = "12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN";
    const RSA_RELAY: &str = "QmbLHAnMoJPWSCR5Zhtx6BHJX9KiKNN6tpvbUcqanj75Nb";

    fn key() -> [u8; 32] {
        NetworkKeys::derive(&SECRET).announcement
    }

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    /// `text`, sealed by the first machine.
    fn sealed(text: &str) -> Multiaddr {
        seal_with([7; 24], &key(), &peer(1), AT, &addr(text)).expect(text)
    }

    fn opened(given: &Multiaddr) -> Option<(Multiaddr, Minutes)> {
        open(&key(), &peer(1), given)
    }

    fn hashes(addr: &Multiaddr) -> Vec<Multihash<64>> {
        addr.iter()
            .filter_map(|part| match part {
                Protocol::Certhash(hash) => Some(hash),
                _ => None,
            })
            .collect()
    }

    /// The 96 bytes in `addr`.
    fn bytes(addr: &Multiaddr) -> [u8; 96] {
        let hashes = hashes(addr);
        let digests: Vec<_> = hashes.iter().map(Multihash::digest).collect();
        digests.concat().try_into().unwrap()
    }

    fn with_hashes(start: &str, hashes: &[Multihash<64>]) -> Multiaddr {
        hashes.iter().fold(addr(start), |addr, hash| {
            addr.with(Protocol::Certhash(*hash))
        })
    }

    fn every_kind() -> Vec<String> {
        let mut kinds = Vec::new();
        for ip in ["/ip4/203.0.113.7", "/ip6/2a00:1450::7"] {
            for transport in ["/udp/4001/quic-v1", "/tcp/65535"] {
                let direct = format!("{ip}{transport}");
                for relay in [ED25519_RELAY, RSA_RELAY] {
                    kinds.push(format!("{direct}/p2p/{relay}/p2p-circuit"));
                }
                kinds.push(direct);
            }
        }
        kinds
    }

    #[test]
    fn sealed_fixed() {
        let relayed = format!("{DIRECT}/p2p/{}/p2p-circuit", peer(3));
        for (text, nonce, parts) in [
            (
                DIRECT,
                [7; 24],
                [
                    "07070707070707070707070707070707070707070707070737095cfc7a82cf33",
                    "c466a8559485ed7312d9cf9f09e7416a9bbc282b431d45cb42f0be6fe413ef3b",
                    "57f94e7c20f582ed88623bf05be50ed15fc98b819799f62564881f79bd8b7553",
                ],
            ),
            (
                "/ip6/2a00:1450::7/tcp/4001",
                [8; 24],
                [
                    "080808080808080808080808080808080808080808080808d2785fa0ec891867",
                    "99cbcb564d8e207a139d981cdec13a53ee78dbef349f0e882fffc5e21f859e11",
                    "e701a807c98918ea7c39492ea135ce986c85dd8dc4bb8347a178cfab47006d1e",
                ],
            ),
            (
                relayed.as_str(),
                [9; 24],
                [
                    "09090909090909090909090909090909090909090909090926692cdf5405aaee",
                    "45a396c9bc862555d5986583b81ab5b0931cb21f09e9b4a12e4233fe22435a8a",
                    "12e736155308ef0b788c9da958ee32a7708b2b02d7d5ccd3614f2ae5b9adacf9",
                ],
            ),
        ] {
            let made = seal_with(nonce, &key(), &peer(1), AT, &addr(text)).expect(text);
            let hashes = hashes(&made);
            let digests: Vec<_> = hashes.iter().map(|hash| hex(hash.digest())).collect();
            assert_eq!(digests, parts, "{text}");
            assert_eq!(
                made,
                with_hashes("/ip6/3fff::1/udp/1/quic-v1/webtransport", &hashes)
            );
            assert_eq!(opened(&made), Some((addr(text), AT)));
        }
    }

    #[test]
    fn time_is_counted_in_whole_minutes() {
        let at = |secs| UNIX_EPOCH + Duration::from_secs(secs);
        assert_eq!(minutes(at(0)), 0);
        assert_eq!(minutes(at(59)), 0);
        assert_eq!(minutes(at(60)), 1);
        assert_eq!(minutes(at(1_782_740_759)), 29_712_345);
        assert_eq!(minutes(UNIX_EPOCH - Duration::from_secs(1)), 0);
        assert_eq!(minutes(at(300_000_000_000)), Minutes::MAX);
    }

    #[test]
    fn no_two_are_sealed_alike() {
        let made: Vec<_> = (0..100)
            .map(|_| seal(&key(), &peer(1), AT, &addr(DIRECT)).unwrap())
            .collect();
        for made in &made {
            assert_eq!(opened(made), Some((addr(DIRECT), AT)));
        }
        let nonces: HashSet<_> = made
            .iter()
            .map(|made| bytes(made)[..NONCE].to_vec())
            .collect();
        assert_eq!(nonces.len(), made.len());
    }

    #[test]
    fn what_is_sealed_opens_for_one_key_and_one_machine_only() {
        let made = sealed(DIRECT);
        assert!(open(&key(), &peer(1), &made).is_some());
        assert_eq!(open(&key(), &peer(2), &made), None);
        assert_eq!(open(&[7; 32], &peer(1), &made), None);
        let other = NetworkKeys::derive(&[9; 16]).announcement;
        assert_eq!(open(&other, &peer(1), &made), None);
    }

    #[test]
    fn one_changed_byte_anywhere_in_the_96_and_it_does_not_open() {
        let made = bytes(&sealed(DIRECT));
        assert!(opened(&dummy_with(&made)).is_some());
        for index in 0..made.len() {
            let mut changed = made;
            changed[index] ^= 1;
            assert_eq!(opened(&dummy_with(&changed)), None, "byte {index}");
        }
    }

    #[test]
    fn two_parts_or_four_or_one_of_another_length_or_hash_do_not_open() {
        let made = sealed(DIRECT);
        let good = hashes(&made);
        let given = |hashes: &[Multihash<64>]| opened(&with_hashes("/ip6/3fff::1/udp/1", hashes));
        assert!(given(&good).is_some());
        assert_eq!(given(&[]), None);
        assert_eq!(given(&good[..2]), None);
        assert_eq!(given(&[&good[..], &good[..1]].concat()), None);
        assert_eq!(given(&[&good[..1], &good[..]].concat()), None);

        // The same bytes under the code of SHA3-256, and one that is no hash at all.
        for code in [0x16, 0x00] {
            for index in 0..3 {
                let mut other = good.clone();
                other[index] = Multihash::wrap(code, good[index].digest()).unwrap();
                assert_eq!(given(&other), None, "code {code}, part {index}");
            }
        }
        // The same 96 bytes, cut elsewhere, and one byte more or less.
        let made = bytes(&made);
        let cut = |ends: [usize; 2], all: &[u8]| {
            let parts = [&all[..ends[0]], &all[ends[0]..ends[1]], &all[ends[1]..]];
            given(&parts.map(|part| Multihash::wrap(0x12, part).unwrap()))
        };
        assert!(cut([32, 64], &made).is_some());
        assert_eq!(cut([31, 64], &made), None);
        assert_eq!(cut([33, 64], &made), None);
        assert_eq!(cut([32, 65], &made), None);
        assert_eq!(cut([32, 64], &made[..95]), None);
        assert_eq!(cut([32, 64], &[&made[..], &[0]].concat()), None);
    }

    #[test]
    fn it_opens_whatever_the_dummy_around_it_is() {
        let hashes = hashes(&sealed(DIRECT));
        let expected = Some((addr(DIRECT), AT));
        for start in [
            "/ip6/2001:db8::9/udp/9/quic-v1/webtransport",
            "/ip4/203.0.113.9/udp/9/quic-v1/webtransport",
            "/ip4/203.0.113.9/tcp/9",
            "/dns4/peer.example/tcp/9",
            "",
        ] {
            let given = with_hashes(start, &hashes);
            assert_eq!(opened(&given), expected, "{start}");
            let given = given.with(Protocol::P2p(peer(1)));
            assert_eq!(opened(&given), expected, "{start}, with the id");
        }
    }

    #[test]
    fn every_kind_that_is_announced_comes_back_as_it_was() {
        for text in every_kind() {
            for at in [0, AT, Minutes::MAX] {
                let made = seal(&key(), &peer(1), at, &addr(&text)).expect(&text);
                assert_eq!(opened(&made), Some((addr(&text), at)));
            }
        }
    }

    #[test]
    fn what_breaks_a_rule_does_not_open() {
        let relayed = format!("{DIRECT}/p2p/{ED25519_RELAY}/p2p-circuit");
        // `text` with one byte of what is encrypted set to another value.
        let with = |text: &str, index: usize, value: u8| {
            let mut plain = write(&peer(1), AT, &addr(text)).unwrap();
            plain[index] = value;
            opened(&dummy_with(&encrypt(&key(), &peer(1), [7; 24], plain)))
        };
        // As it was, and with another kind: what is changed here can be read.
        assert_eq!(with(DIRECT, 0, 1), Some((addr(DIRECT), AT)));
        assert_eq!(
            with(DIRECT, 1, 1),
            Some((addr("/ip4/203.0.113.7/tcp/4001"), AT))
        );
        assert_eq!(with(&relayed, 1, 0b10), Some((addr(&relayed), AT)));

        for version in [0, 2, 255] {
            assert_eq!(with(DIRECT, 0, version), None, "version {version}");
        }
        for bit in 3..8 {
            assert_eq!(with(DIRECT, 1, 1 << bit), None, "bit {bit}");
            assert_eq!(with(&relayed, 1, 0b10 | 1 << bit), None, "bit {bit}");
        }
        // The hash of a relay, and no relay.
        assert_eq!(with(DIRECT, 1, 0b100), None);
        // A relay's bytes, and no relay.
        assert_eq!(with(&relayed, 1, 0), None);
        assert_eq!(with(DIRECT, 24, 1), None);
        assert_eq!(with(DIRECT, 55, 1), None);
        // Port 0: 4001 is 0x0fa1, 256 is 0x0100.
        let port_256 = "/ip4/203.0.113.7/tcp/256";
        assert!(with(port_256, 23, 0).is_some());
        assert_eq!(with(port_256, 22, 0), None);
    }

    #[test]
    fn the_announcer_s_own_id_at_the_end_is_dropped_first() {
        for text in every_kind() {
            let made = sealed(&format!("{text}/p2p/{}", peer(1)));
            assert_eq!(made, sealed(&text));
        }
    }

    #[test]
    fn a_mapped_ipv4_address_is_read_as_ipv4() {
        let made = sealed("/ip6/::ffff:203.0.113.7/udp/4001/quic-v1");
        assert_eq!(opened(&made), Some((addr(DIRECT), AT)));
        // Not every IPv6 address with an IPv4 one at its end is a mapped one.
        let made = sealed("/ip6/::203.0.113.7/tcp/1");
        assert_eq!(opened(&made), Some((addr("/ip6/::203.0.113.7/tcp/1"), AT)));
    }

    #[test]
    fn sealed_ones_are_all_equally_long() {
        let length = sealed(DIRECT).to_vec().len();
        for text in every_kind() {
            let made = sealed(&text);
            assert_eq!(made.to_vec().len(), length, "{text}");
            assert_eq!(bytes(&made).len(), 96, "{text}");
        }
    }

    #[test]
    fn another_kind_of_address_is_not_sealed() {
        let secp256k1 = [&[0x00, 0x25, 0x08, 0x02, 0x12, 0x21, 0x02][..], &[7; 32]].concat();
        let secp256k1 = PeerId::from_bytes(&secp256k1).unwrap();
        // As long as the id of an Ed25519 key, but not one.
        let as_long = [&[0x00, 0x24, 0x08, 0x02, 0x12, 0x20][..], &[7; 32]].concat();
        let as_long = PeerId::from_bytes(&as_long).unwrap();
        for text in [
            String::new(),
            "/ip4/203.0.113.7".into(),
            "/ip4/203.0.113.7/udp/4001".into(),
            "/ip4/203.0.113.7/udp/4001/quic".into(),
            "/ip4/203.0.113.7/udp/4001/quic-v1/webtransport".into(),
            "/ip4/203.0.113.7/tcp/4001/ws".into(),
            "/ip4/203.0.113.7/tcp/0".into(),
            "/ip4/203.0.113.7/udp/0/quic-v1".into(),
            "/dns4/peer.example/tcp/4001".into(),
            "/memory/1".into(),
            "/p2p-circuit".into(),
            format!("/p2p/{}", peer(1)),
            format!("/p2p/{ED25519_RELAY}/p2p-circuit"),
            format!("{DIRECT}/p2p/{}", peer(2)),
            format!("{DIRECT}/p2p-circuit"),
            format!("{DIRECT}/p2p/{secp256k1}/p2p-circuit"),
            format!("{DIRECT}/p2p/{as_long}/p2p-circuit"),
            format!("{DIRECT}/p2p/{ED25519_RELAY}/p2p-circuit/p2p/{}", peer(2)),
            format!("{DIRECT}/p2p/{ED25519_RELAY}/p2p-circuit/p2p-circuit"),
            format!("/dns4/relay.example/tcp/1/p2p/{ED25519_RELAY}/p2p-circuit"),
        ] {
            let made = seal(&key(), &peer(1), AT, &addr(&text));
            assert_eq!(made, None, "{text:?}");
        }
    }
}
