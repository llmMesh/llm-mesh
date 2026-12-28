//! What all request bodies held at once may take in memory, whoever sent them.

use std::sync::Arc;

use axum::body::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Clones share the one limit.
#[derive(Clone)]
pub struct Bodies {
    all: Arc<Semaphore>,
    /// The lower limit of those bodies that have only a part.
    part: Option<Arc<Semaphore>>,
}

/// A body, or as much of it as has been read. Its share of the limit grows with it, and is given
/// back when it is dropped.
pub struct Held {
    bytes: Vec<u8>,
    bodies: Bodies,
    share: Share,
}

/// One permit for each byte, of each limit there is.
struct Share {
    all: OwnedSemaphorePermit,
    part: Option<OwnedSemaphorePermit>,
}

impl Bodies {
    /// `limit` is in bytes.
    pub fn new(limit: usize) -> Self {
        Self { all: Arc::new(Semaphore::new(limit)), part: None }
    }

    /// The same limit, of which the bodies started here take at most `limit` bytes together.
    pub fn part(&self, limit: usize) -> Self {
        Self { all: self.all.clone(), part: Some(Arc::new(Semaphore::new(limit))) }
    }

    /// Whether so many bytes more could be held now. They are not set aside.
    pub fn have_room_for(&self, bytes: u64) -> bool {
        let mut limits = [Some(&self.all), self.part.as_ref()].into_iter().flatten();
        limits.all(|limit| limit.available_permits() as u64 >= bytes)
    }

    /// An empty body.
    pub fn start(&self) -> Held {
        let share = self.share(0).expect("nothing is asked for");
        Held { bytes: Vec::new(), bodies: self.clone(), share }
    }

    /// What an engine gets in place of a body that was started here: that one is dropped, and this
    /// one counts from now on. For the moment of its making there were two. It is refused no more,
    /// so if it is longer, and everything else is taken, the few bytes more do not count.
    pub fn instead(&self, before: Bytes, mut bytes: Vec<u8>) -> Bytes {
        bytes.shrink_to_fit();
        drop(before);
        let share = Share {
            all: up_to(&self.all, bytes.len()),
            part: self.part.as_ref().map(|part| up_to(part, bytes.len())),
        };
        Held { bytes, bodies: self.clone(), share }.finish()
    }

    /// What does not fit into one of the limits takes nothing of the other.
    fn share(&self, bytes: usize) -> Option<Share> {
        let permits = |limit: &Arc<Semaphore>| {
            limit.clone().try_acquire_many_owned(bytes.try_into().ok()?).ok()
        };
        let part = match &self.part {
            Some(part) => Some(permits(part)?),
            None => None,
        };
        Some(Share { all: permits(&self.all)?, part })
    }
}

/// So many permits, or all that are left.
fn up_to(limit: &Arc<Semaphore>, bytes: usize) -> OwnedSemaphorePermit {
    loop {
        let count = bytes.min(limit.available_permits()).try_into().unwrap_or(u32::MAX);
        // It fails only if somebody else took some just now.
        if let Ok(permits) = limit.clone().try_acquire_many_owned(count) {
            return permits;
        }
    }
}

/// There is no room for a piece of a body.
#[derive(Debug, PartialEq)]
pub struct NoRoom;

impl Held {
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Adds a piece, unless there is no room for it.
    pub fn push(&mut self, piece: &[u8]) -> Result<(), NoRoom> {
        let more = self.bodies.share(piece.len()).ok_or(NoRoom)?;
        self.share.all.merge(more.all);
        if let (Some(share), Some(more)) = (&mut self.share.part, more.part) {
            share.merge(more);
        }
        self.bytes.extend_from_slice(piece);
        Ok(())
    }

    /// The whole body. The share is given back with the last clone of it.
    pub fn finish(mut self) -> Bytes {
        // It can wait for long, and only its bytes were counted, not what the vector has to spare.
        self.bytes.shrink_to_fit();
        Bytes::from_owner(self)
    }
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body of so many bytes, if there is room for it.
    fn body(bodies: &Bodies, bytes: usize) -> Result<Bytes, NoRoom> {
        let mut held = bodies.start();
        held.push(&vec![b'x'; bytes]).map(|()| held.finish())
    }

