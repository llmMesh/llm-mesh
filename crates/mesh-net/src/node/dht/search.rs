//! The way to the servers nearest to a key. Whoever goes it asks the servers that this names, and
//! says what came of it and what time it is.
//!
//! What servers say of others may be false, and one machine can be many servers. So each server
//! belongs to a **line**: that of the known server through which it was heard of, or several. Known
//! servers that may all be one machine begin one line together. A line has a part of the places and of
//! the answers only, as long as another one wants some, and a part of the tries in any case. What is
//! known to one or two lines ends the search for these alone, and nothing ends it for a line that has
//! yet to be heard. Whoever lies has the line that it was heard of in, however many others it invents.
//! That holds against one or two lines of lies, also if both name the same servers. Three or more can
//! use up the answers or the tries before all honest servers near the key were asked, or end the search
//! by naming the same.
//!
//! There is one exception: beside a few honest lines only, one line that leads to silent servers
//! keeps the search open until it has had its tries, though the nearest are asked early.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use libp2p::{Multiaddr, PeerId, kad};

use crate::node::TestSwitches;
use crate::node::discovery::Key;
use crate::node::swarm::{open_to_all, without_peer};
use crate::status::Requests;

/// Servers asked at a time.
const AT_ONCE: usize = 10;
/// Of these, those of one line while another wants some.
const AT_ONCE_IN_A_LINE: usize = 3;
/// The search is for this many.
const NEAREST: usize = 20;
/// What so many lines know counts for all others too when it is asked whether they have enough.
/// With two, a pair of liars could end the search for everybody. In a simulation of honest servers
/// three cost no more than two if all answer, and at most 5 % more time if a fifth are silent.
const KNOWN_TO_MANY: usize = 3;
/// It ends with as many answers even if one of the nearest has not answered. The number comes from a
/// simulation, on a made-up network of up to 10 000 servers with made-up delays: at least 18 of the
/// 20 nearest had answered by then, and nearly always all.
const ENOUGH_ANSWERS: usize = 100;
/// Of these, those of one line while another wants some. Else whoever answers quickest, for many
/// servers that it invents, would end the search before the others were asked.
const ENOUGH_IN_A_LINE: usize = 30;
/// A server that is silent for longer makes room for the next. Its answer still counts. On the
/// public network, in December 2026, 99 % of the answers came within 1.3 s. With 10 s, the silent
/// ones on the way cost nearly all of the time that a search took.
const HOLDS_A_PLACE: Duration = Duration::from_secs(3);
/// With fewer than [`NEAREST`] answers, and nobody left to ask, the search goes on for this long
/// after its last question: over a slow line all answers may take longer than a place is held.
const WAITS_FOR_THE_LAST: Duration = Duration::from_secs(10);
/// Of each line, these are told of an announcement in any case.
const NEAREST_OF_A_LINE: usize = 3;
/// Of each line, so many are told that would not be otherwise. One machine that has 20 names next to
/// the key, known to all, would else be all that is told. In a simulation of that, some 6 of the 20
/// nearest honest servers were told, and a lookup asked 15 of them.
const MORE_OF_A_LINE: usize = 2;
/// Servers told of one announcement.
const MOST_TOLD: usize = 40;
/// Nobody is asked after so many tries. More than any search needs, so only liars get that far.
const MOST_TRIES: u32 = 300;
/// Of these, those of one line, whether another wants some or not. Else a liar that answers first and
/// names servers that fail at once would use up all before an honest server has answered. Two of them
/// leave as many to the others. In a simulation an honest search took some 55 in all, some 70 with a
/// fifth of the servers silent, and no more than 132 with half of them silent.
const MOST_TRIES_IN_A_LINE: u32 = 100;
/// The whole search.
const ENDS_AFTER: Duration = Duration::from_secs(120);
/// Addresses of one server that are taken from one answer, and that it is asked at in one go.
const ADDRS_IN_ONE_GO: usize = 8;
/// How often a server is asked, each time at other addresses.
const TRIES: usize = 3;
/// How often if all its addresses come from lines that have had their turn.
const TRIES_WITHOUT_NEWS: usize = 2;

type ByDistance = BTreeMap<kad::KBucketDistance, PeerId>;
/// An index into `Search::answers` and `Search::tries`.
type Line = usize;

pub(in crate::node) struct Search {
    key: kad::KBucketKey<kad::RecordKey>,
    switches: TestSwitches,
    began: Instant,
    /// When the last question was asked.
    last_asked: Instant,
    /// Nothing changes any more.
    over: bool,
    /// All that were named with an address that everybody can dial.
    servers: HashMap<PeerId, Server>,
    /// Those to be asked, those that hold a place and those that have answered. The others have
    /// failed or are silent.
    waiting: ByDistance,
    asked: ByDistance,
    answered: ByDistance,
    /// How many there were in each line.
    answers: Vec<usize>,
    /// How many tries there were for each line. A try counts for one line only.
    tries: Vec<u32>,
    /// The servers that each line began with.
    seeds: Vec<Vec<kad::KBucketDistance>>,
    sent: u32,
}

struct Server {
    distance: kad::KBucketDistance,
    /// Those in which it was named.
    lines: Vec<Line>,
    named: Vec<Named>,
    tries: usize,
    /// How many of them have not come to an end, be their time over or not.
    unended: usize,
    /// The last one: when, and for which line it took the place.
    since: Instant,
    line: Line,
}

/// An address of a server, once for each line that names it before it is tried.
struct Named {
    addr: Multiaddr,
    line: Line,
    tried: bool,
}

impl Search {
    /// The servers known by now. Those that come together begin one line.
    pub fn new(
        key: &Key,
        seeds: impl IntoIterator<Item = Vec<(PeerId, Vec<Multiaddr>)>>,
        switches: TestSwitches,
        now: Instant,
    ) -> Self {
        let mut search = Self {
            key: kad::KBucketKey::new(kad::RecordKey::new(key)),
            switches,
            began: now,
            last_asked: now,
            over: false,
            servers: HashMap::new(),
            waiting: ByDistance::new(),
            asked: ByDistance::new(),
            answered: ByDistance::new(),
            answers: Vec::new(),
            tries: Vec::new(),
            seeds: Vec::new(),
            sent: 0,
        };
        for (line, seeds) in seeds.into_iter().enumerate() {
            search.answers.push(0);
            search.tries.push(0);
            for (peer, addrs) in &seeds {
                search.named(*peer, addrs, line);
            }
            let known = seeds
                .iter()
                .filter_map(|(peer, _)| search.servers.get(peer));
            let distances = known.map(|server| server.distance).collect();
            search.seeds.push(distances);
        }
        search
    }

    /// Whom to ask now, and where. `None` while enough are being asked, and if there is nobody. The
    /// same server may come again, with other addresses, while the last try is still under way.
    pub fn next(&mut self, now: Instant) -> Option<(PeerId, Vec<Multiaddr>)> {
        if self.is_over(now) || self.asked.len() >= AT_ONCE || self.sent >= MOST_TRIES {
            return None;
        }
        let (peer, line) = self.whose_turn()?;
        let server = self.servers.get_mut(&peer)?;
        self.waiting.remove(&server.distance);
        self.asked.insert(server.distance, peer);
        self.sent += 1;
        self.tries[line] += 1;
        self.last_asked = now;
        Some((peer, server.try_next(line, now)))
    }

    /// `peer`, which was asked, has named the servers `nearer`. It may have taken its time.
    pub fn answered(&mut self, peer: PeerId, nearer: Vec<(PeerId, Vec<Multiaddr>)>, now: Instant) {
        if self.is_over(now) {
            return;
        }
        let Some(server) = self.servers.get_mut(&peer) else {
            return;
        };
        let (distance, line) = (server.distance, server.line);
        if server.unended == 0 {
            return;
        }
        server.unended -= 1;
        // Asked at two addresses, it may answer at both.
        if self.answered.contains_key(&distance) {
            return;
        }
        self.waiting.remove(&distance);
        self.asked.remove(&distance);
        self.answered.insert(distance, peer);
        self.answers[line] += 1;
        // One line only, or a liar known to all would bring what it invents into all. And the one
        // for which it was asked: liars can be the first to name an honest server.
        for (peer, addrs) in nearer {
            self.named(peer, &addrs, line);
        }
    }

    /// `peer`, which was asked, could not be reached or gave no answer.
    pub fn failed(&mut self, peer: PeerId, now: Instant) {
        if self.is_over(now) {
            return;
        }
        let Some(server) = self.servers.get_mut(&peer) else {
            return;
        };
        server.unended = server.unended.saturating_sub(1);
        // If another try is under way, this was the end of the one before.
        if server.unended == 0 && self.asked.remove(&server.distance).is_some() {
            self.wait_if_worth_it(peer);
        }
    }

