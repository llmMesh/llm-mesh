//! Which member has a conversation. In memory only.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use mesh_net::PeerId;

use super::conversation::Fingerprint;

/// An entry is forgotten this long after its last use.
const KEPT: Duration = Duration::from_secs(10 * 60);
/// The most entries there are.
const MOST: usize = 1000;

#[derive(Default)]
pub struct Remembered {
    entries: HashMap<Fingerprint, Entry>,
}

struct Entry {
    peer: PeerId,
    used: Instant,
}

impl Remembered {
    /// The member that has the conversation. Asking does not renew the entry. One that has run out
    /// is not given, but stays: an answer that is still coming can renew it.
    pub fn get(&self, conversation: &Fingerprint, now: Instant) -> Option<PeerId> {
        let entry = self.entries.get(conversation)?;
        (now.saturating_duration_since(entry.used) < KEPT).then_some(entry.peer)
    }

    /// Writes the entry, or replaces it.
    pub fn put(&mut self, conversation: Fingerprint, peer: PeerId, now: Instant) {
        if self.entries.len() >= MOST && !self.entries.contains_key(&conversation) {
            let oldest = self.entries.iter().min_by_key(|(_, entry)| entry.used);
            if let Some(oldest) = oldest.map(|(conversation, _)| *conversation) {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(conversation, Entry { peer, used: now });
    }

    /// Renews the entry if it is still `peer`'s. It may have run out while a long answer came: the
    /// member knows the conversation all the same.
    pub fn renew(&mut self, conversation: &Fingerprint, peer: PeerId, now: Instant) {
        if let Some(entry) = self.entries.get_mut(conversation)
            && entry.peer == peer
        {
            entry.used = now;
        }
    }

    /// Removes the entry if it is still `peer`'s.
    pub fn forget(&mut self, conversation: &Fingerprint, peer: PeerId) {
        if self.entries.get(conversation).is_some_and(|entry| entry.peer == peer) {
            self.entries.remove(conversation);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);
    const MINUTE: Duration = Duration::from_secs(60);

    fn conversation(number: usize) -> Fingerprint {
        let body = format!(r#"{{"messages":[{{"role":"user","content":"{number}"}}]}}"#);
        Fingerprint::of("/v1/chat/completions", body.as_bytes(), "m").unwrap()
    }

    fn peer(number: u8) -> PeerId {
        PeerId::from_bytes(&[0, 1, number]).unwrap()
    }

    #[test]
    fn an_entry_lasts_ten_minutes_from_its_last_use() {
        let start = Instant::now();
        let one = conversation(1);
        let mut remembered = Remembered::default();
        remembered.put(one, peer(1), start);
        assert_eq!(remembered.get(&one, start + 10 * MINUTE - SECOND), Some(peer(1)));
        assert_eq!(remembered.get(&one, start + 10 * MINUTE), None);

        remembered.put(one, peer(1), start);
        remembered.renew(&one, peer(1), start + 9 * MINUTE);
        assert_eq!(remembered.get(&one, start + 19 * MINUTE - SECOND), Some(peer(1)));
        assert_eq!(remembered.get(&one, start + 19 * MINUTE), None);
        assert_eq!(remembered.get(&conversation(2), start), None);
    }

    #[test]
    fn an_answer_longer_than_ten_minutes_renews_its_entry() {
        let start = Instant::now();
        let one = conversation(1);
        let mut remembered = Remembered::default();
        remembered.put(one, peer(1), start);
        // Another request of the conversation came in the meantime.
        assert_eq!(remembered.get(&one, start + 12 * MINUTE), None);
        remembered.renew(&one, peer(1), start + 15 * MINUTE);
        assert_eq!(remembered.get(&one, start + 24 * MINUTE), Some(peer(1)));
    }

    #[test]
    fn getting_an_entry_does_not_renew_it() {
        let start = Instant::now();
        let one = conversation(1);
        let mut remembered = Remembered::default();
        remembered.put(one, peer(1), start);
        assert_eq!(remembered.get(&one, start + 9 * MINUTE), Some(peer(1)));
        assert_eq!(remembered.get(&one, start + 10 * MINUTE), None);
    }

    #[test]
    fn the_1001st_entry_takes_the_place_of_the_one_used_longest_ago() {
        let start = Instant::now();
        let at = |number: usize| start + Duration::from_millis(number as u64);
        let mut remembered = Remembered::default();
        for number in 0..1000 {
            remembered.put(conversation(number), peer(1), at(number));
        }
        remembered.renew(&conversation(0), peer(1), at(1000));
        // One that is there already takes nobody's place.
        remembered.put(conversation(2), peer(2), at(1001));
        let known = |remembered: &Remembered| -> Vec<_> {
            let has = |number: &usize| remembered.get(&conversation(*number), at(2000)).is_some();
            (0..=1001).filter(has).collect()
        };
        assert_eq!(known(&remembered), Vec::from_iter(0..1000));

        remembered.put(conversation(1000), peer(1), at(1002));
        remembered.put(conversation(1001), peer(1), at(1003));
        let left: Vec<_> = (0..=1001).filter(|number| ![1, 3].contains(number)).collect();
        assert_eq!(known(&remembered), left);
        assert_eq!(remembered.get(&conversation(2), at(2000)), Some(peer(2)));
    }

    #[test]
    fn only_the_entry_s_own_member_renews_or_removes_it() {
        let start = Instant::now();
        let (one, two) = (conversation(1), conversation(2));
        let mut remembered = Remembered::default();
        remembered.put(one, peer(1), start);
        remembered.put(two, peer(1), start);
        remembered.put(one, peer(2), start + MINUTE);

        remembered.forget(&one, peer(1));
        assert_eq!(remembered.get(&one, start + MINUTE), Some(peer(2)));
        remembered.renew(&one, peer(1), start + 9 * MINUTE);
        assert_eq!(remembered.get(&one, start + 11 * MINUTE), None);

        remembered.put(one, peer(2), start);
        remembered.forget(&one, peer(2));
        assert_eq!(remembered.get(&one, start), None);
        // The member keeps its other conversations, and what is gone is not renewed.
        assert_eq!(remembered.get(&two, start), Some(peer(1)));
        remembered.renew(&one, peer(2), start);
        assert_eq!(remembered.get(&one, start), None);
    }
}
