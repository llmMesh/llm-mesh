//! Nodes that join networks: who they find, what they prove, whom they turn away.

use std::path::Path;

use libp2p::PeerId;

use super::dht::sealed_by;
use super::*;
use crate::keys::{NetworkKeys, Says, hello, hello_matches, proof_matches};
use crate::node::member::{Answer, Challenge, MAX_LEN, Request, wire};
use crate::testnet::stranger::{Manners, Say, Stranger};
use crate::{MemberStatus, NetworkId, NetworkStatus, Rejection};

/// How long two nodes may take from joining to being verified.
pub(super) const FIND: Duration = secs(60);

fn network(status: &Status, id: NetworkId) -> &NetworkStatus {
    let mut networks = status.networks.iter();
    let found = networks.find(|network| network.id == id);
    found.unwrap_or_else(|| panic!("{id} is not joined: {status:#?}"))
}

pub(super) fn member(status: &Status, id: NetworkId, peer: PeerId) -> Option<&MemberStatus> {
    let members = &network(status, id).members;
    members.iter().find(|member| member.peer_id == peer)
}

fn state(status: &Status, id: NetworkId, peer: PeerId) -> Option<MemberState> {
    member(status, id, peer).map(|member| member.state)
}

fn states(status: &Status, id: NetworkId) -> Vec<(PeerId, MemberState)> {
    let members = &network(status, id).members;
    members.iter().map(|m| (m.peer_id, m.state)).collect()
}

fn listed(status: &Status, id: NetworkId) -> Vec<PeerId> {
    let members = &network(status, id).members;
    members.iter().map(|member| member.peer_id).collect()
}

pub(super) fn id_of(node: &Handle) -> PeerId {
    node.status().node.peer_id
}

/// Waits until `node` lists `peer` as `expected`.
#[track_caller]
pub(super) fn wait_for(
    node: &Handle,
    within: Duration,
    id: NetworkId,
    peer: PeerId,
    expected: MemberState,
) {
    let what = format!("{peer} {expected:?}");
    wait_until(node, within, &what, |status| {
        state(status, id, peer) == Some(expected)
    });
}

/// Joins, and waits until the status says so.
#[track_caller]
pub(super) fn join(node: &Handle, code: &InviteCode) {
    node.join(code.clone(), Vec::new());
    let id = code.network_id();
    wait_until(node, secs(5), "joined", |status| {
        status.networks.iter().any(|network| network.id == id)
    });
}

/// A node that has just joined with `code`.
pub(super) fn joined(net: &TestNet, code: &InviteCode) -> Handle {
    let node = node(net.bootstrap());
    join(&node, code);
    node
}

/// What somebody can have of a network's keys without its code: where its members look for each
/// other, and its id. The others are made up.
fn without_the_code(code: &InviteCode) -> NetworkKeys {
    NetworkKeys {
        membership: [7; 32],
        announcement: [7; 32],
        hello: [7; 32],
        ..code.keys()
    }
}

/// The challenge of `from` to `to` for the network of `code`.
pub(super) fn challenge(code: &InviteCode, from: PeerId, to: PeerId) -> Challenge {
    let nonce = [9; 32];
    let (from, to) = (from.to_bytes(), to.to_bytes());
    Challenge {
        hello: hello(&code.keys().hello, Says::Hello, &from, &to, &nonce),
        nonce,
    }
}