    /// Whom to tell of an announcement: the 20 nearest that have answered, the 3 nearest of each
    /// line, the 20 nearest that more than one line knows, and the 2 nearest of each line that are
    /// not among these, in this order, each once and 40 at most. With the first alone, one machine
    /// that is 20 servers next to the key would be the only one to hear of it. Machines that lie
    /// together can also have 20 that several lines know, but in the lines of the others they have
    /// nobody. Each comes with all addresses at which it was asked: which one it answered at is not
    /// known.
    pub fn to_tell(&self) -> Vec<(PeerId, Vec<Multiaddr>)> {
        let known_to_several = |peer: &&PeerId| self.servers[*peer].lines.len() > 1;
        let nearest = self.answered.values().take(NEAREST);
        let others = self.answered.values().filter(known_to_several);
        let of_line = |line: Line| {
            let answered = self.answered.values();
            answered.filter(move |peer| self.servers[*peer].lines.contains(&line))
        };
        // The nearest of every line come before the second of any.
        let of_lines = (0..NEAREST_OF_A_LINE).flat_map(|rank| {
            (0..self.answers.len()).filter_map(move |line| of_line(line).nth(rank))
        });
        let mut to_tell: Vec<_> = nearest.collect();
        for peer in of_lines.chain(others.take(NEAREST)) {
            if to_tell.len() < MOST_TOLD && !to_tell.contains(&peer) {
                to_tell.push(peer);
            }
        }
        for line in (0..MORE_OF_A_LINE).flat_map(|_| 0..self.answers.len()) {
            if to_tell.len() < MOST_TOLD
                && let Some(peer) = of_line(line).find(|peer| !to_tell.contains(peer))
            {
                to_tell.push(peer);
            }
        }
        to_tell
            .into_iter()
            .map(|peer| (*peer, self.servers[peer].asked_at()))
            .collect()
    }

    /// Whether the 20 nearest that have not failed have answered, for each line that has somebody
    /// left to ask, or all if there are fewer, and no more answers are to be expected; or enough
    /// others, or the time is over. From then on nothing changes any more.
    pub fn is_over(&mut self, now: Instant) -> bool {
        if self.over {
            return true;
        }
        let servers = &self.servers;
        let silent = |_: &_, peer: &mut PeerId| now >= servers[peer].since + HOLDS_A_PLACE;
        let silent: Vec<_> = self.asked.extract_if(.., silent).collect();
        for (_, peer) in silent {
            self.wait_if_worth_it(peer);
        }
        self.over = now >= self.began + ENDS_AFTER || self.has_enough(now);
        self.over
    }

    /// When time alone changes something: then [`Self::next`] may have somebody else, or the search
    /// is over. Always after `now`. `None` once it is over.
    pub fn next_due(&mut self, now: Instant) -> Option<Instant> {
        if self.is_over(now) {
            return None;
        }
        let places = self.asked.values();
        let places = places.map(|peer| self.servers[peer].since + HOLDS_A_PLACE);
        let last = self.last_asked + WAITS_FOR_THE_LAST;
        places
            .chain([last, self.began + ENDS_AFTER])
            .filter(|due| *due > now)
            .min()
    }

    pub fn requests(&self) -> Requests {
        Requests {
            sent: self.sent,
            answered: self.answered.len() as u32,
        }
    }

    fn has_enough(&self, now: Instant) -> bool {
        if self.answered.len() >= ENOUGH_ANSWERS {
            return true;
        }
        let waiting = self.can_be_asked().next().map(|(distance, _)| *distance);
        let asked = self.asked.keys().next().copied();
        let Some(open) = waiting.into_iter().chain(asked).min() else {
            let mut servers = self.servers.values();
            let none_can_answer = now >= self.last_asked + WAITS_FOR_THE_LAST
                || servers.all(|server| server.unended == 0);
            return self.answered.len() >= NEAREST || none_can_answer;
        };
        // What others say is no word from a line of which nobody has answered yet.
        let lines = 0..self.seeds.len();
        if lines.into_iter().any(|line| self.is_unheard(line)) {
            return false;
        }
        let nearer: Vec<_> = self.answered.range(..open).map(|(_, peer)| peer).collect();
        if nearer.len() < NEAREST {
            return false;
        }
        // What a liar invents is nearer than all others, and is known to its own line and to that
        // of whoever lies with it. The other lines go on until they have enough themselves.
        let lines_of = |peer: &PeerId| &self.servers[peer].lines;
        let counts_for = |peer: &PeerId, line: &Line| {
            let lines = lines_of(peer);
            lines.len() >= KNOWN_TO_MANY || lines.contains(line)
        };
        let has_enough = |line: &Line| {
            let counted = nearer.iter().filter(|peer| counts_for(peer, line));
            counted.count() >= NEAREST
        };
        let waiting = self.can_be_asked().map(|(_, peer)| peer);
        let open = waiting.chain(self.asked.values());
        let lines = open.flat_map(lines_of).copied();
        // For a line that has had its tries there is nothing to wait for.
        let lines: HashSet<_> = lines.filter(|&line| self.has_tries_left(line)).collect();
        lines.iter().all(has_enough)
    }

    /// Whether none of those that the line began with has answered, and one may do so soon.
    fn is_unheard(&self, line: Line) -> bool {
        let seeds = &self.seeds[line];
        let is_awaited = |seed| self.waiting.contains_key(seed) || self.asked.contains_key(seed);
        self.has_tries_left(line)
            && !seeds.iter().any(|seed| self.answered.contains_key(seed))
            && seeds.iter().any(is_awaited)
    }

    fn has_tries_left(&self, line: Line) -> bool {
        self.sent < MOST_TRIES && self.tries[line] < MOST_TRIES_IN_A_LINE
    }

    /// Those that wait and have a line with tries left, the nearest first.
    fn can_be_asked(&self) -> impl Iterator<Item = (&kad::KBucketDistance, &PeerId)> {
        self.waiting.iter().filter(|(_, peer)| {
            let mut lines = self.servers[*peer].lines.iter();
            lines.any(|&line| self.has_tries_left(line))
        })
    }

    /// The nearest that waits and has a line with room, and that line.
    fn whose_turn(&self) -> Option<(PeerId, Line)> {
        let held: Vec<_> = self
            .asked
            .values()
            .map(|peer| self.servers[peer].line)
            .collect();
        let held = |line: Line| held.iter().filter(|&&other| other == line).count();
        let has_part_left =
            |line: Line| self.answers[line] < ENOUGH_IN_A_LINE && self.has_tries_left(line);
        let emptiest = |lines: &mut dyn Iterator<Item = Line>| {
            lines.min_by_key(|&line| (held(line), self.answers[line]))
        };
        let lines_of = |peer: &PeerId| self.servers[peer].lines.iter().copied();
        let with_tries_left =
            |peer: &PeerId| lines_of(peer).filter(|&line| self.has_tries_left(line));

        for peer in self.waiting.values() {
            let mut with_room = lines_of(peer)
                .filter(|&line| has_part_left(line) && held(line) < AT_ONCE_IN_A_LINE);
            if let Some(line) = emptiest(&mut with_room) {
                return Some((*peer, line));
            }
        }
        // All lines have had their part. One may have more if no other can still want any. Those
        // that have had their answers do not count for that.
        let mut lines = self
            .waiting
            .values()
            .chain(self.asked.values())
            .flat_map(lines_of)
            .filter(|&line| has_part_left(line));
        let Some(only) = lines.next() else {
            let (_, peer) = self.can_be_asked().next()?;
            return Some((*peer, emptiest(&mut with_tries_left(peer))?));
        };
        if lines.any(|line| line != only) {
            return None;
        }
        let mut waiting = self.waiting.values();
        let peer = waiting.find(|peer| lines_of(peer).any(|line| line == only))?;
        Some((*peer, only))
    }

    /// Somebody says, in `line`, that the server `peer` is at `addrs`.
    fn named(&mut self, peer: PeerId, addrs: &[Multiaddr], line: Line) {
        let mut open = Vec::new();
        for addr in addrs {
            if open.len() == ADDRS_IN_ONE_GO {
                break;
            }
            if open_to_all(addr, self.switches).is_some() {
                let addr = without_peer(addr);
                if !open.contains(&addr) {
                    open.push(addr);
                }
            }
        }
        if open.is_empty() {
            return;
        }
        let server = self.servers.entry(peer).or_insert_with(|| Server {
            distance: kad::KBucketKey::from(peer).distance(&self.key),
            lines: Vec::new(),
            named: Vec::new(),
            tries: 0,
            unended: 0,
            since: self.began,
            line,
        });
        if !server.lines.contains(&line) {
            server.lines.push(line);
        }
        for addr in open {
            let known = |named: &Named| named.addr == addr && (named.tried || named.line == line);
            if !server.named.iter().any(known) {
                server.named.push(Named {
                    addr,
                    line,
                    tried: false,
                });
            }
        }
        let distance = server.distance;
        if !self.asked.contains_key(&distance) && !self.answered.contains_key(&distance) {
            self.wait_if_worth_it(peer);
        }
    }

