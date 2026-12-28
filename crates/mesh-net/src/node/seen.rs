//! Where this machine is seen from outside, by what others say. That is what a hole punch offers, and
//! what servers are asked to test.
//!
//! Anybody who is connected can say anything, as often as they like, and would push out what is true.
//! So one machine's word counts once: the last address that it named. What a bootstrap peer says, or a
//! relay in use, goes before what others say, however many those are.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use libp2p::{Multiaddr, PeerId};

use super::paths::punch_candidates;
use super::{TestSwitches, swarm};

/// So many addresses are offered. The library would take no more.
const OFFERED: usize = 20;
/// The words of so many machines are kept.
const MOST_WORDS: usize = 256;
/// Addresses that are tested on the word of one machine. Others wait for a second one: behind a router
/// that gives every connection a port of its own, nearly everybody names another address, and a test
/// can cost 100 kB sent.
const TESTED_AT_ONCE: usize = 4;
/// So many are tested on the word of just anybody, until the network changes.
const MOST_TESTED: usize = 20;
/// A machine's word is taken once in this time, for each one has all of them ranked anew. What it says
/// in between waits, and only the last of that counts.
const TAKEN_EVERY: Duration = Duration::from_secs(1);

pub(super) struct Seen {
    switches: TestSwitches,
    words: HashMap<PeerId, Word>,
    /// Of all words that ever came. Gives each its number.
    count: u64,
    /// The bootstrap peers and the relays in use.
    first: HashSet<PeerId>,
    /// The network has changed since the last word came.
    are_old: bool,
    /// Since that change.
    tested: HashSet<Multiaddr>,
    /// How many words were looked at to rank and to choose, each time anew.
    #[cfg(test)]
    looked_at: std::cell::Cell<usize>,
}

struct Word {
    addr: Multiaddr,
    /// The greater, the later.
    number: u64,
    taken_at: Instant,
    /// What this machine has said since.
    waits: Option<Multiaddr>,
    /// An address was tested on this machine's word, this one or an earlier one. There is no second:
    /// it could name a new one every moment.
    has_had_test: bool,
}

/// What speaks for an address: the most in the first place, then in the second, and so on.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Weight {
    /// Bootstrap peers and relays in use that name it.
    first: usize,
    others: usize,
    /// When it was last named.
    latest: u64,
}

/// The machines that name an address and have not had a test.
#[derive(Clone, Copy, Default)]
struct Fresh {
    count: usize,
    /// One of them goes before others.
    has_first: bool,
}

impl Seen {
    pub(super) fn new(switches: TestSwitches) -> Self {
        Self {
            switches,
            words: HashMap::new(),
            count: 0,
            first: HashSet::new(),
            are_old: false,
            tested: HashSet::new(),
            #[cfg(test)]
            looked_at: Default::default(),
        }
    }

    /// Who the bootstrap peers and the relays in use are now. Whether that is new.
    pub(super) fn set_first(&mut self, first: HashSet<PeerId>) -> bool {
        let is_new = self.first != first;
        self.first = first;
        is_new
    }

    /// `peer` says that it sees this node at `addr`. Whether that changes anything now: it may have to
    /// wait, see [`Self::deadline`], or be of no use. Others also name this node's address in their own
    /// LAN or container.
    pub(super) fn says(&mut self, peer: PeerId, addr: &Multiaddr, now: Instant) -> bool {
        let addr = swarm::without_peer(addr);
        if punch_candidates(std::slice::from_ref(&addr), self.switches).is_empty() {
            return false;
        }
        if std::mem::take(&mut self.are_old) {
            self.words.clear();
        }
        if let Some(word) = self.words.get_mut(&peer)
            && now < word.taken_at + TAKEN_EVERY
        {
            word.waits = (word.addr != addr).then_some(addr);
            return false;
        }
        if self.words.len() >= MOST_WORDS && !self.words.contains_key(&peer) {
            self.forget_one();
        }
        self.take(peer, addr, now);
        true
    }

    fn take(&mut self, peer: PeerId, addr: Multiaddr, now: Instant) {
        self.count += 1;
        let has_had_test = self.words.get(&peer).is_some_and(|word| word.has_had_test);
        let word = Word {
            addr,
            number: self.count,
            taken_at: now,
            waits: None,
            has_had_test,
        };
        self.words.insert(peer, word);
    }

    /// Takes the words that have waited long enough. Whether there were any.
    pub(super) fn tick(&mut self, now: Instant) -> bool {
        let words = self.words.iter_mut();
        let due = words.filter(|(_, word)| word.taken_at + TAKEN_EVERY <= now);
        let due: Vec<_> = due
            .filter_map(|(peer, word)| Some((*peer, word.waits.take()?)))
            .collect();
        let has_word = !due.is_empty();
        for (peer, addr) in due {
            self.take(peer, addr, now);
        }
        has_word
    }

