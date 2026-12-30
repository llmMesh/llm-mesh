use std::collections::BTreeSet;

use super::Action::{Challenge, Close, CloseExtra, Dial, LookupNow};
use super::*;
use crate::{Family, Rejection, Transport};

const LAN: Link = direct(true);
const DIRECT: Link = direct(false);
const MINUTE: u64 = 60;
const HOUR: u64 = 3600;

const fn direct(lan: bool) -> Link {
    Link::Direct {
        transport: Transport::Quic,
        family: Family::V4,
        lan,
    }
}

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// Of the end that leads: no peer id is smaller than its.
fn book() -> Book {
    Book::new(PeerId::from_bytes(&[0, 0]).unwrap())
}

/// Of the end that does not: a hash comes after every id that holds a key.
fn other_book() -> Book {
    Book::new(PeerId::from_bytes(&[&[0x12, 0x20][..], &[0xff; 32]].concat()).unwrap())
}

fn status(book: &Book, peer: PeerId) -> MemberStatus {
    let mut members = book.members().into_iter();
    members
        .find(|member| member.peer_id == peer)
        .expect("the peer is in the book")
}

fn state(book: &Book, peer: PeerId) -> MemberState {
    status(book, peer).state
}

fn knows(book: &Book, peer: PeerId) -> bool {
    book.members.contains_key(&peer)
}

/// Finds a new peer, which gets `link`, all at `now`. It is challenged and has not answered.
fn challenged(book: &mut Book, link: Link, now: Duration) -> PeerId {
    let peer = PeerId::random();
    assert_eq!(book.found(peer, false, now), [Dial(peer)]);
    assert_eq!(book.link_up(peer, link, now), [Challenge(peer)]);
    peer
}

fn verified(book: &mut Book, link: Link, now: Duration) -> PeerId {
    let peer = challenged(book, link, now);
    book.answer(peer, Outcome::Proof(true), now);
    assert!(book.is_verified(&peer));
    peer
}

fn rejected(book: &mut Book, link: Link, now: Duration) -> PeerId {
    let peer = challenged(book, link, now);
    assert_eq!(book.answer(peer, Outcome::Proof(false), now), []);
    peer
}

/// The dial was begun just before.
fn dial_fails(book: &mut Book, peer: PeerId, now: Duration) {
    book.dial_failed(peer, now, now);
}

/// While every link answers.
fn tick(book: &mut Book, now: Duration) -> Vec<Action> {
    let links = book.links.iter();
    let open = links.flat_map(|(peer, links)| links.open.iter().map(|open| (*peer, open.link)));
    for (peer, link) in open.collect::<Vec<_>>() {
        book.heard(peer, link, now);
    }
    book.tick(now)
}

#[test]
fn found_peer_is_dialled_once() {
    let me = PeerId::random();
    let peer = PeerId::random();
    let mut book = Book::new(me);
    assert_eq!(book.found(peer, false, secs(3)), [Dial(peer)]);
    assert_eq!(
        book.members(),
        [MemberStatus {
            peer_id: peer,
            state: MemberState::Connecting,
            link: Link::None,
            rtt: None,
            failed_punches: 0,
            no_direct_link: false,
            other_version: None,
            since: secs(3),
        }]
    );
    assert_eq!(book.found(peer, false, secs(4)), []);
    assert_eq!(book.found(me, false, secs(4)), []);
    assert_eq!(book.members().len(), 1);
}

#[test]
fn first_link_is_challenged() {
    let mut book = book();
    let peer = challenged(&mut book, Link::Relayed, secs(1));
    // One challenge is enough for all its links.
    assert_eq!(book.link_up(peer, DIRECT, secs(2)), []);
    assert_eq!(book.challenged_by(peer, secs(2)), []);
    assert_eq!(state(&book, peer), MemberState::Connecting);
}

#[test]
fn right_proof_verifies() {
    let mut book = book();
    let peer = challenged(&mut book, LAN, secs(1));
    assert!(!book.is_verified(&peer));
    assert_eq!(book.answer(peer, Outcome::Proof(true), secs(2)), []);
    assert!(book.is_verified(&peer));
    assert_eq!(state(&book, peer), MemberState::Verified);
    assert_eq!(status(&book, peer).since, secs(2));
    // Nothing more to ask it.
    assert_eq!(book.challenged_by(peer, secs(3)), []);
    assert_eq!(book.link_up(peer, DIRECT, secs(3)), []);
    assert_eq!(book.found(peer, false, secs(3)), []);
}

#[test]
fn right_proof_after_the_last_link_does_not_verify() {
    let mut book = book();
    let peer = challenged(&mut book, DIRECT, secs(1));
    book.link_down(peer, DIRECT, secs(2));
    assert_eq!(book.answer(peer, Outcome::Proof(true), secs(3)), []);
    assert!(!book.is_verified(&peer));
}

fn rejects_for_an_hour(outcome: Outcome, reason: Rejection) {
    let mut book = book();
    let peer = challenged(&mut book, Link::Relayed, secs(0));
    assert_eq!(book.answer(peer, outcome, secs(10)), []);
    assert_eq!(state(&book, peer), MemberState::Rejected(reason));
    assert_eq!(status(&book, peer).since, secs(10));
    book.link_down(peer, Link::Relayed, secs(20));
    let almost = secs(10 + 59 * MINUTE);
    assert_eq!(book.found(peer, false, almost), []);
    assert_eq!(book.link_up(peer, DIRECT, almost), []);
    book.link_down(peer, DIRECT, almost);
    assert_eq!(book.tick(almost), []);
    assert_eq!(state(&book, peer), MemberState::Rejected(reason));
    let over = secs(10 + HOUR);
    assert_eq!(book.link_up(peer, DIRECT, over), [Challenge(peer)]);
    assert_eq!(state(&book, peer), MemberState::Connecting);
}

#[test]
fn wrong_proof_rejects_for_an_hour() {
    rejects_for_an_hour(Outcome::Proof(false), Rejection::WrongProof);
}

#[test]
fn not_a_member_rejects_for_an_hour() {
    rejects_for_an_hour(Outcome::NotMember, Rejection::NotMember);
}

#[test]
fn rejection_over_with_a_link_up_challenges() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    assert_eq!(book.tick(secs(HOUR - 1)), []);
    assert_eq!(book.tick(secs(HOUR)), [Challenge(peer)]);
    assert_eq!(state(&book, peer), MemberState::Connecting);
}

#[test]
fn rejection_over_with_no_link_is_forgotten() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    book.link_down(peer, DIRECT, secs(5));
    assert_eq!(book.tick(secs(HOUR)), []);
    assert!(!knows(&book, peer));
    // A lookup that still names it starts it afresh.
    assert_eq!(book.found(peer, false, secs(HOUR + 1)), [Dial(peer)]);
}

#[test]
fn no_answer_is_retried_on_the_schedule() {
    let mut book = book();
    let peer = challenged(&mut book, DIRECT, secs(0));
    let mut now = secs(10);
    for wait in [30, 60, 120] {
        assert_eq!(book.answer(peer, Outcome::NoAnswer, now), []);
        assert_eq!(state(&book, peer), MemberState::Connecting);
        assert_eq!(book.tick(now + secs(wait - 1)), []);
        now += secs(wait);
        assert_eq!(book.tick(now), [Challenge(peer)]);
        assert_eq!(book.tick(now), []);
    }
}

#[test]
fn no_answer_then_a_lost_link_is_one_step() {
    let mut book = book();
    let peer = challenged(&mut book, Link::Relayed, secs(0));
    book.answer(peer, Outcome::NoAnswer, secs(10));
    book.link_down(peer, Link::Relayed, secs(12));
    assert_eq!(book.tick(secs(39)), []);
    assert_eq!(book.tick(secs(40)), [Dial(peer)]);
    dial_fails(&mut book, peer, secs(40));
    assert_eq!(book.tick(secs(99)), []);
    assert_eq!(book.tick(secs(100)), [Dial(peer)]);
}

#[test]
fn own_challenge_lifts_a_rejection_once_a_minute() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    assert_eq!(book.challenged_by(peer, secs(10)), [Challenge(peer)]);
    assert_eq!(book.answer(peer, Outcome::NotMember, secs(11)), []);
    assert_eq!(book.challenged_by(peer, secs(30)), []);
    assert_eq!(book.challenged_by(peer, secs(70)), [Challenge(peer)]);
    // Silence does not lift it.
    assert_eq!(book.answer(peer, Outcome::NoAnswer, secs(80)), []);
    assert_eq!(
        state(&book, peer),
        MemberState::Rejected(Rejection::NotMember)
    );
    assert_eq!(book.challenged_by(peer, secs(130)), [Challenge(peer)]);
    book.answer(peer, Outcome::Proof(true), secs(131));
    assert!(book.is_verified(&peer));
}

/// It verified this node, so it has no reason to challenge it again.
#[test]
fn a_challenge_that_came_too_soon_counts_when_the_minute_is_over() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    assert_eq!(book.challenged_by(peer, secs(10)), [Challenge(peer)]);
    book.answer(peer, Outcome::NotMember, secs(11));
    assert_eq!(book.challenged_by(peer, secs(30)), []);
    assert_eq!(book.challenged_by(peer, secs(31)), []);
    assert_eq!(book.tick(secs(69)), []);
    assert_eq!(book.tick(secs(70)), [Challenge(peer)]);
    assert_eq!(book.tick(secs(71)), []);
    book.answer(peer, Outcome::NotMember, secs(71));
    // Once, however many came.
    assert_eq!(book.tick(secs(200)), []);
}

#[test]
fn a_challenge_that_crossed_with_a_rejecting_answer_counts() {
    let mut book = book();
    let peer = challenged(&mut book, DIRECT, secs(0));
    assert_eq!(book.challenged_by(peer, secs(1)), []);
    book.answer(peer, Outcome::NotMember, secs(1));
    assert_eq!(book.tick(secs(2)), [Challenge(peer)]);
    book.answer(peer, Outcome::Proof(true), secs(3));
    assert!(book.is_verified(&peer));
}