    /// A server that failed was perhaps never reached: whoever named it first may have given false
    /// addresses, and would else keep this node from it.
    fn wait_if_worth_it(&mut self, peer: PeerId) {
        if let Some(server) = self.servers.get(&peer)
            && server.is_worth_a_try()
        {
            self.waiting.insert(server.distance, peer);
        }
    }
}

impl Server {
    /// In all tries, each once.
    fn asked_at(&self) -> Vec<Multiaddr> {
        let mut addrs = Vec::new();
        for named in self.named.iter().filter(|named| named.tried) {
            if !addrs.contains(&named.addr) {
                addrs.push(named.addr.clone());
            }
        }
        addrs
    }

    /// The last try is kept for an address from somebody else, or one liar could use up all.
    fn is_worth_a_try(&self) -> bool {
        let mut untried = self.named.iter().filter(|named| !named.tried);
        match self.tries {
            0..TRIES_WITHOUT_NEWS => untried.next().is_some(),
            TRIES_WITHOUT_NEWS..TRIES => untried.any(|named| !self.had_its_turn(named.line)),
            _ => false,
        }
    }

    fn had_its_turn(&self, line: Line) -> bool {
        let mut named = self.named.iter();
        named.any(|named| named.tried && named.line == line)
    }

    /// It is asked at some of the addresses that were not tried: the first of each line, then the
    /// second of each, with those of a line that were tried before counted.
    fn try_next(&mut self, line: Line, now: Instant) -> Vec<Multiaddr> {
        let mut in_line = HashMap::new();
        for named in self.named.iter().filter(|named| named.tried) {
            *in_line.entry(named.line).or_insert(0) += 1;
        }
        let mut untried = Vec::new();
        for named in self.named.iter().filter(|named| !named.tried) {
            let rank = in_line.entry(named.line).or_insert(0);
            untried.push((*rank, &named.addr));
            *rank += 1;
        }
        untried.sort_by_key(|&(rank, _)| rank);
        let mut at: Vec<Multiaddr> = Vec::new();
        for (_, addr) in untried {
            if at.len() < ADDRS_IN_ONE_GO && !at.contains(addr) {
                at.push(addr.clone());
            }
        }
        for named in &mut self.named {
            named.tried |= at.contains(&named.addr);
        }
        self.line = line;
        self.since = now;
        self.tries += 1;
        self.unended += 1;
        at
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Poll, Waker};
    use std::time::{Duration, Instant};

    use libp2p::kad::store::MemoryStore;
    use libp2p::swarm::{NetworkBehaviour, ToSwarm};

    use super::*;

    const KEY: Key = [7; 34];
    const OPEN: &str = "/ip4/1.2.3.4/udp/4001/quic-v1";

    fn addr(text: &str) -> Multiaddr {
        text.parse().unwrap()
    }

    /// The machine whose Ed25519 key begins with `number`.
    fn peer(number: usize) -> PeerId {
        let mut key = [0; 32];
        key[..8].copy_from_slice(&number.to_be_bytes());
        let id = [&[0x00, 0x24, 0x08, 0x01, 0x12, 0x20][..], &key].concat();
        PeerId::from_bytes(&id).unwrap()
    }

    /// This many, the nearest to the key first.
    fn peers(count: usize) -> Vec<PeerId> {
        let key = kad::KBucketKey::new(kad::RecordKey::new(&KEY));
        let mut peers: Vec<_> = (0..count).map(peer).collect();
        peers.sort_by_key(|&peer| kad::KBucketKey::from(peer).distance(&key));
        peers
    }

    fn at(peer: PeerId, addrs: &[&str]) -> (PeerId, Vec<Multiaddr>) {
        (peer, addrs.iter().map(|text| addr(text)).collect())
    }

    fn open(peers: &[PeerId]) -> Vec<(PeerId, Vec<Multiaddr>)> {
        peers.iter().map(|&peer| at(peer, &[OPEN])).collect()
    }

    /// A search and the time, which passes when the test says so.
    struct Timed {
        search: Search,
        began: Instant,
        now: Instant,
    }

    impl Timed {
        /// Each of `seeds` begins a line.
        fn new(seeds: Vec<(PeerId, Vec<Multiaddr>)>, switches: TestSwitches) -> Self {
            Self::in_lines(seeds.into_iter().map(|seed| vec![seed]).collect(), switches)
        }

        fn in_lines(seeds: Vec<Vec<(PeerId, Vec<Multiaddr>)>>, switches: TestSwitches) -> Self {
            let now = Instant::now();
            Self {
                search: Search::new(&KEY, seeds, switches, now),
                began: now,
                now,
            }
        }

        fn next(&mut self) -> Option<(PeerId, Vec<Multiaddr>)> {
            self.search.next(self.now)
        }

        fn answered(&mut self, peer: PeerId, nearer: Vec<(PeerId, Vec<Multiaddr>)>) {
            self.search.answered(peer, nearer, self.now);
        }

        fn failed(&mut self, peer: PeerId) {
            self.search.failed(peer, self.now);
        }

        fn is_over(&mut self) -> bool {
            self.search.is_over(self.now)
        }

        fn to_tell(&self) -> Vec<(PeerId, Vec<Multiaddr>)> {
            self.search.to_tell()
        }

        fn requests(&self) -> Requests {
            self.search.requests()
        }

        /// How long until time alone changes something.
        fn due_in(&mut self) -> Option<Duration> {
            let due = self.search.next_due(self.now)?;
            assert!(due > self.now, "in the past");
            Some(due - self.now)
        }

        fn passed(&self) -> Duration {
            self.now - self.began
        }
    }

    fn search(seeds: Vec<(PeerId, Vec<Multiaddr>)>) -> Timed {
        Timed::new(seeds, TestSwitches::default())
    }

    /// All `seeds` begin one line.
    fn search_in_one_line(seeds: &[PeerId]) -> Timed {
        Timed::in_lines(vec![open(seeds)], TestSwitches::default())
    }

    /// As this node begins one when it knows `known`, the nearest first: five have a line of their
    /// own, and the others one together.
    fn search_as_from(known: &[PeerId]) -> Timed {
        let (near, others) = known.split_at(known.len().saturating_sub(5));
        let others = open(others).into_iter().map(|seed| vec![seed]);
        let lines = std::iter::once(open(near)).chain(others);
        Timed::in_lines(lines.collect(), TestSwitches::default())
    }

    /// Whoever is to be asked now.
    fn asked(search: &mut Timed) -> Vec<PeerId> {
        std::iter::from_fn(|| search.next().map(|(peer, _)| peer)).collect()
    }

    fn told(search: &Timed) -> Vec<PeerId> {
        search.to_tell().into_iter().map(|(peer, _)| peer).collect()
    }

    /// The nearest that have answered, which come first of those to be told.
    fn nearest(search: &Timed) -> Vec<PeerId> {
        told(search).into_iter().take(NEAREST).collect()
    }

    #[test]
    fn the_nearest_are_asked_first_and_10_at_once() {
        let peers = peers(30);
        let mut seeds = open(&peers);
        seeds.reverse();
        let mut search = search(seeds);
        assert_eq!(search.next(), Some(at(peers[0], &[OPEN])));
        assert_eq!(asked(&mut search), peers[1..10]);
        search.answered(peers[4], Vec::new());
        assert_eq!(asked(&mut search), [peers[10]]);
        search.failed(peers[0]);
        search.failed(peers[1]);
        assert_eq!(asked(&mut search), peers[11..13]);
        let expected = Requests {
            sent: 13,
            answered: 1,
        };
        assert_eq!(search.requests(), expected);
    }