    /// When to call [`Self::tick`].
    pub(super) fn deadline(&self) -> Option<Instant> {
        let waiting = self.words.values().filter(|word| word.waits.is_some());
        waiting.map(|word| word.taken_at + TAKEN_EVERY).min()
    }

    /// The oldest word, and one that goes before others only if there is no other.
    fn forget_one(&mut self) {
        let words = self.words.iter();
        let oldest = words.min_by_key(|(peer, word)| (self.first.contains(peer), word.number));
        if let Some(peer) = oldest.map(|(peer, _)| *peer) {
            self.words.remove(&peer);
        }
    }

    /// The network changed. The words go when the first one in the new network comes: until then there is
    /// nothing better to offer, and if the change was none they are still right. The connections that stay
    /// say theirs again within a few minutes. What waits is no news of the new network either.
    pub(super) fn network_changed(&mut self) {
        self.are_old = true;
        self.tested.clear();
        for word in self.words.values_mut() {
            word.waits = None;
        }
    }

    /// What to offer for a hole punch, the best first.
    pub(super) fn offered(&self) -> Vec<Multiaddr> {
        let ranked = self.ranked().into_iter();
        ranked.take(OFFERED).map(|(addr, _)| addr.clone()).collect()
    }

    /// Every address that is named, the best first. Looks at each word once.
    fn ranked(&self) -> Vec<(&Multiaddr, Fresh)> {
        let mut named = HashMap::<&Multiaddr, (Weight, Fresh)>::new();
        for (peer, word) in self.look_at_all() {
            let (weight, fresh) = named.entry(&word.addr).or_default();
            let is_first = self.first.contains(peer);
            match is_first {
                true => weight.first += 1,
                false => weight.others += 1,
            }
            weight.latest = weight.latest.max(word.number);
            if !word.has_had_test {
                fresh.count += 1;
                fresh.has_first |= is_first;
            }
        }
        let mut ranked: Vec<_> = named.into_iter().collect();
        ranked.sort_unstable_by_key(|(_, (weight, _))| Reverse(*weight));
        let ranked = ranked.into_iter();
        ranked.map(|(addr, (_, fresh))| (addr, fresh)).collect()
    }

    fn look_at_all(&self) -> impl Iterator<Item = (&PeerId, &Word)> {
        #[cfg(test)]
        self.looked_at.update(|count| count + self.words.len());
        self.words.iter()
    }

    /// The addresses that are worth a test now, each only once until the network changes.
    pub(super) fn to_test(&mut self) -> Vec<Multiaddr> {
        if self.are_old {
            return Vec::new();
        }
        let mut to_test = Vec::new();
        for (addr, fresh) in self.ranked() {
            let tested = self.tested.len() + to_test.len();
            let is_worth_it = fresh.has_first
                || tested < TESTED_AT_ONCE && fresh.count >= 1
                || tested < MOST_TESTED && fresh.count >= 2;
            if is_worth_it && !self.tested.contains(addr) {
                to_test.push(addr.clone());
            }
        }
        if !to_test.is_empty() {
            #[cfg(test)]
            self.looked_at.update(|count| count + self.words.len());
            self.tested.extend(to_test.iter().cloned());
            let new: HashSet<_> = to_test.iter().collect();
            for word in self.words.values_mut() {
                word.has_had_test |= new.contains(&word.addr);
            }
        }
        to_test
    }
}

#[cfg(test)]
mod tests {
    use std::ops::{Deref, DerefMut};

    use super::*;

    fn addr(port: usize) -> Multiaddr {
        format!("/ip4/82.64.1.1/tcp/{port}").parse().unwrap()
    }

    /// Each time that something is said, a second has gone by.
    struct Bench {
        seen: Seen,
        now: Instant,
    }

    impl Bench {
        fn says(&mut self, peer: PeerId, addr: &Multiaddr) -> bool {
            self.now += Duration::from_secs(1);
            self.seen.says(peer, addr, self.now)
        }
    }

    impl Deref for Bench {
        type Target = Seen;

        fn deref(&self) -> &Seen {
            &self.seen
        }
    }

    impl DerefMut for Bench {
        fn deref_mut(&mut self) -> &mut Seen {
            &mut self.seen
        }
    }

    fn seen() -> Bench {
        Bench {
            seen: Seen::new(TestSwitches::default()),
            now: Instant::now(),
        }
    }

    /// Somebody new says this.
    fn somebody_says(seen: &mut Bench, port: usize) -> PeerId {
        let peer = PeerId::random();
        assert!(seen.says(peer, &addr(port)));
        peer
    }