#[test]
fn same_code_verifies_both_ways() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let (a, b) = (joined(&net, &code), joined(&net, &code));
    let (a_id, b_id) = (id_of(&a), id_of(&b));
    wait_for(&a, FIND, id, b_id, MemberState::Verified);
    wait_for(&b, FIND, id, a_id, MemberState::Verified);
    // Longer than an idle connection lasts, which is 20 s, and than a relayed one does that no
    // direct one could be made from, which is 30 s. Both dial at about the same moment here.
    let begun = Instant::now();
    while begun.elapsed() < secs(40) {
        for (node, other) in [(&a, b_id), (&b, a_id)] {
            let status = node.status();
            let expected = [(other, MemberState::Verified)];
            assert_eq!(states(&status, id), expected, "{status:#?}");
            assert_ne!(member(&status, id, other).unwrap().link, Link::None);
        }
        thread::sleep(Duration::from_millis(200));
    }
    for (node, other) in [(&a, b_id), (&b, a_id)] {
        let status = node.status();
        assert!(member(&status, id, other).unwrap().rtt.is_some());
        assert_eq!(status.networks.len(), 1);
        let network = network(&status, id);
        assert!(network.announced.is_some());
        assert_eq!(network.looked_up.map(|lookup| lookup.machines), Some(1));
        // Nor does it say the secret in any way that is easy to look for.
        let shown = format!("{status:?} {node:?}");
        for hidden in [code.to_string(), format!("{:?}", code.keys().membership)] {
            assert!(!shown.contains(&hidden));
        }
    }
}

#[test]
fn another_code_finds_nobody() {
    let net = TestNet::start(3);
    let (code, other_code) = (InviteCode::generate(), InviteCode::generate());
    let (id, other_id) = (code.network_id(), other_code.network_id());
    let (a, b) = (joined(&net, &code), joined(&net, &code));
    let c = joined(&net, &other_code);
    let (a_id, b_id) = (id_of(&a), id_of(&b));
    wait_for(&a, FIND, id, b_id, MemberState::Verified);
    wait_for(&b, FIND, id, a_id, MemberState::Verified);

    // Two lookups, the last of which ended after the others were there to be found.
    let from = c.status().revision;
    let mut ended = HashSet::new();
    let (mut revision, deadline) = (from, Instant::now() + FIND);
    while ended.len() < 2 {
        let status = next_before(&c, deadline, revision, "two lookups");
        let network = network(&status, other_id);
        assert_eq!(network.members, []);
        if let Some(lookup) = network.looked_up {
            assert_eq!(lookup.machines, 0);
            ended.insert(lookup.at);
        }
        revision = status.revision;
    }
    assert_eq!(c.status().networks.len(), 1);
    for (node, other) in [(&a, b_id), (&b, a_id)] {
        assert_eq!(listed(&node.status(), id), [other]);
        assert_eq!(node.status().networks.len(), 1);
    }
}

/// It knows even where a member is.
#[test]
fn who_knows_key_and_id_but_not_the_code_is_not_listed() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let a = joined(&net, &code);
    let a_id = id_of(&a);
    let d = node(net.bootstrap());
    let keys = without_the_code(&code);
    assert_eq!(keys.id, id);
    d.join_keys(keys);
    d.found_raw(machine(&code, a_id, a.listeners()));
    // It has asked, and was told no more than anybody is.
    let not_member = MemberState::Rejected(Rejection::NotMember);
    wait_until(&d, FIND, "turned away", |status| {
        !status.networks.is_empty() && state(status, id, a_id) == Some(not_member)
    });
    let is_announced = |status: &Status| network(status, id).announced.is_some();
    wait_until(&d, FIND, "an announce", is_announced);
    // One that begins after that finds the announcement, and ignores it.
    a.look_up_and(0);
    let status = wait_until(&a, FIND, "a lookup that sees it", |status| {
        network(status, id)
            .looked_up
            .is_some_and(|lookup| lookup.ignored > 0)
    });
    assert_eq!(network(&status, id).looked_up.unwrap().machines, 0);
    d.leave(id);
    wait_until(&d, secs(5), "gone", |status| status.networks.is_empty());
    for status in a.all_after(0, Duration::ZERO) {
        for network in &status.networks {
            assert_eq!(network.members, [], "{status:#?}");
        }
    }
}

