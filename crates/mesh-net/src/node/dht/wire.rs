//! The messages of `/ipfs/kad/1.0.0`, in protobuf, without the length that goes before each.
//!
//! Those that come in may say anything. They are read piece by piece, and no more is held of one
//! than the value that is being read and what was taken from those before. An entry about one peer
//! may be as long as the message: servers keep every address that a machine announced within a day,
//! and it seals them anew each time.

use std::collections::BTreeMap;
use std::io;

use libp2p::{Multiaddr, PeerId};

use super::codec::{Announcer, Answer};
use crate::Link;
use crate::addr::link_of;
use crate::node::discovery::Key;
use crate::node::machines::{Addrs, best_of};
use crate::node::swarm::without_peer;
use crate::seal::{self, Minutes, Sealed};

/// What a message is for.
const ADD_PROVIDER: u64 = 2;
const GET_PROVIDERS: u64 = 3;
const FIND_NODE: u64 = 4;

/// The fields of a message.
const TYPE: u32 = 1;
const KEY: u32 = 2;
const CLOSER_PEERS: u32 = 8;
const PROVIDER_PEERS: u32 = 9;

/// The fields of an entry, which is about one peer.
const ID: u32 = 1;
const ADDRS: u32 = 2;

/// A longer id or address in an entry is passed over. A sealed address has some 150 bytes.
const VALUE_AT_MOST: usize = 1024;
/// Of the servers in one answer.
const SERVERS_AT_MOST: usize = 20;
/// Of the addresses of one server.
const ADDRS_AT_MOST: usize = 32;
/// Of the machines in one answer with an address that opens. Only a holder of the code can make one
/// up, and none can take the room of another, for of each only the best addresses are kept.
const MACHINES_AT_MOST: usize = 512;
/// So many that open are gathered before the best of them are chosen.
const CHOSEN_FROM: usize = 64;
/// Sealed addresses held of an entry until its id has come, without which none can be opened.
/// Servers write the id first. From one that does not, these are looked at and no more.
const HELD_AT_MOST: usize = 512;

/// What is no message of the network.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Rubbish;

impl From<Rubbish> for io::Error {
    fn from(_: Rubbish) -> Self {
        Self::new(io::ErrorKind::InvalidData, "not a message of the network")
    }
}

/// Who announces `key`, and which servers are nearer to it?
pub(super) fn ask(key: &Key) -> Vec<u8> {
    about(GET_PROVIDERS, key)
}

/// Which servers are nearer to `key`?
pub(super) fn nearer(key: &Key) -> Vec<u8> {
    about(FIND_NODE, key)
}

/// `me` announces `key`, at `addrs`.
pub(super) fn tell(key: &Key, me: &PeerId, addrs: &[Multiaddr]) -> Vec<u8> {
    let mut entry = Vec::new();
    put_bytes(&mut entry, ID, &me.to_bytes());
    for addr in addrs {
        put_bytes(&mut entry, ADDRS, addr.as_ref());
    }
    let mut out = about(ADD_PROVIDER, key);
    put_bytes(&mut out, PROVIDER_PEERS, &entry);
    out
}

fn about(kind: u64, key: &Key) -> Vec<u8> {
    let mut out = Vec::new();
    put_number(&mut out, u64::from(TYPE << 3));
    put_number(&mut out, kind);
    put_bytes(&mut out, KEY, key);
    out
}

fn put_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    put_number(out, u64::from(field << 3 | 2));
    put_number(out, bytes.len() as u64);
    out.extend(bytes);
}

/// Seven bits a byte, the lowest first. All bytes but the last have the highest bit set.
pub(super) fn put_number(out: &mut Vec<u8>, mut number: u64) {
    while number >= 0x80 {
        out.push(number as u8 | 0x80);
        number >>= 7;
    }
    out.push(number as u8);
}

/// A number that is being read.
#[derive(Default)]
pub(super) struct Number {
    value: u64,
    bytes: u32,
}

impl Number {
    /// Takes the next byte. Gives the number if that was its last, and is ready for another.
    pub(super) fn push(&mut self, byte: u8) -> Result<Option<u64>, Rubbish> {
        // Of 64 bits the tenth byte has the last one.
        if self.bytes == 9 && byte > 1 {
            return Err(Rubbish);
        }
        self.value |= u64::from(byte & 0x7f) << (7 * self.bytes);
        self.bytes += 1;
        if byte & 0x80 != 0 {
            return Ok(None);
        }
        Ok(Some(std::mem::take(self).value))
    }
}

/// How long a field's value is.
enum Extent {
    /// It is a number.
    Number,
    /// This many bytes.
    Fixed(u64),
    /// As many bytes as the number before them says.
    Counted,
}

