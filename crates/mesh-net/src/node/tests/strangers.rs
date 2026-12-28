//! What comes of visits by machines whose owner does not hold the network's code.

use super::addresses::numbers;
use super::joining::{challenge, id_of, join, member};
use super::*;
use crate::NetworkId;
use crate::node::limits::{Share, Shares};
use crate::node::member::{Answer, Request, wire};
use crate::testnet::stranger::{Manners, Say, Stranger};

const CROWD: usize = 100;

/// Machines that connect to `node`, which has not heard of them, and answer nothing. They stay until
/// the end of the test if the node is one of [`alone`].
fn crowd(node: &Handle) -> Vec<Stranger> {
    let id = id_of(node);
    let addr = tcp_addr(node);
    let mut crowd = Vec::new();
    while crowd.len() < CROWD {
        // Fewer at once than may be on their way.
        let more = (CROWD - crowd.len()).min(25);
        crowd.extend((0..more).map(|_| {
            let keys = InviteCode::generate().keys();
            let stranger = Stranger::start(Vec::new(), &keys, Manners::default());
            stranger.dial(addr.clone());
            stranger
        }));
        let here = crowd.len();
        wait_until(node, secs(60), "the crowd", |status| {
            assert_all_there(&crowd, id);
            status.node.connections == here
                && crowd.iter().all(|stranger| stranger.is_connected_to(id))
        });
    }
    crowd
}

/// A crowd that has lost someone is none any more, whatever a test then finds.
#[track_caller]
fn assert_all_there(crowd: &[Stranger], node: PeerId) {
    let visits: Vec<_> = crowd.iter().flat_map(|one| one.visits_of(node)).collect();
    assert!(
        visits.is_empty(),
        "connections of the crowd have ended, after {visits:?}"
    );
}

/// What this machine offers for a hole punch has 20 places, and the other end dials eight at a time.
#[test]
fn a_stranger_has_one_say_in_where_this_machine_is_seen() {
    let mut options = options(vec![dead_address()]);
    options.test.no_lan = true;
    options.test.idle = Some(secs(3600));
    let node = start(options).unwrap();
    let id = id_of(&node);
    let is_tcp = |addr: &Multiaddr| addr.to_string().contains("/tcp/");
    // By QUIC and by TCP.
    wait_until(&node, secs(5), "listeners", |_| node.listeners().len() == 2);
    let listens = node.listeners();
    let addr = listens.iter().find(|addr| is_tcp(addr)).unwrap();
    let start = || {
        let keys = InviteCode::generate().keys();
        let stranger = Stranger::start(Vec::new(), &keys, Manners::default());
        stranger.dial(addr.clone());
        wait_until(&node, secs(20), "a connection", |_| {
            stranger.is_connected_to(id) && node.connections_to(stranger.peer_id) == 1
        });
        stranger
    };
    // Where others see it, as far as it is not where it listens.
    let seen_at = || {
        let mut own = node.own();
        own.retain(|addr| !listens.contains(addr));
        own
    };
    // What is said before the library has got the first introduction is lost.
    let says = |stranger: &Stranger, addr: &Multiaddr| {
        let deadline = Instant::now() + secs(20);
        while !seen_at().contains(addr) {
            assert!(Instant::now() < deadline, "not heard");
            let heard = stranger.tell_seen_at(id, addr);
            heard.recv_timeout(secs(5)).unwrap_err();
        }
    };
    let at = |port: usize| -> Multiaddr { format!("/ip4/127.0.0.9/tcp/{port}").parse().unwrap() };

    let (honest, liar) = (start(), start());
    says(&honest, &at(1));
    says(&liar, &at(100));
    for port in 101..200 {
        let heard = liar.tell_seen_at(id, &at(port));
        heard.recv_timeout(secs(5)).unwrap_err();
        assert_eq!(seen_at().len(), 2);
    }
    // The last is not lost, though it came with many others.
    wait_until(&node, secs(5), "the last one", |_| {
        seen_at().contains(&at(199))
    });
    let mut left = seen_at();
    left.sort();
    assert_eq!(left, [1, 199].map(at));
}