/// Whoever made the address holds the code. That the machine does is not said by that.
#[test]
fn an_address_that_opens_with_a_wrong_proof_is_rejected() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let wrong = Say::Bytes(wire::of_answer(Answer::Proof([7; 32])));
    let liar = stranger(&net, &code, wrong, false);
    let a = joined(&net, &code);
    let rejected = MemberState::Rejected(Rejection::WrongProof);
    wait_for(&a, FIND, id, liar.peer_id, rejected);
    for status in a.all_after(0, Duration::ZERO) {
        for network in &status.networks {
            let mut states = network.members.iter().map(|member| member.state);
            assert!(
                states.all(|state| state != MemberState::Verified),
                "{status:#?}"
            );
        }
    }
}

#[test]
fn two_networks_stay_apart() {
    let net = TestNet::start(3);
    let (x, y) = (InviteCode::generate(), InviteCode::generate());
    let (x_id, y_id) = (x.network_id(), y.network_id());
    let e = joined(&net, &x);
    join(&e, &y);
    let f = joined(&net, &y);
    wait_for(&e, FIND, y_id, id_of(&f), MemberState::Verified);
    wait_for(&f, FIND, y_id, id_of(&e), MemberState::Verified);
    // A lookup of X that ended after F was there.
    let now = network(&e.status(), y_id).members[0].since;
    let status = wait_until(&e, secs(40), "a lookup of X", |status| {
        network(status, x_id).looked_up.is_some_and(|l| l.at > now)
    });
    let mut ids = [x_id, y_id];
    ids.sort();
    let joined: Vec<_> = status.networks.iter().map(|network| network.id).collect();
    assert_eq!(joined, ids);
    assert_eq!(network(&status, x_id).members, []);
    assert_eq!(network(&status, x_id).looked_up.unwrap().machines, 0);
    assert_eq!(listed(&status, y_id), [id_of(&f)]);
    assert_eq!(f.status().networks.len(), 1);
}

/// A node with the identity kept in `folder`.
fn with_identity_in(folder: &Path, net: &TestNet) -> Handle {
    let mut options = options(net.bootstrap());
    options.identity = Identity::load_or_create(folder).unwrap().0;
    start(options).unwrap()
}

#[test]
fn a_member_that_stops_and_returns() {
    let folder = tempfile::tempdir().unwrap();
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let a = joined(&net, &code);
    let b = with_identity_in(folder.path(), &net);
    join(&b, &code);
    let b_id = id_of(&b);
    wait_for(&a, FIND, id, b_id, MemberState::Verified);
    wait_for(&b, FIND, id, id_of(&a), MemberState::Verified);

    b.shutdown();
    wait_for(&a, secs(60), id, b_id, MemberState::Unreachable);
    assert_eq!(member(&a.status(), id, b_id).unwrap().link, Link::None);

    let b = with_identity_in(folder.path(), &net);
    assert_eq!(id_of(&b), b_id);
    join(&b, &code);
    wait_for(&a, secs(120), id, b_id, MemberState::Verified);
    wait_for(&b, secs(10), id, id_of(&a), MemberState::Verified);
}

/// At once: connections that are still being made bring A the news.
#[test]
fn leave_then_rejoin_is_seen_again() {
    leave_then_rejoin(Duration::ZERO);
}

/// A finds the only connection closed, dials again 30 s later, and is told.
#[test]
fn leave_later_then_rejoin_is_seen_again() {
    leave_then_rejoin(secs(8));
}

fn leave_then_rejoin(stay: Duration) {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let (a, b) = (joined(&net, &code), joined(&net, &code));
    let b_id = id_of(&b);
    wait_for(&a, FIND, id, b_id, MemberState::Verified);
    wait_for(&b, FIND, id, id_of(&a), MemberState::Verified);
    thread::sleep(stay);

    b.leave(id);
    let not_member = MemberState::Rejected(Rejection::NotMember);
    wait_for(&a, secs(60), id, b_id, not_member);
    assert_eq!(b.status().networks, []);

    join(&b, &code);
    wait_for(&a, secs(120), id, b_id, MemberState::Verified);
    wait_for(&b, secs(10), id, id_of(&a), MemberState::Verified);
}