/// What stands before a value: which field it is, and how long.
fn field_of(tag: u64) -> Result<(u32, Extent), Rubbish> {
    let tag = u32::try_from(tag).map_err(|_| Rubbish)?;
    let extent = match tag & 7 {
        0 => Extent::Number,
        1 => Extent::Fixed(8),
        2 => Extent::Counted,
        5 => Extent::Fixed(4),
        _ => return Err(Rubbish),
    };
    match tag >> 3 {
        0 => Err(Rubbish),
        field => Ok((field, extent)),
    }
}

/// Reads an answer in pieces of any size.
pub(super) struct Reader {
    /// Without it announcers are passed over.
    opens: Option<Opens>,
    at: At,
    /// The tag, length or value that is being read.
    number: Number,
    /// What has come of the id or the address that is being read.
    value: Vec<u8>,
    /// The one that is being read.
    entry: Option<Entry>,
    /// The best addresses of each machine that has one that opens.
    found: BTreeMap<PeerId, Addrs>,
    answer: Answer,
}

/// What it takes to read what the members of a network have sealed.
pub(super) struct Opens {
    pub announcement: [u8; 32],
    /// This PC's clock. The addresses with the latest times are the best.
    pub clock: Minutes,
}

/// What comes next, in the message or in the entry.
enum At {
    Tag,
    /// A value of no interest.
    Number,
    /// The length of this field.
    Length(u32),
    /// This many more bytes of an id or an address.
    Value(Part, usize),
    /// This many more bytes of no interest.
    Passing(u64),
}

#[derive(Clone, Copy)]
enum Part {
    Id,
    Addr,
}

/// What is known of a peer until its entry ends.
struct Entry {
    /// Bytes to come.
    left: u64,
    /// The first that is one.
    peer: Option<PeerId>,
    of: Of,
}

enum Of {
    /// Those that this node has a transport for.
    Server(Vec<Multiaddr>),
    Announcer {
        /// Until the id comes.
        held: Vec<Sealed>,
        opened: Addrs,
    },
}

impl Reader {
    pub(super) fn new(opens: Option<Opens>) -> Self {
        Self {
            opens,
            at: At::Tag,
            number: Number::default(),
            value: Vec::new(),
            entry: None,
            found: BTreeMap::new(),
            answer: Answer::default(),
        }
    }

    /// After an error nothing more is to be fed.
    pub(super) fn feed(&mut self, mut bytes: &[u8]) -> Result<(), Rubbish> {
        while !bytes.is_empty() {
            let len = match self.at {
                At::Value(_, left) => left.min(bytes.len()),
                At::Passing(left) => {
                    usize::try_from(left).map_or(bytes.len(), |n| n.min(bytes.len()))
                }
                At::Tag | At::Number | At::Length(_) => 1,
            };
            let (taken, rest) = bytes.split_at(len);
            bytes = rest;
            // A field that would be longer than its entry was refused at its length.
            if let Some(entry) = &mut self.entry {
                entry.left -= len as u64;
            }
            match self.at {
                At::Value(part, left) => {
                    self.value.extend(taken);
                    self.at = At::Value(part, left - len);
                }
                At::Passing(left) => self.at = At::Passing(left - len as u64),
                At::Tag | At::Number | At::Length(_) => {
                    if let Some(number) = self.number.push(taken[0])? {
                        self.at = self.after(number)?;
                    }
                }
            }
            match self.at {
                At::Value(part, 0) => {
                    self.take_value(part);
                    self.at = At::Tag;
                }
                At::Passing(0) => self.at = At::Tag,
                _ => {}
            }
            if self.entry.as_ref().is_some_and(|entry| entry.left == 0) {
                if !self.is_between_fields() {
                    return Err(Rubbish);
                }
                self.end_entry();
            }
        }
        Ok(())
    }

    fn is_between_fields(&self) -> bool {
        matches!(self.at, At::Tag) && self.number.bytes == 0
    }

    /// Whether what has come ends where a message may end.
    pub(super) fn is_whole(&self) -> bool {
        self.is_between_fields() && self.entry.is_none()
    }

    /// What has been read until now, that of an entry that has not ended included.
    pub(super) fn end(mut self) -> Answer {
        let ignored = self.answer.ignored;
        self.end_entry();
        // Whether that one has an address that opens is not known.
        self.answer.ignored = ignored;
        let found = self.found.into_iter();
        self.answer.found = found
            .map(|(peer, addrs)| Announcer { peer, addrs })
            .collect();
        self.answer
    }

    /// What comes after `number`, which was the one waited for.
    fn after(&mut self, number: u64) -> Result<At, Rubbish> {
        let next = match self.at {
            At::Tag => match field_of(number)? {
                (_, Extent::Number) => At::Number,
                (_, Extent::Fixed(len)) => At::Passing(len),
                (field, Extent::Counted) => At::Length(field),
            },
            At::Length(field) => self.counted(field, number),
            At::Number | At::Value(..) | At::Passing(_) => At::Tag,
        };
        let len = match next {
            At::Value(_, len) => len as u64,
            At::Passing(len) => len,
            At::Tag | At::Number | At::Length(_) => 0,
        };
        match &self.entry {
            Some(entry) if len > entry.left => Err(Rubbish),
            _ => Ok(next),
        }
    }

