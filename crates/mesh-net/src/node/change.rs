//! When this machine's network has changed: from Wi-Fi to cable, or while it slept.
//!
//! Two things tell. An IP address that this node listens on came or went. Or time jumped: the
//! machine slept, and may have woken up elsewhere with the same address, or none of its connections
//! may have lasted.

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::{Duration, Instant, SystemTime};

/// How often the clocks are read.
const TICK: Duration = Duration::from_secs(5);
/// Time that jumps by this much from one tick to the next has passed in sleep.
const JUMP: Duration = Duration::from_secs(30);
/// Changes are dealt with no more often than this. One that comes sooner is dealt with then: of
/// several the last one counts.
const GAP: Duration = Duration::from_secs(10);
/// The addresses that a node hears of so soon after its start were there before.
const START: Duration = Duration::from_secs(2);

pub(super) struct Changes {
    started: Instant,
    /// What this node listens on.
    ips: HashSet<IpAddr>,
    /// When the clocks were last read, by each of them. Which one goes on while the machine sleeps
    /// depends on the system: on Windows both do, on Linux only the second.
    read: (Instant, SystemTime),
    /// There was a change that has not been dealt with.
    changed: bool,
    dealt_with: Option<Instant>,
    stopped: bool,
}

impl Changes {
    pub(super) fn new(now: Instant, wall: SystemTime) -> Self {
        Self {
            started: now,
            ips: HashSet::new(),
            read: (now, wall),
            changed: false,
            dealt_with: None,
            stopped: false,
        }
    }

