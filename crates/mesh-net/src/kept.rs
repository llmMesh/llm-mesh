//! What is kept of a node from one run to the next. A running node remembers what it has learned itself,
//! and at first that is less than what the last one has left.

use std::collections::HashMap;
use std::time::SystemTime;

use crate::{Friend, Memory, NetworkId};

/// What the next node is to begin with, by what the last ones have remembered.
#[derive(Clone, Default)]
pub struct Kept {
    memory: Memory,
    /// A friend has proven itself to the node that runs.
    has_met: bool,
}

/// What is new in what is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum News {
    Nothing,
    /// Of friends that were known already, or of this machine.
    Something,
    NewFriend,
}

impl From<Memory> for Kept {
    fn from(memory: Memory) -> Self {
        let has_met = false;
        Self { memory, has_met }
    }
}

impl Kept {
    /// Ports and relay are what a node is to be started with, and the friends what it is to join with.
    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// See [`Memory::tidy`]. Returns whether that has changed anything.
    pub fn tidy(&mut self, now: SystemTime) -> bool {
        let before = self.memory.clone();
        self.memory.tidy(now);
        self.memory != before
    }

    /// Forgets every network, with its friends, that is not `wanted`. Returns whether there was one.
    pub fn keep_only(&mut self, wanted: impl Fn(&NetworkId, &[Friend]) -> bool) -> bool {
        let before = self.memory.networks.len();
        let networks = &mut self.memory.networks;
        networks.retain(|id, friends| wanted(id, friends));
        self.memory.networks.len() != before
    }

    /// Takes in what a running node remembers of the networks that this machine `is_in`. That says nothing
    /// of a network that the node has yet to join, and it may still have one that it has yet to leave. Nor
    /// does it say anything of a port or a relay that it has not. Until a friend has come through a relay
    /// of its own, the relay of the last run is the best there is.
    pub fn take_in(&mut self, running: &Memory, is_in: impl Fn(&NetworkId) -> bool) -> News {
        let mut news = News::Nothing;
        for (id, friends) in &running.networks {
            let before = self.memory.networks.get(id);
            if !is_in(id) || before == Some(friends) {
                continue;
            }
            let known = before.into_iter().flatten();
            let known: HashMap<_, _> = known.map(|f| (f.peer_id, f.last_met)).collect();
            let met_before = |f: &Friend| known.get(&f.peer_id).copied();
            news = news.max(match friends.iter().all(|f| met_before(f).is_some()) {
                true => News::Something,
                false => News::NewFriend,
            });
            self.has_met |= friends.iter().any(|f| met_before(f) != Some(f.last_met));
            self.memory.networks.insert(*id, friends.clone());
        }
        let kept = &mut self.memory;
        let before = (kept.ports, kept.relay.clone());
        kept.ports.udp = running.ports.udp.or(kept.ports.udp);
        kept.ports.tcp = running.ports.tcp.or(kept.ports.tcp);
        kept.relay = running.relay.clone().or(kept.relay.take());
        match before == (kept.ports, kept.relay.clone()) {
            true => news,
            false => news.max(News::Something),
        }
    }