#[test]
fn a_challenge_is_forgotten_with_the_connection_and_with_the_proof() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    book.challenged_by(peer, secs(1));
    book.answer(peer, Outcome::NotMember, secs(2));
    book.challenged_by(peer, secs(3));
    book.link_down(peer, DIRECT, secs(4));
    book.link_up(peer, DIRECT, secs(5));
    assert_eq!(book.tick(secs(100)), []);

    let peer = challenged(&mut book, DIRECT, secs(100));
    book.challenged_by(peer, secs(100));
    book.answer(peer, Outcome::Proof(true), secs(101));
    book.answer(peer, Outcome::NotMember, secs(102));
    assert_eq!(book.tick(secs(200)), []);
}

#[test]
fn rejected_again_starts_the_hour_again() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    book.challenged_by(peer, secs(1800));
    book.answer(peer, Outcome::Proof(false), secs(1801));
    assert_eq!(status(&book, peer).since, secs(0));
    assert_eq!(book.tick(secs(1800 + HOUR)), []);
    assert_eq!(book.tick(secs(1801 + HOUR)), [Challenge(peer)]);
}

#[test]
fn challenged_by_as_the_hour_ends_challenges_once() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    assert_eq!(book.challenged_by(peer, secs(HOUR)), [Challenge(peer)]);
    assert_eq!(book.tick(secs(HOUR)), []);
}

#[test]
fn a_rejected_peer_keeps_its_links() {
    let mut book = book();
    let peer = rejected(&mut book, Link::Relayed, secs(0));
    assert_eq!(book.punch_failed(peer, secs(1)), []);
    assert_eq!(book.tick(secs(40)), []);
    book.link_up(peer, DIRECT, secs(41));
    assert_eq!(book.tick(secs(60)), []);
}

#[test]
fn a_right_challenge_makes_an_entry() {
    let mut book = book();
    let peer = PeerId::random();
    assert_eq!(book.link_up(peer, DIRECT, secs(1)), []);
    assert_eq!(book.members(), []);
    assert_eq!(book.challenged_by(peer, secs(2)), [Challenge(peer)]);
    assert_eq!(state(&book, peer), MemberState::Connecting);
    assert_eq!(status(&book, peer).link, DIRECT);
    assert_eq!(book.challenged_by(peer, secs(3)), []);
}

#[test]
fn a_right_challenge_with_no_known_link_dials() {
    let me = PeerId::random();
    let peer = PeerId::random();
    let mut book = Book::new(me);
    assert_eq!(book.challenged_by(me, secs(1)), []);
    assert_eq!(book.challenged_by(peer, secs(1)), [Dial(peer)]);
    assert_eq!(book.link_up(peer, DIRECT, secs(2)), [Challenge(peer)]);
}

#[test]
fn found_with_a_link_up_is_challenged_not_dialled() {
    let mut book = book();
    let peer = PeerId::random();
    book.link_up(peer, Link::Relayed, secs(1));
    assert_eq!(book.found(peer, false, secs(2)), [Challenge(peer)]);
}

#[test]
fn strangers_are_left_alone_and_bounded() {
    let mut book = book();
    let peers: Vec<_> = (0..=MAX_STRANGERS).map(|_| PeerId::random()).collect();
    for (i, peer) in peers.iter().enumerate() {
        let now = Duration::from_millis(i as u64);
        assert_eq!(book.link_up(*peer, Link::Relayed, now), []);
        assert_eq!(book.link_up(*peer, DIRECT, now), []);
    }
    assert_eq!(book.links.len(), MAX_STRANGERS);
    assert!(!book.links.contains_key(&peers[0]));
    assert_eq!(book.tick(secs(100)), []);
    assert_eq!(book.members(), []);
    for peer in &peers {
        assert_eq!(book.link_down(*peer, Link::Relayed, secs(101)), []);
        assert_eq!(book.link_down(*peer, DIRECT, secs(101)), []);
    }
    assert!(book.links.is_empty());
}

#[test]
fn a_link_of_no_kind_is_ignored() {
    let mut book = book();
    let peer = PeerId::random();
    book.found(peer, false, secs(0));
    let before = book.members();
    assert_eq!(book.link_up(peer, Link::None, secs(1)), []);
    assert_eq!(book.members(), before);
    assert_eq!(book.link_down(peer, Link::None, secs(1)), []);
    // The dial is still under way.
    dial_fails(&mut book, peer, secs(2));
    assert_eq!(state(&book, peer), MemberState::Unreachable);
}

#[test]
fn verification_ends_with_the_last_link() {
    let mut book = book();
    verified(&mut book, LAN, secs(0)); // so that no lookup is asked for
    let peer = verified(&mut book, Link::Relayed, secs(0));
    book.link_up(peer, DIRECT, secs(1));
    assert_eq!(book.link_down(peer, Link::Relayed, secs(2)), []);
    assert!(book.is_verified(&peer));
    book.rtt(peer, secs(1));
    assert_eq!(book.link_down(peer, DIRECT, secs(3)), []);
    assert_eq!(state(&book, peer), MemberState::Unreachable);
    assert_eq!(status(&book, peer).since, secs(3));
    assert_eq!(status(&book, peer).rtt, None);
    assert_eq!(book.tick(secs(32)), []);
    assert_eq!(book.tick(secs(33)), [Dial(peer)]);
    assert_eq!(book.link_up(peer, DIRECT, secs(34)), [Challenge(peer)]);
    assert_eq!(state(&book, peer), MemberState::Connecting);
}

#[test]
fn links_of_equal_value_are_counted() {
    let mut book = other_book();
    let peer = verified(&mut book, DIRECT, secs(0));
    book.link_up(peer, DIRECT, secs(1));
    assert_eq!(book.tick(secs(10)), []);
    assert_eq!(book.link_down(peer, DIRECT, secs(11)), []);
    assert!(book.is_verified(&peer));
    assert_eq!(book.link_down(peer, DIRECT, secs(12)), [LookupNow]);
    assert!(!book.is_verified(&peer));
}

#[test]
fn of_equal_direct_links_one_is_left() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    book.link_up(peer, DIRECT, secs(1));
    book.link_up(peer, DIRECT, secs(1));
    let extra = CloseExtra { peer, link: DIRECT };
    assert_eq!(book.tick(secs(4)), []);
    assert_eq!(book.tick(secs(5)), [extra]);
    assert_eq!(book.tick(secs(6)), []); // asked once
    book.link_down(peer, DIRECT, secs(6));
    book.link_down(peer, DIRECT, secs(6));
    assert_eq!(book.tick(secs(7)), []);
    // Another one later on.
    book.link_up(peer, DIRECT, secs(50));
    assert_eq!(book.tick(secs(51)), [extra]);
    assert!(book.is_verified(&peer));

    // Two relayed ones go together.
    let peer = verified(&mut book, Link::Relayed, secs(60));
    book.link_up(peer, Link::Relayed, secs(60));
    assert_eq!(book.tick(secs(70)), []);
}

/// What one end calls a LAN link the other may not, and so each would close the other's choice.
#[test]
fn the_ends_do_not_close_different_links() {
    let peer = PeerId::random();
    let mut ends = [book(), other_book()];
    let views = [[DIRECT, LAN], [LAN, DIRECT]];
    let mut open = [true, true];
    for (book, [first, second]) in ends.iter_mut().zip(views) {
        book.found(peer, false, secs(0));
        book.link_up(peer, first, secs(0));
        book.answer(peer, Outcome::Proof(true), secs(0));
        book.link_up(peer, second, secs(8));
    }
    for now in 8..60 {
        for end in 0..2 {
            for action in tick(&mut ends[end], secs(now)) {
                let Close { link, .. } = action else {
                    panic!("{action:?}");
                };
                let which = usize::from(views[end][1] == link);
                assert!(std::mem::replace(&mut open[which], false));
                for (book, view) in ends.iter_mut().zip(views) {
                    book.link_down(peer, view[which], secs(now));
                }
            }
        }
    }
    // The choice of the end that leads.
    assert_eq!(open, [false, true]);
    assert!(ends.iter().all(|book| book.is_verified(&peer)));
}

#[test]
fn the_end_that_does_not_lead_closes_what_was_left_to_the_other() {
    let mut book = other_book();
    let peer = verified(&mut book, Link::Relayed, secs(0));
    book.link_up(peer, DIRECT, secs(1));
    assert_eq!(tick(&mut book, secs(15)), []);
    let link = Link::Relayed;
    assert_eq!(tick(&mut book, secs(16)), [Close { peer, link }]);
    // One that came up lately is not its to close yet.
    book.link_down(peer, Link::Relayed, secs(16));
    book.link_up(peer, DIRECT, secs(40));
    assert_eq!(tick(&mut book, secs(54)), []);
    let link = DIRECT;
    assert_eq!(tick(&mut book, secs(55)), [CloseExtra { peer, link }]);
}

/// Else they would meet again and again, and their hole punches collide each time.
#[test]
fn two_ends_that_lose_each_other_do_not_dial_at_the_same_moment() {
    let peer = PeerId::random();
    let (mut first, mut second) = (book(), other_book());
    let mut now = 0;
    for wait in [30, 60, 120, 240] {
        for book in [&mut first, &mut second] {
            book.found(peer, false, secs(now));
            book.link_up(peer, Link::Relayed, secs(now));
            book.answer(peer, Outcome::Proof(true), secs(now));
            assert_eq!(book.punch_failed(peer, secs(now + 6)).len(), 1);
            book.link_down(peer, Link::Relayed, secs(now + 6));
        }
        now += 6 + wait;
        assert_eq!(first.tick(secs(now - 1)), []);
        assert_eq!(first.tick(secs(now)), [Dial(peer)]);
        assert_eq!(second.tick(secs(now + 4)), []);
        if wait == 240 {
            // The other end is tried from here too if nothing came of that.
            assert_eq!(second.tick(secs(now + 5)), [Dial(peer)]);
        }
    }
}

