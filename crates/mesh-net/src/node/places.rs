//! Where a member can be dialled, as all lookups of one network so far have it, and for a friend from
//! an earlier run what was remembered of it.
//!
//! What a lookup gives is trusted to be from a holder of the code, not to be of today: anybody can
//! copy an old announcement and make it again. So it takes the place of nothing that is later.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use libp2p::Multiaddr;

use super::machines::{best_of, lateness};
use crate::seal::Minutes;

/// An address that no lookup has given for this long is not kept beside what one gives now. It is
/// long enough for a few lookups that miss it, 5 min apart. Were it kept for good, the addresses of a
/// member whose clock has fallen back would never get past those from before.
const KEPT_FOR: Duration = Duration::from_secs(2 * 3600);

#[derive(Default)]
pub(super) struct Places {
    /// Each with the time at which it was announced, the best first.
    addrs: Vec<(Multiaddr, Minutes)>,
    /// When a lookup last gave each of them.
    given: HashMap<Multiaddr, Instant>,
    /// Whether [`Self::dialled`] was ever called.
    was_dialled: bool,
    /// The latest time that the member was dialled with. `None` too if that was without an address.
    latest_dialled: Option<Minutes>,
    /// Where it was dialled when that was the latest.
    dialled_at: Vec<Multiaddr>,
    /// This PC's clock at the last lookup that gave any. By this one all times are judged.
    clock: Minutes,
}

impl Places {
    /// Takes in what a lookup gives, or a memory: one address at least. A remembered one counts as given
    /// at that moment, however long ago it was announced. So it is kept for as long as one that a lookup
    /// gave then, and its time still says that whatever is announced later is news.
    pub(super) fn add(&mut self, addrs: Vec<(Multiaddr, Minutes)>, clock: Minutes, now: Instant) {
        self.clock = clock;
        self.given
            .retain(|_, at| now.saturating_duration_since(*at) < KEPT_FOR);
        self.addrs.retain(|(addr, _)| self.given.contains_key(addr));
        self.given
            .extend(addrs.iter().map(|(addr, _)| (addr.clone(), now)));
        self.addrs.extend(addrs);
        self.addrs = best_of(std::mem::take(&mut self.addrs), clock);
        self.given
            .retain(|addr, _| self.addrs.iter().any(|(kept, _)| kept == addr));
    }

    /// Each with its time, the latest first.
    pub(super) fn known(&self) -> &[(Multiaddr, Minutes)] {
        &self.addrs
    }

    pub(super) fn addrs(&self) -> Vec<Multiaddr> {
        self.addrs.iter().map(|(addr, _)| addr.clone()).collect()
    }

    /// Whether one has a later time than any that the member was dialled with, or the same as the latest
    /// and is not among those: times are in whole minutes, and one that starts anew is back sooner. For one
    /// that was never dialled that cannot be said.
    pub(super) fn has_news(&self) -> bool {
        self.was_dialled && self.has_later()
    }

    pub(super) fn was_dialled(&self) -> bool {
        self.was_dialled
    }

    /// The member is dialled at all of them.
    pub(super) fn dialled(&mut self) {
        self.was_dialled = true;
        if self.has_later() {
            self.latest_dialled = self.addrs.first().map(|(_, at)| *at);
            self.dialled_at = self.addrs();
        }
    }

    /// They may be from before the member was last met, so only what is later is news.
    pub(super) fn take_as_known(&mut self) {
        self.dialled();
    }

    fn has_later(&self) -> bool {
        let lateness = |at| lateness(at, self.clock);
        let latest = self.latest_dialled.map(lateness);
        self.addrs.iter().any(|(addr, at)| {
            let at = Some(lateness(*at));
            at > latest || at == latest && !self.dialled_at.contains(addr)
        })
    }
}
