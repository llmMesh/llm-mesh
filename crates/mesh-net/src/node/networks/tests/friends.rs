//! What is remembered of friends, and what a node does with it at the next start.

use super::*;
use crate::memory::{Friend, MOST_FRIENDS};
use crate::seal::minutes;

const MINUTE: u64 = 60;
const HOUR: u64 = 3600;
const DAY: Minutes = 24 * 60;

/// Through one more relay for each `n`.
fn relayed(n: usize) -> Multiaddr {
    let text = format!("{}/p2p/{RELAY}/p2p-circuit", public(n));
    text.parse().unwrap()
}

fn home() -> Multiaddr {
    "/ip4/192.168.1.2/tcp/1".parse().unwrap()
}

/// One that was met a day ago.
fn friend(said: &[(Multiaddr, Minutes)], reached: Option<Multiaddr>) -> Friend {
    let last_met = time(AT - DAY);
    Friend::new(PeerId::random(), last_met, said.to_vec(), reached)
}

fn time(at: Minutes) -> SystemTime {
    SystemTime::UNIX_EPOCH + secs(u64::from(at) * 60)
}

impl Bench {
    fn join_with(&mut self, friends: &[Friend]) -> InviteCode {
        let code = InviteCode::generate();
        let joined = self.networks.join(code.keys(), friends.to_vec(), self.now);
        assert!(joined.is_some());
        code
    }

    /// What is remembered of the network of `code`.
    fn friends(&self, code: &InviteCode) -> Vec<Friend> {
        let friends = self.networks.friends();
        friends.get(&code.network_id()).cloned().unwrap_or_default()
    }

    fn met_at_all(&self, code: &InviteCode) -> Vec<PeerId> {
        let friends = self.friends(code).into_iter();
        friends.map(|friend| friend.peer_id).collect()
    }

    /// Those of [`Self::friends`], and when each was last met: minutes after [`AT`].
    fn met(&self, code: &InviteCode) -> Vec<(PeerId, u64)> {
        let since = |at: SystemTime| at.duration_since(time(AT)).unwrap().as_secs() / 60;
        let friends = self.friends(code).into_iter();
        friends.map(|f| (f.peer_id, since(f.last_met))).collect()
    }

    /// Time goes by on this PC's clock too.
    fn later(&mut self, seconds: u64) -> Vec<Todo> {
        let mut todo = Vec::new();
        for _ in 0..seconds {
            self.at += secs(1);
            self.networks.set_clock(self.at);
            todo.extend(self.pass(1));
        }
        self.clock = minutes(self.at);
        todo
    }

    /// The dial to `peer` begins, and fails.
    fn is_not_there(&mut self, peer: PeerId) {
        let dial = self.dial();
        self.networks.dialled(peer, Some(dial), self.now);
        self.networks.dial_failed(dial, self.now);
    }

    /// A connection that this node made to `addr`.
    fn reach(&mut self, peer: PeerId, addr: &Multiaddr, link: Link) -> ConnectionId {
        let id = self.connect(peer, link);
        self.networks.reached(id, addr);
        id
    }
}

#[test]
fn a_remembered_friend_is_dialled_when_its_network_is_joined() {
    let mut bench = Bench::new();
    // Of long ago, but it is all that there is.
    let said = [(relayed(1), AT - 30 * DAY), (public(2), AT - 31 * DAY)];
    let known = friend(&said, Some(public(3)));
    let without = friend(&[], None);
    let code = bench.join_with(&[known.clone(), without.clone()]);
    let mut todo = bench.todo();
    todo.sort_by_key(|todo| matches!(todo, Dial(_, addrs) if addrs.is_empty()));
    let expected = [
        Dial(known.peer_id, vec![relayed(1), public(2), public(3)]),
        Dial(without.peer_id, vec![]),
    ];
    assert_eq!(todo, expected);
    for friend in [&known, &without] {
        let state = bench.state(&code, friend.peer_id);
        assert_eq!(state, Some(MemberState::Connecting));
        assert!(bench.networks.members().contains(&friend.peer_id));
    }
    // One that is there already is asked.
    let peer = PeerId::random();
    bench.connect(peer, QUIC);
    let there = Friend::new(peer, time(AT), Vec::new(), None);
    let code = bench.join_with(&[there]);
    let request = bench.send(&code, peer);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Connecting));
    bench.answer(request, bench.proof(&code, peer));
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
}

