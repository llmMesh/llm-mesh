//! What the times of announced addresses do: which are dialled, and which end a wait.

use super::*;
use crate::memory::Friend;

const DAY: Minutes = 24 * 60;
const YEAR: Minutes = 365 * DAY;
/// After six dials that failed.
const LONG_WAIT: u64 = 960;

fn relayed(n: usize) -> Multiaddr {
    let text = format!("{}/p2p/{RELAY}/p2p-circuit", public(n));
    text.parse().unwrap()
}

impl Bench {
    /// `peer` is to be dialled at `addrs`, and nothing else is to be done. That fails at once.
    #[track_caller]
    fn dial_fails(&mut self, peer: PeerId, addrs: &[Multiaddr]) {
        let dial = self.dials(peer, addrs);
        self.networks.dial_failed(dial, self.now);
    }

    /// The same, but it is under way yet.
    #[track_caller]
    fn dials(&mut self, peer: PeerId, addrs: &[Multiaddr]) -> ConnectionId {
        assert_eq!(self.todo(), [Dial(peer, addrs.to_vec())]);
        let dial = self.dial();
        self.networks.dialled(peer, Some(dial), self.now);
        dial
    }

    /// Lets this much time pass in one go.
    fn skip(&mut self, seconds: u64) {
        self.now += secs(seconds);
        self.networks.tick(self.now, |_| false);
    }

    /// A member that was found at `addrs` and that six dials did not reach. The next one is due in
    /// [`LONG_WAIT`].
    #[track_caller]
    fn away(&mut self, code: &InviteCode, addrs: &[(Multiaddr, Minutes)]) -> PeerId {
        let peer = PeerId::random();
        self.found_at(code, peer, addrs);
        let addrs: Vec<_> = addrs.iter().map(|(addr, _)| addr.clone()).collect();
        self.dial_fails(peer, &addrs);
        for wait in [30, 60, 120, 240, 480] {
            self.skip(wait);
            self.dial_fails(peer, &addrs);
        }
        self.end_lookup(code);
        peer
    }

    fn end_lookup(&mut self, code: &InviteCode) {
        self.networks.lookup_done(key(code), 1, 0, self.now);
    }
}

#[test]
fn a_later_time_ends_the_wait_and_an_old_one_does_not() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = bench.away(&code, &[(public(0), AT)]);
    assert_eq!(bench.pass(60), []);
    // The one it was dialled with, and older ones, be their addresses new or not.
    for (addr, at) in [(0, AT), (0, AT - 1), (1, AT - 1), (2, 0)] {
        bench.found_at(&code, peer, &[(public(addr), at)]);
        assert_eq!(bench.todo(), []);
    }
    bench.found_at(&code, peer, &[(public(3), AT + 1)]);
    let all = [3, 0, 1, 2].map(public);
    bench.dial_fails(peer, &all);
    // The waits begin anew.
    for wait in [30, 60] {
        assert_eq!(bench.pass(wait - 1), []);
        bench.pass(1);
        bench.networks.tick(bench.now, |_| false);
        let dial = bench.dial();
        bench.networks.dialled(peer, Some(dial), bench.now);
        bench.networks.dial_failed(dial, bench.now);
    }
    // The address itself may be the old one.
    bench.found_at(&code, peer, &[(public(0), AT + 2)]);
    bench.dial_fails(peer, &[0, 3, 1, 2].map(public));
}

/// Times are in whole minutes, and a friend that starts anew is back sooner than that.
#[test]
fn another_address_of_the_same_minute_ends_the_wait_once() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = bench.away(&code, &[(public(0), AT), (public(1), AT - 1)]);
    assert_eq!(bench.pass(60), []);
    bench.found_at(&code, peer, &[(public(2), AT)]);
    let all = [0, 2, 1].map(public);
    bench.dial_fails(peer, &all);
    for (addr, at) in [(0, AT), (2, AT), (3, AT - 1)] {
        bench.found_at(&code, peer, &[(public(addr), at)]);
        assert_eq!(bench.todo(), []);
    }
}

