//! When to announce under each key: once this node has an address that others can use, again when
//! its addresses have changed, and again before servers forget it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use libp2p::Multiaddr;

use super::discovery::{AnnounceKeys, Key};
use crate::schedule::Retry;

/// How long the addresses must have stayed the same before they are announced again. A burst of
/// changes gives one announce.
const SETTLED: Duration = Duration::from_secs(10);
/// How long after an announce that worked the next one follows even if nothing has changed. Servers
/// forget it after 48 h, and tell of its addresses for 24 h only.
const REPEATED_AFTER: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Default)]
pub(super) struct Announces {
    /// Those that others can use, as last told.
    addrs: HashSet<Multiaddr>,
    keys: HashMap<Key, Announce>,
}

struct Announce {
    keys: AnnounceKeys,
    /// Whether one was ever begun.
    begun: bool,
    /// When to begin the next one, provided there is an address then.
    due: Option<Instant>,
    /// When to say the same once more. Unlike `due`, a change of network does not hasten it.
    repeat: Option<Instant>,
    /// When the last one that worked ended.
    last: Option<Instant>,
    /// After one that failed.
    retry: Retry,
}

impl Announce {
    fn next(&self) -> Option<Instant> {
        self.due.into_iter().chain(self.repeat).min()
    }
}

impl Announces {
    /// Announce under `keys` from now on.
    pub(super) fn add(&mut self, keys: AnnounceKeys, now: Instant) {
        self.keys.entry(keys.key).or_insert_with(|| Announce {
            keys,
            begun: false,
            due: Some(now),
            repeat: None,
            last: None,
            retry: Retry::new(),
        });
    }

    /// Announce `key` no more.
    pub(super) fn remove(&mut self, key: Key) {
        self.keys.remove(&key);
    }

    /// To be called after every event, with the addresses that others can use.
    pub(super) fn addresses<'a>(
        &mut self,
        addrs: impl Iterator<Item = &'a Multiaddr>,
        now: Instant,
    ) {
        let addrs: HashSet<_> = addrs.cloned().collect();
        if addrs == self.addrs {
            return;
        }
        self.addrs = addrs;
        // A key that was never announced does not wait for the addresses to settle: until it is
        // announced nobody can find this node.
        for announce in self.keys.values_mut().filter(|announce| announce.begun) {
            announce.due = Some(now + SETTLED);
        }
    }

    /// The network of this machine changed. That is no reason to announce again what others were told:
    /// the addresses are, if they change. But whoever could not be told so far may be now.
    pub(super) fn network_changed(&mut self, now: Instant) {
        for announce in self.keys.values_mut() {
            announce.retry.reset();
            announce.due = announce.due.map(|due| due.min(now + SETTLED));
        }
    }

    /// What to announce under now.
    pub(super) fn due(&self, now: Instant) -> Vec<AnnounceKeys> {
        if self.addrs.is_empty() {
            return Vec::new();
        }
        let due = |announce: &&Announce| announce.next().is_some_and(|next| next <= now);
        let due = self.keys.values().filter(due);
        due.map(|announce| announce.keys).collect()
    }

    /// When [`Self::due`] will name another key if nothing happens before.
    pub(super) fn deadline(&self) -> Option<Instant> {
        if self.addrs.is_empty() {
            return None;
        }
        self.keys.values().filter_map(Announce::next).min()
    }

    pub(super) fn begun(&mut self, key: Key) {
        if let Some(announce) = self.keys.get_mut(&key) {
            announce.begun = true;
            announce.due = None;
            announce.repeat = None;
        }
    }

    /// An announce of `key` has worked or not, `ok` as in
    /// [`Found::Announced`](super::discovery::Found).
    pub(super) fn ended(&mut self, key: Key, ok: bool, now: Instant) {
        let Some(announce) = self.keys.get_mut(&key) else {
            return;
        };
        if ok {
            announce.last = Some(now);
            announce.repeat = Some(now + REPEATED_AFTER);
            announce.retry.reset();
        } else if announce.due.is_none() {
            announce.due = Some(now + announce.retry.next_delay());
        }
    }

    /// As if the time had come at which all that was announced is announced again.
    #[cfg(test)]
    pub(super) fn repeat_now(&mut self, now: Instant) {
        for announce in self.keys.values_mut() {
            announce.repeat = announce.repeat.map(|_| now);
        }
    }

    /// When the last announce that worked ended, whatever its key.
    #[cfg(test)]
    pub(super) fn last(&self) -> Option<Instant> {
        self.keys
            .values()
            .filter_map(|announce| announce.last)
            .max()
    }
}