/// A PC that wakes up before its Wi-Fi. Also in a network that is joined before that.
#[test]
fn a_remembered_friend_that_was_dialled_offline_is_dialled_again_once_online() {
    let mut bench = Bench::new();
    let known = friend(&[(public(1), AT)], None);
    bench.join_with(&[known.clone()]);
    let expected = [Dial(known.peer_id, vec![public(1)])];
    assert_eq!(bench.todo(), expected);
    bench.is_not_there(known.peer_id);
    assert_eq!(bench.pass(5), []);
    bench.networks.set_online(true, bench.now);
    assert_eq!(bench.pass(1), expected);
    bench.is_not_there(known.peer_id);
    assert_eq!(bench.pass(29), []);
    // One that is joined later is dialled as ever.
    let other = friend(&[(public(2), AT)], None);
    bench.join_with(&[other.clone()]);
    assert_eq!(bench.todo(), [Dial(other.peer_id, vec![public(2)])]);
    bench.is_not_there(other.peer_id);
    bench.networks.set_online(true, bench.now);
    assert_eq!(bench.pass(1), expected);
}

/// The file may be of a time when it was allowed, or somebody else's work.
#[test]
fn of_a_remembered_friend_only_what_may_be_dialled_today_is_used_and_kept() {
    let mut bench = Bench::new();
    let named: Multiaddr = format!("{}/p2p/{RELAY}", public(4)).parse().unwrap();
    let said = [
        (home(), AT),
        (named, AT),
        ("/dns4/friend.example/tcp/1".parse().unwrap(), AT),
        (public(1), AT),
    ];
    let one = friend(&said, Some(home()));
    let two = friend(&[], Some(relayed(1)));
    let long_ago = Friend::new(PeerId::random(), time(AT - 91 * DAY), vec![], None);
    let me = Friend::new(bench.networks.me, time(AT), vec![], None);
    let code = bench.join_with(&[one.clone(), two.clone(), long_ago, me]);
    let mut kept = bench.friends(&code);
    kept.sort_by_key(|friend| friend.peer_id != one.peer_id);
    let expected = [
        Friend::new(one.peer_id, one.last_met, vec![(public(1), AT)], None),
        Friend::new(two.peer_id, two.last_met, vec![], None),
    ];
    assert!(kept == expected);
    let todo = bench.todo();
    assert_eq!(todo.len(), 2);
    assert!(todo.contains(&Dial(one.peer_id, vec![public(1)])));
}

#[test]
fn more_than_64_friends_are_never_taken_from_memory() {
    let mut bench = Bench::new();
    let many: Vec<_> = (0..200).map(|_| friend(&[], None)).collect();
    let code = bench.join_with(&many);
    assert_eq!(bench.friends(&code).len(), MOST_FRIENDS);
    assert_eq!(bench.networks.members().len(), MOST_FRIENDS);
}

#[test]
fn a_later_time_than_the_remembered_one_ends_the_wait_and_an_older_one_does_not() {
    let mut bench = Bench::new();
    let known = friend(&[(public(1), AT - DAY)], None);
    let peer = known.peer_id;
    let code = bench.join_with(&[known]);
    assert_eq!(bench.todo(), [Dial(peer, vec![public(1)])]);
    bench.networks.dialled(peer, None, bench.now);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Unreachable));
    // A server repeats what was remembered, or has something older.
    bench.found_at(&code, peer, &[(public(1), AT - DAY)]);
    bench.found_at(&code, peer, &[(public(2), AT - 2 * DAY)]);
    assert_eq!(bench.todo(), []);
    bench.found_at(&code, peer, &[(public(3), AT - DAY + 1)]);
    let addrs = vec![public(3), public(1), public(2)];
    assert_eq!(bench.todo(), [Dial(peer, addrs)]);
}

/// Its 2 h begin when the network is joined, however old it is.
#[test]
fn a_remembered_address_is_kept_beside_newer_ones_for_2_h() {
    let mut bench = Bench::new();
    let known = friend(&[(public(1), AT - 9 * DAY)], Some(public(2)));
    let peer = known.peer_id;
    let code = bench.join_with(&[known]);
    let dialled = |bench: &Bench| bench.networks.joined[&code.network_id()].places[&peer].addrs();
    bench.later(2 * HOUR - 1);
    let now = bench.clock;
    bench.found_at(&code, peer, &[(public(3), now)]);
    assert_eq!(dialled(&bench), [public(3), public(1), public(2)]);
    bench.later(1);
    bench.found_at(&code, peer, &[(public(3), now)]);
    assert_eq!(dialled(&bench), [public(3)]);
    // Where it was reached is remembered all the same, for nothing says that it is not there.
    let friends = bench.friends(&code);
    assert!(friends[0].said == [(public(3), now)]);
    assert!(friends[0].reached == Some(public(2)));
}