/// Says all that somebody can say who does not hold the code.
pub(super) fn talk(stranger: &Stranger, to: PeerId) {
    let ask = |request| {
        let answer = stranger.ask(to, Say::Bytes(wire::of_request(request)));
        wire::to_answer(&answer.expect("an answer")[..]).unwrap()
    };
    let wrong = challenge(&InviteCode::generate(), stranger.peer_id, to);
    let (hello, nonce) = (wrong.hello, wrong.nonce);
    assert_eq!(ask(Request::Challenge(wrong)), Answer::NotMember);
    assert_eq!(ask(Request::Left { hello, nonce }), Answer::Noted);
}

/// A node that knows no servers and has joined with `code`. It lets those stay that it does not need:
/// on a busy machine a crowd may take longer to come than they usually have.
fn alone(code: &InviteCode) -> Handle {
    let mut options = options(vec![dead_address()]);
    options.test.no_lan = true;
    options.test.idle = Some(secs(3600));
    let node = start(options).unwrap();
    join(&node, code);
    node
}

/// How the id could stand in what is sent.
fn forms(id: NetworkId) -> [Vec<u8>; 4] {
    let hex = id.to_string();
    [
        id.0.to_vec(),
        // As a list of numbers, which is how the messages hold their bytes.
        numbers(&id.0),
        hex.to_uppercase().into_bytes(),
        hex.into_bytes(),
    ]
}

#[test]
fn nothing_that_was_sent_to_a_stranger_has_the_network_s_id() {
    let code = InviteCode::generate();
    let node = alone(&code);
    let id = id_of(&node);
    let crowd = crowd(&node);
    for stranger in &crowd {
        talk(stranger, id);
    }
    // Someone who holds the code has announced half of them, so the node asks these. It disconnects
    // them 30 s later, for they do not answer.
    let (asked, others) = crowd.split_at(CROWD / 2);
    for stranger in asked {
        node.found_raw(machine(&code, stranger.peer_id, Vec::new()));
    }
    for stranger in &crowd {
        // No more of this is answered than of the rest.
        drop(stranger.open(id, b"hello".to_vec()));
    }
    let were_told = |messages: usize| {
        let mut asked = asked.iter();
        asked.all(|stranger| stranger.challenges_of(id).len() == messages)
    };
    wait_until(&node, secs(10), "the challenges", |_| were_told(1));
    node.leave(code.network_id());
    wait_until(&node, secs(10), "the news that it left", |_| were_told(2));

    let has = |stream: &[u8], part: &[u8]| stream.windows(part.len()).any(|at| at == part);
    assert_all_there(others, id);
    for stranger in &crowd {
        let heard = stranger.heard();
        // All that is known to have come is there.
        let mut known = stranger.challenges_of(id);
        known.push(wire::of_answer(Answer::NotMember));
        known.push(wire::of_answer(Answer::Noted));
        known.push(b"/mesh-net/member/3".to_vec());
        for part in known {
            assert!(heard.iter().any(|stream| has(stream, &part)));
        }
        for form in forms(code.network_id()) {
            assert!(!heard.iter().any(|stream| has(stream, &form)));
        }
    }
    assert!(
        others
            .iter()
            .all(|other| other.challenges_of(id).is_empty())
    );
}

#[test]
fn a_hundred_silent_machines_leave_the_list_and_a_member_that_is_away_as_they_are() {
    let code = InviteCode::generate();
    let (node, friend) = (alone(&code), alone(&code));
    let friend_id = id_of(&friend);
    wait_until(&friend, secs(20), "its addresses", |_| {
        !friend.listeners().is_empty()
    });
    node.found_raw(machine(&code, friend_id, friend.listeners()));
    let is = |status: &Status, state| {
        let mut members = status.networks[0].members.iter();
        members.any(|member| (member.peer_id, member.state) == (friend_id, state))
    };
    wait_until(&node, secs(20), "a friend", |status| {
        is(status, MemberState::Verified)
    });
    drop(friend);
    let away = wait_until(&node, secs(20), "the friend away", |status| {
        is(status, MemberState::Unreachable) && status.node.connections == 0
    });
    let before = &away.networks[0].members;
    assert_eq!(before.len(), 1);

    let crowd = crowd(&node);
    for stranger in &crowd {
        talk(stranger, id_of(&node));
    }
    // They are all still there, and nobody asked them anything.
    assert_all_there(&crowd, id_of(&node));
    let after = node.status();
    assert_eq!(after.node.connections, CROWD);
    assert_eq!(&after.networks[0].members, before);
    let is_asked = |stranger: &Stranger| !stranger.challenges_of(id_of(&node)).is_empty();
    assert!(!crowd.iter().any(is_asked));
    for status in node.all_after(away.revision, Duration::ZERO) {
        assert_eq!(&status.networks[0].members, before, "{status:#?}");
    }
}

