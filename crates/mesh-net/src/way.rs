//! Where the one who invites is, for whoever is invited: it is written behind the code, so that the
//! two meet without the help of any server.
//!
//! It is not encrypted, for the code stands beside it. It is of the inviter's own machine and of its
//! relays, so `Debug` shows nothing of it.
//!
//! In bytes: the version, then how many addresses there are and what kind of id the inviter has, that
//! id (32), the addresses, and a check (4). Of each address the flags, the IP address (4 or 16), the port
//! (2), and the relay's key or hash (32) if there is one.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use libp2p::{Multiaddr, PeerId};
use sha2::{Digest, Sha256};

use crate::base32;
use crate::route::{RELAYED, Route, id_bytes, id_of};

const VERSION: u8 = 1;
const CHECK_LABEL: &[u8] = b"mesh-net/v1/way";
const CHECK: usize = 4;

/// The two lowest bits of the second byte are the number of addresses.
const COUNT: u8 = 0b11;
const MOST_ADDRS: usize = 3;
/// The inviter's id is the SHA-256 hash of its key, not an Ed25519 key.
const HASHED: u8 = 1 << 2;

/// Beside the flags of a [`Route`].
const IPV4: u8 = 1 << 3;

/// Three through relays with an IPv6 address.
const MOST_BYTES: usize = 2 + 32 + MOST_ADDRS * (1 + 16 + 2 + 32) + CHECK;

/// Who invites, and up to 3 addresses where that machine can be dialled.
///
/// `Display` writes it for an invitation, in letters and digits alone. What is read is as somebody else
/// wrote it: each address is judged like one from a lookup before it is dialled.
#[derive(Clone, PartialEq, Eq)]
pub struct Way {
    pub(crate) peer: PeerId,
    /// The best first.
    pub(crate) addrs: Vec<Multiaddr>,
}

/// A text is no way, or not all of one is there. It says no more, for the text may be most of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WayError;

impl Way {
    /// Whom it leads to.
    pub fn peer_id(&self) -> PeerId {
        self.peer
    }

    /// To `peer` by the first 3 of `addrs` that can be written. `None` if none can.
    pub(crate) fn new(peer: PeerId, addrs: impl IntoIterator<Item = Multiaddr>) -> Option<Self> {
        id_bytes(&peer)?;
        let addrs = addrs.into_iter();
        let addrs = addrs.filter(|addr| Route::of(&peer, addr).is_some());
        let addrs: Vec<_> = addrs.take(MOST_ADDRS).collect();
        (!addrs.is_empty()).then_some(Self { peer, addrs })
    }

    fn bytes(&self) -> Option<Vec<u8>> {
        let (hashed, id) = id_bytes(&self.peer)?;
        let kind = if hashed { HASHED } else { 0 };
        let mut bytes = vec![VERSION, kind | u8::try_from(self.addrs.len()).ok()?];
        bytes.extend(id);
        for addr in &self.addrs {
            let route = Route::of(&self.peer, addr)?;
            match route.ip.to_ipv4_mapped() {
                Some(ip) => {
                    bytes.push(route.flags | IPV4);
                    bytes.extend(ip.octets());
                }
                None => {
                    bytes.push(route.flags);
                    bytes.extend(route.ip.octets());
                }
            }
            bytes.extend(route.port.to_be_bytes());
            if route.flags & RELAYED != 0 {
                bytes.extend(route.relay);
            }
        }
        let check = check(&bytes);
        bytes.extend(check);
        Some(bytes)
    }

    /// The way that `bytes` begin with, and what is behind it.
    fn read(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (&[version, kind], rest) = bytes.split_first_chunk()?;
        let count = usize::from(kind & COUNT);
        if version != VERSION || kind & !(COUNT | HASHED) != 0 || count == 0 {
            return None;
        }
        let (id, mut rest) = rest.split_first_chunk()?;
        let peer = id_of(kind & HASHED != 0, id)?;
        let mut addrs = Vec::new();
        for _ in 0..count {
            let addr;
            (addr, rest) = read_addr(rest)?;
            addrs.push(addr);
        }
        let (given, behind) = rest.split_first_chunk::<CHECK>()?;
        let checked = &bytes[..bytes.len() - rest.len()];
        (*given == check(checked)).then_some((Self { peer, addrs }, behind))
    }
}