#[test]
fn who_proves_itself_is_remembered_in_that_network_and_nobody_else() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let stranger = PeerId::random();
    bench.connect(stranger, QUIC);
    bench.found(&x, stranger, &[public(9)]);
    let friend = PeerId::random();
    bench.reach(friend, &public(1), QUIC);
    let said = [(relayed(2), AT), (public(3), AT - 1)];
    bench.found_at(&x, friend, &said);
    bench.found_at(&y, friend, &said);
    assert!(bench.friends(&x).is_empty());
    bench.todo();
    // By its right challenge.
    bench.asked(&x, friend);
    let expected = Friend::new(friend, time(AT), said.to_vec(), Some(public(1)));
    assert!(bench.friends(&x) == [expected]);
    assert!(bench.friends(&y).is_empty());
    // Or by a right answer.
    let mut bench = Bench::new();
    let code = bench.join();
    let (friend, _) = bench.verified(&code);
    assert_eq!(bench.met(&code), [(friend, 0)]);
}

#[test]
fn the_4_latest_addresses_are_remembered_with_their_times() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (friend, _) = bench.verified(&code);
    let said: Vec<_> = (0..6).map(|n| (public(n), AT - 10 - n as u32)).collect();
    bench.found_at(&code, friend, &said);
    assert!(bench.friends(&code)[0].said == said[..4]);
    let new = [(public(8), AT), (public(5), AT - 11)];
    bench.found_at(&code, friend, &new);
    let expected = [
        (public(8), AT),
        (public(0), AT - 10),
        (public(1), AT - 11),
        (public(5), AT - 11),
    ];
    assert!(bench.friends(&code)[0].said == expected);
}

#[test]
fn where_a_friend_was_reached_gives_way_only_to_another_such_address() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (friend, first) = bench.verified(&code);
    let reached = |bench: &Bench| bench.friends(&code)[0].reached.clone();
    // It connected by itself, and where it comes from is no place to dial it.
    assert!(reached(&bench).is_none());
    // The peer may be named.
    let named = public(1).with(Protocol::P2p(friend));
    bench.reach(friend, &named, TCP);
    assert!(reached(&bench) == Some(public(1)));
    bench.reach(friend, &relayed(2), Link::Relayed);
    let at_home = Link::Direct {
        transport: Transport::Tcp,
        family: Family::V4,
        lan: true,
    };
    bench.reach(friend, &home(), at_home);
    bench.reach(friend, &public(7), at_home);
    bench.found_at(&code, friend, &[(public(3), AT + 1)]);
    bench.networks.disconnected(first, bench.now);
    assert!(reached(&bench) == Some(public(1)));
    bench.reach(friend, &public(4), QUIC);
    assert!(reached(&bench) == Some(public(4)));
}

/// That is known only once the friend has said where it is at home, after its proof.
#[test]
fn an_address_that_turns_out_to_be_on_the_home_network_is_not_remembered() {
    let mut bench = Bench::new();
    let code = bench.join();
    let friend = PeerId::random();
    let id = bench.reach(friend, &public(1), QUIC);
    bench.asked(&code, friend);
    assert!(bench.friends(&code)[0].reached == Some(public(1)));
    let at_home = Link::Direct {
        transport: Transport::Quic,
        family: Family::V4,
        lan: true,
    };
    bench.networks.relink(id, at_home, bench.now);
    assert!(bench.friends(&code)[0].reached.is_none());
    bench.asked(&code, friend);
    assert!(bench.friends(&code)[0].reached.is_none());
}

#[test]
fn who_left_or_is_no_member_is_forgotten() {
    let mut bench = Bench::new();
    let known: Vec<_> = (0..4).map(|n| friend(&[(public(n), AT)], None)).collect();
    let code = bench.join_with(&known);
    let peers: Vec<_> = known.iter().map(|friend| friend.peer_id).collect();
    bench.todo();
    let is_kept = |bench: &Bench, peer| bench.met_at_all(&code).contains(&peer);
    for (peer, answer) in [
        (peers[0], Answer::NotMember),
        (peers[1], Answer::Proof([9; 32])),
    ] {
        bench.connect(peer, QUIC);
        let request = bench.send(&code, peer);
        assert!(is_kept(&bench, peer));
        bench.answer(request, Some(answer));
        assert!(!is_kept(&bench, peer));
        bench.found(&code, peer, &[public(5)]);
        assert!(!is_kept(&bench, peer));
    }
    // One that says nothing may be a friend all the same.
    bench.connect(peers[2], QUIC);
    let request = bench.send(&code, peers[2]);
    bench.answer(request, None);
    assert!(is_kept(&bench, peers[2]));
    bench.left(&code, peers[3]);
    assert_eq!(bench.met_at_all(&code), [peers[2]]);
    assert_eq!(bench.state(&code, peers[3]), None);
    // It had not joined yet when it was asked, and says so now that it has.
    bench.asked(&code, peers[0]);
    assert!(is_kept(&bench, peers[0]));

    bench.leave(&code);
    assert!(bench.networks.friends().is_empty());
}