#[test]
fn it_ends_the_wait_at_once_at_one_end_and_5_s_later_at_the_other() {
    let mut bench = Bench::other();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found(&code, peer, &[public(0)]);
    bench.todo();
    bench.networks.dialled(peer, None, bench.now);
    bench.networks.fail_dials(peer, 5, bench.now);
    bench.found_at(&code, peer, &[(public(0), AT + 1)]);
    assert_eq!(bench.pass(3), []);
    // Another server says so too. That puts nothing off.
    bench.found_at(&code, peer, &[(public(0), AT + 1)]);
    assert_eq!(bench.pass(1), []);
    assert_eq!(bench.pass(1), [Dial(peer, vec![public(0)])]);
}

#[test]
fn the_same_one_from_many_servers_ends_it_once() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = bench.away(&code, &[(public(0), AT)]);
    let news = [(public(1), AT + 1), (public(0), AT)];
    let addrs = [public(1), public(0)];
    let say = |bench: &mut Bench| (0..20).for_each(|_| bench.found_at(&code, peer, &news));
    say(&mut bench);
    let dial = bench.dials(peer, &addrs);
    // While it is dialled, and after that has failed.
    say(&mut bench);
    assert_eq!(bench.pass(5), []);
    bench.networks.dial_failed(dial, bench.now);
    for _ in 0..5 {
        say(&mut bench);
        bench.end_lookup(&code);
        assert_eq!(bench.pass(5), []);
    }
    // By the schedule, and no sooner for all that is said again.
    assert_eq!(bench.pass(4), []);
    bench.skip(1);
    bench.dial_fails(peer, &addrs);
    say(&mut bench);
    assert_eq!(bench.pass(59), []);
}

/// Whoever has copied many old ones can end no wait with them, in whatever order they come.
#[test]
fn old_ones_said_again_cost_no_dial_and_no_address() {
    let mut bench = Bench::new();
    let code = bench.join();
    let good: Vec<_> = (0..8).map(|n| (relayed(n), AT)).collect();
    let peer = bench.away(&code, &good);
    for n in 0..100 {
        let old = (relayed(100 + n), AT - 200 + n as Minutes);
        bench.found_at(&code, peer, &[old]);
        bench.end_lookup(&code);
        assert_eq!(bench.pass(1), []);
    }
    bench.skip(LONG_WAIT - 100);
    let good: Vec<_> = good.into_iter().map(|(addr, _)| addr).collect();
    bench.dial_fails(peer, &good);
}

/// The dial goes to where the member was. What it has announced since is not lost by that.
#[test]
fn one_that_comes_during_a_dial_is_dialled_when_that_has_failed() {
    for (mut bench, later) in [(Bench::new(), 1), (Bench::other(), 5)] {
        let code = bench.join();
        let peer = PeerId::random();
        bench.found_at(&code, peer, &[(public(0), AT)]);
        let dial = bench.dials(peer, &[public(0)]);
        bench.found_at(&code, peer, &[(public(1), AT + 1)]);
        assert_eq!(bench.pass(9), []);
        bench.networks.dial_failed(dial, bench.now);
        assert_eq!(bench.pass(later - 1), []);
        bench.skip(1);
        bench.dial_fails(peer, &[public(1), public(0)]);
        assert_eq!(bench.pass(29), []);
    }
}

#[test]
fn whoever_is_connected_is_not_dialled_and_whoever_is_rejected_neither() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let connection = bench.connect(peer, QUIC);
    bench.found_at(&code, peer, &[(public(0), AT)]);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    bench.todo();
    bench.found_at(&code, peer, &[(public(1), AT + 1)]);
    assert_eq!(bench.pass(5), []);
    // It has moved, and the connection from before is found dead only now. It was not dialled at its
    // new address yet.
    bench.networks.disconnected(connection, bench.now);
    assert_eq!(bench.todo(), []);
    bench.found_at(&code, peer, &[(public(1), AT + 1)]);
    let dial = bench.dials(peer, &[public(1), public(0)]);

    bench.networks.connected(dial, peer, QUIC, bench.now);
    let request = bench.send(&code, peer);
    bench.answer(request, Some(Answer::NotMember));
    bench.networks.disconnected(dial, bench.now);
    bench.found_at(&code, peer, &[(public(2), AT + 2)]);
    assert_eq!(bench.pass(60), []);
}