#[test]
fn last_verified_member_lost_asks_for_a_lookup() {
    let mut book = book();
    let a = verified(&mut book, DIRECT, secs(0));
    let b = verified(&mut book, DIRECT, secs(0));
    assert_eq!(book.link_down(a, DIRECT, secs(1)), []);
    assert_eq!(book.link_down(b, DIRECT, secs(2)), [LookupNow]);
    assert_eq!(book.link_down(b, DIRECT, secs(3)), []);
    assert_eq!(book.tick(secs(4)), []);
    // A link without a proof changes nothing; a member verified and lost does.
    book.link_up(a, DIRECT, secs(5));
    assert_eq!(book.link_down(a, DIRECT, secs(6)), []);
    book.link_up(a, DIRECT, secs(7));
    book.answer(a, Outcome::Proof(true), secs(7));
    assert_eq!(book.link_down(a, DIRECT, secs(8)), [LookupNow]);
}

#[test]
fn dial_failures_follow_the_schedule() {
    let mut book = book();
    let peer = PeerId::random();
    let mut now = secs(0);
    assert_eq!(book.found(peer, false, now), [Dial(peer)]);
    for wait in [30, 60, 120, 240, 480, 960, 1800, 1800] {
        dial_fails(&mut book, peer, now);
        dial_fails(&mut book, peer, now); // counts once
        assert_eq!(state(&book, peer), MemberState::Unreachable);
        assert_eq!(book.tick(now + secs(wait - 1)), []);
        now += secs(wait);
        assert_eq!(book.tick(now), [Dial(peer)]);
        assert_eq!(book.tick(now), []);
    }
    assert_eq!(status(&book, peer).since, secs(0));
    // A relayed link leaves the schedule where it is.
    book.link_up(peer, Link::Relayed, now);
    book.link_down(peer, Link::Relayed, now);
    assert_eq!(book.tick(now + secs(1799)), []);
    now += secs(1800);
    assert_eq!(book.tick(now), [Dial(peer)]);
    // A direct one resets it.
    book.link_up(peer, DIRECT, now);
    book.link_down(peer, DIRECT, now);
    assert_eq!(book.tick(now + secs(29)), []);
    assert_eq!(book.tick(now + secs(30)), [Dial(peer)]);
}

/// After however many dials that failed.
#[test]
fn news_of_a_member_has_it_dialled_and_its_waits_begin_anew() {
    for (mut book, later) in [(book(), 0), (other_book(), 5)] {
        let peer = PeerId::random();
        assert_eq!(book.found(peer, true, secs(0)), [Dial(peer)]);
        let failed = fail_dials(&mut book, peer, 6, secs(0));
        assert_eq!(book.found(peer, false, failed), []);
        assert_eq!(book.tick(failed + secs(10)), []);
        // The two ends do not dial at the same moment, however often it is said.
        let told = failed + secs(20);
        let mut actions = book.found(peer, true, told);
        if later > 0 {
            assert_eq!(book.found(peer, true, told + secs(later - 1)), []);
            assert_eq!(book.tick(told + secs(later - 1)), []);
            assert_eq!(actions, []);
            actions = book.tick(told + secs(later));
        }
        assert_eq!(actions, [Dial(peer)]);
        let mut now = told + secs(later);
        for wait in [30, 60, 120] {
            dial_fails(&mut book, peer, now);
            now += secs(wait + later);
            assert_eq!(book.tick(now - secs(1)), []);
            assert_eq!(book.tick(now), [Dial(peer)]);
        }
    }
}

#[test]
fn news_during_a_dial_counts_when_that_has_failed_and_for_nothing_once_connected() {
    for (mut book, later) in [(book(), 0), (other_book(), 5)] {
        let peer = PeerId::random();
        // All in one moment.
        book.found(peer, true, secs(1));
        assert_eq!(book.found(peer, true, secs(1)), []);
        assert_eq!(book.tick(secs(9)), []);
        book.dial_failed(peer, secs(1), secs(10));
        assert_eq!(book.tick(secs(10 + later)), [Dial(peer)]);
        // That was the one.
        dial_fails(&mut book, peer, secs(20));
        assert_eq!(book.tick(secs(49 + later)), []);
        assert_eq!(book.tick(secs(50 + later)), [Dial(peer)]);

        assert_eq!(book.found(peer, true, secs(60)), []);
        book.link_up(peer, DIRECT, secs(61));
        assert_eq!(book.found(peer, true, secs(62)), []);
        book.answer(peer, Outcome::Proof(true), secs(62));
        assert_eq!(book.found(peer, true, secs(63)), []);
        book.link_down(peer, DIRECT, secs(70));
        assert_eq!(book.tick(secs(99 + later)), []);
        assert_eq!(book.tick(secs(100 + later)), [Dial(peer)]);
        dial_fails(&mut book, peer, secs(110));
        assert_eq!(book.tick(secs(139 + later)), []);
    }
}

#[test]
fn news_of_a_rejected_peer_does_nothing() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    book.link_down(peer, DIRECT, secs(1));
    assert_eq!(book.found(peer, true, secs(2)), []);
    assert_eq!(book.tick(secs(HOUR - 1)), []);
}

/// The dials failed for a reason that is gone. A lookup that names the member says that there is
/// somebody to be asked again, and may bring other addresses.
#[test]
fn after_a_change_a_member_is_dialled_when_it_is_named() {
    for (mut book, later) in [(book(), 0), (other_book(), 5)] {
        let peer = PeerId::random();
        assert_eq!(book.found(peer, false, secs(0)), [Dial(peer)]);
        let failed = fail_dials(&mut book, peer, 5, secs(0));
        let changed = failed + secs(10);
        assert_eq!(book.found(peer, false, changed), []);
        assert_eq!(book.tick(changed), []);
        book.start_over(changed);
        assert_eq!(book.tick(changed), []);
        // The two ends still do not dial at the same moment.
        let named = changed + secs(2);
        let mut actions = book.found(peer, false, named);
        if later > 0 {
            assert_eq!(actions, []);
            assert_eq!(book.tick(named + secs(later - 1)), []);
            actions = book.tick(named + secs(later));
        }
        assert_eq!(actions, [Dial(peer)]);
        // Once. From there on all is as it was at the start.
        let failed = named + secs(later);
        dial_fails(&mut book, peer, failed);
        assert_eq!(book.found(peer, false, failed + secs(1)), []);
        assert_eq!(book.tick(failed + secs(29 + later)), []);
        let mut now = failed + secs(30 + later);
        for wait in [60, 120] {
            assert_eq!(book.tick(now), [Dial(peer)]);
            dial_fails(&mut book, peer, now);
            now += secs(wait + later);
            assert_eq!(book.tick(now - secs(1)), []);
        }
        assert_eq!(book.tick(now), [Dial(peer)]);
    }
}

#[test]
fn after_a_change_a_member_that_nobody_names_is_dialled_soon() {
    let mut book = book();
    let peer = PeerId::random();
    book.found(peer, false, secs(0));
    let failed = fail_dials(&mut book, peer, 5, secs(0));
    book.start_over(failed + secs(10));
    assert_eq!(book.tick(failed + secs(39)), []);
    assert_eq!(book.tick(failed + secs(40)), [Dial(peer)]);
    // One change after the other does not put it off.
    dial_fails(&mut book, peer, failed + secs(40));
    for change in [50, 60, 70] {
        book.start_over(failed + secs(change));
    }
    assert_eq!(book.tick(failed + secs(79)), []);
    assert_eq!(book.tick(failed + secs(80)), [Dial(peer)]);
}

/// It goes to an address of the old network, or from one.
#[test]
fn a_dial_from_before_a_change_is_made_again_at_once() {
    let mut book = book();
    let peer = PeerId::random();
    book.found(peer, false, secs(0));
    book.start_over(secs(1));
    // It is under way.
    assert_eq!(book.found(peer, false, secs(2)), []);
    book.dial_failed(peer, secs(0), secs(10));
    assert_eq!(book.tick(secs(10)), [Dial(peer)]);
    book.dial_failed(peer, secs(10), secs(11));
    assert_eq!(book.tick(secs(40)), []);
    assert_eq!(book.tick(secs(41)), [Dial(peer)]);
}

/// At a start it always is so. Somebody who starts at the same moment may not be there yet either.
#[test]
fn a_dial_from_before_the_internet_is_there_is_made_again_once_it_is() {
    for (mut book, later) in [(book(), 0), (other_book(), 5)] {
        let [failed, silent, linked] = [(); 3].map(|()| PeerId::random());
        book.set_online(false, secs(0));
        for peer in [failed, silent, linked] {
            assert_eq!(book.remembered(peer, secs(0)), [Dial(peer)]);
        }
        dial_fails(&mut book, failed, secs(1));
        book.link_up(linked, LAN, secs(1));
        book.answer(linked, Outcome::Proof(true), secs(1));
        assert_eq!(tick(&mut book, secs(2)), []);
        book.set_online(true, secs(3));
        // The two ends still do not dial at the same moment.
        if later > 0 {
            assert_eq!(tick(&mut book, secs(2 + later)), []);
        }
        assert_eq!(tick(&mut book, secs(3 + later)), [Dial(failed)]);
        // The one under way first ends.
        dial_fails(&mut book, silent, secs(10));
        if later > 0 {
            assert_eq!(tick(&mut book, secs(9 + later)), []);
        }
        assert_eq!(tick(&mut book, secs(10 + later)), [Dial(silent)]);
        // Once. From there on all is as it was at the start.
        for peer in [failed, silent] {
            dial_fails(&mut book, peer, secs(20));
        }
        book.set_online(true, secs(21));
        assert_eq!(tick(&mut book, secs(49 + later)), []);
        assert_eq!(tick(&mut book, secs(50 + later)).len(), 2);
        for peer in [failed, silent] {
            dial_fails(&mut book, peer, secs(60));
        }
        // They were made online, so it brings nothing if that is lost for a while.
        book.set_online(false, secs(61));
        book.set_online(true, secs(62));
        assert_eq!(tick(&mut book, secs(119)), []);
        assert_eq!(tick(&mut book, secs(120 + later)).len(), 2);
    }
}

