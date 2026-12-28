//! What a node keeps from one run to the next: who its friends are and where they were, and the ports
//! and the relay that it had itself, so that what they know of it stays good.
//!
//! It is all about addresses of people, so `Debug` shows how many there are and nothing else.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::num::NonZeroU16;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use libp2p::multiaddr::Protocol;
use libp2p::{Multiaddr, PeerId};
use serde::{Deserialize, Serialize};

use crate::seal::Minutes;
use crate::{NetworkId, Way};

/// Of the form that is written. One with another number is not read.
const VERSION: u32 = 1;
/// Far more than 64 friends in each of the few networks that somebody joins take, in bytes.
const MOST_BYTES: usize = 1024 * 1024;
const MOST_NETWORKS: usize = 256;
/// Friends kept of one network.
pub(crate) const MOST_FRIENDS: usize = 64;
/// Addresses kept with the time at which the friend announced them.
pub(crate) const MOST_SAID: usize = 4;
/// Who was not met for this long is forgotten.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(90 * 24 * 3600);

/// The time of an address that nobody announced: where a friend was reached in an earlier run.
pub(crate) const NO_TIME: Minutes = 0;
/// The time of what a way says, which nobody announced either. It is one all the same, or the address
/// would not be kept once the inviter is a friend. Whatever has a later time was announced, and counts
/// as later than these two, whichever clock is wrong.
pub(crate) const LONG_AGO: Minutes = 1;

/// What a node is to have again when it is started the next time.
#[derive(Clone, Default, PartialEq)]
pub struct Memory {
    pub ports: Ports,
    pub relay: Option<KnownRelay>,
    /// Those of each network, sorted by peer id.
    pub networks: BTreeMap<NetworkId, Vec<Friend>>,
}

/// Where a node listens, on every interface, over IPv4 and IPv6.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Ports {
    pub udp: Option<u16>,
    pub tcp: Option<u16>,
}

/// A relay through which a friend has reached this node.
#[derive(Clone, PartialEq)]
pub struct KnownRelay {
    pub(crate) peer: PeerId,
    /// Without the peer id.
    pub(crate) addr: Multiaddr,
}

/// A machine that has proven that it holds the code of a network. Or one that an invitation names, which
/// is yet to do so: it is made of a [`Way`], and is never part of a [`Memory`].
#[derive(Clone, PartialEq)]
pub struct Friend {
    pub peer_id: PeerId,
    /// It has.
    pub(crate) has_proven: bool,
    /// When it was last connected, in whole seconds.
    pub last_met: SystemTime,
    /// Where it said that it is, each with the time at which it did. The latest first.
    pub(crate) said: Vec<(Multiaddr, Minutes)>,
    /// Where this machine last reached it directly. Nobody knows since when it is there.
    pub(crate) reached: Option<Multiaddr>,
}