    /// What to do with the `len` bytes of `field`.
    fn counted(&mut self, field: u32, len: u64) -> At {
        let Some(entry) = &self.entry else {
            let of = match field {
                CLOSER_PEERS if self.answer.nearer.len() < SERVERS_AT_MOST => {
                    Of::Server(Vec::new())
                }
                PROVIDER_PEERS if self.opens.is_some() => Of::Announcer {
                    held: Vec::new(),
                    opened: Addrs::new(),
                },
                _ => return At::Passing(len),
            };
            self.entry = Some(Entry {
                left: len,
                peer: None,
                of,
            });
            return At::Tag;
        };
        let part = match field {
            ID if entry.peer.is_none() => Part::Id,
            ADDRS if entry.wants_addr_of(len) => Part::Addr,
            _ => return At::Passing(len),
        };
        match usize::try_from(len) {
            Ok(len) if len <= VALUE_AT_MOST => At::Value(part, len),
            _ => At::Passing(len),
        }
    }

    /// An id or an address of the entry has come. It may be anything.
    fn take_value(&mut self, part: Part) {
        let Some(entry) = &mut self.entry else {
            return;
        };
        match part {
            Part::Id => {
                entry.peer = PeerId::from_bytes(&self.value).ok();
                if let (Some(peer), Of::Announcer { held, opened }, Some(opens)) =
                    (entry.peer, &mut entry.of, &self.opens)
                {
                    for sealed in std::mem::take(held) {
                        opens.open(&peer, &sealed, opened);
                    }
                }
                self.value.clear();
            }
            Part::Addr => {
                let addr = Multiaddr::try_from(std::mem::take(&mut self.value));
                if let Ok(addr) = addr {
                    entry.take_addr(&addr, self.opens.as_ref());
                }
            }
        }
    }

    fn end_entry(&mut self) {
        let Some(Entry { peer, of, .. }) = self.entry.take() else {
            return;
        };
        match (of, &self.opens) {
            (Of::Server(addrs), _) => {
                if let Some(peer) = peer
                    && !addrs.is_empty()
                {
                    self.answer.nearer.push((peer, addrs));
                }
            }
            (Of::Announcer { opened, .. }, Some(opens)) => {
                let has_room = |peer: &PeerId| {
                    self.found.len() < MACHINES_AT_MOST || self.found.contains_key(peer)
                };
                match peer.filter(|peer| !opened.is_empty() && has_room(peer)) {
                    Some(peer) => {
                        // A server may name one many times.
                        let all = self.found.entry(peer).or_default();
                        all.extend(opened);
                        *all = best_of(std::mem::take(all), opens.clock);
                    }
                    None => self.answer.ignored += 1,
                }
            }
            (Of::Announcer { .. }, None) => {}
        }
    }
}

impl Entry {
    /// Whether another address of this length could make a difference.
    fn wants_addr_of(&self, len: u64) -> bool {
        match &self.of {
            Of::Server(addrs) => addrs.len() < ADDRS_AT_MOST,
            // An answer may be full of empty ones.
            Of::Announcer { held, .. } => {
                len >= size_of::<Sealed>() as u64 && held.len() < HELD_AT_MOST
            }
        }
    }

    fn take_addr(&mut self, addr: &Multiaddr, opens: Option<&Opens>) {
        match &mut self.of {
            Of::Server(addrs) => {
                // Without the ids in it, for the entry says whose it is; an address could else be
                // made of many.
                let is_reachable = matches!(link_of(addr, &[]), Link::Direct { .. });
                let addr = without_peer(addr);
                if is_reachable && !addrs.contains(&addr) {
                    addrs.push(addr);
                }
            }
            Of::Announcer { held, opened } => {
                let Some(sealed) = seal::sealed_in(addr) else {
                    return;
                };
                match (&self.peer, opens) {
                    (Some(peer), Some(opens)) => opens.open(peer, &sealed, opened),
                    _ => held.push(sealed),
                }
            }
        }
    }
}