    #[test]
    fn one_machine_that_reports_100_addresses_changes_one_entry() {
        let mut seen = seen();
        for port in [1, 1, 2, 3] {
            somebody_says(&mut seen, port);
        }
        assert_eq!(seen.offered(), [1, 3, 2].map(addr));
        let liar = PeerId::random();
        for port in 100..200 {
            assert!(seen.says(liar, &addr(port)));
            assert_eq!(seen.offered(), [1, port, 3, 2].map(addr));
        }
        // Nor does it count as many by saying the same thing again, or in another way.
        for _ in 0..10 {
            seen.says(liar, &addr(2));
            seen.says(liar, &addr(2).with_p2p(PeerId::random()).unwrap());
        }
        assert_eq!(seen.offered(), [2, 1, 3].map(addr));
        for port in [1, 1] {
            somebody_says(&mut seen, port);
        }
        assert_eq!(seen.offered(), [1, 2, 3].map(addr));
    }

    #[test]
    fn bootstrap_peers_and_relays_in_use_come_first_then_the_most_reported() {
        let mut seen = seen();
        let [bootstrap, relay] = [1, 2].map(|port| somebody_says(&mut seen, port));
        // Many who agree on something else.
        for port in [3, 3, 3, 4, 4, 5, 6].into_iter().chain([7; 50]) {
            somebody_says(&mut seen, port);
        }
        assert_eq!(seen.offered(), [7, 3, 4, 6, 5, 2, 1].map(addr));
        assert!(seen.set_first([bootstrap].into()));
        assert_eq!(seen.offered(), [1, 7, 3, 4, 6, 5, 2].map(addr));
        assert!(seen.set_first([bootstrap, relay].into()));
        assert!(!seen.set_first([bootstrap, relay].into()));
        assert_eq!(seen.offered(), [2, 1, 7, 3, 4, 6, 5].map(addr));
        // The two agree.
        seen.says(relay, &addr(1));
        assert_eq!(seen.offered()[..2], [1, 7].map(addr));

        for port in 100..200 {
            somebody_says(&mut seen, port);
        }
        let offered = seen.offered();
        assert_eq!(offered.len(), 20);
        assert_eq!(offered[..4], [1, 7, 3, 4].map(addr));
        assert_eq!(offered[4..6], [199, 198].map(addr));
    }

    #[test]
    fn reports_from_before_a_change_of_network_are_gone() {
        let mut seen = seen();
        let bootstrap = somebody_says(&mut seen, 1);
        seen.set_first([bootstrap].into());
        for _ in 0..50 {
            somebody_says(&mut seen, 2);
        }
        seen.network_changed();
        // Nothing better is known, and what is of no use to anybody is no better.
        for useless in ["/ip4/192.168.1.2/tcp/1", "/ip4/8.8.8.8/tcp/1/p2p-circuit"] {
            assert!(!seen.says(PeerId::random(), &useless.parse().unwrap()));
        }
        assert!(!seen.says(PeerId::random(), &Multiaddr::empty()));
        assert_eq!(seen.offered(), [1, 2].map(addr));
        assert_eq!(seen.to_test(), []);
        somebody_says(&mut seen, 3);
        assert_eq!(seen.offered(), [addr(3)]);
        seen.says(bootstrap, &addr(4));
        assert_eq!(seen.offered(), [4, 3].map(addr));
    }

    #[test]
    fn addresses_named_by_one_machine_are_not_all_tested() {
        let mut seen = seen();
        for port in 0..4 {
            somebody_says(&mut seen, port);
            assert_eq!(seen.to_test(), [addr(port)]);
        }
        for port in 4..100 {
            somebody_says(&mut seen, port);
            assert_eq!(seen.to_test(), []);
        }
        // Neither again nor on a second word that is no second machine's.
        somebody_says(&mut seen, 0);
        assert_eq!(seen.to_test(), []);
        let again = somebody_says(&mut seen, 200);
        seen.says(again, &addr(200));
        assert_eq!(seen.to_test(), []);
        somebody_says(&mut seen, 50);
        assert_eq!(seen.to_test(), [addr(50)]);
        assert_eq!(seen.to_test(), []);
        // One that goes before others needs no second.
        let relay = somebody_says(&mut seen, 300);
        assert_eq!(seen.to_test(), []);
        seen.set_first([relay].into());
        assert_eq!(seen.to_test(), [addr(300)]);
        // All again after a change of network.
        seen.network_changed();
        assert_eq!(seen.to_test(), []);
        somebody_says(&mut seen, 0);
        assert_eq!(seen.to_test(), [addr(0)]);
    }