/// The other end is told. A lookup may still name who left, for its announcement stays: then it is
/// asked, and says no.
#[test]
fn leaving_one_of_two_shared_networks_is_seen() {
    let net = TestNet::start(3);
    let (x, y) = (InviteCode::generate(), InviteCode::generate());
    let (x_id, y_id) = (x.network_id(), y.network_id());
    let nodes = [(); 2].map(|()| {
        let node = joined(&net, &x);
        join(&node, &y);
        node
    });
    let [a, b] = &nodes;
    let (a_id, b_id) = (id_of(a), id_of(b));
    for id in [x_id, y_id] {
        wait_for(a, FIND, id, b_id, MemberState::Verified);
        wait_for(b, FIND, id, a_id, MemberState::Verified);
    }
    // Until no other connection is still being made, and only the best is left. A lesser one goes
    // once that has answered a ping, and those are 15 s apart.
    let deadline = Instant::now() + secs(60);
    let (mut before, mut settled) = ([vec![], vec![]], Instant::now());
    while settled.elapsed() < secs(3) {
        let links = [a.links_to(b_id), b.links_to(a_id)];
        let is_best = |links: &Vec<_>| matches!(links[..], [(_, Link::Direct { .. })]);
        if links != before || !links.iter().all(is_best) {
            (before, settled) = (links, Instant::now());
        }
        assert!(Instant::now() < deadline, "{before:?}, {:#?}", a.status());
        thread::sleep(Duration::from_millis(50));
    }
    let since = member(&b.status(), y_id, a_id).unwrap().since;

    a.leave(x_id);
    wait_until(b, secs(2), "gone from X", |status| {
        !matches!(
            state(status, x_id, a_id),
            Some(MemberState::Verified | MemberState::Unreachable)
        )
    });
    let not_member = MemberState::Rejected(Rejection::NotMember);
    wait_until(b, secs(120), "a member of Y alone", |status| {
        state(status, x_id, a_id) == Some(not_member)
            && state(status, y_id, a_id) == Some(MemberState::Verified)
    });
    let status = wait_until(a, secs(20), "the other in Y", |status| {
        state(status, y_id, b_id) == Some(MemberState::Verified)
    });
    let joined: Vec<_> = status.networks.iter().map(|network| network.id).collect();
    assert_eq!(joined, [y_id]);
    // On the connection that they had.
    assert_eq!([a.links_to(b_id), b.links_to(a_id)], before);
    assert_eq!(member(&b.status(), y_id, a_id).unwrap().since, since);
}

#[test]
fn nonsense_commands_are_no_ops() {
    let node = node(vec![dead_address()]);
    let (code, other) = (InviteCode::generate(), InviteCode::generate());
    let id = code.network_id();
    node.leave(id);
    node.join(code.clone(), Vec::new());
    node.join(code.clone(), Vec::new());
    node.leave(other.network_id());
    // The first thing whose effect shows that all of the above has been dealt with.
    node.join(other.clone(), Vec::new());
    let status = wait_until(&node, secs(5), "the other network", |status| {
        let mut networks = status.networks.iter();
        networks.any(|network| network.id == other.network_id())
    });
    let mut expected = [id, other.network_id()];
    expected.sort();
    let joined: Vec<_> = status.networks.iter().map(|network| network.id).collect();
    assert_eq!(joined, expected);
    // Offline, nothing was looked up.
    assert_eq!(network(&status, id).looked_up, None);
    assert_eq!(network(&status, id).announced, None);

    node.leave(id);
    node.leave(id);
    wait_until(&node, secs(5), "one network", |status| {
        status.networks.len() == 1
    });

    node.stop();
    let before = node.status();
    node.join(code, Vec::new());
    node.leave(other.network_id());
    assert_eq!(node.status(), before);
}