impl Opens {
    /// Adds what is in `sealed` to `opened`, if `peer` has sealed it, and lets go of the older ones
    /// when there are many.
    fn open(&self, peer: &PeerId, sealed: &Sealed, opened: &mut Addrs) {
        opened.extend(seal::open_sealed(&self.announcement, peer, sealed));
        if opened.len() >= CHOSEN_FROM {
            *opened = best_of(std::mem::take(opened), self.clock);
        }
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::examples::peer;
    use crate::seal::{Minutes, seal};

    const KEY: Key = {
        let mut key = [7; 34];
        key[0] = 0x12;
        key[1] = 0x20;
        key
    };
    const ANNOUNCEMENT: [u8; 32] = [5; 32];
    const AT: Minutes = 29_712_345;
    const DIRECT: &str = "/ip4/1.2.3.4/udp/4001/quic-v1";

    fn id(byte: u8) -> Vec<u8> {
        peer(byte).to_bytes()
    }

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    fn sealed(byte: u8, text: &str) -> Vec<u8> {
        let sealed = seal(&ANNOUNCEMENT, &peer(byte), AT, &addr(text));
        sealed.unwrap().to_vec()
    }

    /// A field that has a length.
    fn field(number: u8, value: &[u8]) -> Vec<u8> {
        let mut out = vec![number << 3 | 2];
        put_number(&mut out, value.len() as u64);
        out.extend(value);
        out
    }

    fn entry(id: &[u8], addrs: &[Vec<u8>]) -> Vec<u8> {
        let addrs = addrs.iter().flat_map(|addr| field(2, addr));
        field(1, id).into_iter().chain(addrs).collect()
    }

    fn server(byte: u8, addrs: &[&str]) -> Vec<u8> {
        let addrs: Vec<_> = addrs.iter().map(|text| addr(text).to_vec()).collect();
        field(8, &entry(&id(byte), &addrs))
    }

    fn announcer(byte: u8, addrs: &[Vec<u8>]) -> Vec<u8> {
        field(9, &entry(&id(byte), addrs))
    }

    fn reader() -> Reader {
        Reader::new(Some(Opens {
            announcement: ANNOUNCEMENT,
            clock: AT,
        }))
    }

    fn read(message: &[u8]) -> Result<Answer, Rubbish> {
        read_in_pieces(message, message.len().max(1))
    }

    fn read_in_pieces(message: &[u8], len: usize) -> Result<Answer, Rubbish> {
        let mut reader = reader();
        for piece in message.chunks(len) {
            reader.feed(piece)?;
        }
        if reader.is_whole() {
            Ok(reader.end())
        } else {
            Err(Rubbish)
        }
    }

    /// Without what it holds, which is not to be printed.
    #[track_caller]
    fn sound(message: &[u8]) -> Answer {
        read(message).unwrap_or_else(|_| panic!("refused"))
    }

    #[track_caller]
    fn refused(message: &[u8]) {
        for len in [1, 7, message.len().max(1)] {
            assert!(read_in_pieces(message, len).is_err(), "pieces of {len}");
        }
    }

    #[test]
    fn the_bytes_on_the_wire() {
        let mut expected = vec![0x08, 3, 0x12, 34];
        expected.extend(KEY);
        assert_eq!(ask(&KEY), expected);

        expected[1] = 4;
        assert_eq!(nearer(&KEY), expected);

        expected[1] = 2;
        // The entry: 2 + 38 for the id, 2 + 9 and 2 + 7 for the addresses.
        expected.extend([0x4a, 60, 0x0a, 38]);
        expected.extend(id(1));
        expected.extend([0x12, 11, 4, 1, 2, 3, 4, 0x91, 0x02, 0x0f, 0xa1, 0xcd, 0x03]);
        expected.extend([0x12, 5, 4, 1, 2, 3, 4]);
        let addrs = [addr(DIRECT), addr("/ip4/1.2.3.4")];
        assert_eq!(tell(&KEY, &peer(1), &addrs), expected);
    }

    #[test]
    fn numbers_are_read_as_they_were_written() {
        for (number, expected) in [
            (0, &[0][..]),
            (127, &[0x7f]),
            (300, &[0xac, 0x02]),
            (
                u64::MAX,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1],
            ),
        ] {
            let mut bytes = Vec::new();
            put_number(&mut bytes, number);
            assert_eq!(bytes, expected);
            let mut read = Number::default();
            let (last, first) = bytes.split_last().unwrap();
            for &byte in first {
                assert_eq!(read.push(byte), Ok(None));
            }
            assert_eq!(read.push(*last), Ok(Some(number)));
            // It begins anew.
            assert_eq!(read.push(5), Ok(Some(5)));
        }
    }

    fn example() -> Vec<u8> {
        [
            // What was asked, for which key.
            vec![0x08, 3],
            field(2, &KEY),
            server(1, &[DIRECT, "/ip6/2a00:1450::7/tcp/4001"]),
            announcer(2, &[sealed(2, DIRECT), sealed(2, "/ip4/5.6.7.8/tcp/9")]),
            // The entry says how its machine is connected.
            field(
                8,
                &[entry(&id(3), &[addr(DIRECT).to_vec()]), vec![0x18, 1]].concat(),
            ),
            announcer(4, &[addr(DIRECT).to_vec()]),
            vec![0x50, 9],
        ]
        .concat()
    }

