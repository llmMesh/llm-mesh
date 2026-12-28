//! When to dial the bootstrap peers, and what that says about being online.
//!
//! The connections that count here are those that show that the internet is there: see
//! `Node::outside`.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use libp2p::swarm::ConnectionId;

use crate::Phase;
use crate::schedule::Retry;

/// With every connection that counts gone, the bootstrap peers are dialled again at once, but not
/// more often than this.
const SHORTEST_GAP: Duration = Duration::from_secs(30);
/// The longest wait after a round that failed. The internet can come back behind the router without
/// anything telling this node, and a few dials cost nothing.
const LONGEST_WAIT: Duration = Duration::from_secs(120);

pub(super) struct Bootstrap {
    phase: Phase,
    /// The dials of the current round that have not ended.
    dialing: HashSet<ConnectionId>,
    in_round: bool,
    /// The network of this machine changed during the current round, whose dials may be too early
    /// to profit from it.
    changed: bool,
    last_round: Option<Instant>,
    due: Option<Instant>,
    retry: Retry,
}

impl Bootstrap {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Starting,
            dialing: HashSet::new(),
            in_round: false,
            changed: false,
            last_round: None,
            due: Some(now),
            retry: Retry::at_most(LONGEST_WAIT),
        }
    }

    pub(super) fn phase(&self) -> Phase {
        self.phase
    }

    /// When a round is to be started: every bootstrap peer dialled once.
    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    pub(super) fn round_started(&mut self, now: Instant, dials: HashSet<ConnectionId>) {
        self.dialing = dials;
        self.in_round = true;
        self.last_round = Some(now);
        self.due = None;
    }

    pub(super) fn dial_failed(&mut self, dial: ConnectionId) {
        self.dialing.remove(&dial);
    }

    /// There is a connection. The rest of the round no longer matters.
    fn connected(&mut self) {
        self.phase = Phase::Online;
        self.dialing.clear();
        self.in_round = false;
        self.changed = false;
        self.due = None;
        self.retry.reset();
    }

    /// The network of this machine changed. Waiting any longer makes no sense if it was down, which
    /// is not known yet if the last connection was lost just before. Does nothing while there is one.
    pub(super) fn network_changed(&mut self, now: Instant) {
        if self.phase == Phase::Starting {
            return;
        }
        if self.in_round {
            self.changed = true;
        } else if self.due.is_some() {
            self.retry.reset();
            self.due = Some(now);
        }
    }

    /// To be called after every event, with the number of open connections that count. One may begin
    /// or cease to count while it is open.
    ///
    /// Returns whether that brought it back online after there was no connection.
    pub(super) fn settle(&mut self, now: Instant, connections: usize) -> bool {
        if connections > 0 {
            let was_cut_off = self.phase == Phase::NoConnection;
            self.connected();
            return was_cut_off;
        }
        if self.due.is_some() || !self.dialing.is_empty() {
            return false;
        }
        self.due = Some(if self.in_round {
            self.in_round = false;
            self.phase = Phase::NoConnection;
            if std::mem::take(&mut self.changed) {
                self.retry.reset();
                now
            } else {
                now + self.retry.next_delay()
            }
        } else {
            // The last connection was lost. Whether that means no internet, a round will tell.
            self.last_round
                .map_or(now, |last| now.max(last + SHORTEST_GAP))
        });
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn dials<const N: usize>() -> ([ConnectionId; N], HashSet<ConnectionId>) {
        let dials = std::array::from_fn(|_| ConnectionId::new_unchecked(next()));
        (dials, dials.into())
    }

    fn next() -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// Starts a round of one dial at `now` that fails.
    fn failed_round(bootstrap: &mut Bootstrap, now: Instant) {
        let ([dial], round) = dials();
        bootstrap.round_started(now, round);
        bootstrap.settle(now, 0);
        assert_eq!(bootstrap.due(), None);
        bootstrap.dial_failed(dial);
        bootstrap.settle(now, 0);
    }

    #[test]
    fn a_failed_round_is_repeated_after_2_min_at_the_latest() {
        let mut now = Instant::now();
        let mut bootstrap = Bootstrap::new(now);
        assert_eq!(bootstrap.phase(), Phase::Starting);
        for wait in [30, 60, 120, 120, 120, 120] {
            assert_eq!(bootstrap.due(), Some(now));
            failed_round(&mut bootstrap, now);
            assert_eq!(bootstrap.phase(), Phase::NoConnection);
            now += secs(wait);
        }
    }

    #[test]
    fn a_round_fails_only_when_every_dial_did() {
        let now = Instant::now();
        let mut bootstrap = Bootstrap::new(now);
        let ([first, second], round) = dials();
        bootstrap.round_started(now, round);
        bootstrap.dial_failed(first);
        bootstrap.settle(now, 0);
        assert_eq!(bootstrap.phase(), Phase::Starting);
        assert_eq!(bootstrap.due(), None);
        bootstrap.dial_failed(second);
        bootstrap.settle(now, 0);
        assert_eq!(bootstrap.phase(), Phase::NoConnection);
    }

    #[test]
    fn a_round_without_a_dial_has_failed() {
        let now = Instant::now();
        let mut bootstrap = Bootstrap::new(now);
        bootstrap.round_started(now, HashSet::new());
        bootstrap.settle(now, 0);
        assert_eq!(bootstrap.phase(), Phase::NoConnection);
        assert_eq!(bootstrap.due(), Some(now + secs(30)));
    }

    #[test]
    fn a_connection_ends_the_waiting_and_starts_the_schedule_over() {
        let now = Instant::now();
        let mut bootstrap = Bootstrap::new(now);
        failed_round(&mut bootstrap, now);
        failed_round(&mut bootstrap, now + secs(30));
        bootstrap.connected();
        bootstrap.settle(now + secs(40), 1);
        assert_eq!((bootstrap.phase(), bootstrap.due()), (Phase::Online, None));
        let later = now + secs(1000);
        failed_round(&mut bootstrap, later);
        assert_eq!(bootstrap.due(), Some(later + secs(30)));
    }

    #[test]
    fn the_last_connection_lost_starts_a_round() {
        let start = Instant::now();
        let mut bootstrap = Bootstrap::new(start);
        bootstrap.round_started(start, dials::<2>().1);
        bootstrap.connected();
        // Long after the last round: at once. The phase waits for the outcome.
        let later = start + secs(100);
        bootstrap.settle(later, 0);
        assert_eq!(bootstrap.due(), Some(later));
        assert_eq!(bootstrap.phase(), Phase::Online);
        failed_round(&mut bootstrap, later);
        assert_eq!(bootstrap.phase(), Phase::NoConnection);
        // Soon after it: not before 30 s have passed.
        bootstrap.round_started(later, dials::<2>().1);
        bootstrap.connected();
        bootstrap.settle(later + secs(5), 0);
        assert_eq!(bootstrap.due(), Some(later + secs(30)));
    }

    /// A connection is made to somebody who then turns out to be a member, or the other way round.
    #[test]
    fn only_the_connections_that_are_open_now_count() {
        let start = Instant::now();
        let mut bootstrap = Bootstrap::new(start);
        failed_round(&mut bootstrap, start);
        bootstrap.settle(start + secs(1), 1);
        assert_eq!((bootstrap.phase(), bootstrap.due()), (Phase::Online, None));
        let later = start + secs(100);
        bootstrap.settle(later, 0);
        assert_eq!(bootstrap.due(), Some(later));
        failed_round(&mut bootstrap, later);
        assert_eq!(bootstrap.phase(), Phase::NoConnection);
        // Also in the middle of a round.
        bootstrap.round_started(later + secs(30), dials::<2>().1);
        bootstrap.settle(later + secs(31), 1);
        assert_eq!((bootstrap.phase(), bootstrap.due()), (Phase::Online, None));
    }

    #[test]
    fn a_network_that_comes_up_is_tried_at_once() {
        let start = Instant::now();
        let mut bootstrap = Bootstrap::new(start);
        bootstrap.round_started(start, dials::<1>().1);
        bootstrap.network_changed(start);
        assert_eq!(bootstrap.due(), None, "a round is under way");
        let mut now = start;
        for _ in 0..5 {
            failed_round(&mut bootstrap, now);
            now = bootstrap.due().unwrap();
        }
        let up = now - secs(100);
        bootstrap.network_changed(up);
        assert_eq!(bootstrap.due(), Some(up));
        failed_round(&mut bootstrap, up);
        assert_eq!(bootstrap.due(), Some(up + secs(30)));
        // Nothing to do while online.
        bootstrap.connected();
        bootstrap.network_changed(up);
        assert_eq!(bootstrap.due(), None);
    }

    #[test]
    fn a_network_that_comes_up_during_a_round_is_tried_when_the_round_ends() {
        let mut now = Instant::now();
        let mut bootstrap = Bootstrap::new(now);
        for _ in 0..5 {
            failed_round(&mut bootstrap, now);
            now = bootstrap.due().unwrap();
        }
        let ([dial], round) = dials();
        bootstrap.round_started(now, round);
        bootstrap.network_changed(now);
        bootstrap.settle(now, 0);
        assert_eq!(bootstrap.due(), None, "the round goes on");
        let ended = now + secs(5);
        bootstrap.dial_failed(dial);
        bootstrap.settle(ended, 0);
        assert_eq!(bootstrap.due(), Some(ended));
        // Once, and with the schedule started over.
        failed_round(&mut bootstrap, ended);
        assert_eq!(bootstrap.due(), Some(ended + secs(30)));
    }

    /// The connections are gone, and that nobody can be reached is not known yet.
    #[test]
    fn a_network_that_returns_while_still_online_is_not_waited_for() {
        let start = Instant::now();
        let mut bootstrap = Bootstrap::new(start);
        bootstrap.round_started(start, dials::<1>().1);
        bootstrap.settle(start, 1);
        let lost = start + secs(5);
        bootstrap.settle(lost, 0);
        assert_eq!(bootstrap.phase(), Phase::Online);
        assert_eq!(bootstrap.due(), Some(start + secs(30)));
        bootstrap.network_changed(lost + secs(2));
        assert_eq!(bootstrap.due(), Some(lost + secs(2)));
        // During the round too.
        let ([dial], round) = dials();
        bootstrap.round_started(lost + secs(2), round);
        bootstrap.network_changed(lost + secs(3));
        bootstrap.dial_failed(dial);
        bootstrap.settle(lost + secs(4), 0);
        assert_eq!(bootstrap.due(), Some(lost + secs(4)));
    }

    /// Coming back online ends the waits of the members' dials, so it must not happen often: not even
    /// with somebody who connects and leaves all the time. Each time needs a round that failed, and
    /// there is one in 30 s at most.
    #[test]
    fn a_connection_that_flaps_does_not_bring_it_back_online_often() {
        let start = Instant::now();
        let mut bootstrap = Bootstrap::new(start);
        let mut back = 0;
        for second in 0..600 {
            let now = start + secs(second);
            for connections in [0, 1, 0] {
                if bootstrap.due().is_some_and(|due| due <= now) {
                    failed_round(&mut bootstrap, now);
                }
                back += usize::from(bootstrap.settle(now, connections));
            }
        }
        assert!((2..=20).contains(&back), "{back} times in 10 min");
    }

    #[test]
    fn it_says_that_it_is_back_once_and_not_at_the_start() {
        let start = Instant::now();
        let mut bootstrap = Bootstrap::new(start);
        assert!(!bootstrap.settle(start, 1));
        assert!(!bootstrap.settle(start, 0));
        // The round has not shown yet that there was no internet.
        assert!(!bootstrap.settle(start, 1));
        failed_round(&mut bootstrap, start + secs(30));
        assert_eq!(bootstrap.phase(), Phase::NoConnection);
        assert!(bootstrap.settle(start + secs(31), 1));
        assert!(!bootstrap.settle(start + secs(31), 1));
    }

    /// Listening brings such news at every start. It must not double the first round.
    #[test]
    fn the_first_addresses_are_no_change() {
        let now = Instant::now();
        let mut bootstrap = Bootstrap::new(now);
        let ([dial], round) = dials();
        bootstrap.round_started(now, round);
        bootstrap.network_changed(now);
        bootstrap.dial_failed(dial);
        bootstrap.settle(now, 0);
        assert_eq!(bootstrap.due(), Some(now + secs(30)));
    }
}