/// How it is written.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    ports: FilePorts,
    relay: Option<FileRelay>,
    networks: BTreeMap<String, Vec<FileFriend>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePorts {
    udp: Option<NonZeroU16>,
    tcp: Option<NonZeroU16>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRelay {
    peer: String,
    address: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileFriend {
    peer: String,
    /// In seconds since 1970.
    last_met: u64,
    /// Each with its time in minutes since 1970.
    said: Vec<(String, Minutes)>,
    reached: Option<String>,
}

impl Memory {
    /// What [`Self::written`] gave. Whoever can change the file can have it say anything, so the
    /// error names nothing that is in it, and every address is judged again before it is dialled.
    pub fn read(json: &[u8]) -> Result<Self, String> {
        if json.len() > MOST_BYTES {
            return Err(format!("it is larger than {MOST_BYTES} bytes"));
        }
        let file: File = serde_json::from_slice(json).map_err(|error| {
            // Its own message can quote what is there.
            let (line, column) = (error.line(), error.column());
            format!("line {line}, column {column} is not as it should be")
        })?;
        if file.version != VERSION {
            return Err("it is of another version".into());
        }
        if file.networks.len() > MOST_NETWORKS {
            return Err(format!("it has more than {MOST_NETWORKS} networks"));
        }
        let mut networks = BTreeMap::new();
        for (id, friends) in file.networks {
            let id = id.parse().map_err(|_| "an id of a network is none")?;
            let friends = friends.into_iter().map(FileFriend::read);
            let mut friends = friends.collect::<Result<_, _>>()?;
            keep_last_met(&mut friends, SystemTime::now());
            networks.insert(id, friends);
        }
        Ok(Self {
            ports: Ports {
                udp: file.ports.udp.map(NonZeroU16::get),
                tcp: file.ports.tcp.map(NonZeroU16::get),
            },
            relay: file.relay.map(FileRelay::read).transpose()?,
            networks,
        })
    }

    /// As JSON. It holds network ids, peer ids, addresses and times.
    pub fn written(&self) -> Vec<u8> {
        let friends = |friends: &Vec<Friend>| friends.iter().map(FileFriend::of).collect();
        let file = File {
            version: VERSION,
            ports: FilePorts {
                udp: self.ports.udp.and_then(NonZeroU16::new),
                tcp: self.ports.tcp.and_then(NonZeroU16::new),
            },
            relay: self.relay.as_ref().map(|relay| FileRelay {
                peer: relay.peer.to_string(),
                address: relay.addr.to_string(),
            }),
            networks: self
                .networks
                .iter()
                .map(|(id, of_network)| (id.to_string(), friends(of_network)))
                .collect(),
        };
        serde_json::to_vec(&file).expect("every key in it is a text")
    }

    /// Forgets the friends that were not met for 90 days, and of each network all but the 64 met last.
    /// A time later than `now` counts as now, but stays what it is: it may be this clock that is wrong, and
    /// be right the next time. Only a meeting changes it.
    pub fn tidy(&mut self, now: SystemTime) {
        for friends in self.networks.values_mut() {
            tidy(friends, now);
        }
    }
}

/// [`Memory::tidy`] for one network.
pub(crate) fn tidy(friends: &mut Vec<Friend>, now: SystemTime) {
    friends.retain(|friend| {
        // An error for a later one.
        let since = now.duration_since(friend.last_met);
        since.unwrap_or_default() <= FORGOTTEN_AFTER
    });
    keep_last_met(friends, now);
}

/// By this friends are in the order in which they were met. All that are later than `now` count as now; if
/// it is this clock that is wrong, what they say themselves still tells one from the other.
pub(crate) fn met_by(friend: &Friend, now: SystemTime) -> (SystemTime, SystemTime) {
    (friend.last_met.min(now), friend.last_met)
}

/// Keeps so many of them as there is room for, each once, and sorts them by peer id.
fn keep_last_met(friends: &mut Vec<Friend>, now: SystemTime) {
    friends.sort_by_key(|friend| Reverse(met_by(friend, now)));
    let mut kept = HashSet::new();
    friends.retain(|friend| kept.len() < MOST_FRIENDS && kept.insert(friend.peer_id));
    friends.sort_by_key(|friend| friend.peer_id);
}

fn peer(text: &str) -> Result<PeerId, String> {
    text.parse().map_err(|_| "an id of a peer is none".into())
}

fn address(text: &str) -> Result<Multiaddr, String> {
    text.parse().map_err(|_| "an address is none".into())
}

impl FileRelay {
    fn read(self) -> Result<KnownRelay, String> {
        let addr = address(&self.address)?;
        if addr.iter().any(|part| matches!(part, Protocol::P2p(_))) {
            return Err("the address of the relay names a peer".into());
        }
        Ok(KnownRelay {
            peer: peer(&self.peer)?,
            addr,
        })
    }
}

impl FileFriend {
    fn of(friend: &Friend) -> Self {
        let said = friend.said.iter();
        // A clock that is before 1970 counts as at its beginning.
        let last_met = friend.last_met.duration_since(UNIX_EPOCH);
        Self {
            peer: friend.peer_id.to_string(),
            last_met: last_met.unwrap_or_default().as_secs(),
            said: said.map(|(addr, at)| (addr.to_string(), *at)).collect(),
            reached: friend.reached.as_ref().map(Multiaddr::to_string),
        }
    }

    fn read(self) -> Result<Friend, String> {
        if self.said.len() > MOST_SAID {
            return Err(format!("a friend has more than {MOST_SAID} addresses"));
        }
        let last_met = UNIX_EPOCH.checked_add(Duration::from_secs(self.last_met));
        let said = self.said.iter();
        let said = said.map(|(addr, at)| Ok((address(addr)?, *at)));
        Ok(Friend {
            peer_id: peer(&self.peer)?,
            has_proven: true,
            last_met: last_met.ok_or("a time is past all clocks")?,
            said: said.collect::<Result<_, String>>()?,
            reached: self.reached.as_deref().map(address).transpose()?,
        })
    }
}

impl fmt::Debug for Memory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ports = [self.ports.udp, self.ports.tcp];
        f.debug_struct("Memory")
            .field("ports", &ports.iter().flatten().count())
            .field("relay", &self.relay.is_some())
            .field("networks", &self.networks.len())
            .field("friends", &self.networks.values().flatten().count())
            .finish()
    }
}

impl fmt::Debug for Ports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ports(…)")
    }
}

impl fmt::Debug for KnownRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KnownRelay(…)")
    }
}

impl fmt::Debug for Friend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let addrs = self.said.iter().map(|(addr, _)| addr).chain(&self.reached);
        write!(f, "Friend({} addresses)", addrs.count())
    }
}