    #[test]
    fn an_answer_is_read_the_same_in_pieces_of_any_size() {
        let whole = sound(&example());
        let nearer = [
            (
                peer(1),
                vec![addr(DIRECT), addr("/ip6/2a00:1450::7/tcp/4001")],
            ),
            (peer(3), vec![addr(DIRECT)]),
        ];
        assert!(whole.nearer == nearer);
        assert_eq!(whole.found.len(), 1);
        assert_eq!(whole.found[0].peer, peer(2));
        let mut addrs = whole.found[0].addrs.clone();
        addrs.sort();
        let mut expected = [(addr(DIRECT), AT), (addr("/ip4/5.6.7.8/tcp/9"), AT)];
        expected.sort();
        assert!(addrs == expected);
        assert_eq!(whole.ignored, 1);

        for len in [1, 7, 100] {
            let same = read_in_pieces(&example(), len);
            assert!(same.is_ok_and(|same| same == whole), "pieces of {len}");
        }
        assert!(sound(&[]) == Answer::default());
    }

    #[test]
    fn only_addresses_that_open_come_out_and_the_rest_is_counted() {
        let another = seal(&[6; 32], &peer(3), AT, &addr(DIRECT));
        let message = [
            // Plain ones, one of another machine and one that is none, beside one that opens.
            announcer(
                2,
                &[
                    addr(DIRECT).to_vec(),
                    sealed(1, DIRECT),
                    vec![0xff; 9],
                    sealed(2, "/ip4/5.6.7.8/tcp/9"),
                ],
            ),
            // Another network's, another machine's, none at all.
            announcer(3, &[another.unwrap().to_vec()]),
            announcer(4, &[sealed(2, DIRECT)]),
            announcer(5, &[]),
            // No machine, though the address would open for one.
            field(9, &entry(&[1, 2, 3], &[sealed(2, DIRECT)])),
            field(9, &field(2, &sealed(2, DIRECT))),
            field(9, &[]),
        ]
        .concat();
        let answer = sound(&message);
        assert_eq!(answer.found.len(), 1);
        assert_eq!(answer.found[0].peer, peer(2));
        assert!(answer.found[0].addrs == [(addr("/ip4/5.6.7.8/tcp/9"), AT)]);
        assert_eq!(answer.ignored, 6);
        assert!(answer.nearer.is_empty());
    }

    /// The id may come after the addresses, or between them.
    #[test]
    fn the_order_within_an_entry_does_not_matter() {
        let entry = [field(2, &sealed(2, DIRECT)), field(1, &id(2))].concat();
        let answer = sound(&field(9, &entry));
        assert_eq!(answer.found.len(), 1);
        assert_eq!(answer.found[0].peer, peer(2));

        // As many as are held.
        let addrs = piled_up(2, HELD_AT_MOST as u32 / 8);
        let fields: Vec<_> = addrs.iter().map(|addr| field(2, addr)).collect();
        for at in [100, fields.len()] {
            let (before, after) = fields.split_at(at);
            let entry = [before.concat(), field(1, &id(2)), after.concat()].concat();
            has_the_newest(&sound(&field(9, &entry)), 2, HELD_AT_MOST as u32 / 8);
        }
    }

    /// Whoever writes it last could as well leave the machine out.
    #[test]
    fn before_the_id_only_so_many_addresses_are_held() {
        let many = field(2, &sealed(2, DIRECT)).repeat(HELD_AT_MOST + 100);
        let mut reader = reader();
        let mut start = vec![0x4a];
        put_number(&mut start, 1 << 30);
        assert_eq!(reader.feed(&[start, many].concat()), Ok(()));
        let of = &reader.entry.as_ref().unwrap().of;
        assert!(matches!(of, Of::Announcer { held, .. } if held.len() == HELD_AT_MOST));
    }

    /// Two ids in one entry: what was sealed for one does not count for the other.
    #[test]
    fn the_first_id_of_an_entry_counts() {
        let entry = [
            field(1, &[1, 2, 3]),
            entry(&id(2), &[sealed(2, DIRECT)]),
            entry(&id(3), &[sealed(3, DIRECT)]),
        ]
        .concat();
        let answer = sound(&field(9, &entry));
        assert_eq!(answer.found.len(), 1);
        assert_eq!(answer.found[0].peer, peer(2));
        assert_eq!(answer.found[0].addrs.len(), 1);
    }

    /// No more is read of an answer once a lookup has had its part.
    #[test]
    fn what_was_read_of_an_entry_counts_though_its_end_did_not_come() {
        let addrs = piled_up(2, 75);
        let mut message = announcer(2, &addrs);
        message.extend(announcer(3, &[]));
        let mut reader = reader();
        assert_eq!(reader.feed(&message[..64 * 1024]), Ok(()));
        assert!(!reader.is_whole());
        let answer = reader.end();
        assert_eq!(answer.found.len(), 1);
        assert_eq!(answer.found[0].addrs.len(), 8);
        // Of one that has nothing yet it is not known whether it will.
        let mut reader = self::reader();
        assert_eq!(reader.feed(&message[..100]), Ok(()));
        assert!(reader.end() == Answer::default());
    }