/// It dialled this node, so this one never did. When the connection ends, as after a hole punch that
/// failed, what a lookup says of it may be from before.
#[test]
fn whoever_came_by_itself_is_not_dialled_at_once_for_what_it_had_announced() {
    for found_while_connected in [false, true] {
        let mut bench = Bench::new();
        let code = bench.join();
        let peer = PeerId::random();
        let connection = bench.connect(peer, Link::Relayed);
        assert_eq!(bench.asked(&code, peer), bench.own_proof(&code, peer));
        let request = bench.send(&code, peer);
        bench.answer(request, bench.proof(&code, peer));
        if found_while_connected {
            bench.found_at(&code, peer, &[(public(0), AT)]);
        }
        bench.networks.disconnected(connection, bench.now);
        bench.todo();
        for _ in 0..3 {
            bench.found_at(&code, peer, &[(public(0), AT)]);
            bench.end_lookup(&code);
            assert_eq!(bench.pass(5), []);
        }
        // But for what it announces after that.
        bench.found_at(&code, peer, &[(public(1), AT + 1)]);
        bench.dial_fails(peer, &[public(1), public(0)]);
    }
}

/// Its waits have become long only because nobody knew where it is.
#[test]
fn whoever_was_dialled_without_an_address_is_dialled_at_the_first_one() {
    for at in [AT, AT - YEAR, AT + YEAR] {
        let mut bench = Bench::new();
        let code = bench.join();
        let peer = PeerId::random();
        let connection = bench.connect(peer, QUIC);
        bench.asked(&code, peer);
        let request = bench.send(&code, peer);
        bench.answer(request, bench.proof(&code, peer));
        bench.networks.disconnected(connection, bench.now);
        bench.todo();
        for wait in [30, 60, 120, 240] {
            bench.skip(wait);
            bench.dial_fails(peer, &[]);
            bench.end_lookup(&code);
        }
        bench.found_at(&code, peer, &[(public(0), at)]);
        bench.dial_fails(peer, &[public(0)]);
        bench.found_at(&code, peer, &[(public(0), at)]);
        assert_eq!(bench.pass(29), []);
    }
}

#[test]
fn a_friend_away_for_a_month_with_new_addresses_is_dialled_at_the_first_lookup() {
    const MONTH: u64 = 30 * 24 * 3600;
    let mut bench = Bench::new();
    let code = bench.join();
    let old: Vec<_> = (0..8).map(|n| (relayed(n), AT)).collect();
    let peer = bench.away(&code, &old);
    let old: Vec<_> = old.into_iter().map(|(addr, _)| addr).collect();
    // This PC was asleep. It dials once for all that it has missed.
    bench.skip(MONTH);
    bench.clock += (MONTH / 60) as Minutes;
    bench.dial_fails(peer, &old);
    assert_eq!(bench.pass(20), []);
    // What is a month old is of no use beside what is new.
    bench.found_at(&code, peer, &[(relayed(20), bench.clock - 3)]);
    assert_eq!(bench.todo(), [Dial(peer, vec![relayed(20)])]);
}

#[test]
fn a_time_more_than_a_day_ahead_is_the_oldest() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = bench.away(&code, &[(public(0), AT)]);
    // A clock that was once wrong. It ends no wait and is dialled last.
    for ahead in [DAY + 1, YEAR, Minutes::MAX - AT] {
        bench.found_at(&code, peer, &[(public(1), AT + ahead)]);
        assert_eq!(bench.todo(), []);
    }
    bench.found_at(&code, peer, &[(public(2), AT + DAY)]);
    bench.dial_fails(peer, &[2, 0, 1].map(public));

    // Not even one that was dialled holds up those with a time that can be.
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = bench.away(&code, &[(public(0), AT + YEAR)]);
    bench.found_at(&code, peer, &[(public(1), AT)]);
    bench.dial_fails(peer, &[1, 0].map(public));
    bench.found_at(&code, peer, &[(public(0), AT + YEAR)]);
    assert_eq!(bench.todo(), []);
}

