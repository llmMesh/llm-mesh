//! Which connected machines have shown that they hold the code of a network that this one is in: by
//! a right answer to a challenge, or by a right challenge of their own.
//!
//! That holds for the machine, on all its connections and for every network that the two share. It
//! ends with the last connection, or when none is left of the networks that it was shown for.

use std::collections::{HashMap, HashSet};

use libp2p::PeerId;

use crate::NetworkId;

/// No entry is empty.
#[derive(Default)]
pub(super) struct Proven(HashMap<PeerId, HashSet<NetworkId>>);

impl Proven {
    pub(super) fn has_shown(&mut self, peer: PeerId, network: NetworkId) {
        self.0.entry(peer).or_default().insert(network);
    }

    /// `peer` says that it is not in `network`, or cannot prove it.
    pub(super) fn has_left(&mut self, peer: PeerId, network: NetworkId) {
        if let Some(networks) = self.0.get_mut(&peer) {
            networks.remove(&network);
            if networks.is_empty() {
                self.0.remove(&peer);
            }
        }
    }

    /// Whoever has shown it for `network`.
    pub(super) fn of(&self, network: NetworkId) -> impl Iterator<Item = PeerId> {
        let shown = self.0.iter();
        let shown = shown.filter(move |(_, networks)| networks.contains(&network));
        shown.map(|(peer, _)| *peer)
    }

    pub(super) fn has_shown_for(&self, peer: &PeerId, network: NetworkId) -> bool {
        let networks = self.0.get(peer);
        networks.is_some_and(|networks| networks.contains(&network))
    }

    /// Whoever has shown it for any.
    pub(super) fn peers(&self) -> impl Iterator<Item = PeerId> {
        self.0.keys().copied()
    }

    /// This node is not in `network` any more.
    pub(super) fn network_left(&mut self, network: NetworkId) {
        self.0.retain(|_, networks| {
            networks.remove(&network);
            !networks.is_empty()
        });
    }

    /// The last connection to `peer` has ended.
    pub(super) fn gone(&mut self, peer: PeerId) {
        self.0.remove(&peer);
    }

    pub(super) fn contains(&self, peer: &PeerId) -> bool {
        self.0.contains_key(peer)
    }
}