    /// Whoever asks only for servers has no key to open anything with.
    #[test]
    fn without_a_key_announcers_are_passed_over() {
        let mut reader = Reader::new(None);
        assert_eq!(reader.feed(&example()), Ok(()));
        assert!(reader.is_whole());
        let answer = reader.end();
        assert_eq!(answer.nearer.len(), 2);
        assert!(answer.found.is_empty());
        assert_eq!(answer.ignored, 0);
    }

    #[test]
    fn rubbish_ends_the_reading() {
        // Cut off anywhere but between two fields.
        let message = [server(1, &[DIRECT]), vec![0x50, 9]].concat();
        let between = [0, message.len() - 2, message.len()];
        for len in 0..=message.len() {
            let is_ok = read(&message[..len]).is_ok();
            assert_eq!(is_ok, between.contains(&len), "{len}");
        }
        // Within the tag of a field with a high number.
        refused(&[0x82]);
        // Wire types that are none, or no longer used. A field with the number 0, and one too high.
        for kind in [3, 4, 6, 7] {
            refused(&[1 << 3 | kind, 1, 1, 1]);
            refused(&field(8, &[1 << 3 | kind, 1, 1, 1]));
        }
        refused(&[0x02, 0]);
        refused(&[0x80, 0x80, 0x80, 0x80, 0x10, 0]);
        // Numbers of eleven bytes, and of more than 64 bits, wherever one can be.
        for overlong in [[0x80; 11], [0xff; 11]] {
            refused(&overlong);
            refused(&[&[0x50][..], &overlong].concat());
            refused(&[&[0x42][..], &overlong].concat());
            refused(&field(9, &[&[0x18][..], &overlong].concat()));
        }
        let mut above_64_bits = [0xff; 10];
        above_64_bits[9] = 2;
        refused(&[&[0x50][..], &above_64_bits].concat());
        // An entry whose own field is longer than the entry.
        refused(&field(9, &[0x0a, 38, 0, 1]));
        refused(&field(8, &[0x19, 1, 2, 3]));
    }

    #[test]
    fn a_length_of_2_to_the_63_takes_no_memory() {
        let mut claimed = Vec::new();
        put_number(&mut claimed, 1 << 63);
        // An entry of either kind, a key and an unknown field. An entry has fields, here empty ones.
        for (tag, junk) in [(0x42, 0x7a), (0x4a, 0x7a), (0x12, 1), (0x7a, 1)] {
            let mut reader = reader();
            assert_eq!(reader.feed(&[tag]), Ok(()));
            assert_eq!(reader.feed(&claimed), Ok(()));
            assert_eq!(reader.feed(&[junk, 0].repeat(50_000)), Ok(()));
            assert_eq!(reader.value.capacity(), 0);
            assert!(!reader.is_whole());
        }
        // Within an entry it is longer than what holds it.
        refused(&field(9, &[&[0x0a][..], &claimed].concat()));
        // What is held grows with what has come, not with what is claimed.
        let mut reader = reader();
        assert_eq!(reader.feed(&[0x4a, 0x80, 0x80, 0x04]), Ok(()));
        assert_eq!(reader.feed(&[0x12, 0x80, 0x08, 0x04]), Ok(()));
        assert!(reader.value.capacity() < 100);
    }

    /// Whatever else is in it.
    #[test]
    fn an_entry_of_any_length_is_read() {
        let long = |byte| {
            let entry = entry(&id(byte), &[sealed(byte, DIRECT), addr(DIRECT).to_vec()]);
            let junk = [
                field(15, &vec![0; 100_000]),
                field(1, &vec![0; 100_000]),
                field(2, &vec![0; 100_000]),
            ]
            .concat();
            [&junk[..], &entry, &junk].concat()
        };
        let message = [field(8, &long(2)), field(9, &long(2)), announcer(4, &[])].concat();
        for len in [1000, message.len()] {
            let answer = read_in_pieces(&message, len);
            let answer = answer.unwrap_or_else(|_| panic!("refused"));
            assert!(answer.nearer == [(peer(2), vec![addr(DIRECT)])]);
            assert_eq!(answer.found.len(), 1);
            assert_eq!(answer.found[0].peer, peer(2));
            assert_eq!(answer.ignored, 1);
        }
    }

    /// A value that is too long for an id or an address costs nothing but the reading.
    #[test]
    fn no_more_is_held_than_the_longest_value() {
        for (len, held) in [(VALUE_AT_MOST, VALUE_AT_MOST), (VALUE_AT_MOST + 1, 0)] {
            for number in [ID, ADDRS] {
                let mut reader = reader();
                let mut message = field(number as u8, &vec![0; len]);
                // Its last byte is yet to come.
                message.pop();
                assert_eq!(reader.feed(&[0x4a, 0x80, 0x80, 0x04]), Ok(()));
                assert_eq!(reader.feed(&message), Ok(()));
                assert_eq!(reader.value.len(), held.saturating_sub(1));
            }
        }
    }