#[test]
fn a_clock_a_year_off_on_either_side_costs_no_meeting() {
    // By this PC's clock the friend's is so much behind or ahead. It does not matter whose is wrong.
    for its in [AT - YEAR, AT + YEAR] {
        let mut bench = Bench::new();
        let code = bench.join();
        let of = |port: usize, at| (port..port + 8).map(move |n| (relayed(n), at));
        let old: Vec<_> = of(0, its).collect();
        // It is found and dialled as anybody is.
        let peer = bench.away(&code, &old);
        bench.found_at(&code, peer, &old);
        assert_eq!(bench.todo(), []);
        // It was started anew: other addresses, and so many that the old ones have no place.
        let new: Vec<_> = of(20, its + 60).collect();
        bench.found_at(&code, peer, &[old, new.clone()].concat());
        let new: Vec<_> = new.into_iter().map(|(addr, _)| addr).collect();
        bench.dial_fails(peer, &new);
    }
    // Of a friend from an earlier run all that is known may be where it was reached then.
    for its in [AT - YEAR, AT + YEAR] {
        let mut bench = Bench::new();
        let (code, peer) = (InviteCode::generate(), PeerId::random());
        let friend = Friend::new(peer, bench.at, Vec::new(), Some(public(1)));
        let joined = bench.networks.join(code.keys(), vec![friend], bench.now);
        assert!(joined.is_some());
        bench.dial_fails(peer, &[public(1)]);
        // It has moved.
        bench.found_at(&code, peer, &[(public(2), its)]);
        bench.dial_fails(peer, &[public(2), public(1)]);
        // The same again is no news.
        bench.found_at(&code, peer, &[(public(2), its)]);
        assert_eq!(bench.todo(), []);
    }
}

/// Its times are earlier than before then, so nothing says that they are new. The public servers name
/// the addresses from before for a day, and it is found there once they have stopped.
#[test]
fn a_friend_whose_clock_falls_back_a_year_is_dialled_where_it_is_after_a_day() {
    const LOOKUP_EVERY: u64 = 300;
    let mut bench = Bench::new();
    let code = bench.join();
    let old: Vec<_> = (0..8).map(|n| (relayed(n), AT)).collect();
    let peer = bench.away(&code, &old);
    let new = [(relayed(20), AT - YEAR)];
    // When it was first dialled at the new one, in hours.
    let mut met = None;
    for lookup in 0..48 * 3600 / LOOKUP_EVERY {
        let hours = lookup * LOOKUP_EVERY / 3600;
        bench.found_at(&code, peer, &new);
        if hours < 24 {
            bench.found_at(&code, peer, &old);
        }
        bench.end_lookup(&code);
        for todo in bench.todo() {
            let Dial(_, addrs) = todo else {
                panic!("{todo:?}");
            };
            bench.networks.dialled(peer, None, bench.now);
            if met.is_none() && addrs.contains(&relayed(20)) {
                met = Some(hours);
            }
        }
        bench.skip(LOOKUP_EVERY);
        bench.clock += (LOOKUP_EVERY / 60) as Minutes;
    }
    // Two hours after they were last named, and at the next dial.
    assert_eq!(met, Some(26));
}

#[test]
fn of_12_good_addresses_the_8_latest_are_kept_relayed_first_among_equals() {
    let of = |addr: Multiaddr, at| (addr, at);
    let mut given = vec![
        // Three that are latest of all and lead nowhere.
        of("/ip4/192.168.1.2/tcp/1".parse().unwrap(), AT + 5),
        of("/ip4/127.0.0.1/tcp/1".parse().unwrap(), AT + 5),
        of("/dns4/peer.example/tcp/1".parse().unwrap(), AT + 5),
    ];
    let good = [
        of(public(1), AT),
        of(public(2), AT),
        of(relayed(3), AT),
        of(relayed(4), AT),
        of(public(5), AT + 1),
        of(relayed(6), AT - 1),
        of(public(7), AT - 1),
        of(public(8), AT - 1),
        of(relayed(9), AT - 1),
        of(relayed(10), AT - 2),
        of(relayed(11), AT - 3),
        of(relayed(12), AT + DAY + 1),
    ];
    given.extend(good);
    let mut expected = vec![public(5), relayed(3), relayed(4), public(1), public(2)];
    expected.extend([relayed(6), relayed(9), public(7)]);
    // All at once, or one after the other, whatever comes first.
    for (at_once, reversed) in [(true, false), (false, false), (false, true)] {
        let mut bench = Bench::new();
        let code = bench.join();
        let peer = PeerId::random();
        // It is dialled at the end only.
        bench.found_at(&code, peer, &[(public(0), 0)]);
        let dial = bench.dials(peer, &[public(0)]);
        if reversed {
            given.reverse();
        }
        if at_once {
            bench.found_at(&code, peer, &given);
        } else {
            for one in &given {
                bench.found_at(&code, peer, std::slice::from_ref(one));
            }
        }
        bench.networks.dial_failed(dial, bench.now);
        bench.skip(1);
        assert_eq!(bench.todo(), [Dial(peer, expected.clone())]);
    }
}