fn read_addr(bytes: &[u8]) -> Option<(Multiaddr, &[u8])> {
    let (&flags, rest) = bytes.split_first()?;
    let (ip, rest) = if flags & IPV4 != 0 {
        let (ip, rest) = rest.split_first_chunk::<4>()?;
        (Ipv4Addr::from(*ip).to_ipv6_mapped(), rest)
    } else {
        let (ip, rest) = rest.split_first_chunk::<16>()?;
        (Ipv6Addr::from(*ip), rest)
    };
    let (port, rest) = rest.split_first_chunk()?;
    let (relay, rest) = if flags & RELAYED != 0 {
        let (relay, rest) = rest.split_first_chunk()?;
        (*relay, rest)
    } else {
        ([0; 32], rest)
    };
    let route = Route {
        flags: flags & !IPV4,
        ip,
        port: u16::from_be_bytes(*port),
        relay,
    };
    Some((route.addr()?, rest))
}

fn check(bytes: &[u8]) -> [u8; CHECK] {
    let hash = Sha256::new()
        .chain_update(CHECK_LABEL)
        .chain_update(bytes)
        .finalize();
    [hash[0], hash[1], hash[2], hash[3]]
}

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = self.bytes().ok_or(fmt::Error)?;
        f.write_str(&base32::written(&bytes))
    }
}

/// The way that `text` begins with. Whatever stands between its characters does not matter, and what
/// comes behind them neither: programs that pass a text on break its lines, and people write around it.
impl FromStr for Way {
    type Err = WayError;

    fn from_str(text: &str) -> Result<Self, WayError> {
        let values = text.chars().filter_map(base32::value);
        let values: Vec<_> = values.take(base32::characters(MOST_BYTES)).collect();
        let bytes = base32::read(&values);
        let (way, behind) = Self::read(&bytes).ok_or(WayError)?;
        // The bits that its last character has left are 0, or that is another one than was written.
        let length = bytes.len() - behind.len();
        let characters = base32::characters(length);
        let left = characters * 5 - length * 8;
        if values[characters - 1] & ((1 << left) - 1) != 0 {
            return Err(WayError);
        }
        Ok(way)
    }
}

impl fmt::Debug for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

impl fmt::Display for WayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("it does not say where a machine is")
    }
}