    #[test]
    fn unknown_fields_are_passed_over() {
        let unknown = [
            vec![0x78, 0xff, 0x01],
            vec![0x79, 1, 2, 3, 4, 5, 6, 7, 8],
            vec![0x7d, 1, 2, 3, 4],
            field(15, &[0xff; 50]),
            field(15, &[]),
            // Of a known number, but of another kind.
            vec![0x40, 5],
            vec![0x4d, 1, 2, 3, 4],
        ]
        .concat();
        // In an entry 1 and 2 are the known ones.
        let within = [
            unknown.clone(),
            vec![0x08, 1, 0x15, 1, 2, 3, 4],
            entry(&id(2), &[sealed(2, DIRECT)]),
            unknown.clone(),
        ]
        .concat();
        let message = [unknown.clone(), field(9, &within), unknown].concat();
        for len in [1, 7, message.len()] {
            let answer = read_in_pieces(&message, len);
            let answer = answer.unwrap_or_else(|_| panic!("refused"));
            assert_eq!(answer.found.len(), 1);
            assert_eq!(answer.found[0].addrs.len(), 1);
            assert_eq!(answer.ignored, 0);
        }
    }

    #[test]
    fn of_one_answer_20_nearer_servers_are_taken() {
        let message: Vec<_> = (1..=60).flat_map(|byte| server(byte, &[DIRECT])).collect();
        let answer = sound(&message);
        let peers: Vec<_> = answer.nearer.iter().map(|(peer, _)| *peer).collect();
        assert_eq!(peers, (1..=20).map(peer).collect::<Vec<_>>());
        // Those that cannot be reached take no place.
        let message = [
            server(98, &[]),
            server(99, &["/dns4/example.com/tcp/1", "/ip4/1.2.3.4/tcp/1/ws"]),
            message,
        ]
        .concat();
        assert!(sound(&message) == answer);
    }

    /// An address may be as long as an entry, and an entry may be full of the shortest.
    #[test]
    fn little_is_kept_of_a_server_s_addresses() {
        let long = format!("{DIRECT}{}", format!("/p2p/{}", peer(1)).repeat(1000));
        let many: Vec<_> = (1..=1000)
            .map(|port| format!("/ip4/1.2.3.4/tcp/{port}"))
            .collect();
        let mut all = vec![long.as_str(), DIRECT];
        all.extend(many.iter().map(String::as_str));
        let answer = sound(&server(1, &all));
        let [(_, kept)] = &answer.nearer[..] else {
            panic!("one server");
        };
        assert_eq!(kept.len(), ADDRS_AT_MOST);
        assert_eq!(kept[0], addr(DIRECT));
        assert_eq!(kept[1], addr(&many[0]));
    }

    /// Somebody without the code can repeat what a member sealed, and a member can make up others.
    #[test]
    fn repeated_announcements_take_little_memory() {
        // Within one entry the same is given once.
        let same = vec![sealed(2, DIRECT); 100];
        let answer = sound(&announcer(2, &same));
        assert_eq!(answer.found[0].addrs.len(), 1);

        let entry = announcer(2, &[sealed(2, DIRECT), sealed(2, "/ip4/5.6.7.8/tcp/9")]);
        let answer = sound(&entry.repeat(5000));
        assert_eq!((answer.found.len(), answer.ignored), (1, 0));
        assert_eq!(answer.found[0].addrs.len(), 2);

        let numbered = |number: usize| {
            let mut key = [0; 32];
            key[..8].copy_from_slice(&number.to_be_bytes());
            [&[0x00, 0x24, 0x08, 0x01, 0x12, 0x20][..], &key].concat()
        };
        let made_up = |number: usize| {
            let peer = PeerId::from_bytes(&numbered(number)).unwrap();
            let sealed = seal(&ANNOUNCEMENT, &peer, AT, &addr(DIRECT)).unwrap();
            field(9, &self::entry(&numbered(number), &[sealed.to_vec()]))
        };
        let mut message: Vec<_> = (0..MACHINES_AT_MOST + 10).flat_map(made_up).collect();
        // Of one that is there already there may be more to say.
        message.extend(made_up(3));
        let answer = sound(&message);
        assert_eq!((answer.found.len(), answer.ignored), (MACHINES_AT_MOST, 10));
    }

    /// What a machine that announced `times` times has at a server that throws nothing away: 8
    /// addresses each time, a minute later than those before.
    fn piled_up(byte: u8, times: u32) -> Vec<Vec<u8>> {
        let one = |n: u32| {
            let plain = format!("/ip4/1.2.3.4/tcp/{}", n + 1);
            let at = AT - (times - 1 - n / 8);
            let sealed = seal(&ANNOUNCEMENT, &peer(byte), at, &addr(&plain));
            sealed.unwrap().to_vec()
        };
        (0..times * 8).map(one).collect()
    }