/// Two networks, the one first that every list has first, or last if `swapped`.
fn two_networks(bench: &mut Bench, swapped: bool) -> [InviteCode; 2] {
    let mut codes = [bench.join(), bench.join()];
    codes.sort_by_key(InviteCode::network_id);
    if swapped {
        codes.reverse();
    }
    codes
}

/// A friend announces the same in every network, sealed for each and at a time of its own.
#[test]
fn networks_that_say_the_same_share_a_dial() {
    for swapped in [false, true] {
        let mut bench = Bench::new();
        let [x, y] = two_networks(&mut bench, swapped);
        let peer = PeerId::random();
        let both = [(relayed(0), AT), (public(0), AT)];
        let addrs = [relayed(0), public(0)];
        bench.found_at(&x, peer, &both);
        let dial = bench.dials(peer, &addrs);
        bench.pass(1);
        // The same two, in another order.
        let same = [(public(0), AT + 1), (relayed(0), AT)];
        bench.found_at(&y, peer, &same);
        assert_eq!(bench.todo(), []);
        bench.networks.dial_failed(dial, bench.now);
        bench.found_at(&y, peer, &same);
        for wait in [30, 60] {
            assert_eq!(bench.pass(wait - 1), []);
            bench.skip(1);
            let todo = bench.todo();
            assert!(matches!(&todo[..], [Dial(_, dialled)] if dialled.len() == 2));
            bench.networks.dialled(peer, None, bench.now);
        }
    }
}

#[test]
fn news_in_one_network_is_not_lost_to_a_dial_for_another() {
    for swapped in [false, true] {
        let mut bench = Bench::new();
        let [x, y] = two_networks(&mut bench, swapped);
        let peer = PeerId::random();
        for code in [&x, &y] {
            bench.found_at(code, peer, &[(public(0), AT)]);
        }
        bench.dial_fails(peer, &[public(0)]);
        bench.networks.fail_dials(peer, 5, bench.now);
        // The dial that one makes for its news was begun before the other had any.
        bench.found_at(&x, peer, &[(public(0), AT + 1)]);
        let dial = bench.dials(peer, &[public(0)]);
        bench.pass(1);
        bench.found_at(&y, peer, &[(public(0), AT + 2)]);
        assert_eq!(bench.todo(), []);
        bench.networks.dial_failed(dial, bench.now);
        bench.skip(1);
        let dial = bench.dials(peer, &[public(0)]);
        // The same while it shares one.
        bench.found_at(&y, peer, &[(public(0), AT + 3)]);
        assert_eq!(bench.todo(), []);
        bench.networks.dial_failed(dial, bench.now);
        bench.skip(1);
        bench.dial_fails(peer, &[public(0)]);
        assert_eq!(bench.pass(27), []);
    }
}

/// When both have news at the same moment, the dial that is about to begin is for both.
#[test]
fn the_same_news_in_two_networks_is_one_dial() {
    let mut bench = Bench::other();
    let codes = [bench.join(), bench.join()];
    let peer = PeerId::random();
    for code in &codes {
        bench.found_at(code, peer, &[(public(0), AT)]);
    }
    bench.dial_fails(peer, &[public(0)]);
    bench.networks.fail_dials(peer, 5, bench.now);
    for code in &codes {
        bench.found_at(code, peer, &[(public(0), AT + 1)]);
    }
    bench.skip(5);
    bench.dial_fails(peer, &[public(0)]);
    assert_eq!(bench.pass(34), []);
}