/// If its only connection is to a stranger, that stranger says when it is online.
#[test]
fn who_comes_and_goes_brings_new_dials_once_in_30_s_at_most() {
    let mut book = book();
    let friend = PeerId::random();
    book.set_online(false, secs(0));
    assert_eq!(book.remembered(friend, secs(0)), [Dial(friend)]);
    dial_fails(&mut book, friend, secs(0));
    let mut dialled = Vec::new();
    for now in 1..=100 {
        book.set_online(true, secs(now));
        book.set_online(false, secs(now));
        if tick(&mut book, secs(now)) == [Dial(friend)] {
            dialled.push(now);
            dial_fails(&mut book, friend, secs(now));
        }
    }
    assert_eq!(dialled, [1, 31, 61, 91]);
    // Whoever had to wait for that is not forgotten.
    let other = PeerId::random();
    assert_eq!(book.remembered(other, secs(101)), [Dial(other)]);
    dial_fails(&mut book, other, secs(101));
    book.set_online(true, secs(120));
    assert_eq!(tick(&mut book, secs(120)), []);
    book.set_online(false, secs(120));
    book.set_online(true, secs(121));
    assert!(tick(&mut book, secs(121)).contains(&Dial(other)));
}

/// However that dial came about.
#[test]
fn a_change_brings_a_member_one_dial() {
    // Repeated, for one of before the change was under way.
    let mut book = book();
    let peer = PeerId::random();
    book.found(peer, false, secs(0));
    book.start_over(secs(1));
    book.dial_failed(peer, secs(0), secs(10));
    assert_eq!(book.tick(secs(10)), [Dial(peer)]);
    book.dial_failed(peer, secs(10), secs(11));
    assert_eq!(book.found(peer, false, secs(12)), []);
    assert_eq!(book.tick(secs(40)), []);
    assert_eq!(book.tick(secs(41)), [Dial(peer)]);

    // On the schedule, for nobody named it.
    let failed = fail_dials(&mut book, peer, 5, secs(41));
    book.start_over(failed + secs(10));
    let dialled = failed + secs(40);
    assert_eq!(book.tick(dialled), [Dial(peer)]);
    dial_fails(&mut book, peer, dialled);
    assert_eq!(book.found(peer, false, dialled + secs(1)), []);
    // It was the first of the schedule, after 30 s. The next one comes after 60.
    assert_eq!(book.tick(dialled + secs(59)), []);
    assert_eq!(book.tick(dialled + secs(60)), [Dial(peer)]);
}

#[test]
fn after_a_change_a_punch_that_failed_gets_its_next_try() {
    let mut book = book();
    verified(&mut book, LAN, secs(0)); // so that no lookup is asked for
    let peer = verified(&mut book, Link::Relayed, secs(0));
    let close = Close {
        peer,
        link: Link::Relayed,
    };
    // One is under way. No other begins beside it.
    book.start_over(secs(2));
    assert_eq!(book.found(peer, false, secs(3)), []);
    assert_eq!(book.tick(secs(4)), []);
    assert_eq!(book.punch_failed(peer, secs(8)), [close.clone()]);
    assert_eq!(book.found(peer, false, secs(8)), []);
    assert_eq!(book.tick(secs(8)), []);
    book.link_down(peer, Link::Relayed, secs(9));
    assert_eq!(book.tick(secs(9)), [Dial(peer)]);
    let before = status(&book, peer);
    assert_eq!((before.failed_punches, before.no_direct_link), (1, true));

    // The one after that waits, and a change while the link is being closed has the same effect.
    for changes in [false, true] {
        book.link_up(peer, Link::Relayed, secs(10));
        book.answer(peer, Outcome::Proof(true), secs(10));
        assert_eq!(book.punch_failed(peer, secs(16)), [close.clone()]);
        if changes {
            book.start_over(secs(16));
            assert_eq!(book.tick(secs(16)), []);
        }
        book.link_down(peer, Link::Relayed, secs(17));
        let expected = if changes { vec![Dial(peer)] } else { vec![] };
        assert_eq!(book.tick(secs(17)), expected);
        if !changes {
            assert_eq!(book.tick(secs(47)), [Dial(peer)]);
        }
    }
    // What the last try came to is still what it was.
    let after = status(&book, peer);
    assert_eq!((after.failed_punches, after.no_direct_link), (3, true));
}

#[test]
fn a_change_does_nothing_for_who_is_connected_or_rejected() {
    let mut book = book();
    let direct = verified(&mut book, DIRECT, secs(0));
    let rejected = rejected(&mut book, DIRECT, secs(0));
    book.link_down(rejected, DIRECT, secs(1));
    let before = book.members();
    book.start_over(secs(2));
    assert_eq!(book.members(), before);
    for peer in [direct, rejected] {
        assert_eq!(book.found(peer, false, secs(3)), []);
    }
    assert_eq!(book.tick(secs(100)), []);
    // It worked after the change, so its loss has another reason.
    assert_eq!(book.link_down(direct, DIRECT, secs(101)), [LookupNow]);
    assert_eq!(book.found(direct, false, secs(102)), []);
    assert_eq!(book.tick(secs(130)), []);
    assert_eq!(book.tick(secs(131)), [Dial(direct)]);
}

#[test]
fn a_failed_dial_with_a_link_up_is_ignored() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    dial_fails(&mut book, peer, secs(1)); // the LAN dial, say
    assert!(book.is_verified(&peer));
    assert_eq!(book.tick(secs(100)), []);
}

#[test]
fn lesser_links_close_after_five_seconds() {
    let mut book = book();
    let peer = verified(&mut book, Link::Relayed, secs(0));
    let close = |link| Close { peer, link };
    book.link_up(peer, DIRECT, secs(10));
    assert_eq!(tick(&mut book, secs(14)), []);
    assert_eq!(tick(&mut book, secs(15)), [close(Link::Relayed)]);
    assert_eq!(tick(&mut book, secs(16)), []); // asked once
    book.link_down(peer, Link::Relayed, secs(16));
    book.link_up(peer, LAN, secs(20));
    assert_eq!(tick(&mut book, secs(24)), []);
    assert_eq!(tick(&mut book, secs(25)), [close(DIRECT)]);
    book.link_down(peer, DIRECT, secs(25));
    // One that comes back is closed again.
    book.link_up(peer, DIRECT, secs(30));
    assert_eq!(tick(&mut book, secs(31)), [close(DIRECT)]);
    assert!(book.is_verified(&peer));
}

/// A member restarts, or moves to another network, without having closed its connection. The one from
/// before is dead, but not known to be; and the new one is relayed.
#[test]
fn a_dead_direct_link_closes_no_other() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    let link = Link::Relayed;
    book.link_up(peer, link, secs(100));
    // The answer to a ping from before the relayed one came up, and none after that.
    book.heard(peer, DIRECT, secs(99));
    book.heard(peer, link, secs(101));
    for now in 100..150 {
        assert_eq!(book.tick(secs(now)), []);
    }
    // It has failed its pings. The relayed one has all the time that a punch may take.
    assert_eq!(book.link_down(peer, DIRECT, secs(150)), []);
    assert!(book.is_verified(&peer));
    assert_eq!(book.tick(secs(179)), []);
    book.link_up(peer, DIRECT, secs(179));
    assert_eq!(status(&book, peer).failed_punches, 0);
    // The new direct one is not dead, and then the relayed one goes.
    assert_eq!(book.tick(secs(200)), []);
    book.heard(peer, DIRECT, secs(180));
    assert_eq!(book.tick(secs(200)), [Close { peer, link }]);
}

/// Not only by the best one.
#[test]
fn a_lesser_link_goes_for_any_better_one_that_answers() {
    let mut book = book();
    let peer = verified(&mut book, LAN, secs(0));
    book.link_up(peer, DIRECT, secs(10));
    book.link_up(peer, Link::Relayed, secs(20));
    book.heard(peer, DIRECT, secs(21));
    let link = Link::Relayed;
    assert_eq!(book.tick(secs(22)), [Close { peer, link }]);
    assert_eq!(book.tick(secs(60)), []);
    // One more of the same kind, which that ping says nothing about.
    book.link_down(peer, link, secs(60));
    book.link_up(peer, link, secs(61));
    assert_eq!(book.tick(secs(80)), []);
}

#[test]
fn the_other_end_may_close_the_better_link() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    book.link_up(peer, LAN, secs(1));
    book.link_down(peer, LAN, secs(3));
    assert_eq!(tick(&mut book, secs(10)), []);
    assert_eq!(status(&book, peer).link, DIRECT);
    assert!(book.is_verified(&peer));
}

#[test]
fn a_link_on_its_way_out_closes_no_other() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    book.link_up(peer, LAN, secs(1));
    assert_eq!(tick(&mut book, secs(6)).len(), 1);
    // The LAN link goes first, and the direct one, asked to close, is not down yet.
    book.link_down(peer, LAN, secs(7));
    book.link_up(peer, Link::Relayed, secs(7));
    assert_eq!(tick(&mut book, secs(8)), []);
    book.link_down(peer, DIRECT, secs(8));
    assert!(book.is_verified(&peer));
    assert_eq!(status(&book, peer).link, Link::Relayed);
}

#[test]
fn status_reports_the_best_link() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    book.link_up(peer, Link::Relayed, secs(1));
    assert_eq!(status(&book, peer).link, DIRECT);
    book.link_up(peer, LAN, secs(1));
    assert_eq!(status(&book, peer).link, LAN);
    book.link_down(peer, LAN, secs(2));
    book.link_down(peer, DIRECT, secs(2));
    assert_eq!(status(&book, peer).link, Link::Relayed);
    book.link_down(peer, Link::Relayed, secs(2));
    assert_eq!(status(&book, peer).link, Link::None);
}

#[test]
fn rtt_is_kept_for_connected_members() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    let rtt = Duration::from_millis(12);
    book.rtt(peer, rtt);
    assert_eq!(status(&book, peer).rtt, Some(rtt));
    book.rtt(PeerId::random(), rtt);
    assert_eq!(book.members().len(), 1);
}