    #[test]
    fn a_share_grows_with_the_body_and_is_given_back_with_it() {
        let bodies = Bodies::new(10);
        let mut held = bodies.start();
        assert!(bodies.have_room_for(10));
        for left in [7, 4, 1] {
            held.push(b"abc").unwrap();
            assert!(bodies.have_room_for(left) && !bodies.have_room_for(left + 1));
        }
        assert_eq!(held.push(b"no"), Err(NoRoom));
        assert_eq!((held.len(), held.as_ref()), (9, b"abcabcabc".as_slice()), "it is as it was");
        assert!(bodies.have_room_for(1), "what did not fit takes nothing");
        held.push(b"d").unwrap();
        assert!(!bodies.have_room_for(1));
        drop(held);
        assert!(bodies.have_room_for(10));
    }

    #[test]
    fn a_whole_body_keeps_its_share_until_the_last_of_it_is_gone() {
        let bodies = Bodies::new(10);
        let whole = body(&bodies, 6).unwrap();
        let clone = whole.clone();
        drop(whole);
        assert!(!bodies.have_room_for(5));
        let part = clone.slice(4..);
        drop(clone);
        assert!(!bodies.have_room_for(5), "a part keeps all of it in memory");
        drop(part);
        assert!(bodies.have_room_for(10));
    }

    #[test]
    fn a_part_is_a_limit_within_the_limit() {
        let bodies = Bodies::new(10);
        let part = bodies.part(6);
        let held = body(&part, 4).unwrap();
        assert!(part.have_room_for(2) && !part.have_room_for(3));
        assert!(bodies.have_room_for(6) && !bodies.have_room_for(7), "it counts in both");
        assert_eq!(body(&part, 3), Err(NoRoom));
        assert!(bodies.have_room_for(6), "what did not fit takes nothing");

        // The others can take what is left of the whole, and then the part has less.
        let others = body(&bodies, 5).unwrap();
        assert!(part.have_room_for(1) && !part.have_room_for(2));
        assert_eq!(body(&part, 2), Err(NoRoom));
        drop((held, others));
        assert!(part.have_room_for(6) && !part.have_room_for(7) && bodies.have_room_for(10));
    }

    #[test]
    fn what_comes_instead_of_a_body_counts_in_its_place() {
        let bodies = Bodies::new(10);
        let part = bodies.part(6);
        let before = body(&part, 4).unwrap();
        // What the vector has to spare is not held.
        let mut longer = Vec::with_capacity(100);
        longer.extend_from_slice(b"abcde");
        let longer = part.instead(before, longer);
        assert_eq!(longer, b"abcde".as_slice());
        assert!(part.have_room_for(1) && !part.have_room_for(2));
        assert!(bodies.have_room_for(5) && !bodies.have_room_for(6), "it counts in both");
        let shorter = part.instead(longer, b"ab".to_vec());
        assert!(part.have_room_for(4) && !part.have_room_for(5));
        assert!(bodies.have_room_for(8) && !bodies.have_room_for(9));

        // One that is too long by a little takes what there is, and gives back no more than that.
        let others = body(&bodies, 8).unwrap();
        let longer = part.instead(shorter, b"abc".to_vec());
        assert_eq!(longer, b"abc".as_slice());
        assert!(!bodies.have_room_for(1));
        drop((longer, others));
        assert!(part.have_room_for(6) && !part.have_room_for(7));
        assert!(bodies.have_room_for(10) && !bodies.have_room_for(11));
    }

    #[test]
    fn four_of_the_longest_fit_and_not_a_byte_more() {
        let bodies = Bodies::new(4 * 1000);
        let mut held: Vec<_> = (0..4).map(|_| body(&bodies, 1000).unwrap()).collect();
        assert_eq!(body(&bodies, 1), Err(NoRoom));
        assert!(body(&bodies, 0).unwrap().is_empty());
        held.pop();
        held.push(body(&bodies, 1000).unwrap());
        assert_eq!(body(&bodies, 1), Err(NoRoom));
    }
}
