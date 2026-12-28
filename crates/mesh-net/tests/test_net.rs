//! What other crates' tests do: start real nodes on a private network on 127.0.0.1.
//!
//! The crate depends on itself with the feature `test-net` for this, so that no command has to name
//! the feature for the test to run.

use std::time::{Duration, Instant, SystemTime};

use mesh_net::{
    Handle, Identity, InviteCode, Link, MemberState, Memory, Options, Outsider, PeerId, TestNet,
    start,
};

fn node(net: &TestNet, code: &InviteCode) -> Handle {
    node_that_proves(Duration::ZERO, net, code)
}

/// It answers no challenge before `after`.
fn node_that_proves(after: Duration, net: &TestNet, code: &InviteCode) -> Handle {
    let folder = tempfile::tempdir().unwrap();
    let (identity, _) = Identity::load_or_create(folder.path()).unwrap();
    let mut options = Options::on_test_net(identity, net);
    options.test.proves_after = after;
    let node = start(options).unwrap();
    node.join(code.clone(), Vec::new());
    node
}

/// Waits until `node` has verified `peer` and reaches it on the LAN, which 127.0.0.1 counts as.
#[track_caller]
fn wait_verified(node: &Handle, peer: PeerId, deadline: Instant) {
    loop {
        let status = node.status();
        let mut members = status.networks.iter().flat_map(|network| &network.members);
        if members.any(|member| {
            member.peer_id == peer
                && member.state == MemberState::Verified
                && matches!(member.link, Link::Direct { lan: true, .. })
        }) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "not verified in time: {status:#?}");
        node.next(status.revision, left);
    }
}

#[test]
fn two_nodes_verify_each_other() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let (a, b) = (node(&net, &code), node(&net, &code));
    let (a_id, b_id) = (a.status().node.peer_id, b.status().node.peer_id);
    let deadline = Instant::now() + Duration::from_secs(60);
    wait_verified(&a, b_id, deadline);
    wait_verified(&b, a_id, deadline);
}

#[test]
fn a_node_can_be_late_to_prove_itself() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let late = node_that_proves(Duration::from_secs(4), &net, &code);
    let node = node(&net, &code);
    let (late_id, node_id) = (late.status().node.peer_id, node.status().node.peer_id);
    let deadline = Instant::now() + Duration::from_secs(60);
    wait_verified(&late, node_id, deadline);
    let status = node.status();
    let members = status.networks.iter().flat_map(|network| &network.members);
    let mut verified = members.filter(|member| member.state == MemberState::Verified);
    assert!(verified.next().is_none(), "{status:#?}");
    wait_verified(&node, late_id, deadline);
}

#[test]
fn an_outsider_is_connected_and_gets_nothing() {
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let outsider = Outsider::start(&net, &code);
    let node = node(&net, &code);
    let id = node.status().node.peer_id;
    let deadline = Instant::now() + Duration::from_secs(60);
    while !outsider.is_connected_to(id) {
        assert!(
            Instant::now() < deadline,
            "never connected: {:#?}",
            node.status()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let answer = outsider.open(id, b"hello".to_vec());
    // Told that there is none, which a time limit would not do.
    let answer = answer.recv_timeout(Duration::from_secs(20));
    assert_eq!(answer, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
}

#[test]
fn a_node_that_is_shut_down_gives_what_it_remembers_at_the_very_end() {
    let net = TestNet::start(3);
    let [stays, left] = [(); 2].map(|()| InviteCode::generate());
    let [a, b] = [(); 2].map(|()| node(&net, &stays));
    for node in [&a, &b] {
        node.join(left.clone(), Vec::new());
    }
    let b_id = b.status().node.peer_id;
    let friend = |memory: &Memory, network: &InviteCode| {
        let friends = memory.networks.get(&network.network_id())?.iter();
        friends.cloned().find(|friend| friend.peer_id == b_id)
    };
    let wait = |what: &str, is_so: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !is_so() {
            assert!(Instant::now() < deadline, "not in time: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait("b is a friend in both networks", &|| {
        let memory = a.memory();
        [&stays, &left].map(|network| friend(&memory, network).is_some()) == [true; 2]
    });
    // It is remembered in whole seconds.
    let proven = friend(&a.memory(), &stays).unwrap().last_met;
    let later = proven + Duration::from_secs(3);
    wait("some seconds have passed", &|| SystemTime::now() >= later);
    a.leave(left.network_id());
    let memory = a.shutdown();
    assert!(friend(&memory, &stays).unwrap().last_met >= later);
    assert!(!memory.networks.contains_key(&left.network_id()));

    // One that has ended by itself has nothing newer to say.
    b.streams().break_node();
    wait("the end of b", &|| b.has_ended());
    let last = b.memory();
    assert!(last.networks.contains_key(&stays.network_id()));
    assert!(*b.shutdown() == *last);
}