    /// Takes in what a node remembers that has ended. `is_clean` if it was asked to and is not started
    /// again. If friends were there then, and none came through a relay of its own, there is none to have
    /// again: one that lets nobody through would else be kept for ever. In every other case that says
    /// nothing about the relay.
    pub fn node_ended(
        &mut self,
        last: &Memory,
        is_clean: bool,
        is_in: impl Fn(&NetworkId) -> bool,
    ) -> News {
        let news = self.take_in(last, is_in);
        let has_met = std::mem::take(&mut self.has_met);
        if !is_clean || !has_met || self.memory.relay == last.relay {
            return news;
        }
        self.memory.relay = last.relay.clone();
        news.max(News::Something)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::examples::peer;
    use crate::{InviteCode, KnownRelay, Ports};

    fn network() -> NetworkId {
        InviteCode::generate().network_id()
    }

    fn relay(byte: u8) -> Option<KnownRelay> {
        let addr = "/ip4/127.0.0.1/tcp/4001".parse().unwrap();
        let peer = peer(byte);
        Some(KnownRelay { peer, addr })
    }

    /// Friends by their number and the second at which each was last met.
    fn memory(
        udp: Option<u16>,
        relay: Option<KnownRelay>,
        networks: &[(NetworkId, &[(u8, u64)])],
    ) -> Memory {
        let friend = |&(byte, met): &(u8, u64)| {
            let last_met = SystemTime::UNIX_EPOCH + Duration::from_secs(met);
            Friend::new(peer(byte), last_met, Vec::new(), None)
        };
        let networks = networks.iter();
        Memory {
            ports: Ports { udp, tcp: Some(1) },
            relay,
            networks: networks
                .map(|(id, friends)| (*id, friends.iter().map(friend).collect()))
                .collect(),
        }
    }

    const ALL: fn(&NetworkId) -> bool = |_| true;

    /// A node begins with no network, with no port and with no relay.
    #[test]
    fn what_a_node_does_not_know_yet_stays() {
        let (x, y) = (network(), network());
        let before = memory(Some(4321), relay(8), &[(x, &[(1, 5)]), (y, &[(2, 5)])]);
        let mut kept = Kept::from(before.clone());
        assert_eq!(kept.take_in(&Memory::default(), ALL), News::Nothing);
        let one = memory(None, None, &[(y, &[(2, 5)])]);
        assert_eq!(kept.take_in(&one, ALL), News::Nothing);
        assert!(*kept.memory() == before);
        // What is new takes its place.
        let new = memory(Some(4322), relay(9), &[(x, &[(1, 5)]), (y, &[(2, 5)])]);
        assert_eq!(kept.take_in(&new, ALL), News::Something);
        assert!(*kept.memory() == new);
    }

    #[test]
    fn a_new_friend_is_told_from_one_that_was_there_again() {
        let x = network();
        let mut kept = Kept::default();
        let mut takes = |friends| kept.take_in(&memory(None, None, &[(x, friends)]), ALL);
        assert_eq!(takes(&[(1, 5)]), News::NewFriend);
        assert_eq!(takes(&[(1, 5)]), News::Nothing);
        assert_eq!(takes(&[(1, 6)]), News::Something);
        assert_eq!(takes(&[(1, 6), (2, 1)]), News::NewFriend);
        assert_eq!(takes(&[(2, 1)]), News::Something);
    }

    #[test]
    fn nothing_is_kept_of_a_network_that_this_machine_is_not_in() {
        let (x, y) = (network(), network());
        let both = memory(None, None, &[(x, &[(1, 5)]), (y, &[(2, 5)])]);
        let mut kept = Kept::from(both.clone());
        let only_x = |id: &NetworkId| *id == x;
        assert!(kept.keep_only(|id, _| only_x(id)));
        assert!(!kept.keep_only(|id, _| only_x(id)));
        assert_eq!(kept.take_in(&both, only_x), News::Nothing);
        assert_eq!(kept.memory().networks.keys().collect::<Vec<_>>(), [&x]);
    }

    /// Only a run in which friends were there can say that no friend comes through a relay.
    #[test]
    fn the_relay_goes_only_at_the_end_of_a_run_in_which_friends_were_there() {
        let x = network();
        let met = |met, relay| memory(None, relay, &[(x, &[(1, met)])]);
        let mut kept = Kept::from(met(5, relay(8)));
        for is_clean in [true, false] {
            let ends = kept.node_ended(&met(5, None), is_clean, ALL);
            assert_eq!(ends, News::Nothing, "nobody was there");
        }
        // It has failed, or another takes its place.
        kept.take_in(&met(6, None), ALL);
        kept.node_ended(&met(6, None), false, ALL);
        assert!(kept.memory().relay == relay(8));
        // It was there for the node before, which says nothing about this one.
        kept.take_in(&met(6, None), ALL);
        assert_eq!(kept.node_ended(&met(6, None), true, ALL), News::Nothing);
        assert!(kept.memory().relay == relay(8));
        // While the node runs one may still come through.
        assert_eq!(kept.take_in(&met(7, None), ALL), News::Something);
        assert!(kept.memory().relay == relay(8));
        assert_eq!(kept.node_ended(&met(7, None), true, ALL), News::Something);
        assert!(kept.memory().relay.is_none());
        // One that comes with the last word counts too.
        kept.take_in(&met(7, relay(9)), ALL);
        assert!(kept.memory().relay == relay(9));
        kept.node_ended(&met(8, None), true, ALL);
        assert!(kept.memory().relay.is_none());
    }
}