#[test]
fn a_node_that_panicked_takes_commands() {
    let node = node(vec![dead_address()]);
    node.commands.send(Command::Panic).unwrap();
    assert_eq!(node.next(u64::MAX, secs(60)), None);
    let begun = Instant::now();
    let code = InviteCode::generate();
    node.join(code.clone(), Vec::new());
    node.leave(code.network_id());
    assert!(begun.elapsed() < secs(1));
}

#[test]
fn a_node_that_was_stopped_lists_no_one_as_connected() {
    ends_without_a_link(Handle::stop);
}

#[test]
fn a_node_that_panicked_lists_no_one_as_connected() {
    ends_without_a_link(|node| {
        node.commands.send(Command::Panic).unwrap();
        assert_eq!(node.next(u64::MAX, secs(60)), None);
    });
}

fn ends_without_a_link(end: impl Fn(&Handle)) {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let (a, b) = (joined(&net, &code), joined(&net, &code));
    let b_id = id_of(&b);
    wait_for(&a, FIND, id, b_id, MemberState::Verified);
    let before = a.status();
    assert!(!a.has_ended());
    end(&a);
    assert!(a.has_ended());
    let last = a.status();
    assert_no_link(&last);
    let lost = member(&last, id, b_id).expect("it stays listed");
    assert_eq!(lost.state, MemberState::Unreachable, "{last:#?}");
    assert!(lost.since >= member(&before, id, b_id).unwrap().since);
    assert!(last.revision > before.revision);
    // For good.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(a.status(), last);
}

fn stranger(net: &TestNet, code: &InviteCode, answer: Say, clings: bool) -> Stranger {
    let manners = Manners {
        answer,
        clings,
        ..Manners::default()
    };
    Stranger::start(net.bootstrap(), &code.keys(), manners)
}

#[test]
fn hostile_answers_end_as_no_answer() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    // The long ones begin with an answer that would be taken if it were all.
    let no = wire::of_answer(Answer::NotMember);
    let mut long = no.clone();
    long.resize(MAX_LEN + 1, 0);
    let strangers = [
        Say::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        Say::Bytes(long),
        Say::Endless(no),
        Say::Nothing,
    ]
    .map(|answer| stranger(&net, &code, answer, false));
    let a = joined(&net, &code);
    let a_id = id_of(&a);

    let deadline = Instant::now() + FIND;
    let mut all_asked = None;
    loop {
        let begun = Instant::now();
        let status = a.status();
        assert!(begun.elapsed() < secs(1));
        for stranger in &strangers {
            let state = state(&status, id, stranger.peer_id);
            let unproven = [
                None,
                Some(MemberState::Connecting),
                Some(MemberState::Unreachable),
            ];
            assert!(unproven.contains(&state), "{status:#?}");
        }
        let asked = |stranger: &Stranger| !stranger.challenges_of(a_id).is_empty();
        if all_asked.is_none() && strangers.iter().all(asked) {
            all_asked = Some(Instant::now());
        }
        // Until the last challenge has run out.
        if all_asked.is_some_and(|at| at.elapsed() > secs(12)) {
            break;
        }
        assert!(Instant::now() < deadline, "not all were asked: {status:#?}");
        thread::sleep(Duration::from_millis(50));
    }
    // The node is none the worse for it.
    let b = joined(&net, &code);
    wait_for(&a, FIND, id, id_of(&b), MemberState::Verified);
}

/// Against one that does everything to stay: the library would never close such a connection.
#[test]
fn a_peer_that_never_answers_is_disconnected() {
    let net = TestNet::start(2);
    let code = InviteCode::generate();
    let silent = stranger(&net, &code, Say::Nothing, true);
    let a = joined(&net, &code);
    let a_id = id_of(&a);
    wait_until(&a, FIND, "a challenge", |_| {
        !silent.challenges_of(a_id).is_empty()
    });
    wait_until(&a, secs(65), "the end of the connection", |_| {
        !silent.visits_of(a_id).is_empty()
    });
    // 10 s for the challenge, then 20 s, each up to a second late. What is above that is for a
    // machine that is busy with the other tests. It proves no less: the stranger never lets go, so
    // a node that did not end the connection would have it for ever, and one that did so only after
    // the next challenge, which comes 30 s after the end of the first, not before 70 s.
    let lasted = silent.visits_of(a_id)[0];
    assert!(lasted > secs(28) && lasted < secs(60), "{lasted:?}");
}