#[test]
fn a_friend_is_met_for_as_long_as_it_is_connected() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (friend, connection) = bench.verified(&code);
    bench.later(59 * MINUTE);
    assert_eq!(bench.met(&code), [(friend, 0)]);
    // In case this PC loses its power.
    bench.later(MINUTE);
    assert_eq!(bench.met(&code), [(friend, 60)]);
    bench.later(5 * MINUTE);
    bench.networks.disconnected(connection, bench.now);
    assert_eq!(bench.met(&code), [(friend, 65)]);
    bench.later(2 * HOUR);
    bench.networks.ends();
    assert_eq!(bench.met(&code), [(friend, 65)]);
    let (other, _) = bench.verified(&code);
    bench.later(3 * MINUTE);
    bench.networks.ends();
    let mut expected = [(friend, 65), (other, 65 + 120 + 3)];
    expected.sort();
    assert_eq!(bench.met(&code), expected);
}

/// The clock of this PC was a year ahead when it was met.
#[test]
fn a_clock_that_is_put_right_takes_the_time_of_the_last_meeting_with_it() {
    let mut bench = Bench::new();
    let code = bench.join();
    bench.networks.set_clock(time(AT + 365 * DAY));
    let (friend, _) = bench.verified(&code);
    bench.later(1);
    assert_eq!(bench.met(&code), [(friend, 0)]);
}

#[test]
fn of_more_than_64_friends_those_met_last_are_kept() {
    let mut bench = Bench::new();
    // Each a minute after the one before.
    let known: Vec<_> = (0..64)
        .map(|n| Friend::new(PeerId::random(), time(AT - 100 + n), vec![], None))
        .collect();
    let code = bench.join_with(&known);
    bench.todo();
    // It was met longest ago, and is there now.
    bench.connect(known[0].peer_id, QUIC);
    bench.asked(&code, known[0].peer_id);
    bench.networks.set_clock(time(AT - 200));
    let new = PeerId::random();
    bench.connect(new, QUIC);
    bench.asked(&code, new);
    let kept = bench.met_at_all(&code);
    assert_eq!(kept.len(), MOST_FRIENDS);
    assert!(kept.contains(&known[0].peer_id) && kept.contains(&new));
    assert!(!kept.contains(&known[1].peer_id));
}

#[test]
fn a_newcomer_that_goes_takes_the_place_of_no_friend_that_is_there() {
    let mut bench = Bench::new();
    let code = bench.join();
    let friends: Vec<_> = (0..MOST_FRIENDS).map(|_| PeerId::random()).collect();
    for &friend in &friends {
        bench.connect(friend, QUIC);
        bench.asked(&code, friend);
    }
    let new = PeerId::random();
    let link = bench.connect(new, QUIC);
    bench.asked(&code, new);
    bench.networks.disconnected(link, bench.now);
    let kept = bench.met_at_all(&code);
    assert_eq!(kept.len(), MOST_FRIENDS);
    assert!(friends.iter().all(|friend| kept.contains(friend)));
}

#[test]
fn what_is_to_be_done_is_printed_without_an_address() {
    let todo = Dial(PeerId::random(), vec![public(1), public(2)]);
    let printed = format!("{todo:?} {todo:#?}");
    assert!(!printed.contains("82.64"), "an address is printed");
    assert!(printed.contains("Dial"));
}

#[test]
fn what_is_remembered_is_told_once() {
    let mut bench = Bench::new();
    assert!(!bench.networks.has_friends_news());
    let code = bench.join();
    assert!(bench.networks.has_friends_news());
    assert!(!bench.networks.has_friends_news());
    let peer = PeerId::random();
    bench.found(&code, peer, &[public(1)]);
    bench.connect(peer, QUIC);
    assert!(!bench.networks.has_friends_news());
    bench.asked(&code, peer);
    assert!(bench.networks.has_friends_news());
    // The same again.
    bench.asked(&code, peer);
    bench.found(&code, peer, &[public(1)]);
    assert!(!bench.networks.has_friends_news());
    bench.left(&code, peer);
    assert!(bench.networks.has_friends_news());
    bench.leave(&code);
    assert!(bench.networks.has_friends_news());
}