impl std::error::Error for WayError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::examples::peer;

    const RSA: &str = "QmbLHAnMoJPWSCR5Zhtx6BHJX9KiKNN6tpvbUcqanj75Nb";
    /// Computed apart from the code.
    const FIXED: &str = "04102081040G2081040G2081040G2081040G2081040G2081040G208BSC0721RFM41G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G6010046VG0000000000000000007RF5JT6BCJ8";

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    fn through(at: &str, relay: impl fmt::Display) -> Multiaddr {
        addr(&format!("{at}/p2p/{relay}/p2p-circuit"))
    }

    fn way() -> Way {
        let addrs = [
            through("/ip4/203.0.113.7/tcp/4001", peer(3)),
            addr("/ip6/2001:db8::7/udp/50123/quic-v1"),
        ];
        Way::new(peer(1), addrs).unwrap()
    }

    /// `assert_eq!` would print where somebody is.
    #[track_caller]
    fn assert_reads(text: &str, expected: &Way) {
        assert!(text.parse() == Ok(expected.clone()), "it is not read");
    }

    /// The text of a way that says this, with a check that holds.
    fn with_check(mut bytes: Vec<u8>) -> String {
        bytes.truncate(bytes.len() - CHECK);
        let check = check(&bytes);
        bytes.extend(check);
        base32::written(&bytes)
    }

    #[test]
    fn a_way_is_written_the_same_for_ever() {
        assert_eq!(way().to_string(), FIXED);
        assert_reads(FIXED, &way());
    }

    #[test]
    fn every_kind_of_address_and_of_machine_is_read_as_it_was_written() {
        for ip in ["/ip4/203.0.113.7", "/ip6/2001:db8::7"] {
            for at in ["/udp/4001/quic-v1", "/tcp/65535"].map(|at| format!("{ip}{at}")) {
                for one in [addr(&at), through(&at, peer(3)), through(&at, RSA)] {
                    for inviter in [peer(1), RSA.parse().unwrap()] {
                        for count in 1..=3 {
                            let way = Way::new(inviter, vec![one.clone(); count]).unwrap();
                            assert_eq!(way.addrs.len(), count);
                            assert_reads(&way.to_string(), &way);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_way_has_the_first_3_addresses_that_can_be_written() {
        let direct = |port: u16| addr(&format!("/ip4/203.0.113.7/tcp/{port}"));
        let name = addr("/dns4/anna.example/tcp/1");
        let addrs = [
            name.clone(),
            direct(1),
            direct(0),
            direct(2),
            direct(3),
            direct(4),
        ];
        let way = Way::new(peer(1), addrs).unwrap();
        assert!(way.addrs == [direct(1), direct(2), direct(3)]);
        assert!(Way::new(peer(1), [name]).is_none());
        assert!(Way::new(peer(1), []).is_none());
        // The longest there is, in one message of any messenger.
        let longest = through("/ip6/2001:db8::7/tcp/1", peer(3));
        let longest = Way::new(peer(1), vec![longest; 3]).unwrap().to_string();
        assert_eq!(longest.len(), base32::characters(MOST_BYTES));
        assert_eq!(longest.len(), 306);
    }

    #[test]
    fn what_stands_between_and_behind_it_does_not_matter() {
        let text = way().to_string();
        let lines: Vec<_> = text.as_bytes().chunks(50).collect();
        let lines = lines.iter().map(|line| std::str::from_utf8(line).unwrap());
        let lines: Vec<_> = lines.collect();
        for changed in [
            text.to_lowercase(),
            text.replace('0', "O").replace('1', "l"),
            lines.join("\r\n"),
            lines.join("\n> "),
            lines.join("\u{200B}"),
            lines.join("-"),
            format!("{text}.”"),
            format!("{text}\nSee you there"),
            format!(" {text}{text}"),
        ] {
            assert_reads(&changed, &way());
        }
    }

    #[test]
    fn a_way_with_anything_missing_or_changed_is_none() {
        let text = way().to_string();
        for end in 0..text.len() {
            assert!(text[..end].parse::<Way>().is_err(), "{end} characters");
            assert!(text[end + 1..].parse::<Way>().is_err(), "from {end}");
        }
        for at in 0..text.len() {
            for other in ["0", "Z", "U", ""] {
                let mut changed = text.clone();
                changed.replace_range(at..=at, other);
                assert!(changed == text || changed.parse::<Way>().is_err(), "{at}");
            }
        }
    }

    /// Whoever writes one can make the check hold.
    #[test]
    fn a_way_that_says_what_cannot_be_is_none() {
        let good = way().bytes().unwrap();
        let read = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = good.clone();
            change(&mut bytes);
            with_check(bytes).parse::<Way>()
        };
        assert!(read(&|_| ()) == Ok(way()));
        let first = 34;
        let bad: [&dyn Fn(&mut Vec<u8>); 8] = [
            &|bytes| bytes[0] = 2,
            // No address, and one more than there is.
            &|bytes| bytes[1] = 0,
            &|bytes| bytes[1] = 3,
            &|bytes| bytes[1] |= 1 << 3,
            &|bytes| bytes[first] |= 1 << 4,
            // A port of 0.
            &|bytes| bytes[first + 5..first + 7].fill(0),
            // The hash of a relay, and none.
            &|bytes| bytes[first + 39] |= 1 << 2,
            &|bytes| bytes.truncate(34 + CHECK),
        ];
        for (index, change) in bad.into_iter().enumerate() {
            assert!(read(change) == Err(WayError), "{index}");
        }
    }

    #[test]
    fn any_text_is_dealt_with() {
        for text in [
            "",
            "+",
            "é",
            "\u{0}",
            &"0".repeat(100_000),
            &"04".repeat(100_000),
        ] {
            assert!(text.parse::<Way>().is_err());
        }
        let mut random = [0; 256];
        for _ in 0..2000 {
            getrandom::fill(&mut random).unwrap();
            // As far as the version and the count go.
            (random[0], random[1]) = (VERSION, random[1] & (COUNT | HASHED));
            assert!(base32::written(&random).parse::<Way>().is_err());
            let length = 40 + usize::from(random[2]) % 200;
            let _ = with_check(random[..length].to_vec()).parse::<Way>();
        }
    }

    #[test]
    fn debug_output_hides_the_way() {
        assert_eq!(format!("{:?}", way()), "…");
        assert_eq!(format!("{:#?}", Some(way())), "Some(\n    …,\n)");
        assert_eq!(format!("{WayError:?}"), "WayError");
    }
}