    /// Of `addrs`, the last 8 are the newest.
    fn in_every_order(mut addrs: Vec<Vec<u8>>) -> [Vec<Vec<u8>>; 4] {
        let as_made = addrs.clone();
        addrs.reverse();
        let newest_first = addrs.clone();
        // They begin alike, and then with random bytes.
        addrs.sort();
        let mixed = addrs.clone();
        addrs = as_made.clone();
        addrs.rotate_left(as_made.len() / 2);
        [as_made, newest_first, mixed, addrs]
    }

    #[track_caller]
    fn has_the_newest(answer: &Answer, byte: u8, times: u32) {
        let mut of_peer = answer.found.iter().filter(|one| one.peer == peer(byte));
        let mut found = of_peer.next().expect("it is found").addrs.clone();
        assert!(of_peer.next().is_none(), "found twice");
        let newest = times * 8 - 7..=times * 8;
        let newest = newest.map(|port| (addr(&format!("/ip4/1.2.3.4/tcp/{port}")), AT));
        let mut newest: Vec<_> = newest.collect();
        found.sort();
        newest.sort();
        assert!(found == newest, "others than the newest");
    }

    /// Servers keep every announcement of a day, and each is sealed anew.
    #[test]
    fn of_600_addresses_of_one_machine_the_8_newest_are_found() {
        for addrs in in_every_order(piled_up(2, 75)) {
            let message = announcer(2, &addrs);
            assert!(message.len() > 64 * 1024);
            for len in [100, message.len()] {
                let answer = read_in_pieces(&message, len);
                let answer = answer.unwrap_or_else(|_| panic!("refused"));
                has_the_newest(&answer, 2, 75);
                assert_eq!(answer.ignored, 0);
            }
        }
    }

    /// A machine in many networks has those of all of them under each key.
    #[test]
    fn addresses_of_other_networks_between_them_change_nothing() {
        let others = (0..600).map(|_| seal(&[6; 32], &peer(2), AT + 1, &addr(DIRECT)));
        let others: Vec<_> = others.map(|sealed| sealed.unwrap().to_vec()).collect();
        for addrs in in_every_order(piled_up(2, 75)) {
            let between: Vec<_> = others
                .iter()
                .zip(&addrs)
                .flat_map(|(other, own)| [other.clone(), own.clone()])
                .collect();
            has_the_newest(&sound(&announcer(2, &between)), 2, 75);
        }
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        #[test]
        fn a_stranger_s_long_entry_does_not_hide_a_friend_behind_it() {
            // Copied, plain, and of a network of its own.
            let own = seal(&[6; 32], &peer(3), AT, &addr(DIRECT)).unwrap();
            for one in [sealed(2, DIRECT), addr(DIRECT).to_vec(), own.to_vec()] {
                let long = announcer(3, &vec![one; 20_000]);
                assert!(long.len() > 150_000);
                let message = [long, announcer(2, &piled_up(2, 75))].concat();
                let answer = sound(&message);
                has_the_newest(&answer, 2, 75);
                assert_eq!((answer.found.len(), answer.ignored), (1, 1));
            }
        }
    }

    /// Anybody can repeat what a member once sealed.
    #[test]
    fn old_addresses_of_one_machine_take_no_room_from_another() {
        let old = piled_up(2, 75);
        let entries = old[..592].chunks(8).map(|addrs| announcer(2, addrs));
        let entries = entries.collect::<Vec<_>>().concat();
        let message = [
            entries.repeat(10),
            announcer(2, &old[592..]),
            announcer(4, &piled_up(4, 1)),
        ]
        .concat();
        let answer = sound(&message);
        has_the_newest(&answer, 2, 75);
        has_the_newest(&answer, 4, 1);
        assert_eq!((answer.found.len(), answer.ignored), (2, 0));
    }

    /// The normal attack: a friend among thousands who are none.
    #[test]
    fn a_friend_is_found_among_invented_announcers() {
        let invented = [announcer(3, &[addr(DIRECT).to_vec()]), announcer(4, &[])].concat();
        let message = [
            invented.repeat(5000),
            announcer(2, &[sealed(2, DIRECT)]),
            invented.repeat(5000),
        ]
        .concat();
        let answer = sound(&message);
        assert_eq!(answer.found.len(), 1);
        assert_eq!(answer.found[0].peer, peer(2));
        assert_eq!(answer.ignored, 20_000);
    }

    /// Whatever comes, in the middle of a sound answer or by itself.
    #[test]
    fn nothing_makes_it_panic() {
        let sound = example();
        for at in 0..sound.len() {
            for byte in [0, 1, 0x7f, 0x80, 0xff] {
                let mut changed = sound.clone();
                changed[at] = byte;
                let _ = read_in_pieces(&changed, 7);
            }
        }
        // The same at every run, so that a failure can be looked at.
        for seed in 0..500_u64 {
            let random =
                (0..7_u8).flat_map(|n| Sha256::digest([seed.to_be_bytes(), [n; 8]].concat()));
            let _ = read_in_pieces(&random.collect::<Vec<_>>(), 7);
        }
    }
}