    /// Whether addresses that come now were there before the start.
    pub(super) fn is_starting(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) < START
    }

    /// To be called whenever a listen address came or went, with the IP addresses that this node
    /// listens on now. Several listeners share each, and tell of it one after the other: that is one
    /// change.
    pub(super) fn listens_on(&mut self, ips: HashSet<IpAddr>, now: Instant) {
        let has_lost_one = !self.ips.is_subset(&ips);
        if ips != self.ips && (has_lost_one || !self.is_starting(now)) {
            self.report();
        }
        self.ips = ips;
    }

    /// The network has changed.
    pub(super) fn report(&mut self) {
        self.changed = true;
    }

    /// The node is stopping: no change is dealt with from now on.
    pub(super) fn stop(&mut self) {
        self.stopped = true;
    }

    /// Whether there was a change that has not been dealt with, though nothing may have told of it yet: the
    /// ends of the connections can be the first that is heard after a sleep.
    pub(super) fn is_new(&self, now: Instant, wall: SystemTime) -> bool {
        self.changed || self.has_slept(now, wall)
    }

    /// Whether time has jumped since the clocks were last read. One that was set back says nothing.
    fn has_slept(&self, now: Instant, wall: SystemTime) -> bool {
        let passed = now.saturating_duration_since(self.read.0);
        let by_wall = wall.duration_since(self.read.1).unwrap_or_default();
        passed.max(by_wall) >= JUMP
    }

    /// Whether to deal with a change now. It counts as dealt with from then on. To be called after
    /// every event, with the time by either clock.
    pub(super) fn is_due(&mut self, now: Instant, wall: SystemTime) -> bool {
        if now.saturating_duration_since(self.read.0) >= TICK {
            if self.has_slept(now, wall) {
                self.report();
            }
            self.read = (now, wall);
        }
        let is_due = self.changed && self.dealt_with.is_none_or(|last| last + GAP <= now);
        if is_due {
            self.changed = false;
            self.dealt_with = Some(now);
        }
        is_due && !self.stopped
    }

    /// When to call [`Self::is_due`] if nothing happens before.
    pub(super) fn deadline(&self) -> Instant {
        let tick = self.read.0 + TICK;
        match self.dealt_with {
            Some(last) if self.changed => tick.min(last + GAP),
            _ => tick,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    /// The two clocks, moved by hand.
    struct Bench {
        changes: Changes,
        now: Instant,
        wall: SystemTime,
    }

    impl Bench {
        /// Long after the start, listening on `ips`.
        fn new(ips: &[&str]) -> Self {
            let (now, wall) = (Instant::now(), SystemTime::now());
            let mut bench = Self {
                changes: Changes::new(now, wall),
                now,
                wall,
            };
            bench.listens_on(ips);
            for _ in 0..20 {
                assert!(!bench.pass(secs(5), secs(5)));
            }
            bench
        }

        fn listens_on(&mut self, ips: &[&str]) {
            let ips = ips.iter().map(|ip| ip.parse().unwrap()).collect();
            self.changes.listens_on(ips, self.now);
        }

        fn is_due(&mut self) -> bool {
            self.changes.is_due(self.now, self.wall)
        }

        /// Lets this much time pass by each clock.
        fn pass(&mut self, now: Duration, wall: Duration) -> bool {
            self.now += now;
            self.wall += wall;
            self.is_due()
        }
    }

    const OLD: &str = "192.168.1.5";
    const NEW: &str = "192.168.1.6";

    /// Whatever is heard first after a sleep comes before the clocks are read again.
    #[test]
    fn a_change_is_known_before_it_is_dealt_with() {
        for (now, wall, is_new) in [
            (secs(4), secs(4), false),
            (secs(40), secs(40), true),
            // On Linux.
            (secs(1), secs(40), true),
        ] {
            let mut bench = Bench::new(&[OLD]);
            bench.now += now;
            bench.wall += wall;
            assert_eq!(bench.changes.is_new(bench.now, bench.wall), is_new);
        }
        let mut bench = Bench::new(&[OLD]);
        bench.listens_on(&[NEW]);
        assert!(bench.changes.is_new(bench.now, bench.wall));
        assert!(bench.is_due());
        assert!(!bench.changes.is_new(bench.now, bench.wall));
    }

    #[test]
    fn a_time_jump_by_either_clock_is_a_change() {
        for (now, wall, expected) in [
            (5, 5, false),
            // The node was busy, or the clock was set.
            (29, 29, false),
            (5, 29, false),
            // Both clocks go on in sleep, or only one.
            (30, 30, true),
            (5, 30, true),
            (30, 5, true),
            (9 * 3600, 9 * 3600, true),
            (5, 9 * 3600, true),
        ] {
            let mut bench = Bench::new(&[OLD]);
            let is_due = bench.pass(secs(now), secs(wall));
            assert_eq!(is_due, expected, "{now} s, {wall} s");
            // Once.
            for _ in 0..20 {
                assert!(!bench.pass(secs(5), secs(5)), "{now} s, {wall} s");
            }
        }
    }

    #[test]
    fn a_clock_that_is_set_back_is_no_change() {
        let mut bench = Bench::new(&[OLD]);
        bench.now += secs(5);
        bench.wall -= secs(9 * 3600);
        assert!(!bench.is_due());
        assert!(!bench.pass(secs(5), secs(5)));
        // The jumps after that are seen as before, and one by the other clock at the same time.
        assert!(bench.pass(secs(5), secs(60)));
        bench.now += secs(60);
        bench.wall -= secs(9 * 3600);
        assert!(bench.is_due());
    }

    #[test]
    fn a_node_that_stops_deals_with_no_change() {
        let mut bench = Bench::new(&[OLD]);
        // One that was put off, and those that come while it stops.
        bench.listens_on(&[NEW]);
        assert!(bench.is_due());
        bench.listens_on(&[OLD]);
        assert!(!bench.is_due());
        bench.changes.stop();
        assert!(!bench.pass(secs(10), secs(10)));
        bench.listens_on(&[NEW]);
        assert!(!bench.pass(secs(60), secs(60)));
        // It is not waited for either, or the node would do nothing else.
        assert!(bench.changes.deadline() > bench.now);
    }

    /// Events come at any time, and each has the clocks looked at.
    #[test]
    fn time_is_measured_from_tick_to_tick() {
        let mut bench = Bench::new(&[OLD]);
        for _ in 0..100 {
            assert!(!bench.pass(secs(1), secs(1)));
        }
        assert_eq!(bench.changes.deadline(), bench.now + secs(5));
        // Too soon after the last tick to look.
        assert!(!bench.pass(secs(4), secs(3600)));
        assert_eq!(bench.changes.deadline(), bench.now + secs(1));
        assert!(bench.pass(secs(1), secs(1)));
    }

    #[test]
    fn an_address_that_came_or_went_is_a_change() {
        let mut bench = Bench::new(&[OLD]);
        // Another listener says the same.
        bench.listens_on(&[OLD]);
        assert!(!bench.is_due());
        for ips in [&[OLD, NEW][..], &[NEW], &[], &[OLD]] {
            bench.listens_on(ips);
            assert!(bench.is_due(), "{ips:?}");
            bench.listens_on(ips);
            for _ in 0..3 {
                assert!(!bench.pass(secs(5), secs(5)), "{ips:?}");
            }
        }
    }

    #[test]
    fn the_first_addresses_are_no_change() {
        let (now, wall) = (Instant::now(), SystemTime::now());
        let changes = Changes::new(now, wall);
        let mut bench = Bench { changes, now, wall };
        for ips in [&[OLD][..], &[OLD, NEW]] {
            bench.listens_on(ips);
            assert!(!bench.pass(Duration::from_millis(900), secs(1)));
        }
        // One that goes was there.
        bench.listens_on(&[NEW]);
        assert!(bench.is_due());

        let changes = Changes::new(now, wall);
        let mut bench = Bench { changes, now, wall };
        bench.listens_on(&[OLD]);
        assert!(!bench.pass(secs(2), secs(2)));
        bench.listens_on(&[OLD, NEW]);
        assert!(bench.is_due());
    }

    /// From one network to the other there is a moment without any, and the last change is the one
    /// after which there is something to be done.
    #[test]
    fn changes_that_follow_each_other_are_dealt_with_once_more_after_10_s() {
        let mut bench = Bench::new(&[OLD]);
        bench.listens_on(&[]);
        assert!(bench.is_due());
        let first = bench.now;
        assert!(!bench.pass(secs(3), secs(3)));
        bench.listens_on(&[NEW]);
        assert!(!bench.is_due());
        assert!(!bench.pass(secs(4), secs(4)));
        bench.listens_on(&[NEW, "10.0.0.1"]);
        assert!(!bench.is_due());
        assert!(!bench.pass(Duration::from_millis(2999), secs(3)));
        assert_eq!(bench.changes.deadline(), first + secs(10));
        assert!(bench.pass(Duration::from_millis(1), secs(0)));
        for _ in 0..20 {
            assert!(!bench.pass(secs(5), secs(5)));
        }
    }
}
