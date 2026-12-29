//! Whoever is invited comes to the inviter by what the invitation says.

use super::joining::{FIND, id_of, join, member, wait_for};
use super::*;
use crate::{Friend, NetworkId, Rejection, Way};

const NOT_MEMBER: MemberState = MemberState::Rejected(Rejection::NotMember);

/// A node that can be reached through its relays alone, as most can.
fn hidden(net: &TestNet) -> Handle {
    let mut options = options(net.bootstrap());
    options.test.allow_loopback = false;
    options.test.relays_on_loopback = true;
    start(options).unwrap()
}

/// As it comes to somebody else: as text.
#[track_caller]
fn way_to(node: &Handle, relays: usize) -> Way {
    let has_all = |way: Way| way.addrs.len() == relays;
    wait_until(node, secs(30), "a way", |_| node.way().is_some_and(has_all));
    let way = node.way().expect("it was there").to_string();
    way.parse().expect("it is one")
}

/// Joins as whoever was sent an invitation that says `way`.
#[track_caller]
fn invited(net: &TestNet, code: &InviteCode, way: Way) -> Handle {
    let node = hidden(net);
    node.join(code.clone(), vec![Friend::from(way)]);
    // It does nothing for a network that is joined.
    join(&node, code);
    node
}

/// Whether `node` ever had `peer` in its memory of the network while it was not verified there.
fn remembered_too_early(node: &Handle, id: NetworkId, peer: PeerId) -> bool {
    let has_proven = |status: &Status| {
        let member = member(status, id, peer);
        member.is_some_and(|member| member.state == MemberState::Verified)
    };
    let log = node.log().into_iter();
    let before = log.take_while(|(status, ..)| {
        !status.networks.iter().any(|network| network.id == id) || !has_proven(status)
    });
    before
        .into_iter()
        .any(|(_, memory, _)| knows(&memory, id, peer))
}

fn knows(memory: &Memory, id: NetworkId, peer: PeerId) -> bool {
    let mut friends = memory.networks.get(&id).into_iter().flatten();
    friends.any(|friend| friend.peer_id == peer)
}

#[test]
fn a_node_says_where_it_is_while_it_is_online() {
    let mut net = TestNet::start(1);
    let node = hidden(&net);
    let way = way_to(&node, 1);
    assert!(way.peer == id_of(&node));
    // Its place at the relay, without its own id. The relay names more of its own addresses, on
    // which nobody has reached it.
    let is_own = |addr: Multiaddr| {
        let mut parts: Vec<_> = addr.iter().collect();
        parts.pop_if(|part| *part == Protocol::P2p(way.peer));
        is_relayed(&addr) && parts.into_iter().collect::<Multiaddr>() == way.addrs[0]
    };
    // The library tells of the place first, and then that it listens there.
    let begun = Instant::now();
    while !node.listeners().into_iter().any(is_own) {
        assert!(begun.elapsed() < secs(10), "it listens elsewhere");
        thread::sleep(Duration::from_millis(20));
    }
    // Nobody finds it in what is printed, whole or in parts.
    let printed = format!("{node:?} {:#?}", node.status());
    assert!(!printed.contains(&way.to_string()) && !printed.contains("p2p-circuit"));

    net.stop(0);
    wait_until(&node, secs(60), "no way", |_| node.way().is_none());
    net.restart(0);
    wait_until(&node, secs(90), "a way again", |_| node.way().is_some());
    node.stop();
    assert!(node.way().is_none());
}

#[test]
fn whoever_is_invited_meets_the_inviter_while_no_server_knows_the_key() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let anna = hidden(&net);
    join(&anna, &code);
    let way = way_to(&anna, 2);
    net.forget_announcements();
    let ben = invited(&net, &code, way);
    wait_for(&ben, FIND, id, id_of(&anna), MemberState::Verified);
    wait_for(&anna, FIND, id, id_of(&ben), MemberState::Verified);
    let found = |status: &Status| {
        let networks = status.networks.iter();
        let mut found = networks.filter_map(|network| network.looked_up);
        found.any(|lookup| lookup.machines > 0)
    };
    for node in [&anna, &ben] {
        assert!(!node.log().iter().any(|(status, ..)| found(status)));
    }
    // From here on it is a friend like any other.
    assert!(!remembered_too_early(&ben, id, id_of(&anna)));
    wait_until(&ben, secs(10), "a friend", |_| {
        knows(&ben.memory(), id, id_of(&anna))
    });
}

#[test]
fn whom_an_invitation_names_is_never_remembered_if_it_is_no_member() {
    let net = TestNet::start(2);
    let code = InviteCode::generate();
    let id = code.network_id();
    let stranger = hidden(&net);
    let way = way_to(&stranger, 2);
    let invited = invited(&net, &code, way);
    wait_for(&invited, FIND, id, id_of(&stranger), NOT_MEMBER);
    assert!(!remembered_too_early(&invited, id, id_of(&stranger)));
    assert!(!knows(&invited.shutdown(), id, id_of(&stranger)));
}