/// A node, and a peer that it is connected to.
fn asker(net: &TestNet, code: &InviteCode) -> (Handle, Stranger) {
    let stranger = stranger(net, code, Say::Nothing, false);
    let node = joined(net, code);
    let id = id_of(&node);
    wait_until(&node, FIND, "a connection", |_| {
        !stranger.challenges_of(id).is_empty()
    });
    assert!(stranger.is_connected_to(id));
    (node, stranger)
}

#[test]
fn challenge_names_an_unknown_network() {
    let net = TestNet::start(2);
    let code = InviteCode::generate();
    let (a, stranger) = asker(&net, &code);
    let a_id = id_of(&a);
    let ask = |challenge| {
        let answer = stranger.ask(a_id, Say::Bytes(wire::of_challenge(challenge)));
        wire::to_answer(&answer.expect("an answer")[..]).unwrap()
    };
    let unknown = InviteCode::generate();
    let of_unknown = challenge(&unknown, stranger.peer_id, a_id);
    assert_eq!(ask(of_unknown), Answer::NotMember);
    // One that it has joined gets a proof made for this very question.
    let challenge = challenge(&code, stranger.peer_id, a_id);
    let nonce = challenge.nonce;
    let Answer::Proof(proof) = ask(challenge) else {
        panic!("no proof");
    };
    let (answerer, challenger) = (a_id.to_bytes(), stranger.peer_id.to_bytes());
    let membership = code.keys().membership;
    let made_for = |answerer: &[u8], challenger: &[u8]| {
        proof_matches(&membership, answerer, challenger, &nonce, &proof)
    };
    assert!(made_for(&answerer, &challenger));
    assert!(!made_for(&challenger, &answerer));
    // Until it leaves. It says so, though this one is no member as far as it knows: it has given
    // a proof, and so may be listed as one.
    let id = code.network_id();
    let state = state(&a.status(), id, stranger.peer_id);
    assert_eq!(state, Some(MemberState::Connecting));
    a.leave(id);
    let says_left = |said: &Vec<u8>| {
        let Ok(Request::Left { hello, nonce }) = wire::to_request(&said[..]) else {
            return false;
        };
        let key = code.keys().hello;
        hello_matches(&key, Says::Left, &answerer, &challenger, &nonce, &hello)
    };
    wait_until(&a, secs(2), "the news", |_| {
        stranger.challenges_of(a_id).iter().any(says_left)
    });
    wait_until(&a, secs(5), "no network", |status| {
        status.networks.is_empty()
    });
    // Leaving ended the connection, if it had not ended before.
    wait_until(&a, secs(5), "no connection", |_| {
        !stranger.is_connected_to(a_id)
    });
}

#[test]
fn hostile_challenges_get_no_answer() {
    let net = TestNet::start(2);
    let code = InviteCode::generate();
    let (a, stranger) = asker(&net, &code);
    let a_id = id_of(&a);
    let sound = wire::of_challenge(challenge(&code, stranger.peer_id, a_id));
    let mut long = sound.clone();
    long.resize(MAX_LEN + 1, 0);
    for say in [
        Say::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        Say::Bytes(long),
        Say::Endless(sound.clone()),
    ] {
        let begun = Instant::now();
        assert_eq!(stranger.ask(a_id, say.clone()), None, "{say:?}");
        // Refused, not waited out.
        assert!(begun.elapsed() < secs(5));
    }
    assert!(stranger.ask(a_id, Say::Bytes(sound)).is_some());
}