#[test]
fn failed_punch_closes_the_relay_and_counts() {
    let mut book = book();
    verified(&mut book, LAN, secs(0)); // so that no lookup is asked for
    let peer = verified(&mut book, Link::Relayed, secs(0));
    let close = Close {
        peer,
        link: Link::Relayed,
    };
    assert_eq!(book.punch_failed(peer, secs(8)), [close]);
    assert_eq!(status(&book, peer).failed_punches, 1);
    assert_eq!(state(&book, peer), MemberState::Verified);
    // The same punch, reported again before the link is down.
    assert_eq!(book.punch_failed(peer, secs(9)), []);
    assert_eq!(book.tick(secs(9)), []);
    assert_eq!(status(&book, peer).failed_punches, 1);
    assert_eq!(book.link_down(peer, Link::Relayed, secs(9)), []);
    assert_eq!(state(&book, peer), MemberState::Unreachable);
    assert_eq!(book.tick(secs(38)), []);
    assert_eq!(book.tick(secs(39)), [Dial(peer)]);
    book.link_up(peer, DIRECT, secs(40));
    assert_eq!(status(&book, peer).failed_punches, 0);
    // With a direct link up there is nothing to give up.
    assert_eq!(book.punch_failed(peer, secs(41)), []);
    assert_eq!(status(&book, peer).failed_punches, 0);
}

#[test]
fn no_direct_link_is_how_the_last_try_ended() {
    let mut book = book();
    let none = |book: &Book, peer| status(book, peer).no_direct_link;
    let peer = verified(&mut book, Link::Relayed, secs(0));
    assert!(!none(&book, peer));
    book.punch_failed(peer, secs(8));
    assert!(none(&book, peer));
    // While it is disconnected, and while the next punch is under way.
    book.link_down(peer, Link::Relayed, secs(9));
    assert!(none(&book, peer));
    assert_eq!(book.tick(secs(39)), [Dial(peer)]);
    book.link_up(peer, Link::Relayed, secs(40));
    assert!(none(&book, peer));
    // That one is given up by the other end.
    book.proven(peer, secs(40));
    book.punch_failing(peer);
    book.link_down(peer, Link::Relayed, secs(48));
    assert!(none(&book, peer));

    // A dial that reaches nobody.
    assert_eq!(book.tick(secs(108)), [Dial(peer)]);
    dial_fails(&mut book, peer, secs(110));
    assert!(!none(&book, peer));
    assert_eq!(state(&book, peer), MemberState::Unreachable);

    // Given up by the other end again, and then a direct link.
    book.link_up(peer, Link::Relayed, secs(120));
    book.proven(peer, secs(120));
    book.punch_failing(peer);
    book.link_down(peer, Link::Relayed, secs(128));
    assert!(none(&book, peer));
    book.link_up(peer, DIRECT, secs(130));
    assert!(!none(&book, peer));
    // The end of that says nothing against the next.
    book.link_down(peer, DIRECT, secs(140));
    assert!(!none(&book, peer));
}

/// The peer is there, whatever became of that dial.
#[test]
fn a_failed_dial_with_a_link_up_says_nothing_of_a_direct_one() {
    let mut book = book();
    let peer = verified(&mut book, Link::Relayed, secs(0));
    book.punch_failed(peer, secs(1));
    dial_fails(&mut book, peer, secs(2));
    assert!(status(&book, peer).no_direct_link);
    // Also of a dial that this network did not ask for: another did.
    book.link_down(peer, Link::Relayed, secs(5));
    assert!(status(&book, peer).no_direct_link);
    dial_fails(&mut book, peer, secs(6));
    assert!(!status(&book, peer).no_direct_link);
    // The next one comes when it would have.
    assert_eq!(book.tick(secs(34)), []);
    assert_eq!(book.tick(secs(35)), [Dial(peer)]);
}

/// After a restart the address of this node's own dial can be an old one that swallows what is sent
/// there, and the other end is quicker.
#[test]
fn a_dial_from_before_the_two_met_says_nothing_of_a_direct_link() {
    let mut book = book();
    let peer = PeerId::random();
    assert_eq!(book.found(peer, false, secs(0)), [Dial(peer)]);
    book.link_up(peer, Link::Relayed, secs(1));
    book.answer(peer, Outcome::Proof(true), secs(1));
    book.punch_failed(peer, secs(2));
    let close = Close {
        peer,
        link: Link::Relayed,
    };
    assert_eq!(tick(&mut book, secs(6)), [close]);
    book.link_down(peer, Link::Relayed, secs(6));
    book.dial_failed(peer, secs(0), secs(10));
    assert!(status(&book, peer).no_direct_link);
    // The next one was begun since.
    assert_eq!(book.tick(secs(36)), [Dial(peer)]);
    book.dial_failed(peer, secs(36), secs(46));
    assert!(!status(&book, peer).no_direct_link);
}

#[test]
fn failed_punch_before_the_proof() {
    let mut book = book();
    let peer = challenged(&mut book, Link::Relayed, secs(0));
    // For another network that the two share.
    book.proven(peer, secs(0));
    assert_eq!(book.punch_failed(peer, secs(1)), []);
    assert_eq!(status(&book, peer).failed_punches, 1);
    assert_eq!(book.punch_failed(peer, secs(2)), []);
    assert_eq!(status(&book, peer).failed_punches, 1);
    // The answer may still come.
    assert_eq!(book.tick(secs(7)), []);
    book.answer(peer, Outcome::NoAnswer, secs(8));
    assert_eq!(book.tick(secs(8)).len(), 1);
    // It challenges us over the link that is going away: too late to ask it anything.
    assert_eq!(book.challenged_by(peer, secs(8)), []);
    book.link_down(peer, Link::Relayed, secs(8));
    assert_eq!(state(&book, peer), MemberState::Connecting);
    assert_eq!(book.tick(secs(37)), []);
    assert_eq!(book.tick(secs(38)), [Dial(peer)]);
}

/// It has not begun: neither end tells the other one its addresses before that.
#[test]
fn without_a_proof_no_punch_fails() {
    let mut book = book();
    let peer = challenged(&mut book, Link::Relayed, secs(0));
    let failed = |book: &Book| {
        let status = status(book, peer);
        assert_eq!(status.no_direct_link, status.failed_punches > 0);
        status.failed_punches
    };
    book.punch_failing(peer);
    assert_eq!(book.punch_failed(peer, secs(1)), []);
    assert_eq!(book.tick(secs(100)), []);
    assert_eq!(failed(&book), 0);
    // From then on it has as long as any other.
    book.answer(peer, Outcome::Proof(true), secs(100));
    // Said again with each challenge.
    book.proven(peer, secs(120));
    assert_eq!(book.tick(secs(129)), []);
    assert_eq!(failed(&book), 0);
    assert_eq!(book.tick(secs(130)).len(), 1);
    assert_eq!(failed(&book), 1);

    // Nor does it when the proof is good no more: the peer has left the other network.
    let peer = challenged(&mut book, Link::Relayed, secs(200));
    book.proven(peer, secs(200));
    book.retain_proven(|_| false);
    assert_eq!(book.tick(secs(300)), []);
    book.link_down(peer, Link::Relayed, secs(300));
    assert_eq!(status(&book, peer).failed_punches, 0);
    // A proof is for as long as they are connected.
    book.link_up(peer, Link::Relayed, secs(301));
    book.proven(peer, secs(301));
    book.link_down(peer, Link::Relayed, secs(302));
    book.link_up(peer, Link::Relayed, secs(310));
    assert_eq!(book.punch_failed(peer, secs(311)), []);
    assert_eq!(status(&book, peer).failed_punches, 0);
}

/// Else two members between which no direct path exists would never prove anything to each other.
#[test]
fn a_punch_that_fails_at_once_leaves_time_for_the_proofs() {
    let mut book = book();
    let peer = challenged(&mut book, Link::Relayed, secs(0));
    // It has sent a right challenge itself.
    book.challenged_by(peer, secs(0));
    assert_eq!(book.punch_failed(peer, secs(0)), []);
    book.answer(peer, Outcome::Proof(true), secs(1));
    // The other end has yet to get its proof.
    assert_eq!(tick(&mut book, secs(4)), []);
    let link = Link::Relayed;
    assert_eq!(tick(&mut book, secs(5)), [Close { peer, link }]);
    assert_eq!(tick(&mut book, secs(6)), []);
    assert_eq!(status(&book, peer).failed_punches, 1);

    // Unless a direct link comes, from the LAN dial for example.
    let peer = verified(&mut book, Link::Relayed, secs(10));
    book.punch_failed(peer, secs(10));
    book.link_up(peer, LAN, secs(11));
    assert_eq!(tick(&mut book, secs(15)), []);
    assert_eq!(status(&book, peer).failed_punches, 0);
    assert_eq!(tick(&mut book, secs(16)), [Close { peer, link }]);
    // And a new relayed link has a punch of its own.
    let peer = verified(&mut book, Link::Relayed, secs(20));
    book.punch_failed(peer, secs(20));
    book.link_up(peer, Link::Relayed, secs(21));
    assert_eq!(tick(&mut book, secs(50)), []);
    assert_eq!(tick(&mut book, secs(51)).len(), 1);
    assert_eq!(status(&book, peer).failed_punches, 2);
}

/// The library reports the failure of a punch to one end only.
#[test]
fn a_punch_that_the_other_end_gave_up_counts() {
    for (failing, relayed_links, failed) in [(true, 1, 1), (false, 1, 0), (true, 2, 1)] {
        let mut book = book();
        let peer = verified(&mut book, Link::Relayed, secs(0));
        for _ in 1..relayed_links {
            book.link_up(peer, Link::Relayed, secs(0));
        }
        if failing {
            book.punch_failing(peer);
        }
        for _ in 0..relayed_links {
            book.link_down(peer, Link::Relayed, secs(9));
        }
        assert_eq!(status(&book, peer).failed_punches, failed);
    }
    // Not twice.
    let mut book = book();
    let peer = verified(&mut book, Link::Relayed, secs(0));
    book.punch_failing(peer);
    book.punch_failed(peer, secs(9));
    book.link_down(peer, Link::Relayed, secs(9));
    assert_eq!(status(&book, peer).failed_punches, 1);
    // Not when a direct link was made after all.
    let peer = verified(&mut book, Link::Relayed, secs(0));
    book.punch_failing(peer);
    book.link_up(peer, DIRECT, secs(1));
    book.link_down(peer, Link::Relayed, secs(9));
    assert_eq!(status(&book, peer).failed_punches, 0);
}

