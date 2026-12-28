//! When to dial a member again, and when to look a network up again.

use std::time::Duration;

const FIRST_RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_secs(1800);

/// How long after joining a network it is looked up often.
const EARLY: Duration = Duration::from_secs(120);
const EARLY_LOOKUP_EVERY: Duration = Duration::from_secs(20);
const LOOKUP_EVERY: Duration = Duration::from_secs(300);

/// The waits between attempts to reach somebody: 30 s, doubled each time, at most 30 min unless told
/// otherwise.
#[derive(Clone, Debug)]
pub(crate) struct Retry {
    next: Duration,
    longest: Duration,
}

impl Retry {
    pub(crate) fn new() -> Self {
        Self::at_most(LONGEST_RETRY)
    }

    /// With waits that grow no longer than this.
    pub(crate) fn at_most(longest: Duration) -> Self {
        Self {
            next: FIRST_RETRY,
            longest,
        }
    }

    /// How long to wait before the next attempt. Each call moves one step on.
    pub(crate) fn next_delay(&mut self) -> Duration {
        let delay = self.next;
        self.next = (delay * 2).min(self.longest);
        delay
    }

    /// Back to the first wait, once a direct connection was made.
    pub(crate) fn reset(&mut self) {
        *self = Self::at_most(self.longest);
    }
}

/// Whether a network is to be looked up now.
///
/// All three are read on one clock, the time since this network was joined: `since_join` is now,
/// `last` is when the last lookup was *started*, `first_announce_done` is when this node's first
/// announce of the network ended. The caller sets `last` to now when it starts a lookup, so time
/// slept through costs one lookup, not one for each that was missed.
///
/// A lookup is due at join; when the first announce is done, unless one was started at that moment
/// or later; 20 s after one started in the first 2 min; 5 min after one started later than that.
/// Losing the last verified member also calls for one, which is not decided here.
pub(crate) fn lookup_due(
    since_join: Duration,
    last: Option<Duration>,
    first_announce_done: Option<Duration>,
) -> bool {
    let Some(last) = last else {
        return true;
    };
    if first_announce_done.is_some_and(|done| last < done) {
        return true;
    }
    let every = if last < EARLY {
        EARLY_LOOKUP_EVERY
    } else {
        LOOKUP_EVERY
    };
    since_join.saturating_sub(last) >= every
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn retry_sequence() {
        let mut retry = Retry::new();
        for expected in [30, 60, 120, 240, 480, 960, 1800, 1800, 1800] {
            assert_eq!(retry.next_delay(), secs(expected));
        }
        retry.reset();
        assert_eq!(retry.next_delay(), secs(30));
        assert_eq!(retry.next_delay(), secs(60));

        let mut retry = Retry::at_most(secs(120));
        for _ in 0..2 {
            for expected in [30, 60, 120, 120, 120] {
                assert_eq!(retry.next_delay(), secs(expected));
            }
            retry.reset();
        }
    }

    #[test]
    fn lookup_schedule() {
        let due = |since_join, last| lookup_due(since_join, Some(last), None);
        // At join, and for as long as none was started.
        assert!(lookup_due(secs(0), None, None));
        assert!(lookup_due(secs(7), None, None));
        // The first 2 minutes.
        assert!(!due(secs(0), secs(0)));
        assert!(!due(secs(40), secs(30)));
        assert!(!due(secs(50) - Duration::from_millis(1), secs(30)));
        assert!(due(secs(50), secs(30)));
        // After them.
        assert!(!due(secs(200 + 299), secs(200)));
        assert!(due(secs(200 + 300), secs(200)));
    }

    #[test]
    fn lookup_when_the_first_announce_is_done() {
        let due = |since_join, last, done| lookup_due(since_join, Some(last), Some(done));
        assert!(due(secs(35), secs(30), secs(35)));
        assert!(due(secs(36), secs(30), secs(35)));
        // Late in the network's life too.
        assert!(due(secs(601), secs(600), secs(601)));
        // A lookup at that moment or after it is the one asked for.
        assert!(!due(secs(36), secs(35), secs(35)));
        assert!(!due(secs(37), secs(36), secs(35)));
    }

    #[test]
    fn lookup_across_the_two_minute_boundary() {
        let due = |since_join, last| lookup_due(since_join, Some(last), None);
        // Started before 2 min: the next one is 20 s later, though that is after 2 min.
        assert!(!due(secs(138), secs(119)));
        assert!(due(secs(139), secs(119)));
        // That one started after 2 min: 5 min from then on.
        assert!(!due(secs(159), secs(139)));
        assert!(!due(secs(139 + 299), secs(139)));
        assert!(due(secs(139 + 300), secs(139)));
        // 2 min sharp is after.
        assert!(!due(secs(140), secs(120)));
        assert!(due(secs(420), secs(120)));
    }

    #[test]
    fn lookup_after_a_long_sleep_is_due_once() {
        let now = secs(3 * 3600);
        assert!(lookup_due(now, Some(secs(60)), Some(secs(30))));
        assert!(!lookup_due(now, Some(now), Some(secs(30))));
        assert!(!lookup_due(now + secs(20), Some(now), Some(secs(30))));
    }
}