    #[test]
    fn it_ends_when_the_20_nearest_have_answered() {
        let peers = peers(40);
        // It begins far away, and each knows two that are nearer.
        let mut search = search(open(&peers[39..]));
        let mut asked = Vec::new();
        while let Some((peer, _)) = search.next() {
            assert!(!search.is_over());
            let rank = peers.iter().position(|&other| other == peer).unwrap();
            search.answered(peer, open(&peers[rank.saturating_sub(2)..rank]));
            asked.push(peer);
        }
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[..20]);
        // Straight on, for the nearer of the two is asked first.
        let mut expected: Vec<_> = (1..40).rev().step_by(2).map(|rank| peers[rank]).collect();
        expected.truncate(20);
        assert_eq!(asked[..20], expected);
        assert_eq!(search.requests().answered as usize, asked.len());
    }

    #[test]
    fn it_ends_when_nobody_is_left() {
        assert!(search(Vec::new()).is_over());
        let peers = peers(3);
        let mut search = search(open(&peers));
        assert_eq!(asked(&mut search), peers);
        search.answered(peers[2], Vec::new());
        search.failed(peers[0]);
        assert!(!search.is_over());
        search.answered(peers[1], Vec::new());
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[1..]);
        assert_eq!(search.to_tell()[0].1, [addr(OPEN)]);
    }

    #[test]
    fn a_failed_one_gives_way_to_the_next() {
        let peers = peers(25);
        let mut search = search_in_one_line(&peers);
        while let Some((peer, _)) = search.next() {
            if peers[..3].contains(&peer) {
                search.failed(peer);
            } else {
                search.answered(peer, Vec::new());
            }
        }
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[3..23]);
        assert_eq!(search.requests().sent, 23);
    }

    #[test]
    fn one_that_never_answers_holds_nobody_up() {
        let peers = peers(150);
        let mut search = search(open(&peers[..40]));
        assert_eq!(search.next(), Some(at(peers[0], &[OPEN])));
        // All others are asked meanwhile, those that they name too.
        let mut answers = 0;
        while let Some((peer, _)) = search.next() {
            assert!(!search.is_over());
            search.answered(peer, open(&peers[40 + answers..][..1]));
            answers += 1;
        }
        // With 100 answers it does not wait any longer.
        assert_eq!(answers, 100);
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[1..21]);
        // Had it answered or failed earlier, that would have been it.
        let mut search = search_in_one_line(&peers[..40]);
        search.next();
        for _ in 0..20 {
            let (peer, _) = search.next().unwrap();
            search.answered(peer, Vec::new());
        }
        assert!(!search.is_over());
        search.failed(peers[0]);
        assert!(search.is_over());
        assert_eq!(search.next(), None);
        assert_eq!(nearest(&search), peers[1..21]);
    }

    #[test]
    fn a_server_is_asked_once_however_often_it_is_named() {
        let peers = peers(12);
        let everybody = || open(&peers);
        let mut search = search([everybody(), everybody()].concat());
        let mut asked = asked(&mut search);
        assert_eq!(asked, peers[..10]);
        // While it is asked, once it has answered and once it has failed.
        search.failed(peers[0]);
        for &peer in &peers[1..10] {
            search.answered(peer, everybody());
        }
        while let Some((peer, _)) = search.next() {
            asked.push(peer);
            search.answered(peer, everybody());
        }
        assert_eq!(asked, peers);
        assert!(search.is_over());
    }

    #[test]
    fn one_that_has_answered_is_not_asked_at_another_address() {
        let peers = peers(3);
        let mut search = search(open(&peers[1..]));
        assert_eq!(asked(&mut search), peers[1..]);
        search.answered(peers[1], Vec::new());
        search.answered(peers[2], vec![at(peers[1], &["/ip4/5.6.7.8/tcp/1"])]);
        assert_eq!(search.next(), None);
        assert!(search.is_over());
        assert_eq!(search.to_tell()[0], at(peers[1], &[OPEN]));
    }

    /// Else one server on the way could hide all others from this node by false addresses.
    #[test]
    fn one_that_failed_is_tried_at_an_address_named_since() {
        const FALSE: &str = "/ip4/6.6.6.6/tcp/1";
        let peers = peers(5);
        let (honest, liar, other) = (peers[0], peers[1], peers[2]);
        let mut search = search(open(&[liar, other]));
        search.next();
        search.next();
        search.answered(liar, vec![at(honest, &[FALSE])]);
        assert_eq!(search.next(), Some(at(honest, &[FALSE])));
        // Named while it is being asked.
        search.answered(
            other,
            vec![at(honest, &[FALSE, OPEN]), at(peers[3], &[FALSE])],
        );
        assert_eq!(search.next(), Some(at(peers[3], &[FALSE])));
        assert_eq!(search.next(), None);
        search.failed(honest);
        assert!(!search.is_over());
        assert_eq!(search.next(), Some(at(honest, &[OPEN])));
        search.answered(honest, vec![at(peers[4], &[OPEN])]);
        // Named after it has failed.
        search.failed(peers[3]);
        assert_eq!(search.next(), Some(at(peers[4], &[OPEN])));
        search.answered(peers[4], open(&[peers[3]]));
        assert_eq!(search.next(), Some(at(peers[3], &[OPEN])));
        search.failed(peers[3]);
        assert_eq!(search.next(), None);
        assert!(search.is_over());
        assert_eq!(nearest(&search), [honest, liar, other, peers[4]]);
        // It may have answered at either.
        assert_eq!(search.to_tell()[0].1, [addr(FALSE), addr(OPEN)]);
    }

    #[test]
    fn nobody_is_asked_at_an_address_that_not_everybody_can_dial() {
        let peers = peers(3);
        let closed = [
            "/ip4/192.168.1.2/tcp/1",
            "/ip4/127.0.0.1/tcp/1",
            "/ip6/fe80::1/tcp/1",
            "/ip4/203.0.113.7/tcp/1",
            "/dns4/example.com/tcp/1",
            "/ip4/1.2.3.4/tcp/1/ws",
        ];
        let relayed = format!("{OPEN}/p2p/{}/p2p-circuit", peers[2]);
        let mixed = [&closed[..], &[&relayed, OPEN]].concat();
        let seeds = || vec![at(peers[0], &closed), at(peers[1], &mixed)];
        let mut search = search(seeds());
        assert_eq!(search.next(), Some(at(peers[1], &[OPEN])));
        assert_eq!(search.next(), None);
        search.answered(peers[1], seeds());
        assert_eq!(search.next(), None);
        assert!(search.is_over());

        let switches = TestSwitches {
            allow_loopback: true,
            ..Default::default()
        };
        let mut search = Timed::new(seeds(), switches);
        assert_eq!(search.next(), Some(at(peers[0], &closed[..2])));
        let switches = TestSwitches {
            ipv4_only: true,
            ..Default::default()
        };
        let seeds = vec![at(peers[0], &["/ip6/2a00:1450::7/tcp/1"])];
        assert!(Timed::new(seeds, switches).is_over());
    }

    /// The id at the end says nothing new, and an address may be made of 1000 of them.
    #[test]
    fn little_is_kept_of_the_addresses_named() {
        let peers = peers(20);
        let long = format!("{OPEN}{}", format!("/p2p/{}", peers[1]).repeat(1000));
        let mut search = search(vec![at(peers[0], &[&long, OPEN])]);
        assert_eq!(search.next(), Some(at(peers[0], &[OPEN])));

        // Each may name 8. At most 8 are handed over, first one from everybody who named some.
        let mut search = self::search(open(&peers[1..]));
        let named_by = |namer: usize| {
            let named = (1..=100).map(|port| format!("/ip4/1.2.3.{namer}/tcp/{port}"));
            let named: Vec<_> = named.map(|text| addr(&text)).collect();
            vec![(peers[0], named)]
        };
        let first_of = |namers: std::ops::Range<usize>| -> Vec<_> {
            namers
                .map(|namer| named_by(namer)[0].1[0].clone())
                .collect()
        };
        let seeds = asked(&mut search);
        search.answered(seeds[0], named_by(0));
        assert_eq!(
            search.next(),
            Some((peers[0], named_by(0)[0].1[..8].to_vec()))
        );
        for namer in 1..10 {
            search.answered(seeds[namer], named_by(namer));
        }
        search.failed(peers[0]);
        assert_eq!(search.next(), Some((peers[0], first_of(1..9))));
        search.failed(peers[0]);
        let (again, addrs) = search.next().unwrap();
        assert_eq!((again, addrs.len()), (peers[0], 8));
        assert_eq!(addrs[..1], first_of(9..10));
        // Three times are enough.
        search.failed(peers[0]);
        let (other, _) = search.next().unwrap();
        assert_ne!(other, peers[0]);
        search.answered(other, named_by(20));
        assert!(!asked(&mut search).contains(&peers[0]));
    }

    #[test]
    fn what_was_not_asked_does_not_count() {
        let peers = peers(30);
        let mut search = search(open(&peers[..1]));
        search.answered(peers[0], open(&peers[1..]));
        search.answered(peers[5], open(&peers[1..]));
        search.failed(peers[0]);
        assert_eq!(asked(&mut search), peers[..1]);
        search.answered(peers[0], Vec::new());
        // It is over, and stays so.
        assert!(search.is_over());
        search.answered(peers[0], open(&peers[1..]));
        search.failed(peers[0]);
        assert!(search.is_over());
        assert_eq!(search.next(), None);
        assert_eq!(nearest(&search), peers[..1]);
        let once = Requests {
            sent: 1,
            answered: 1,
        };
        assert_eq!(search.requests(), once);
    }

    #[test]
    fn who_was_still_being_asked_at_the_end_changes_nothing() {
        let peers = peers(40);
        let mut search = search_in_one_line(&peers);
        asked(&mut search);
        for rank in 0..20 {
            search.answered(peers[rank], Vec::new());
            search.next();
        }
        assert!(search.is_over());
        let before = search.requests();
        search.answered(peers[25], open(&peers));
        search.failed(peers[26]);
        assert_eq!(search.next(), None);
        assert_eq!(search.requests(), before);
        assert_eq!(nearest(&search), peers[..20]);
    }

    /// Whom the library asks first, of the servers in its table, and in which order.
    #[test]
    fn the_same_servers_are_nearest_as_for_the_library() {
        let me = peer(5000);
        let mut config = kad::Config::new(crate::node::swarm::KAD);
        config
            .set_periodic_bootstrap_interval(None)
            .set_parallelism(AT_ONCE.try_into().unwrap());
        let mut kad = kad::Behaviour::with_config(me, MemoryStore::new(me), config);
        for number in 0..200 {
            kad.add_address(&peer(number), addr(OPEN));
        }
        let mut known = Vec::new();
        for bucket in kad.kbuckets() {
            known.extend(bucket.iter().map(|entry| *entry.node.key.preimage()));
        }
        assert!(known.len() > 50);
        let mut cx = Context::from_waker(Waker::noop());
        // Half a second from now it would look for its own neighbours. Begun at once and ended at
        // every step, that asks nobody.
        kad.bootstrap().unwrap();
        let lookup = kad.get_providers(kad::RecordKey::new(&KEY));
        let mut dialled = Vec::new();
        loop {
            for mut query in kad.iter_queries_mut() {
                if query.id() != lookup {
                    query.finish();
                }
            }
            match kad.poll(&mut cx) {
                Poll::Ready(ToSwarm::Dial { opts }) => dialled.extend(opts.get_peer_id()),
                Poll::Ready(_) => {}
                Poll::Pending => break,
            }
        }
        assert_eq!(dialled.len(), AT_ONCE);
        assert_eq!(asked(&mut search(open(&known))), dialled);
    }

    /// Each of 2000 servers knows 20 that are much nearer to the key.
    #[test]
    fn the_nearest_are_found_from_far_away() {
        let peers = peers(2000);
        let ranks: std::collections::HashMap<_, _> = peers.iter().zip(0..).collect();
        let mut search = search_as_from(&peers[1950..]);
        let mut under_way = std::collections::VecDeque::new();
        let mut seen = HashSet::new();
        loop {
            while let Some((peer, _)) = search.next() {
                assert!(seen.insert(peer));
                under_way.push_back(peer);
            }
            assert!(under_way.len() <= AT_ONCE);
            if search.is_over() {
                break;
            }
            let peer = under_way.pop_front().expect("somebody is asked");
            let rank: usize = ranks[&peer];
            // Every seventh is gone.
            if rank % 7 == 3 {
                search.failed(peer);
            } else {
                search.answered(peer, open(&peers[rank / 8..rank / 8 + 20]));
            }
        }
        let expected: Vec<_> = (0..).filter(|rank| rank % 7 != 3).take(20).collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|rank: usize| peers[rank])
            .collect();
        assert_eq!(nearest(&search), expected);
        assert!(seen.len() < 100, "{}", seen.len());
    }

    #[test]
    fn a_silent_server_holds_its_place_for_3_s() {
        let peers = peers(40);
        let mut search = search(open(&peers));
        assert_eq!(asked(&mut search), peers[..10]);
        assert_eq!(search.due_in(), Some(Duration::from_secs(3)));
        search.now += Duration::from_secs(1);
        search.answered(peers[9], Vec::new());
        assert_eq!(asked(&mut search), [peers[10]]);
        assert_eq!(search.due_in(), Some(Duration::from_secs(2)));
        search.now += Duration::from_millis(1999);
        assert_eq!(search.next(), None);
        search.now += Duration::from_millis(1);
        // The one asked later still holds its own.
        assert_eq!(asked(&mut search), peers[11..20]);
        assert_eq!(search.due_in(), Some(Duration::from_secs(1)));
        // The end does not wait for those that were silent.
        for &peer in &peers[10..20] {
            search.answered(peer, Vec::new());
        }
        while let Some((peer, _)) = search.next() {
            search.answered(peer, Vec::new());
        }
        assert!(search.is_over());
        assert_eq!(search.due_in(), None);
        assert_eq!(nearest(&search), peers[9..29]);
    }

    #[test]
    fn a_server_that_answers_twice_is_not_waited_for_any_more() {
        let peers = peers(3);
        let mut search = search(open(&peers[1..]));
        assert_eq!(asked(&mut search), peers[1..]);
        search.answered(peers[1], vec![at(peers[0], &["/ip4/6.6.6.6/tcp/1"])]);
        assert_eq!(asked(&mut search), peers[..1]);
        // It is silent, and asked at another address too.
        search.now += Duration::from_secs(3);
        assert!(!search.is_over());
        search.answered(peers[2], vec![at(peers[0], &[OPEN])]);
        assert_eq!(asked(&mut search), peers[..1]);
        search.answered(peers[0], Vec::new());
        assert!(!search.is_over(), "the other try may still end");
        search.answered(peers[0], Vec::new());
        assert!(search.is_over());
    }

    #[test]
    fn a_late_answer_counts() {
        let peers = peers(30);
        let mut search = search(open(&peers[1..4]));
        assert_eq!(asked(&mut search).len(), 3);
        search.now += Duration::from_secs(9);
        search.answered(peers[2], open(&peers[10..11]));
        assert_eq!(asked(&mut search), [peers[10]]);
        search.now += Duration::from_secs(2);
        assert_eq!(search.next(), None);
        assert!(!search.is_over());
        // Its time is over, and what it names is asked all the same.
        search.answered(peers[1], open(&peers[..1]));
        assert_eq!(asked(&mut search), [peers[0]]);
        search.answered(peers[1], open(&peers[20..]));
        assert_eq!(search.next(), None);
        search.failed(peers[3]);
        search.answered(peers[3], open(&peers[20..]));
        assert_eq!(search.next(), None);
        search.failed(peers[10]);
        search.answered(peers[0], Vec::new());
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[..3]);
        assert_eq!(search.requests().answered, 3);
    }

    /// The first question to a server may end long after its time, when it is being asked again.
    #[test]
    fn the_end_of_an_older_question_does_not_end_the_newer_one() {
        let peers = peers(3);
        let begin = || {
            let mut search = search(open(&peers));
            assert_eq!(asked(&mut search).len(), 3);
            search.failed(peers[2]);
            search.answered(peers[1], vec![at(peers[0], &["/ip4/5.6.7.8/tcp/1"])]);
            search.now += Duration::from_secs(10);
            assert_eq!(search.next(), Some(at(peers[0], &["/ip4/5.6.7.8/tcp/1"])));
            search
        };
        let mut search = begin();
        search.failed(peers[0]);
        assert!(!search.is_over());
        search.answered(peers[0], Vec::new());
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[..2]);

        // Nor is it asked again once it has answered.
        let mut search = self::search(open(&peers));
        assert_eq!(asked(&mut search).len(), 3);
        search.answered(peers[1], vec![at(peers[0], &["/ip4/5.6.7.8/tcp/1"])]);
        search.now += Duration::from_secs(10);
        assert!(!search.is_over());
        search.answered(peers[0], Vec::new());
        assert_eq!(search.next(), None);

        let mut search = begin();
        search.failed(peers[0]);
        search.failed(peers[0]);
        assert!(search.is_over());
        assert_eq!(nearest(&search), peers[1..2]);
    }

    #[test]
    fn it_ends_after_120_s_whoever_is_still_asked() {
        // Each takes nearly all of its time, and names one that is nearer.
        let peers = peers(100);
        let mut search = search(open(&peers[99..]));
        let mut answered = 0;
        loop {
            let rank = 99 - answered;
            assert_eq!(asked(&mut search), [peers[rank]]);
            if search.due_in().unwrap() < Duration::from_millis(2900) {
                break;
            }
            search.now += Duration::from_millis(2900);
            search.answered(peers[rank], open(&peers[rank - 1..rank]));
            answered += 1;
        }
        let due = search.due_in().unwrap();
        search.now += due;
        assert!(search.is_over());
        assert_eq!(search.passed(), Duration::from_secs(120));
        assert_eq!(search.next(), None);
        assert_eq!(search.due_in(), None);
        assert_eq!(nearest(&search)[0], peers[100 - answered]);
        search.answered(peers[99 - answered], Vec::new());
        assert_eq!(nearest(&search)[0], peers[100 - answered]);
    }

    #[test]
    fn a_line_has_3_places_while_another_wants_some() {
        let peers = peers(100);
        // Two seeds, the first of which names the nearest.
        let mut search = search(open(&[peers[50], peers[60]]));
        assert_eq!(asked(&mut search).len(), 2);
        search.answered(peers[50], open(&peers[..20]));
        // The other seed has yet to answer.
        assert_eq!(asked(&mut search), peers[..3]);
        search.answered(peers[60], open(&peers[20..40]));
        assert_eq!(asked(&mut search), peers[20..23]);
        // One that is in both takes a place of either.
        search.answered(peers[20], open(&peers[5..6]));
        assert_eq!(asked(&mut search), [peers[5]]);
        search.answered(peers[5], Vec::new());
        assert_eq!(asked(&mut search), [peers[23]]);
    }

    #[test]
    fn a_server_in_two_lines_takes_the_place_of_the_emptier_one() {
        let peers = peers(100);
        let mut search = search(open(&[peers[50], peers[60]]));
        assert_eq!(asked(&mut search).len(), 2);
        search.answered(peers[50], open(&peers[..3]));
        search.answered(peers[60], open(&peers[2..3]));
        assert_eq!(asked(&mut search), peers[..3]);
        search.answered(peers[0], open(&peers[10..14]));
        // The first line holds one place, and has room for two.
        assert_eq!(asked(&mut search), peers[10..12]);
    }

    #[test]
    fn one_line_alone_ends_with_20_answers() {
        let peers = peers(100);
        let mut search = search(open(&peers[99..]));
        search.next();
        search.answered(peers[99], open(&peers[..40]));
        while let Some((peer, _)) = search.next() {
            search.answered(peer, Vec::new());
        }
        assert!(search.is_over());
        assert_eq!(search.requests().sent, 21);
        assert_eq!(nearest(&search), peers[..20]);
    }

    /// Whoever names a server first cannot put its right address behind the false ones.
    #[test]
    fn an_address_has_the_best_turn_that_any_line_gives_it() {
        let peers = peers(5);
        let mut search = search(open(&peers[1..4]));
        assert_eq!(asked(&mut search).len(), 3);
        let many = |ip: &str, count: usize| -> Vec<_> {
            let addrs = (1..=count).map(|port| addr(&format!("/ip4/{ip}/tcp/{port}")));
            addrs.collect()
        };
        let behind = [many("6.6.6.6", 7), vec![addr(OPEN)]].concat();
        search.answered(peers[1], vec![(peers[0], behind)]);
        search.answered(peers[2], open(&peers[..1]));
        search.answered(peers[3], vec![(peers[0], many("5.6.7.8", 8))]);
        let (peer, addrs) = search.next().unwrap();
        assert_eq!((peer, addrs.len()), (peers[0], 8));
        assert!(addrs.contains(&addr(OPEN)));
    }

    #[test]
    fn one_line_alone_has_all_places() {
        let peers = peers(100);
        let mut search = search(open(&peers[99..]));
        search.next();
        search.answered(peers[99], open(&peers[..20]));
        assert_eq!(asked(&mut search), peers[..10]);
        // Also once the others have nobody left.
        let mut search = self::search(open(&peers[98..]));
        assert_eq!(asked(&mut search).len(), 2);
        search.answered(peers[99], open(&peers[..20]));
        assert_eq!(asked(&mut search), peers[..3]);
        search.failed(peers[98]);
        assert_eq!(asked(&mut search), peers[3..10]);
    }

    /// What a server does when it is asked at an address.
    enum Does {
        Answers(Duration, Vec<(PeerId, Vec<Multiaddr>)>),
        FailsAtOnce,
        FailsAfter(Duration),
        Nothing,
    }

    const HONEST: Duration = Duration::from_millis(100);
    /// How long it takes a liar that wants to be first.
    const QUICK: Duration = Duration::from_millis(1);

    /// Goes on until the search is over. Gives when each server was asked.
    fn run(
        search: &mut Timed,
        mut server: impl FnMut(PeerId, &[Multiaddr]) -> Does,
    ) -> Vec<(Duration, PeerId)> {
        let mut log = Vec::new();
        // `None` for one that fails.
        let mut answers: Vec<(Instant, PeerId, Option<Vec<_>>)> = Vec::new();
        while !search.is_over() {
            while let Some((peer, addrs)) = search.next() {
                log.push((search.passed(), peer));
                match server(peer, &addrs) {
                    Does::Answers(after, nearer) => {
                        answers.push((search.now + after, peer, Some(nearer)));
                    }
                    Does::FailsAfter(after) => answers.push((search.now + after, peer, None)),
                    Does::FailsAtOnce => search.failed(peer),
                    Does::Nothing => {}
                }
            }
            let Some(due) = search.due_in() else { break };
            let next = (0..answers.len()).min_by_key(|&index| answers[index].0);
            match next {
                Some(index) if answers[index].0 <= search.now + due => {
                    let (at, peer, nearer) = answers.swap_remove(index);
                    search.now = at;
                    match nearer {
                        Some(nearer) => search.answered(peer, nearer),
                        None => search.failed(peer),
                    }
                }
                _ => search.now += due,
            }
            assert!(search.passed() <= Duration::from_secs(120));
        }
        // Each counts for one line, however many know the server.
        let tries = &search.search.tries;
        assert_eq!(tries.iter().sum::<u32>() as usize, log.len());
        assert!(tries.iter().all(|&tries| tries <= 100), "{tries:?}");
        log
    }

    /// What the honest server of this rank among them names.
    fn honestly(honest: &[PeerId], rank: usize) -> Vec<(PeerId, Vec<Multiaddr>)> {
        open(&honest[rank / 8..rank / 8 + 20])
    }

    /// All of `servers` have been asked within `within`.
    #[track_caller]
    fn all_asked(log: &[(Duration, PeerId)], servers: &[PeerId], within: Duration) {
        let asked = |server| log.iter().any(|&(at, peer)| peer == server && at < within);
        let missing = servers.iter().filter(|&&server| !asked(server)).count();
        assert_eq!(missing, 0, "of {} asked", log.len());
    }

    /// The nearest of all are silent. A single server names them, sooner than any other answers.
    #[test]
    fn silent_servers_named_by_a_liar_keep_nobody_away() {
        let peers = peers(1000);
        for silent in [10, 20] {
            let (silent, honest) = peers.split_at(silent);
            let liar = honest[honest.len() - 1];
            for seeds in [2, 4, 12, 40] {
                let known = &honest[honest.len() - seeds..];
                let mut search = search(open(known));
                let log = run(&mut search, |peer, _| {
                    if peer == liar {
                        Does::Answers(Duration::from_millis(1), open(silent))
                    } else if let Some(rank) = honest.iter().position(|&other| other == peer) {
                        Does::Answers(HONEST, honestly(honest, rank))
                    } else {
                        Does::Nothing
                    }
                });
                all_asked(&log, &honest[..20], Duration::from_secs(3));
                assert_eq!(nearest(&search), honest[..20]);
            }
        }
    }

    /// They answer at once, and each names 20 more that do the same. Some name the honest ones too,
    /// so that these count for the liars' line, and silent ones that are nearer.
    #[test]
    fn a_chain_of_liars_keeps_nobody_away() {
        let peers = peers(6000);
        let silent = &peers[..15];
        let nearest_honest = &peers[15..35];
        // Between the nearest and the others.
        let liars = &peers[35..4000];
        let honest = [nearest_honest, &peers[4000..]].concat();
        for names_others in [false, true] {
            for seeds in [2, 4, 12, 40] {
                let known = [&liars[..1], &honest[honest.len() - seeds..]].concat();
                let mut search = search(open(&known));
                let mut named = 1;
                let log = run(&mut search, |peer, _| {
                    if let Some(rank) = honest.iter().position(|&other| other == peer) {
                        return Does::Answers(HONEST, honestly(&honest, rank));
                    }
                    if silent.contains(&peer) {
                        return Does::Nothing;
                    }
                    let mut names = open(&liars[named..][..20]);
                    named += 20;
                    if names_others && named == 21 {
                        names = open(&honest[20..38]);
                        names.extend(open(&liars[1..3]));
                    } else if names_others && named % 40 == 1 {
                        names = open(&[silent, &honest[38..43]].concat());
                    }
                    Does::Answers(Duration::from_millis(1), names)
                });
                all_asked(&log, nearest_honest, Duration::from_secs(5));
                let nearest = nearest(&search);
                assert_eq!(nearest, nearest_honest, "{seeds} {names_others}");
            }
        }
    }

    /// As measured on the public network: nearly all that answer do so within 1.3 s.
    #[test]
    fn with_a_fifth_of_the_servers_silent_it_is_over_within_10_s() {
        let peers = peers(1000);
        for first_silent in 0..5 {
            let is_silent = |rank: usize| rank % 5 == first_silent;
            let ranks = (0..).filter(|&rank| !is_silent(rank));
            let expected: Vec<_> = ranks.take(20).map(|rank| peers[rank]).collect();
            for seeds in [5, 20] {
                let mut search = search_as_from(&peers[peers.len() - seeds..]);
                run(&mut search, |peer, _| {
                    let rank = peers.iter().position(|&other| other == peer).unwrap();
                    if is_silent(rank) {
                        return Does::Nothing;
                    }
                    let after = Duration::from_millis(100 + (rank * 397 % 1200) as u64);
                    Does::Answers(after, honestly(&peers, rank))
                });
                let passed = search.passed();
                assert!(passed < Duration::from_secs(10), "{passed:?}, {seeds}");
                assert_eq!(nearest(&search), expected);
            }
        }
    }

    /// The more lines have to know a server before it counts for all, the more are asked in vain. With
    /// one line more than now it would be up to 95.
    #[test]
    fn with_a_third_of_the_servers_silent_no_more_than_80_are_asked() {
        let peers = peers(5000);
        for first_silent in 0..3 {
            for seeds in [5, 25] {
                let mut search = search_as_from(&peers[peers.len() - seeds..]);
                let log = run(&mut search, |peer, _| {
                    let rank = peers.iter().position(|&other| other == peer).unwrap();
                    if rank % 3 == first_silent {
                        return Does::Nothing;
                    }
                    let after = Duration::from_millis(100 + (rank * 397 % 1200) as u64);
                    Does::Answers(after, honestly(&peers, rank))
                });
                let asked = log.len();
                assert!(asked <= 80, "{asked}, {first_silent} {seeds}");
            }
        }
    }

    /// As over a slow line. That each has lost its place by then is no reason to end with nobody.
    #[test]
    fn servers_that_all_take_long_are_waited_for() {
        let peers = peers(100);
        let mut search = search(open(&peers[95..]));
        run(&mut search, |peer, _| {
            let rank = peers.iter().position(|&other| other == peer).unwrap();
            Does::Answers(Duration::from_secs(6), honestly(&peers, rank))
        });
        assert_eq!(nearest(&search).len(), 20);
        // Not for ever: until 10 s after the last question, which is asked after 4 s here.
        let mut search = self::search(open(&peers[..5]));
        assert_eq!(asked(&mut search), peers[..5]);
        search.now += Duration::from_secs(4);
        search.answered(peers[4], open(&peers[5..6]));
        assert_eq!(asked(&mut search), [peers[5]]);
        search.now += Duration::from_secs(3);
        assert_eq!(search.next(), None);
        // Nobody holds a place any more.
        assert_eq!(search.due_in(), Some(Duration::from_secs(7)));
        search.now += Duration::from_millis(6999);
        assert!(!search.is_over());
        assert_eq!(search.due_in(), Some(Duration::from_millis(1)));
        search.now += Duration::from_millis(1);
        assert!(search.is_over());
        assert_eq!(nearest(&search), [peers[4]]);
        // Nor once nothing can come any more.
        let mut search = self::search(open(&peers[..2]));
        assert_eq!(asked(&mut search).len(), 2);
        search.now += Duration::from_secs(5);
        search.failed(peers[0]);
        assert!(!search.is_over());
        search.failed(peers[1]);
        assert!(search.is_over());
    }

    /// Each time at addresses that nobody has named before.
    #[test]
    fn false_addresses_keep_nobody_away() {
        let peers = peers(3000);
        let honest = [&peers[..20], &peers[2000..]].concat();
        let liars = &peers[20..2000];
        for fails_at_once in [true, false] {
            let known = [&liars[..1], &honest[honest.len() - 5..]].concat();
            let mut search = search(open(&known));
            let mut answers = 0;
            run(&mut search, |peer, addrs| {
                if let Some(rank) = honest.iter().position(|&other| other == peer) {
                    return if addrs.contains(&addr(OPEN)) {
                        Does::Answers(HONEST, honestly(&honest, rank))
                    } else if fails_at_once {
                        Does::FailsAtOnce
                    } else {
                        Does::Nothing
                    };
                }
                answers += 1;
                let false_addr = |n| addr(&format!("/ip4/6.6.{answers}.{n}/tcp/1"));
                let mut names: Vec<_> = honest[..15]
                    .iter()
                    .map(|&peer| (peer, (1..=8).map(false_addr).collect()))
                    .collect();
                names.extend(open(&liars[answers * 5..][..5]));
                Does::Answers(Duration::from_millis(1), names)
            });
            assert_eq!(nearest(&search), honest[..20], "{fails_at_once}");
        }
    }

    /// Goes on until the search is over, with one more seed for each group of `invented`. That one
    /// and its group are one machine, which takes `delay` to answer and names the group alone. Of
    /// the honest servers the last `seeds` are known.
    fn beside_liars(
        invented: &[&[PeerId]],
        liars: &[PeerId],
        honest: &[PeerId],
        seeds: usize,
        delay: Duration,
    ) -> (Timed, Vec<(Duration, PeerId)>) {
        let known = [liars, &honest[honest.len() - seeds..]].concat();
        let mut search = search(open(&known));
        let log = run(&mut search, |peer, _| {
            if let Some(rank) = honest.iter().position(|&other| other == peer) {
                return Does::Answers(HONEST, honestly(honest, rank));
            }
            let line = liars.iter().position(|&liar| liar == peer);
            let names = line.map_or(Vec::new(), |line| open(invented[line]));
            Does::Answers(delay, names)
        });
        (search, log)
    }

    /// How a liar whose servers fail speaks of honest servers that it knows.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum OfHonest {
        SaysNothing,
        /// At this address, from the one of this rank on.
        Names(&'static str, usize),
    }

    /// Whether the 20 nearest honest servers are asked soon beside so many liars. Each liar answers
    /// after 1 ms and names 20 servers that are nearer than all honest ones: one does the same, and
    /// the others fail. If it speaks of honest servers, these take the places of eight of them, and
    /// it is the first to name them.
    #[track_caller]
    fn found_beside_failing_ones(
        peers: &[PeerId],
        liars: usize,
        fails_after: Duration,
        seeds: usize,
        of_honest: OfHonest,
    ) {
        let (invented, honest) = peers.split_at(1000);
        let (liars, invented) = invented.split_at(liars);
        let known = [liars, &honest[honest.len() - seeds..]].concat();
        let mut search = search(open(&known));
        let mut lying: HashSet<_> = liars.iter().copied().collect();
        let mut invented = invented.iter().copied();
        let first = match of_honest {
            OfHonest::SaysNothing => 0,
            OfHonest::Names(_, first) => first,
        };
        let mut known_to_liars = honest[first..].iter().copied();
        let log = run(&mut search, |peer, addrs| {
            if let Some(rank) = honest.iter().position(|&other| other == peer) {
                return if addrs.contains(&addr(OPEN)) {
                    Does::Answers(HONEST, honestly(honest, rank))
                } else {
                    Does::FailsAtOnce
                };
            }
            if lying.contains(&peer) {
                let mut names = Vec::new();
                if let OfHonest::Names(there, _) = of_honest {
                    let some = known_to_liars.by_ref().take(8);
                    names.extend(some.map(|peer| at(peer, &[there])));
                }
                let more: Vec<_> = invented.by_ref().take(20 - names.len()).collect();
                lying.extend(more.first());
                names.extend(open(&more));
                return Does::Answers(QUICK, names);
            }
            if fails_after.is_zero() {
                Does::FailsAtOnce
            } else {
                Does::FailsAfter(fails_after)
            }
        });
        let case = format!("{} {fails_after:?} {seeds} {of_honest:?}", liars.len());
        let tries = log.len();
        let was_asked = |peer: &&PeerId| log.iter().any(|(_, other)| other == *peer);
        let asked = honest[..20].iter().filter(was_asked).count();
        assert_eq!(asked, 20, "after {tries} tries: {case}");
        let has_answered = |peer: &&PeerId| search.search.answered.values().any(|one| one == *peer);
        let found = honest[..20].iter().filter(has_answered).count();
        assert_eq!(found, 20, "after {tries} tries: {case}");
        assert!(tries < 300, "{tries}: {case}");
        let passed = search.passed();
        assert!(passed < Duration::from_secs(5), "{passed:?}: {case}");
    }

    /// An address to which there is no way fails sooner than any honest server answers.
    #[test]
    fn a_line_of_servers_that_fail_does_not_use_up_the_tries_of_the_others() {
        let peers = peers(3000);
        for (liars, seeds) in [(1, 1), (1, 5), (1, 18), (2, 5), (2, 18)] {
            for fails_after in [0, 5].map(Duration::from_millis) {
                found_beside_failing_ones(&peers, liars, fails_after, seeds, OfHonest::SaysNothing);
            }
        }
    }

    /// Left out of the fast tests, for they take seconds each.
    mod slow {
        use super::*;

        /// So that they are in its line too, and may be asked for it.
        #[test]
        fn nor_does_one_that_is_the_first_to_name_honest_servers() {
            let peers = peers(3000);
            // The nearest, those that the seeds name, and the last seeds.
            for first in [0, 245, 1984] {
                for there in [OPEN, "/ip4/6.6.6.6/tcp/1"] {
                    let of_honest = OfHonest::Names(there, first);
                    for (liars, seeds) in [(1, 1), (1, 5), (1, 18), (2, 5), (2, 18)] {
                        for fails_after in [0, 5].map(Duration::from_millis) {
                            found_beside_failing_ones(&peers, liars, fails_after, seeds, of_honest);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_line_that_has_had_its_tries_neither_ends_the_search_nor_keeps_it_open() {
        let peers = peers(202);
        let (invented, honest) = peers[..200].split_at(150);
        let (liar, seed) = (peers[200], peers[201]);
        let mut search = search(open(&[liar, seed]));
        assert_eq!(asked(&mut search), [liar, seed]);
        search.answered(liar, open(invented));
        let mut tries = 1;
        while let Some((peer, _)) = search.next() {
            assert!(invented.contains(&peer));
            search.failed(peer);
            tries += 1;
        }
        assert_eq!(tries, 100);
        // The seed may still answer.
        assert!(!search.is_over());
        assert_eq!(search.due_in(), Some(Duration::from_secs(3)));
        search.now += Duration::from_secs(1);
        search.answered(seed, open(honest));
        let mut found = Vec::new();
        while !search.is_over() {
            // It has all places, for the liar's line wants none any more.
            let next = asked(&mut search);
            assert_eq!(next, honest[found.len()..][..10]);
            for peer in next {
                search.answered(peer, Vec::new());
                found.push(peer);
            }
        }
        // 51 of the other line, all nearer, have not been asked.
        assert_eq!(found, honest[..20]);
        assert_eq!(nearest(&search), found);
        assert_eq!(search.requests().sent, 121);

        // Alone it ends when it has had its tries: there is nobody else to wait for.
        let mut search = self::search(open(&[liar]));
        assert_eq!(asked(&mut search), [liar]);
        search.answered(liar, open(invented));
        while let Some((peer, _)) = search.next() {
            search.failed(peer);
        }
        assert!(search.is_over());
        assert_eq!(search.requests().sent, 100);
    }

    /// Each has 20 servers that are nearer than all others.
    #[test]
    fn two_liars_do_not_end_the_search_before_the_others_are_asked() {
        let peers = peers(1000);
        let (liars, honest) = (&peers[40..42], &peers[42..]);
        for seeds in [5, 20] {
            let invented = [&peers[..20], &peers[20..40]];
            let (_, log) = beside_liars(&invented, liars, honest, seeds, QUICK);
            all_asked(&log, &honest[..20], Duration::from_secs(5));
        }
    }

    /// So that each is known to two lines, as honest ones are.
    #[test]
    fn two_liars_that_name_the_same_servers_do_not_end_the_search_either() {
        let peers = peers(1000);
        let (liars, honest) = (&peers[20..22], &peers[22..]);
        for seeds in [1, 2, 5, 20] {
            for delay in [1, 20, 150] {
                let invented = [&peers[..20]; 2];
                let delay = Duration::from_millis(delay);
                let (_, log) = beside_liars(&invented, liars, honest, seeds, delay);
                all_asked(&log, &honest[..20], Duration::from_secs(5));
            }
        }
    }

    #[test]
    fn the_nearest_that_several_lines_know_are_told_too() {
        let peers = peers(1000);
        let (liars, honest) = (&peers[40..42], &peers[42..]);
        for seeds in [5, 20] {
            for invented in [&[&peers[..20]][..], &[&peers[..20], &peers[20..40]]] {
                let liars = &liars[..invented.len()];
                let (search, _) = beside_liars(invented, liars, honest, seeds, QUICK);
                let told = told(&search);
                assert_eq!(told[..20], peers[..20]);
                assert!(told.len() <= 40, "{}", told.len());
                let missing = honest[..15].iter().filter(|peer| !told.contains(peer));
                assert_eq!(missing.count(), 0, "{seeds} {}", liars.len());
            }
        }
    }

    /// What the honest one leads to is known to its line alone, like all that the liar invents.
    #[test]
    fn beside_a_liar_one_honest_seed_has_its_nearest_3_told() {
        let peers = peers(1000);
        let (liars, honest) = (&peers[40..42], &peers[42..]);
        for invented in [&[&peers[..20]][..], &[&peers[..20], &peers[20..40]]] {
            let liars = &liars[..invented.len()];
            let (search, _) = beside_liars(invented, liars, honest, 1, QUICK);
            let told = told(&search);
            assert_eq!(told[..20], peers[..20]);
            for peer in &honest[..3] {
                assert!(told.contains(peer), "{} liars", liars.len());
            }
            assert!(told.len() <= 40, "{}", told.len());
        }
    }

    /// Else the places beside the 20 nearest would all go to what the second and the third name.
    #[test]
    fn beside_three_liars_each_honest_line_has_its_nearest_3_told() {
        let peers = peers(1000);
        let (liars, honest) = (&peers[40..43], &peers[43..]);
        let invented = [&peers[..20], &peers[20..40], &peers[20..40]];
        for seeds in [1, 2, 5] {
            let (search, _) = beside_liars(&invented, liars, honest, seeds, QUICK);
            let told = told(&search);
            assert_eq!(told[..20], nearest(&search));
            assert!(told.len() <= 40, "{}", told.len());
            let Search {
                servers, answered, ..
            } = &search.search;
            for line in liars.len()..liars.len() + seeds {
                let of_line = answered
                    .values()
                    .filter(|peer| servers[*peer].lines.contains(&line));
                let first: Vec<_> = of_line.take(3).collect();
                assert_eq!(first.len(), 3, "{seeds}");
                let missing = first.iter().filter(|peer| !told.contains(peer));
                assert_eq!(missing.count(), 0, "line {line} of {seeds}");
            }
        }
    }

    #[test]
    fn it_ends_after_300_tries() {
        let peers = peers(400);
        let mut search = search(open(&peers));
        let mut tries = 0;
        let mut last = Vec::new();
        while tries < 300 {
            last = asked(&mut search);
            tries += last.len();
            assert!(!search.is_over());
            if tries < 300 {
                search.now += Duration::from_secs(3);
            }
        }
        assert_eq!((tries, search.requests().sent), (300, 300));
        // Nobody else is asked, whatever comes of these. They may still answer.
        search.failed(last[0]);
        search.answered(last[1], Vec::new());
        assert_eq!(search.next(), None);
        assert!(!search.is_over());
        assert_eq!(nearest(&search), last[1..2]);
        assert_eq!(search.due_in(), Some(Duration::from_secs(3)));
        search.now += Duration::from_secs(3);
        assert_eq!(search.next(), None);
        assert_eq!(search.due_in(), Some(Duration::from_secs(7)));
        search.now += Duration::from_secs(7);
        assert!(search.is_over());
        assert_eq!(search.requests().sent, 300);
    }

    #[test]
    fn without_a_liar_the_20_nearest_are_told_and_few_more() {
        let peers = peers(1000);
        for seeds in [1, 2, 5] {
            let (search, _) = beside_liars(&[], &[], &peers, seeds, QUICK);
            let told = told(&search);
            assert_eq!(told[..20], peers[..20]);
            let most = 20 + 2 * seeds + 2;
            assert!(told.len() <= most, "{} with {seeds}", told.len());
            let once: HashSet<_> = told.iter().collect();
            assert_eq!(once.len(), told.len());
        }
    }

    /// One machine has the 20 names nearest to the key, and all honest servers near it know them. They
    /// answer first, and name each other.
    fn beside_20_known_liars(
        lines: Vec<Vec<PeerId>>,
        peers: &[PeerId],
    ) -> (Timed, HashSet<PeerId>) {
        let (liars, honest) = peers.split_at(20);
        let lines = lines.iter().map(|line| open(line)).collect();
        let mut search = Timed::in_lines(lines, TestSwitches::default());
        let log = run(&mut search, |peer, _| {
            let Some(rank) = honest.iter().position(|&other| other == peer) else {
                return Does::Answers(QUICK, open(liars));
            };
            // The farther ones do not know them.
            let first = if rank < 160 { 0 } else { 20 + rank / 8 };
            Does::Answers(HONEST, open(&peers[first..first + 20]))
        });
        let asked = log.into_iter().map(|(_, peer)| peer);
        (search, asked.filter(|peer| !liars.contains(peer)).collect())
    }

    /// They are the nearest that this node knows once it has met them.
    #[test]
    fn known_liars_near_the_key_do_not_end_a_search_among_themselves() {
        let peers = peers(1000);
        let liars = &peers[..20];
        for others in [&peers[20..21], &peers[900..901], &peers[995..]] {
            let alone = others.iter().map(|&peer| vec![peer]);
            let lines = std::iter::once(liars.to_vec()).chain(alone).collect();
            let (search, asked) = beside_20_known_liars(lines, &peers);
            assert!(others.iter().all(|peer| asked.contains(peer)));
            // Of the honest ones, some of the nearest are told.
            let told = told(&search);
            let honest = told.iter().filter(|peer| !liars.contains(peer));
            assert!(honest.count() >= 1, "{} told", told.len());
            assert!(told.len() <= 40);
        }
        // Even if some of them have lines of their own.
        let alone = [&liars[15..], &peers[990..991]].concat();
        let alone = alone.into_iter().map(|peer| vec![peer]);
        let lines = std::iter::once(liars[..15].to_vec()).chain(alone).collect();
        let (search, asked) = beside_20_known_liars(lines, &peers);
        assert!(asked.contains(&peers[990]));
        assert!(told(&search).contains(&peers[990]));
    }

    /// It was asked at false addresses after its time was over, and then answered the first time.
    #[test]
    fn who_answers_late_is_told_where_it_answered() {
        const FALSE: &str = "/ip4/6.6.6.6/tcp/1";
        let peers = peers(3);
        let mut search = search(open(&peers));
        assert_eq!(asked(&mut search).len(), 3);
        search.answered(peers[1], vec![at(peers[0], &[FALSE])]);
        search.now += Duration::from_secs(10);
        assert_eq!(search.next(), Some(at(peers[0], &[FALSE])));
        search.answered(peers[0], Vec::new());
        assert_eq!(search.to_tell()[0], at(peers[0], &[OPEN, FALSE]));
    }
}