#[test]
fn relayed_for_thirty_seconds_is_a_failed_punch() {
    let mut book = book();
    let peer = verified(&mut book, Link::Relayed, secs(0));
    let close = Close {
        peer,
        link: Link::Relayed,
    };
    assert_eq!(book.tick(secs(29)), []);
    assert_eq!(book.tick(secs(30)), [close]);
    assert_eq!(status(&book, peer).failed_punches, 1);
    assert_eq!(book.tick(secs(31)), []);
    assert_eq!(status(&book, peer).failed_punches, 1);
    // A new relayed link has its own 30 s, even if it comes before the old one is down.
    book.link_up(peer, Link::Relayed, secs(32));
    book.link_down(peer, Link::Relayed, secs(33));
    assert_eq!(book.tick(secs(61)), []);
    assert_eq!(book.tick(secs(62)).len(), 1);
    assert_eq!(status(&book, peer).failed_punches, 2);
}

#[test]
fn a_link_that_was_not_closed_counts_again() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    book.link_up(peer, LAN, secs(10));
    let link = DIRECT;
    assert_eq!(tick(&mut book, secs(15)), [Close { peer, link }]);
    assert_eq!(book.link_down(peer, LAN, secs(20)), []);
    book.stays(peer, link, secs(20));
    assert_eq!(tick(&mut book, secs(1000)), []);
    assert_eq!(status(&book, peer).link, DIRECT);
    // It is closed again for the next better one.
    book.link_up(peer, LAN, secs(1000));
    assert_eq!(tick(&mut book, secs(1005)), [Close { peer, link }]);
    // Of others it knows nothing.
    book.stays(PeerId::random(), link, secs(1005));
}

#[test]
fn relay_left_alone_by_a_direct_link_has_thirty_seconds() {
    let mut book = book();
    let peer = verified(&mut book, Link::Relayed, secs(0));
    book.link_up(peer, DIRECT, secs(28));
    book.link_down(peer, DIRECT, secs(31));
    assert_eq!(book.tick(secs(60)), []);
    assert_eq!(book.tick(secs(61)).len(), 1);
}

#[test]
fn caps() {
    let mut book = book();
    let rejects: Vec<_> = (0..65)
        .map(|i| rejected(&mut book, DIRECT, secs(i)))
        .collect();
    assert!(!knows(&book, rejects[0]));
    assert!(rejects[1..].iter().all(|peer| knows(&book, *peer)));

    let now = secs(100);
    let members: Vec<_> = (0..64).map(|_| verified(&mut book, LAN, now)).collect();
    let late = PeerId::random();
    book.link_up(late, LAN, now);
    assert_eq!(book.found(late, false, now), []);
    assert_eq!(book.challenged_by(late, now), []);
    assert_eq!(book.link_up(late, DIRECT, now), []);
    assert_eq!(book.tick(now), []);
    assert_eq!(state(&book, late), MemberState::Connecting);
    // A place comes free.
    book.link_down(members[0], LAN, now);
    assert_eq!(book.tick(now), [Challenge(late)]);
}

#[test]
fn rejected_most_recently_outlives_rejected_first() {
    let mut book = book();
    let rejects: Vec<_> = (0..64)
        .map(|i| rejected(&mut book, DIRECT, secs(i)))
        .collect();
    // The first one is rejected again, which makes the second the oldest.
    book.challenged_by(rejects[0], secs(70));
    book.answer(rejects[0], Outcome::Proof(false), secs(71));
    rejected(&mut book, DIRECT, secs(72));
    assert!(knows(&book, rejects[0]));
    assert!(!knows(&book, rejects[1]));
}

#[test]
fn a_right_proof_with_no_place_left_waits() {
    let mut book = book();
    let now = secs(0);
    let late = challenged(&mut book, LAN, now);
    let barred = rejected(&mut book, LAN, now);
    assert_eq!(book.challenged_by(barred, now), [Challenge(barred)]);
    for _ in 0..64 {
        verified(&mut book, LAN, now);
    }
    for peer in [late, barred] {
        assert_eq!(book.answer(peer, Outcome::Proof(true), now), []);
        assert_eq!(state(&book, peer), MemberState::Connecting);
    }
    assert_eq!(book.tick(secs(1)), []);
}

#[test]
fn unproven_peers_are_bounded() {
    let mut book = book();
    let found: Vec<_> = (0..64).map(|_| PeerId::random()).collect();
    for (i, peer) in found.iter().enumerate() {
        assert_eq!(book.found(*peer, false, secs(i as u64)), [Dial(*peer)]);
    }
    let late = PeerId::random();
    assert_eq!(book.found(late, false, secs(100)), []);
    assert!(!knows(&book, late));
    // One that asks itself, and so holds the code, takes the place of one that has failed.
    dial_fails(&mut book, found[1], secs(100));
    book.link_up(late, DIRECT, secs(100));
    assert_eq!(book.challenged_by(late, secs(100)), [Challenge(late)]);
    assert_eq!(book.members().len(), 64);
    assert!(!knows(&book, found[1]));
    // If nobody has, there is still a place for it, up to 128 in all.
    for _ in 64..128 {
        let peer = PeerId::random();
        assert_eq!(book.challenged_by(peer, secs(101)), [Dial(peer)]);
    }
    assert_eq!(book.members().len(), 128);
    assert_eq!(book.challenged_by(found[1], secs(102)), []);
    assert_eq!(book.members().len(), 128);
}

/// Else whoever is new here would cost a friend whose machine is off its place in the list.
#[test]
fn neither_a_right_challenge_nor_a_loss_pushes_out_a_member_that_is_away() {
    let mut book = book();
    let away: Vec<_> = (0..64)
        .map(|_| verified(&mut book, DIRECT, secs(0)))
        .collect();
    for peer in &away {
        book.link_down(*peer, DIRECT, secs(1));
        let now = fail_dials(&mut book, *peer, 1, secs(1));
        assert_eq!(now, secs(1));
    }
    let new: Vec<_> = (0..2).map(|_| PeerId::random()).collect();
    for peer in &new {
        book.link_up(*peer, DIRECT, secs(2));
        assert_eq!(book.challenged_by(*peer, secs(2)), [Challenge(*peer)]);
        book.answer(*peer, Outcome::Proof(true), secs(2));
        assert!(book.is_verified(peer));
    }
    book.link_down(new[0], DIRECT, secs(3));
    for peer in away.iter().chain(&new[..1]) {
        assert_eq!(state(&book, *peer), MemberState::Unreachable);
    }
}

/// As one that a lookup has named, but it is not lost as one that nobody knew.
#[test]
fn a_remembered_friend_is_dialled_at_once_and_has_to_prove_itself() {
    let mut book = book();
    let (friend, asked) = (PeerId::random(), PeerId::random());
    assert_eq!(book.remembered(friend, secs(0)), [Dial(friend)]);
    assert_eq!(state(&book, friend), MemberState::Connecting);
    dial_fails(&mut book, friend, secs(1));
    assert_eq!(state(&book, friend), MemberState::Unreachable);
    // The usual schedule, and the usual end of it.
    assert_eq!(book.tick(secs(30)), []);
    assert_eq!(book.found(friend, true, secs(30)), [Dial(friend)]);
    assert_eq!(book.link_up(friend, DIRECT, secs(31)), [Challenge(friend)]);
    assert!(!book.is_verified(&friend));
    book.link_down(friend, DIRECT, secs(32));
    assert_eq!(state(&book, friend), MemberState::Unreachable);
    // One that is connected already is asked.
    book.link_up(asked, DIRECT, secs(33));
    assert_eq!(book.remembered(asked, secs(33)), [Challenge(asked)]);
    book.answer(asked, Outcome::Proof(true), secs(33));
    assert!(book.is_verified(&asked));
    // This node itself is no friend.
    assert_eq!(book.remembered(book.me, secs(34)), []);
    assert_eq!(book.members().len(), 2);
}

#[test]
fn strangers_push_no_remembered_friend_out_and_it_takes_no_place_of_theirs() {
    let mut book = book();
    let friends: Vec<_> = (0..64).map(|_| PeerId::random()).collect();
    for friend in &friends {
        assert_eq!(book.remembered(*friend, secs(0)), [Dial(*friend)]);
        dial_fails(&mut book, *friend, secs(0));
    }
    // There are never more of them.
    assert_eq!(book.remembered(PeerId::random(), secs(0)), []);
    assert_eq!(book.members().len(), 64);
    // Named by lookups, then such that ask by themselves, and all fail.
    for count in 1..=200 {
        let stranger = PeerId::random();
        book.found(stranger, false, secs(count));
        dial_fails(&mut book, stranger, secs(count));
        assert_eq!(book.members().len(), 64 + count.min(64) as usize);
    }
    for count in 1..=200 {
        let stranger = PeerId::random();
        book.link_up(stranger, DIRECT, secs(200 + count));
        book.challenged_by(stranger, secs(200 + count));
        assert!(knows(&book, stranger) || count > 64);
    }
    assert!(friends.iter().all(|friend| knows(&book, *friend)));
    assert!(book.members().len() <= 64 + 128);
}