/// Its connection stays open as far as TCP can tell.
#[test]
fn a_relay_that_falls_silent_is_replaced() {
    let mut net = TestNet::start(3);
    let mut bootstrap = net.bootstrap();
    // Over QUIC the library notices by itself.
    bootstrap.retain(|addr| addr.to_string().contains("/tcp/"));
    let node = node(bootstrap);
    let id = id_of(&node);
    wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2 && net.relays_of(id).len() == 2
    });
    let before = net.relays_of(id);
    net.freeze(before[0]);
    // Pings come every 15 s and fail after 20 s.
    wait_until(&node, secs(110), "another relay", |status| {
        // The frozen one still counts itself.
        status.node.relays == 2 && net.relays_of(id).len() == 3
    });
}

/// Two machines on one LAN whose internet goes and comes back.
#[test]
fn a_member_on_the_lan_does_not_make_it_online() {
    let mut net = TestNet::start(2);
    let code = InviteCode::generate();
    let id = code.network_id();
    let nodes = [(); 2].map(|()| {
        let node = start(Options::on_test_net(Identity::throwaway(), &net)).unwrap();
        join(&node, &code);
        node
    });
    let [a, b] = &nodes;
    let pairs = [(a, id_of(b)), (b, id_of(a))];
    let is_linked = |status: &Status, other| {
        let member = member(status, id, other);
        member.is_some_and(|member| {
            member.state == MemberState::Verified
                && matches!(member.link, Link::Direct { lan: true, .. })
        })
    };
    for (node, other) in pairs {
        wait_until(node, FIND, "a LAN link", |status| {
            is_linked(status, other) && status.node.phase == Phase::Online
        });
    }

    net.stop(0);
    net.stop(1);
    let offline = pairs.map(|(node, other)| {
        // A round of dials comes 30 s after the last one at the latest.
        let status = wait_until(node, secs(75), "no connection", |status| {
            status.node.phase == Phase::NoConnection
        });
        assert!(is_linked(&status, other), "{status:#?}");
        status.revision
    });
    thread::sleep(secs(5));
    for ((node, other), revision) in pairs.into_iter().zip(offline) {
        for status in node.all_after(revision, Duration::ZERO) {
            assert_eq!(status.node.phase, Phase::NoConnection, "{status:#?}");
            assert!(is_linked(&status, other), "{status:#?}");
        }
    }

    net.restart(0);
    net.restart(1);
    for (node, other) in pairs {
        let status = wait_until(node, secs(100), "online", |status| {
            status.node.phase == Phase::Online
        });
        assert!(is_linked(&status, other), "{status:#?}");
    }
}

/// Whoever holds the code can name a server as a member, and it is still a sign of the internet.
#[test]
fn a_server_named_as_a_member_keeps_it_online() {
    let mut net = TestNet::start(1);
    let server = net.peer_ids()[0];
    let code = InviteCode::generate();
    let id = code.network_id();
    let keys = AnnounceKeys::of(&code.keys());
    // The one that lies is none of these, or the node would dial it later and wait for that to fail.
    let bootstrap = net.bootstrap();
    let lie = (server, vec![sealed_by(&keys, server, dead_address())]);
    net.add_lying(&keys.key, vec![lie]);
    let node = node(bootstrap);
    join(&node, &code);
    wait_until(&node, FIND, "the server in the list", |status| {
        member(status, id, server).is_some()
    });
    net.stop(1);
    let alone = wait_until(&node, secs(20), "nobody but the server", |status| {
        status.node.connections == 1
    });
    // Longer than the 30 s between two rounds of dials.
    thread::sleep(secs(40));
    for status in node.all_after(alone.revision, Duration::ZERO) {
        assert_eq!(status.node.phase, Phase::Online, "{status:#?}");
    }
    let listed = node.status();
    assert!(member(&listed, id, server).is_some(), "{listed:#?}");
}