/// Each says something else of where it is, and none waits for another.
#[test]
fn each_of_three_networks_makes_its_own_dial() {
    let mut bench = Bench::new();
    let codes = [(); 3].map(|()| bench.join());
    let peer = PeerId::random();
    let dials: Vec<_> = (0..3)
        .map(|n| {
            bench.found_at(&codes[n], peer, &[(public(n), AT), (public(3), AT)]);
            bench.dials(peer, &[public(n), public(3)])
        })
        .collect();
    // While it is under way a network makes no other, news or not. It is made when that has failed,
    // whatever becomes of those of the others.
    bench.found_at(&codes[1], peer, &[(public(4), AT + 1)]);
    bench.networks.dial_failed(dials[0], bench.now);
    assert_eq!(bench.pass(5), []);
    bench.networks.dial_failed(dials[1], bench.now);
    bench.skip(1);
    bench.dials(peer, &[4, 1, 3].map(public));
    // The first one's own waits go on.
    bench.skip(24);
    bench.dials(peer, &[0, 3].map(public));

    // Whoever is reached is reached for all of them.
    bench.networks.connected(dials[2], peer, QUIC, bench.now);
    let challenges = bench.todo();
    for code in &codes {
        assert!(challenges.contains(&Todo::Challenge(peer, code.network_id())));
    }
}

/// The member has come by itself and gone again, while this node's dial still hangs.
#[test]
fn a_network_makes_no_second_dial_beside_its_own() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found_at(&code, peer, &[(public(0), AT)]);
    let dial = bench.dials(peer, &[public(0)]);
    let connection = bench.connect(peer, QUIC);
    bench.networks.disconnected(connection, bench.now);
    bench.todo();
    bench.found_at(&code, peer, &[(public(1), AT + 1)]);
    assert_eq!(bench.pass(5), []);
    bench.networks.dial_failed(dial, bench.now);
    bench.skip(1);
    bench.dials(peer, &[1, 0].map(public));
}

/// It is known there only because it came by itself.
#[test]
fn a_network_that_does_not_know_where_a_member_is_does_not_take_it_from_another() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    let connection = bench.connect(peer, QUIC);
    bench.asked(&y, peer);
    let request = bench.send(&y, peer);
    bench.answer(request, bench.proof(&y, peer));
    bench.networks.disconnected(connection, bench.now);
    bench.todo();
    bench.found_at(&x, peer, &[(public(0), AT)]);
    let dial = bench.dials(peer, &[public(0)]);
    bench.skip(30);
    bench.dial_fails(peer, &[]);
    bench.networks.dial_failed(dial, bench.now);
    bench.skip(30);
    bench.dial_fails(peer, &[public(0)]);
}

/// Whoever holds the code of a network can make an address there that says anything of anyone.
#[test]
fn a_lie_in_one_network_does_no_harm_in_another() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    bench.found_at(&x, peer, &[(public(0), AT + DAY)]);
    bench.dials(peer, &[public(0)]);
    // Nor does anybody learn there that the member is in another network too.
    bench.found_at(&y, peer, &[(public(1), AT)]);
    bench.dial_fails(peer, &[public(1)]);
    bench.networks.fail_dials(peer, 5, bench.now);
    bench.found_at(&y, peer, &[(public(2), AT + 1)]);
    bench.dial_fails(peer, &[public(2), public(1)]);
}

/// At the address that one network has, a dial hangs for 10 s; at that of the other it fails after 1.
#[test]
fn a_dial_for_one_network_never_takes_the_place_of_one_for_another() {
    const HOURS_4: u64 = 4 * 3600;
    const HANGS: [u64; 2] = [10, 1];
    for swapped in [false, true] {
        let mut bench = Bench::new();
        let codes = two_networks(&mut bench, swapped);
        let peer = PeerId::random();
        for (n, code) in codes.iter().enumerate() {
            bench.found_at(code, peer, &[(public(n), AT)]);
        }
        let mut dialled = [vec![], vec![]];
        let mut ends = Vec::new();
        for second in 0..HOURS_4 {
            for todo in bench.todo() {
                let Dial(_, addrs) = todo else {
                    panic!("{todo:?}");
                };
                let n = [0, 1].into_iter().find(|n| addrs == [public(*n)]);
                let n = n.expect("the address of one network");
                let dial = bench.dial();
                bench.networks.dialled(peer, Some(dial), bench.now);
                ends.push((second + HANGS[n], dial));
                dialled[n].push(second);
            }
            for (_, dial) in ends.extract_if(.., |(end, _)| *end == second) {
                bench.networks.dial_failed(dial, bench.now);
            }
            bench.skip(1);
        }
        // Each as if the other were not there.
        for (times, hangs) in dialled.into_iter().zip(HANGS) {
            let waits = [30, 60, 120, 240, 480, 960].into_iter();
            let mut due = 0;
            let mut expected = vec![0];
            for wait in waits.chain(std::iter::repeat(1800)) {
                due += hangs + wait;
                if due >= HOURS_4 {
                    break;
                }
                expected.push(due);
            }
            assert_eq!(times, expected);
        }
    }
}