#[test]
fn a_remembered_friend_that_is_no_member_is_one_no_more() {
    let mut book = book();
    let friends: Vec<_> = (0..64).map(|_| PeerId::random()).collect();
    for friend in &friends {
        book.remembered(*friend, secs(0));
    }
    book.link_up(friends[0], DIRECT, secs(1));
    book.answer(friends[0], Outcome::NotMember, secs(1));
    assert_eq!(
        state(&book, friends[0]),
        MemberState::Rejected(Rejection::NotMember)
    );
    book.left(friends[1]);
    assert!(!knows(&book, friends[1]));
    // Both places are free.
    for _ in 0..2 {
        let other = PeerId::random();
        assert_eq!(book.remembered(other, secs(2)), [Dial(other)]);
    }
    assert_eq!(book.remembered(PeerId::random(), secs(2)), []);
}

/// Fails the dial under way to `peer`, then each retry, `times` in all. Returns when it ended.
fn fail_dials(book: &mut Book, peer: PeerId, times: u32, mut now: Duration) -> Duration {
    for left in (0..times).rev() {
        dial_fails(book, peer, now);
        if left > 0 {
            now += secs(1800);
            assert!(book.tick(now).contains(&Dial(peer)));
        }
    }
    now
}

fn find(book: &mut Book, count: u64) -> Vec<PeerId> {
    let peers: Vec<_> = (0..count).map(|_| PeerId::random()).collect();
    for (i, peer) in peers.iter().enumerate() {
        assert_eq!(book.found(*peer, false, secs(i as u64)), [Dial(*peer)]);
    }
    peers
}

#[test]
fn found_at_the_cap_evicts_the_entry_that_failed_most() {
    let mut book = book();
    let peers = find(&mut book, 64);
    let now = fail_dials(&mut book, peers[40], 3, secs(100));
    fail_dials(&mut book, peers[20], 1, now);
    let new = PeerId::random();
    assert_eq!(book.found(new, false, now), [Dial(new)]);
    assert!(knows(&book, new));
    for peer in &peers {
        assert_eq!(knows(&book, *peer), *peer != peers[40]);
    }
}

#[test]
fn found_at_the_cap_evicts_the_one_found_first_of_equals() {
    let mut book = book();
    let peers = find(&mut book, 64);
    // The one found later failed first.
    dial_fails(&mut book, peers[9], secs(100));
    dial_fails(&mut book, peers[5], secs(101));
    book.found(PeerId::random(), false, secs(102));
    assert!(!knows(&book, peers[5]));
    assert!(knows(&book, peers[9]));
}

#[test]
fn found_at_the_cap_keeps_entries_that_never_failed() {
    let mut book = book();
    let peers = find(&mut book, 64);
    // Dialled, or challenged with the link still up: nothing has failed yet.
    assert_eq!(
        book.link_up(peers[1], DIRECT, secs(100)),
        [Challenge(peers[1])]
    );
    let before = book.members();
    let new = PeerId::random();
    assert_eq!(book.found(new, false, secs(101)), []);
    assert_eq!(book.members(), before);
    // A failed dial is not made good by a link, but a link up protects.
    dial_fails(&mut book, peers[0], secs(102));
    book.link_up(peers[0], DIRECT, secs(103));
    assert_eq!(book.found(new, false, secs(103)), []);
    assert!(knows(&book, peers[0]));
    book.link_down(peers[0], DIRECT, secs(104));
    assert_eq!(book.found(new, false, secs(104)), [Dial(new)]);
    assert!(!knows(&book, peers[0]));
}

#[test]
fn found_at_the_cap_admits_past_peers_that_connect_and_never_answer() {
    let mut book = book();
    let peers = find(&mut book, 64);
    for peer in &peers {
        assert_eq!(book.link_up(*peer, DIRECT, secs(100)), [Challenge(*peer)]);
        assert_eq!(book.answer(*peer, Outcome::NoAnswer, secs(110)), []);
        assert_eq!(book.link_down(*peer, DIRECT, secs(120)), []);
    }
    let new = PeerId::random();
    assert_eq!(book.found(new, false, secs(121)), [Dial(new)]);
    assert!(knows(&book, new));
    assert!(!knows(&book, peers[0]), "the one found first");
    assert_eq!(book.members().len(), 64);
}

/// The link and the challenge on it end together, and the node may report either first.
#[test]
fn a_link_lost_under_a_challenge_is_one_attempt_in_either_order() {
    for link_first in [false, true] {
        let mut book = book();
        let peers = find(&mut book, 64);
        let now = fail_dials(&mut book, peers[40], 2, secs(100));
        book.link_up(peers[3], DIRECT, now);
        if link_first {
            book.link_down(peers[3], DIRECT, now);
            book.answer(peers[3], Outcome::NoAnswer, now);
        } else {
            book.answer(peers[3], Outcome::NoAnswer, now);
            book.link_down(peers[3], DIRECT, now);
        }
        // Two failures go before one, so it counted at most once; and it did count.
        book.found(PeerId::random(), false, now);
        assert!(!knows(&book, peers[40]) && knows(&book, peers[3]));
        book.found(PeerId::random(), false, now);
        assert!(!knows(&book, peers[3]));
    }
}

#[test]
fn only_a_right_proof_clears_the_failed_attempts() {
    let mut book = book();
    let peers = find(&mut book, 64);
    dial_fails(&mut book, peers[0], secs(100));
    book.link_up(peers[0], DIRECT, secs(101));
    // It comes just after the link went, so it does not verify, but it is right.
    book.link_down(peers[0], DIRECT, secs(102));
    book.answer(peers[0], Outcome::Proof(true), secs(102));
    assert!(!book.is_verified(&peers[0]));
    assert_eq!(book.found(PeerId::random(), false, secs(103)), []);
    assert!(knows(&book, peers[0]));
}

#[test]
fn found_at_the_cap_never_evicts_a_lost_member() {
    let mut book = book();
    let lost = verified(&mut book, DIRECT, secs(0));
    let peers = find(&mut book, 63);
    book.link_down(lost, DIRECT, secs(100));
    assert!(book.tick(secs(130)).contains(&Dial(lost)));
    let now = fail_dials(&mut book, lost, 5, secs(130));
    fail_dials(&mut book, peers[7], 1, now);
    let new = PeerId::random();
    assert_eq!(book.found(new, false, now), [Dial(new)]);
    assert!(knows(&book, lost));
    assert!(!knows(&book, peers[7]));
    // With only the lost member left to fail, nobody gives way.
    assert_eq!(book.found(PeerId::random(), false, now), []);
    assert_eq!(state(&book, lost), MemberState::Unreachable);
}

#[test]
fn a_member_verified_before_its_rejection_is_still_a_lost_member() {
    let mut book = book();
    let lost = verified(&mut book, DIRECT, secs(0));
    book.answer(lost, Outcome::NotMember, secs(1));
    assert_eq!(book.tick(secs(1 + HOUR)), [Challenge(lost)]);
    book.link_down(lost, DIRECT, secs(2 + HOUR));
    find(&mut book, 63);
    let now = secs(40 + HOUR);
    assert!(book.tick(now).contains(&Dial(lost)));
    dial_fails(&mut book, lost, now);
    assert_eq!(book.found(PeerId::random(), false, now), []);
    assert!(knows(&book, lost));
}

#[test]
fn rejection_over_at_the_cap_takes_a_place_as_a_found_peer_does() {
    for one_failed in [false, true] {
        let mut book = book();
        let peer = rejected(&mut book, DIRECT, secs(0));
        let peers = find(&mut book, 64);
        if one_failed {
            dial_fails(&mut book, peers[3], secs(HOUR));
        }
        let expected = if one_failed {
            vec![Challenge(peer)]
        } else {
            vec![]
        };
        assert_eq!(book.found(peer, false, secs(HOUR)), expected);
        assert_eq!(knows(&book, peer), one_failed);
        assert_eq!(knows(&book, peers[3]), !one_failed);
        assert_eq!(book.members().len(), 64);
    }
}

#[test]
fn a_rejecting_answer_ends_verification() {
    let mut book = book();
    let peer = verified(&mut book, DIRECT, secs(0));
    assert_eq!(
        book.answer(peer, Outcome::NoAnswer, secs(1)),
        [],
        "silence does not"
    );
    assert!(book.is_verified(&peer));
    assert_eq!(book.answer(peer, Outcome::NotMember, secs(2)), [LookupNow]);
    assert!(!book.is_verified(&peer));
}

#[test]
fn who_leaves_is_forgotten_whatever_was_going_on() {
    let mut book = book();
    let member = verified(&mut book, DIRECT, secs(0));
    let asked = challenged(&mut book, DIRECT, secs(0));
    let dialled = PeerId::random();
    assert_eq!(book.found(dialled, false, secs(0)), [Dial(dialled)]);
    let lost = verified(&mut book, DIRECT, secs(0));
    book.link_down(lost, DIRECT, secs(0));
    for peer in [member, asked, dialled, lost] {
        book.left(peer);
        assert!(!knows(&book, peer));
    }
    // Nothing that was under way brings it back, and nothing is left to do.
    for peer in [member, asked, dialled, lost] {
        assert_eq!(book.answer(peer, Outcome::Proof(true), secs(1)), []);
        dial_fails(&mut book, peer, secs(1));
        assert_eq!(book.tick(secs(HOUR)), []);
    }
    assert_eq!(book.members(), []);
    // It is still connected. If it joins again it says so, and is asked at once.
    assert_eq!(book.challenged_by(member, secs(HOUR)), [Challenge(member)]);
}

/// Else it could have itself asked more often than once a minute.
#[test]
fn a_rejected_peer_that_leaves_stays_rejected() {
    let mut book = book();
    let peer = rejected(&mut book, DIRECT, secs(0));
    let before = status(&book, peer);
    assert_eq!(book.challenged_by(peer, secs(1)), [Challenge(peer)]);
    book.answer(peer, Outcome::Proof(false), secs(1));
    book.left(peer);
    assert_eq!(status(&book, peer), before);
    assert_eq!(book.challenged_by(peer, secs(2)), []);
}

