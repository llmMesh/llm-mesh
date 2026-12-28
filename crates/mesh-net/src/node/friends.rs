//! The friends of one network, as the next run of this node is to have them.
//!
//! Only whoever has proven that it holds the code gets in here: in this run, or in the one that the
//! list is from. It is asked again all the same, and forgotten if it turns out to be no member. Whom an
//! invitation names is dialled like one of these, and gets in here like anybody else.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use libp2p::{Multiaddr, PeerId};

use super::places::Places;
use crate::memory::{self, Friend, MOST_FRIENDS, MOST_SAID, NO_TIME};

/// How often the time of a friend that stays connected is put right, in case this PC loses its power.
const MET_AGAIN_AFTER: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub(super) struct Friends {
    known: BTreeMap<PeerId, Friend>,
    /// Since [`Self::has_news`] was asked.
    has_changed: bool,
}

impl Friends {
    /// Those from an earlier run, without those that are out of date by `clock`.
    pub(super) fn from_memory(mut friends: Vec<Friend>, clock: SystemTime) -> Self {
        memory::tidy(&mut friends, clock);
        let known = friends.into_iter();
        Self {
            known: known.map(|friend| (friend.peer_id, friend)).collect(),
            has_changed: false,
        }
    }

    /// Sorted by peer id.
    pub(super) fn list(&self) -> Vec<Friend> {
        self.known.values().cloned().collect()
    }

    /// Whether anything has changed since the last call.
    pub(super) fn has_news(&mut self) -> bool {
        std::mem::take(&mut self.has_changed)
    }

    /// `peer` has proven itself and is connected at this moment, by `clock`. If there are too many
    /// then, the one met longest ago is forgotten, but none that is connected.
    pub(super) fn met(
        &mut self,
        peer: PeerId,
        clock: SystemTime,
        is_connected: impl Fn(&PeerId) -> bool,
    ) {
        let last_met = whole_seconds(clock);
        if self.known.contains_key(&peer) {
            self.change(peer, |friend| friend.last_met = last_met);
            return;
        }
        if self.known.len() >= MOST_FRIENDS {
            let away = self.known.values();
            let away = away.filter(|friend| !is_connected(&friend.peer_id));
            let Some(first) = away.min_by_key(|friend| memory::met_by(friend, clock)) else {
                return;
            };
            let first = first.peer_id;
            self.known.remove(&first);
        }
        let friend = Friend::new(peer, last_met, Vec::new(), None);
        self.known.insert(peer, friend);
        self.has_changed = true;
    }

    /// The same for one that has stayed connected, once an hour. Also if the clock was put back.
    pub(super) fn still_met(&mut self, peer: PeerId, clock: SystemTime) {
        if let Some(friend) = self.known.get(&peer) {
            let since = clock.duration_since(friend.last_met);
            if since.is_ok_and(|since| since < MET_AGAIN_AFTER) {
                return;
            }
            self.met(peer, clock, |_| true);
        }
    }

    /// Lookups have `peer` at these places by now. Those that are out of date are gone from there.
    pub(super) fn is_at(&mut self, peer: PeerId, places: &Places) {
        self.change(peer, |friend| {
            let said = places.known().iter().filter(|(_, at)| *at != NO_TIME);
            friend.said = said.take(MOST_SAID).cloned().collect();
        });
    }

    /// This node has reached `peer` directly at `addr`.
    pub(super) fn reached(&mut self, peer: PeerId, addr: &Multiaddr) {
        self.change(peer, |friend| friend.reached = Some(addr.clone()));
    }

    /// `addr` was on the home network.
    pub(super) fn reached_at_home(&mut self, peer: PeerId, addr: &Multiaddr) {
        self.change(peer, |friend| {
            friend.reached = friend.reached.take().filter(|reached| reached != addr);
        });
    }

    pub(super) fn forget(&mut self, peer: PeerId) {
        self.has_changed |= self.known.remove(&peer).is_some();
    }

    /// Does nothing for who is no friend.
    fn change(&mut self, peer: PeerId, change: impl FnOnce(&mut Friend)) {
        if let Some(friend) = self.known.get_mut(&peer) {
            let before = friend.clone();
            change(friend);
            self.has_changed |= *friend != before;
        }
    }
}

/// As it is written: what is read back is to be the same.
fn whole_seconds(time: SystemTime) -> SystemTime {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    UNIX_EPOCH + Duration::from_secs(since.as_secs())
}