#[cfg(test)]
mod tests {
    use libp2p::PeerId;

    use super::*;
    use crate::node::discovery::sealed;
    use crate::seal::open;

    const ONE: AnnounceKeys = keys(1);
    const TWO: AnnounceKeys = keys(2);
    const NONE: [AnnounceKeys; 0] = [];
    const HOURS_12: Duration = secs(12 * 60 * 60);

    const fn keys(byte: u8) -> AnnounceKeys {
        AnnounceKeys {
            key: [byte; 34],
            announcement: [byte; 32],
        }
    }

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    /// Tells `announces` that it has the addresses with these ports.
    fn set(announces: &mut Announces, ports: &[u16], now: Instant) {
        let addr = |port| format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();
        let addrs: Vec<Multiaddr> = ports.iter().map(addr).collect();
        announces.addresses(addrs.iter(), now);
    }

    /// `ONE`, announced at `now` on one address.
    fn announced(now: Instant) -> Announces {
        let mut announces = Announces::default();
        announces.add(ONE, now);
        set(&mut announces, &[1], now);
        assert_eq!(announces.due(now), [ONE]);
        announces.begun(ONE.key);
        announces.ended(ONE.key, true, now);
        assert_eq!(announces.due(now), NONE);
        assert_eq!(announces.deadline(), Some(now + HOURS_12));
        announces
    }

    #[test]
    fn the_first_announce_waits_for_an_address_and_no_longer() {
        let start = Instant::now();
        let mut announces = Announces::default();
        announces.add(ONE, start);
        set(&mut announces, &[], start);
        let later = start + secs(1000);
        assert_eq!(announces.due(later), NONE);
        assert_eq!(announces.deadline(), None);
        set(&mut announces, &[1], later);
        assert_eq!(announces.due(later), [ONE]);
    }

    #[test]
    fn a_key_added_later_is_announced_at_once_and_alone() {
        let now = Instant::now();
        let mut announces = announced(now);
        announces.add(TWO, now + secs(5));
        assert_eq!(announces.due(now + secs(5)), [TWO]);
        assert_eq!(announces.deadline(), Some(now + secs(5)));
    }

    #[test]
    fn adding_a_key_again_changes_nothing() {
        let now = Instant::now();
        let mut announces = announced(now);
        announces.add(ONE, now + secs(5));
        assert_eq!(announces.deadline(), Some(now + HOURS_12));
        assert_eq!(announces.last(), Some(now));
    }

    #[test]
    fn a_burst_of_changes_gives_one_announce_10_s_after_the_last() {
        let now = Instant::now();
        let mut announces = announced(now);
        set(&mut announces, &[1, 2], now + secs(20));
        set(&mut announces, &[2], now + secs(24));
        set(&mut announces, &[2, 3], now + secs(29));
        // No change, whatever the order.
        set(&mut announces, &[3, 2], now + secs(35));
        assert_eq!(announces.deadline(), Some(now + secs(39)));
        assert_eq!(announces.due(now + secs(38)), NONE);
        assert_eq!(announces.due(now + secs(39)), [ONE]);
        announces.begun(ONE.key);
        assert_eq!(announces.deadline(), None);
    }

    #[test]
    fn a_key_removed_is_not_announced_and_can_come_back() {
        let now = Instant::now();
        let mut announces = announced(now);
        announces.remove(ONE.key);
        announces.remove(TWO.key); // never added
        set(&mut announces, &[2], now + secs(20));
        announces.ended(ONE.key, false, now + secs(21));
        assert_eq!(announces.deadline(), None);
        announces.add(ONE, now + secs(30));
        assert_eq!(announces.due(now + secs(30)), [ONE]);
    }

    /// Its query may have collected the addresses before they changed.
    #[test]
    fn a_change_during_an_announce_is_announced_too() {
        let now = Instant::now();
        let mut announces = announced(now);
        set(&mut announces, &[2], now + secs(20));
        announces.begun(ONE.key);
        set(&mut announces, &[3], now + secs(31));
        for ok in [true, false] {
            announces.ended(ONE.key, ok, now + secs(32));
            assert_eq!(announces.deadline(), Some(now + secs(41)));
        }
    }