/// Whoever comes through a relay is taken for one of that relay's, whatever name or address it has.
#[test]
fn a_relay_that_has_its_share_does_not_keep_a_friend_out() {
    let mut net = TestNet::start(2);
    let code = InviteCode::generate();
    let start = |bootstrap, shares| {
        let mut options = options(bootstrap);
        options.shares = shares;
        options.test.idle = Some(secs(3600));
        // The two do not meet directly before they have met through a relay.
        options.test.no_lan = true;
        options.test.relay_first = true;
        start(options).unwrap()
    };
    let small = Share {
        open: 2,
        ..Share::EVERYTHING
    };
    let shares = Shares {
        relay: small,
        ..Shares::EVERYTHING
    };
    let node = start(net.bootstrap(), shares);
    let id = id_of(&node);
    wait_until(&node, secs(20), "two relays", |status| {
        status.node.relays == 2 && net.relays_of(id).len() == 2
    });
    let is_tcp = |addr: &Multiaddr| addr.to_string().contains("/tcp/");
    let through = net.bootstrap().into_iter().filter(is_tcp);
    let through: Vec<_> = through
        .map(|addr| addr.with(Protocol::P2pCircuit).with(Protocol::P2p(id)))
        .collect();
    let comes = |addr: &Multiaddr| {
        let keys = InviteCode::generate().keys();
        let stranger = Stranger::start(Vec::new(), &keys, Manners::default());
        stranger.dial(addr.clone());
        stranger
    };
    let is_in = |stranger: &Stranger| {
        wait_until(&node, secs(20), "a stranger", |_| {
            stranger.is_connected_to(id) && node.connections_to(stranger.peer_id) == 1
        });
    };
    let is_turned_away = |stranger: &Stranger| {
        wait_until(&node, secs(20), "one too many turned away", |_| {
            !stranger.visits_of(id).is_empty()
        });
        assert_eq!(node.connections_to(stranger.peer_id), 0);
    };
    let crowd = [(); 2].map(|()| {
        let stranger = comes(&through[0]);
        is_in(&stranger);
        stranger
    });
    is_turned_away(&comes(&through[0]));
    let at_the_other = comes(&through[1]);
    is_in(&at_the_other);

    // There is one way to the node now, that of the crowd. And none to the friend, as far as the node
    // knows, which lists it.
    net.stop(1);
    let friend = start(vec![dead_address()], Shares::EVERYTHING);
    let friend_id = id_of(&friend);
    let nowhere = dead_address().with(Protocol::P2p(PeerId::random()));
    let nowhere = nowhere.with(Protocol::P2pCircuit);
    let state = |status: &Status| {
        let friend = member(status, status.networks[0].id, friend_id);
        friend.map(|friend| friend.state)
    };
    join(&node, &code);
    node.found_raw(machine(&code, friend_id, vec![nowhere]));
    wait_until(&node, secs(20), "the friend listed", |status| {
        state(status).is_some()
    });
    join(&friend, &code);
    friend.found_raw(machine(&code, id, vec![through[0].clone()]));
    wait_until(&node, secs(30), "the friend", |status| {
        state(status) == Some(MemberState::Verified)
    });
    let mut circuits = net.circuits_of(0);
    circuits.retain(|(from, to)| [from, to].contains(&&friend_id));
    assert_eq!(circuits, [(friend_id, id)], "let in at its first try");
    assert!(crowd.iter().all(|one| one.is_connected_to(id)));
}