    /// Each test costs this machine something, and the attacker nothing.
    #[test]
    fn who_names_a_new_address_every_moment_brings_few_tests() {
        let mut seen = seen();
        let two = [(); 2].map(|()| PeerId::random());
        let mut tested = 0;
        for port in 0..1000 {
            for peer in two {
                seen.says(peer, &addr(port));
                tested += seen.to_test().len();
            }
        }
        assert!(tested <= 2, "{tested}");
        // As many as they like, under names of their own.
        for port in 1000..2000 {
            for _ in 0..2 {
                somebody_says(&mut seen, port);
                tested += seen.to_test().len();
            }
        }
        assert_eq!(tested, MOST_TESTED);
        // What is true is tested all the same.
        let bootstrap = somebody_says(&mut seen, 1);
        seen.set_first([bootstrap].into());
        seen.tested.remove(&addr(1));
        assert_eq!(seen.to_test(), [addr(1)]);
    }

    #[test]
    fn the_words_are_bounded_and_those_that_count_most_stay() {
        let mut seen = seen();
        let first = [1, 2].map(|port| somebody_says(&mut seen, port));
        seen.set_first(first.into());
        for port in 3..1000 {
            somebody_says(&mut seen, port);
            assert!(seen.words.len() <= MOST_WORDS);
        }
        assert_eq!(seen.offered()[..3], [2, 1, 999].map(addr));
        // There is room for one of them even then.
        let relay = PeerId::random();
        seen.set_first([first[0], first[1], relay].into());
        seen.says(relay, &addr(1));
        assert_eq!(seen.offered()[..3], [1, 2, 999].map(addr));
        assert_eq!(seen.words.len(), MOST_WORDS);
    }
    /// Whoever is connected can say something new as often as they like, and all is done on one thread.
    #[test]
    fn the_work_for_a_word_grows_no_faster_than_the_words() {
        for all_tested in [false, true] {
            for words in [16, 64, MOST_WORDS] {
                let mut seen = seen();
                if all_tested {
                    for port in 0..MOST_TESTED {
                        somebody_says(&mut seen, port);
                        somebody_says(&mut seen, port);
                        assert_eq!(seen.to_test().len(), 1);
                    }
                }
                let liar = PeerId::random();
                seen.says(liar, &addr(1));
                for port in 1000..1000 + words {
                    somebody_says(&mut seen, port);
                }
                for port in 5000..5010 {
                    seen.looked_at.set(0);
                    assert!(seen.says(liar, &addr(port)));
                    seen.to_test();
                    seen.offered();
                    let looked_at = seen.looked_at.get();
                    let most = 3 * seen.words.len();
                    assert!(looked_at <= most, "{looked_at} looked at, {most} at most");
                }
            }
        }
    }

    #[test]
    fn of_100_changes_in_one_second_the_last_counts() {
        let mut seen = seen();
        let (honest, liar) = (somebody_says(&mut seen, 1), PeerId::random());
        let begun = seen.now + Duration::from_secs(5);
        let mut taken = 0;
        for port in 100..200 {
            let now = begun + Duration::from_millis(10) * (port as u32 - 100);
            taken += usize::from(seen.tick(now));
            taken += usize::from(seen.seen.says(liar, &addr(port), now));
        }
        assert_eq!(taken, 1);
        assert_eq!(seen.offered(), [100, 1].map(addr));
        // It is heard when the second is over, without another word.
        let due = seen.deadline().expect("a word waits");
        assert_eq!(due, begun + Duration::from_secs(1));
        assert!(!seen.tick(due - Duration::from_millis(1)));
        assert!(seen.tick(due));
        assert_eq!(seen.offered(), [199, 1].map(addr));
        assert_eq!(seen.deadline(), None);
        assert!(!seen.tick(due + Duration::from_secs(60)));

        // Others are not held up, and whoever takes it back at once has said nothing new.
        let now = due + Duration::from_millis(1);
        assert!(seen.seen.says(honest, &addr(2), now));
        assert!(!seen.seen.says(liar, &addr(3), now));
        assert!(!seen.seen.says(liar, &addr(199), now));
        assert_eq!(seen.deadline(), None);
        assert_eq!(seen.offered(), [2, 199].map(addr));
    }

    #[test]
    fn a_word_that_waits_is_gone_after_a_change_of_network() {
        let mut seen = seen();
        let peer = somebody_says(&mut seen, 1);
        let now = seen.now;
        assert!(!seen.seen.says(peer, &addr(2), now));
        seen.network_changed();
        assert_eq!(seen.deadline(), None);
        assert!(!seen.tick(now + Duration::from_secs(9)));
        assert_eq!(seen.offered(), [addr(1)]);
        // The first one there counts at once.
        assert!(seen.seen.says(peer, &addr(3), now));
        assert_eq!(seen.offered(), [addr(3)]);
    }
}