    #[test]
    fn nothing_is_announced_while_every_address_is_gone() {
        let now = Instant::now();
        let mut announces = announced(now);
        set(&mut announces, &[], now + secs(20));
        assert_eq!(announces.due(now + secs(100)), NONE);
        assert_eq!(announces.deadline(), None);
        set(&mut announces, &[1], now + secs(100));
        assert_eq!(announces.deadline(), Some(now + secs(110)));
    }

    #[test]
    fn one_that_failed_is_repeated_on_the_retry_schedule() {
        let start = Instant::now();
        let mut now = start;
        let mut announces = Announces::default();
        announces.add(ONE, now);
        set(&mut announces, &[1], now);
        for wait in [30, 60, 120] {
            assert_eq!(announces.due(now), [ONE]);
            announces.begun(ONE.key);
            announces.ended(ONE.key, false, now);
            now += secs(wait);
            assert_eq!(announces.deadline(), Some(now));
        }
        assert_eq!(announces.last(), None);
        // One that works starts the schedule over.
        announces.begun(ONE.key);
        announces.ended(ONE.key, true, now);
        assert_eq!(announces.last(), Some(now));
        assert_eq!(announces.deadline(), Some(now + HOURS_12));
        now += HOURS_12;
        assert_eq!(announces.due(now), [ONE]);
        announces.begun(ONE.key);
        announces.ended(ONE.key, false, now);
        assert_eq!(announces.deadline(), Some(now + secs(30)));
    }

    #[test]
    fn it_is_announced_again_after_12_h_sealed_anew() {
        let start = Instant::now();
        let mut announces = announced(start);
        // Neither other calls nor a change of network move it.
        set(&mut announces, &[1], start + secs(60));
        announces.network_changed(start + HOURS_12 - secs(5));
        let mut now = start + HOURS_12;
        assert_eq!(announces.due(now - secs(1)), NONE);
        // The app makes each announcement from the keys and the time, and the nonces are new.
        let me = PeerId::random();
        let addr: Multiaddr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
        let mut sent = Vec::new();
        for at in [1000, 1720] {
            let [keys] = announces.due(now)[..] else {
                panic!("it is due");
            };
            announces.begun(keys.key);
            assert_eq!(announces.deadline(), None);
            let sealed = sealed(&keys, &me, &[addr.clone(), addr.clone()], at);
            let opened = |sealed| open(&keys.announcement, &me, sealed);
            assert!(
                sealed
                    .iter()
                    .all(|sealed| opened(sealed) == Some((addr.clone(), at)))
            );
            sent.extend(sealed);
            // Counted from its end.
            now += secs(30);
            announces.ended(keys.key, true, now);
            assert_eq!(announces.deadline(), Some(now + HOURS_12));
            now += HOURS_12;
        }
        let different: HashSet<_> = sent.iter().collect();
        assert_eq!(different.len(), 4);
    }

    /// Nobody could be told then. The wait grows to half an hour.
    #[test]
    fn a_change_of_network_cuts_the_wait_after_failures_short() {
        let start = Instant::now();
        let mut now = start;
        let mut announces = Announces::default();
        announces.add(ONE, now);
        set(&mut announces, &[1], now);
        for wait in [30, 60, 120, 240] {
            announces.begun(ONE.key);
            announces.ended(ONE.key, false, now);
            assert_eq!(announces.deadline(), Some(now + secs(wait)));
            now += secs(wait);
        }
        announces.begun(ONE.key);
        announces.ended(ONE.key, false, now);
        announces.network_changed(now + secs(1));
        assert_eq!(announces.deadline(), Some(now + secs(11)));
        // One that is due sooner stays so, and the waits start over.
        announces.network_changed(now + secs(5));
        assert_eq!(announces.deadline(), Some(now + secs(11)));
        announces.begun(ONE.key);
        announces.ended(ONE.key, false, now + secs(11));
        assert_eq!(announces.deadline(), Some(now + secs(41)));

        // One that worked is not repeated for this alone.
        let mut announces = announced(now);
        announces.network_changed(now + secs(1));
        assert_eq!(announces.deadline(), Some(now + HOURS_12));
    }

    #[test]
    fn the_end_of_an_announce_nobody_asked_for_is_ignored() {
        let now = Instant::now();
        let mut announces = announced(now);
        announces.begun(TWO.key);
        announces.ended(TWO.key, false, now);
        assert_eq!(announces.deadline(), Some(now + HOURS_12));
    }
}