/// A dial ends with whoever answers first. The others may be right.
#[test]
fn where_somebody_else_answers_is_left_out_and_the_rest_dialled_at_once() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    for code in [&x, &y] {
        bench.found_at(code, peer, &[0, 1, 2].map(|n| (public(n), AT)));
    }
    // One round for both networks, and the next.
    for wait in [30, 60] {
        let dial = bench.dials(peer, &[0, 1, 2].map(public));
        bench.networks.wrong_peer(dial, &public(1), bench.now);
        let dial = bench.dials(peer, &[0, 2].map(public));
        bench.networks.wrong_peer(dial, &public(0), bench.now);
        let dial = bench.dials(peer, &[public(2)]);
        bench.networks.wrong_peer(dial, &public(2), bench.now);
        assert_eq!(bench.pass(wait - 1), []);
        bench.skip(1);
    }
    // News of one that is left out is news.
    let dial = bench.dials(peer, &[0, 1, 2].map(public));
    bench.networks.wrong_peer(dial, &public(1), bench.now);
    let dial = bench.dials(peer, &[0, 2].map(public));
    bench.found_at(&x, peer, &[(public(1), AT + 1)]);
    bench.networks.dial_failed(dial, bench.now);
    bench.skip(1);
    bench.dials(peer, &[1, 0, 2].map(public));
}

#[test]
fn the_rest_is_not_dialled_for_nobody() {
    // Another dial has reached it, or the network was left.
    for is_linked in [true, false] {
        let mut bench = Bench::new();
        let code = bench.join();
        let peer = PeerId::random();
        bench.found_at(&code, peer, &[0, 1].map(|n| (public(n), AT)));
        let dial = bench.dials(peer, &[0, 1].map(public));
        if is_linked {
            bench.connect(peer, QUIC);
        } else {
            bench.leave(&code);
        }
        bench.todo();
        bench.networks.wrong_peer(dial, &public(0), bench.now);
        assert_eq!(bench.todo(), []);
        assert!(bench.networks.dials.is_empty());
    }
}

/// A dial from before a network was left says nothing of one made since.
#[test]
fn a_network_joined_anew_does_not_hear_of_a_dial_from_before() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found_at(&code, peer, &[(public(0), AT)]);
    let before = bench.dials(peer, &[public(0)]);
    bench.leave(&code);
    assert!(
        bench
            .networks
            .join(code.keys(), Vec::new(), bench.now)
            .is_some()
    );
    bench.found_at(&code, peer, &[(public(1), AT)]);
    let dial = bench.dials(peer, &[public(1)]);
    bench.networks.dial_failed(before, bench.now);
    assert_eq!(bench.pass(40), []);
    bench.networks.dial_failed(dial, bench.now);
    bench.skip(30);
    bench.dials(peer, &[public(1)]);
}

/// Else whoever says old ones again could begin anew with them each time that is so.
#[test]
fn one_that_was_dialled_and_forgotten_is_no_news_when_it_is_said_again() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = bench.away(&code, &[(public(1), AT + 1)]);
    // For a day the servers name an older one only.
    bench.skip(24 * 3600);
    bench.dial_fails(peer, &[public(1)]);
    bench.found_at(&code, peer, &[(public(0), AT)]);
    bench.skip(1800);
    bench.dial_fails(peer, &[public(0)]);
    bench.found_at(&code, peer, &[(public(1), AT + 1)]);
    assert_eq!(bench.todo(), []);
}
