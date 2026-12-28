//! What one lookup has found: the machines of a network, and where each is.

use std::cmp::Reverse;
use std::collections::HashMap;

use libp2p::{Multiaddr, PeerId};

use super::dht::Announcer;
use crate::addr::is_relayed;
use crate::memory::LONG_AGO;
use crate::seal::Minutes;

/// Addresses kept of a machine.
const ADDRS_AT_MOST: usize = 8;
/// An announced time later than this counts as the oldest: a clock that was once wrong would else keep old
/// addresses on top.
const AHEAD_AT_MOST: Minutes = 24 * 60;

pub(super) type Addrs = Vec<(Multiaddr, Minutes)>;

#[derive(Default)]
pub(super) struct Machines(HashMap<PeerId, Addrs>);

impl Machines {
    /// Takes in what one server says, at the time `clock`. Returns the machines of which more is
    /// known now, each once with all that is kept of it, the best first.
    pub(super) fn add(&mut self, found: Vec<Announcer>, clock: Minutes) -> Vec<(PeerId, Addrs)> {
        // A server may name one many times.
        let mut said = HashMap::<PeerId, Addrs>::new();
        for Announcer { peer, addrs } in found {
            said.entry(peer).or_default().extend(addrs);
        }
        let mut news = Vec::new();
        for (peer, addrs) in said {
            let known = self.0.entry(peer).or_default();
            let all = known.iter().cloned().chain(addrs).collect();
            let best = best_of(all, clock);
            if best != *known {
                known.clone_from(&best);
                news.push((peer, best));
            }
        }
        news
    }

    pub(super) fn count(&self) -> usize {
        self.0.len()
    }
}

/// The greater, the later `at` is for one whose clock says `clock`. For comparing the times of one
/// machine only.
///
/// All that are too far ahead come before all others that were announced. Among themselves they still
/// count by their time: if it is this PC's clock that is wrong, or the machine's for good, there are no
/// others. What nobody announced comes before them all, or a friend that has moved would not be dialled
/// anew while one of the clocks is wrong.
pub(super) fn lateness(at: Minutes, clock: Minutes) -> impl Ord {
    let is_announced = at > LONG_AGO;
    let is_possible = at <= clock.saturating_add(AHEAD_AT_MOST);
    (is_announced, is_possible, at)
}

/// The latest, relayed ones first among equals, and each once.
pub(super) fn best_of(mut addrs: Addrs, clock: Minutes) -> Addrs {
    // The address itself comes last, so that the order in which servers answer changes nothing.
    addrs.sort_by_cached_key(|(addr, at)| {
        let latest_first = Reverse(lateness(*at, clock));
        (latest_first, !is_relayed(addr), addr.clone())
    });
    let mut best = Addrs::new();
    for (addr, at) in addrs {
        if best.len() == ADDRS_AT_MOST {
            break;
        }
        if best.iter().all(|(known, _)| *known != addr) {
            best.push((addr, at));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::examples::peer;
    use crate::memory::NO_TIME;

    const NOW: Minutes = 29_712_345;

    fn direct(port: u16) -> Multiaddr {
        format!("/ip4/1.2.3.4/tcp/{port}").parse().unwrap()
    }

    fn relayed(port: u16) -> Multiaddr {
        let text = format!("{}/p2p/{}/p2p-circuit", direct(port), peer(9));
        text.parse().unwrap()
    }

    fn found(byte: u8, addrs: &[(Multiaddr, Minutes)]) -> Announcer {
        Announcer {
            peer: peer(byte),
            addrs: addrs.to_vec(),
        }
    }

    #[test]
    fn one_machine_named_many_times_is_one() {
        let mut machines = Machines::default();
        let (one, two) = ((direct(1), NOW), (direct(2), NOW));
        let said = vec![
            found(1, &[one.clone()]),
            found(1, &[one.clone(), two.clone()]),
        ];
        let news = machines.add(said, NOW);
        assert_eq!(news, [(peer(1), vec![one.clone(), two.clone()])]);
        // Another server says the same, or less.
        assert_eq!(machines.add(vec![found(1, &[two.clone()])], NOW), []);
        // And another one more, of this machine and of a second.
        let three = (direct(3), NOW);
        let mut news = machines.add(
            vec![found(1, &[three.clone()]), found(2, &[one.clone()])],
            NOW,
        );
        news.sort();
        let expected = [
            (peer(1), vec![one.clone(), two, three]),
            (peer(2), vec![one]),
        ];
        assert_eq!(news, expected);
        assert_eq!(machines.count(), 2);
    }

    #[test]
    fn of_many_the_8_latest_are_kept_relayed_first_among_equals() {
        let mut all: Vec<_> = (1..=6).map(|port| (direct(port), NOW)).collect();
        all.extend((1..=3).map(|port| (relayed(port), NOW)));
        all.extend((10..=13).map(|port| (relayed(port), NOW - 1)));
        all.push((direct(20), NOW + 1));
        let mut expected = vec![(direct(20), NOW + 1)];
        expected.extend((1..=3).map(|port| (relayed(port), NOW)));
        expected.extend((1..=4).map(|port| (direct(port), NOW)));

        let at_once = Machines::default().add(vec![found(1, &all)], NOW);
        assert_eq!(at_once, [(peer(1), expected.clone())]);
        // One at a time, the best last or first.
        for _ in 0..2 {
            all.reverse();
            let mut machines = Machines::default();
            for one in &all {
                machines.add(vec![found(1, &[one.clone()])], NOW);
            }
            assert_eq!(machines.0[&peer(1)], expected);
        }
    }

    #[test]
    fn a_time_more_than_a_day_ahead_is_the_oldest_of_those_announced() {
        let day = 24 * 60;
        let mut machines = Machines::default();
        let of = |port: u16, at| (direct(port), at);
        let said = [
            of(1, NOW + day + 1),
            of(2, LONG_AGO + 1),
            of(5, NO_TIME),
            of(6, LONG_AGO),
            of(3, NOW + day),
            of(4, Minutes::MAX),
            // The same address at a time that can be.
            of(4, 7),
        ];
        let news = machines.add(vec![found(1, &said)], NOW);
        let expected = vec![
            of(3, NOW + day),
            of(4, 7),
            of(2, LONG_AGO + 1),
            of(1, NOW + day + 1),
            // Nobody announced these.
            of(6, LONG_AGO),
            of(5, NO_TIME),
        ];
        assert_eq!(news, [(peer(1), expected)]);
        // If all are, by a clock that is wrong here or there, the last ones still count.
        let year = 365 * day;
        let mut said: Vec<_> = (1..=8).map(|port| of(port, NOW + year)).collect();
        said.push(of(9, NOW + year + 60));
        let news = machines.add(vec![found(3, &said)], NOW);
        assert_eq!(news[0].1[0], of(9, NOW + year + 60));
        // At the end of time.
        let last = machines.add(vec![found(2, &[of(1, Minutes::MAX)])], Minutes::MAX);
        assert_eq!(last.len(), 1);
    }

    #[test]
    fn a_later_time_of_the_same_address_is_news() {
        let mut machines = Machines::default();
        machines.add(vec![found(1, &[(direct(1), NOW - 5)])], NOW);
        assert_eq!(
            machines.add(vec![found(1, &[(direct(1), NOW - 6)])], NOW),
            []
        );
        let news = machines.add(vec![found(1, &[(direct(1), NOW)])], NOW);
        assert_eq!(news, [(peer(1), vec![(direct(1), NOW)])]);
    }
}
