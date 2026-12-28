//! Whom an invitation names, and where: it is treated as a friend, but for what is remembered.

use super::*;
use crate::Way;
use crate::memory::Friend;

fn relayed(n: usize) -> Multiaddr {
    let text = format!("{}/p2p/{RELAY}/p2p-circuit", public(n));
    text.parse().unwrap()
}

/// `inviter` as it comes out of an invitation.
fn invites(inviter: PeerId, addrs: &[Multiaddr]) -> Friend {
    let way = Way::new(inviter, addrs.iter().cloned()).unwrap();
    Friend::from(way.to_string().parse::<Way>().unwrap())
}

/// Of a kind that a way can name.
fn anybody() -> PeerId {
    crate::Identity::throwaway().peer_id()
}

impl Bench {
    fn invited_by(&mut self, friends: &[Friend]) -> InviteCode {
        let code = InviteCode::generate();
        let joined = self.networks.join(code.keys(), friends.to_vec(), self.now);
        assert!(joined.is_some());
        code
    }

    fn remembers(&self, code: &InviteCode) -> Vec<Friend> {
        let friends = self.networks.friends();
        friends.get(&code.network_id()).cloned().unwrap_or_default()
    }
}

#[test]
fn an_inviter_is_dialled_at_once_and_remembered_only_once_it_has_proven_itself() {
    let mut bench = Bench::new();
    let anna = anybody();
    let code = bench.invited_by(&[invites(anna, &[relayed(1), public(2)])]);
    assert_eq!(bench.todo(), [Dial(anna, vec![relayed(1), public(2)])]);
    assert_eq!(bench.state(&code, anna), Some(MemberState::Connecting));
    assert!(
        bench.networks.has_friends_news(),
        "there is one more network"
    );
    // Neither a lookup nor a connection makes it a friend.
    bench.found_at(&code, anna, &[(public(3), AT)]);
    bench.connect(anna, QUIC);
    assert!(bench.remembers(&code).is_empty());
    assert!(!bench.networks.has_friends_news());
    let request = bench.send(&code, anna);
    bench.answer(request, bench.proof(&code, anna));
    assert_eq!(bench.state(&code, anna), Some(MemberState::Verified));
    let friends = bench.remembers(&code);
    assert!(friends.len() == 1 && friends[0].peer_id == anna);
    let kept: Vec<_> = friends[0]
        .said
        .iter()
        .map(|(addr, _)| addr.clone())
        .collect();
    assert!(kept == [public(3), relayed(1), public(2)]);
    assert!(friends[0].last_met == bench.at);
    assert!(bench.networks.has_friends_news());
}

#[test]
fn an_inviter_that_is_no_member_is_never_remembered() {
    for answer in [Some(Answer::NotMember), Some(Answer::Proof([9; 32])), None] {
        let mut bench = Bench::new();
        let anna = anybody();
        let code = bench.invited_by(&[invites(anna, &[public(1)])]);
        bench.todo();
        bench.networks.has_friends_news();
        bench.connect(anna, QUIC);
        let request = bench.send(&code, anna);
        bench.answer(request, answer);
        assert!(bench.remembers(&code).is_empty());
        assert!(!bench.networks.has_friends_news());
    }
}

/// Whoever writes an invitation could else have this machine dial into its own home.
#[test]
fn a_way_to_the_home_network_or_to_this_machine_is_left_out() {
    let mut bench = Bench::of(anybody());
    let at_home = addrs(&[
        "/ip4/192.168.1.2/tcp/1".into(),
        "/ip4/127.0.0.1/tcp/1".into(),
        format!("/ip4/10.0.0.1/udp/1/quic-v1/p2p/{RELAY}/p2p-circuit"),
    ]);
    let nobody = anybody();
    let me = bench.networks.me;
    let code = bench.invited_by(&[invites(nobody, &at_home), invites(me, &[public(1)])]);
    assert_eq!(bench.todo(), []);
    for peer in [nobody, me] {
        assert_eq!(bench.state(&code, peer), None);
    }
    // Of several the others count.
    let mixed = [at_home[0].clone(), public(2), at_home[2].clone()];
    let anna = anybody();
    bench.invited_by(&[invites(anna, &mixed)]);
    assert_eq!(bench.todo(), [Dial(anna, vec![public(2)])]);
}

#[test]
fn whatever_a_lookup_says_later_is_news_beside_a_way() {
    const DAY: Minutes = 24 * 60;
    // However old, and also if one of the two clocks is wrong.
    for at in [AT - 80 * DAY, AT + 2 * DAY, AT + 365 * DAY] {
        let mut bench = Bench::new();
        let anna = anybody();
        let code = bench.invited_by(&[invites(anna, &[public(1)])]);
        assert_eq!(bench.todo(), [Dial(anna, vec![public(1)])]);
        bench.networks.dialled(anna, None, bench.now);
        assert_eq!(bench.state(&code, anna), Some(MemberState::Unreachable));
        bench.found_at(&code, anna, &[(public(2), at)]);
        assert_eq!(bench.todo(), [Dial(anna, vec![public(2), public(1)])]);
    }
}

#[test]
fn a_friend_that_invites_again_stays_one() {
    let mut bench = Bench::new();
    let anna = anybody();
    let last_met = bench.at - secs(24 * 3600);
    let known = Friend::new(anna, last_met, vec![(public(1), AT)], None);
    let code = bench.invited_by(&[invites(anna, &[public(2)]), known.clone()]);
    assert_eq!(bench.todo(), [Dial(anna, vec![public(1), public(2)])]);
    assert!(bench.remembers(&code) == [known]);
}

#[test]
fn an_invitation_to_a_network_that_is_joined_already_changes_nothing() {
    let mut bench = Bench::new();
    let code = bench.join();
    let friends = vec![invites(anybody(), &[public(1)])];
    let joined = bench.networks.join(code.keys(), friends, bench.now);
    assert!(joined.is_none());
    assert_eq!(bench.todo(), []);
    assert!(bench.networks.members().is_empty());
}

#[test]
fn a_node_gives_3_addresses_that_everybody_can_dial_relayed_ones_first() {
    let me = anybody();
    let named = |addr: Multiaddr| addr.with(Protocol::P2p(me));
    let own = [
        "/ip4/192.168.1.2/tcp/1".parse().unwrap(),
        public(1),
        "/ip6/fd00::1/tcp/1".parse().unwrap(),
        named(relayed(4)),
        public(2),
        named(relayed(3)),
    ];
    let switches = TestSwitches::default();
    let way = way_to(me, own.iter(), switches).unwrap();
    assert!(way.peer == me);
    assert!(way.addrs == [relayed(3), relayed(4), public(1)]);
    // In whatever order they come, so that it changes only if they do.
    assert!(way_to(me, own.iter().rev(), switches) == Some(way));
    assert!(way_to(me, own[..1].iter(), switches).is_none());
    assert!(way_to(me, [].iter(), switches).is_none());
}