impl Friend {
    /// `said` is in the order in which it is to be kept.
    pub(crate) fn new(
        peer_id: PeerId,
        last_met: SystemTime,
        said: Vec<(Multiaddr, Minutes)>,
        reached: Option<Multiaddr>,
    ) -> Self {
        Self {
            peer_id,
            has_proven: true,
            last_met,
            said,
            reached,
        }
    }
}

/// The inviter, for whoever is invited: listed and dialled from the moment of joining, and remembered once
/// it has proven itself.
impl From<Way> for Friend {
    fn from(Way { peer, addrs }: Way) -> Self {
        let said = addrs.into_iter().map(|addr| (addr, LONG_AGO)).collect();
        Self {
            has_proven: false,
            ..Self::new(peer, SystemTime::now(), said, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::examples::{hex, peer};

    const AT: Minutes = 29_712_345;
    const DAY: Duration = Duration::from_secs(24 * 3600);

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    fn time(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn now() -> SystemTime {
        time(1_782_740_700)
    }

    fn id(byte: u8) -> NetworkId {
        hex(&[byte; 8]).parse().unwrap()
    }

    fn relayed() -> Multiaddr {
        let relay = peer(9);
        addr(&format!("/ip4/82.64.1.7/tcp/4001/p2p/{relay}/p2p-circuit"))
    }

    fn friend(byte: u8, last_met: SystemTime) -> Friend {
        Friend::new(peer(byte), last_met, Vec::new(), None)
    }

    /// With something in every place.
    fn full() -> Memory {
        let said = vec![
            (relayed(), AT),
            (addr("/ip4/82.64.1.2/udp/50123/quic-v1"), AT - 3),
            (addr("/ip6/2a01:e0a::1/tcp/50124"), AT - 4),
        ];
        let reached = Some(addr("/ip4/82.64.1.2/tcp/50125"));
        let friends = vec![
            Friend::new(peer(1), now(), said, reached),
            friend(2, time(0)),
        ];
        Memory {
            ports: Ports {
                udp: Some(50_321),
                tcp: Some(65_535),
            },
            relay: Some(KnownRelay {
                peer: peer(9),
                addr: addr("/ip4/82.64.1.7/tcp/4001"),
            }),
            networks: BTreeMap::from([(id(1), friends), (id(2), Vec::new())]),
        }
    }

    /// Without what is in it: it could be a real one.
    #[track_caller]
    fn refused(json: &[u8]) -> String {
        match Memory::read(json) {
            Ok(_) => panic!("{} bytes were read", json.len()),
            Err(why) => why,
        }
    }

    #[test]
    fn it_reads_what_it_writes() {
        for memory in [Memory::default(), full()] {
            let written = memory.written();
            let read = Memory::read(&written).expect("it is what was written");
            assert!(read == memory);
            assert_eq!(read.written(), written);
        }
        // A half second is not kept, and does not come back as a change either.
        let mut memory = full();
        let friends = memory.networks.get_mut(&id(1)).unwrap();
        friends[0].last_met += Duration::from_millis(500);
        assert_eq!(memory.written(), full().written());
        // From before 1970, by a clock that was wrong.
        friends_of(&mut memory)[0].last_met = UNIX_EPOCH - DAY;
        let mut read = Memory::read(&memory.written()).unwrap();
        assert_eq!(friends_of(&mut read)[0].last_met, UNIX_EPOCH);
    }

    fn friends_of(memory: &mut Memory) -> &mut Vec<Friend> {
        memory.networks.get_mut(&id(1)).unwrap()
    }

    #[test]
    fn a_memory_that_is_half_or_odd_is_an_error_and_never_a_panic() {
        let written = full().written();
        for end in 0..written.len() {
            refused(&written[..end]);
        }
        // Any byte another one: it is read or it is not.
        for at in 0..written.len() {
            for byte in [0, b'0', b'9', b'"', b'-', b'/', b'}', 0xff] {
                let mut odd = written.clone();
                odd[at] = byte;
                let _ = Memory::read(&odd);
            }
        }

        let text = String::from_utf8(written).unwrap();
        let with = |from: &str, to: &str| {
            assert!(text.contains(from), "there is no {from}");
            text.replacen(from, to, 1)
        };
        let named = format!("\"{}\"", id(1));
        let met = "\"last_met\":1782740700";
        let odd = [
            ("no JSON", "hello".into()),
            ("another kind", "[]".into()),
            ("nothing in it", "{}".into()),
            ("another version", with("\"version\":1", "\"version\":2")),
            ("a port of 0", with("50321", "0")),
            ("a port too high", with("50321", "65536")),
            ("no id of a network", with(&named, "\"0101\"")),
            ("no id of a peer", with(&peer(1).to_string(), "somebody")),
            ("no address", with("/tcp/50125", "/tcp/x")),
            (
                "a relay at somebody else",
                with("/tcp/4001\"", &format!("/tcp/4001/p2p/{}\"", peer(8))),
            ),
            ("a time below 0", with(met, "\"last_met\":-1")),
            (
                "a time past all clocks",
                with(met, &format!("\"last_met\":{}", u64::MAX)),
            ),
            ("something more", with(met, &format!("{met},\"name\":1"))),
            ("deep", "[".repeat(100_000)),
        ];
        for (what, json) in odd {
            let why = refused(json.as_bytes());
            for secret in ["82.64", "2a01", "5012", "somebody", "12D3"] {
                assert!(!why.contains(secret), "{what}: {why}");
            }
        }

        // One friend with more addresses than are ever written.
        let mut many = full();
        let said = (1..=5).map(|port| (addr(&format!("/ip4/82.64.1.2/tcp/{port}")), AT));
        friends_of(&mut many)[0].said = said.collect();
        refused(&many.written());
        // More networks than anybody has.
        let mut many = Memory::default();
        for n in 0..=MOST_NETWORKS as u64 {
            let id = hex(&n.to_be_bytes()).parse().unwrap();
            many.networks.insert(id, Vec::new());
        }
        refused(&many.written());
        // Larger than any, though it is right.
        let mut large = full().written();
        large.resize(MOST_BYTES + 1, b' ');
        refused(&large);
        large.pop();
        assert!(Memory::read(&large).is_ok());
    }

    /// Nobody writes such a thing, but it takes no more room for it.
    #[test]
    fn of_too_many_friends_the_64_met_last_are_read_and_each_once() {
        let mut memory = full();
        let friends = friends_of(&mut memory);
        *friends = (0..200).map(|n| friend(n, time(u64::from(n)))).collect();
        friends.push(friend(199, time(1)));
        let mut read = Memory::read(&memory.written()).unwrap();
        let read: Vec<_> = friends_of(&mut read).iter().map(|f| f.last_met).collect();
        assert_eq!(read, (136..200).map(time).collect::<Vec<_>>());
    }

    #[test]
    fn debug_shows_no_address() {
        let memory = full();
        let friends = &memory.networks[&id(1)];
        let shown = [
            format!("{memory:?} {memory:#?}"),
            format!("{:?} {:?}", memory.ports, memory.relay),
            format!("{:?}", friends[0]),
        ];
        let shown = shown.concat();
        let ids = [peer(1), peer(2), peer(9)].map(|peer| peer.to_string());
        let mut secrets = vec!["82.64", "2a01", "50321", "65535", "5012", "4001"];
        secrets.extend(ids.iter().map(String::as_str));
        for secret in secrets {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert_eq!(
            format!("{memory:?}"),
            "Memory { ports: 2, relay: true, networks: 2, friends: 2 }"
        );
    }

    #[test]
    fn tidy_drops_after_90_days_and_keeps_the_64_met_last() {
        let hour = Duration::from_secs(3600);
        let met = |memory: &Memory| {
            let friends = memory.networks[&id(1)].iter();
            friends.map(|f| (f.peer_id, f.last_met)).collect::<Vec<_>>()
        };
        let mut memory = full();
        *friends_of(&mut memory) = vec![
            friend(1, now() - 90 * DAY),
            friend(2, now() - 90 * DAY - hour),
            friend(3, now() + DAY),
        ];
        memory.tidy(now());
        let ahead = (peer(3), now() + DAY);
        assert_eq!(met(&memory), [(peer(1), now() - 90 * DAY), ahead]);
        memory.tidy(now() + hour);
        assert_eq!(met(&memory), [ahead]);
        // By a clock that is years behind all are of later. Nothing is to come of that once it is right.
        memory.tidy(now() - 2000 * DAY);
        assert_eq!(met(&memory), [ahead]);
        memory.tidy(now() + 91 * DAY);
        assert_eq!(met(&memory), [ahead]);
        memory.tidy(now() + 92 * DAY);
        assert_eq!(met(&memory), []);
        assert_eq!(memory.networks.len(), 2, "it is still joined");
        assert!((memory.ports, &memory.relay) == (full().ports, &full().relay));

        // Those met last are not the first in the list.
        *friends_of(&mut memory) = (0..70)
            .map(|n| friend(n, now() - hour * (u32::from(n) * 7 % 70)))
            .collect();
        memory.tidy(now());
        let kept = met(&memory);
        assert_eq!(kept.len(), 64);
        assert!(kept.iter().all(|(_, at)| *at > now() - hour * 64));
        assert!(kept.is_sorted());
    }
}