#[test]
fn events_of_unknown_peers_are_ignored() {
    let mut book = book();
    let peer = PeerId::random();
    dial_fails(&mut book, peer, secs(0));
    book.rtt(peer, secs(1));
    book.punch_failing(peer);
    assert_eq!(book.punch_failed(peer, secs(0)), []);
    assert_eq!(book.link_down(peer, DIRECT, secs(0)), []);
    for outcome in [
        Outcome::Proof(true),
        Outcome::Proof(false),
        Outcome::NotMember,
        Outcome::NoAnswer,
    ] {
        assert_eq!(book.answer(peer, outcome, secs(0)), []);
    }
    assert_eq!(book.members(), []);
}

/// Xorshift: the same numbers on every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) % end
    }
}

/// A peer whose id is the same on every run.
fn numbered_peer(n: u64) -> PeerId {
    let mut seed = [0; 32];
    seed[..8].copy_from_slice(&n.to_le_bytes());
    let keys = libp2p::identity::Keypair::ed25519_from_bytes(seed).expect("32 bytes are a key");
    keys.public().to_peer_id()
}

/// What only some of the runs have.
#[derive(Clone, Copy, PartialEq)]
enum Rare {
    Leaves,
    StartsOver,
    /// It is a friend from an earlier run.
    Remembered,
    ComesAndGoes,
}

/// Calls in any order, checked against what a caller can see. Of every 4 answers, about `right`
/// are a right proof. Returns the most members ever verified, rejected, and neither, at one time,
/// and how many gave way to one that was found or that asked.
fn any_order(peers: u64, calls: usize, right: u64, rare: &[Rare]) -> ([usize; 3], usize) {
    let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15);
    let peers: Vec<_> = (0..peers).map(numbered_peer).collect();
    let mut book = Book::new(peers[0]);
    let mut open: BTreeMap<(PeerId, Link), u32> = BTreeMap::new();
    let mut newest: BTreeMap<(PeerId, Link), Duration> = BTreeMap::new();
    let mut heard: BTreeMap<(PeerId, Link), Duration> = BTreeMap::new();
    let mut now = secs(0);
    let mut most = [0; 3];
    let mut evicted = 0;
    let remembered = 64 * usize::from(rare == [Rare::Remembered]);
    // Those in the book now that were verified at any time since they entered it.
    let mut ever_verified: Vec<PeerId> = Vec::new();
    // Those that may have failed an attempt since their last right proof.
    let mut failed: BTreeSet<PeerId> = BTreeSet::new();
    for call in 0..calls {
        now += match numbers.below(1000) {
            0 => secs(HOUR),
            n => Duration::from_millis(n * 2),
        };
        let peer = peers[numbers.below(peers.len() as u64) as usize];
        let link = [Link::Relayed, DIRECT, LAN, Link::None][numbers.below(4) as usize];
        let before = book.members();
        let kind = numbers.below(17 + rare.len() as u64);
        let rare = kind.checked_sub(17).map(|n| rare[n as usize]);
        let actions = match kind {
            0 | 1 => book.found(peer, kind == 1, now),
            2..=4 => {
                if link != Link::None {
                    *open.entry((peer, link)).or_default() += 1;
                    newest.insert((peer, link), now);
                }
                book.link_up(peer, link, now)
            }
            5 | 6 => {
                if let Some(count) = open.get_mut(&(peer, link)) {
                    *count -= 1;
                    if *count == 0 {
                        open.remove(&(peer, link));
                        heard.remove(&(peer, link));
                    }
                }
                failed.insert(peer);
                book.link_down(peer, link, now)
            }
            7 => {
                failed.insert(peer);
                dial_fails(&mut book, peer, now);
                Vec::new()
            }
            8 => book.challenged_by(peer, now),
            9..=12 => {
                let wrong = [Outcome::Proof(false), Outcome::NotMember, Outcome::NoAnswer];
                let outcome = if numbers.below(4) < right {
                    Outcome::Proof(true)
                } else {
                    wrong[numbers.below(3) as usize]
                };
                if outcome == Outcome::Proof(true) {
                    failed.remove(&peer);
                } else if outcome == Outcome::NoAnswer {
                    failed.insert(peer);
                }
                book.answer(peer, outcome, now)
            }
            13 => book.punch_failed(peer, now),
            14 => {
                book.rtt(peer, secs(1));
                book.heard(peer, link, now);
                heard.insert((peer, link), now);
                Vec::new()
            }
            15 => {
                book.punch_failing(peer);
                Vec::new()
            }
            16 => book.tick(now),
            _ => {
                match rare.expect("one of them") {
                    Rare::Leaves => {
                        book.left(peer);
                        Vec::new()
                    }
                    Rare::StartsOver => {
                        book.start_over(now);
                        Vec::new()
                    }
                    Rare::ComesAndGoes => {
                        book.set_online(link != Link::None, now);
                        Vec::new()
                    }
                    Rare::Remembered => {
                        let is_new = !knows(&book, peer);
                        let actions = book.remembered(peer, now);
                        if is_new && knows(&book, peer) {
                            // It gives way no more than one that was verified here.
                            ever_verified.push(peer);
                        }
                        actions
                    }
                }
            }
        };

        let after = book.members();
        let context = format!("call {call}, kind {kind}: {actions:?}");
        assert!(
            after.is_sorted_by(|a, b| a.peer_id < b.peer_id),
            "{context}"
        );
        assert!(!knows(&book, peers[0]), "{context}");
        let is_open = |peer, link| open.contains_key(&(peer, link));
        let best = |peer| {
            let links = [LAN, DIRECT, Link::Relayed].into_iter();
            links.clone().find(|link| is_open(peer, *link))
        };
        let of =
            |members: &[MemberStatus], peer| members.iter().find(|m| m.peer_id == peer).cloned();
        let mut counts = [0; 3];
        for member in &after {
            let peer = member.peer_id;
            assert_eq!(member.link, best(peer).unwrap_or(Link::None), "{context}");
            assert_eq!(
                book.is_verified(&peer),
                member.state == MemberState::Verified
            );
            let linked = member.link != Link::None;
            match member.state {
                MemberState::Verified => {
                    assert!(linked, "{context}");
                    counts[0] += 1;
                }
                MemberState::Rejected(_) => counts[1] += 1,
                MemberState::Unreachable => {
                    assert!(!linked, "{context}");
                    counts[2] += 1;
                }
                MemberState::Connecting => counts[2] += 1,
            }
        }
        // To the 128 that may enter come those that were verified, and those that were rejected and
        // whose right proof found no place left. And the friends that are remembered.
        for ((most, count), limit) in most.iter_mut().zip(counts).zip([64, 64, 256 + remembered]) {
            assert!(count <= limit, "{context}");
            *most = count.max(*most);
        }

        // Found, lost or asking.
        if matches!(kind, 0 | 1 | 5 | 6 | 8) {
            // Another peer leaves only to make room, and only if it failed and was never a member.
            let gone = before
                .iter()
                .filter(|m| m.peer_id != peer && !knows(&book, m.peer_id));
            let gone: Vec<_> = gone.collect();
            // Whoever is lost was there before, and needs no room.
            let most_gone = usize::from(!matches!(kind, 5 | 6));
            assert!(gone.len() <= most_gone, "{context}");
            for member in gone {
                assert!(failed.contains(&member.peer_id), "{context}");
                assert_eq!(member.link, Link::None, "{context}");
                assert!(!ever_verified.contains(&member.peer_id), "{context}");
                assert!(knows(&book, peer), "{context}");
                evicted += 1;
            }
        }
        failed.retain(|peer| knows(&book, *peer));
        ever_verified.retain(|peer| knows(&book, *peer));
        for member in &after {
            if member.state == MemberState::Verified && !ever_verified.contains(&member.peer_id) {
                ever_verified.push(member.peer_id);
            }
        }

        // One that leaves is not looked for.
        let had_verified =
            before.iter().any(|m| m.state == MemberState::Verified) && rare != Some(Rare::Leaves);
        let lookups = actions.iter().filter(|a| **a == LookupNow).count();
        assert_eq!(
            lookups,
            usize::from(had_verified && counts[0] == 0),
            "{context}"
        );
        for (i, action) in actions.iter().enumerate() {
            assert!(!actions[..i].contains(action), "twice: {context}");
            match *action {
                Dial(peer) => assert_eq!(best(peer), None, "{context}"),
                Challenge(peer) => assert!(best(peer).is_some(), "{context}"),
                Close { peer, link } => {
                    assert!(is_open(peer, link), "{context}");
                    let punches = of(&after, peer).map(|m| m.failed_punches);
                    let failed_punch = link == Link::Relayed && punches > Some(0);
                    let came_up = newest[&(peer, link)];
                    let mut better = [LAN, DIRECT].into_iter().filter(|better| *better > link);
                    let answers = better.any(|better| {
                        is_open(peer, better) && heard.get(&(peer, better)) > Some(&came_up)
                    });
                    assert!(answers || failed_punch, "{context}");
                }
                CloseExtra { peer, link } => {
                    assert!(open[&(peer, link)] > 1, "{context}");
                }
                LookupNow => {}
            }
        }
    }
    (most, evicted)
}

#[test]
fn calls_in_any_order() {
    any_order(6, 5_000, 3, &[]);
    any_order(6, 5_000, 3, &[Rare::Leaves]);
    any_order(6, 5_000, 3, &[Rare::StartsOver]);
    any_order(6, 5_000, 3, &[Rare::Remembered]);
    any_order(6, 5_000, 3, &[Rare::ComesAndGoes]);
}

/// Left out of the fast tests, for they take seconds each.
mod slow {
    use super::*;

    #[test]
    fn calls_in_any_order_with_many_peers() {
        let ([verified, _, unproven], evicted) = any_order(300, 5_000, 4, &[]);
        assert_eq!([verified, unproven], [64, 128], "both caps were reached");
        assert!(evicted > 0, "somebody gave way");
        let ([_, rejected, _], _) = any_order(300, 5_000, 0, &[]);
        assert_eq!(rejected, 64, "the cap was reached");
        any_order(300, 5_000, 4, &[Rare::Leaves]);
        any_order(300, 5_000, 4, &[Rare::StartsOver]);
        any_order(300, 5_000, 4, &[Rare::Remembered]);
        any_order(300, 5_000, 4, &[Rare::ComesAndGoes]);
    }
}
